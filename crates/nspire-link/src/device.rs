//! [`Device`]: the services of protocol.md §8-13 over a [`Link`], implementing [`Calculator`].

use std::sync::Arc;
use std::time::Duration;

use log::{debug, info, warn};

use crate::calculator::{Calculator, Cancel};
use crate::error::{Error, Result};
use crate::keys;
use crate::link::{Link, LinkConfig, Peer, TimeSource};
use crate::packet::{Packet, addr, sid};
use crate::path;
use crate::screen;
use crate::services::{
	self, BAD_EXTENSION, CANCELLED, FORBIDDEN_NAME, NO_MORE_ENTRIES, OK, PROTOCOL_ERROR, STORAGE_FULL, file, status,
	status_error,
};
use crate::transport::{Family, Transport, TransportError};
use crate::types::{DeviceInfo, DirEntry, EntryKind, Key, Progress, Screenshot, Version};

/// Connection options for [`Device::connect_with`].
#[derive(Clone, Debug)]
pub struct Options {
	/// Time sent in the CX II handshake (protocol.md §5.6). It does not set the handheld's file clock.
	pub time: TimeSource,
	/// How long to wait for a reply to a request. As in TI's software, a file request waits at least 62 s (152 s
	/// for the first data of a read) and OS installation at least 62 s for each reply.
	pub timeout: Duration,
	/// Close the modal dialog that OS 5 and later show after a successful [`Calculator::write_file`],
	/// [`Calculator::read_file`] or [`Calculator::delete_file`] (see [`Device`]). Costs about half a second per
	/// such operation on those OSes. Default `true`.
	pub dismiss_dialogs: bool,
}

impl Default for Options {
	fn default() -> Self {
		Options {
			time: TimeSource::System,
			timeout: Duration::from_secs(10),
			dismiss_dialogs: true,
		}
	}
}

/// A document that the handheld sent to the computer ([`Device::receive_file`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReceivedFile {
	/// Its file name, without a folder: a plain name that ends in `.tns`, safe to join to a local folder.
	pub name: String,
	/// Its contents.
	pub data: Vec<u8>,
}

/// The largest document [`Device::receive_file`] takes; the largest handheld storage is about 115 MB.
const MAX_RECEIVED: usize = 128 << 20;

/// Pause after each key, before its session closes, as TI's software does (it waits 250 ms). One call that sent
/// 50 keys in 0.55 s made a CX II-T on OS 6.4 leave USB and restart. [`Device`] holds the link while it waits, so
/// no caller, and no second client of the daemon, can press keys faster than this.
pub const KEY_PAUSE: Duration = Duration::from_millis(250);

/// Whether one bulk OUT transfer in `family`'s framing carries a key press: the key message of protocol.md §11
/// to service 0x4042. Lets a relay of raw transfers (the Wine bridge) keep [`KEY_PAUSE`] between keys.
pub fn is_key_transfer(family: Family, data: &[u8]) -> bool {
	let packet = match family {
		Family::CxII => crate::nnse::Frame::decode(data)
			.ok()
			.filter(|(f, _)| f.service == crate::nnse::svc::NAVNET)
			.and_then(|(f, _)| Packet::decode(&f.payload).ok()),
		Family::Classic => Packet::decode(data).ok(),
	};
	packet.is_some_and(|(p, _)| p.dst_sid == sid::KEYS && p.data.len() == 26 && p.data[4..6] == [0x08, 0x02])
}
/// TI's wait for the reply to any file-service request (§2.7).
const FILE_TIMEOUT: Duration = Duration::from_secs(62);
/// TI's wait for the first data of a GetFile (§2.7).
const FIRST_DATA_TIMEOUT: Duration = Duration::from_secs(152);
/// TI's wait for each reply during OS installation (§2.7).
const OS_TIMEOUT: Duration = Duration::from_secs(62);
/// After 100 %: how long to wait for further progress frames before treating the handheld as rebooting.
const OS_TAIL: Duration = Duration::from_secs(2);
/// The transfer dialogs appeared 180-260 ms after the final status on OS 6.4; a screenshot takes about 90 ms.
const DIALOG_FIRST_LOOK: Duration = Duration::from_millis(60);
const DIALOG_POLL: Duration = Duration::from_millis(60);
/// Screenshots after the request before giving up: about 1.5 s on the CX II.
const DIALOG_LOOKS: u32 = 10;
/// Silence that ends the dismissal: a screenshot takes about 90 ms.
const DIALOG_SILENCE: Duration = Duration::from_secs(2);
/// Silence that ends an upload once its last chunk is out. The handheld then keeps the whole file, so a stop
/// there would only leave its dialog open. Short, so that a stopped call still ends in time.
const UPLOAD_END_SILENCE: Duration = Duration::from_secs(2);
/// How long the handheld gets to end a download that the caller stops.
const STOP_WAIT: Duration = Duration::from_secs(2);
/// CX II extended device-info records may be unknown to other OS versions, which then never answer.
const EXTENDED_TIMEOUT: Duration = Duration::from_millis(1500);
/// No calculator folder holds this many entries; a device that keeps sending them is broken.
const MAX_ENTRIES: usize = 100_000;
const FIRST_CLIENT: u16 = 0x8000;
/// Client ID of the one OS-version query per USB reset; sessions stop below it. A disconnected client ID must not
/// be used again before the next reset (§4.5).
const OS_CLIENT: u16 = u16::MAX;

/// One connected calculator.
///
/// Every operation runs in its own service session (a fresh client ID, closed with a disconnect afterwards), so
/// a wedged session never affects the next request (protocol.md §4.5, §12.4). If the link breaks (no ACK, the
/// calculator restarted the handshake, I/O error) the next operation first resets the transport and runs the
/// handshake again; a vanished device fails with [`TransportError::Disconnected`]. Once
/// [`Calculator::install_os`] had the image accepted, the handheld may be installing and rebooting, whatever the
/// call returned: every later operation fails with [`TransportError::Disconnected`] and [`Device::reconnect`] is
/// refused, so it is never reset while it installs; open it again once it is back (or
/// [`Device::force_reconnect`]).
///
/// On classic framing the device reads the OS version after the handshake. OS 1.x can corrupt its memory on
/// bursts of requests (protocol.md §4.8), so on OS 1.x every operation starts with a USB reset and handshake, as
/// tilibs does (tilibs adds an echo, which the handshake makes unnecessary).
///
/// Requests are checked before they are sent, so that nothing known to crash or wedge the handheld reaches it:
/// paths are validated (see [`crate::path`]), uploads and folder creation check that the parent folder exists,
/// uploads never replace a document whose name differs only in case, [`Calculator::copy_file`] never
/// overwrites unless asked, renames cannot move a folder into itself, and [`Calculator::delete_dir`] lists the
/// folder first because OS 1.x deletes non-empty folders recursively.
///
/// **Dialogs.** After every successful PutFile, GetFile and DeleteFile, OS 6.4 shows a modal dialog ("Document
/// Received" with Open / Go To / OK, "Document Sent", "Document Deleted") 180-260 ms after the final status;
/// it stays until dismissed, and a new one replaces the previous one (they do not stack). Esc closes it. With
/// [`Options::dismiss_dialogs`] (the default), on OS 5 and later (the CX II's OSes; older ones are not known to
/// show these dialogs, the OS version is read once), the device takes a screenshot right after such a request
/// succeeded, before the dialog is drawn, and then polls the screen (ten screenshots, about 1.5 s on the CX
/// II). It presses Esc, once, only when the screen looks like a dialog opened over it and then held still for
/// one poll: at least 1/25 of the screen below the status bar changed inside the centre box where the dialogs
/// are drawn, and nothing outside it got brighter (the handheld dims the rest). Then it waits until the dialog
/// has closed, so that a transfer right after it starts from a clean screen. If the screen does not change like
/// that, no key is sent: a handheld showing anything else, or someone using it (a menu, typing), is left alone.
/// A dialog that was already open and is replaced by an identical one (same document) cannot be told apart
/// from no dialog; it is left open, as the screen was found.
///
/// ```no_run
/// use nspire_link::{Calculator, Device};
///
/// # fn main() -> nspire_link::Result<()> {
/// let found = nspire_link::usb::list()?;
/// let mut calc = Device::open_usb(found.first().expect("no calculator"), nspire_link::usb::Config::Nnse)?;
/// let info = calc.info()?;
/// println!("{} OS {}.{}.{}.{}", info.model, info.os_version.major, info.os_version.minor,
///     info.os_version.patch, info.os_version.build);
/// for entry in calc.list_dir("/")? {
///     println!("{:?} {} {}", entry.kind, entry.size, entry.name);
/// }
/// let doc = calc.read_file("/Examples/demo.tns", &mut |p| eprintln!("{}/{}", p.done, p.total))?;
/// calc.write_file("/Examples/copy.tns", &doc, &mut |_| {})?;
/// # Ok(())
/// # }
/// ```
pub struct Device<T: Transport> {
	link: Link<T>,
	opts: Options,
	next_client: u16,
	/// An OS image was accepted: the handheld may be installing and will reboot and re-enumerate by itself.
	rebooting: bool,
	/// OS version, once read (from [`Calculator::info`] or a record `01` query).
	os: Option<Version>,
	/// [`OS_CLIENT`] was used since the last reset.
	os_asked: bool,
}

/// One service session: a client ID talking to one device service.
struct Session<'a, T: Transport> {
	link: &'a mut Link<T>,
	service: u16,
	client: u16,
	timeout: Duration,
}

impl<T: Transport> Session<'_, T> {
	fn send(&mut self, data: Vec<u8>) -> Result<()> {
		self.link.send(&Packet {
			src_addr: addr::HOST,
			src_sid: self.client,
			dst_addr: addr::CALC,
			dst_sid: self.service,
			ack: 0,
			seq: 0,
			data,
		})
	}

	fn recv_timeout(&mut self, timeout: Duration) -> Result<Vec<u8>> {
		Ok(self.link.recv(self.service, self.client, timeout)?.data)
	}

	/// The next answer within the session's timeout. None in time breaks the link: the answer may still come,
	/// so the next request resets the link instead of closing this session (protocol.md §2.7).
	fn recv(&mut self) -> Result<Vec<u8>> {
		let r = self.recv_timeout(self.timeout);
		if matches!(r, Err(Error::Transport(TransportError::Timeout))) {
			self.link.set_broken();
		}
		r
	}

	/// A reply that must start with `cmd`; returns the bytes after it. A status maps to an error.
	fn recv_cmd(&mut self, cmd: u8, op: &str, path: &str) -> Result<Vec<u8>> {
		let d = self.recv()?;
		match (d.first(), status(&d)) {
			(Some(&c), _) if c == cmd => Ok(d[1..].to_vec()),
			(_, Some(code)) => Err(status_error(code, op, path)),
			_ => Err(unexpected(op, path, &d)),
		}
	}

	/// A status reply that must be `FF 00`.
	fn expect_ok(&mut self, op: &str, path: &str) -> Result<()> {
		let d = self.recv()?;
		match status(&d) {
			Some(OK) => Ok(()),
			Some(code) => Err(status_error(code, op, path)),
			None => Err(unexpected(op, path, &d)),
		}
	}

	/// Stop a download with `left` bytes to come, between two chunks and the way TI's software does: `FF 0D`,
	/// which the handheld repeats once it has stopped sending. It reads a stop that comes after its last chunk as
	/// the final status and says no more. The session then closes as after a whole download. A handheld that does
	/// not stop in time breaks the link, so the next request resets it.
	fn stop_download(&mut self, mut left: u64) {
		let caller = self
			.link
			.set_cancel(Some(Arc::new(|quiet: Duration| quiet >= STOP_WAIT)));
		let deadline = crate::link::deadline(STOP_WAIT);
		let mut stopped = self.send(vec![0xFF, CANCELLED]);
		while stopped.is_ok() && left > 0 {
			match self.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
				Ok(d) if status(&d).is_some() => break,
				Ok(d) => left = left.saturating_sub((d.len() as u64).saturating_sub(1)),
				Err(e) => stopped = Err(e),
			}
		}
		self.link.set_cancel(caller);
		if let Err(e) = stopped {
			warn!("the calculator did not stop its download: {e}");
			self.link.set_broken();
		}
	}

	/// Data part of the next packet carrying `cmd` + one record byte `record`, skipping late replies to
	/// earlier records.
	fn recv_record(&mut self, record: u8, timeout: Duration) -> Result<Vec<u8>> {
		let deadline = crate::link::deadline(timeout);
		loop {
			let left = deadline.saturating_duration_since(std::time::Instant::now());
			if left.is_zero() {
				return Err(Error::Transport(TransportError::Timeout));
			}
			let d = self.recv_timeout(left)?;
			if d.first() == Some(&record) {
				return Ok(d[1..].to_vec());
			}
			debug!(
				"device info: reply {:02x?} while waiting for record {record:02x}",
				d.first()
			);
		}
	}

	/// Largest chunk of a split message.
	fn chunk(&self) -> usize {
		self.link.max_data() - 1
	}
}

/// The screen below the status bar (top eighth of the rows), where the transfer dialogs appear; the status bar
/// changes on its own (battery and charging icon).
fn below_status_bar(s: &Screenshot) -> &[u8] {
	let skip = usize::from(s.height / 8) * usize::from(s.width) * 3;
	s.rgb.get(skip..).unwrap_or_default()
}

/// Whether two screens differ below the status bar in at least 1/25 of their pixels. A transfer dialog changes
/// about half of the screen; a blinking cursor or a redrawn icon changes a few dozen pixels.
fn differ_widely(a: &Screenshot, b: &Screenshot) -> bool {
	let (a, b) = (below_status_bar(a), below_status_bar(b));
	if a.len() != b.len() {
		return true;
	}
	let changed = a
		.as_chunks::<3>()
		.0
		.iter()
		.zip(b.as_chunks::<3>().0)
		.filter(|(x, y)| x != y)
		.count();
	changed * 25 >= a.len() / 3
}

/// Whether `now` shows a transfer dialog opened over `before`: at least 1/25 of the screen below the status bar
/// changed inside the centre box where the dialogs are drawn (x 64-257, y 68-172 of 320x240 on OS 6.4), and
/// almost nothing outside it got brighter (the handheld dims the rest of the screen; a blinking cursor is
/// tolerated). A menu or typing changes pixels outside that box.
fn looks_like_dialog(before: &Screenshot, now: &Screenshot) -> bool {
	let (w, h) = (usize::from(now.width), usize::from(now.height));
	if (before.width, before.height) != (now.width, now.height)
		|| now.rgb.len() != w * h * 3
		|| before.rgb.len() != now.rgb.len()
	{
		return false;
	}
	let (mut inside, mut brighter) = (0, 0);
	for y in h / 8..h {
		for x in 0..w {
			let i = (y * w + x) * 3;
			let (a, b) = (&before.rgb[i..i + 3], &now.rgb[i..i + 3]);
			if a == b {
			} else if (w / 8..w * 7 / 8).contains(&x) && (h / 4..h * 3 / 4).contains(&y) {
				inside += 1;
			} else if a.iter().zip(b).any(|(p, q)| q > p) {
				brighter += 1;
			}
		}
	}
	let area = w * (h - h / 8);
	inside * 25 >= area && brighter * 250 <= area
}

fn unexpected(op: &str, path: &str, d: &[u8]) -> Error {
	let at = if path.is_empty() {
		op.to_owned()
	} else {
		format!("{op} {path}")
	};
	Error::Protocol(format!("{at}: unexpected reply {}", crate::link::hex(d)))
}

impl<T: Transport> Device<T> {
	/// Run the link handshake on a freshly opened or reset transport.
	pub fn connect(transport: T) -> Result<Self> {
		Self::connect_with(transport, Options::default())
	}

	/// [`Device::connect`] with options.
	pub fn connect_with(transport: T, options: Options) -> Result<Self> {
		let cfg = LinkConfig {
			time: options.time,
			..LinkConfig::default()
		};
		let mut link = Link::new(transport, cfg);
		link.connect()?;
		info!("link up ({:?} framing)", link.family());
		let mut dev = Device {
			link,
			opts: options,
			next_client: FIRST_CLIENT,
			rebooting: false,
			os: None,
			os_asked: false,
		};
		// Before any operation: OS 1.x needs the per-operation reset (see `ensure_link`).
		if dev.family() == Family::Classic {
			dev.os();
		}
		Ok(dev)
	}

	/// Reset the transport and run the handshake again (a USB port reset on real hardware). Done automatically
	/// before the next operation after the link broke. Refused while an OS installation may be running (see
	/// [`Device`]): the handheld leaves the bus by itself and must not be reset then.
	pub fn reconnect(&mut self) -> Result<()> {
		if self.rebooting {
			return Err(Error::Refused(
				"an OS installation may be running: the handheld reboots by itself; open it again once it is back"
					.into(),
			));
		}
		self.force_reconnect()
	}

	/// [`Device::reconnect`], even while an OS installation may be running.
	pub fn force_reconnect(&mut self) -> Result<()> {
		info!("resetting the link");
		self.next_client = FIRST_CLIENT;
		self.rebooting = false;
		self.os_asked = false;
		self.link.reset()
	}

	/// Let the handheld send documents to this computer (protocol.md §12.12), or refuse them, which is the default.
	/// TI's software never offers this to one handheld, and it is not confirmed on a real one. While it is on, call
	/// [`Device::receive_file`] often: a handheld waits for its answer.
	pub fn accept_files(&mut self, on: bool) {
		self.link.set_host_files(on);
	}

	/// Wait at most `wait` for the handheld to start sending a document, then receive all of it. `None` when it
	/// sent nothing. Needs [`Device::accept_files`]. It never resets the link: on a broken one it returns `None` at
	/// once, and the next request recovers it.
	pub fn receive_file(&mut self, wait: Duration) -> Result<Option<ReceivedFile>> {
		if self.rebooting || self.link.is_broken() {
			return Ok(None);
		}
		let deadline = crate::link::deadline(wait);
		loop {
			let left = deadline.saturating_duration_since(std::time::Instant::now());
			let Some(p) = self.link.recv_host_file(None, left)? else {
				return Ok(None);
			};
			// PROCESS_QUEUE (02) and EMPTY_QUEUE (06) get no answer from TI either, and nothing is queued here.
			if p.src_sid == sid::DISCONNECT || p.data.first() != Some(&file::PUT) {
				debug!("host file service: {} ignored", crate::link::hex(&p.data));
				continue;
			}
			let peer = Peer::of(&p);
			let received = self.receive_from(peer, &p.data);
			let code = match &received {
				Ok(_) => OK,
				Err((code, _)) => *code,
			};
			let answered = if self.link.is_broken() {
				Ok(())
			} else {
				self.answer(peer, vec![0xFF, code])
			};
			return match received {
				Ok(f) => answered.map(|()| Some(f)),
				Err((_, e)) => Err(e),
			};
		}
	}

	/// Take one PutFile of the handheld up to its last chunk. An error carries the status to answer with.
	fn receive_from(&mut self, peer: Peer, request: &[u8]) -> std::result::Result<ReceivedFile, (u8, Error)> {
		const OP: &str = "receive";
		let refused = |code, name: &str| (code, status_error(code, OP, name));
		// `03 01`, the padded path, then the size in the last 4 bytes (§12.4).
		let (Some(&file::DOCUMENT), Some((head, size))) = (request.get(1), request.split_last_chunk::<4>()) else {
			return Err((PROTOCOL_ERROR, unexpected(OP, "", request)));
		};
		let path = path::read_cstr(head.get(2..).unwrap_or_default());
		let name = path.rsplit('/').next().unwrap_or_default().to_owned();
		if name.is_empty() || path::validate(&format!("/{name}")).is_err() {
			return Err(refused(FORBIDDEN_NAME, &name));
		}
		if !name.ends_with(".tns") {
			return Err(refused(BAD_EXTENSION, &name));
		}
		let total = u32::from_be_bytes(*size) as usize;
		if total > MAX_RECEIVED {
			return Err((
				STORAGE_FULL,
				Error::Refused(format!("{OP} {name}: {total} bytes is more than a document can have")),
			));
		}
		self.answer(peer, vec![file::OK]).map_err(|e| (CANCELLED, e))?;
		let mut data = Vec::new();
		while data.len() < total {
			let p = match self.link.recv_host_file(Some(peer), self.opts.timeout) {
				Ok(Some(p)) => p,
				Ok(None) => return Err((CANCELLED, Error::Transport(TransportError::Timeout))),
				Err(e) => return Err((CANCELLED, e)),
			};
			match p.data.split_first() {
				_ if p.src_sid == sid::DISCONNECT => return Err(refused(CANCELLED, &name)),
				Some((&file::CONTENTS, chunk)) if !chunk.is_empty() && chunk.len() <= total - data.len() => {
					data.extend_from_slice(chunk);
				}
				Some((0xFF, _)) => return Err(refused(CANCELLED, &name)),
				_ => return Err((PROTOCOL_ERROR, unexpected(OP, &name, &p.data))),
			}
		}
		Ok(ReceivedFile { name, data })
	}

	/// Answer a session that the handheld opened to the host's file service.
	fn answer(&mut self, to: Peer, data: Vec<u8>) -> Result<()> {
		self.link.send(&Packet {
			src_addr: addr::HOST,
			src_sid: sid::FILE,
			dst_addr: to.addr,
			dst_sid: to.client,
			ack: 0,
			seq: 0,
			data,
		})
	}

	/// Framing in use.
	pub fn family(&self) -> Family {
		self.link.family()
	}

	/// The transport.
	pub fn transport(&self) -> &T {
		self.link.transport()
	}

	/// Give the transport back.
	pub fn into_transport(self) -> T {
		self.link.into_transport()
	}

	/// Echo service (protocol.md §8): the calculator returns `data` unchanged. A cheap liveness check. 1 to
	/// 254 bytes on classic framing, 1 to 1440 on the CX II (an empty echo is never answered).
	pub fn echo(&mut self, data: &[u8]) -> Result<Vec<u8>> {
		if data.is_empty() {
			return Err(Error::Unsupported("an empty echo is never answered".into()));
		}
		if data.len() > self.link.max_data() {
			return Err(Error::Unsupported(format!(
				"echo of {} bytes; at most {}",
				data.len(),
				self.link.max_data()
			)));
		}
		self.session(sid::ECHO, |s| {
			s.send(data.to_vec())?;
			s.recv()
		})
	}

	/// Press several keys in order, [`KEY_PAUSE`] apart.
	pub fn send_keys(&mut self, keys: &[Key]) -> Result<()> {
		keys.iter().try_for_each(|&k| self.send_key(k))
	}

	fn ensure_link(&mut self) -> Result<()> {
		// Never reset a handheld that is installing its OS; it leaves the bus by itself.
		if self.rebooting {
			return Err(Error::Transport(TransportError::Disconnected));
		}
		if self.link.stop_requested() {
			return Err(crate::link::cancelled());
		}
		if self.link.is_broken() || self.next_client == OS_CLIENT {
			self.reconnect()?;
		}
		// §4.8: bursts of requests corrupt OS 1.x's memory; tilibs resets before every operation.
		if (self.link.family() == Family::Classic && self.os().is_some_and(|v| v.major == 1)) || self.link.is_broken() {
			self.reconnect()?;
		}
		Ok(())
	}

	/// The OS version: known, or read once per reset (record `01` only). `None` if that failed.
	fn os(&mut self) -> Option<Version> {
		if self.os.is_none() && !self.os_asked && !self.link.is_broken() {
			self.os_asked = true;
			let timeout = self.opts.timeout;
			let r1 = self.run_session(OS_CLIENT, sid::DEVICE_INFO, |s| {
				s.send(vec![1])?;
				s.recv_record(1, timeout)
			});
			match r1 {
				Ok(r1) if r1.len() >= 40 => self.os = Some(services::version(&r1[36..40])),
				Ok(r1) => warn!("device information record 01 of {} bytes", r1.len()),
				Err(e) => warn!("could not read the OS version: {e}"),
			}
		}
		self.os
	}

	/// Run `f` in a new session to `service`, then close the session.
	fn session<R>(&mut self, service: u16, f: impl FnOnce(&mut Session<'_, T>) -> Result<R>) -> Result<R> {
		self.ensure_link()?;
		let client = self.next_client;
		self.next_client += 1;
		self.run_session(client, service, f)
	}

	fn run_session<R>(
		&mut self,
		client: u16,
		service: u16,
		f: impl FnOnce(&mut Session<'_, T>) -> Result<R>,
	) -> Result<R> {
		let timeout = if service == sid::FILE {
			self.opts.timeout.max(FILE_TIMEOUT)
		} else {
			self.opts.timeout
		};
		let mut s = Session {
			link: &mut self.link,
			service,
			client,
			timeout,
		};
		let result = f(&mut s);
		// As in `Session::recv`: a missing answer may still come; never wait twice on a silent handheld.
		if matches!(result, Err(Error::Transport(TransportError::Timeout))) {
			self.link.set_broken();
		}
		let closed = if self.link.is_broken() {
			Ok(())
		} else {
			self.link.send(&Packet {
				src_addr: addr::HOST,
				src_sid: sid::DISCONNECT,
				dst_addr: addr::CALC,
				dst_sid: service,
				ack: 0,
				seq: 0,
				data: client.to_be_bytes().to_vec(),
			})
		};
		self.link.forget(client);
		match (result, closed) {
			(Ok(v), Err(e)) => {
				// The request itself completed; the next operation recovers the link.
				warn!("closing session {client:04x} failed: {e}");
				Ok(v)
			}
			(r, _) => r,
		}
	}

	fn stat_opt(&mut self, path: &str) -> Result<Option<DirEntry>> {
		match self.stat(path) {
			Ok(e) => Ok(Some(e)),
			Err(Error::NotFound(_)) => Ok(None),
			Err(e) => Err(e),
		}
	}

	/// The parent of `path` must be an existing folder: an upload into a missing folder wedges the file
	/// service (§12.4).
	fn check_parent(&mut self, path: &str) -> Result<()> {
		let parent = path::parent(path);
		if parent == "/" {
			return Ok(());
		}
		match self.stat_opt(parent)? {
			Some(e) if e.kind == EntryKind::Directory => Ok(()),
			Some(_) => Err(Error::NotDirectory(parent.to_owned())),
			None => Err(Error::NotFound(format!("{parent} (parent of {path})"))),
		}
	}

	/// Bytes the longest path inside folder `dir` adds to `dir`.
	fn longest_below(&mut self, dir: &str) -> Result<usize> {
		let mut longest = 0;
		for e in self.list(dir)? {
			let mut n = 1 + e.name.len();
			if e.kind == EntryKind::Directory {
				n += self.longest_below(&format!("{dir}/{}", e.name))?;
			}
			longest = longest.max(n);
		}
		Ok(longest)
	}

	fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
		let path = path::validate(path)?;
		let request = path::request(&[file::DIR_INIT], &[path], &[])?;
		self.session(sid::FILE, |s| {
			s.send(request)?;
			s.expect_ok("list", path)?;
			let mut entries = Vec::new();
			let listed = loop {
				if let Err(e) = s.send(vec![file::DIR_NEXT]) {
					break Err(e);
				}
				let d = match s.recv() {
					Ok(d) => d,
					Err(e) => break Err(e),
				};
				match (d.first(), status(&d)) {
					(Some(&file::DIR_ENTRY), _) => match services::parse_entry(&d) {
						// Never handed on (Calculator::list_dir): navigation entries and names that would drive a terminal.
						Ok(e) if e.name == "." || e.name == ".." || e.name.chars().any(char::is_control) => {
							debug!("list {path}: skipped entry {:?}", e.name);
						}
						Ok(e) if entries.len() < MAX_ENTRIES => entries.push(e),
						Ok(_) => break Err(Error::Protocol(format!("list {path}: more than {MAX_ENTRIES} entries"))),
						Err(e) => break Err(e),
					},
					(_, Some(NO_MORE_ENTRIES)) => break Ok(()),
					(_, Some(code)) => break Err(status_error(code, "list", path)),
					_ => break Err(unexpected("list", path, &d)),
				}
			};
			// Always end the listing; the next DirEnumInit needs it (§12.2).
			let ended = s.send(vec![file::DIR_DONE]).and_then(|()| s.expect_ok("list", path));
			listed.and(ended).map(|()| entries)
		})
	}

	/// A file request answered by one status.
	fn simple(&mut self, request: Vec<u8>, op: &str, path: &str) -> Result<()> {
		self.session(sid::FILE, |s| {
			s.send(request)?;
			s.expect_ok(op, path)
		})
	}

	/// Whether a transfer dialog follows a successful PutFile, GetFile or DeleteFile and should be dismissed: OS 5
	/// and later (§12.11). Asked before the request so that the screenshot after it comes before the dialog.
	fn dismissing(&mut self) -> bool {
		self.opts.dismiss_dialogs && self.os().is_some_and(|v| v.major >= 5)
	}

	/// After a successful transfer: press Esc once when a transfer dialog opens (see [`Device`]), then wait until
	/// it has closed so that the next request starts from a clean screen. The request already succeeded, so a
	/// failure here is logged, not returned. The caller's stop check waits until the end: a stop here would
	/// leave the dialog open for the caller's next keys. Only 2 s of silence end it early.
	fn dismiss_dialog(&mut self) {
		let cancel = self
			.link
			.set_cancel(Some(Arc::new(|quiet: Duration| quiet >= DIALOG_SILENCE)));
		self.dismiss_dialog_now();
		self.link.set_cancel(cancel);
	}

	fn dismiss_dialog_now(&mut self) {
		// The dialog comes 180-260 ms after the final status; this screenshot (about 90 ms) is still without it.
		let Some(before) = self.look() else { return };
		self.link.sleep(DIALOG_FIRST_LOOK);
		let mut last: Option<Screenshot> = None;
		for _ in 0..DIALOG_LOOKS {
			let Some(now) = self.look() else { return };
			let still = last
				.as_ref()
				.is_some_and(|l| below_status_bar(l) == below_status_bar(&now));
			if still && looks_like_dialog(&before, &now) {
				debug!("transfer dialog shown; pressing Esc");
				if let Err(e) = self.send_key(keys::ESC) {
					return warn!("could not dismiss the transfer dialog: {e}");
				}
				for _ in 0..DIALOG_LOOKS {
					self.link.sleep(DIALOG_POLL);
					match self.look() {
						Some(after) if differ_widely(&after, &now) => return,
						Some(_) => {}
						None => return,
					}
				}
				return debug!("the transfer dialog did not close after Esc");
			}
			last = Some(now);
			self.link.sleep(DIALOG_POLL);
		}
		debug!("no transfer dialog appeared");
	}

	fn look(&mut self) -> Option<Screenshot> {
		self.screenshot()
			.map_err(|e| warn!("could not check for the transfer dialog: {e}"))
			.ok()
	}
}

impl<T: Transport> Calculator for Device<T> {
	fn info(&mut self) -> Result<DeviceInfo> {
		let family = self.link.family();
		let timeout = self.opts.timeout;
		self.session(sid::DEVICE_INFO, |s| {
			let mut records = Vec::new();
			for r in 1..=3 {
				s.send(vec![r])?;
				records.push(s.recv_record(r, timeout)?);
			}
			let mut extended = Vec::new();
			if family == Family::CxII {
				for r in 4..=8 {
					s.send(vec![r])?;
					match s.recv_record(r, EXTENDED_TIMEOUT) {
						Ok(d) => extended.push((r, d)),
						Err(Error::Transport(TransportError::Timeout)) => debug!("no device-info record {r:02x}"),
						Err(e) => return Err(e),
					}
				}
			}
			services::parse_info(&records[0], &records[1], &records[2], family, extended)
		})
	}

	fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>> {
		match self.list(path) {
			// DirEnumInit on a file answers "does not exist" (`FF 0A`).
			Err(Error::NotFound(p)) if self.stat_opt(&p)?.is_some_and(|e| e.kind == EntryKind::File) => {
				Err(Error::NotDirectory(p))
			}
			r => r,
		}
	}

	fn stat(&mut self, path: &str) -> Result<DirEntry> {
		let path = path::validate(path)?;
		let request = path::request(&[file::ATTRIBUTES, file::DOCUMENT], &[path], &[])?;
		self.session(sid::FILE, |s| {
			s.send(request)?;
			let d = s.recv_cmd(file::ATTRIBUTES, "stat", path)?;
			services::parse_attributes(&d, path::name(path))
		})
	}

	fn read_file(&mut self, path: &str, progress: &mut dyn FnMut(Progress)) -> Result<Vec<u8>> {
		let path = path::validate(path)?;
		let request = path::request(&[file::GET, file::DOCUMENT], &[path], &[])?;
		let dismiss = self.dismissing();
		let mut stopped = false;
		let data = self.session(sid::FILE, |s| {
			s.send(request)?;
			let head = s.recv_cmd(file::PUT, "read", path)?;
			// `01`, an empty padded name, then the size in the last 4 bytes (§12.5).
			let Some(size) = head
				.len()
				.checked_sub(4)
				.filter(|_| head.len() >= 5)
				.map(|i| &head[i..])
			else {
				return Err(unexpected("read", path, &head));
			};
			let total = u64::from(u32::from_be_bytes([size[0], size[1], size[2], size[3]]));
			progress(Progress { done: 0, total });
			s.send(vec![file::OK])?;
			let mut data = Vec::with_capacity(total.min(16 << 20) as usize);
			let reply = s.timeout;
			s.timeout = reply.max(FIRST_DATA_TIMEOUT);
			while (data.len() as u64) < total {
				let chunk = s.recv_cmd(file::CONTENTS, "read", path)?;
				s.timeout = reply;
				if chunk.is_empty() || (data.len() + chunk.len()) as u64 > total {
					return Err(Error::Protocol(format!(
						"read {path}: chunk of {} bytes at {} of {total}",
						chunk.len(),
						data.len()
					)));
				}
				data.extend_from_slice(&chunk);
				progress(Progress {
					done: data.len() as u64,
					total,
				});
				// A flowing download never pauses long enough for the link to ask the caller's check.
				let left = total - data.len() as u64;
				if left > 0 && s.link.stop_requested() {
					s.stop_download(left);
					stopped = !s.link.is_broken();
					return Err(crate::link::cancelled());
				}
			}
			s.send(vec![0xFF, OK])?;
			Ok(data)
		});
		if dismiss && (data.is_ok() || stopped) {
			self.dismiss_dialog();
		}
		data
	}

	fn write_file(&mut self, path: &str, data: &[u8], progress: &mut dyn FnMut(Progress)) -> Result<()> {
		let path = path::validate(path)?;
		path::refuse_exit_test_mode(path)?;
		let Ok(size) = u32::try_from(data.len()) else {
			return Err(Error::Refused(format!(
				"write {path}: {} bytes exceeds the 4 GiB protocol limit",
				data.len()
			)));
		};
		if path == "/" {
			return Err(Error::IsDirectory(path.into()));
		}
		let request = path::request(&[file::PUT, file::DOCUMENT], &[path], &size.to_be_bytes())?;
		self.check_parent(path)?;
		if let Some(existing) = self.stat_opt(path)? {
			if existing.kind == EntryKind::Directory {
				return Err(Error::IsDirectory(path.into()));
			}
			// Names match case-insensitively: a PutFile of A.tns would silently replace a.tns (§12.9).
			let name = path::name(path);
			if let Some(other) = self
				.list(path::parent(path))?
				.into_iter()
				.find(|e| e.name != name && path::fold(&e.name) == path::fold(name))
			{
				return Err(Error::AlreadyExists(format!(
					"{path}: the calculator has {} there, and its names ignore case",
					other.name
				)));
			}
		}
		let dismiss = self.dismissing();
		let total = u64::from(size);
		let mut caller = None;
		let sent = self.session(sid::FILE, |s| {
			s.send(request)?;
			let ready = s.recv()?;
			match (ready.as_slice(), status(&ready)) {
				([file::OK, ..], _) => {}
				(_, Some(code)) => return Err(status_error(code, "write", path)),
				_ => return Err(unexpected("write", path, &ready)),
			}
			progress(Progress { done: 0, total });
			let mut done = 0u64;
			let chunks = data.chunks(s.chunk());
			let last = chunks.len().saturating_sub(1);
			for (i, c) in chunks.enumerate() {
				if i == last {
					// From the last chunk on the handheld keeps the whole file: only silence may end the rest,
					// its final status and the session's close.
					caller = Some(
						s.link
							.set_cancel(Some(Arc::new(|quiet: Duration| quiet >= UPLOAD_END_SILENCE))),
					);
				}
				let mut m = Vec::with_capacity(c.len() + 1);
				m.push(file::CONTENTS);
				m.extend_from_slice(c);
				s.send(m)?;
				done += c.len() as u64;
				progress(Progress { done, total });
			}
			s.expect_ok("write", path)
		});
		if let Some(cancel) = caller {
			self.link.set_cancel(cancel);
		}
		sent?;
		if dismiss {
			self.dismiss_dialog();
		}
		Ok(())
	}

	fn delete_file(&mut self, path: &str) -> Result<()> {
		let path = path::validate(path)?;
		if path == "/" {
			return Err(Error::IsDirectory(path.into()));
		}
		let request = path::request(&[file::DELETE, file::DOCUMENT], &[path], &[])?;
		let dismiss = self.dismissing();
		self.simple(request, "delete", path)?;
		if dismiss {
			self.dismiss_dialog();
		}
		Ok(())
	}

	fn create_dir(&mut self, path: &str) -> Result<()> {
		let path = path::validate(path)?;
		if path == "/" {
			return Err(Error::AlreadyExists(path.into()));
		}
		let request = path::request(&[file::NEW_FOLDER, file::FOLDER], &[path], &[])?;
		self.check_parent(path)?;
		self.simple(request, "create folder", path)
	}

	fn delete_dir(&mut self, path: &str) -> Result<()> {
		let path = path::validate(path)?;
		if path == "/" {
			return Err(Error::InvalidPath("cannot delete the root folder".into()));
		}
		let request = path::request(&[file::DELETE_FOLDER, file::FOLDER], &[path], &[])?;
		// Older OSes delete non-empty folders with their contents (§4.8): never ask them to.
		if !self.list_dir(path)?.is_empty() {
			return Err(Error::NotEmpty(path.into()));
		}
		self.simple(request, "delete folder", path)
	}

	fn rename(&mut self, from: &str, to: &str) -> Result<()> {
		let (from, to) = (path::validate(from)?, path::validate(to)?);
		path::refuse_exit_test_mode(to)?;
		if from == "/" || to == "/" {
			return Err(Error::InvalidPath("cannot rename the root folder".into()));
		}
		// A new case of the same name is not "into itself": the calculator refuses that one (`FF 12`, §12.9).
		if path::fold(from) != path::fold(to) && path::is_within(to, from) {
			return Err(Error::InvalidPath(format!("cannot move {from} into itself ({to})")));
		}
		let request = path::request(&[file::RENAME, file::DOCUMENT], &[from, to], &[])?;
		let entry = self.stat(from)?;
		if from == to {
			return Ok(());
		}
		self.check_parent(to)?;
		// A longer folder path makes every path inside it longer, and no request may reach one past the cap.
		if entry.kind == EntryKind::Directory && to.len() > from.len() {
			let inside = to.len() + self.longest_below(from)?;
			if inside > path::MAX_PATH {
				return Err(Error::InvalidPath(format!(
					"rename {from} to {to}: a path inside would be {inside} bytes, over the {}-byte limit",
					path::MAX_PATH
				)));
			}
		}
		self.session(sid::FILE, |s| {
			s.send(request)?;
			let d = s.recv()?;
			match status(&d) {
				Some(OK) => Ok(()),
				Some(code @ 0x0A) => Err(status_error(code, "rename", from)),
				Some(code) => Err(status_error(code, "rename", to)),
				None => Err(unexpected("rename", from, &d)),
			}
		})
	}

	fn copy_file(&mut self, from: &str, to: &str, overwrite: bool) -> Result<()> {
		let (from, to) = (path::validate(from)?, path::validate(to)?);
		path::refuse_exit_test_mode(to)?;
		// The calculator's names may be case-insensitive; copying a file onto itself could destroy it.
		if path::fold(from) == path::fold(to) {
			return Err(Error::InvalidPath(format!("copy {from} onto itself")));
		}
		let request = path::request(&[file::COPY, file::DOCUMENT], &[from, to], &[])?;
		match self.stat(from)? {
			e if e.kind == EntryKind::Directory => return Err(Error::IsDirectory(from.into())),
			_ => {}
		}
		self.check_parent(to)?;
		match self.stat_opt(to)? {
			Some(e) if e.kind == EntryKind::Directory => return Err(Error::IsDirectory(to.into())),
			// OS 6.4 overwrites silently (§12.6).
			Some(_) if !overwrite => return Err(Error::AlreadyExists(to.into())),
			_ => {}
		}
		self.session(sid::FILE, |s| {
			s.send(request)?;
			let d = s.recv()?;
			match status(&d) {
				Some(OK) => Ok(()),
				Some(code @ 0x0A) => Err(status_error(code, "copy", from)),
				Some(code) => Err(status_error(code, "copy", to)),
				None => Err(unexpected("copy", from, &d)),
			}
		})
	}

	fn screenshot(&mut self) -> Result<Screenshot> {
		self.session(sid::SCREENSHOT, |s| {
			s.send(vec![0x00])?;
			let head = s.recv_cmd(0x01, "screenshot", "")?;
			let h = screen::Header::parse(&head)?;
			let want = h.rle_size as usize;
			let mut rle = Vec::with_capacity(want);
			while rle.len() < want {
				let chunk = s.recv_cmd(0x02, "screenshot", "")?;
				if chunk.is_empty() {
					return Err(Error::Protocol("screenshot: empty data packet".into()));
				}
				rle.extend_from_slice(&chunk);
			}
			if rle.len() > want {
				debug!("screenshot: {} RLE bytes, {want} announced", rle.len());
			}
			screen::decode(&h, &rle)
		})
	}

	fn send_key(&mut self, key: Key) -> Result<()> {
		self.session(sid::KEYS, |s| {
			s.send(vec![0x01, 0x00, 0x00, 0x80])?;
			let mut m = vec![0u8; 26];
			m[4] = 0x08;
			m[5] = 0x02;
			m[6] = key.ascii;
			m[8] = key.scancode;
			m[24] = key.modifier;
			let sent = s.send(m);
			// Also after a failed send: the key may have reached the handheld.
			s.link.sleep(KEY_PAUSE);
			sent
		})
	}

	fn install_os(&mut self, image: &[u8], progress: &mut dyn FnMut(Progress)) -> Result<()> {
		// A handheld that takes an image is never cut off.
		let cancel = self.link.set_cancel(None);
		let r = self.install(image, progress);
		self.link.set_cancel(cancel);
		r
	}

	fn set_cancel(&mut self, cancel: Option<Cancel>) {
		self.link.set_cancel(cancel);
	}
}

impl<T: Transport> Device<T> {
	fn install(&mut self, image: &[u8], progress: &mut dyn FnMut(Progress)) -> Result<()> {
		let Ok(size) = u32::try_from(image.len()) else {
			return Err(Error::Refused(format!(
				"install OS: {} bytes exceeds the 4 GiB protocol limit",
				image.len()
			)));
		};
		if image.is_empty() {
			return Err(Error::Refused("install OS: empty image".into()));
		}
		// Upload is the first half of the progress, installation the second.
		let total = 2 * u64::from(size);
		let mut accepted = false;
		let installed = self.session(sid::OS, |s| {
			s.timeout = s.timeout.max(OS_TIMEOUT);
			let mut announce = vec![file::PUT];
			announce.extend_from_slice(&size.to_be_bytes());
			s.send(announce)?;
			let ready = s.recv()?;
			match (ready.as_slice(), status(&ready)) {
				([file::OK, ..], _) => {}
				(_, Some(code)) => return Err(services::install_error(code)),
				_ => return Err(unexpected("install OS", "", &ready)),
			}
			progress(Progress { done: 0, total });
			let mut sent = 0u64;
			let mut validated = false;
			let chunk = s.chunk();
			for (i, c) in image.chunks(chunk).enumerate() {
				let mut m = Vec::with_capacity(c.len() + 1);
				m.push(file::CONTENTS);
				m.extend_from_slice(c);
				s.send(m)?;
				sent += c.len() as u64;
				progress(Progress { done: sent, total });
				// The header verdict comes after the first chunk (`FF 00`, or `04` = send more and `FF 00` later).
				let reply = if i == 0 {
					Some(s.recv()?)
				} else {
					s.link.try_recv(s.service, s.client).map(|p| p.data)
				};
				match reply.as_deref().map(|d| (d, status(d))) {
					None | Some(([file::OK, ..], _)) => {}
					Some((_, Some(OK))) => {
						validated = true;
						accepted = true;
					}
					Some((_, Some(code))) => return Err(services::install_error(code)),
					Some((d, None)) => debug!("install OS: {} during upload ignored", crate::link::hex(d)),
				}
			}
			if !validated {
				debug!("install OS: no header verdict during the upload");
			}
			loop {
				let d = s.recv()?;
				match (d.as_slice(), status(&d)) {
					([0x06, pct, ..], _) => {
						accepted = true;
						let pct = u64::from(*pct).min(100);
						progress(Progress {
							done: u64::from(size) + u64::from(size) * pct / 100,
							total,
						});
						if pct >= 100 {
							// The handheld installs and reboots now; no final status follows (§13). Progress frames
							// that still come (101 %) are read and acknowledged until it goes quiet or leaves the bus.
							for _ in 0..8 {
								match s.recv_timeout(OS_TAIL) {
									Ok(d) => debug!("install OS: {} after 100 %", crate::link::hex(&d)),
									Err(_) => break,
								}
							}
							s.link.set_broken();
							return Ok(());
						}
					}
					(_, Some(OK)) | ([file::OK, ..], _) => {}
					(_, Some(code)) => return Err(services::install_error(code)),
					_ => return Err(unexpected("install OS", "", &d)),
				}
			}
		});
		// Once the image was accepted the handheld may be installing, whatever went wrong afterwards.
		self.rebooting = accepted || installed.is_ok();
		installed
	}
}
