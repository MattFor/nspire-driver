//! The shim's side of the bridge, without any Windows types: one [`Lease`] per `WinUsb_Initialize` handle with
//! its table of pending requests, and the hotplug [`watch`] connection. The `shim` module maps OVERLAPPED
//! structures onto [`Completion`]; tests use channels.

use std::collections::HashMap;
use std::io;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::proto::{self, Header, Interface, Op, ProtoError, status};

/// How long to wait for the TCP connection to 127.0.0.1.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// The most `WinUsb_Initialize` may block TI's caller (connect, handshake and the daemon's answer together); the
/// daemon may reset the handheld before it answers (0.4-5.4 s).
pub(crate) const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

/// Where one request's result goes. Called exactly once, with the state lock held, so an aborted or freed
/// request can never complete after `AbortPipe` / `Free` returned.
pub(crate) trait Completion: Send {
	/// `status`: 0 or an NTSTATUS error. `transferred`: bytes moved. `data`: the bytes read (READ only),
	/// already cut to the requested length.
	fn complete(self: Box<Self>, status: i32, transferred: u32, data: &[u8]);
}

struct Pending {
	ep: u8,
	max: u32,
	done: Box<dyn Completion>,
}

#[derive(Default)]
struct State {
	pending: HashMap<u16, Pending>,
	next_tag: u16,
	/// The connection is gone; new requests fail at once.
	dead: bool,
	/// The lease is being dropped: the connection loss is ours, not the device's.
	closing: bool,
}

impl State {
	fn complete_where(&mut self, status: i32, mut pred: impl FnMut(&Pending) -> bool) {
		let tags: Vec<u16> = self.pending.iter().filter(|(_, p)| pred(p)).map(|(t, _)| *t).collect();
		for t in tags {
			if let Some(p) = self.pending.remove(&t) {
				p.done.complete(status, 0, &[]);
			}
		}
	}
}

/// One open bridge lease: what a `WINUSB_INTERFACE_HANDLE` points to.
pub(crate) struct Lease {
	/// Interface descriptor reported by the daemon.
	pub iface: Interface,
	stream: TcpStream,
	/// Held while a frame goes out. Never needed to close: a write that waits on a stuck daemon ends then.
	send: Mutex<()>,
	state: Arc<Mutex<State>>,
	rx: Mutex<Option<JoinHandle<()>>>,
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
	m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Connect and run the mutual handshake for `op` ([`Op::Hello`] or [`Op::Watch`]), all by `deadline`; returns
/// the stream and the daemon's answer. A daemon that cannot prove it knows the token gives
/// `STATUS_ACCESS_DENIED`.
fn connect(addr: SocketAddr, token: &str, op: Op, deadline: Instant) -> Result<(TcpStream, Header, Vec<u8>), i32> {
	let nc = |_| status::DEVICE_NOT_CONNECTED;
	let left = deadline
		.saturating_duration_since(Instant::now())
		.max(Duration::from_millis(1));
	let s = TcpStream::connect_timeout(&addr, left.min(CONNECT_TIMEOUT)).map_err(nc)?;
	s.set_nodelay(true).map_err(nc)?;
	let (h, payload) = proto::client_handshake(&s, op, token, deadline).map_err(|e| match e {
		ProtoError::AuthFailed => status::ACCESS_DENIED,
		_ => status::DEVICE_NOT_CONNECTED,
	})?;
	if h.status < 0 {
		return Err(h.status);
	}
	s.set_read_timeout(None).map_err(nc)?;
	s.set_write_timeout(None).map_err(nc)?;
	Ok((s, h, payload))
}

impl Lease {
	/// `WinUsb_Initialize`: connect and authenticate by `deadline`, start the receive thread. `on_lost` runs once
	/// if the connection drops for any reason other than dropping the lease (unplug, daemon restart). Errors are
	/// NTSTATUS values.
	pub fn open(
		addr: SocketAddr,
		token: &str,
		deadline: Instant,
		on_lost: Box<dyn FnOnce() + Send>,
	) -> Result<Lease, i32> {
		let (s, h, payload) = connect(addr, token, Op::Hello, deadline)?;
		if h.op != Op::Hello {
			return Err(status::DEVICE_NOT_CONNECTED);
		}
		let iface = Interface::decode(&payload).map_err(|_| status::DEVICE_NOT_CONNECTED)?;
		let rx_stream = s.try_clone().map_err(|_| status::DEVICE_NOT_CONNECTED)?;
		let state = Arc::new(Mutex::new(State {
			next_tag: 1,
			..State::default()
		}));
		let st = state.clone();
		let rx = std::thread::Builder::new()
			.name("nspire-wine rx".into())
			.spawn(move || receive(rx_stream, st, on_lost))
			.map_err(|_| status::UNSUCCESSFUL)?;
		Ok(Lease {
			iface,
			stream: s,
			send: Mutex::new(()),
			state,
			rx: Mutex::new(Some(rx)),
		})
	}

	/// `WinUsb_Free`: close the connection and wait for the receive thread, which cancels anything still pending.
	/// Later calls do nothing. Never call it from the receive thread.
	pub fn close(&self) {
		lock(&self.state).closing = true;
		let _ = self.stream.shutdown(Shutdown::Both);
		#[cfg(windows)]
		crate::shim::cancel_io(&self.stream);
		let rx = self.rx.lock().unwrap_or_else(|e| e.into_inner()).take();
		if let Some(rx) = rx {
			let _ = rx.join();
		}
	}

	fn send(&self, h: Header, payload: &[u8]) -> io::Result<()> {
		let _one = self.send.lock().unwrap_or_else(|e| e.into_inner());
		proto::write_frame(&mut &self.stream, h, payload)
	}

	/// Queue a request; `done` runs when the daemon answers, on abort, or on disconnect. `Err` (an NTSTATUS)
	/// means it was not queued and `done` will never run.
	fn submit(&self, op: Op, ep: u8, max: u32, payload: &[u8], done: Box<dyn Completion>) -> Result<(), i32> {
		let tag = {
			let mut st = lock(&self.state);
			if st.dead {
				return Err(status::DEVICE_NOT_CONNECTED);
			}
			// Tag 0 is never used, so 65 535 pending requests take every tag.
			if st.pending.len() >= usize::from(u16::MAX) {
				return Err(status::INSUFFICIENT_RESOURCES);
			}
			let mut tag = st.next_tag;
			while tag == 0 || st.pending.contains_key(&tag) {
				tag = tag.wrapping_add(1);
			}
			st.next_tag = tag.wrapping_add(1);
			st.pending.insert(tag, Pending { ep, max, done });
			tag
		};
		let h = Header {
			tag,
			..Header::new(op, ep)
		};
		if self.send(h, payload).is_err() {
			// The receive thread may already have failed it; otherwise it is ours to fail.
			if let Some(p) = lock(&self.state).pending.remove(&tag) {
				p.done.complete(status::DEVICE_NOT_CONNECTED, 0, &[]);
			}
		}
		Ok(())
	}

	/// `WinUsb_ReadPipe`: one bulk IN transfer of up to `max` bytes.
	pub fn read(&self, ep: u8, max: u32, done: Box<dyn Completion>) -> Result<(), i32> {
		self.submit(Op::Read, ep, max, &max.to_le_bytes(), done)
	}

	/// `WinUsb_WritePipe`: one bulk OUT transfer; `data` is sent before this returns.
	pub fn write(&self, ep: u8, data: &[u8], done: Box<dyn Completion>) -> Result<(), i32> {
		let max = u32::try_from(data.len())
			.ok()
			.filter(|&n| n <= proto::MAX_PAYLOAD)
			.ok_or(status::INVALID_PARAMETER)?;
		self.submit(Op::Write, ep, max, data, done)
	}

	/// `WinUsb_AbortPipe`: complete every pending request on `ep` with `STATUS_CANCELLED` now, then tell the
	/// daemon; its late replies are dropped by tag.
	pub fn abort(&self, ep: u8) {
		lock(&self.state).complete_where(status::CANCELLED, |p| p.ep == ep);
		let _ = self.send(Header::new(Op::Abort, ep), &[]);
	}

	/// `WinUsb_SetPipePolicy`, forwarded.
	pub fn policy(&self, ep: u8, kind: u32, value: u32) -> Result<(), i32> {
		if lock(&self.state).dead {
			return Err(status::DEVICE_NOT_CONNECTED);
		}
		let mut p = kind.to_le_bytes().to_vec();
		p.extend_from_slice(&value.to_le_bytes());
		self.send(Header::new(Op::Policy, ep), &p)
			.map_err(|_| status::DEVICE_NOT_CONNECTED)
	}
}

impl Drop for Lease {
	fn drop(&mut self) {
		self.close();
	}
}

/// Receive thread: route replies to their requests until the connection ends.
fn receive(mut s: TcpStream, state: Arc<Mutex<State>>, on_lost: Box<dyn FnOnce() + Send>) {
	while let Ok((h, data)) = proto::read_frame(&mut s) {
		if !matches!(h.op, Op::Read | Op::Write) {
			continue;
		}
		let mut st = lock(&state);
		// Unknown tags are late replies to aborted requests.
		if let Some(p) = st.pending.remove(&h.tag) {
			if h.status < 0 {
				p.done.complete(h.status, 0, &[]);
			} else if h.op == Op::Read {
				let n = data.len().min(p.max as usize);
				p.done.complete(0, n as u32, &data[..n]);
			} else {
				p.done.complete(0, (h.status as u32).min(p.max), &[]);
			}
		}
	}
	let mut st = lock(&state);
	st.dead = true;
	let lost = !st.closing;
	st.complete_where(
		if lost {
			status::DEVICE_NOT_CONNECTED
		} else {
			status::CANCELLED
		},
		|_| true,
	);
	drop(st);
	if lost {
		on_lost();
	}
}

/// Open the hotplug event connection. The first event (the current state) arrives through [`next_event`].
pub(crate) fn watch(addr: SocketAddr, token: &str) -> Result<(TcpStream, bool), i32> {
	let (s, h, _) = connect(addr, token, Op::Watch, Instant::now() + OPEN_TIMEOUT)?;
	match h.op {
		Op::Attached => Ok((s, true)),
		Op::Detached => Ok((s, false)),
		_ => Err(status::INVALID_PARAMETER),
	}
}

/// Wait for the next hotplug event: `true` attached, `false` detached. `Err` when the connection ends.
pub(crate) fn next_event(s: &mut TcpStream) -> Result<bool, proto::ProtoError> {
	loop {
		match proto::read_frame(s)?.0.op {
			Op::Attached => return Ok(true),
			Op::Detached => return Ok(false),
			_ => {}
		}
	}
}

#[cfg(test)]
pub(crate) mod tests {
	use super::*;
	use std::net::TcpListener;
	use std::sync::mpsc::{self, Receiver, Sender};

	pub(crate) const TOKEN: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

	/// What a completion reports: status, bytes transferred, data.
	pub(crate) type Done = (i32, u32, Vec<u8>);

	/// Completion that reports into a channel.
	pub(crate) struct Chan(pub Sender<Done>);

	impl Completion for Chan {
		fn complete(self: Box<Self>, status: i32, transferred: u32, data: &[u8]) {
			let _ = self.0.send((status, transferred, data.to_vec()));
		}
	}

	pub(crate) fn chan() -> (Box<Chan>, Receiver<Done>) {
		let (tx, rx) = mpsc::channel();
		(Box::new(Chan(tx)), rx)
	}

	pub(crate) fn soon() -> Instant {
		Instant::now() + Duration::from_secs(5)
	}

	fn open(addr: SocketAddr) -> Result<Lease, i32> {
		Lease::open(addr, TOKEN, soon(), Box::new(|| {}))
	}

	fn cx2() -> Interface {
		Interface::decode(&[0xFF, 2, 0, 2, 0x81, 2, 0, 2, 0x01, 2, 0, 2]).unwrap()
	}

	/// A scripted daemon: accepts one lease and hands the authenticated stream to `script`.
	fn mock(script: impl FnOnce(TcpStream) + Send + 'static) -> SocketAddr {
		let l = TcpListener::bind("127.0.0.1:0").unwrap();
		let addr = l.local_addr().unwrap();
		std::thread::spawn(move || {
			let (mut s, _) = l.accept().unwrap();
			assert_eq!(proto::server_handshake(&s, TOKEN, soon()).unwrap(), Op::Hello);
			proto::write_frame(&mut s, Header::new(Op::Hello, 0), &cx2().encode()).unwrap();
			script(s);
		});
		addr
	}

	fn reply(s: &mut TcpStream, op: Op, tag: u16, status: i32, data: &[u8]) {
		let h = Header {
			op,
			ep: if op == Op::Read { 0x81 } else { 1 },
			tag,
			status,
		};
		proto::write_frame(s, h, data).unwrap();
	}

	const T: Duration = Duration::from_secs(5);

	#[test]
	fn read_and_write_complete() {
		let addr = mock(|mut s| {
			let (r, p) = proto::read_frame(&mut s).unwrap();
			assert_eq!((r.op, r.ep, proto::parse_u32(&p).unwrap()), (Op::Read, 0x81, 4));
			let (w, data) = proto::read_frame(&mut s).unwrap();
			assert_eq!((w.op, w.ep, data.as_slice()), (Op::Write, 0x01, &b"ping"[..]));
			reply(&mut s, Op::Write, w.tag, 4, &[]);
			// More data than asked for is cut to the request's length.
			reply(&mut s, Op::Read, r.tag, 6, b"pong!!");
			let _ = proto::read_frame(&mut s);
		});
		let (lost_tx, lost_rx) = mpsc::channel();
		let lease = Lease::open(addr, TOKEN, soon(), Box::new(move || lost_tx.send(()).unwrap())).unwrap();
		assert_eq!(lease.iface, cx2());
		let (rd, rd_rx) = chan();
		lease.read(0x81, 4, rd).unwrap();
		let (wr, wr_rx) = chan();
		lease.write(0x01, b"ping", wr).unwrap();
		assert_eq!(wr_rx.recv_timeout(T).unwrap(), (0, 4, vec![]));
		assert_eq!(rd_rx.recv_timeout(T).unwrap(), (0, 4, b"pong".to_vec()));
		drop(lease);
		assert!(lost_rx.try_recv().is_err(), "closing is not a device loss");
	}

	#[test]
	fn abort_cancels_and_drops_late_reply() {
		let (go_tx, go_rx) = mpsc::channel::<()>();
		let addr = mock(move |mut s| {
			let (r, _) = proto::read_frame(&mut s).unwrap();
			let (a, _) = proto::read_frame(&mut s).unwrap();
			assert_eq!((a.op, a.ep), (Op::Abort, 0x81));
			// Late answers to the aborted read: data, then the daemon's own CANCELLED. Both must be dropped.
			reply(&mut s, Op::Read, r.tag, 3, b"old");
			reply(&mut s, Op::Read, r.tag, status::CANCELLED, &[]);
			let (r2, _) = proto::read_frame(&mut s).unwrap();
			assert_ne!(r2.tag, r.tag, "a tag is not reused while its late reply may still come");
			go_rx.recv().unwrap();
			reply(&mut s, Op::Read, r2.tag, 3, b"new");
			let _ = proto::read_frame(&mut s);
		});
		let lease = Lease::open(addr, TOKEN, soon(), Box::new(|| {})).unwrap();
		let (rd, rd_rx) = chan();
		lease.read(0x81, 4096, rd).unwrap();
		lease.abort(0x81);
		assert_eq!(
			rd_rx.try_recv().unwrap(),
			(status::CANCELLED, 0, vec![]),
			"completed before abort returns"
		);
		let (rd2, rd2_rx) = chan();
		lease.read(0x81, 4096, rd2).unwrap();
		go_tx.send(()).unwrap();
		assert_eq!(rd2_rx.recv_timeout(T).unwrap(), (0, 3, b"new".to_vec()));
		assert!(rd_rx.try_recv().is_err(), "a completion runs exactly once");
		drop(lease);
	}

	#[test]
	fn close_while_shared_cancels_and_refuses() {
		let addr = mock(|mut s| {
			let _read = proto::read_frame(&mut s).unwrap();
			while proto::read_frame(&mut s).is_ok() {}
		});
		let (lost_tx, lost_rx) = mpsc::channel();
		let lease = Arc::new(Lease::open(addr, TOKEN, soon(), Box::new(move || lost_tx.send(()).unwrap())).unwrap());
		let (rd, rd_rx) = chan();
		lease.read(0x81, 64, rd).unwrap();
		// Another thread still holds the lease, as a ReadPipe racing WinUsb_Free does.
		let other = Arc::clone(&lease);
		lease.close();
		assert_eq!(
			rd_rx.try_recv().unwrap(),
			(status::CANCELLED, 0, vec![]),
			"done before close returns"
		);
		let (rd2, _) = chan();
		assert_eq!(other.read(0x81, 64, rd2), Err(status::DEVICE_NOT_CONNECTED));
		lease.close();
		drop(other);
		assert!(lost_rx.try_recv().is_err(), "closing is not a device loss");
	}

	#[test]
	fn abort_only_touches_its_pipe() {
		let addr = mock(|mut s| {
			let _read = proto::read_frame(&mut s).unwrap();
			let (w, _) = proto::read_frame(&mut s).unwrap();
			let _abort = proto::read_frame(&mut s).unwrap();
			reply(&mut s, Op::Write, w.tag, 2, &[]);
			let _ = proto::read_frame(&mut s);
		});
		let lease = Lease::open(addr, TOKEN, soon(), Box::new(|| {})).unwrap();
		let (rd, rd_rx) = chan();
		lease.read(0x81, 64, rd).unwrap();
		let (wr, wr_rx) = chan();
		lease.write(0x01, b"hi", wr).unwrap();
		lease.abort(0x81);
		assert_eq!(rd_rx.try_recv().unwrap().0, status::CANCELLED);
		assert_eq!(wr_rx.recv_timeout(T).unwrap(), (0, 2, vec![]));
		drop(lease);
	}

	#[test]
	fn disconnect_fails_pending_and_reports_loss() {
		let addr = mock(|mut s| {
			let _ = proto::read_frame(&mut s).unwrap();
			// Unplug: the daemon closes the lease.
		});
		let (lost_tx, lost_rx) = mpsc::channel();
		let lease = Lease::open(addr, TOKEN, soon(), Box::new(move || lost_tx.send(()).unwrap())).unwrap();
		let (rd, rd_rx) = chan();
		lease.read(0x81, 4096, rd).unwrap();
		assert_eq!(
			rd_rx.recv_timeout(T).unwrap(),
			(status::DEVICE_NOT_CONNECTED, 0, vec![])
		);
		lost_rx.recv_timeout(T).unwrap();
		let (rd, _) = chan();
		assert_eq!(lease.read(0x81, 4096, rd), Err(status::DEVICE_NOT_CONNECTED));
		assert_eq!(
			lease.policy(0x01, proto::policy::SHORT_PACKET_TERMINATE, 1),
			Err(status::DEVICE_NOT_CONNECTED)
		);
		drop(lease);
	}

	#[test]
	fn close_cancels_pending() {
		let addr = mock(|mut s| while proto::read_frame(&mut s).is_ok() {});
		let (lost_tx, lost_rx) = mpsc::channel();
		let lease = Lease::open(addr, TOKEN, soon(), Box::new(move || lost_tx.send(()).unwrap())).unwrap();
		let (rd, rd_rx) = chan();
		lease.read(0x81, 4096, rd).unwrap();
		drop(lease);
		assert_eq!(rd_rx.try_recv().unwrap(), (status::CANCELLED, 0, vec![]));
		assert!(lost_rx.try_recv().is_err());
	}

	/// `WinUsb_Free` ends while another thread's write waits on a daemon that reads nothing.
	#[test]
	fn close_ends_a_write_that_the_daemon_never_reads() {
		let (stop_tx, stop_rx) = mpsc::channel::<()>();
		let addr = mock(move |_s| {
			let _ = stop_rx.recv();
		});
		let lease = Arc::new(open(addr).unwrap());
		let writer = {
			let lease = Arc::clone(&lease);
			std::thread::spawn(move || {
				let chunk = vec![0; proto::MAX_PAYLOAD as usize];
				while lease.write(0x01, &chunk, chan().0).is_ok() {}
			})
		};
		// Time for the socket buffers to fill.
		std::thread::sleep(Duration::from_millis(300));
		let (closed_tx, closed_rx) = mpsc::channel();
		std::thread::spawn(move || {
			lease.close();
			let _ = closed_tx.send(());
		});
		assert!(closed_rx.recv_timeout(T).is_ok(), "close waits for the blocked write");
		writer.join().unwrap();
		drop(stop_tx);
	}

	/// With every tag in use, a request is refused at once instead of looping forever under the state lock.
	#[test]
	fn a_full_tag_space_refuses_the_request() {
		struct Nop;
		impl Completion for Nop {
			fn complete(self: Box<Self>, _: i32, _: u32, _: &[u8]) {}
		}
		let addr = mock(|mut s| while proto::read_frame(&mut s).is_ok() {});
		let lease = open(addr).unwrap();
		for _ in 0..u16::MAX {
			lease.read(0x81, 64, Box::new(Nop)).unwrap();
		}
		let (rd, _) = chan();
		assert_eq!(lease.read(0x81, 64, rd).unwrap_err(), status::INSUFFICIENT_RESOURCES);
		lease.abort(0x81);
		let (rd, _) = chan();
		lease.read(0x81, 64, rd).unwrap();
	}

	#[test]
	fn policy_is_forwarded() {
		let (tx, rx) = mpsc::channel();
		let addr = mock(move |mut s| {
			let (h, p) = proto::read_frame(&mut s).unwrap();
			tx.send((h.op, h.ep, proto::parse_u32_pair(&p).unwrap())).unwrap();
			let _ = proto::read_frame(&mut s);
		});
		let lease = Lease::open(addr, TOKEN, soon(), Box::new(|| {})).unwrap();
		lease.policy(0x01, proto::policy::SHORT_PACKET_TERMINATE, 1).unwrap();
		assert_eq!(rx.recv_timeout(T).unwrap(), (Op::Policy, 0x01, (1, 1)));
		drop(lease);
	}

	#[test]
	fn refused_open_reports_the_status() {
		for refusal in [status::DEVICE_BUSY, status::DEVICE_NOT_CONNECTED, status::ACCESS_DENIED] {
			let l = TcpListener::bind("127.0.0.1:0").unwrap();
			let addr = l.local_addr().unwrap();
			std::thread::spawn(move || {
				let (mut s, _) = l.accept().unwrap();
				proto::server_handshake(&s, TOKEN, soon()).unwrap();
				let h = Header {
					status: refusal,
					..Header::new(Op::Hello, 0)
				};
				proto::write_frame(&mut s, h, &[]).unwrap();
			});
			assert_eq!(open(addr).err(), Some(refusal));
		}
		// Nobody listening.
		let addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
		assert_eq!(open(addr).err(), Some(status::DEVICE_NOT_CONNECTED));
	}

	#[test]
	fn open_is_bounded_and_rejects_impostors() {
		// A daemon that accepts and never answers: the open gives up at its deadline, not later.
		let l = TcpListener::bind("127.0.0.1:0").unwrap();
		let addr = l.local_addr().unwrap();
		std::thread::spawn(move || {
			let (_s, _) = l.accept().unwrap();
			std::thread::sleep(Duration::from_secs(5));
		});
		let t0 = Instant::now();
		let r = Lease::open(addr, TOKEN, t0 + Duration::from_millis(500), Box::new(|| {}));
		assert_eq!(r.err(), Some(status::DEVICE_NOT_CONNECTED));
		assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
		// A daemon with another token (e.g. squatting on a crashed daemon's port).
		let l = TcpListener::bind("127.0.0.1:0").unwrap();
		let addr = l.local_addr().unwrap();
		std::thread::spawn(move || {
			let (s, _) = l.accept().unwrap();
			let other = "1111111111111111111111111111111111111111111111111111111111111111";
			let _ = proto::server_handshake(&s, other, soon());
		});
		assert_eq!(open(addr).err(), Some(status::ACCESS_DENIED));
	}

	#[test]
	fn tags_are_unique_while_pending() {
		let (tx, rx) = mpsc::channel();
		let addr = mock(move |mut s| {
			let mut tags = Vec::new();
			for _ in 0..3 {
				tags.push(proto::read_frame(&mut s).unwrap().0.tag);
			}
			tx.send(tags).unwrap();
			let _ = proto::read_frame(&mut s);
		});
		let lease = Lease::open(addr, TOKEN, soon(), Box::new(|| {})).unwrap();
		lock(&lease.state).next_tag = u16::MAX;
		for _ in 0..3 {
			let (rd, _rx) = chan();
			lease.read(0x81, 64, rd).unwrap();
		}
		let tags = rx.recv_timeout(T).unwrap();
		assert_eq!(tags, vec![u16::MAX, 1, 2], "tag 0 is skipped on wrap-around");
		drop(lease);
	}
}
