//! The daemon side of the bridge, over any [`nspire_link::Transport`] (wine-bridge.md §4.5).
//!
//! Building blocks for `nspired` (and the `bridge-forwarder` example): the [`TokenFile`], [`peer_uid`] and the
//! [`handshake`] of a new connection (bounded by [`HANDSHAKE_TIMEOUT`] in total, no allocation before it has
//! checked the request's size), [`grant`] / [`refuse`] for a lease, [`run_lease`] which moves raw bulk
//! transfers until the client or the device goes away, and [`Watchers`] for hotplug events. Device ownership
//! (which handheld, the exclusive lease, ending the daemon's own NNSE session first) and the accept loop's
//! limits (how many connections may be in the handshake at once, backoff after accept errors) stay with the
//! caller.
//!
//! The bridge passes bytes through unchanged in both directions, only spacing key presses 250 ms apart
//! ([`nspire_link::KEY_PAUSE`]) as TI's software does itself: TI's connector speaks NNSE itself, including
//! the calculator's padding byte after IN frames that are a multiple of 64 bytes (protocol.md §2.6). The one
//! USB-level behaviour WinUSB adds, `SHORT_PACKET_TERMINATE`, comes from the transport: [`nspire_link::Transport`]
//! always terminates an OUT transfer that is a multiple of the packet size with a zero-length packet.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::fs;
use std::io::{self, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, trace, warn};
use nspire_link::{Transport, TransportError};

use crate::proto::{self, Header, Interface, Op, ProtoError, policy, status};

/// The most a new connection may spend in [`handshake`], in total.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// A lease reply the client does not take within this time ends the lease.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// Requests queued between a lease's reader and its I/O loop. When full, the reader stops reading the socket, so
/// TCP pushes back on the client and the daemon's memory stays bounded (at most this many payloads).
const QUEUE: usize = 64;
/// While a READ is pending, how long one transport read waits before queued requests get a turn.
// ponytail: polling, because `Transport::read` cannot be interrupted; at most this much latency per OUT frame.
const READ_POLL: Duration = Duration::from_millis(5);
/// OUT timeout while the pipe has no `PIPE_TRANSFER_TIMEOUT` (WinUSB would wait forever; a stuck CX II never
/// accepts the data anyway).
const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

fn hex(data: &[u8]) -> String {
	if data.is_empty() {
		return "-".into();
	}
	let mut out: String = data.iter().take(32).map(|b| format!("{b:02x}")).collect();
	if data.len() > 32 {
		out.push_str("..");
	}
	out
}

fn transfer_trace_line(
	elapsed: Duration,
	event: &str,
	ep: u8,
	tag: u16,
	len: usize,
	result: impl std::fmt::Display,
	data: &[u8],
) -> String {
	format!(
		"t=+{:.6}s {event} ep={ep:#04x} tag={tag} len={len} result={result} data={}",
		elapsed.as_secs_f64(),
		hex(data)
	)
}

macro_rules! wine_transfer_trace {
	($since:expr, $($args:tt)*) => {
		trace!(target: "nspire_wine", "{}", transfer_trace_line($since.elapsed(), $($args)*));
	};
}

/// A [`Transport`] that copies every completed transfer, whole, to `out`: one line `t=+SECONDS OUT|IN LEN HEX`
/// each. `nspired` wraps a lease's transport in it when `NSPIRED_WINE_CAPTURE` names a file, which records all
/// that TI's software and the handheld exchange (wine-bridge.md §4.5, "Transfer trace").
pub struct Capture<'a, T: ?Sized, W> {
	inner: &'a mut T,
	out: W,
	started: Instant,
}

impl<'a, T: Transport + ?Sized, W: Write + Send> Capture<'a, T, W> {
	/// Capture the transfers of `inner` into `out`.
	pub fn new(inner: &'a mut T, out: W) -> Self {
		Capture {
			inner,
			out,
			started: Instant::now(),
		}
	}

	fn log(&mut self, dir: &str, data: &[u8]) {
		let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
		let hex = if hex.is_empty() { "-".into() } else { hex };
		let t = self.started.elapsed().as_secs_f64();
		// A failed write costs the capture line, never the lease.
		let _ = writeln!(self.out, "t=+{t:.6}s {dir} {} {hex}", data.len());
	}
}

impl<T: Transport + ?Sized, W: Write + Send> Transport for Capture<'_, T, W> {
	fn family(&self) -> nspire_link::Family {
		self.inner.family()
	}

	fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), TransportError> {
		self.inner.write(data, timeout)?;
		self.log("OUT", data);
		Ok(())
	}

	fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, TransportError> {
		let n = self.inner.read(buf, timeout)?;
		self.log("IN", &buf[..n]);
		Ok(n)
	}

	fn sleep(&mut self, d: Duration) {
		self.inner.sleep(d);
	}

	fn reset(&mut self) -> Result<(), TransportError> {
		self.inner.reset()
	}
}

/// `$XDG_RUNTIME_DIR/nspired/wine-bridge`, where the shim looks for the port and token.
pub fn default_token_path() -> Option<PathBuf> {
	std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join(proto::TOKEN_FILE))
}

/// The token file: `<port> <token>` with a fresh random token, mode 0600, removed on drop.
#[derive(Debug)]
pub struct TokenFile {
	path: PathBuf,
	token: String,
}

impl TokenFile {
	/// Write the file atomically (its directory is created with mode 0700).
	pub fn create(path: &Path, port: u16) -> io::Result<TokenFile> {
		let mut raw = [0u8; 32];
		getrandom::fill(&mut raw).map_err(|e| io::Error::other(e.to_string()))?;
		let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
		if let Some(dir) = path.parent() {
			fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
		}
		let tmp = path.with_extension("tmp");
		let _ = fs::remove_file(&tmp);
		let mut f = fs::OpenOptions::new()
			.write(true)
			.create_new(true)
			.mode(0o600)
			.open(&tmp)?;
		f.write_all(proto::format_token_file(port, &token).as_bytes())?;
		fs::rename(&tmp, path)?;
		Ok(TokenFile {
			path: path.to_owned(),
			token,
		})
	}

	/// The token clients must send.
	pub fn token(&self) -> &str {
		&self.token
	}

	/// Where the file is.
	pub fn path(&self) -> &Path {
		&self.path
	}
}

impl Drop for TokenFile {
	fn drop(&mut self) {
		let _ = fs::remove_file(&self.path);
	}
}

/// What an authenticated connection asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
	/// [`Op::Hello`]: a raw lease on the handheld. Answer with [`grant`] + [`run_lease`], or [`refuse`].
	Lease,
	/// [`Op::Watch`]: hotplug events. Hand the stream to [`Watchers::add`] (or [`refuse`]).
	Watch,
}

/// Authenticate a new connection with the mutual challenge-response of [`proto::server_handshake`] (neither
/// side sends the token), all within [`HANDSHAKE_TIMEOUT`]. A wrong op, size, version or proof is answered with
/// `STATUS_INVALID_PARAMETER`, `STATUS_REVISION_MISMATCH` or `STATUS_ACCESS_DENIED` and returned as an error;
/// drop the stream then.
pub fn handshake(s: &mut TcpStream, token: &str) -> Result<Request, ProtoError> {
	s.set_nodelay(true)?;
	let op = proto::server_handshake(s, token, Instant::now() + HANDSHAKE_TIMEOUT)?;
	s.set_read_timeout(None)?;
	s.set_write_timeout(None)?;
	Ok(if op == Op::Watch {
		Request::Watch
	} else {
		Request::Lease
	})
}

/// The UID that owns the other end of a loopback connection (from `/proc/net/tcp`), so the accept loop can
/// refuse other local users before the handshake.
pub fn peer_uid(s: &TcpStream) -> io::Result<u32> {
	let hex = |a: SocketAddr| match a {
		SocketAddr::V4(v) => Ok(format!("{:08X}:{:04X}", u32::from_ne_bytes(v.ip().octets()), v.port())),
		SocketAddr::V6(_) => Err(io::Error::new(
			io::ErrorKind::Unsupported,
			"the bridge listens on IPv4 only",
		)),
	};
	// The peer's socket is the entry whose local address is our peer and whose remote address is us.
	let (theirs, ours) = (hex(s.peer_addr()?)?, hex(s.local_addr()?)?);
	for line in fs::read_to_string("/proc/net/tcp")?.lines().skip(1) {
		let f: Vec<&str> = line.split_whitespace().collect();
		if f.len() > 7 && f[1] == theirs && f[2] == ours {
			return f[7]
				.parse()
				.map_err(|_| io::Error::other("unreadable uid in /proc/net/tcp"));
		}
	}
	Err(io::Error::new(
		io::ErrorKind::NotFound,
		"peer socket not in /proc/net/tcp",
	))
}

/// Turn a request down with an NTSTATUS: `STATUS_DEVICE_NOT_CONNECTED` (no handheld) or `STATUS_DEVICE_BUSY`
/// (already leased).
pub fn refuse(s: &mut TcpStream, req: Request, code: i32) -> io::Result<()> {
	let op = match req {
		Request::Lease => Op::Hello,
		Request::Watch => Op::Watch,
	};
	proto::write_frame(
		s,
		Header {
			status: code,
			..Header::new(op, 0)
		},
		&[],
	)
}

/// Accept a lease: the HELLO reply with the interface descriptor of the handheld's configuration 1.
pub fn grant(s: &mut TcpStream, iface: &Interface) -> io::Result<()> {
	proto::write_frame(s, Header::new(Op::Hello, 0), &iface.encode())
}

/// Hotplug subscribers and the state they were last told. Never blocks the caller: events go out with
/// non-blocking writes, and a watcher that closed its end, or whose socket cannot take an event at once, is
/// dropped. Closed watchers are pruned on every [`Watchers::add`] and [`Watchers::set`], so they never pile up.
#[derive(Debug, Default)]
pub struct Watchers {
	inner: Mutex<(bool, Vec<TcpStream>)>,
}

impl Watchers {
	/// Subscribe an authenticated [`Request::Watch`] stream; it gets the current state at once.
	pub fn add(&self, s: TcpStream) {
		let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
		g.1.retain(open);
		if s.set_nonblocking(true).is_ok() && send_event(&s, g.0) {
			g.1.push(s);
		}
	}

	/// Record whether a handheld is available and tell every watcher if that changed.
	pub fn set(&self, attached: bool) {
		let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
		if g.0 != attached {
			g.0 = attached;
			debug!("wine bridge: telling {} watcher(s): attached={attached}", g.1.len());
			g.1.retain(|s| open(s) && send_event(s, attached));
		}
	}

	#[cfg(test)]
	fn len(&self) -> usize {
		self.inner.lock().unwrap_or_else(|e| e.into_inner()).1.len()
	}
}

/// A watcher never sends after the handshake: EOF or data means it is gone or broken.
fn open(s: &TcpStream) -> bool {
	matches!(s.peek(&mut [0u8; 1]), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
}

/// One event in one non-blocking write; anything short of the whole frame drops the watcher.
fn send_event(s: &TcpStream, attached: bool) -> bool {
	let op = if attached { Op::Attached } else { Op::Detached };
	let frame = Header::new(op, 0).encode(0);
	matches!((&mut &*s).write(&frame), Ok(n) if n == frame.len())
}

/// Why [`run_lease`] returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseEnd {
	/// The shim closed the connection (`WinUsb_Free`, TI software exit) or broke the protocol.
	ClientGone,
	/// The transport reported the handheld gone; the connection was closed so the shim sees the removal.
	DeviceLost,
}

/// Serve one granted lease: READ / WRITE / ABORT / POLICY against `transport` until the client disconnects,
/// stops taking replies for [`REPLY_TIMEOUT`], or the handheld is lost. `iface` must be what [`grant`] sent. The
/// connection is closed on return.
pub fn run_lease<T: Transport + ?Sized>(s: TcpStream, transport: &mut T, iface: &Interface) -> LeaseEnd {
	let started = Instant::now();
	wine_transfer_trace!(started, "LEASE started", 0, 0, 0, "open", &[]);
	let (tx, rx) = mpsc::sync_channel(QUEUE);
	let end = match (s.try_clone(), s.set_write_timeout(Some(REPLY_TIMEOUT))) {
		(Ok(r), Ok(())) => {
			let request_started = started;
			let reader = thread::spawn(move || requests(r, tx, request_started));
			// `serve` owns the receiver: dropping it releases a reader blocked on a full queue.
			let Err(end) = serve(&s, rx, transport, iface, started);
			let _ = s.shutdown(Shutdown::Both);
			let _ = reader.join();
			end
		}
		_ => LeaseEnd::ClientGone,
	};
	wine_transfer_trace!(started, "LEASE ended", 0, 0, 0, format!("{end:?}"), &[]);
	debug!("wine bridge lease ended: {end:?}");
	end
}

enum Req {
	Read { ep: u8, tag: u16, max: u32 },
	Write { ep: u8, tag: u16, data: Vec<u8> },
	Abort(u8),
	Policy { ep: u8, kind: u32, value: u32 },
	Invalid(Header),
}

/// Reader thread: decode requests; a protocol error ends the lease like a disconnect.
fn requests(mut s: TcpStream, tx: SyncSender<Req>, started: Instant) {
	loop {
		let (h, p) = match proto::read_frame(&mut s) {
			Ok(f) => f,
			Err(ProtoError::Io(_)) => return,
			Err(e) => {
				warn!("wine bridge: {e}; closing the lease");
				return;
			}
		};
		let req = match h.op {
			Op::Read => match proto::parse_u32(&p) {
				Ok(max) => {
					wine_transfer_trace!(started, "ReadPipe received", h.ep, h.tag, max as usize, "queued", &[]);
					Req::Read {
						ep: h.ep,
						tag: h.tag,
						max,
					}
				}
				Err(_) => Req::Invalid(h),
			},
			Op::Write => {
				wine_transfer_trace!(started, "WritePipe received", h.ep, h.tag, p.len(), "queued", &p);
				Req::Write {
					ep: h.ep,
					tag: h.tag,
					data: p,
				}
			}
			Op::Abort => {
				wine_transfer_trace!(started, "AbortPipe received", h.ep, 0, 0, "queued", &[]);
				Req::Abort(h.ep)
			}
			Op::Policy => match proto::parse_u32_pair(&p) {
				Ok((kind, value)) => {
					wine_transfer_trace!(
						started,
						"SetPipePolicy received",
						h.ep,
						0,
						p.len(),
						format!("kind={kind} value={value}"),
						&p
					);
					Req::Policy { ep: h.ep, kind, value }
				}
				Err(_) => continue,
			},
			_ => {
				wine_transfer_trace!(
					started,
					"unsupported bridge request",
					h.ep,
					h.tag,
					p.len(),
					format!("op={:?}", h.op),
					&p
				);
				Req::Invalid(h)
			}
		};
		if tx.send(req).is_err() {
			return;
		}
	}
}

fn answer(started: Instant, s: &TcpStream, op: Op, ep: u8, tag: u16, code: i32, data: &[u8]) -> Result<(), LeaseEnd> {
	wine_transfer_trace!(
		started,
		"bridge reply",
		ep,
		tag,
		data.len(),
		format!("op={op:?} status={code:#x}"),
		data
	);
	proto::write_frame(
		&mut &*s,
		Header {
			op,
			ep,
			tag,
			status: code,
		},
		data,
	)
	.map_err(|_| LeaseEnd::ClientGone)
}

struct PendingRead {
	ep: u8,
	tag: u16,
	max: u32,
	deadline: Option<Instant>,
}

fn serve<T: Transport + ?Sized>(
	s: &TcpStream,
	rx: Receiver<Req>,
	transport: &mut T,
	iface: &Interface,
	started: Instant,
) -> Result<Infallible, LeaseEnd> {
	let bulk = |in_dir: bool| {
		iface
			.endpoints
			.iter()
			.find(|e| (e.address & 0x80 != 0) == in_dir && e.attributes & 3 == 2)
			.map(|e| e.address)
	};
	let (ep_in, ep_out) = (bulk(true), bulk(false));
	let mut reads: VecDeque<PendingRead> = VecDeque::new();
	let mut timeouts: HashMap<u8, Duration> = HashMap::new();
	let mut buf = Vec::new();
	// TI's software waits KEY_PAUSE after each key itself; this holds any other token holder to the same pace.
	let mut last_key: Option<Instant> = None;
	loop {
		// Requests first; poll the device only while a READ waits.
		let next = if reads.is_empty() {
			Some(rx.recv().map_err(|_| LeaseEnd::ClientGone)?)
		} else {
			match rx.try_recv() {
				Ok(r) => Some(r),
				Err(TryRecvError::Empty) => None,
				Err(TryRecvError::Disconnected) => return Err(LeaseEnd::ClientGone),
			}
		};
		match next {
			Some(Req::Write { ep, tag, data }) => {
				let code = if Some(ep) != ep_out {
					wine_transfer_trace!(started, "OUT rejected", ep, tag, data.len(), "wrong endpoint", &data);
					status::INVALID_PARAMETER
				} else {
					let key = nspire_link::is_key_transfer(transport.family(), &data);
					if let Some(at) = last_key.filter(|_| key) {
						let wait = nspire_link::KEY_PAUSE.saturating_sub(at.elapsed());
						if !wait.is_zero() {
							wine_transfer_trace!(
								started,
								"OUT key paced",
								ep,
								tag,
								data.len(),
								format!("{wait:?}"),
								&[]
							);
							transport.sleep(wait);
						}
					}
					let timeout = timeouts.get(&ep).copied().unwrap_or(DEFAULT_WRITE_TIMEOUT);
					wine_transfer_trace!(
						started,
						"OUT submitted",
						ep,
						tag,
						data.len(),
						format!("timeout={timeout:?}"),
						&data
					);
					let written = transport.write(&data, timeout);
					if key {
						// Also after a failed write: the key may have reached the handheld.
						last_key = Some(Instant::now());
					}
					match written {
						Ok(()) => {
							wine_transfer_trace!(started, "OUT completed", ep, tag, data.len(), "ok", &data);
							data.len() as i32
						}
						Err(TransportError::Timeout) => {
							wine_transfer_trace!(started, "OUT completed", ep, tag, data.len(), "timeout", &data);
							status::IO_TIMEOUT
						}
						Err(TransportError::Disconnected) => {
							wine_transfer_trace!(
								started,
								"OUT completed",
								ep,
								tag,
								data.len(),
								"device disconnected",
								&data
							);
							answer(started, s, Op::Write, ep, tag, status::DEVICE_NOT_CONNECTED, &[]).ok();
							return Err(LeaseEnd::DeviceLost);
						}
						Err(e) => {
							wine_transfer_trace!(
								started,
								"OUT completed",
								ep,
								tag,
								data.len(),
								format!("error={e}"),
								&data
							);
							warn!("wine bridge: bulk OUT failed: {e}");
							status::UNSUCCESSFUL
						}
					}
				};
				answer(started, s, Op::Write, ep, tag, code, &[])?;
			}
			Some(Req::Read { ep, tag, max }) => {
				if Some(ep) != ep_in || max > proto::MAX_PAYLOAD {
					wine_transfer_trace!(
						started,
						"IN rejected",
						ep,
						tag,
						max as usize,
						"wrong endpoint or size",
						&[]
					);
					answer(started, s, Op::Read, ep, tag, status::INVALID_PARAMETER, &[])?;
				} else {
					let deadline = timeouts.get(&ep).map(|t| Instant::now() + *t);
					wine_transfer_trace!(
						started,
						"IN queued",
						ep,
						tag,
						max as usize,
						"waiting for device data",
						&[]
					);
					reads.push_back(PendingRead { ep, tag, max, deadline });
				}
			}
			Some(Req::Abort(ep)) => {
				let (gone, keep): (Vec<_>, Vec<_>) = reads.drain(..).partition(|r| r.ep == ep);
				reads.extend(keep);
				for r in gone {
					wine_transfer_trace!(started, "IN cancelled", r.ep, r.tag, r.max as usize, "AbortPipe", &[]);
					answer(started, s, Op::Read, r.ep, r.tag, status::CANCELLED, &[])?;
				}
			}
			Some(Req::Policy { ep, kind, value }) => {
				wine_transfer_trace!(
					started,
					"SetPipePolicy applied",
					ep,
					0,
					8,
					format!("kind={kind} value={value}"),
					&[]
				);
				match (kind, value) {
					(policy::PIPE_TRANSFER_TIMEOUT, 0) => {
						timeouts.remove(&ep);
					}
					(policy::PIPE_TRANSFER_TIMEOUT, ms) => {
						timeouts.insert(ep, Duration::from_millis(ms.into()));
					}
					(policy::SHORT_PACKET_TERMINATE, 0) => {
						debug!("wine bridge: SHORT_PACKET_TERMINATE off on {ep:#04x}; the transport terminates anyway");
					}
					_ => debug!("wine bridge: pipe policy {kind}={value} on {ep:#04x} needs nothing here"),
				}
			}
			Some(Req::Invalid(h)) => answer(started, s, h.op, h.ep, h.tag, status::INVALID_PARAMETER, &[])?,
			None => {
				let Some(r) = reads.front() else { continue };
				buf.resize(r.max as usize, 0);
				// No trace per poll: a pending read polls every 5 ms and would bury the transfers.
				match transport.read(&mut buf, READ_POLL) {
					Ok(n) => {
						wine_transfer_trace!(started, "IN completed", r.ep, r.tag, n, "ok", &buf[..n]);
						answer(started, s, Op::Read, r.ep, r.tag, n as i32, &buf[..n])?;
						reads.pop_front();
					}
					Err(TransportError::Timeout) => {
						if r.deadline.is_some_and(|d| Instant::now() >= d) {
							wine_transfer_trace!(
								started,
								"IN timed out",
								r.ep,
								r.tag,
								r.max as usize,
								"PIPE_TRANSFER_TIMEOUT",
								&[]
							);
							answer(started, s, Op::Read, r.ep, r.tag, status::IO_TIMEOUT, &[])?;
							reads.pop_front();
						}
					}
					Err(TransportError::Disconnected) => {
						wine_transfer_trace!(started, "IN completed", r.ep, r.tag, 0, "device disconnected", &[]);
						return Err(LeaseEnd::DeviceLost);
					}
					Err(e) => {
						wine_transfer_trace!(started, "IN completed", r.ep, r.tag, 0, format!("error={e}"), &[]);
						warn!("wine bridge: bulk IN failed: {e}");
						answer(started, s, Op::Read, r.ep, r.tag, status::UNSUCCESSFUL, &[])?;
						reads.pop_front();
					}
				}
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::client::Lease;
	use crate::client::tests::{Done, TOKEN, chan, soon};
	use nspire_link::{Calculator, Device, Family};
	use nspire_sim::{Model, SimCalculator};
	use std::net::{SocketAddr, TcpListener};
	use std::sync::mpsc::RecvTimeoutError;

	const T: Duration = Duration::from_secs(10);

	#[test]
	fn transfer_trace_has_timestamp_length_status_and_first_32_bytes() {
		let data: Vec<u8> = (0..34).collect();
		assert_eq!(
			transfer_trace_line(
				Duration::from_micros(12_345),
				"IN completed",
				0x81,
				7,
				data.len(),
				"ok",
				&data,
			),
			"t=+0.012345s IN completed ep=0x81 tag=7 len=34 result=ok data=000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f.."
		);
	}

	fn cx2() -> Interface {
		Interface::decode(&[0xFF, 2, 0, 2, 0x81, 2, 0, 2, 0x01, 2, 0, 2]).unwrap()
	}

	/// A one-lease daemon over `transport`; returns its address and the lease's end.
	fn daemon<T: Transport + 'static>(mut transport: T) -> (SocketAddr, Receiver<LeaseEnd>) {
		let l = TcpListener::bind("127.0.0.1:0").unwrap();
		let addr = l.local_addr().unwrap();
		let (tx, rx) = mpsc::channel();
		thread::spawn(move || {
			let (mut s, _) = l.accept().unwrap();
			assert_eq!(handshake(&mut s, TOKEN).unwrap(), Request::Lease);
			grant(&mut s, &cx2()).unwrap();
			tx.send(run_lease(s, &mut transport, &cx2())).unwrap();
		});
		(addr, rx)
	}

	/// `nspire_link::Transport` over the shim's lease, used the way TI's connector uses WinUSB: one READ always
	/// outstanding, a write waits for its completion.
	struct Bridged {
		lease: Lease,
		read: Option<Receiver<Done>>,
		/// `sleep` returns at once: a client that does not wait between keys.
		unpaced: bool,
	}

	fn transport_err(code: i32) -> TransportError {
		if code == status::DEVICE_NOT_CONNECTED {
			TransportError::Disconnected
		} else {
			TransportError::Io(format!("{code:#x}"))
		}
	}

	impl Transport for Bridged {
		fn family(&self) -> Family {
			Family::CxII
		}

		fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), TransportError> {
			let (c, rx) = chan();
			self.lease.write(0x01, data, c).map_err(transport_err)?;
			match rx.recv_timeout(timeout) {
				Ok((0, n, _)) if n as usize == data.len() => Ok(()),
				Ok((code, ..)) => Err(transport_err(code)),
				Err(_) => Err(TransportError::Timeout),
			}
		}

		fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, TransportError> {
			if self.read.is_none() {
				let (c, rx) = chan();
				self.lease.read(0x81, buf.len() as u32, c).map_err(transport_err)?;
				self.read = Some(rx);
			}
			let rx = self.read.as_ref().ok_or(TransportError::Disconnected)?;
			match rx.recv_timeout(timeout) {
				Ok((0, n, data)) => {
					self.read = None;
					buf[..n as usize].copy_from_slice(&data);
					Ok(n as usize)
				}
				Ok((code, ..)) => {
					self.read = None;
					Err(transport_err(code))
				}
				Err(RecvTimeoutError::Timeout) => Err(TransportError::Timeout),
				Err(RecvTimeoutError::Disconnected) => Err(TransportError::Disconnected),
			}
		}

		fn sleep(&mut self, d: Duration) {
			if !self.unpaced {
				thread::sleep(d);
			}
		}
	}

	fn bridged(lease: Lease) -> Bridged {
		Bridged {
			lease,
			read: None,
			unpaced: false,
		}
	}

	/// A client that sends keys back to back still reaches the handheld 250 ms apart: no burst restarts it.
	#[test]
	fn the_lease_paces_key_presses() {
		let sim = sim();
		let (addr, end) = daemon(sim.clone());
		let lease = Lease::open(addr, TOKEN, soon(), Box::new(|| {})).unwrap();
		let mut calc = Device::connect(Bridged {
			unpaced: true,
			..bridged(lease)
		})
		.unwrap();
		let zero = nspire_link::keys::by_name("ZERO").unwrap();
		let t0 = Instant::now();
		calc.send_keys(&[zero; 4]).unwrap();
		assert!(t0.elapsed() >= nspire_link::KEY_PAUSE * 3, "{:?}", t0.elapsed());
		assert_eq!((sim.keys().len(), sim.key_bursts()), (4, 0));
		drop(calc);
		assert_eq!(end.recv_timeout(T).unwrap(), LeaseEnd::ClientGone);
	}

	fn sim() -> SimCalculator {
		let sim = SimCalculator::new(Model::NspireCx2TCas.profile());
		sim.set_real_time(true);
		sim
	}

	/// The whole path on Linux: nspire's own NNSE stack, through the shim's lease and the bridge server, to the
	/// simulated CX II. Proves the bridge carries the handshake, requests and padded IN frames unchanged.
	#[test]
	fn nnse_session_through_the_bridge() {
		let sim = sim();
		sim.add_file("/bridge/a.tns", &[7u8; 3000]).unwrap();
		let (addr, end) = daemon(sim.clone());
		let lease = Lease::open(addr, TOKEN, soon(), Box::new(|| {})).unwrap();
		assert_eq!(lease.iface, cx2());
		let mut calc = Device::connect(bridged(lease)).unwrap();
		assert_eq!(calc.info().unwrap().name, sim.profile().name);
		let names: Vec<String> = calc.list_dir("/bridge").unwrap().into_iter().map(|e| e.name).collect();
		assert_eq!(names, ["a.tns"]);
		assert_eq!(calc.read_file("/bridge/a.tns", &mut |_| {}).unwrap(), vec![7u8; 3000]);
		drop(calc);
		assert_eq!(end.recv_timeout(T).unwrap(), LeaseEnd::ClientGone);
	}

	#[derive(Clone, Default)]
	struct Shared(std::sync::Arc<Mutex<Vec<u8>>>);

	impl Write for Shared {
		fn write(&mut self, b: &[u8]) -> io::Result<usize> {
			self.0.lock().unwrap().extend_from_slice(b);
			Ok(b.len())
		}

		fn flush(&mut self) -> io::Result<()> {
			Ok(())
		}
	}

	/// A captured lease holds every frame whole, in order: the handheld's ADDR request first, and the 3000 file
	/// bytes, which the 32-byte trace cuts off.
	#[test]
	fn capture_records_every_transfer_whole() {
		let mut sim = sim();
		sim.add_file("/c/a.tns", &[7u8; 3000]).unwrap();
		let out = Shared::default();
		let l = TcpListener::bind("127.0.0.1:0").unwrap();
		let addr = l.local_addr().unwrap();
		let w = out.clone();
		let served = thread::spawn(move || {
			let (mut s, _) = l.accept().unwrap();
			assert_eq!(handshake(&mut s, TOKEN).unwrap(), Request::Lease);
			grant(&mut s, &cx2()).unwrap();
			run_lease(s, &mut Capture::new(&mut sim, w), &cx2())
		});
		let lease = Lease::open(addr, TOKEN, soon(), Box::new(|| {})).unwrap();
		let mut calc = Device::connect(bridged(lease)).unwrap();
		assert_eq!(calc.read_file("/c/a.tns", &mut |_| {}).unwrap(), vec![7u8; 3000]);
		drop(calc);
		assert_eq!(served.join().unwrap(), LeaseEnd::ClientGone);

		let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
		let mut ins = String::new();
		for (i, line) in text.lines().enumerate() {
			let f: Vec<&str> = line.split(' ').collect();
			assert_eq!(f.len(), 4, "{line}");
			assert!(f[0].starts_with("t=+") && (f[1] == "IN" || f[1] == "OUT"), "{line}");
			assert_eq!(f[3].len(), 2 * f[2].parse::<usize>().unwrap(), "{line}");
			if i == 0 {
				assert!(
					f[1] == "IN" && f[3].starts_with("0001ffff"),
					"first transfer is the ADDR request: {line}"
				);
			}
			if f[1] == "IN" {
				ins.push_str(f[3]);
			}
		}
		assert!(
			ins.matches(&"07".repeat(1400)).count() >= 2,
			"the file's frames are whole"
		);
	}

	#[test]
	fn unplug_ends_the_lease_and_fails_pending_io() {
		let sim = sim();
		let (addr, end) = daemon(sim.clone());
		let (lost_tx, lost_rx) = mpsc::channel();
		let lease = Lease::open(addr, TOKEN, soon(), Box::new(move || lost_tx.send(()).unwrap())).unwrap();
		// Drain the handshake request so the read stays pending, then unplug.
		let (c, rx) = chan();
		lease.read(0x81, 4096, c).unwrap();
		assert_eq!(rx.recv_timeout(T).unwrap().0, 0);
		let (c, rx) = chan();
		lease.read(0x81, 4096, c).unwrap();
		sim.unplug();
		assert_eq!(rx.recv_timeout(T).unwrap().0, status::DEVICE_NOT_CONNECTED);
		assert_eq!(end.recv_timeout(T).unwrap(), LeaseEnd::DeviceLost);
		lost_rx.recv_timeout(T).unwrap();
		drop(lease);
	}

	#[test]
	fn pipe_rules() {
		let sim = sim();
		let (addr, end) = daemon(sim.clone());
		let lease = Lease::open(addr, TOKEN, soon(), Box::new(|| {})).unwrap();
		// Wrong direction or unknown endpoint.
		let (c, rx) = chan();
		lease.write(0x81, b"x", c).unwrap();
		assert_eq!(rx.recv_timeout(T).unwrap().0, status::INVALID_PARAMETER);
		let (c, rx) = chan();
		lease.read(0x01, 64, c).unwrap();
		assert_eq!(rx.recv_timeout(T).unwrap().0, status::INVALID_PARAMETER);
		// PIPE_TRANSFER_TIMEOUT: consume the handshake frame, then a read on a silent device times out.
		let (c, rx) = chan();
		lease.read(0x81, 4096, c).unwrap();
		assert_eq!(rx.recv_timeout(T).unwrap().0, 0);
		lease.policy(0x81, policy::PIPE_TRANSFER_TIMEOUT, 50).unwrap();
		let (c, rx) = chan();
		let t0 = Instant::now();
		lease.read(0x81, 4096, c).unwrap();
		assert_eq!(rx.recv_timeout(T).unwrap().0, status::IO_TIMEOUT);
		assert!(t0.elapsed() >= Duration::from_millis(50));
		drop(lease);
		assert_eq!(end.recv_timeout(T).unwrap(), LeaseEnd::ClientGone);
	}

	#[test]
	fn handshake_checks_token_and_version() {
		let l = TcpListener::bind("127.0.0.1:0").unwrap();
		let addr = l.local_addr().unwrap();
		thread::spawn(move || {
			for _ in 0..3 {
				let (mut s, _) = l.accept().unwrap();
				assert!(handshake(&mut s, TOKEN).is_err());
			}
		});
		// A shim with another token refuses the daemon's proof (and so never sends one of its own).
		let wrong = TOKEN.replace('0', "1");
		assert_eq!(
			Lease::open(addr, &wrong, soon(), Box::new(|| {})).err(),
			Some(status::ACCESS_DENIED)
		);
		let mut s = TcpStream::connect(addr).unwrap();
		let mut p = [0u8; proto::HELLO_LEN];
		p[0] = 99;
		proto::write_frame(&mut s, Header::new(Op::Hello, 0), &p).unwrap();
		assert_eq!(proto::read_frame(&mut s).unwrap().0.status, status::REVISION_MISMATCH);
		let mut s = TcpStream::connect(addr).unwrap();
		proto::write_frame(&mut s, Header::new(Op::Write, 1), b"data").unwrap();
		assert_eq!(proto::read_frame(&mut s).unwrap().0.status, status::INVALID_PARAMETER);
	}

	#[test]
	fn watchers_get_state_then_changes() {
		let watchers = std::sync::Arc::new(Watchers::default());
		let l = TcpListener::bind("127.0.0.1:0").unwrap();
		let addr = l.local_addr().unwrap();
		let w = watchers.clone();
		thread::spawn(move || {
			let (mut s, _) = l.accept().unwrap();
			assert_eq!(handshake(&mut s, TOKEN).unwrap(), Request::Watch);
			w.add(s);
		});
		let (mut s, attached) = crate::client::watch(addr, TOKEN).unwrap();
		assert!(!attached);
		watchers.set(true);
		watchers.set(true); // no change, no event
		watchers.set(false);
		assert!(crate::client::next_event(&mut s).unwrap());
		assert!(!crate::client::next_event(&mut s).unwrap());
	}

	#[test]
	fn watchers_never_block_and_drop_closed_or_stuck_ones() {
		let watchers = std::sync::Arc::new(Watchers::default());
		let l = TcpListener::bind("127.0.0.1:0").unwrap();
		let addr = l.local_addr().unwrap();
		let w = watchers.clone();
		thread::spawn(move || {
			while let Ok((mut s, _)) = l.accept() {
				if handshake(&mut s, TOKEN).is_ok() {
					w.add(s);
				}
			}
		});
		let mut clients: Vec<TcpStream> = (0..3).map(|_| crate::client::watch(addr, TOKEN).unwrap().0).collect();
		while watchers.len() < 3 {
			thread::sleep(Duration::from_millis(10));
		}
		clients.truncate(1);
		thread::sleep(Duration::from_millis(50));
		let (stuck, _) = crate::client::watch(addr, TOKEN).unwrap();
		let t0 = Instant::now();
		while watchers.len() != 2 && t0.elapsed() < T {
			thread::sleep(Duration::from_millis(10));
		}
		assert_eq!(
			watchers.len(),
			2,
			"the two closed watchers were pruned when the next one came"
		);
		// Neither watcher reads: the events fill their sockets, and `set` drops them instead of waiting.
		let t0 = Instant::now();
		for i in 0..400_000 {
			watchers.set(i % 2 == 0);
		}
		assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
		assert_eq!(watchers.len(), 0);
		drop((clients, stuck));
	}

	#[test]
	fn a_client_that_stops_reading_ends_its_lease() {
		let (addr, end) = daemon(sim());
		let s = TcpStream::connect(addr).unwrap();
		let (h, _) = proto::client_handshake(&s, Op::Hello, TOKEN, soon()).unwrap();
		assert_eq!((h.op, h.status), (Op::Hello, 0));
		// Requests the daemon answers at once (READ on the OUT endpoint), never reading the answers.
		let bad = Header {
			tag: 1,
			..Header::new(Op::Read, 0x01)
		};
		let flood = thread::spawn(move || {
			let mut w = &s;
			let _ = w.flush();
			s.set_write_timeout(Some(Duration::from_secs(20))).unwrap();
			for _ in 0..2_000_000 {
				if proto::write_frame(&mut w, bad, &64u32.to_le_bytes()).is_err() {
					break;
				}
			}
		});
		// The reply timeout starts once the socket buffers are full, which takes longer on a busy machine.
		assert_eq!(end.recv_timeout(REPLY_TIMEOUT + 4 * T).unwrap(), LeaseEnd::ClientGone);
		flood.join().unwrap();
	}

	#[test]
	fn peer_uid_is_our_own() {
		use std::os::unix::fs::MetadataExt;
		let l = TcpListener::bind("127.0.0.1:0").unwrap();
		let _c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
		let (s, _) = l.accept().unwrap();
		assert_eq!(peer_uid(&s).unwrap(), fs::metadata("/proc/self").unwrap().uid());
	}

	#[test]
	fn token_file_is_private_and_parses() {
		use std::os::unix::fs::PermissionsExt;
		let dir = std::env::temp_dir().join(format!("nspire-wine-token-{}", std::process::id()));
		let path = dir.join("nspired/wine-bridge");
		let tf = TokenFile::create(&path, 4242).unwrap();
		let (port, token) = proto::parse_token_file(&fs::read_to_string(&path).unwrap()).unwrap();
		assert_eq!((port, token.as_str()), (4242, tf.token()));
		assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
		assert_eq!(
			fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777,
			0o700
		);
		let again = TokenFile::create(&path, 4243).unwrap();
		assert_ne!(again.token(), tf.token(), "every daemon start gets a new token");
		drop(tf);
		drop(again);
		assert!(!path.exists());
		fs::remove_dir_all(dir).unwrap();
	}
}
