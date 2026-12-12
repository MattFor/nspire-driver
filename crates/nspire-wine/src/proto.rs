//! The bridge wire protocol between the `winusb.dll` shim and `nspired` (wine-bridge.md §4.4).
//!
//! Every message is a 12-byte little-endian [`Header`] followed by `len` payload bytes. The shim opens one TCP
//! connection to 127.0.0.1 per lease ([`Op::Hello`]) and one for hotplug events ([`Op::Watch`]); both start
//! with a mutual challenge-response over the token from the token file ([`client_handshake`],
//! [`server_handshake`]), so neither side ever sends the token. Statuses are NTSTATUS values ([`status`]).

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use hmac::{KeyInit, Mac};

/// Protocol version sent in [`Op::Hello`] and [`Op::Watch`]. Version 1 sent the token itself.
pub const VERSION: u16 = 2;
/// Size of [`Header`] on the wire.
pub const HEADER_LEN: usize = 12;
/// Largest payload either side accepts; anything larger is a protocol error. TI's transfers are at most 4096 bytes.
pub const MAX_PAYLOAD: u32 = 64 * 1024;
/// Size of each side's random nonce in the handshake.
pub const NONCE_LEN: usize = 32;
/// Size of an HMAC-SHA256 proof.
pub const MAC_LEN: usize = 32;
/// Exact payload length of [`Op::Hello`] / [`Op::Watch`]: u16 version, then the shim's nonce.
pub const HELLO_LEN: usize = 2 + NONCE_LEN;
/// Length of the token: 32 random bytes as lowercase hex.
pub const TOKEN_LEN: usize = 64;
/// The token file, relative to `$XDG_RUNTIME_DIR`. Contents: `<port> <token>\n`, mode 0600.
pub const TOKEN_FILE: &str = "nspired/wine-bridge";

/// Message type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
	/// Shim -> daemon: open a lease (payload: u16 [`VERSION`] + shim nonce, [`HELLO_LEN`] bytes). After the
	/// handshake the daemon replies status 0 + [`Interface`], or an error status and closes the connection.
	Hello = 1,
	/// Shim -> daemon: one bulk OUT transfer on `ep` (payload = data). Reply: status = bytes written.
	Write = 2,
	/// Shim -> daemon: one bulk IN transfer on `ep` (payload = u32 maximum length). Reply: status = bytes read,
	/// payload = the data, exactly as the device sent it.
	Read = 3,
	/// Shim -> daemon: cancel every pending request on `ep`. No reply of its own: each cancelled request is
	/// answered with [`status::CANCELLED`].
	Abort = 4,
	/// Shim -> daemon: `WinUsb_SetPipePolicy` (payload = u32 policy type, u32 value). No reply.
	Policy = 5,
	/// Daemon -> watcher: a handheld is available.
	Attached = 6,
	/// Daemon -> watcher: no handheld is available.
	Detached = 7,
	/// Shim -> daemon: subscribe to hotplug events (payload as [`Op::Hello`]). After the handshake the daemon
	/// answers with the current state ([`Op::Attached`] or [`Op::Detached`]) and then every change, or with an
	/// error status and closes.
	Watch = 8,
	/// Daemon -> shim, the handshake's second message: daemon nonce + the daemon's proof (HMAC).
	Challenge = 9,
	/// Shim -> daemon, the handshake's third message: the shim's proof (HMAC).
	Auth = 10,
}

impl TryFrom<u8> for Op {
	type Error = ProtoError;

	fn try_from(v: u8) -> Result<Op, ProtoError> {
		Ok(match v {
			1 => Op::Hello,
			2 => Op::Write,
			3 => Op::Read,
			4 => Op::Abort,
			5 => Op::Policy,
			6 => Op::Attached,
			7 => Op::Detached,
			8 => Op::Watch,
			9 => Op::Challenge,
			10 => Op::Auth,
			_ => return Err(ProtoError::UnknownOp(v)),
		})
	}
}

/// Protocol errors.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ProtoError {
	/// The connection failed or closed.
	#[error("bridge connection: {0}")]
	Io(#[from] io::Error),
	/// The header names no known [`Op`].
	#[error("unknown bridge op {0}")]
	UnknownOp(u8),
	/// The header announces more than [`MAX_PAYLOAD`] bytes.
	#[error("bridge payload of {0} bytes exceeds the limit")]
	TooLong(u32),
	/// A payload or the token file does not have the expected shape.
	#[error("malformed bridge message: {0}")]
	Malformed(&'static str),
	/// The peer does not know the token (or replayed an old proof).
	#[error("the bridge peer failed authentication")]
	AuthFailed,
}

/// Message header; `len` is implied by the payload passed to [`write_frame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
	/// Message type.
	pub op: Op,
	/// Endpoint address (`0x01` OUT, `0x81` IN on the CX II); 0 when not applicable.
	pub ep: u8,
	/// Request tag chosen by the shim and echoed in the reply; 0 for messages that get no tagged reply.
	pub tag: u16,
	/// 0 in requests. In replies: >= 0 is the byte count, < 0 an NTSTATUS error ([`status`]).
	pub status: i32,
}

impl Header {
	/// A header with tag and status 0.
	pub fn new(op: Op, ep: u8) -> Header {
		Header {
			op,
			ep,
			tag: 0,
			status: 0,
		}
	}

	/// Wire form, with `len` payload bytes to follow.
	pub fn encode(&self, len: u32) -> [u8; HEADER_LEN] {
		let mut b = [0u8; HEADER_LEN];
		b[0] = self.op as u8;
		b[1] = self.ep;
		b[2..4].copy_from_slice(&self.tag.to_le_bytes());
		b[4..8].copy_from_slice(&self.status.to_le_bytes());
		b[8..12].copy_from_slice(&len.to_le_bytes());
		b
	}

	/// Parse a header; returns it with the payload length.
	pub fn decode(b: &[u8; HEADER_LEN]) -> Result<(Header, u32), ProtoError> {
		let op = Op::try_from(b[0])?;
		let len = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
		if len > MAX_PAYLOAD {
			return Err(ProtoError::TooLong(len));
		}
		let h = Header {
			op,
			ep: b[1],
			tag: u16::from_le_bytes([b[2], b[3]]),
			status: i32::from_le_bytes([b[4], b[5], b[6], b[7]]),
		};
		Ok((h, len))
	}
}

/// Read one message.
pub fn read_frame(r: &mut impl Read) -> Result<(Header, Vec<u8>), ProtoError> {
	let mut b = [0u8; HEADER_LEN];
	r.read_exact(&mut b)?;
	let (h, len) = Header::decode(&b)?;
	let mut payload = vec![0u8; len as usize];
	r.read_exact(&mut payload)?;
	Ok((h, payload))
}

/// Write one message in a single `write_all`, so header and payload leave in one segment.
pub fn write_frame(w: &mut impl Write, h: Header, payload: &[u8]) -> io::Result<()> {
	let len = u32::try_from(payload.len())
		.ok()
		.filter(|&n| n <= MAX_PAYLOAD)
		.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bridge payload too long"))?;
	let mut b = Vec::with_capacity(HEADER_LEN + payload.len());
	b.extend_from_slice(&h.encode(len));
	b.extend_from_slice(payload);
	w.write_all(&b)
}

/// Reads and writes on a connection that must all finish by one deadline (a per-read timeout would let a peer
/// trickle one byte at a time forever).
pub struct Deadline<'a> {
	s: &'a TcpStream,
	at: Instant,
}

impl<'a> Deadline<'a> {
	/// Bound I/O on `s` to end by `at`.
	pub fn new(s: &'a TcpStream, at: Instant) -> Deadline<'a> {
		Deadline { s, at }
	}

	fn left(&self) -> io::Result<Duration> {
		self.at
			.checked_duration_since(Instant::now())
			.filter(|d| !d.is_zero())
			.ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "bridge handshake deadline passed"))
	}
}

impl Read for Deadline<'_> {
	fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
		self.s.set_read_timeout(Some(self.left()?))?;
		(&mut &*self.s).read(buf)
	}
}

impl Write for Deadline<'_> {
	fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
		self.s.set_write_timeout(Some(self.left()?))?;
		(&mut &*self.s).write(buf)
	}

	fn flush(&mut self) -> io::Result<()> {
		Ok(())
	}
}

/// HMAC-SHA256 keyed with the token over the role, the request op and both nonces. The role keeps the daemon's
/// proof from ever being usable as the shim's, and fresh nonces on both sides defeat replays.
fn proof(token: &str, role: &[u8], op: Op, client: &[u8], server: &[u8]) -> hmac::Hmac<sha2::Sha256> {
	let mut m = <hmac::Hmac<sha2::Sha256> as KeyInit>::new_from_slice(token.as_bytes())
		.unwrap_or_else(|_| unreachable!("HMAC accepts keys of any length"));
	m.update(b"nspire-wine/2 ");
	m.update(role);
	m.update(&[op as u8]);
	m.update(client);
	m.update(server);
	m
}

fn nonce() -> Result<[u8; NONCE_LEN], ProtoError> {
	let mut n = [0u8; NONCE_LEN];
	getrandom::fill(&mut n).map_err(|e| ProtoError::Io(io::Error::other(e.to_string())))?;
	Ok(n)
}

/// The shim's side of the handshake for `op` ([`Op::Hello`] or [`Op::Watch`]), all done by `deadline`: send a
/// nonce, check the daemon's proof (before revealing anything that depends on the token), send ours, and
/// return the daemon's answer: for HELLO the grant ([`Interface`]) or a refusal (status < 0), for WATCH the
/// current state. A daemon that fails its proof gives [`ProtoError::AuthFailed`]; a daemon that refuses before
/// the challenge (version mismatch) comes back as that refusal.
pub fn client_handshake(
	s: &TcpStream,
	op: Op,
	token: &str,
	deadline: Instant,
) -> Result<(Header, Vec<u8>), ProtoError> {
	let mut io = Deadline::new(s, deadline);
	let client = nonce()?;
	let mut hello = VERSION.to_le_bytes().to_vec();
	hello.extend_from_slice(&client);
	write_frame(&mut io, Header::new(op, 0), &hello)?;
	let (h, p) = read_frame(&mut io)?;
	if h.op == op && h.status < 0 {
		return Ok((h, p));
	}
	if h.op != Op::Challenge || p.len() != NONCE_LEN + MAC_LEN {
		return Err(ProtoError::Malformed("expected the daemon's challenge"));
	}
	let (server, daemon_mac) = p.split_at(NONCE_LEN);
	proof(token, b"daemon", op, &client, server)
		.verify_slice(daemon_mac)
		.map_err(|_| ProtoError::AuthFailed)?;
	let mine = proof(token, b"shim", op, &client, server).finalize().into_bytes();
	write_frame(&mut io, Header::new(Op::Auth, 0), &mine)?;
	read_frame(&mut io)
}

/// The daemon's side of the handshake, all done by `deadline`; returns the authenticated request op
/// ([`Op::Hello`] or [`Op::Watch`]). Nothing larger than a header is read before the request's size is checked,
/// so an unauthenticated peer costs no allocation. A wrong first op, size or version, or a failed proof, is
/// answered with `STATUS_INVALID_PARAMETER`, `STATUS_REVISION_MISMATCH` or `STATUS_ACCESS_DENIED` and returned
/// as an error; drop the connection then.
pub fn server_handshake(s: &TcpStream, token: &str, deadline: Instant) -> Result<Op, ProtoError> {
	let mut io = Deadline::new(s, deadline);
	let mut hb = [0u8; HEADER_LEN];
	io.read_exact(&mut hb)?;
	let (h, len) = Header::decode(&hb)?;
	let refuse = |io: &mut Deadline, op: Op, code: i32, why: &'static str| {
		let _ = write_frame(
			io,
			Header {
				status: code,
				..Header::new(op, 0)
			},
			&[],
		);
		Err(ProtoError::Malformed(why))
	};
	if !matches!(h.op, Op::Hello | Op::Watch) {
		return refuse(
			&mut io,
			h.op,
			status::INVALID_PARAMETER,
			"first message is neither HELLO nor WATCH",
		);
	}
	if len as usize != HELLO_LEN {
		return refuse(
			&mut io,
			h.op,
			status::REVISION_MISMATCH,
			"HELLO of another size (protocol version 1?)",
		);
	}
	let mut hello = [0u8; HELLO_LEN];
	io.read_exact(&mut hello)?;
	if u16::from_le_bytes([hello[0], hello[1]]) != VERSION {
		return refuse(&mut io, h.op, status::REVISION_MISMATCH, "unsupported protocol version");
	}
	let client = &hello[2..];
	let server = nonce()?;
	let mut challenge = server.to_vec();
	challenge.extend_from_slice(&proof(token, b"daemon", h.op, client, &server).finalize().into_bytes());
	write_frame(&mut io, Header::new(Op::Challenge, 0), &challenge)?;
	io.read_exact(&mut hb)?;
	let (a, len) = Header::decode(&hb)?;
	if a.op != Op::Auth || len as usize != MAC_LEN {
		return refuse(&mut io, h.op, status::ACCESS_DENIED, "expected the shim's proof");
	}
	let mut theirs = [0u8; MAC_LEN];
	io.read_exact(&mut theirs)?;
	if proof(token, b"shim", h.op, client, &server)
		.verify_slice(&theirs)
		.is_err()
	{
		let _ = refuse(&mut io, h.op, status::ACCESS_DENIED, "");
		return Err(ProtoError::AuthFailed);
	}
	Ok(h.op)
}

/// Contents of the token file.
pub fn format_token_file(port: u16, token: &str) -> String {
	format!("{port} {token}\n")
}

/// Parse the token file: port and token.
pub fn parse_token_file(s: &str) -> Result<(u16, String), ProtoError> {
	let mut it = s.split_ascii_whitespace();
	let (Some(port), Some(token), None) = (it.next(), it.next(), it.next()) else {
		return Err(ProtoError::Malformed("token file is not `<port> <token>`"));
	};
	let port = port
		.parse::<u16>()
		.ok()
		.filter(|&p| p != 0)
		.ok_or(ProtoError::Malformed("bad port in token file"))?;
	if token.len() != TOKEN_LEN || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
		return Err(ProtoError::Malformed("bad token in token file"));
	}
	Ok((port, token.to_owned()))
}

/// A u32 payload ([`Op::Read`]'s maximum length).
pub fn parse_u32(payload: &[u8]) -> Result<u32, ProtoError> {
	let b: [u8; 4] = payload
		.try_into()
		.map_err(|_| ProtoError::Malformed("expected a u32 payload"))?;
	Ok(u32::from_le_bytes(b))
}

/// A (u32, u32) payload ([`Op::Policy`]'s type and value).
pub fn parse_u32_pair(payload: &[u8]) -> Result<(u32, u32), ProtoError> {
	match payload {
		[a, b, c, d, e, f, g, h] => Ok((
			u32::from_le_bytes([*a, *b, *c, *d]),
			u32::from_le_bytes([*e, *f, *g, *h]),
		)),
		_ => Err(ProtoError::Malformed("expected two u32 values")),
	}
}

/// One endpoint as reported in the [`Op::Hello`] reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
	/// Endpoint address, bit 7 set for IN.
	pub address: u8,
	/// `bmAttributes`: the low two bits are the transfer type (2 = bulk), as in `USBD_PIPE_TYPE`.
	pub attributes: u8,
	/// `wMaxPacketSize`.
	pub max_packet_size: u16,
}

/// The interface descriptor the shim reports to `WinUsb_QueryInterfaceSettings` / `WinUsb_QueryPipe`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
	/// `bInterfaceClass` (0xFF on the CX II).
	pub class: u8,
	/// `bInterfaceSubClass` (0x02).
	pub subclass: u8,
	/// `bInterfaceProtocol` (0x00).
	pub protocol: u8,
	/// Endpoints in descriptor order.
	pub endpoints: Vec<Endpoint>,
}

impl Interface {
	/// Wire form: class, subclass, protocol, endpoint count, then per endpoint address, attributes and
	/// u16 wMaxPacketSize.
	pub fn encode(&self) -> Vec<u8> {
		let n = u8::try_from(self.endpoints.len()).unwrap_or(u8::MAX);
		let mut b = vec![self.class, self.subclass, self.protocol, n];
		for e in self.endpoints.iter().take(n.into()) {
			b.extend_from_slice(&[e.address, e.attributes]);
			b.extend_from_slice(&e.max_packet_size.to_le_bytes());
		}
		b
	}

	/// Parse the wire form.
	pub fn decode(b: &[u8]) -> Result<Interface, ProtoError> {
		let [class, subclass, protocol, n, rest @ ..] = b else {
			return Err(ProtoError::Malformed("interface descriptor too short"));
		};
		if rest.len() != usize::from(*n) * 4 {
			return Err(ProtoError::Malformed(
				"interface descriptor length does not match its endpoint count",
			));
		}
		let endpoints = rest
			.as_chunks::<4>()
			.0
			.iter()
			.map(|e| Endpoint {
				address: e[0],
				attributes: e[1],
				max_packet_size: u16::from_le_bytes([e[2], e[3]]),
			})
			.collect();
		Ok(Interface {
			class: *class,
			subclass: *subclass,
			protocol: *protocol,
			endpoints,
		})
	}

	/// The first endpoint with address `ep` in direction IN (`in_dir`) or OUT.
	pub fn endpoint(&self, ep: u8, in_dir: bool) -> Option<&Endpoint> {
		self.endpoints
			.iter()
			.find(|e| e.address == ep && (e.address & 0x80 != 0) == in_dir)
	}
}

/// NTSTATUS values carried in [`Header::status`], and their Win32 error codes.
pub mod status {
	/// `STATUS_PENDING`: written to `OVERLAPPED.Internal` while a request is in flight.
	pub const PENDING: i32 = 0x103;
	/// `STATUS_UNSUCCESSFUL`: a USB transfer failed for another reason (stall, I/O error).
	pub const UNSUCCESSFUL: i32 = 0xC000_0001_u32 as i32;
	/// `STATUS_INVALID_PARAMETER`: wrong endpoint or malformed request.
	pub const INVALID_PARAMETER: i32 = 0xC000_000D_u32 as i32;
	/// `STATUS_ACCESS_DENIED`: wrong token.
	pub const ACCESS_DENIED: i32 = 0xC000_0022_u32 as i32;
	/// `STATUS_REVISION_MISMATCH`: the daemon speaks another protocol [`super::VERSION`].
	pub const REVISION_MISMATCH: i32 = 0xC000_0059_u32 as i32;
	/// `STATUS_INSUFFICIENT_RESOURCES`: every request tag is in use.
	pub const INSUFFICIENT_RESOURCES: i32 = 0xC000_009A_u32 as i32;
	/// `STATUS_DEVICE_NOT_CONNECTED`: no handheld, or it was unplugged.
	pub const DEVICE_NOT_CONNECTED: i32 = 0xC000_009D_u32 as i32;
	/// `STATUS_IO_TIMEOUT`: the pipe's `PIPE_TRANSFER_TIMEOUT` expired.
	pub const IO_TIMEOUT: i32 = 0xC000_00B5_u32 as i32;
	/// `STATUS_CANCELLED`: aborted by `WinUsb_AbortPipe` or `WinUsb_Free`.
	pub const CANCELLED: i32 = 0xC000_0120_u32 as i32;
	/// `STATUS_DEVICE_BUSY`: another bridge client holds the handheld.
	pub const DEVICE_BUSY: i32 = 0x8000_0011_u32 as i32;

	/// The Win32 error `GetLastError` reports for a failed request (what `RtlNtStatusToDosError` gives).
	pub fn to_win32(status: i32) -> u32 {
		match status {
			CANCELLED => 995,               // ERROR_OPERATION_ABORTED
			DEVICE_NOT_CONNECTED => 1167,   // ERROR_DEVICE_NOT_CONNECTED
			IO_TIMEOUT => 121,              // ERROR_SEM_TIMEOUT
			ACCESS_DENIED => 5,             // ERROR_ACCESS_DENIED
			DEVICE_BUSY => 170,             // ERROR_BUSY
			INVALID_PARAMETER => 87,        // ERROR_INVALID_PARAMETER
			REVISION_MISMATCH => 1306,      // ERROR_REVISION_MISMATCH
			INSUFFICIENT_RESOURCES => 1450, // ERROR_NO_SYSTEM_RESOURCES
			_ => 31,                        // ERROR_GEN_FAILURE
		}
	}
}

/// `WinUsb_SetPipePolicy` types (winusbio.h).
pub mod policy {
	/// Send a zero-length packet after an OUT transfer that is a multiple of wMaxPacketSize.
	pub const SHORT_PACKET_TERMINATE: u32 = 0x01;
	/// Clear a stall automatically.
	pub const AUTO_CLEAR_STALL: u32 = 0x02;
	/// Per-transfer timeout in milliseconds; 0 = none.
	pub const PIPE_TRANSFER_TIMEOUT: u32 = 0x03;
	/// Do not end reads on short packets.
	pub const IGNORE_SHORT_PACKETS: u32 = 0x04;
	/// Allow reads shorter than requested.
	pub const ALLOW_PARTIAL_READS: u32 = 0x05;
	/// Discard the excess of a partial read.
	pub const AUTO_FLUSH: u32 = 0x06;
	/// Bypass WinUSB's queueing.
	pub const RAW_IO: u32 = 0x07;
	/// Read-only on Windows; setting it fails.
	pub const MAXIMUM_TRANSFER_SIZE: u32 = 0x08;
	/// Reset the pipe on resume.
	pub const RESET_PIPE_ON_RESUME: u32 = 0x09;
}

#[cfg(test)]
mod tests {
	use super::*;

	const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

	#[test]
	fn header_round_trip() {
		let h = Header {
			op: Op::Read,
			ep: 0x81,
			tag: 0xBEEF,
			status: status::CANCELLED,
		};
		let b = h.encode(4);
		assert_eq!(b, [3, 0x81, 0xEF, 0xBE, 0x20, 0x01, 0x00, 0xC0, 4, 0, 0, 0]);
		assert_eq!(Header::decode(&b).unwrap(), (h, 4));
	}

	#[test]
	fn frame_round_trip() {
		let mut wire = Vec::new();
		let h = Header::new(Op::Write, 0x01);
		write_frame(&mut wire, h, b"\x00\x01\xfe\x01").unwrap();
		write_frame(&mut wire, Header::new(Op::Abort, 0x81), &[]).unwrap();
		let mut r = wire.as_slice();
		assert_eq!(read_frame(&mut r).unwrap(), (h, b"\x00\x01\xfe\x01".to_vec()));
		assert_eq!(read_frame(&mut r).unwrap(), (Header::new(Op::Abort, 0x81), vec![]));
		assert!(matches!(read_frame(&mut r), Err(ProtoError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof));
	}

	#[test]
	fn malformed_frames() {
		let mut b = Header::new(Op::Hello, 0).encode(0);
		b[0] = 11;
		assert!(matches!(Header::decode(&b), Err(ProtoError::UnknownOp(11))));
		b[0] = 0;
		assert!(matches!(Header::decode(&b), Err(ProtoError::UnknownOp(0))));
		let b = Header::new(Op::Write, 1).encode(MAX_PAYLOAD + 1);
		assert!(matches!(Header::decode(&b), Err(ProtoError::TooLong(_))));
		// A truncated payload is an EOF, not a short frame.
		let mut wire = Header::new(Op::Write, 1).encode(10).to_vec();
		wire.extend_from_slice(&[1, 2, 3]);
		assert!(matches!(read_frame(&mut wire.as_slice()), Err(ProtoError::Io(_))));
		assert!(
			write_frame(
				&mut Vec::new(),
				Header::new(Op::Write, 1),
				&vec![0; MAX_PAYLOAD as usize + 1]
			)
			.is_err()
		);
		assert!(parse_u32(&[1, 2, 3]).is_err());
		assert_eq!(parse_u32(&[0, 16, 0, 0]).unwrap(), 4096);
		assert_eq!(parse_u32_pair(&[1, 0, 0, 0, 1, 0, 0, 0]).unwrap(), (1, 1));
		assert!(parse_u32_pair(&[1, 0, 0, 0]).is_err());
	}

	#[test]
	fn every_op_decodes() {
		for v in 1..=10u8 {
			assert_eq!(Op::try_from(v).unwrap() as u8, v);
		}
	}

	/// A listener whose first connection runs `server_handshake` with `token` and `deadline_ms`.
	fn handshake_server(
		token: &'static str,
		deadline_ms: u64,
	) -> (u16, std::sync::mpsc::Receiver<Result<Op, ProtoError>>) {
		let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
		let port = l.local_addr().unwrap().port();
		let (tx, rx) = std::sync::mpsc::channel();
		std::thread::spawn(move || {
			let (s, _) = l.accept().unwrap();
			let r = server_handshake(&s, token, Instant::now() + Duration::from_millis(deadline_ms));
			tx.send(r).unwrap();
			// Keep the connection open until the client is done with it.
			let _ = (&s).read(&mut [0u8; 1]);
		});
		(port, rx)
	}

	fn soon() -> Instant {
		Instant::now() + Duration::from_secs(5)
	}

	#[test]
	fn mutual_handshake() {
		for (op, answer) in [(Op::Hello, Op::Hello), (Op::Watch, Op::Attached)] {
			let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
			let port = l.local_addr().unwrap().port();
			std::thread::spawn(move || {
				let (mut s, _) = l.accept().unwrap();
				assert_eq!(server_handshake(&s, TOKEN, soon()).unwrap(), op);
				write_frame(&mut s, Header::new(answer, 0), b"ok").unwrap();
			});
			let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
			let (h, p) = client_handshake(&s, op, TOKEN, soon()).unwrap();
			assert_eq!((h.op, h.status, p.as_slice()), (answer, 0, &b"ok"[..]));
		}
	}

	#[test]
	fn wrong_token_on_either_side_fails_without_revealing_it() {
		const OTHER: &str = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
		// The shim with the wrong token rejects the daemon's proof and never sends its own.
		let (port, rx) = handshake_server(TOKEN, 2000);
		let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
		assert!(matches!(
			client_handshake(&s, Op::Hello, OTHER, soon()),
			Err(ProtoError::AuthFailed)
		));
		drop(s);
		assert!(rx.recv().unwrap().is_err());

		// An impostor daemon (no token, e.g. on a crashed daemon's port) receives only the shim's nonce.
		let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
		let port = l.local_addr().unwrap().port();
		let impostor = std::thread::spawn(move || {
			let (mut s, _) = l.accept().unwrap();
			let (h, p) = read_frame(&mut s).unwrap();
			assert_eq!((h.op, p.len()), (Op::Hello, HELLO_LEN));
			let fake = [7u8; NONCE_LEN + MAC_LEN];
			write_frame(&mut s, Header::new(Op::Challenge, 0), &fake).unwrap();
			let mut rest = Vec::new();
			s.read_to_end(&mut rest).unwrap();
			rest
		});
		let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
		assert!(matches!(
			client_handshake(&s, Op::Hello, TOKEN, soon()),
			Err(ProtoError::AuthFailed)
		));
		drop(s);
		assert!(impostor.join().unwrap().is_empty(), "nothing after the nonce");
	}

	#[test]
	fn replayed_proof_is_refused() {
		// Record a genuine shim's AUTH, then replay it on a new connection: the daemon's new nonce defeats it.
		let (port, rx) = handshake_server(TOKEN, 5000);
		let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
		let mut io = Deadline::new(&s, soon());
		let client = [9u8; NONCE_LEN];
		let mut hello = VERSION.to_le_bytes().to_vec();
		hello.extend_from_slice(&client);
		write_frame(&mut io, Header::new(Op::Hello, 0), &hello).unwrap();
		let (_, p) = read_frame(&mut io).unwrap();
		let recorded = proof(TOKEN, b"shim", Op::Hello, &client, &p[..NONCE_LEN])
			.finalize()
			.into_bytes();
		write_frame(&mut io, Header::new(Op::Auth, 0), &recorded).unwrap();
		assert_eq!(rx.recv().unwrap().unwrap(), Op::Hello);

		let (port, rx) = handshake_server(TOKEN, 5000);
		let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
		let mut io = Deadline::new(&s, soon());
		write_frame(&mut io, Header::new(Op::Hello, 0), &hello).unwrap();
		let _ = read_frame(&mut io).unwrap();
		write_frame(&mut io, Header::new(Op::Auth, 0), &recorded).unwrap();
		assert!(matches!(rx.recv().unwrap(), Err(ProtoError::AuthFailed)));
		assert_eq!(read_frame(&mut io).unwrap().0.status, status::ACCESS_DENIED);
	}

	#[test]
	fn oversized_or_old_hello_is_refused_before_reading_it() {
		// A version-1 style HELLO announcing 1 MiB: refused from the header alone, the payload never read.
		let (port, rx) = handshake_server(TOKEN, 5000);
		let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
		s.write_all(&Header::new(Op::Hello, 0).encode(HELLO_LEN as u32 + 32))
			.unwrap();
		assert!(rx.recv().unwrap().is_err());
		assert_eq!(read_frame(&mut s).unwrap().0.status, status::REVISION_MISMATCH);
		let (port, rx) = handshake_server(TOKEN, 5000);
		let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
		s.write_all(&Header::new(Op::Watch, 0).encode(MAX_PAYLOAD + 1)).unwrap();
		assert!(matches!(rx.recv().unwrap(), Err(ProtoError::TooLong(_))));
		// Right size, wrong version.
		let (port, rx) = handshake_server(TOKEN, 5000);
		let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
		write_frame(&mut s, Header::new(Op::Hello, 0), &[1u8; HELLO_LEN]).unwrap();
		assert!(rx.recv().unwrap().is_err());
		assert_eq!(read_frame(&mut s).unwrap().0.status, status::REVISION_MISMATCH);
	}

	#[test]
	fn handshake_has_one_deadline() {
		// One byte every 150 ms keeps every single read alive; the whole handshake still ends at its deadline.
		let (port, rx) = handshake_server(TOKEN, 600);
		let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
		let t0 = Instant::now();
		let header = Header::new(Op::Hello, 0).encode(HELLO_LEN as u32);
		let trickle = std::thread::spawn(move || {
			for b in header.iter().chain([0u8; HELLO_LEN].iter()) {
				if s.write_all(&[*b]).is_err() {
					break;
				}
				std::thread::sleep(Duration::from_millis(150));
			}
		});
		let r = rx.recv_timeout(Duration::from_secs(3)).unwrap();
		assert!(
			matches!(&r, Err(ProtoError::Io(e)) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock)),
			"{r:?}"
		);
		assert!(t0.elapsed() < Duration::from_millis(1500), "{:?}", t0.elapsed());
		trickle.join().unwrap();
	}

	#[test]
	fn token_file() {
		let s = format_token_file(47123, TOKEN);
		assert_eq!(parse_token_file(&s).unwrap(), (47123, TOKEN.to_owned()));
		assert!(parse_token_file("").is_err());
		assert!(parse_token_file("47123").is_err());
		assert!(parse_token_file(&format!("0 {TOKEN}")).is_err());
		assert!(parse_token_file(&format!("70000 {TOKEN}")).is_err());
		assert!(parse_token_file(&format!("47123 {TOKEN} extra")).is_err());
		assert!(parse_token_file(&format!("47123 {}", &TOKEN[1..])).is_err());
		assert!(parse_token_file(&format!("47123 {}g", &TOKEN[1..])).is_err());
	}

	#[test]
	fn interface_round_trip() {
		let cx2 = Interface {
			class: 0xFF,
			subclass: 0x02,
			protocol: 0,
			endpoints: vec![
				Endpoint {
					address: 0x81,
					attributes: 2,
					max_packet_size: 512,
				},
				Endpoint {
					address: 0x01,
					attributes: 2,
					max_packet_size: 512,
				},
			],
		};
		let b = cx2.encode();
		assert_eq!(b, [0xFF, 2, 0, 2, 0x81, 2, 0, 2, 0x01, 2, 0, 2]);
		assert_eq!(Interface::decode(&b).unwrap(), cx2);
		assert!(Interface::decode(&b[..11]).is_err());
		assert!(Interface::decode(&b[..3]).is_err());
		assert_eq!(cx2.endpoint(0x81, true).unwrap().max_packet_size, 512);
		assert!(cx2.endpoint(0x81, false).is_none());
		assert!(cx2.endpoint(0x01, true).is_none());
	}

	#[test]
	fn win32_errors() {
		assert_eq!(status::to_win32(status::CANCELLED), 995);
		assert_eq!(status::to_win32(status::DEVICE_NOT_CONNECTED), 1167);
		assert_eq!(status::to_win32(status::IO_TIMEOUT), 121);
		assert_eq!(status::to_win32(status::INSUFFICIENT_RESOURCES), 1450);
		assert_eq!(status::to_win32(-1), 31);
	}
}
