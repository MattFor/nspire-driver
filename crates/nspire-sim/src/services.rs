//! Device services (protocol.md §6-§13): echo, device information, screenshot, key presses, file management
//! with OS 6.4 semantics, OS installation, and the handheld's own file-service notifications.

use std::time::Duration;

use nspire_link::{Family, Key, Version};

use crate::classic::SID_DISCONNECT;
use crate::codec::{NavPacket, put_string, take_string};
use crate::device::{Device, Dialog, KEY_GAP, OutKind, REBOOT_TIME, RESPONSE_LATENCY, SLOW_LATENCY};
use crate::fault::{Fault, Phase};
use crate::fs::{Entry, components, status::*};

pub(crate) const SID_ECHO: u16 = 0x4002;
pub(crate) const SID_INFO: u16 = 0x4020;
pub(crate) const SID_SHOT: u16 = 0x4024;
pub(crate) const SID_KEYS: u16 = 0x4042;
pub(crate) const SID_FILES: u16 = 0x4060;
pub(crate) const SID_OS: u16 = 0x4080;

/// Device services that exist (ACKed on the classic, NACKed otherwise), from the table in §3.5.
const DEVICE_SERVICES: [u16; 18] = [
	0x4001, 0x4002, 0x4003, 0x4004, 0x4020, 0x4021, 0x4022, 0x4023, 0x4024, 0x4041, 0x4042, 0x4043, 0x4060, 0x4070,
	0x4080, 0x4090, 0x40DE, 0x5000,
];

pub(crate) fn device_service_exists(sid: u16) -> bool {
	DEVICE_SERVICES.contains(&sid)
}

/// PutFile paths of this many bytes or more are refused with `FF 13`; NewFolder crashes OS 6.4 there.
const LONG_PATH: usize = 247;

/// State of one host client's session with one service.
#[derive(Clone, Debug)]
pub(crate) enum Session {
	Listing {
		entries: Vec<Entry>,
		pos: usize,
	},
	Put {
		path: String,
		size: usize,
		data: Vec<u8>,
	},
	/// After `FF 09`: the file service ignores this client for good (§12.4).
	Wedged,
	GetStart {
		path: String,
		data: Vec<u8>,
	},
	GetDone {
		path: String,
	},
	Os {
		size: usize,
		data: Vec<u8>,
		chunks: u32,
		validated: bool,
		failed: bool,
	},
}

/// A PutFile of the handheld to the host's file service (§12.12).
#[derive(Clone, Debug)]
pub(crate) struct HostPut {
	client: u16,
	data: Vec<u8>,
	stop_after: Option<usize>,
	/// The host's final status.
	pub(crate) status: Option<u8>,
}

/// A request path field: padded, non-empty, UTF-8, shorter than 260 bytes. Returns the path and the
/// offset after the field.
fn path_arg(data: &[u8]) -> Result<(String, usize), u8> {
	let (s, padded, end) = take_string(data).ok_or(INVALID_NAME)?;
	if !padded || s.is_empty() {
		return Err(INVALID_NAME);
	}
	if s.len() >= 260 {
		return Err(TOO_LARGE);
	}
	let s = std::str::from_utf8(s).map_err(|_| BAD_FILE_NAME)?;
	Ok((s.to_owned(), end))
}

fn name_of(path: &str) -> &str {
	path.rsplit('/').next().unwrap_or(path)
}

fn is_doc(ext: &str, name: &str) -> bool {
	name.ends_with(ext) && name.len() > ext.len()
}

/// Characters OS 6.4 refused in names (`FF 16`); only these two were seen.
fn forbidden(name: &str) -> bool {
	name.contains([':', '?'])
}

fn version_bytes(v: Version) -> [u8; 4] {
	let [hi, lo] = v.build.to_be_bytes();
	[v.major, v.minor.wrapping_mul(10).wrapping_add(v.patch), hi, lo]
}

/// Parse `X.Y.Z.B`.
fn parse_version(s: &str) -> Option<Version> {
	let mut it = s.split('.');
	let mut n = || it.next()?.parse::<u16>().ok();
	let (major, minor, patch, build) = (n()?, n()?, n()?, n()?);
	Some(Version {
		major: u8::try_from(major).ok()?,
		minor: u8::try_from(minor).ok()?,
		patch: u8::try_from(patch).ok()?,
		build,
	})
}

/// Build an OS image the simulator accepts for a model with OS extension `ext` (e.g. `".tcc2"`): the
/// simulator's convention is an image starting with `TI-Nspire<ext> <version>` and a NUL, followed by any
/// payload (`payload_len` filler bytes here). Real images are not modelled.
pub fn os_image(ext: &str, version: Version, payload_len: usize) -> Vec<u8> {
	let mut img = format!(
		"TI-Nspire{ext} {}.{}.{}.{}",
		version.major, version.minor, version.patch, version.build
	)
	.into_bytes();
	img.push(0);
	img.extend((0..payload_len).map(|i| (i * 7 + 3) as u8));
	img
}

impl Device {
	/// The document extension is case-sensitive: OS 6.4 refuses `.TNS` with `FF 15` (§12.9).
	fn is_doc(&self, name: &str) -> bool {
		is_doc(&self.profile.doc_extension, name)
	}

	fn storage_free(&self) -> u64 {
		if self.faults.has(|f| *f == Fault::StorageFull) {
			return 0;
		}
		self.profile
			.storage_total
			.saturating_sub(self.profile.storage_reserved)
			.saturating_sub(self.fs.used())
	}

	fn status(&mut self, req: &NavPacket, code: u8, delay: Duration) {
		self.send_nav(req.dst_sid, req.src_sid, vec![0xFF, code], delay);
	}

	/// A NavNet packet accepted by the link layer, addressed to a device service.
	pub(crate) fn navnet_in(&mut self, p: NavPacket) {
		if p.src_sid == SID_DISCONNECT {
			if p.data.len() >= 2 {
				let client = u16::from_be_bytes([p.data[0], p.data[1]]);
				self.sessions.retain(|k, _| k.0 != client);
				self.dead_clients.insert(client);
				if self.profile.family() == Family::CxII && p.dst_sid == SID_ECHO {
					// Only the echo service answers a disconnect over NNSE (§5.8).
					self.send_nav(
						SID_ECHO,
						SID_DISCONNECT,
						client.to_be_bytes().to_vec(),
						RESPONSE_LATENCY,
					);
				}
			}
			return;
		}
		if self.answers_host_put(&p) {
			return self.host_files_reply(&p);
		}
		if self.hit(Phase::Request(p.dst_sid)) {
			return;
		}
		match p.dst_sid {
			SID_ECHO => self.send_nav(SID_ECHO, p.src_sid, p.data.clone(), Duration::from_millis(5)),
			SID_INFO => self.device_info(&p),
			SID_SHOT => self.screenshot(&p),
			SID_KEYS => self.key(&p),
			SID_FILES => self.files(&p),
			SID_OS => self.os_install(&p),
			_ => {}
		}
	}

	// ----- 0x4020 -----

	fn device_info(&mut self, req: &NavPacket) {
		let Some(&cmd) = req.data.first() else { return };
		let mut out = vec![cmd];
		let cx2 = self.profile.model.is_cx2();
		match cmd {
			0x01 => {
				let p = &self.profile;
				for v in [self.storage_free(), p.storage_total, p.ram_free, p.ram_total] {
					out.extend_from_slice(&v.to_be_bytes());
				}
				out.extend_from_slice(&[p.battery, u8::from(p.charging), 0, p.clock_byte]);
				for v in [p.os_version, p.boot1_version, p.boot2_version] {
					out.extend_from_slice(&version_bytes(v));
				}
				out.extend_from_slice(&p.hw_version.to_be_bytes());
				for v in [p.run_level, 0, 0, p.lcd_width, p.lcd_height] {
					out.extend_from_slice(&v.to_be_bytes());
				}
				out.extend_from_slice(&[p.lcd_bpp, p.lcd_sample_mode, p.hw_type]);
				let mut short = p.short_id().into_bytes();
				short.resize(17, 0);
				short[16] = 0;
				out.extend_from_slice(&short);
				out.extend_from_slice(p.device_id.as_bytes());
				out.push(0);
			}
			0x02 => {
				out.extend_from_slice(self.profile.name.as_bytes());
				out.push(0);
			}
			0x03 => {
				for s in [&self.profile.doc_extension, &self.profile.os_extension] {
					out.extend_from_slice(s.as_bytes());
					out.push(0);
				}
			}
			0x04 if cx2 => {
				out.extend_from_slice(&[0x02, 0x04]);
				out.extend_from_slice(&self.nav_addr.to_be_bytes());
				out.extend_from_slice(&[0x00, 0xFF, 0xFF]);
				out.extend_from_slice(&[0; 20]);
			}
			0x05 if cx2 => out.extend_from_slice(&[0; 6]),
			0x06 if cx2 => out.extend_from_slice(&[0; 4]),
			0x07 if cx2 => {
				out.push(0x06);
				out.extend_from_slice(&[0; 24]);
			}
			0x08 if cx2 => out.extend_from_slice(&[0, 0, 0, 1]),
			_ => {}
		}
		self.send_nav(SID_INFO, req.src_sid, out, RESPONSE_LATENCY);
	}

	// ----- 0x4024 -----

	fn screenshot(&mut self, req: &NavPacket) {
		if req.data.first() != Some(&0x00) {
			return;
		}
		let screen = self.visible_screen();
		let rle = screen.rle();
		let mut header = vec![0x01];
		header.extend_from_slice(&(rle.len() as u32).to_be_bytes());
		for v in [0u16, 0, screen.width, screen.height] {
			header.extend_from_slice(&v.to_be_bytes());
		}
		header.extend_from_slice(&[screen.bpp, 0]);
		self.send_nav(SID_SHOT, req.src_sid, header, Duration::from_millis(20));
		if self.faults.take(|f| *f == Fault::DisconnectAt(Phase::Screenshot)) {
			self.disconnect_after_last();
		}
		let chunk = self.profile.chunk_size();
		for part in rle.chunks(chunk) {
			let mut data = Vec::with_capacity(part.len() + 1);
			data.push(0x02);
			data.extend_from_slice(part);
			self.send_nav(SID_SHOT, req.src_sid, data, Duration::ZERO);
		}
	}

	// ----- 0x4042 -----

	fn key(&mut self, req: &NavPacket) {
		let d = &req.data;
		if d.len() >= 25 && d[4] == 0x08 && d[5] == 0x02 {
			let key = Key {
				ascii: d[6],
				scancode: d[8],
				modifier: d[24],
			};
			if self.last_key.is_some_and(|t| self.now < t + KEY_GAP) {
				self.key_bursts += 1;
				self.reboot(REBOOT_TIME);
				return;
			}
			self.last_key = Some(self.now);
			self.keys.push(key);
			// Esc closes the dialog; Enter picks its focused button (Open/OK), which also closes it.
			// "Open" does not open the document in the simulator.
			if key.scancode == 0x96 || key.scancode == 0x10 {
				self.dialog = None;
			}
		}
	}

	// ----- 0x4080 -----

	fn os_install(&mut self, req: &NavPacket) {
		let key = (req.src_sid, SID_OS);
		let d = &req.data;
		match d.first() {
			Some(0x03) if d.len() >= 5 => {
				let size = u32::from_be_bytes([d[1], d[2], d[3], d[4]]) as usize;
				if let Some(code) = self.os_refusal {
					return self.status(req, code, RESPONSE_LATENCY);
				}
				if size == 0 {
					return self.status(req, OS_FAILED, RESPONSE_LATENCY);
				}
				self.sessions.insert(
					key,
					Session::Os {
						size,
						data: Vec::new(),
						chunks: 0,
						validated: false,
						failed: false,
					},
				);
				self.send_nav(SID_OS, req.src_sid, vec![0x04], RESPONSE_LATENCY);
			}
			Some(0x05) => {
				let Some(Session::Os {
					size,
					data,
					chunks,
					validated,
					failed,
				}) = self.sessions.get_mut(&key)
				else {
					return;
				};
				if *failed || data.len() >= *size {
					return;
				}
				let first = *chunks == 0;
				let take = (d.len() - 1).min(*size - data.len());
				data.extend_from_slice(&d[1..=take]);
				*chunks += 1;
				let (n, complete, done_before) = (*chunks, data.len() >= *size, *validated);
				let image = data.clone();
				if first && self.hit(Phase::OsInstall) {
					return;
				}
				let cx2 = self.profile.family() == Family::CxII;
				// The CX II answers 04 to the first chunk and validates the header after the second (§13).
				if cx2 && n == 1 {
					self.send_nav(SID_OS, req.src_sid, vec![0x04], RESPONSE_LATENCY);
				}
				let check_now = !done_before && (n >= if cx2 { 2 } else { 1 } || complete);
				let mut ok = done_before;
				if check_now {
					let version = self.os_header(&image);
					ok = version.is_some();
					if let Some(Session::Os { validated, failed, .. }) = self.sessions.get_mut(&key) {
						*validated = ok;
						*failed = !ok;
					}
					self.status(req, if ok { OK } else { OS_FAILED }, RESPONSE_LATENCY);
				}
				if ok && complete {
					self.sessions.remove(&key);
					self.finish_os(req, &image);
				}
			}
			_ => {}
		}
	}

	/// The simulator's OS image check: `TI-Nspire<ext>` then a space or NUL; returns the version it names
	/// (or the running one).
	fn os_header(&self, image: &[u8]) -> Option<Version> {
		let tag = format!("TI-Nspire{}", self.profile.os_extension);
		let rest = image.strip_prefix(tag.as_bytes())?;
		match rest.first() {
			Some(0) => Some(self.profile.os_version),
			Some(b' ') => {
				let end = rest[1..]
					.iter()
					.position(|&b| b == 0 || b == b' ')
					.map_or(rest.len(), |i| i + 1);
				let text = std::str::from_utf8(&rest[1..end]).ok()?;
				Some(parse_version(text).unwrap_or(self.profile.os_version))
			}
			_ => None,
		}
	}

	fn finish_os(&mut self, req: &NavPacket, image: &[u8]) {
		let version = self.os_header(image).unwrap_or(self.profile.os_version);
		let mut steps: Vec<u8> = (0..=10).map(|i| i * 10).collect();
		if self.profile.model.is_cx2() {
			steps.push(101);
		}
		for pp in steps {
			self.send_nav(SID_OS, req.src_sid, vec![0x06, pp], Duration::from_millis(300));
			if pp == 100 {
				// At 100 % it installs and reboots whether later frames (`06 65`) are acknowledged or not (§13).
				self.reboot_after_last();
			}
		}
		self.installed.push(image.to_vec());
		self.profile = self.profile.clone().with_os(version);
	}

	// ----- 0x4060 -----

	fn files(&mut self, req: &NavPacket) {
		let key = (req.src_sid, SID_FILES);
		let d = &req.data;
		let Some(&cmd) = d.first() else { return };
		match self.sessions.get(&key) {
			Some(Session::Wedged) => return,
			Some(Session::Put { .. }) if cmd == 0x05 => return self.put_data(req),
			Some(Session::GetStart { .. }) if cmd == 0x04 => return self.get_data(req),
			Some(Session::GetDone { .. }) if d[..] == [0xFF, 0x00] => {
				if let Some(Session::GetDone { path }) = self.sessions.remove(&key) {
					self.transfer_dialog(&path, 2, Duration::from_millis(260));
				}
				return self.notify_file_done();
			}
			Some(Session::GetDone { .. }) if d.len() == 2 && d[0] == 0xFF => return self.stop_get(req, d[1]),
			Some(Session::Put { .. } | Session::GetStart { .. } | Session::GetDone { .. }) => {
				// Anything else abandons the transfer and is handled as a new request.
				self.sessions.remove(&key);
			}
			_ => {}
		}
		let r = match cmd {
			0x03 => self.put_file(req),
			0x07 => self.get_file(req),
			0x09 => self.delete_file(req),
			0x0A => self.new_folder(req),
			0x0B => self.delete_folder(req),
			0x0C => self.copy_file(req),
			0x0D => self.dir_init(req),
			0x0E => self.dir_next(req),
			0x0F => self.dir_done(req),
			0x20 => self.attributes(req),
			0x21 => self.rename(req),
			_ => Ok(()),
		};
		if let Err(code) = r {
			let delay = if matches!(cmd, 0x09 | 0x0B) {
				SLOW_LATENCY
			} else {
				RESPONSE_LATENCY
			};
			self.status(req, code, delay);
		}
	}

	fn arg(req: &NavPacket) -> Result<(String, usize), u8> {
		let field = req.data.get(2..).ok_or(INVALID_NAME)?;
		let (path, end) = path_arg(field)?;
		Ok((path, end + 2))
	}

	fn two_args(req: &NavPacket) -> Result<(String, String), u8> {
		let (src, end) = Device::arg(req)?;
		let (dst, _) = path_arg(req.data.get(end..).ok_or(INVALID_NAME)?)?;
		Ok((src, dst))
	}

	fn put_file(&mut self, req: &NavPacket) -> Result<(), u8> {
		let (path, end) = Device::arg(req)?;
		let Some(size) = req.data.get(end..end + 4) else {
			return Ok(());
		};
		let size = u32::from_be_bytes([size[0], size[1], size[2], size[3]]) as usize;
		if path.len() >= LONG_PATH {
			return Err(PATH_TOO_LONG);
		}
		if components(&path).is_none_or(|c| c.is_empty()) {
			return Err(BAD_FILE_NAME);
		}
		let name = name_of(&path);
		if forbidden(name) {
			return Err(FORBIDDEN_CHARS);
		}
		if !self.is_doc(name) {
			return Err(BAD_EXTENSION);
		}
		let key = (req.src_sid, SID_FILES);
		self.sessions.insert(
			key,
			Session::Put {
				path,
				size,
				data: Vec::with_capacity(size.min(1 << 24)),
			},
		);
		self.send_nav(SID_FILES, req.src_sid, vec![0x04], RESPONSE_LATENCY);
		if size == 0 {
			// The handheld stores an empty file without waiting for data (§12.4).
			self.finish_put(req, Duration::from_millis(25));
		}
		Ok(())
	}

	fn put_data(&mut self, req: &NavPacket) {
		let key = (req.src_sid, SID_FILES);
		let Some(Session::Put { size, data, .. }) = self.sessions.get_mut(&key) else {
			return;
		};
		let first = data.is_empty();
		let take = (req.data.len() - 1).min(*size - data.len());
		data.extend_from_slice(&req.data[1..=take]);
		let complete = data.len() >= *size;
		if first && self.hit(Phase::FileUpload) {
			return;
		}
		if complete {
			self.finish_put(req, self.put_latency);
		}
	}

	fn finish_put(&mut self, req: &NavPacket, delay: Duration) {
		let key = (req.src_sid, SID_FILES);
		let Some(Session::Put { path, data, .. }) = self.sessions.remove(&key) else {
			return;
		};
		let parent = match path.rfind('/') {
			Some(0) | None => "/",
			Some(i) => &path[..i],
		};
		if !self.fs.stat(parent).is_ok_and(|e| e.is_dir) {
			self.sessions.insert(key, Session::Wedged);
			return self.status(req, NO_PARENT, delay);
		}
		let replaced = self.fs.read(&path).map_or(0, |d| d.len() as u64);
		if data.len() as u64 > self.storage_free() + replaced {
			return self.status(req, OUT_OF_MEMORY, delay);
		}
		let t = self.device_clock();
		let code = match self.fs.write(&path, data, t) {
			Ok(()) => OK,
			Err(c) => c,
		};
		self.status(req, code, delay);
		if code == OK {
			self.transfer_dialog(&path, 1, delay + Duration::from_millis(250));
		}
	}

	fn get_file(&mut self, req: &NavPacket) -> Result<(), u8> {
		let (path, _) = Device::arg(req)?;
		let data = self.fs.read(&path)?.to_vec();
		let mut header = vec![0x03, 0x01];
		header.extend_from_slice(&[0; 9]);
		header.extend_from_slice(&(data.len() as u32).to_be_bytes());
		self.sessions
			.insert((req.src_sid, SID_FILES), Session::GetStart { path, data });
		self.send_nav(SID_FILES, req.src_sid, header, RESPONSE_LATENCY);
		Ok(())
	}

	fn get_data(&mut self, req: &NavPacket) {
		let key = (req.src_sid, SID_FILES);
		let Some(Session::GetStart { path, data }) = self.sessions.remove(&key) else {
			return;
		};
		self.sessions.insert(key, Session::GetDone { path });
		let chunk = self.profile.chunk_size();
		for (i, part) in data.chunks(chunk).enumerate() {
			let mut packet = Vec::with_capacity(part.len() + 1);
			packet.push(0x05);
			packet.extend_from_slice(part);
			self.send_nav(
				SID_FILES,
				req.src_sid,
				packet,
				if i == 0 { RESPONSE_LATENCY } else { Duration::ZERO },
			);
			if i == 0 && self.faults.take(|f| *f == Fault::DisconnectAt(Phase::FileDownload)) {
				self.disconnect_after_last();
			}
		}
	}

	/// A status from the host while a GetFile sends: TI's sender looks for one before each chunk, repeats it and
	/// stops. After the last chunk it is the final status, which gets no answer.
	fn stop_get(&mut self, req: &NavPacket, code: u8) {
		self.sessions.remove(&(req.src_sid, SID_FILES));
		let before = self.out.len();
		self.out.retain(|o| {
			!matches!(&o.kind, OutKind::Nav { src_sid: SID_FILES, dst_sid, data, .. }
				if *dst_sid == req.src_sid && data.first() == Some(&0x05))
		});
		if self.out.len() < before {
			self.status(req, code, Duration::ZERO);
		}
	}

	/// The address of the handheld's own sessions to the host: `C801` over NNSE (§12.10).
	fn own_addr(&self) -> u16 {
		match self.profile.family() {
			Family::CxII => 0xC801,
			Family::Classic => self.nav_addr,
		}
	}

	/// A packet to the host's file service, in the handheld's own session `client` or, from `SID_DISCONNECT`,
	/// about it.
	fn send_host_files(&mut self, src_sid: u16, data: Vec<u8>, delay: Duration) {
		let src_addr = self.own_addr();
		self.enqueue(
			OutKind::Nav {
				src_addr,
				src_sid,
				dst_addr: 0x6400,
				dst_sid: SID_FILES,
				data,
			},
			delay,
		);
	}

	pub(crate) fn put_to_host(&mut self, path: &str, data: Vec<u8>, stop_after: Option<usize>) {
		let client = self.next_device_client();
		let mut request = vec![0x03, 0x01];
		put_string(&mut request, path.as_bytes());
		request.extend_from_slice(&(data.len() as u32).to_be_bytes());
		self.host_put = Some(HostPut {
			client,
			data,
			stop_after,
			status: None,
		});
		self.send_host_files(client, request, RESPONSE_LATENCY);
	}

	/// Whether `p` is the host's file service answering our PutFile.
	pub(crate) fn answers_host_put(&self, p: &NavPacket) -> bool {
		p.src_sid == SID_FILES
			&& p.dst_addr == self.own_addr()
			&& self.host_put.as_ref().is_some_and(|h| h.client == p.dst_sid)
	}

	fn host_files_reply(&mut self, p: &NavPacket) {
		let Some(put) = &mut self.host_put else { return };
		let client = put.client;
		let close = client.to_be_bytes().to_vec();
		match p.data[..] {
			[0x04] => {
				let chunk = self.profile.chunk_size();
				let data = std::mem::take(&mut put.data);
				let sent = put.stop_after.unwrap_or(usize::MAX);
				let stopped = data.chunks(chunk).len() > sent;
				for part in data.chunks(chunk).take(sent) {
					let mut packet = vec![0x05];
					packet.extend_from_slice(part);
					self.send_host_files(client, packet, Duration::ZERO);
				}
				if stopped {
					self.send_host_files(SID_DISCONNECT, close, Duration::ZERO);
				}
			}
			[0xFF, code] => {
				put.status = Some(code);
				self.send_host_files(SID_DISCONNECT, close, Duration::ZERO);
			}
			_ => {}
		}
	}

	/// After a GetFile the handheld opens a session to the host's file service, sends `02` and closes it;
	/// over NNSE a second pair follows about 1 s later (§12.10).
	fn notify_file_done(&mut self) {
		let nnse = self.profile.family() == Family::CxII;
		for pair in 0..if nnse { 2 } else { 1 } {
			let client = self.next_device_client();
			let first = if pair == 0 {
				Duration::from_millis(8)
			} else {
				Duration::from_secs(1)
			};
			for (src_sid, data, delay) in [
				(client, vec![0x02], first),
				(SID_DISCONNECT, client.to_be_bytes().to_vec(), Duration::from_millis(6)),
			] {
				self.send_host_files(src_sid, data, delay);
			}
		}
	}

	fn delete_file(&mut self, req: &NavPacket) -> Result<(), u8> {
		let (path, _) = Device::arg(req)?;
		self.fs.delete_file(&path)?;
		self.status(req, OK, SLOW_LATENCY);
		self.transfer_dialog(&path, 3, SLOW_LATENCY + Duration::from_millis(200));
		Ok(())
	}

	/// The dialog a successful transfer opens on OS 6.4 (§12.11): 1 received, 2 sent, 3 deleted.
	fn transfer_dialog(&mut self, path: &str, kind: u8, after: Duration) {
		if !self.profile.quirks.transfer_dialogs {
			return;
		}
		let folder = match path.rfind('/') {
			Some(0) | None => "/".to_owned(),
			Some(i) => path[..i].to_owned(),
		};
		let document = name_of(path).to_owned();
		let dialog = match kind {
			1 => Dialog::DocumentReceived { folder, document },
			2 => Dialog::DocumentSent { folder, document },
			_ => Dialog::DocumentDeleted { folder, document },
		};
		self.open_dialog(dialog, after);
	}

	fn new_folder(&mut self, req: &NavPacket) -> Result<(), u8> {
		let (path, _) = Device::arg(req)?;
		if self.profile.os_version.major >= 5 && path.len() >= LONG_PATH {
			// OS 6.4 rebooted on a 251-byte NewFolder path (§12.9); the PutFile "too long" range is assumed.
			self.reboot(crate::device::REBOOT_TIME);
			return Ok(());
		}
		if self.profile.os_version.major < 5 && name_of(&path).len() >= 230 {
			return Err(PATH_TOO_LONG);
		}
		if components(&path).is_none() {
			return Err(BAD_FILE_NAME);
		}
		if forbidden(name_of(&path)) {
			return Err(FORBIDDEN_CHARS);
		}
		let t = self.device_clock();
		self.fs.mkdir(&path, t, self.profile.quirks.max_folder_depth)?;
		self.status(req, OK, RESPONSE_LATENCY);
		Ok(())
	}

	fn delete_folder(&mut self, req: &NavPacket) -> Result<(), u8> {
		let (path, _) = Device::arg(req)?;
		self.fs.rmdir(&path, self.profile.quirks.recursive_delete_folder)?;
		self.status(req, OK, SLOW_LATENCY);
		Ok(())
	}

	fn copy_file(&mut self, req: &NavPacket) -> Result<(), u8> {
		let (src, dst) = Device::two_args(req)?;
		if dst.len() >= LONG_PATH {
			return Err(PATH_TOO_LONG);
		}
		if forbidden(name_of(&dst)) {
			return Err(FORBIDDEN_CHARS);
		}
		let need = self.fs.read(&src).map_or(0, |d| d.len() as u64);
		let replaced = self.fs.read(&dst).map_or(0, |d| d.len() as u64);
		if need > self.storage_free() + replaced {
			return Err(OUT_OF_MEMORY);
		}
		let t = self.device_clock();
		let ext = self.profile.doc_extension.clone();
		self.fs.copy(&src, &dst, t, |n| is_doc(&ext, n))?;
		self.status(req, OK, RESPONSE_LATENCY);
		Ok(())
	}

	fn rename(&mut self, req: &NavPacket) -> Result<(), u8> {
		let (src, dst) = Device::two_args(req)?;
		if dst.len() >= LONG_PATH {
			return Err(PATH_TOO_LONG);
		}
		if forbidden(name_of(&dst)) {
			return Err(FORBIDDEN_CHARS);
		}
		let ext = self.profile.doc_extension.clone();
		self.fs.rename(&src, &dst, |n| is_doc(&ext, n))?;
		self.status(req, OK, RESPONSE_LATENCY);
		Ok(())
	}

	fn dir_init(&mut self, req: &NavPacket) -> Result<(), u8> {
		let key = (req.src_sid, SID_FILES);
		self.sessions.remove(&key);
		let (path, _) = path_arg(req.data.get(1..).ok_or(INVALID_NAME)?)?;
		let entries = self.fs.list(&path)?;
		self.sessions.insert(key, Session::Listing { entries, pos: 0 });
		self.status(req, OK, RESPONSE_LATENCY);
		Ok(())
	}

	fn dir_next(&mut self, req: &NavPacket) -> Result<(), u8> {
		let key = (req.src_sid, SID_FILES);
		let Some(Session::Listing { entries, pos }) = self.sessions.get_mut(&key) else {
			return Err(NOT_LISTING);
		};
		let Some(e) = entries.get(*pos).cloned() else {
			return Err(NO_MORE_ENTRIES);
		};
		*pos += 1;
		let mut body = Vec::new();
		put_string(&mut body, e.name.as_bytes());
		body.extend_from_slice(&(e.size as u32).to_be_bytes());
		body.extend_from_slice(&e.mtime.to_be_bytes());
		body.extend_from_slice(&[u8::from(e.is_dir), 0]);
		// Names over 245 bytes overflow the length byte; the real behaviour is unknown, so saturate.
		let mut out = vec![0x10, 0x00, body.len().min(255) as u8];
		out.extend_from_slice(&body);
		self.send_nav(SID_FILES, req.src_sid, out, RESPONSE_LATENCY);
		Ok(())
	}

	fn dir_done(&mut self, req: &NavPacket) -> Result<(), u8> {
		let key = (req.src_sid, SID_FILES);
		match self.sessions.remove(&key) {
			Some(Session::Listing { .. }) => {
				self.status(req, OK, RESPONSE_LATENCY);
				Ok(())
			}
			_ => Err(NOT_LISTING),
		}
	}

	fn attributes(&mut self, req: &NavPacket) -> Result<(), u8> {
		let (path, _) = Device::arg(req)?;
		let e = self.fs.stat(&path)?;
		let mut out = vec![0x20];
		out.extend_from_slice(&(e.size as u32).to_be_bytes());
		out.extend_from_slice(&e.mtime.to_be_bytes());
		out.extend_from_slice(&[u8::from(e.is_dir), 0]);
		self.send_nav(SID_FILES, req.src_sid, out, RESPONSE_LATENCY);
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn path_fields() {
		assert_eq!(path_arg(b"/\0\0\0\0\0\0\0\0"), Ok(("/".into(), 9)));
		assert_eq!(path_arg(b"/\0"), Err(INVALID_NAME));
		assert_eq!(path_arg(b"\0\0\0\0\0\0\0\0\0"), Err(INVALID_NAME));
		assert_eq!(path_arg(b"/abc"), Err(INVALID_NAME));
		let mut long = vec![b'/'; 260];
		long.push(0);
		assert_eq!(path_arg(&long), Err(TOO_LARGE));
		assert_eq!(path_arg(b"/\xFF\xFE\0\0\0\0\0\0"), Err(BAD_FILE_NAME));
	}

	#[test]
	fn versions() {
		let v = Version {
			major: 6,
			minor: 4,
			patch: 0,
			build: 74,
		};
		assert_eq!(version_bytes(v), [0x06, 0x28, 0x00, 0x4A]);
		assert_eq!(parse_version("6.4.0.74"), Some(v));
		assert_eq!(parse_version("6.4"), None);
		assert!(os_image(".tcc2", v, 3).starts_with(b"TI-Nspire.tcc2 6.4.0.74\0"));
	}
}
