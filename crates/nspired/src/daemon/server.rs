//! The IPC server: a Unix socket (mode 0600, peers with another UID refused), one reader and one writer thread
//! per client, so a slow or stuck client never holds up a calculator or other clients.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use nspire_link::{Calculator, Cancel, Error, Key, Progress, Result, TransportError};
use serde_json::{Map, Value, json};

use super::handle::HandleCalc;
use super::manager::Shared;
use crate::proto::{self, DeviceEvent, Op, WireEntry, WireInfo, WireKey};
use crate::select::Selector;

/// Clients served at once; more are turned away.
pub const MAX_CLIENTS: usize = 64;
/// Once a frame has started, its whole JSON part must arrive within this.
const FRAME_TIMEOUT: Duration = Duration::from_secs(30);
/// A payload (up to 256 MiB) must arrive within this once its frame's JSON part is in.
const PAYLOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// Longest request id accepted, as JSON text; it is echoed in every reply and event.
pub const MAX_ID: usize = 256;
/// A client that does not take a reply within this is dropped.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a request waits for a calculator that is still being opened.
const OPEN_WAIT: Duration = Duration::from_secs(20);
/// Frames queued for one client; progress beyond this is dropped, events end the watch.
const QUEUE: usize = 256;
/// Minimum interval between progress frames of one request.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
/// How long shutdown waits for client threads to send what is queued.
const STOP_WAIT: Duration = Duration::from_secs(2);

/// A queued frame: encoded JSON part and payload.
type Out = (Vec<u8>, Option<Vec<u8>>);
/// Every open client connection, to close them at shutdown.
type Clients = Arc<Mutex<HashMap<u64, UnixStream>>>;

/// Whether a peer may use the daemon: only processes of the daemon's own user.
pub fn peer_allowed(peer_uid: u32) -> bool {
	peer_uid == rustix::process::getuid().as_raw()
}

pub(crate) struct Server {
	path: PathBuf,
	listener: UnixListener,
	stop: Arc<AtomicBool>,
	clients: Clients,
	accept: Option<JoinHandle<()>>,
}

/// Bind `path` (removing a stale socket left by a dead daemon; the caller holds the instance lock).
fn bind(path: &Path) -> io::Result<UnixListener> {
	match fs::symlink_metadata(path) {
		Ok(m) if m.file_type().is_socket() => fs::remove_file(path)?,
		Ok(_) => {
			return Err(io::Error::new(
				io::ErrorKind::AlreadyExists,
				format!("{} exists and is not a socket", path.display()),
			));
		}
		Err(_) => {}
	}
	let listener = UnixListener::bind(path).map_err(|e| {
		if path.as_os_str().len() >= 108 {
			io::Error::new(
				e.kind(),
				format!("socket path {} is too long (108-byte limit)", path.display()),
			)
		} else {
			io::Error::new(e.kind(), format!("cannot listen on {}: {e}", path.display()))
		}
	})?;
	fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
	Ok(listener)
}

impl Server {
	pub(crate) fn start(path: &Path, shared: Arc<Shared>, idle: Duration) -> io::Result<Server> {
		let listener = bind(path)?;
		let stop = Arc::new(AtomicBool::new(false));
		let clients: Clients = Arc::default();
		let accept = {
			let (listener, stop, clients) = (listener.try_clone()?, Arc::clone(&stop), Arc::clone(&clients));
			thread::Builder::new()
				.name("ipc-accept".into())
				.spawn(move || accept_loop(&listener, &stop, &clients, &shared, idle))?
		};
		info!("listening on {}", path.display());
		Ok(Server {
			path: path.to_owned(),
			listener,
			stop,
			clients,
			accept: Some(accept),
		})
	}

	/// Stop accepting, close every client connection and remove the socket.
	pub(crate) fn stop(&mut self) {
		self.stop.store(true, Ordering::SeqCst);
		// Wakes the blocked accept() (Linux returns EINVAL on a listener shut down for reading).
		let _ = rustix::net::shutdown(&self.listener, rustix::net::Shutdown::Read);
		if UnixStream::connect(&self.path).is_ok() {
			debug!("woke the accept loop");
		}
		if let Some(t) = self.accept.take() {
			let _ = t.join();
		}
		// Readers stop; writers send what is queued (a watch's shutdown notice) and close.
		for c in self.clients.lock().unwrap_or_else(|e| e.into_inner()).values() {
			let _ = c.shutdown(std::net::Shutdown::Read);
		}
		// Each client thread removes its entry once its writer is done; the process must not exit before that.
		let deadline = Instant::now() + STOP_WAIT;
		while !self.clients.lock().unwrap_or_else(|e| e.into_inner()).is_empty() && Instant::now() < deadline {
			thread::sleep(Duration::from_millis(5));
		}
		let _ = fs::remove_file(&self.path);
	}
}

impl Drop for Server {
	fn drop(&mut self) {
		if self.accept.is_some() {
			self.stop();
		}
	}
}

fn accept_loop(listener: &UnixListener, stop: &AtomicBool, clients: &Clients, shared: &Arc<Shared>, idle: Duration) {
	let active = Arc::new(AtomicUsize::new(0));
	let next = AtomicU64::new(0);
	let mut backoff = super::Backoff::default();
	for conn in listener.incoming() {
		if stop.load(Ordering::SeqCst) {
			break;
		}
		let stream = match conn {
			Ok(s) => {
				backoff.ok();
				s
			}
			Err(e) => {
				backoff.failed("IPC accept", &e);
				continue;
			}
		};
		match rustix::net::sockopt::socket_peercred(&stream) {
			Ok(cred) if peer_allowed(cred.uid.as_raw()) => {}
			Ok(cred) => {
				warn!(
					"refused a connection from uid {} (pid {})",
					cred.uid.as_raw(),
					cred.pid.as_raw_nonzero()
				);
				continue;
			}
			Err(e) => {
				warn!("refused a connection without peer credentials: {e}");
				continue;
			}
		}
		if active.load(Ordering::SeqCst) >= MAX_CLIENTS {
			warn!("refused a client: {MAX_CLIENTS} already connected");
			let mut s = &stream;
			let busy = Error::Busy(format!("nspired is serving {MAX_CLIENTS} clients already"));
			let _ = s.set_write_timeout(Some(Duration::from_secs(1)));
			let _ = proto::write_frame(&mut s, &proto::error_reply(&Value::Null, &busy), None);
			continue;
		}
		let Ok(registered) = stream.try_clone() else { continue };
		let key = next.fetch_add(1, Ordering::SeqCst);
		clients
			.lock()
			.unwrap_or_else(|e| e.into_inner())
			.insert(key, registered);
		active.fetch_add(1, Ordering::SeqCst);
		let (shared, active2, clients2) = (Arc::clone(shared), Arc::clone(&active), Arc::clone(clients));
		let spawned = thread::Builder::new().name("ipc-client".into()).spawn(move || {
			serve_client(stream, &shared, idle);
			clients2.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
			active2.fetch_sub(1, Ordering::SeqCst);
		});
		if let Err(e) = spawned {
			warn!("cannot serve a client: {e}");
			clients.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
			active.fetch_sub(1, Ordering::SeqCst);
		}
	}
	debug!("accept loop ended");
}

fn writer(mut stream: UnixStream, rx: &Receiver<Out>) {
	let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
	// Ends when the reader and the watch subscription (if any) have dropped their senders.
	for (head, payload) in rx {
		let r = stream
			.write_all(&head)
			.and_then(|()| payload.map_or(Ok(()), |p| stream.write_all(&p)));
		if let Err(e) = r {
			debug!("client stopped taking replies: {e}");
			break;
		}
	}
	let _ = stream.shutdown(std::net::Shutdown::Both);
}

fn queue(tx: &SyncSender<Out>, json: &Map<String, Value>, payload: Option<Vec<u8>>) {
	match proto::encode_header(json, payload.as_ref().map(Vec::len)) {
		Ok(head) => {
			let _ = tx.send((head, payload));
		}
		Err(e) => warn!("cannot encode a reply: {e}"),
	}
}

/// Whether the client has closed its connection: a request it is still waiting for is then cancelled. Data it sent
/// meanwhile (a next request) means it is still there.
fn gone(s: &UnixStream) -> bool {
	let mut probe = [0u8; 1];
	let flags = rustix::net::RecvFlags::PEEK | rustix::net::RecvFlags::DONTWAIT;
	matches!(rustix::net::recv(s, &mut probe[..], flags), Ok((0, _)))
}

fn serve_client(stream: UnixStream, shared: &Arc<Shared>, idle_timeout: Duration) {
	let Ok(write_half) = stream.try_clone() else { return };
	let Ok(probe) = stream.try_clone() else { return };
	let gone: Cancel = Arc::new(move |_| gone(&probe));
	let (tx, rx) = mpsc::sync_channel::<Out>(QUEUE);
	let Ok(writer) = thread::Builder::new()
		.name("ipc-writer".into())
		.spawn(move || writer(write_half, &rx))
	else {
		return;
	};
	let mut watch: Option<u64> = None;
	loop {
		let s = &stream;
		let mut set_timeout = |t| s.set_read_timeout(t);
		// An idle connection is closed (clients reconnect); a watch waits for nothing but its events.
		let idle = if watch.is_some() { None } else { Some(idle_timeout) };
		let head = match proto::read_head(&mut &*s, &mut set_timeout, idle, FRAME_TIMEOUT) {
			Ok(Some(h)) => h,
			Ok(None) => break,
			Err(e) if e.kind() == io::ErrorKind::InvalidData => {
				debug!("bad frame from a client: {e}");
				queue(
					&tx,
					&proto::error_reply(&Value::Null, &Error::Protocol(e.to_string())),
					None,
				);
				break;
			}
			Err(e) => {
				debug!("client connection ended: {e}");
				break;
			}
		};
		let mut id = head.json.get("id").cloned().unwrap_or(Value::Null);
		if serde_json::to_string(&id).map_or(true, |t| t.len() > MAX_ID) {
			id = Value::Null;
		}
		// Everything that can be refused is refused from the JSON part: answered at once, the payload then skipped.
		let checked = match check(shared, &head, watch.is_some(), &gone) {
			Ok(c) => c,
			Err(e) => {
				queue(&tx, &proto::error_reply(&id, &e), None);
				if let Some(n) = head.payload_len
					&& proto::skip_payload(&mut &*s, &mut set_timeout, n, PAYLOAD_TIMEOUT).is_err()
				{
					break;
				}
				continue;
			}
		};
		let payload = match head.payload_len {
			Some(n) => match proto::read_payload(&mut &*s, &mut set_timeout, n, PAYLOAD_TIMEOUT) {
				Ok(p) => Some(p),
				Err(e) => {
					debug!("client payload: {e}");
					break;
				}
			},
			None => None,
		};
		let result = run(shared, &tx, &id, checked, &head.json, payload, &mut watch);
		match result {
			Ok(Some((result, payload))) => queue(&tx, &proto::ok_reply(&id, result), payload),
			Ok(None) => {}
			Err(e) => queue(&tx, &proto::error_reply(&id, &e), None),
		}
	}
	if let Some(w) = watch {
		shared.unsubscribe(w);
	}
	drop(tx);
	let _ = writer.join();
}

fn arg<'a>(json: &'a Map<String, Value>, op: Op, name: &str) -> Result<&'a str> {
	json.get(name)
		.and_then(Value::as_str)
		.ok_or_else(|| Error::Protocol(format!("{} needs a string \"{name}\"", op.name())))
}

type Reply = Option<(Value, Option<Vec<u8>>)>;

/// A request that passed [`check`]: its op and, for device ops, the calculator.
struct Checked {
	op: Op,
	calc: Option<HandleCalc>,
}

/// Validate a request from its JSON part alone: id, op, payload presence, one watch per connection, and the
/// calculator (resolved, not leased) for device ops.
fn check(shared: &Shared, head: &proto::Head, watching: bool, gone: &Cancel) -> Result<Checked> {
	let id_len = head
		.json
		.get("id")
		.map_or(0, |id| serde_json::to_string(id).map_or(usize::MAX, |t| t.len()));
	if id_len > MAX_ID {
		return Err(Error::Protocol(format!("request ids are limited to {MAX_ID} bytes")));
	}
	let name = head.json.get("op").and_then(Value::as_str).unwrap_or("");
	let op = Op::parse(name).ok_or_else(|| Error::Unsupported(format!("unknown op {name:?}")))?;
	match (op.takes_payload(), head.payload_len.is_some()) {
		(true, false) => return Err(Error::Protocol(format!("{} needs a payload", op.name()))),
		(false, true) => return Err(Error::Protocol(format!("{} takes no payload", op.name()))),
		_ => {}
	}
	let calc = match op {
		Op::Watch if watching => return Err(Error::Protocol("this connection is already watching".into())),
		Op::Devices | Op::Watch => None,
		_ => {
			let selector = Selector::from_option(head.json.get("device").and_then(Value::as_str));
			let (_, handle) = shared.resolve(&selector, OPEN_WAIT)?;
			if op.takes_payload() && handle.is_leased() {
				return Err(Error::Busy(
					"the calculator is in use by TI's software through the Wine bridge".into(),
				));
			}
			let mut calc = HandleCalc::new(handle);
			calc.set_cancel(Some(Arc::clone(gone)));
			Some(calc)
		}
	};
	Ok(Checked { op, calc })
}

fn run(
	shared: &Arc<Shared>,
	tx: &SyncSender<Out>,
	id: &Value,
	c: Checked,
	json: &Map<String, Value>,
	payload: Option<Vec<u8>>,
	watch: &mut Option<u64>,
) -> Result<Reply> {
	let op = c.op;
	let Some(mut calc) = c.calc else {
		if op == Op::Watch {
			let (tx, id) = (tx.clone(), id.clone());
			*watch = shared.subscribe(Box::new(move |ev: Option<&DeviceEvent>| {
				let Some(ev) = ev else {
					let bye = Error::Transport(TransportError::Io("nspired is shutting down".into()));
					if let Ok(head) = proto::encode_header(&proto::error_reply(&id, &bye), None) {
						let _ = tx.try_send((head, None));
					}
					return false;
				};
				let mut m = Map::new();
				m.insert("id".into(), id.clone());
				m.insert("event".into(), json!(ev));
				// A watcher that cannot keep up is dropped rather than slowing the daemon down.
				match proto::encode_header(&m, None) {
					Ok(head) => tx.try_send((head, None)).is_ok(),
					Err(_) => false,
				}
			}));
			return Ok(None);
		}
		return Ok(Some((json!(shared.summaries()), None)));
	};
	let mut last: Option<Instant> = None;
	let mut progress = |p: Progress| {
		if p.done < p.total && last.is_some_and(|l| l.elapsed() < PROGRESS_EVERY) {
			return;
		}
		last = Some(Instant::now());
		if let Ok(head) = proto::encode_header(&proto::progress_reply(id, p), None) {
			let _ = tx.try_send((head, None));
		}
	};
	let path = || arg(json, op, "path");
	let data = payload.unwrap_or_default();
	let done = |()| Some((Value::Null, None));
	Ok(match op {
		Op::Info => Some((json!(WireInfo::from(&calc.info()?)), None)),
		Op::ListDir => {
			let list: Vec<WireEntry> = calc.list_dir(path()?)?.iter().map(WireEntry::from).collect();
			Some((json!(list), None))
		}
		Op::Stat => Some((json!(WireEntry::from(&calc.stat(path()?)?)), None)),
		Op::ReadFile => {
			let data = calc.read_file(path()?, &mut progress)?;
			Some((json!({"size": data.len()}), Some(data)))
		}
		Op::WriteFile => done(calc.write_file(path()?, &data, &mut progress)?),
		Op::DeleteFile => done(calc.delete_file(path()?)?),
		Op::CreateDir => done(calc.create_dir(path()?)?),
		Op::DeleteDir => done(calc.delete_dir(path()?)?),
		Op::Rename => done(calc.rename(arg(json, op, "from")?, arg(json, op, "to")?)?),
		Op::CopyFile => {
			let overwrite = json.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
			done(calc.copy_file(arg(json, op, "from")?, arg(json, op, "to")?, overwrite)?)
		}
		Op::Screenshot => {
			let shot = calc.screenshot()?;
			let png = shot
				.to_png()
				.map_err(|e| Error::Protocol(format!("cannot encode the screenshot: {e}")))?;
			Some((
				json!({"width": shot.width, "height": shot.height, "format": "png"}),
				Some(png),
			))
		}
		Op::SendKey => {
			let key: WireKey = json
				.get("key")
				.cloned()
				.and_then(|k| serde_json::from_value(k).ok())
				.ok_or_else(|| Error::Protocol("send_key needs \"key\": {ascii, scancode, modifier}".into()))?;
			done(calc.send_key(Key::from(key))?)
		}
		Op::InstallOs => done(calc.install_os(&data, &mut progress)?),
		Op::Devices | Op::Watch => None,
	})
}
