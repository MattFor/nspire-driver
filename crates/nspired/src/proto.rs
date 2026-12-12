//! The IPC wire protocol between `nspired` and its clients (design.md, "Daemon").
//!
//! A frame is a 4-byte big-endian length followed by that many bytes of UTF-8 JSON, always an object. An object
//! with `"payload": n` is followed by exactly `n` raw bytes (file contents, OS images, PNG screenshots).
//!
//! - Request: `{"id": 1, "op": "<op>", "device": "<selector, optional>", ...args}`.
//! - Replies to it: zero or more `{"id": 1, "progress": {"done": n, "total": n}}`, then exactly one
//!   `{"id": 1, "ok": <result>}` or `{"id": 1, "error": {"kind": ..., "message": ...}}`.
//! - `watch` instead streams `{"id": 1, "event": {"type": "added" | "changed" | "removed", "device": {...}}}`
//!   until the connection closes; it ends with an `error` only when the daemon shuts down.
//!
//! [`Op`] lists the operations and their arguments. Everything here is shared by the daemon and
//! [`crate::Client`], so the two cannot drift apart.

use std::io::{self, Read, Write};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nspire_link::{Battery, DeviceInfo, DirEntry, EntryKind, Error, Family, Key, Progress, TransportError, Version};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Largest JSON part of a frame either side accepts.
pub const MAX_JSON: u32 = 1 << 20;
/// Largest payload either side accepts: more than any calculator's storage or OS image.
pub const MAX_PAYLOAD: u64 = 256 << 20;

/// Every operation, with its arguments. Ops that take a payload say so; the others must not send one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
	/// `devices`: every calculator the daemon knows, as [`DeviceSummary`] objects. Takes no `device`.
	Devices,
	/// `info`: device information.
	Info,
	/// `list_dir {path}`: entries of a folder.
	ListDir,
	/// `stat {path}`: one entry.
	Stat,
	/// `read_file {path}`: replies `{"size": n}` with the file as payload.
	ReadFile,
	/// `write_file {path}` + payload.
	WriteFile,
	/// `delete_file {path}`.
	DeleteFile,
	/// `create_dir {path}`.
	CreateDir,
	/// `delete_dir {path}`.
	DeleteDir,
	/// `rename {from, to}`.
	Rename,
	/// `copy_file {from, to, overwrite?}`.
	CopyFile,
	/// `screenshot`: replies `{"width", "height", "format": "png"}` with the PNG as payload.
	Screenshot,
	/// `send_key {key: {ascii, scancode, modifier}}`.
	SendKey,
	/// `install_os` + payload (the OS image).
	InstallOs,
	/// `watch`: a stream of [`DeviceEvent`]s, starting with one `added` per known device. Takes no `device`.
	Watch,
}

impl Op {
	/// Every op, in protocol order.
	pub const ALL: [Op; 15] = [
		Op::Devices,
		Op::Info,
		Op::ListDir,
		Op::Stat,
		Op::ReadFile,
		Op::WriteFile,
		Op::DeleteFile,
		Op::CreateDir,
		Op::DeleteDir,
		Op::Rename,
		Op::CopyFile,
		Op::Screenshot,
		Op::SendKey,
		Op::InstallOs,
		Op::Watch,
	];

	/// The name on the wire.
	pub fn name(self) -> &'static str {
		match self {
			Op::Devices => "devices",
			Op::Info => "info",
			Op::ListDir => "list_dir",
			Op::Stat => "stat",
			Op::ReadFile => "read_file",
			Op::WriteFile => "write_file",
			Op::DeleteFile => "delete_file",
			Op::CreateDir => "create_dir",
			Op::DeleteDir => "delete_dir",
			Op::Rename => "rename",
			Op::CopyFile => "copy_file",
			Op::Screenshot => "screenshot",
			Op::SendKey => "send_key",
			Op::InstallOs => "install_os",
			Op::Watch => "watch",
		}
	}

	/// Parse a wire name.
	pub fn parse(name: &str) -> Option<Op> {
		Op::ALL.into_iter().find(|op| op.name() == name)
	}

	/// Whether the request carries a payload.
	pub fn takes_payload(self) -> bool {
		matches!(self, Op::WriteFile | Op::InstallOs)
	}
}

/// One frame: the JSON object and, if it declared one, the payload.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
	/// The JSON object, without the `payload` member.
	pub json: Map<String, Value>,
	/// The bytes that followed the JSON.
	pub payload: Option<Vec<u8>>,
}

fn invalid(msg: impl Into<String>) -> io::Error {
	io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// The JSON part of a frame, read; its payload, if it declares one, not yet.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Head {
	/// The JSON object, without the `payload` member.
	pub json: Map<String, Value>,
	/// The declared payload size (at most [`MAX_PAYLOAD`]).
	pub payload_len: Option<u64>,
}

/// Reads that must all finish by `until`: a slow sender cannot stretch a frame by trickling bytes.
struct Deadline<'a, R: ?Sized, F> {
	r: &'a mut R,
	set_timeout: &'a mut F,
	until: Instant,
}

impl<R: Read + ?Sized, F: FnMut(Option<Duration>) -> io::Result<()>> Read for Deadline<'_, R, F> {
	fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
		let left = self.until.saturating_duration_since(Instant::now());
		if left.is_zero() {
			return Err(io::Error::new(
				io::ErrorKind::TimedOut,
				"the frame took too long to arrive",
			));
		}
		(self.set_timeout)(Some(left))?;
		self.r.read(buf)
	}
}

/// Read the JSON part of a frame. `Ok(None)` is a clean end of stream before the first byte. `first_byte_timeout`
/// is how long to wait for a frame to start (`None` = forever); once it has started, the whole JSON part must
/// arrive within `timeout`. Oversized or malformed frames are [`io::ErrorKind::InvalidData`]; the stream is out of
/// step afterwards and must be closed. Follow with [`read_payload`] or [`skip_payload`] if it declares one.
pub fn read_head<F: FnMut(Option<Duration>) -> io::Result<()>>(
	r: &mut (impl Read + ?Sized),
	set_timeout: &mut F,
	first_byte_timeout: Option<Duration>,
	timeout: Duration,
) -> io::Result<Option<Head>> {
	let mut len = [0u8; 4];
	set_timeout(first_byte_timeout)?;
	loop {
		match r.read(&mut len[..1]) {
			Ok(0) => return Ok(None),
			Ok(_) => break,
			Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
			Err(e) => return Err(e),
		}
	}
	let mut r = Deadline {
		r,
		set_timeout,
		until: Instant::now() + timeout,
	};
	r.read_exact(&mut len[1..])?;
	let len = u32::from_be_bytes(len);
	if len > MAX_JSON {
		return Err(invalid(format!(
			"frame of {len} bytes exceeds the {MAX_JSON}-byte limit"
		)));
	}
	let mut text = vec![0u8; len as usize];
	r.read_exact(&mut text)?;
	let mut json = match serde_json::from_slice::<Value>(&text) {
		Ok(Value::Object(m)) => m,
		Ok(_) => return Err(invalid("frame is not a JSON object")),
		Err(e) => return Err(invalid(format!("frame is not valid JSON: {e}"))),
	};
	let payload_len = match json.remove("payload") {
		None | Some(Value::Null) => None,
		Some(v) => {
			let n = v.as_u64().ok_or_else(|| invalid("\"payload\" is not a byte count"))?;
			if n > MAX_PAYLOAD {
				return Err(invalid(format!(
					"payload of {n} bytes exceeds the {MAX_PAYLOAD}-byte limit"
				)));
			}
			Some(n)
		}
	};
	Ok(Some(Head { json, payload_len }))
}

/// Read a payload of `len` bytes, all within `timeout`. The buffer grows as bytes arrive instead of trusting the
/// declared size up front.
pub fn read_payload<F: FnMut(Option<Duration>) -> io::Result<()>>(
	r: &mut (impl Read + ?Sized),
	set_timeout: &mut F,
	len: u64,
	timeout: Duration,
) -> io::Result<Vec<u8>> {
	let mut buf = Vec::new();
	let mut r = Deadline {
		r,
		set_timeout,
		until: Instant::now() + timeout,
	};
	Read::take(&mut r, len).read_to_end(&mut buf)?;
	if buf.len() as u64 != len {
		return Err(io::Error::new(
			io::ErrorKind::UnexpectedEof,
			"connection closed inside a payload",
		));
	}
	Ok(buf)
}

/// Read and discard a payload of `len` bytes within `timeout` (keeps the stream in step without storing it).
pub fn skip_payload<F: FnMut(Option<Duration>) -> io::Result<()>>(
	r: &mut (impl Read + ?Sized),
	set_timeout: &mut F,
	len: u64,
	timeout: Duration,
) -> io::Result<()> {
	let mut r = Deadline {
		r,
		set_timeout,
		until: Instant::now() + timeout,
	};
	if io::copy(&mut Read::take(&mut r, len), &mut io::sink())? != len {
		return Err(io::Error::new(
			io::ErrorKind::UnexpectedEof,
			"connection closed inside a payload",
		));
	}
	Ok(())
}

/// Read one whole frame: [`read_head`], then [`read_payload`] with the same `timeout` for the payload.
pub fn read_frame(
	r: &mut (impl Read + ?Sized),
	mut set_timeout: impl FnMut(Option<Duration>) -> io::Result<()>,
	first_byte_timeout: Option<Duration>,
	timeout: Duration,
) -> io::Result<Option<Frame>> {
	let Some(head) = read_head(r, &mut set_timeout, first_byte_timeout, timeout)? else {
		return Ok(None);
	};
	let payload = match head.payload_len {
		Some(n) => Some(read_payload(r, &mut set_timeout, n, timeout)?),
		None => None,
	};
	Ok(Some(Frame {
		json: head.json,
		payload,
	}))
}

/// Encode the JSON part of a frame: the length prefix and the object, with `"payload": n` added when a payload of
/// `payload_len` bytes follows.
pub fn encode_header(json: &Map<String, Value>, payload_len: Option<usize>) -> io::Result<Vec<u8>> {
	if payload_len.is_some_and(|n| n as u64 > MAX_PAYLOAD) {
		return Err(invalid("payload too large"));
	}
	let text = match payload_len {
		Some(n) => {
			let mut obj = json.clone();
			obj.insert("payload".into(), json!(n));
			serde_json::to_vec(&obj)
		}
		None => serde_json::to_vec(json),
	}
	.map_err(io::Error::other)?;
	let len = u32::try_from(text.len())
		.ok()
		.filter(|&n| n <= MAX_JSON)
		.ok_or_else(|| invalid("frame too large"))?;
	let mut out = Vec::with_capacity(4 + text.len());
	out.extend_from_slice(&len.to_be_bytes());
	out.extend_from_slice(&text);
	Ok(out)
}

/// Encode one whole frame.
pub fn encode_frame(json: &Map<String, Value>, payload: Option<&[u8]>) -> io::Result<Vec<u8>> {
	let mut out = encode_header(json, payload.map(<[u8]>::len))?;
	if let Some(p) = payload {
		out.extend_from_slice(p);
	}
	Ok(out)
}

/// Write one frame (the payload is written from `payload` without copying it).
pub fn write_frame(w: &mut (impl Write + ?Sized), json: &Map<String, Value>, payload: Option<&[u8]>) -> io::Result<()> {
	w.write_all(&encode_header(json, payload.map(<[u8]>::len))?)?;
	if let Some(p) = payload {
		w.write_all(p)?;
	}
	w.flush()
}

/// An error on the wire: `kind` is the [`nspire_link::Error`] variant, `transport` the
/// [`nspire_link::TransportError`] variant when `kind` is `Transport`, `message` the human-readable text and
/// `detail` the variant's own string (what [`error_from_wire`] rebuilds it from).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireError {
	/// `NotFound`, `AlreadyExists`, `NotEmpty`, `IsDirectory`, `NotDirectory`, `InvalidPath`, `StorageFull`,
	/// `Refused`, `NotAllowed`, `Unsupported`, `Busy`, `CalculatorBusy`, `Protocol` or `Transport`. A daemon older
	/// than `NotAllowed` sends `Refused` for the same refusal; a client older than it reads `NotAllowed` as
	/// `Protocol` with the message. The same holds for `CalculatorBusy`, which an older daemon sends as `Busy`.
	pub kind: String,
	/// `Timeout`, `Disconnected`, `PermissionDenied`, `Busy` or `Io`, for `kind == "Transport"`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub transport: Option<String>,
	/// The error as a sentence.
	pub message: String,
	/// The variant's string field, if it has one.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub detail: Option<String>,
}

/// Encode an error.
pub fn error_to_wire(e: &Error) -> WireError {
	let (kind, transport, detail) = match e {
		Error::NotFound(s) => ("NotFound", None, Some(s)),
		Error::AlreadyExists(s) => ("AlreadyExists", None, Some(s)),
		Error::NotEmpty(s) => ("NotEmpty", None, Some(s)),
		Error::IsDirectory(s) => ("IsDirectory", None, Some(s)),
		Error::NotDirectory(s) => ("NotDirectory", None, Some(s)),
		Error::InvalidPath(s) => ("InvalidPath", None, Some(s)),
		Error::StorageFull => ("StorageFull", None, None),
		Error::Refused(s) => ("Refused", None, Some(s)),
		Error::NotAllowed(s) => ("NotAllowed", None, Some(s)),
		Error::Unsupported(s) => ("Unsupported", None, Some(s)),
		Error::Busy(s) => ("Busy", None, Some(s)),
		Error::CalculatorBusy(s) => ("CalculatorBusy", None, Some(s)),
		Error::Protocol(s) => ("Protocol", None, Some(s)),
		Error::Transport(t) => match t {
			TransportError::Timeout => ("Transport", Some("Timeout"), None),
			TransportError::Disconnected => ("Transport", Some("Disconnected"), None),
			TransportError::PermissionDenied(s) => ("Transport", Some("PermissionDenied"), Some(s)),
			TransportError::Busy(s) => ("Transport", Some("Busy"), Some(s)),
			TransportError::Io(s) => ("Transport", Some("Io"), Some(s)),
			// Both enums are non_exhaustive; error_from_wire reads these two as Io and Protocol with the message.
			_ => ("Transport", None, None),
		},
		_ => ("Protocol", None, None),
	};
	WireError {
		kind: kind.into(),
		transport: transport.map(Into::into),
		message: e.to_string(),
		detail: detail.cloned(),
	}
}

/// Decode an error. Unknown kinds (a newer daemon) become [`Error::Protocol`] carrying the message.
pub fn error_from_wire(w: WireError) -> Error {
	let d = w.detail.unwrap_or_else(|| w.message.clone());
	match (w.kind.as_str(), w.transport.as_deref()) {
		("NotFound", _) => Error::NotFound(d),
		("AlreadyExists", _) => Error::AlreadyExists(d),
		("NotEmpty", _) => Error::NotEmpty(d),
		("IsDirectory", _) => Error::IsDirectory(d),
		("NotDirectory", _) => Error::NotDirectory(d),
		("InvalidPath", _) => Error::InvalidPath(d),
		("StorageFull", _) => Error::StorageFull,
		("Refused", _) => Error::Refused(d),
		("NotAllowed", _) => Error::NotAllowed(d),
		("Unsupported", _) => Error::Unsupported(d),
		("Busy", _) => Error::Busy(d),
		("CalculatorBusy", _) => Error::CalculatorBusy(d),
		("Protocol", _) => Error::Protocol(d),
		("Transport", Some("Timeout")) => Error::Transport(TransportError::Timeout),
		("Transport", Some("Disconnected")) => Error::Transport(TransportError::Disconnected),
		("Transport", Some("PermissionDenied")) => Error::Transport(TransportError::PermissionDenied(d)),
		("Transport", Some("Busy")) => Error::Transport(TransportError::Busy(d)),
		("Transport", _) => Error::Transport(TransportError::Io(d)),
		_ => Error::Protocol(w.message),
	}
}

/// `{"id": id, "error": ...}`.
pub fn error_reply(id: &Value, e: &Error) -> Map<String, Value> {
	let mut m = Map::new();
	m.insert("id".into(), id.clone());
	m.insert("error".into(), json!(error_to_wire(e)));
	m
}

/// `{"id": id, "ok": result}`.
pub fn ok_reply(id: &Value, result: Value) -> Map<String, Value> {
	let mut m = Map::new();
	m.insert("id".into(), id.clone());
	m.insert("ok".into(), result);
	m
}

/// `{"id": id, "progress": {"done": n, "total": n}}`.
pub fn progress_reply(id: &Value, p: Progress) -> Map<String, Value> {
	let mut m = Map::new();
	m.insert("id".into(), id.clone());
	m.insert("progress".into(), json!({"done": p.done, "total": p.total}));
	m
}

/// What a calculator is doing, as far as the daemon knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceState {
	/// Being opened (USB reset, handshake, device info); requests wait for it.
	Opening,
	/// Connected; requests are served.
	Ready,
	/// Held by TI's software through the Wine bridge; requests fail with `Busy`.
	Leased,
	/// The USB device node is not accessible to this user: `message` has the fix (a udev rule).
	PermissionDenied,
	/// Another program holds the USB interface; the daemon takes over once it is released.
	Busy,
	/// Opening failed for another reason (`message`); retried periodically.
	Failed,
	/// Found on USB but not opened: listings made without the daemon.
	Available,
}

/// One calculator as `devices`, `watch` and [`crate::list_devices`] report it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSummary {
	/// The calculator's unique electronic ID, once it has been opened.
	pub id: Option<String>,
	/// Where it is plugged in: `usb:<bus>-<port chain>`, stable across re-enumeration.
	pub port: String,
	/// The calculator's name (device info), or the USB product string until it has been opened.
	pub name: String,
	/// Model, once opened, e.g. "TI-Nspire CX II-T CAS".
	pub model: Option<String>,
	/// OS version, once opened, e.g. "6.4.0.74".
	pub os_version: Option<String>,
	/// State.
	pub state: DeviceState,
	/// Why the calculator is not usable, with the fix, or `None`.
	pub message: Option<String>,
	/// Where the calculator is mounted, if it is.
	pub mount: Option<std::path::PathBuf>,
	/// USB product ID.
	pub product_id: u16,
}

/// A hotplug event from `watch`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "device", rename_all = "snake_case")]
pub enum DeviceEvent {
	/// A calculator appeared (or was already present when the watch started).
	Added(DeviceSummary),
	/// Its state, name or mount changed.
	Changed(DeviceSummary),
	/// It is gone.
	Removed(DeviceSummary),
}

impl DeviceEvent {
	/// The device the event is about.
	pub fn device(&self) -> &DeviceSummary {
		match self {
			DeviceEvent::Added(d) | DeviceEvent::Changed(d) | DeviceEvent::Removed(d) => d,
		}
	}
}

/// `6.4.0.74`.
pub fn version_string(v: Version) -> String {
	format!("{}.{}.{}.{}", v.major, v.minor, v.patch, v.build)
}

fn parse_version(s: &str) -> Option<Version> {
	let mut it = s.split('.');
	let v = Version {
		major: it.next()?.parse().ok()?,
		minor: it.next()?.parse().ok()?,
		patch: it.next()?.parse().ok()?,
		build: it.next()?.parse().ok()?,
	};
	it.next().is_none().then_some(v)
}

/// [`DeviceInfo`] on the wire: versions as `"6.4.0.74"`, `family` as `"cx_ii"` / `"classic"`, `battery` as
/// `"ok"`, `"low"` or the raw number, extended records as `[record, "hex"]` pairs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct WireInfo {
	pub name: String,
	pub id: String,
	pub hardware_type: u8,
	pub model: String,
	pub cas: bool,
	pub os_version: String,
	pub boot1_version: String,
	pub boot2_version: String,
	pub free_storage: u64,
	pub total_storage: u64,
	pub free_ram: u64,
	pub total_ram: u64,
	pub battery: Value,
	pub charging: bool,
	pub lcd_width: u16,
	pub lcd_height: u16,
	pub lcd_bpp: u8,
	pub os_extension: String,
	pub file_extension: String,
	pub run_level: u8,
	pub family: String,
	pub extended_records: Vec<(u8, String)>,
}

fn hex(b: &[u8]) -> String {
	b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
	if !s.len().is_multiple_of(2) {
		return None;
	}
	(0..s.len())
		.step_by(2)
		.map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
		.collect()
}

impl From<&DeviceInfo> for WireInfo {
	fn from(i: &DeviceInfo) -> WireInfo {
		WireInfo {
			name: i.name.clone(),
			id: i.id.clone(),
			hardware_type: i.hardware_type,
			model: i.model.clone(),
			cas: i.cas,
			os_version: version_string(i.os_version),
			boot1_version: version_string(i.boot1_version),
			boot2_version: version_string(i.boot2_version),
			free_storage: i.free_storage,
			total_storage: i.total_storage,
			free_ram: i.free_ram,
			total_ram: i.total_ram,
			battery: match i.battery {
				Battery::Ok => json!("ok"),
				Battery::Low => json!("low"),
				Battery::Unknown(b) => json!(b),
			},
			charging: i.charging,
			lcd_width: i.lcd_width,
			lcd_height: i.lcd_height,
			lcd_bpp: i.lcd_bpp,
			os_extension: i.os_extension.clone(),
			file_extension: i.file_extension.clone(),
			run_level: i.run_level,
			family: match i.family {
				Family::CxII => "cx_ii".into(),
				Family::Classic => "classic".into(),
			},
			extended_records: i.extended_records.iter().map(|(r, b)| (*r, hex(b))).collect(),
		}
	}
}

impl TryFrom<WireInfo> for DeviceInfo {
	type Error = Error;

	fn try_from(w: WireInfo) -> Result<DeviceInfo, Error> {
		let ver = |s: &str| parse_version(s).ok_or_else(|| Error::Protocol(format!("bad version {s:?} from nspired")));
		Ok(DeviceInfo {
			os_version: ver(&w.os_version)?,
			boot1_version: ver(&w.boot1_version)?,
			boot2_version: ver(&w.boot2_version)?,
			battery: match &w.battery {
				Value::String(s) if s == "ok" => Battery::Ok,
				Value::String(s) if s == "low" => Battery::Low,
				v => Battery::Unknown(
					v.as_u64()
						.and_then(|n| u8::try_from(n).ok())
						.ok_or_else(|| Error::Protocol(format!("bad battery {v} from nspired")))?,
				),
			},
			family: match w.family.as_str() {
				"cx_ii" => Family::CxII,
				"classic" => Family::Classic,
				f => return Err(Error::Protocol(format!("unknown family {f:?} from nspired"))),
			},
			extended_records: w
				.extended_records
				.iter()
				.map(|(r, h)| {
					unhex(h)
						.map(|b| (*r, b))
						.ok_or_else(|| Error::Protocol("bad extended record from nspired".into()))
				})
				.collect::<Result<_, _>>()?,
			name: w.name,
			id: w.id,
			hardware_type: w.hardware_type,
			model: w.model,
			cas: w.cas,
			free_storage: w.free_storage,
			total_storage: w.total_storage,
			free_ram: w.free_ram,
			total_ram: w.total_ram,
			charging: w.charging,
			lcd_width: w.lcd_width,
			lcd_height: w.lcd_height,
			lcd_bpp: w.lcd_bpp,
			os_extension: w.os_extension,
			file_extension: w.file_extension,
			run_level: w.run_level,
		})
	}
}

/// [`DirEntry`] on the wire: `kind` is `"file"` or `"directory"`, `modified` whole seconds since the Unix
/// epoch or `null`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct WireEntry {
	pub name: String,
	pub kind: String,
	pub size: u64,
	pub modified: Option<u64>,
}

impl From<&DirEntry> for WireEntry {
	fn from(e: &DirEntry) -> WireEntry {
		WireEntry {
			name: e.name.clone(),
			kind: match e.kind {
				EntryKind::File => "file".into(),
				EntryKind::Directory => "directory".into(),
			},
			size: e.size,
			modified: e
				.modified
				.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
				.map(|d| d.as_secs()),
		}
	}
}

impl TryFrom<WireEntry> for DirEntry {
	type Error = Error;

	fn try_from(w: WireEntry) -> Result<DirEntry, Error> {
		Ok(DirEntry {
			kind: match w.kind.as_str() {
				"file" => EntryKind::File,
				"directory" => EntryKind::Directory,
				k => return Err(Error::Protocol(format!("unknown entry kind {k:?} from nspired"))),
			},
			name: w.name,
			size: w.size,
			modified: w
				.modified
				.and_then(|s| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(s))),
		})
	}
}

/// [`Key`] on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct WireKey {
	pub ascii: u8,
	pub scancode: u8,
	pub modifier: u8,
}

impl From<Key> for WireKey {
	fn from(k: Key) -> WireKey {
		WireKey {
			ascii: k.ascii,
			scancode: k.scancode,
			modifier: k.modifier,
		}
	}
}

impl From<WireKey> for Key {
	fn from(k: WireKey) -> Key {
		Key {
			ascii: k.ascii,
			scancode: k.scancode,
			modifier: k.modifier,
		}
	}
}

/// `name (id or port)` for messages.
pub fn describe(d: &DeviceSummary) -> String {
	format!("{} ({})", d.name, d.id.as_deref().unwrap_or(&d.port))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn frame_bytes(json: &str, payload: &[u8]) -> Vec<u8> {
		let mut b = (json.len() as u32).to_be_bytes().to_vec();
		b.extend_from_slice(json.as_bytes());
		b.extend_from_slice(payload);
		b
	}

	fn read(bytes: &[u8]) -> io::Result<Option<Frame>> {
		read_frame(&mut &bytes[..], |_| Ok(()), None, Duration::from_secs(1))
	}

	#[test]
	fn frame_round_trip_with_and_without_payload() {
		let mut m = Map::new();
		m.insert("id".into(), json!(7));
		m.insert("op".into(), json!("write_file"));
		let mut wire = encode_frame(&m, Some(b"\x00\x01\x02")).unwrap();
		wire.extend(encode_frame(&m, None).unwrap());
		wire.extend(encode_frame(&m, Some(b"")).unwrap());
		let mut r = &wire[..];
		let f = read_frame(&mut r, |_| Ok(()), None, Duration::from_secs(1))
			.unwrap()
			.unwrap();
		assert_eq!(f.json, m);
		assert_eq!(f.payload.as_deref(), Some(&b"\x00\x01\x02"[..]));
		let f = read_frame(&mut r, |_| Ok(()), None, Duration::from_secs(1))
			.unwrap()
			.unwrap();
		assert_eq!((f.json, f.payload), (m.clone(), None));
		let f = read_frame(&mut r, |_| Ok(()), None, Duration::from_secs(1))
			.unwrap()
			.unwrap();
		assert_eq!(f.payload, Some(vec![]));
		assert!(
			read_frame(&mut r, |_| Ok(()), None, Duration::from_secs(1))
				.unwrap()
				.is_none()
		);
	}

	#[test]
	fn length_prefix_is_big_endian() {
		let wire = encode_frame(&Map::new(), None).unwrap();
		assert_eq!(wire, b"\x00\x00\x00\x02{}");
	}

	#[test]
	fn malformed_frames_are_invalid_data() {
		let bad = |b: &[u8]| read(b).unwrap_err().kind();
		assert_eq!(bad(&(MAX_JSON + 1).to_be_bytes()), io::ErrorKind::InvalidData);
		assert_eq!(bad(&frame_bytes("[1,2]", b"")), io::ErrorKind::InvalidData);
		assert_eq!(bad(&frame_bytes("{\"id\":", b"")), io::ErrorKind::InvalidData);
		assert_eq!(bad(&frame_bytes("\u{fffd}", b"")), io::ErrorKind::InvalidData);
		assert_eq!(bad(&frame_bytes("{\"payload\":-1}", b"")), io::ErrorKind::InvalidData);
		assert_eq!(
			bad(&frame_bytes("{\"payload\":\"3\"}", b"")),
			io::ErrorKind::InvalidData
		);
		let huge = format!("{{\"payload\":{}}}", MAX_PAYLOAD + 1);
		assert_eq!(bad(&frame_bytes(&huge, b"")), io::ErrorKind::InvalidData);
		// Truncated anywhere: EOF, never a short frame.
		assert_eq!(bad(&[0, 0]), io::ErrorKind::UnexpectedEof);
		assert_eq!(bad(&frame_bytes("{\"id\":1}", b"")[..6]), io::ErrorKind::UnexpectedEof);
		assert_eq!(
			bad(&frame_bytes("{\"payload\":4}", b"abc")),
			io::ErrorKind::UnexpectedEof
		);
		// A payload member of null means none.
		assert_eq!(
			read(&frame_bytes("{\"payload\":null}", b"")).unwrap().unwrap().payload,
			None
		);
	}

	#[test]
	fn a_trickling_frame_hits_the_whole_frame_deadline() {
		struct Slow(Vec<u8>);
		impl Read for Slow {
			fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
				std::thread::sleep(Duration::from_millis(30));
				if self.0.is_empty() || buf.is_empty() {
					return Ok(0);
				}
				buf[0] = self.0.remove(0);
				Ok(1)
			}
		}
		let wire = encode_frame(
			json!({"id": 1, "op": "devices", "pad": "xxxxxxxxxxxxxxxxxxxxxxxx"})
				.as_object()
				.unwrap(),
			None,
		)
		.unwrap();
		let err = read_frame(&mut Slow(wire), |_| Ok(()), None, Duration::from_millis(300)).unwrap_err();
		assert_eq!(err.kind(), io::ErrorKind::TimedOut);
		// A payload too: the head is fine, then the payload trickles.
		let mut wire = encode_frame(json!({"id": 1}).as_object().unwrap(), Some(&[7u8; 40])).unwrap();
		let head_len = wire.len() - 40;
		let mut r = &wire[..head_len];
		let head = read_head(&mut r, &mut |_| Ok(()), None, Duration::from_secs(1))
			.unwrap()
			.unwrap();
		assert_eq!(head.payload_len, Some(40));
		let payload = wire.split_off(head_len);
		let err = read_payload(
			&mut Slow(payload.clone()),
			&mut |_| Ok(()),
			40,
			Duration::from_millis(200),
		)
		.unwrap_err();
		assert_eq!(err.kind(), io::ErrorKind::TimedOut);
		skip_payload(&mut &payload[..], &mut |_| Ok(()), 40, Duration::from_secs(1)).unwrap();
		assert!(skip_payload(&mut &payload[..39], &mut |_| Ok(()), 40, Duration::from_secs(1)).is_err());
	}

	#[test]
	fn timeouts_are_set_per_phase() {
		let wire = encode_frame(&Map::new(), None).unwrap();
		let mut seen = Vec::new();
		read_frame(
			&mut &wire[..],
			|t| {
				seen.push(t);
				Ok(())
			},
			None,
			Duration::from_secs(3),
		)
		.unwrap();
		// Waiting for a frame: no limit; then what is left of the whole-frame budget before every read.
		assert_eq!(seen[0], None);
		assert!(seen.len() > 1 && seen[1..].iter().all(|t| t.is_some_and(|d| d <= Duration::from_secs(3))));
	}

	#[test]
	fn every_error_round_trips() {
		let all = [
			Error::NotFound("/a.tns".into()),
			Error::AlreadyExists("/b".into()),
			Error::NotEmpty("/c".into()),
			Error::IsDirectory("/d".into()),
			Error::NotDirectory("/e".into()),
			Error::InvalidPath("/f:".into()),
			Error::StorageFull,
			Error::Refused("OS image".into()),
			Error::NotAllowed("/Exit Test Mode.tns".into()),
			Error::Unsupported("x".into()),
			Error::Busy("leased".into()),
			Error::CalculatorBusy("write /a.tns: the calculator is busy".into()),
			Error::Protocol("garbage".into()),
			Error::Transport(TransportError::Timeout),
			Error::Transport(TransportError::Disconnected),
			Error::Transport(TransportError::PermissionDenied("udev".into())),
			Error::Transport(TransportError::Busy("held".into())),
			Error::Transport(TransportError::Io("eio".into())),
		];
		for e in all {
			let w = error_to_wire(&e);
			let text = serde_json::to_string(&w).unwrap();
			let back = error_from_wire(serde_json::from_str(&text).unwrap());
			assert_eq!(back.to_string(), e.to_string(), "{text}");
			assert_eq!(format!("{back:?}"), format!("{e:?}"));
		}
		let unknown = WireError {
			kind: "Teleported".into(),
			transport: None,
			message: "new".into(),
			detail: None,
		};
		assert!(matches!(error_from_wire(unknown), Error::Protocol(m) if m == "new"));
	}

	#[test]
	fn ops_have_unique_names() {
		for op in Op::ALL {
			assert_eq!(Op::parse(op.name()), Some(op));
		}
		assert_eq!(Op::parse("format_calculator"), None);
		assert_eq!(Op::ALL.iter().filter(|o| o.takes_payload()).count(), 2);
	}

	fn info() -> DeviceInfo {
		DeviceInfo {
			name: "Calc".into(),
			id: "1004".into(),
			hardware_type: 0x1C,
			model: "TI-Nspire CX II-T CAS".into(),
			cas: true,
			os_version: Version {
				major: 6,
				minor: 4,
				patch: 0,
				build: 74,
			},
			boot1_version: Version::default(),
			boot2_version: Version {
				major: 6,
				minor: 4,
				patch: 0,
				build: 1,
			},
			free_storage: 1,
			total_storage: 2,
			free_ram: 3,
			total_ram: 4,
			battery: Battery::Unknown(0xFF),
			charging: true,
			lcd_width: 320,
			lcd_height: 240,
			lcd_bpp: 16,
			os_extension: ".tco2".into(),
			file_extension: ".tns".into(),
			run_level: 4,
			family: Family::CxII,
			extended_records: vec![(4, vec![0, 0xAB]), (5, vec![])],
		}
	}

	#[test]
	fn info_entry_key_round_trip() {
		for battery in [Battery::Ok, Battery::Low, Battery::Unknown(7)] {
			let i = DeviceInfo { battery, ..info() };
			let text = serde_json::to_string(&WireInfo::from(&i)).unwrap();
			let back = DeviceInfo::try_from(serde_json::from_str::<WireInfo>(&text).unwrap()).unwrap();
			assert_eq!(back, i);
		}
		let e = DirEntry {
			name: "a.tns".into(),
			kind: EntryKind::File,
			size: 9,
			modified: Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
		};
		assert_eq!(DirEntry::try_from(WireEntry::from(&e)).unwrap(), e);
		let d = DirEntry {
			kind: EntryKind::Directory,
			modified: None,
			..e
		};
		assert_eq!(DirEntry::try_from(WireEntry::from(&d)).unwrap(), d);
		let k = Key {
			ascii: b'a',
			scancode: 0x66,
			modifier: 3,
		};
		assert_eq!(Key::from(WireKey::from(k)), k);
		let mut bad = WireInfo::from(&info());
		bad.os_version = "6.4".into();
		assert!(DeviceInfo::try_from(bad).is_err());
		let mut bad = WireInfo::from(&info());
		bad.extended_records = vec![(4, "abc".into())];
		assert!(DeviceInfo::try_from(bad).is_err());
		let mut bad = WireInfo::from(&info());
		bad.battery = json!(300);
		assert!(DeviceInfo::try_from(bad).is_err());
	}
}
