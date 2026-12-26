//! [`Client`] (the daemon over its socket) and the [`connect`] / [`list_devices`] entry points that fall back to
//! USB when the daemon is not running.

use std::io;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use log::debug;
use nspire_link::usb::{self, Config};
use nspire_link::{
	CANCEL_POLL, Calculator, Cancel, Device, DeviceInfo, DirEntry, Error, Key, Progress, Result, Screenshot,
	TransportError,
};
use serde_json::{Map, Value, json};

#[cfg(windows)]
use crate::no_socket::UnixStream;
use crate::proto::{self, DeviceEvent, DeviceState, DeviceSummary, Frame, Op, WireEntry, WireError, WireInfo, WireKey};
use crate::select::{ConnectError, Selector, select, state_error};
use crate::{permission_fix, port_name, socket_path};

/// How long the client waits for the next frame of a reply. The daemon answers a request it cannot start within
/// its queue wait with `Busy` and bounds every device operation itself; an OS installation sends progress.
const REPLY_TIMEOUT: Duration = Duration::from_secs(600);
/// How long connecting and the first exchange may take before the daemon counts as not answering.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

fn timed_out(e: &io::Error) -> bool {
	matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

fn conn_err(e: io::Error) -> Error {
	if timed_out(&e) {
		Error::Transport(TransportError::Timeout)
	} else {
		Error::Transport(TransportError::Io(format!("connection to nspired: {e}")))
	}
}

/// Silence after which an upload may be stopped, as in `nspire-link`: until then the daemon finishes the file, and
/// a stop here would report a cancelled upload of a document that still arrives. Counts from the request on: the
/// daemon may already have begun when nothing has been heard of it.
const UPLOAD_SILENCE: Duration = Duration::from_secs(2);
/// The same once every byte is out: `nspire-link` may then also need about 3 s to close the transfer dialog.
const UPLOAD_END_SILENCE: Duration = Duration::from_secs(5);

fn cancelled(uploading: bool) -> Error {
	let why = if uploading {
		"cancelled during the upload: the calculator did not confirm the document, look at it there"
	} else {
		"cancelled while waiting for the calculator"
	};
	Error::Transport(TransportError::Io(why.into()))
}

/// A connection to the daemon, pinned to one calculator. Implements [`Calculator`]; requests are serialised with
/// every other user of that calculator (the file manager, other clients) by the daemon.
pub struct Client {
	stream: UnixStream,
	path: PathBuf,
	next_id: u64,
	device: Option<String>,
	timeout: Duration,
	cancel: Option<Cancel>,
}

impl std::fmt::Debug for Client {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Client")
			.field("path", &self.path)
			.field("device", &self.device)
			.finish()
	}
}

impl Client {
	/// Connect to the daemon at `socket` without choosing a calculator (for [`Client::devices`] and
	/// [`Client::watch`]). Fails with [`io::ErrorKind::NotFound`] or [`io::ErrorKind::ConnectionRefused`] when no
	/// daemon listens there.
	pub fn connect(socket: &Path) -> io::Result<Client> {
		let stream = UnixStream::connect(socket)?;
		stream.set_write_timeout(Some(REPLY_TIMEOUT))?;
		Ok(Client {
			stream,
			path: socket.to_owned(),
			next_id: 1,
			device: None,
			timeout: REPLY_TIMEOUT,
			cancel: None,
		})
	}

	/// The daemon closes connections that sit idle; reconnect before a request if it has. Nothing has been sent
	/// on the old connection since its last reply, so this never repeats a request.
	#[cfg(unix)]
	fn revive(&mut self) -> io::Result<()> {
		let mut probe = [0u8; 1];
		let flags = rustix::net::RecvFlags::PEEK | rustix::net::RecvFlags::DONTWAIT;
		if matches!(rustix::net::recv(&self.stream, &mut probe[..], flags), Ok((0, _))) {
			debug!("nspired closed the idle connection; reconnecting");
			self.stream = UnixStream::connect(&self.path)?;
			self.stream.set_write_timeout(Some(REPLY_TIMEOUT))?;
		}
		Ok(())
	}

	#[cfg(windows)]
	fn revive(&mut self) -> io::Result<()> {
		match self.stream {}
	}

	/// Connect and pin the calculator `selector` picks ([`select`]): its ID when that is unique, else its port,
	/// so the client keeps talking to the same handheld (also after it reconnects).
	pub fn open(socket: &Path, selector: &Selector) -> std::result::Result<Client, ConnectError> {
		let mut c = Client::connect(socket).map_err(daemon_err)?;
		c.pin(selector)?;
		Ok(c)
	}

	fn pin(&mut self, selector: &Selector) -> std::result::Result<(), ConnectError> {
		let devices = self.devices()?;
		let d = select(&devices, selector)?;
		if let Some(e) = state_error(d) {
			return Err(e);
		}
		// The ID follows the calculator to another port, but two handhelds can share one (cloned settings).
		let unique =
			d.id.as_ref()
				.filter(|id| devices.iter().filter(|o| o.id.as_ref() == Some(*id)).count() == 1);
		self.device = Some(unique.cloned().unwrap_or_else(|| d.port.clone()));
		Ok(())
	}

	/// The selector every request carries (calculator ID or port), if a calculator is pinned.
	pub fn device(&self) -> Option<&str> {
		self.device.as_deref()
	}

	/// Every calculator the daemon knows.
	pub fn devices(&mut self) -> Result<Vec<DeviceSummary>> {
		let (v, _) = self.call(Op::Devices, Map::new(), None, &mut |_| {})?;
		serde_json::from_value(v).map_err(|e| Error::Protocol(format!("bad device list from nspired: {e}")))
	}

	/// Turn the connection into a stream of hotplug events. The first events describe the calculators already
	/// present.
	pub fn watch(mut self) -> Result<Watch> {
		self.revive().map_err(conn_err)?;
		let id = json!(self.next_id);
		let mut m = Map::new();
		m.insert("id".into(), id.clone());
		m.insert("op".into(), json!(Op::Watch.name()));
		proto::write_frame(&mut self.stream, &m, None).map_err(conn_err)?;
		Ok(Watch {
			stream: self.stream,
			id,
			done: false,
		})
	}

	/// The next frame. With a cancel check, waits for its first byte in slices of [`CANCEL_POLL`]; a stop closes
	/// the connection, which makes the daemon end the request at once (the next request reconnects). `upload`:
	/// the silence before which the check cannot stop an upload.
	fn read(&mut self, upload: Option<Duration>) -> Result<Frame> {
		let s = &self.stream;
		let mut quiet = Duration::ZERO;
		loop {
			let first = match &self.cancel {
				Some(_) => CANCEL_POLL.min(self.timeout.saturating_sub(quiet)),
				None => self.timeout,
			};
			match proto::read_frame(&mut &*s, |t| s.set_read_timeout(t), Some(first), self.timeout) {
				Ok(Some(f)) => return Ok(f),
				Ok(None) => {
					return Err(Error::Transport(TransportError::Io(
						"nspired closed the connection".into(),
					)));
				}
				Err(e) if timed_out(&e) && self.cancel.is_some() && quiet + first < self.timeout => {
					quiet += first;
					if upload.is_none_or(|hold| quiet >= hold) && self.cancel.as_ref().is_some_and(|c| c(quiet)) {
						let _ = s.shutdown(std::net::Shutdown::Both);
						return Err(cancelled(upload.is_some()));
					}
				}
				Err(e) => return Err(conn_err(e)),
			}
		}
	}

	/// One request: progress goes to `progress`, the result comes back with its payload.
	fn call(
		&mut self,
		op: Op,
		mut args: Map<String, Value>,
		payload: Option<&[u8]>,
		progress: &mut dyn FnMut(Progress),
	) -> Result<(Value, Option<Vec<u8>>)> {
		let id = self.next_id;
		self.next_id += 1;
		args.insert("id".into(), json!(id));
		args.insert("op".into(), json!(op.name()));
		if let (Some(d), false) = (&self.device, matches!(op, Op::Devices | Op::Watch)) {
			args.insert("device".into(), json!(d));
		}
		if self.cancel.as_ref().is_some_and(|c| c(Duration::ZERO)) {
			return Err(cancelled(false));
		}
		self.revive().map_err(conn_err)?;
		proto::write_frame(&mut self.stream, &args, payload).map_err(conn_err)?;
		let mut upload = (op == Op::WriteFile).then_some(UPLOAD_SILENCE);
		loop {
			let mut f = self.read(upload)?;
			if f.json.get("id").and_then(Value::as_u64) != Some(id) {
				debug!("ignoring a frame for another request: {:?}", f.json.get("id"));
				continue;
			}
			if let Some(p) = f.json.get("progress") {
				let field = |k: &str| p.get(k).and_then(Value::as_u64).unwrap_or(0);
				let (done, total) = (field("done"), field("total"));
				progress(Progress { done, total });
				if done == total {
					upload = upload.map(|_| UPLOAD_END_SILENCE);
				}
				// Progress keeps `read` from timing out, so a download asks here. The daemon sees the closed
				// connection and stops the download at its next chunk.
				if op == Op::ReadFile && self.cancel.as_ref().is_some_and(|c| c(Duration::ZERO)) {
					let _ = self.stream.shutdown(std::net::Shutdown::Both);
					return Err(cancelled(false));
				}
			} else if let Some(ok) = f.json.remove("ok") {
				return Ok((ok, f.payload));
			} else if let Some(err) = f.json.remove("error") {
				let w: WireError =
					serde_json::from_value(err).map_err(|e| Error::Protocol(format!("bad error from nspired: {e}")))?;
				return Err(proto::error_from_wire(w));
			} else {
				return Err(Error::Protocol(format!(
					"unexpected reply from nspired: {}",
					Value::Object(f.json)
				)));
			}
		}
	}

	fn simple(&mut self, op: Op, args: Map<String, Value>) -> Result<()> {
		self.call(op, args, None, &mut |_| {}).map(drop)
	}
}

fn path_arg(path: &str) -> Map<String, Value> {
	let mut m = Map::new();
	m.insert("path".into(), json!(path));
	m
}

fn decode<T: serde::de::DeserializeOwned>(v: Value, what: &str) -> Result<T> {
	serde_json::from_value(v).map_err(|e| Error::Protocol(format!("bad {what} from nspired: {e}")))
}

fn decode_png(png: &[u8], width: u16, height: u16) -> Result<Screenshot> {
	let bad = |e: &dyn std::fmt::Display| Error::Protocol(format!("bad screenshot from nspired: {e}"));
	let mut reader = png::Decoder::new(io::Cursor::new(png))
		.read_info()
		.map_err(|e| bad(&e))?;
	let size = reader.output_buffer_size().ok_or_else(|| bad(&"image too large"))?;
	let mut buf = vec![0; size];
	let frame = reader.next_frame(&mut buf).map_err(|e| bad(&e))?;
	if (frame.width, frame.height) != (u32::from(width), u32::from(height))
		|| frame.color_type != png::ColorType::Rgb
		|| frame.bit_depth != png::BitDepth::Eight
	{
		return Err(bad(&"unexpected image format"));
	}
	buf.truncate(frame.buffer_size());
	Ok(Screenshot {
		width,
		height,
		rgb: buf,
	})
}

impl Calculator for Client {
	fn info(&mut self) -> Result<DeviceInfo> {
		let (v, _) = self.call(Op::Info, Map::new(), None, &mut |_| {})?;
		DeviceInfo::try_from(decode::<WireInfo>(v, "device info")?)
	}

	fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>> {
		let (v, _) = self.call(Op::ListDir, path_arg(path), None, &mut |_| {})?;
		decode::<Vec<WireEntry>>(v, "listing")?
			.into_iter()
			.map(DirEntry::try_from)
			.collect()
	}

	fn stat(&mut self, path: &str) -> Result<DirEntry> {
		let (v, _) = self.call(Op::Stat, path_arg(path), None, &mut |_| {})?;
		DirEntry::try_from(decode::<WireEntry>(v, "entry")?)
	}

	fn read_file(&mut self, path: &str, progress: &mut dyn FnMut(Progress)) -> Result<Vec<u8>> {
		let (_, payload) = self.call(Op::ReadFile, path_arg(path), None, progress)?;
		payload.ok_or_else(|| Error::Protocol("nspired sent no file contents".into()))
	}

	fn write_file(&mut self, path: &str, data: &[u8], progress: &mut dyn FnMut(Progress)) -> Result<()> {
		self.call(Op::WriteFile, path_arg(path), Some(data), progress).map(drop)
	}

	fn delete_file(&mut self, path: &str) -> Result<()> {
		self.simple(Op::DeleteFile, path_arg(path))
	}

	fn create_dir(&mut self, path: &str) -> Result<()> {
		self.simple(Op::CreateDir, path_arg(path))
	}

	fn delete_dir(&mut self, path: &str) -> Result<()> {
		self.simple(Op::DeleteDir, path_arg(path))
	}

	fn rename(&mut self, from: &str, to: &str) -> Result<()> {
		let mut m = Map::new();
		m.insert("from".into(), json!(from));
		m.insert("to".into(), json!(to));
		self.simple(Op::Rename, m)
	}

	fn copy_file(&mut self, from: &str, to: &str, overwrite: bool) -> Result<()> {
		let mut m = Map::new();
		m.insert("from".into(), json!(from));
		m.insert("to".into(), json!(to));
		m.insert("overwrite".into(), json!(overwrite));
		self.simple(Op::CopyFile, m)
	}

	fn screenshot(&mut self) -> Result<Screenshot> {
		let (v, payload) = self.call(Op::Screenshot, Map::new(), None, &mut |_| {})?;
		let dim = |k: &str| v.get(k).and_then(Value::as_u64).and_then(|n| u16::try_from(n).ok());
		match (dim("width"), dim("height"), payload) {
			(Some(w), Some(h), Some(png)) => decode_png(&png, w, h),
			_ => Err(Error::Protocol("nspired sent an incomplete screenshot".into())),
		}
	}

	fn send_key(&mut self, key: Key) -> Result<()> {
		let mut m = Map::new();
		m.insert("key".into(), json!(WireKey::from(key)));
		self.simple(Op::SendKey, m)
	}

	fn install_os(&mut self, image: &[u8], progress: &mut dyn FnMut(Progress)) -> Result<()> {
		// Never cut off a handheld that takes an image.
		let cancel = self.cancel.take();
		let r = self.call(Op::InstallOs, Map::new(), Some(image), progress).map(drop);
		self.cancel = cancel;
		r
	}

	fn set_cancel(&mut self, cancel: Option<Cancel>) {
		self.cancel = cancel;
	}
}

/// Hotplug events from [`Client::watch`] or [`watch`]. Ends when the daemon goes away.
#[derive(Debug)]
pub struct Watch {
	stream: UnixStream,
	id: Value,
	done: bool,
}

impl Iterator for Watch {
	type Item = Result<DeviceEvent>;

	fn next(&mut self) -> Option<Result<DeviceEvent>> {
		while !self.done {
			let s = &self.stream;
			let frame = match proto::read_frame(&mut &*s, |t| s.set_read_timeout(t), None, REPLY_TIMEOUT) {
				Ok(Some(f)) => f,
				Ok(None) => {
					self.done = true;
					return None;
				}
				Err(e) => {
					self.done = true;
					return Some(Err(conn_err(e)));
				}
			};
			if frame.json.get("id") != Some(&self.id) {
				continue;
			}
			if let Some(ev) = frame.json.get("event") {
				return Some(decode(ev.clone(), "event"));
			}
			self.done = true;
			return frame.json.get("error").map(|e| {
				Err(serde_json::from_value::<WireError>(e.clone()).map_or_else(
					|e| Error::Protocol(format!("bad error from nspired: {e}")),
					proto::error_from_wire,
				))
			});
		}
		None
	}
}

/// Whether connecting failed because no daemon listens (as opposed to a daemon that misbehaves).
fn no_daemon(e: &io::Error) -> bool {
	matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused)
}

fn daemon_err(e: io::Error) -> ConnectError {
	ConnectError::Daemon(e.to_string())
}

/// The daemon at `socket` if one listens there (`Ok(None)` if not).
fn daemon(socket: Option<&Path>) -> std::result::Result<Option<Client>, ConnectError> {
	let Some(path) = socket else { return Ok(None) };
	match Client::connect(path) {
		Ok(mut c) => {
			c.timeout = HELLO_TIMEOUT;
			Ok(Some(c))
		}
		Err(e) if no_daemon(&e) => {
			debug!("nspired is not running ({e}); using USB directly");
			Ok(None)
		}
		Err(e) => Err(daemon_err(e)),
	}
}

/// A calculator: through the daemon if it runs, otherwise over USB directly. `selector` picks one ([`select`]);
/// without the daemon, names and IDs are only known once a calculator is opened, so a [`Selector::Name`] that no
/// port or USB serial matches opens the candidates one by one (an index or port never opens another device).
pub fn connect(selector: &Selector) -> std::result::Result<Box<dyn Calculator>, ConnectError> {
	connect_via(socket_path().as_deref(), selector)
}

/// [`connect`] with an explicit daemon socket (`None`: go to USB directly).
pub fn connect_via(
	socket: Option<&Path>,
	selector: &Selector,
) -> std::result::Result<Box<dyn Calculator>, ConnectError> {
	if let Some(mut c) = daemon(socket)? {
		c.pin(selector)?;
		c.timeout = REPLY_TIMEOUT;
		return Ok(Box::new(c));
	}
	direct(selector)
}

fn open_usb(d: &usb::UsbDevice) -> std::result::Result<Device<usb::UsbTransport>, ConnectError> {
	Device::open_usb(d, Config::Nnse).map_err(|e| match e {
		Error::Transport(TransportError::PermissionDenied(_)) => {
			ConnectError::PermissionDenied(permission_fix(&port_name(d.bus, &d.port_chain)))
		}
		Error::Transport(TransportError::Busy(m)) => ConnectError::Busy(m),
		e => ConnectError::Link(e),
	})
}

fn direct(selector: &Selector) -> std::result::Result<Box<dyn Calculator>, ConnectError> {
	let found = usb::list().map_err(Error::from)?;
	let listed = usb_summaries(&found);
	match select(&listed, selector) {
		Ok(d) => {
			if let Some(e) = state_error(d) {
				return Err(e);
			}
			let i = listed
				.iter()
				.position(|l| l.port == d.port)
				.ok_or(ConnectError::NoDevice)?;
			return Ok(Box::new(open_usb(&found[i])?));
		}
		Err(ConnectError::NotFound { .. }) if matches!(selector, Selector::Name(_)) => {}
		Err(e) => return Err(e),
	}
	// Only the calculators know their names and IDs.
	let mut opened = Vec::new();
	let mut failure = None;
	for (d, l) in found.iter().zip(listed) {
		match open_usb(d).and_then(|mut c| c.info().map(|i| (c, i)).map_err(ConnectError::Link)) {
			Ok((c, i)) => {
				let summary = DeviceSummary {
					id: Some(i.id.clone()),
					name: i.name.clone(),
					model: Some(i.model.clone()),
					os_version: Some(proto::version_string(i.os_version)),
					state: DeviceState::Ready,
					..l
				};
				opened.push((c, summary));
			}
			Err(e) => failure = failure.or(Some(e)),
		}
	}
	let summaries: Vec<DeviceSummary> = opened.iter().map(|(_, s)| s.clone()).collect();
	match (select(&summaries, selector), failure) {
		(Ok(d), _) => {
			let port = d.port.clone();
			let i = opened
				.iter()
				.position(|(_, s)| s.port == port)
				.ok_or(ConnectError::NoDevice)?;
			Ok(Box::new(opened.swap_remove(i).0))
		}
		(Err(ConnectError::NoDevice), Some(f)) => Err(f),
		(Err(e), _) => Err(e),
	}
}

/// Whether the system refuses this user the device: no udev rule on Linux, another driver than WinUSB on Windows.
#[cfg(unix)]
fn no_access(d: &usb::UsbDevice) -> bool {
	let node = format!("/dev/bus/usb/{:03}/{:03}", d.bus, d.address);
	rustix::fs::access(
		node.as_str(),
		rustix::fs::Access::READ_OK | rustix::fs::Access::WRITE_OK,
	)
	.is_err_and(|e| e == rustix::io::Errno::ACCESS || e == rustix::io::Errno::PERM)
}

#[cfg(windows)]
fn no_access(d: &usb::UsbDevice) -> bool {
	!d.has_winusb()
}

fn usb_summaries(found: &[usb::UsbDevice]) -> Vec<DeviceSummary> {
	found
		.iter()
		.map(|d| {
			let port = port_name(d.bus, &d.port_chain);
			let denied = no_access(d);
			DeviceSummary {
				id: d.serial.as_deref().map(crate::clean_text),
				name: d.product.to_owned(),
				model: None,
				os_version: None,
				state: if denied {
					DeviceState::PermissionDenied
				} else {
					DeviceState::Available
				},
				message: denied.then(|| permission_fix(&port)),
				mount: None,
				product_id: d.product_id,
				port,
			}
		})
		.collect()
}

/// Every calculator, in the order [`Selector::Index`] counts: the daemon's view if it runs, otherwise what USB
/// enumeration shows (nothing is opened, so names are USB product strings and the state is
/// [`DeviceState::Available`] or [`DeviceState::PermissionDenied`]).
pub fn list_devices() -> std::result::Result<Vec<DeviceSummary>, ConnectError> {
	list_devices_via(socket_path().as_deref())
}

/// [`list_devices`] with an explicit daemon socket (`None`: USB enumeration only).
pub fn list_devices_via(socket: Option<&Path>) -> std::result::Result<Vec<DeviceSummary>, ConnectError> {
	if let Some(mut c) = daemon(socket)? {
		return Ok(c.devices()?);
	}
	Ok(usb_summaries(&usb::list().map_err(Error::from)?))
}

/// Hotplug events from the daemon (there is no fallback: without the daemon nothing watches USB).
pub fn watch() -> std::result::Result<Watch, ConnectError> {
	watch_via(&socket_path().ok_or(ConnectError::NoDaemon)?)
}

/// [`watch`] on an explicit daemon socket.
pub fn watch_via(socket: &Path) -> std::result::Result<Watch, ConnectError> {
	match Client::connect(socket) {
		Ok(c) => Ok(c.watch()?),
		Err(e) if no_daemon(&e) => Err(ConnectError::NoDaemon),
		Err(e) => Err(daemon_err(e)),
	}
}
