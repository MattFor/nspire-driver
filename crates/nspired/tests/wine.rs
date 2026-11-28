//! The Wine bridge: token file, handshake, hotplug events, the exclusive raw lease (FUSE and IPC get `Busy`), an
//! NNSE session through the lease driven by nspire-link the way TI's connector drives it, and give-back.

#![allow(clippy::unwrap_used)]

mod common;

use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use common::{Harness, WAIT};
use nspire_link::{Calculator, Device, Error, Family, Options, Transport, TransportError};
use nspire_sim::{Model, OpenRefusal};
use nspire_wine::proto::{self, Header, Interface, Op, ProtoError, policy, status};
use nspired::daemon::default_interface;
use nspired::{DeviceState, Selector};

fn bridge_harness() -> Harness {
	let h = Harness::start_with(|c| c.wine_bridge = true);
	h.usb.reenumerate_on_reset.store(true, Ordering::SeqCst);
	h
}

fn token(h: &Harness) -> (u16, String) {
	let path = h.config.token_file();
	assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
	proto::parse_token_file(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Open a connection with HELLO or WATCH; returns it with the reply header and payload.
fn try_hello(port: u16, token: &str, op: Op) -> Result<(TcpStream, Header, Vec<u8>), ProtoError> {
	let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
	let (h, p) = proto::client_handshake(&s, op, token, Instant::now() + Duration::from_secs(10))?;
	s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
	s.set_write_timeout(Some(Duration::from_secs(10))).unwrap();
	Ok((s, h, p))
}

fn hello(port: u16, token: &str, op: Op) -> (TcpStream, Header, Vec<u8>) {
	try_hello(port, token, op).unwrap()
}

/// TI's connector's side of a lease, as a `Transport` for nspire-link: one bulk transfer per request.
struct Lease {
	s: TcpStream,
	tag: u16,
}

impl Lease {
	fn request(&mut self, op: Op, ep: u8, payload: &[u8]) -> Result<(i32, Vec<u8>), TransportError> {
		self.tag = self.tag.wrapping_add(1);
		let h = Header {
			op,
			ep,
			tag: self.tag,
			status: 0,
		};
		proto::write_frame(&mut self.s, h, payload).map_err(|_| TransportError::Disconnected)?;
		loop {
			let (r, p) = proto::read_frame(&mut self.s).map_err(|_| TransportError::Disconnected)?;
			if r.tag == self.tag && r.op == op {
				return Ok((r.status, p));
			}
		}
	}
}

impl Transport for Lease {
	fn family(&self) -> Family {
		Family::CxII
	}

	fn write(&mut self, data: &[u8], _timeout: Duration) -> Result<(), TransportError> {
		match self.request(Op::Write, 0x01, data)? {
			(n, _) if n >= 0 => Ok(()),
			(status::DEVICE_NOT_CONNECTED, _) => Err(TransportError::Disconnected),
			(s, _) => Err(TransportError::Io(format!("bridge status {s:#x}"))),
		}
	}

	fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, TransportError> {
		let deadline = Instant::now() + timeout;
		loop {
			let max = u32::try_from(buf.len()).unwrap_or(u32::MAX).min(4096);
			match self.request(Op::Read, 0x81, &max.to_le_bytes())? {
				(n, data) if n >= 0 => {
					buf[..data.len()].copy_from_slice(&data);
					return Ok(data.len());
				}
				(status::IO_TIMEOUT, _) if Instant::now() < deadline => {}
				(status::IO_TIMEOUT, _) => return Err(TransportError::Timeout),
				(status::DEVICE_NOT_CONNECTED, _) => return Err(TransportError::Disconnected),
				(s, _) => return Err(TransportError::Io(format!("bridge status {s:#x}"))),
			}
		}
	}
}

fn lease(port: u16, token: &str) -> (Lease, Interface) {
	let (mut s, h, p) = hello(port, token, Op::Hello);
	assert_eq!(h.status, 0, "lease refused: {:#x}", h.status);
	let iface = Interface::decode(&p).unwrap();
	// Reads give up after 20 ms so that nspire-link's own timeouts work.
	let mut pol = policy::PIPE_TRANSFER_TIMEOUT.to_le_bytes().to_vec();
	pol.extend_from_slice(&20u32.to_le_bytes());
	proto::write_frame(&mut s, Header::new(Op::Policy, 0x81), &pol).unwrap();
	(Lease { s, tag: 0 }, iface)
}

#[test]
fn token_file_and_handshake() {
	let mut h = bridge_harness();
	let (port, token) = token(&h);
	assert!(matches!(
		try_hello(port, &"0".repeat(64), Op::Hello),
		Err(ProtoError::AuthFailed)
	));
	let (_s, r, _) = hello(port, &token, Op::Hello);
	assert_eq!(r.status, status::DEVICE_NOT_CONNECTED, "no calculator yet");
	let path = h.config.token_file();
	h.daemon.take().unwrap().shutdown();
	assert!(!path.exists(), "the token file goes with the daemon");
	assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
}

#[test]
fn watcher_follows_availability() {
	let h = bridge_harness();
	let (port, token) = token(&h);
	let (mut w, r, _) = hello(port, &token, Op::Watch);
	assert_eq!((r.op, r.status), (Op::Detached, 0));
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	assert_eq!(proto::read_frame(&mut w).unwrap().0.op, Op::Attached);
	h.usb.bus.detach(id);
	assert_eq!(proto::read_frame(&mut w).unwrap().0.op, Op::Detached);
}

#[test]
fn lease_is_exclusive_and_given_back() {
	let h = bridge_harness();
	let (port, token) = token(&h);
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	let mount = h.ready(id).mount.unwrap();
	sim.add_file("/doc.tns", b"via bridge").unwrap();
	let (opens, notes) = (h.usb.opens(), h.notes.all().len());
	let (lease, iface) = lease(port, &token);
	assert_eq!(iface, default_interface(Family::CxII));
	h.wait("leased", |d| d.iter().any(|d| d.state == DeviceState::Leased));

	// Everyone else is told the calculator is busy, at once.
	let mut ipc = nspired::Client::open(&h.socket(), &Selector::Any).unwrap();
	let t0 = Instant::now();
	assert!(matches!(ipc.info(), Err(Error::Busy(m)) if m.contains("Wine")));
	assert!(t0.elapsed() < Duration::from_secs(1));
	let fs_calc = h.mounter.calc(&mount);
	assert!(matches!(fs_calc.lock().unwrap().list_dir("/"), Err(Error::Busy(_))));
	let (_s, r, _) = hello(port, &token, Op::Hello);
	assert_eq!(r.status, status::DEVICE_BUSY, "a second lease is refused");

	// TI's software speaks NNSE itself: here nspire-link plays its part over the raw pipe.
	let opts = Options {
		dismiss_dialogs: false,
		..Options::default()
	};
	let mut ti = Device::connect_with(lease, opts).unwrap();
	assert_eq!(ti.info().unwrap().name, sim.profile().name);
	assert_eq!(ti.read_file("/doc.tns", &mut |_| {}).unwrap(), b"via bridge");
	ti.write_file("/from-ti.tns", b"ti", &mut |_| {}).unwrap();
	drop(ti);

	// Given back: a fresh session for the daemon, without reopening or any hotplug noise.
	h.wait("ready again", |d| d.iter().any(|d| d.state == DeviceState::Ready));
	assert!(wait_ok(|| ipc.info().is_ok()));
	assert_eq!(ipc.read_file("/from-ti.tns", &mut |_| {}).unwrap(), b"ti");
	assert!(fs_calc.lock().unwrap().list_dir("/").is_ok());
	assert_eq!(h.usb.opens(), opens);
	assert_eq!(h.notes.all().len(), notes, "{:?}", h.notes.summaries());
}

fn wait_ok(mut f: impl FnMut() -> bool) -> bool {
	let deadline = Instant::now() + WAIT;
	while Instant::now() < deadline {
		if f() {
			return true;
		}
		thread::sleep(Duration::from_millis(50));
	}
	false
}

#[test]
fn unplug_during_a_lease_ends_it() {
	let h = bridge_harness();
	let (port, token) = token(&h);
	let (_w, r, _) = hello(port, &token, Op::Watch);
	assert_eq!(r.op, Op::Detached);
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let (mut lease, _) = lease(port, &token);
	h.wait("leased", |d| d.iter().any(|d| d.state == DeviceState::Leased));
	h.usb.bus.detach(id);
	h.gone(id);
	// The shim sees the removal as a failed transfer or a closed connection.
	let mut buf = [0u8; 4096];
	let r = lease.read(&mut buf, Duration::from_secs(5));
	assert!(matches!(r, Err(TransportError::Disconnected)), "{r:?}");
	// Plugged in again: leasable again.
	let (_sim2, id2) = h.attach(Model::NspireCx2TCas);
	h.ready(id2);
	let (_lease, _) = self::lease(port, &token);
}

#[test]
fn shutdown_during_a_lease() {
	let mut h = bridge_harness();
	let (port, token) = token(&h);
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let (mut lease, _) = lease(port, &token);
	h.wait("leased", |d| d.iter().any(|d| d.state == DeviceState::Leased));
	let t0 = Instant::now();
	h.daemon.take().unwrap().shutdown();
	assert!(t0.elapsed() < Duration::from_secs(10));
	let mut buf = [0u8; 4096];
	assert!(lease.read(&mut buf, Duration::from_secs(2)).is_err());
}

#[test]
fn connections_still_authenticating_are_capped() {
	let h = bridge_harness();
	let (port, token) = token(&h);
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	// Eight connections that never say anything occupy every place...
	let silent: Vec<TcpStream> = (0..8)
		.map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap())
		.collect();
	thread::sleep(Duration::from_millis(300));
	// ...so the next one is dropped unread, at once.
	let mut extra = TcpStream::connect(("127.0.0.1", port)).unwrap();
	extra.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
	let t0 = Instant::now();
	let mut b = [0u8; 1];
	assert!(matches!(std::io::Read::read(&mut extra, &mut b), Ok(0) | Err(_)));
	assert!(t0.elapsed() < Duration::from_secs(2));
	// The daemon itself is unaffected.
	assert!(
		nspired::Client::open(&h.socket(), &Selector::Any)
			.unwrap()
			.info()
			.is_ok()
	);
	// Once they go, the bridge serves again.
	drop(silent);
	assert!(wait_ok(|| try_hello(port, &token, Op::Watch).is_ok()));
}

#[test]
fn a_failed_lease_start_or_end_reopens_the_calculator() {
	let h = bridge_harness();
	let (port, token) = token(&h);
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let opens = h.usb.opens();
	// Handing over fails: the lease is refused and the daemon opens the calculator again.
	h.usb.fail_resets.store(1, Ordering::SeqCst);
	let (_s, r, _) = hello(port, &token, Op::Hello);
	assert_eq!(r.status, status::DEVICE_NOT_CONNECTED);
	assert!(wait_ok(|| h.usb.opens() > opens), "reopened");
	h.ready(id);
	let mut ipc = nspired::Client::open(&h.socket(), &Selector::Any).unwrap();
	assert!(wait_ok(|| ipc.info().is_ok()));
	// Taking it back fails: the same.
	let opens = h.usb.opens();
	let (l, _) = lease(port, &token);
	h.wait("leased", |d| d.iter().any(|d| d.state == DeviceState::Leased));
	h.usb.fail_resets.store(1, Ordering::SeqCst);
	drop(l);
	assert!(wait_ok(|| h.usb.opens() > opens), "reopened after the lease");
	h.ready(id);
	assert!(wait_ok(|| ipc.info().is_ok()));
}

#[test]
fn a_busy_interface_when_handing_over_is_retried() {
	let h = bridge_harness();
	let (port, token) = token(&h);
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let opens = h.usb.opens();
	// The kernel still holds interface 0 for the handle just closed: the claim before the reset fails twice.
	sim.set_busy_opens(2);
	let (_l, _) = lease(port, &token);
	h.wait("leased", |d| d.iter().any(|d| d.state == DeviceState::Leased));
	assert_eq!(h.usb.opens(), opens, "not reopened");
}

#[test]
fn a_reconnect_that_succeeds_on_a_retry_is_silent() {
	let h = bridge_harness();
	let (port, token) = token(&h);
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let (mut w, r, _) = hello(port, &token, Op::Watch);
	assert_eq!(r.op, Op::Attached);
	let mut ipc = nspired::Client::open(&h.socket(), &Selector::Any).unwrap();
	let (opens, notes, mounts) = (h.usb.opens(), h.notes.all().len(), h.mounter.log());
	let (l, _) = lease(port, &token);
	h.wait("leased", |d| d.iter().any(|d| d.state == DeviceState::Leased));
	// TI's software closes, and the reconnect finds interface 0 still busy twice.
	sim.set_busy_opens(2);
	drop(l);
	assert!(wait_ok(|| ipc.info().is_ok()));
	assert_eq!(h.notes.all().len(), notes, "{:?}", h.notes.summaries());
	assert_eq!(h.mounter.log(), mounts, "neither unmounted nor mounted again");
	w.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
	assert!(proto::read_frame(&mut w).is_err(), "the bridge watcher saw no change");
	assert_eq!(h.usb.opens(), opens, "not reopened");
}

#[test]
fn a_lasting_busy_after_a_lease_still_ends_in_busy() {
	let h = bridge_harness();
	let (port, token) = token(&h);
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let (l, _) = lease(port, &token);
	h.wait("leased", |d| d.iter().any(|d| d.state == DeviceState::Leased));
	// Another program takes the calculator the moment the lease lets go of it.
	sim.set_open_refusal(Some(OpenRefusal::Busy));
	drop(l);
	let devs = h.wait("busy", |d| d.iter().any(|d| d.state == DeviceState::Busy));
	assert!(devs[0].message.as_deref().unwrap().contains("take over"));
	h.notes.wait_for("in use by another program");
	sim.set_open_refusal(None);
	h.ready(id);
}
