//! A minimal host for driving the simulator in tests: both framings, handshake, stop-and-wait with
//! retransmission (NNSE), ACK/NACK handling of device-initiated packets, and the file/screen/key services.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::time::Duration;

use nspire_link::{Family, Key, Transport, TransportError};
use nspire_sim::codec::{NNSE_ACK_FLAG, NavPacket, NnseFrame};
use nspire_sim::{Profile, SimCalculator};

pub const T: Duration = Duration::from_secs(2);
pub const HOST: u16 = 0x6400;
pub const CALC: u16 = 0x6401;

/// Host-side error.
#[derive(Debug, PartialEq, Eq)]
pub enum HostError {
	Timeout,
	Disconnected,
	Nack,
	Status(u8),
	Protocol(String),
}

impl From<TransportError> for HostError {
	fn from(e: TransportError) -> Self {
		match e {
			TransportError::Timeout => HostError::Timeout,
			TransportError::Disconnected => HostError::Disconnected,
			other => HostError::Protocol(other.to_string()),
		}
	}
}

pub type R<T> = Result<T, HostError>;

/// Space-separated lowercase hex, for readable assertion failures.
pub fn hex_dump(b: &[u8]) -> String {
	b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

/// Parse whitespace-separated hex bytes.
pub fn hex(s: &str) -> Vec<u8> {
	s.split_whitespace()
		.map(|b| u8::from_str_radix(b, 16).expect("hex byte"))
		.collect()
}

/// Pad a path field to 9 bytes as the spec requires.
pub fn path(p: &str) -> Vec<u8> {
	let mut v = p.as_bytes().to_vec();
	v.push(0);
	while v.len() < 9 {
		v.push(0);
	}
	v
}

pub struct Host {
	pub sim: SimCalculator,
	pub family: Family,
	pub client: u16,
	pub nnse_seq: u16,
	pub classic_seq: u8,
	acked: Vec<(u16, bool)>,
	last_device_seq: Option<u16>,
	inbox: VecDeque<NavPacket>,
	/// Every NavNet packet the device sent, including the ones not for us.
	pub seen: Vec<NavPacket>,
	pub up: bool,
	/// Answer the NNSE handshake (tests can switch it off).
	pub answer_handshake: bool,
}

impl Host {
	pub fn new(sim: SimCalculator) -> Host {
		let family = sim.family();
		Host {
			sim,
			family,
			client: 0x8000,
			nnse_seq: 0,
			classic_seq: 1,
			acked: Vec::new(),
			last_device_seq: None,
			inbox: VecDeque::new(),
			seen: Vec::new(),
			up: false,
			answer_handshake: true,
		}
	}

	/// Simulator for `profile`, handshake done, link up.
	pub fn connect(profile: Profile) -> Host {
		let mut h = Host::new(SimCalculator::new(profile));
		h.handshake().expect("handshake");
		h
	}

	pub fn handshake(&mut self) -> R<()> {
		self.up = false;
		self.last_device_seq = None;
		for _ in 0..40 {
			if self.up {
				break;
			}
			match self.pump(T) {
				Ok(()) | Err(HostError::Timeout) => {}
				Err(e) => return Err(e),
			}
		}
		if !self.up {
			return Err(HostError::Timeout);
		}
		if self.family == Family::CxII {
			let assign = NavPacket {
				src_addr: HOST,
				src_sid: 0x4003,
				dst_addr: CALC,
				dst_sid: 0x4003,
				ack: 0,
				seq: 0,
				data: vec![0x64, 0x01, 0xFF, 0x00],
			};
			self.nnse_stream(assign.encode())?;
		}
		Ok(())
	}

	pub fn write(&mut self, bytes: &[u8]) -> R<()> {
		let mut v = bytes.to_vec();
		if v.len().is_multiple_of(512) {
			v.push(0);
		}
		Ok(self.sim.write(&v, T)?)
	}

	pub fn read_raw(&mut self, timeout: Duration) -> R<Vec<u8>> {
		let mut buf = vec![0u8; 4096];
		let n = self.sim.read(&mut buf, timeout)?;
		buf.truncate(n);
		Ok(buf)
	}

	fn nnse_frame(&mut self, service: u8, opt: u8, payload: Vec<u8>) -> NnseFrame {
		let seq = self.nnse_seq;
		self.nnse_seq = seq.wrapping_add(1);
		NnseFrame {
			misc: 0,
			service,
			src: 0xFE,
			dst: 0x01,
			unknown: 0,
			opt,
			seq,
			payload,
		}
	}

	/// Read one transfer, require it to equal `expected` (padding included), then react to it.
	pub fn expect_raw(&mut self, expected: &[u8]) {
		let raw = self.read_raw(Duration::from_secs(10)).expect("a transfer");
		assert_eq!(hex_dump(&raw), hex_dump(expected));
		let keep = self.inbox.len();
		match self.family {
			Family::CxII => self.on_nnse(&raw),
			Family::Classic => self.on_classic(&raw),
		}
		.expect("react");
		self.inbox.truncate(keep);
	}

	/// Read one transfer and react to it.
	pub fn pump(&mut self, timeout: Duration) -> R<()> {
		let raw = self.read_raw(timeout)?;
		match self.family {
			Family::CxII => self.on_nnse(&raw),
			Family::Classic => self.on_classic(&raw),
		}
	}

	pub fn on_nnse(&mut self, raw: &[u8]) -> R<()> {
		let Ok(f) = NnseFrame::decode(raw) else { return Ok(()) };
		if f.service & NNSE_ACK_FLAG != 0 {
			self.acked.push((f.seq, true));
			return Ok(());
		}
		if f.opt & 1 != 0 {
			let ack = NnseFrame {
				misc: f.misc,
				service: f.service | NNSE_ACK_FLAG,
				src: 0xFE,
				dst: 0x01,
				unknown: f.unknown,
				opt: f.opt & !1,
				seq: f.seq,
				payload: vec![],
			};
			self.write(&ack.encode())?;
			if self.last_device_seq == Some(f.seq) {
				return Ok(());
			}
			self.last_device_seq = Some(f.seq);
		}
		match (f.service, f.payload.first()) {
			(1, Some(0)) if self.answer_handshake => {
				let r = self.nnse_frame(1, 0, vec![0x80]);
				self.write(&r.encode())?;
			}
			(8, Some(1)) if self.answer_handshake => {
				let r = self.nnse_frame(8, 0, vec![0x81, 0x03]);
				self.write(&r.encode())?;
			}
			(2, Some(0)) if self.answer_handshake => {
				let mut p = vec![0x80, 0x6A, 0xFC, 0xD1, 0x97];
				p.extend_from_slice(&[0; 12]);
				let r = self.nnse_frame(2, 0, p);
				self.write(&r.encode())?;
				self.up = true;
			}
			(4, _) => {
				if let Ok((p, _, _)) = NavPacket::decode(&f.payload) {
					self.seen.push(p.clone());
					if p.src_addr == CALC && p.dst_sid == self.client {
						self.inbox.push_back(p);
					}
				}
			}
			_ => {}
		}
		Ok(())
	}

	pub fn on_classic(&mut self, raw: &[u8]) -> R<()> {
		let Ok((p, _, _)) = NavPacket::decode(raw) else {
			return Ok(());
		};
		if p.src_sid == 0x4003 && p.dst_sid == 0x4003 && p.src_addr == 0 {
			let assign = NavPacket {
				src_addr: HOST,
				src_sid: 0x4003,
				dst_addr: CALC,
				dst_sid: 0x4003,
				ack: 0,
				seq: 1,
				data: vec![0x64, 0x01, 0xFF, 0x00],
			};
			self.write(&assign.encode())?;
			self.classic_seq = 1;
			self.up = true;
			return Ok(());
		}
		if p.ack == 0x0A {
			self.acked.push((u16::from(p.seq), p.src_sid != 0x00D3));
			return Ok(());
		}
		self.seen.push(p.clone());
		let host_service = matches!(p.dst_sid, 0x4050 | 0x4060 | 0x40DE) || p.src_sid == 0x40DE;
		let (src_sid, dst_sid) = if p.src_sid == 0x40DE && p.data.len() >= 2 {
			(0x00FF, u16::from_be_bytes([p.data[0], p.data[1]]))
		} else if host_service && p.dst_sid != self.client {
			(0x00D3, p.src_sid)
		} else {
			(0x00FF, p.src_sid)
		};
		let ack = NavPacket {
			src_addr: HOST,
			src_sid,
			dst_addr: CALC,
			dst_sid,
			ack: 0x0A,
			seq: p.seq,
			data: p.dst_sid.to_be_bytes().to_vec(),
		};
		self.write(&ack.encode())?;
		if p.dst_sid == self.client && p.src_sid != 0x40DE {
			self.inbox.push_back(p);
		}
		Ok(())
	}

	/// Send a stream frame and wait for its NNSE ACK, retransmitting every 1.25 s (5 tries).
	fn nnse_stream(&mut self, navnet: Vec<u8>) -> R<()> {
		let mut f = self.nnse_frame(4, 1, navnet);
		for attempt in 0..6 {
			if attempt > 0 {
				f.opt = 0x09;
			}
			self.write(&f.encode())?;
			let deadline = self.sim.now() + Duration::from_millis(1250);
			loop {
				if self.acked.iter().any(|a| a.0 == f.seq) {
					self.acked.clear();
					return Ok(());
				}
				let left = deadline.saturating_sub(self.sim.now());
				if left.is_zero() {
					break;
				}
				match self.pump(left) {
					Ok(()) | Err(HostError::Timeout) => {}
					Err(e) => return Err(e),
				}
			}
		}
		Err(HostError::Timeout)
	}

	fn classic_packet(&mut self, src_sid: u16, dst_sid: u16, data: Vec<u8>) -> R<()> {
		let seq = self.classic_seq;
		self.classic_seq = if seq == 255 { 1 } else { seq + 1 };
		let p = NavPacket {
			src_addr: HOST,
			src_sid,
			dst_addr: CALC,
			dst_sid,
			ack: 0,
			seq,
			data,
		};
		self.write(&p.encode())?;
		for _ in 0..20 {
			if let Some(&(_, ok)) = self.acked.iter().find(|a| a.0 == u16::from(seq)) {
				self.acked.clear();
				return if ok { Ok(()) } else { Err(HostError::Nack) };
			}
			self.pump(T)?;
		}
		Err(HostError::Timeout)
	}

	/// Send one NavNet packet from our client to `dst_sid`.
	pub fn send(&mut self, dst_sid: u16, data: &[u8]) -> R<()> {
		self.send_from(self.client, dst_sid, data)
	}

	pub fn send_from(&mut self, src_sid: u16, dst_sid: u16, data: &[u8]) -> R<()> {
		match self.family {
			Family::CxII => {
				let p = NavPacket {
					src_addr: HOST,
					src_sid,
					dst_addr: CALC,
					dst_sid,
					ack: 0,
					seq: 0,
					data: data.to_vec(),
				};
				self.nnse_stream(p.encode())
			}
			Family::Classic => self.classic_packet(src_sid, dst_sid, data.to_vec()),
		}
	}

	/// Next packet for our client.
	pub fn recv(&mut self, timeout: Duration) -> R<NavPacket> {
		let deadline = self.sim.now() + timeout;
		loop {
			if let Some(p) = self.inbox.pop_front() {
				return Ok(p);
			}
			let left = deadline.saturating_sub(self.sim.now());
			if left.is_zero() {
				return Err(HostError::Timeout);
			}
			match self.pump(left) {
				Ok(()) | Err(HostError::Timeout) => {}
				Err(e) => return Err(e),
			}
		}
	}

	pub fn request(&mut self, dst_sid: u16, data: &[u8]) -> R<Vec<u8>> {
		self.send(dst_sid, data)?;
		Ok(self.recv(T)?.data)
	}

	/// End the session with `sid` and move to a fresh client ID.
	pub fn disconnect(&mut self, sid: u16) -> R<()> {
		let client = self.client;
		self.send_from(0x40DE, sid, &client.to_be_bytes())?;
		self.client = self.client.wrapping_add(1).max(0x8000);
		Ok(())
	}

	/// Read and react to whatever arrives within `d` (notifications, retransmissions).
	pub fn drain(&mut self, d: Duration) {
		let deadline = self.sim.now() + d;
		loop {
			let left = deadline.saturating_sub(self.sim.now());
			if left.is_zero() || matches!(self.pump(left), Err(HostError::Disconnected)) {
				return;
			}
		}
	}

	fn status(data: &[u8]) -> R<()> {
		match data {
			[0xFF, 0x00] => Ok(()),
			[0xFF, c] => Err(HostError::Status(*c)),
			other => Err(HostError::Protocol(format!("unexpected {other:02X?}"))),
		}
	}

	// ----- services -----

	pub fn info(&mut self, record: u8) -> R<Vec<u8>> {
		let r = self.request(0x4020, &[record])?;
		self.disconnect(0x4020)?;
		Ok(r)
	}

	pub fn list(&mut self, dir: &str) -> R<Vec<(String, bool, u32, u32)>> {
		let mut cmd = vec![0x0D];
		cmd.extend_from_slice(&path(dir));
		let r = Host::status(&self.request(0x4060, &cmd)?);
		let mut out = Vec::new();
		if r.is_ok() {
			loop {
				let e = self.request(0x4060, &[0x0E])?;
				if e == [0xFF, 0x11] {
					break;
				}
				if e.len() < 13 || e[0] != 0x10 {
					return Err(HostError::Protocol(format!("entry {e:02X?}")));
				}
				let end = e.len();
				let name_end = e[3..].iter().position(|&b| b == 0).map_or(end, |i| i + 3);
				let name = String::from_utf8_lossy(&e[3..name_end]).into_owned();
				let be = |i: usize| u32::from_be_bytes([e[i], e[i + 1], e[i + 2], e[i + 3]]);
				out.push((name, e[end - 2] == 1, be(end - 10), be(end - 6)));
			}
			Host::status(&self.request(0x4060, &[0x0F])?)?;
		}
		self.disconnect(0x4060)?;
		r.map(|()| out)
	}

	pub fn simple(&mut self, cmd: u8, kind: u8, paths: &[&str]) -> R<()> {
		let mut data = vec![cmd, kind];
		for p in paths {
			data.extend_from_slice(&path(p));
		}
		let r = Host::status(&self.request(0x4060, &data)?);
		self.disconnect(0x4060)?;
		r
	}

	pub fn stat(&mut self, p: &str) -> R<(u32, u32, bool)> {
		let mut data = vec![0x20, 0x01];
		data.extend_from_slice(&path(p));
		let r = self.request(0x4060, &data)?;
		self.disconnect(0x4060)?;
		if r.len() == 11 && r[0] == 0x20 {
			let be = |i: usize| u32::from_be_bytes([r[i], r[i + 1], r[i + 2], r[i + 3]]);
			return Ok((be(1), be(5), r[9] == 1));
		}
		Host::status(&r).map(|()| (0, 0, false))
	}

	pub fn chunk(&self) -> usize {
		if self.family == Family::CxII { 1439 } else { 253 }
	}

	pub fn put(&mut self, p: &str, data: &[u8]) -> R<()> {
		let r = self.put_keep(p, data);
		self.disconnect(0x4060)?;
		r
	}

	/// PutFile without disconnecting afterwards.
	pub fn put_keep(&mut self, p: &str, data: &[u8]) -> R<()> {
		let mut cmd = vec![0x03, 0x01];
		cmd.extend_from_slice(&path(p));
		cmd.extend_from_slice(&(data.len() as u32).to_be_bytes());
		let r = self.request(0x4060, &cmd)?;
		if r != [0x04] {
			return Host::status(&r);
		}
		for part in data.chunks(self.chunk()) {
			let mut pkt = vec![0x05];
			pkt.extend_from_slice(part);
			self.send(0x4060, &pkt)?;
		}
		Host::status(&self.recv(T)?.data)
	}

	pub fn get(&mut self, p: &str) -> R<Vec<u8>> {
		let mut cmd = vec![0x07, 0x01];
		cmd.extend_from_slice(&path(p));
		let r = self.request(0x4060, &cmd)?;
		if r.len() != 15 || r[0] != 0x03 {
			let s = Host::status(&r);
			self.disconnect(0x4060)?;
			return s.map(|()| Vec::new());
		}
		let size = u32::from_be_bytes([r[11], r[12], r[13], r[14]]) as usize;
		self.send(0x4060, &[0x04])?;
		let mut out = Vec::new();
		while out.len() < size {
			let d = self.recv(T)?.data;
			if d.first() != Some(&0x05) {
				return Err(HostError::Protocol(format!("chunk {:02X?}", &d[..d.len().min(4)])));
			}
			out.extend_from_slice(&d[1..]);
		}
		self.send(0x4060, &[0xFF, 0x00])?;
		self.disconnect(0x4060)?;
		Ok(out)
	}

	/// Screenshot: the 14-byte header and the RLE bytes.
	pub fn screenshot(&mut self) -> R<(Vec<u8>, Vec<u8>)> {
		let h = self.request(0x4024, &[0x00])?;
		if h.len() != 15 || h[0] != 0x01 {
			return Err(HostError::Protocol(format!("header {h:02X?}")));
		}
		let size = u32::from_be_bytes([h[1], h[2], h[3], h[4]]) as usize;
		let mut rle = Vec::new();
		while rle.len() < size {
			let d = self.recv(T)?.data;
			if d.first() != Some(&0x02) {
				return Err(HostError::Protocol("screenshot chunk".into()));
			}
			rle.extend_from_slice(&d[1..]);
		}
		self.disconnect(0x4024)?;
		Ok((h[1..].to_vec(), rle))
	}

	/// Press a key and wait 250 ms before closing the session, as TI's software does.
	pub fn key(&mut self, key: Key) -> R<()> {
		self.key_event(key)?;
		self.drain(Duration::from_millis(250));
		self.disconnect(0x4042)
	}

	/// The two packets of a key press, with no pause and no disconnect.
	pub fn key_event(&mut self, key: Key) -> R<()> {
		self.send(0x4042, &[0x01, 0x00, 0x00, 0x80])?;
		let mut ev = vec![0u8; 26];
		ev[4] = 0x08;
		ev[5] = 0x02;
		ev[6] = key.ascii;
		ev[8] = key.scancode;
		ev[24] = key.modifier;
		self.send(0x4042, &ev)
	}

	/// Install an OS image; returns the progress values seen.
	pub fn install_os(&mut self, image: &[u8]) -> R<Vec<u8>> {
		let mut cmd = vec![0x03];
		cmd.extend_from_slice(&(image.len() as u32).to_be_bytes());
		let r = self.request(0x4080, &cmd)?;
		if r != [0x04] {
			return Host::status(&r).map(|()| Vec::new());
		}
		let mut validated = false;
		for part in image.chunks(self.chunk()) {
			let mut pkt = vec![0x05];
			pkt.extend_from_slice(part);
			self.send(0x4080, &pkt)?;
			if !validated {
				// Firebird's EXPECT_FF_00: the header reply may follow any of the first chunks.
				match self.recv(Duration::from_millis(100)) {
					Ok(p) if p.data == [0xFF, 0x00] => validated = true,
					Ok(p) if p.data == [0x04] => {}
					Ok(p) => return Host::status(&p.data).map(|()| Vec::new()),
					Err(HostError::Timeout) => {}
					Err(e) => return Err(e),
				}
			}
		}
		let mut progress = Vec::new();
		loop {
			match self.recv(Duration::from_secs(5)) {
				Ok(p) if p.data.len() == 2 && p.data[0] == 0x06 => {
					progress.push(p.data[1]);
					if p.data[1] >= 100 && !self.sim.profile().model.is_cx2() || p.data[1] > 100 {
						break;
					}
				}
				Ok(p) if p.data == [0xFF, 0x00] => validated = true,
				Ok(p) => return Host::status(&p.data).map(|()| progress),
				Err(HostError::Timeout) if !progress.is_empty() => break,
				Err(e) => return Err(e),
			}
		}
		let _ = validated;
		Ok(progress)
	}
}

/// A host NNSE stream frame carrying one NavNet packet `client -> dst_sid`.
pub fn stream(seq: u16, opt: u8, client: u16, dst_sid: u16, data: &[u8]) -> Vec<u8> {
	let p = NavPacket {
		src_addr: HOST,
		src_sid: client,
		dst_addr: CALC,
		dst_sid,
		ack: 0,
		seq: 0,
		data: data.to_vec(),
	};
	NnseFrame {
		misc: 0,
		service: 0x04,
		src: 0xFE,
		dst: 0x01,
		unknown: 0,
		opt,
		seq,
		payload: p.encode(),
	}
	.encode()
}

/// A host NNSE ACK of device frame `seq` of `service`.
pub fn nnse_ack(service: u8, seq: u16) -> Vec<u8> {
	NnseFrame {
		misc: 0,
		service: service | NNSE_ACK_FLAG,
		src: 0xFE,
		dst: 0x01,
		unknown: 0,
		opt: 0,
		seq,
		payload: vec![],
	}
	.encode()
}

/// A host classic packet.
pub fn classic(seq: u8, src_sid: u16, dst_sid: u16, ack: u8, data: &[u8]) -> Vec<u8> {
	NavPacket {
		src_addr: HOST,
		src_sid,
		dst_addr: CALC,
		dst_sid,
		ack,
		seq,
		data: data.to_vec(),
	}
	.encode()
}

/// Decode an NNSE transfer (padding ignored).
pub fn nnse(raw: &[u8]) -> NnseFrame {
	NnseFrame::decode(raw).expect("valid NNSE frame")
}

/// Decode a classic transfer.
pub fn nav(raw: &[u8]) -> NavPacket {
	NavPacket::decode(raw).expect("valid NavNet packet").0
}
