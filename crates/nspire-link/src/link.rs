//! Link layer for both families (protocol.md §4-5): handshakes, reliability, and routing of NavNet packets.
//!
//! [`Link::send`] delivers one NavNet packet reliably: classic waits for the NavNet ACK or NACK (§4.4); NNSE
//! waits for the NNSE ACK and retransmits every 1.2 s for up to 60 s, as TI does (§5.5). [`Link::recv`] returns
//! the next packet from a given device service to a given client ID. While waiting for either, every frame that
//! arrives is handled:
//! NNSE frames are ACKed and de-duplicated, handshake requests answered at any time, classic packets ACKed (or
//! NACKed when they address a host service), and packets for other clients or host services (the "martian"
//! file-service notifications, LOGIN, disconnects) never reach a waiting request.

use std::collections::VecDeque;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use log::{debug, trace, warn};

use crate::calculator::{CANCEL_POLL, Cancel};
use crate::error::{Error, Result};
use crate::nnse::{self, Frame, OPT_ACK, OPT_RETRANSMIT, svc};
use crate::packet::{self, ACK_FLAG, DecodeError, Packet, addr, sid};
use crate::transport::{Family, Transport, TransportError};

/// What the host puts in the NNSE TIME reply during the CX II handshake (protocol.md §5.6).
///
/// On OS 6.4 the reply does not set the clock the handheld uses for file timestamps (§12.8); TI's software and
/// libnspire send the host's clock, which is the default. Classic framing has no TIME exchange.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum TimeSource {
	/// The host's clock, as seconds since 1970-01-01 UTC.
	#[default]
	System,
	/// A fixed value in seconds since 1970-01-01 UTC (0 sends no information about the host).
	Fixed(u32),
	/// The host's clock and its time zone, as TI's software sends them. Not confirmed on a handheld.
	Zoned {
		/// Standard time, in minutes west of UTC: -60 for Poland, in summer too.
		minutes_west: i16,
		/// Whether daylight-saving time is in effect now.
		daylight_saving: bool,
	},
}

impl TimeSource {
	/// The TIME reply: seconds (u32), 4 zero bytes, the time zone in seconds west of UTC (i32) and the
	/// daylight-saving flag (u32), big-endian; without a time zone, zeros.
	fn reply(self) -> Vec<u8> {
		let system = || {
			SystemTime::now()
				.duration_since(UNIX_EPOCH)
				.map_or(0, |d| d.as_secs().min(u64::from(u32::MAX)) as u32)
		};
		let (seconds, west, dst) = match self {
			TimeSource::System => (system(), 0, false),
			TimeSource::Fixed(s) => (s, 0, false),
			TimeSource::Zoned {
				minutes_west,
				daylight_saving,
			} => (system(), i32::from(minutes_west) * 60, daylight_saving),
		};
		let mut reply = vec![0x80];
		reply.extend_from_slice(&seconds.to_be_bytes());
		reply.extend_from_slice(&[0; 4]);
		reply.extend_from_slice(&west.to_be_bytes());
		reply.extend_from_slice(&u32::from(dst).to_be_bytes());
		reply
	}
}

/// Link timing.
#[derive(Clone, Debug)]
pub(crate) struct LinkConfig {
	pub time: TimeSource,
	/// Whole handshake.
	pub handshake_timeout: Duration,
	/// Classic: wait for a NavNet ACK (the handheld answers within 1-2 ms).
	pub ack_timeout: Duration,
	/// NNSE: resend an unacknowledged frame after this long (TI's interval; the handheld's own is 1.23 s).
	pub retransmit_interval: Duration,
	/// NNSE: sends of one frame before the link is declared broken (TI: 50, so 60 s).
	pub max_sends: u32,
	/// One bulk OUT transfer.
	pub write_timeout: Duration,
}

impl Default for LinkConfig {
	fn default() -> Self {
		LinkConfig {
			time: TimeSource::System,
			handshake_timeout: Duration::from_secs(10),
			ack_timeout: Duration::from_secs(5),
			retransmit_interval: Duration::from_millis(1200),
			max_sends: 50,
			write_timeout: Duration::from_secs(2),
		}
	}
}

const READ_BUF: usize = 4096;
/// Packets kept for clients that have not asked for them yet; a misbehaving device cannot grow it further.
const INBOX_LIMIT: usize = 256;
/// NNSE: if the service 8 request does not follow the ADDR reply this soon, the reply was ignored (§5.6).
const ADDR_REPLY_WAIT: Duration = Duration::from_millis(1000);
const MAX_ADDR_REPLIES: u32 = 4;

/// What one received frame meant to a waiting sender.
#[derive(Debug, PartialEq, Eq)]
enum Event {
	Other,
	Ack { service: u8, seq: u16 },
	Nack { seq: u16, service: u16 },
}

fn timeout() -> Error {
	Error::Transport(TransportError::Timeout)
}

pub(crate) fn is_timeout(e: &Error) -> bool {
	matches!(e, Error::Transport(TransportError::Timeout))
}

/// What a request stopped by its caller's [`Cancel`] check fails with.
pub(crate) fn cancelled() -> Error {
	Error::Transport(TransportError::Io("cancelled while waiting for the calculator".into()))
}

/// One link to one calculator.
pub(crate) struct Link<T> {
	t: T,
	family: Family,
	cfg: LinkConfig,
	buf: Vec<u8>,
	/// Received bytes not yet forming a whole frame.
	rx: Vec<u8>,
	/// Offset in `rx` where the last transfer read begins.
	rx_boundary: usize,
	inbox: VecDeque<Packet>,
	up: bool,
	broken: bool,
	/// The calculator restarted its handshake while a request was in flight.
	restarted: bool,
	c_seq: u8,
	c_last_rx: Option<u8>,
	c_last_reply: Vec<u8>,
	n_seq: u16,
	n_last_rx: Option<u16>,
	n_addr: bool,
	n_ctrl: bool,
	need_assign: bool,
	/// Whether packets to the host's file service are kept for [`Link::recv_host_file`].
	host_files: bool,
	cancel: Option<Cancel>,
	/// How long the calculator has sent nothing since the last packet we sent (not counting resends).
	quiet: Duration,
}

impl<T: Transport> Link<T> {
	pub fn new(t: T, cfg: LinkConfig) -> Self {
		let family = t.family();
		Link {
			t,
			family,
			cfg,
			buf: vec![0; READ_BUF],
			rx: Vec::new(),
			rx_boundary: 0,
			inbox: VecDeque::new(),
			up: false,
			broken: false,
			restarted: false,
			c_seq: 1,
			c_last_rx: None,
			c_last_reply: Vec::new(),
			n_seq: 0,
			n_last_rx: None,
			n_addr: false,
			n_ctrl: false,
			need_assign: false,
			host_files: false,
			cancel: None,
			quiet: Duration::ZERO,
		}
	}

	/// See [`crate::Calculator::set_cancel`].
	pub fn set_cancel(&mut self, cancel: Option<Cancel>) -> Option<Cancel> {
		self.quiet = Duration::ZERO;
		std::mem::replace(&mut self.cancel, cancel)
	}

	/// The caller's check asks to stop.
	pub fn stop_requested(&self) -> bool {
		self.cancel.as_ref().is_some_and(|c| c(self.quiet))
	}

	/// Run the host's file service, or drop and refuse what the calculator sends to it (the default).
	pub fn set_host_files(&mut self, on: bool) {
		self.host_files = on;
		if !on {
			self.inbox.retain(|p| p.dst_sid != sid::FILE);
		}
	}

	pub fn family(&self) -> Family {
		self.family
	}

	pub fn transport(&self) -> &T {
		&self.t
	}

	pub fn into_transport(self) -> T {
		self.t
	}

	/// Pause through the transport.
	pub fn sleep(&mut self, d: Duration) {
		self.t.sleep(d);
	}

	/// Largest NavNet data part this framing sends (big packets only with NNSE).
	pub fn max_data(&self) -> usize {
		match self.family {
			Family::Classic => packet::MAX_PLAIN,
			Family::CxII => packet::MAX_BIG,
		}
	}

	/// The link needs a reset before it can be used again.
	pub fn is_broken(&self) -> bool {
		self.broken
	}

	pub fn set_broken(&mut self) {
		self.broken = true;
		self.up = false;
	}

	/// Classic: the seq of the next host packet (tests replaying captures).
	#[cfg(test)]
	pub fn set_classic_seq(&mut self, seq: u8) {
		self.c_seq = seq;
	}

	/// Forget all state and run the handshake (the transport has just been opened or reset).
	pub fn connect(&mut self) -> Result<()> {
		self.rx.clear();
		self.inbox.clear();
		self.up = false;
		self.broken = false;
		self.restarted = false;
		self.c_seq = 1;
		self.c_last_rx = None;
		self.c_last_reply.clear();
		self.n_seq = 0;
		self.n_last_rx = None;
		self.n_addr = false;
		self.n_ctrl = false;
		self.need_assign = false;
		let r = self.ensure_up();
		if let Err(e) = &r {
			warn!("no link handshake from the calculator: {e}");
			self.set_broken();
		}
		r
	}

	/// Reset the transport, then handshake.
	pub fn reset(&mut self) -> Result<()> {
		self.set_broken();
		self.t.reset()?;
		self.connect()
	}

	/// Wait until the handshake is complete and, on NNSE, the NavNet address is assigned.
	fn ensure_up(&mut self) -> Result<()> {
		if self.broken {
			return Err(Error::Transport(TransportError::Io(
				"the link is broken and must be reset".into(),
			)));
		}
		let deadline = Instant::now() + self.cfg.handshake_timeout;
		let mut addr_replies = 1;
		while !self.up {
			// After the ADDR reply the service 8 request follows within milliseconds, the TIME request right after.
			let nnse = self.family == Family::CxII;
			let short = nnse && self.n_addr && (self.n_ctrl || addr_replies < MAX_ADDR_REPLIES);
			let until = if short {
				deadline.min(Instant::now() + ADDR_REPLY_WAIT)
			} else {
				deadline
			};
			match self.pump(until) {
				Ok(_) => {}
				Err(e) if is_timeout(&e) && nnse && self.n_ctrl => {
					warn!("no TIME request after the handshake; assuming the link is up");
					self.up = true;
					self.need_assign = true;
				}
				Err(e) if is_timeout(&e) && short && until < deadline => {
					debug!("calculator ignored the address reply; sending it again");
					self.send_unacked(svc::ADDRESS, vec![0x80])?;
					addr_replies += 1;
				}
				Err(e) => return Err(e),
			}
		}
		self.restarted = false;
		if self.need_assign {
			self.need_assign = false;
			// libnspire assigns the NavNet address inside a stream frame (§5.7); no NavNet reply follows.
			self.send_nnse(&Packet {
				src_addr: addr::HOST,
				src_sid: sid::ADDRESS,
				dst_addr: addr::CALC,
				dst_sid: sid::ADDRESS,
				ack: 0,
				seq: 0,
				data: vec![0x64, 0x01, 0xFF, 0x00],
			})?;
		}
		Ok(())
	}

	fn check_restart(&mut self) -> Result<()> {
		if self.restarted {
			self.restarted = false;
			return Err(Error::Protocol(
				"the calculator restarted the link; the request was abandoned".into(),
			));
		}
		Ok(())
	}

	/// Deliver one packet reliably.
	pub fn send(&mut self, p: &Packet) -> Result<()> {
		self.ensure_up()?;
		self.quiet = Duration::ZERO;
		if p.data.len() > self.max_data() {
			return Err(Error::Protocol(format!(
				"internal: {}-byte packet for this framing",
				p.data.len()
			)));
		}
		match self.family {
			Family::Classic => self.send_classic(p),
			Family::CxII => self.send_nnse(p),
		}
	}

	/// Next packet from device service `src_sid` to `client`.
	pub fn recv(&mut self, src_sid: u16, client: u16, timeout: Duration) -> Result<Packet> {
		let deadline = deadline(timeout);
		loop {
			if let Some(p) = self.try_recv(src_sid, client) {
				return Ok(p);
			}
			self.pump(deadline)?;
			self.check_restart()?;
		}
	}

	/// A queued packet from `src_sid` to `client`, without reading the transport.
	pub fn try_recv(&mut self, src_sid: u16, client: u16) -> Option<Packet> {
		let i = self
			.inbox
			.iter()
			.position(|p| p.src_addr == addr::CALC && p.src_sid == src_sid && p.dst_sid == client)?;
		self.inbox.remove(i)
	}

	/// Next packet to the host's file service, from the session `from` when given; `None` when none came in time.
	/// Silence does not break the link.
	pub fn recv_host_file(&mut self, from: Option<Peer>, timeout: Duration) -> Result<Option<Packet>> {
		let deadline = deadline(timeout);
		loop {
			let wanted = |p: &Packet| p.dst_sid == sid::FILE && from.is_none_or(|f| f == Peer::of(p));
			if let Some(i) = self.inbox.iter().position(wanted) {
				return Ok(self.inbox.remove(i));
			}
			match self.pump(deadline) {
				Err(e) if is_timeout(&e) => return Ok(None),
				r => r?,
			};
			self.check_restart()?;
		}
	}

	/// Drop queued packets for a closed client.
	pub fn forget(&mut self, client: u16) {
		self.inbox.retain(|p| p.dst_sid != client);
	}

	fn write(&mut self, bytes: &[u8]) -> Result<()> {
		trace!("OUT {}", hex(bytes));
		self.t.write(bytes, self.cfg.write_timeout).map_err(|e| {
			self.set_broken();
			Error::from(e)
		})
	}

	fn send_classic(&mut self, p: &Packet) -> Result<()> {
		let seq = self.c_seq;
		let p = Packet {
			ack: 0,
			seq,
			..p.clone()
		};
		self.write(&p.encode())?;
		let deadline = Instant::now() + self.cfg.ack_timeout;
		loop {
			match self.pump(deadline) {
				Ok(Event::Ack { seq: s, .. }) if s == u16::from(seq) => {
					self.c_seq = next_classic_seq(seq);
					return Ok(());
				}
				Ok(Event::Nack { seq: s, service }) if s == u16::from(seq) => {
					self.c_seq = next_classic_seq(seq);
					return Err(Error::Unsupported(format!(
						"the calculator has no service 0x{service:04X}"
					)));
				}
				Ok(_) => self.check_restart()?,
				Err(e) => {
					if is_timeout(&e) {
						warn!("no ACK for classic packet seq {seq}; the link is broken");
						self.set_broken();
					}
					return Err(e);
				}
			}
		}
	}

	fn next_nnse_seq(&mut self) -> u16 {
		let s = self.n_seq;
		self.n_seq = s.wrapping_add(1);
		s
	}

	/// An NNSE frame that is not acknowledged (handshake replies).
	fn send_unacked(&mut self, service: u8, payload: Vec<u8>) -> Result<()> {
		let f = Frame {
			misc: 0,
			service,
			src: nnse::addr::HOST,
			dst: nnse::addr::CALC,
			unknown: 0,
			opt: 0,
			seq: self.next_nnse_seq(),
			payload,
		};
		self.write(&f.encode())
	}

	fn send_nnse(&mut self, p: &Packet) -> Result<()> {
		let mut f = Frame {
			misc: 0,
			service: svc::NAVNET,
			src: nnse::addr::HOST,
			dst: nnse::addr::CALC,
			unknown: 0,
			opt: OPT_ACK,
			seq: self.next_nnse_seq(),
			payload: p.encode(),
		};
		self.write(&f.encode())?;
		let mut sends = 1;
		let mut resend_at = Instant::now() + self.cfg.retransmit_interval;
		loop {
			match self.pump(resend_at) {
				Ok(Event::Ack {
					service: svc::NAVNET,
					seq,
				}) if seq == f.seq => return Ok(()),
				Ok(_) => self.check_restart()?,
				Err(e) if is_timeout(&e) => {
					if sends >= self.cfg.max_sends {
						warn!(
							"no ACK for NNSE frame {:04x} after {sends} sends; the link is broken",
							f.seq
						);
						self.set_broken();
						return Err(e);
					}
					debug!("no ACK for NNSE frame {:04x}; retransmitting", f.seq);
					f.opt = OPT_ACK | OPT_RETRANSMIT;
					self.write(&f.encode())?;
					sends += 1;
					resend_at = Instant::now() + self.cfg.retransmit_interval;
				}
				Err(e) => return Err(e),
			}
		}
	}

	/// Handle at most one frame: a whole frame already buffered, or the next transfer. Errors with a timeout
	/// when `deadline` passes with nothing to handle.
	fn pump(&mut self, deadline: Instant) -> Result<Event> {
		loop {
			match self.family {
				Family::CxII => {
					// A frame for another address is junk: a stray padding byte in front of a frame of one repeated
					// byte (white screenshot data) reads as a frame with a valid checksum, addressed to the calculator.
					let for_host = |b: &[u8]| match Frame::decode(b)? {
						(f, _) if f.dst != nnse::addr::HOST && f.dst != nnse::addr::BROADCAST => {
							Err(DecodeError::Invalid("frame not for the host"))
						}
						ok => Ok(ok),
					};
					if let Some(f) = self.take(for_host) {
						return self.handle_frame(f);
					}
				}
				Family::Classic => {
					if let Some(p) = self.take(Packet::decode) {
						return self.handle_classic(p);
					}
				}
			}
			let left = deadline.saturating_duration_since(Instant::now());
			if left.is_zero() {
				self.drop_partial();
				return Err(timeout());
			}
			let Some(n) = self.read(left)? else {
				self.drop_partial();
				return Err(timeout());
			};
			let n = n.min(self.buf.len());
			trace!("IN  {}", hex(&self.buf[..n]));
			self.rx_boundary = self.rx.len();
			self.rx.extend_from_slice(&self.buf[..n]);
		}
	}

	/// One transfer within `left`; `None` when nothing came. With a [`Cancel`] check the wait goes in slices of
	/// [`CANCEL_POLL`], counted as waited when they time out (a simulator's time passes in its reads), and a
	/// stop leaves the link broken: the next request resets it, so no late answer is read as its own.
	fn read(&mut self, left: Duration) -> Result<Option<usize>> {
		let mut waited = Duration::ZERO;
		loop {
			let slice = if self.cancel.is_some() {
				(left - waited).min(CANCEL_POLL)
			} else {
				left
			};
			match self.t.read(&mut self.buf, slice) {
				Ok(n) => {
					if n > 0 {
						self.quiet = Duration::ZERO;
					}
					return Ok(Some(n));
				}
				Err(TransportError::Timeout) => {
					waited += slice;
					self.quiet += slice;
					if waited >= left {
						return Ok(None);
					}
					if self.stop_requested() {
						debug!("the caller stopped the request");
						self.set_broken();
						return Err(cancelled());
					}
				}
				Err(e) => {
					self.set_broken();
					return Err(e.into());
				}
			}
		}
	}

	fn drop_partial(&mut self) {
		if !self.rx.is_empty() {
			debug!("dropping {} bytes of an incomplete frame", self.rx.len());
			self.rx.clear();
		}
	}

	/// Take the next whole frame out of `rx`, skipping garbage. `rx` always ends at a transfer boundary.
	fn take<F>(&mut self, decode: impl Fn(&[u8]) -> std::result::Result<(F, usize), DecodeError>) -> Option<F> {
		let mut skipped = Vec::new();
		let mut reason = "";
		let found = loop {
			if self.rx.is_empty() {
				break None;
			}
			match decode(&self.rx) {
				Ok((f, n)) => {
					self.rx.drain(..n);
					self.rx_boundary = self.rx_boundary.saturating_sub(n);
					// After a frame whose length is a multiple of 64 the calculator appends one byte, usually 00
					// but sometimes a stale byte of its buffer (§2.6): the last byte of the transfer is not a frame.
					if n % 64 == 0 && self.rx.len() == 1 {
						trace!("padding byte {:02x} after a {n}-byte frame", self.rx[0]);
						self.rx.clear();
					}
					break Some(f);
				}
				Err(DecodeError::Incomplete) => {
					// Leftover bytes of an earlier transfer (a stray padding byte, garbage) whose misread length looks
					// too long, in front of a whole frame that starts at or before the last transfer: skip the
					// leftover. (A frame that really starts at 0 and is complete always decodes, so only junk gets here
					// with a whole frame behind it.)
					let last = self.rx_boundary.min(self.rx.len() - 1);
					let Some(at) = (1..=last).find(|&i| decode(&self.rx[i..]).is_ok()) else {
						break None;
					};
					reason = "leftover before a whole frame";
					skipped.extend(self.rx.drain(..at));
					self.rx_boundary = self.rx_boundary.saturating_sub(at);
				}
				Err(DecodeError::Invalid(why)) => {
					// Classic packets resynchronise on the next magic. NNSE has none: try the next byte, so that a
					// stray byte never takes the valid frame behind it along (the checksum rejects false starts).
					let skip = match self.family {
						Family::Classic => self
							.rx
							.windows(2)
							.skip(1)
							.position(|w| w == packet::MAGIC)
							.map_or(self.rx.len(), |i| i + 1),
						Family::CxII => 1,
					};
					reason = why;
					skipped.extend(self.rx.drain(..skip));
					self.rx_boundary = self.rx_boundary.saturating_sub(skip);
				}
			}
		};
		if !skipped.is_empty() {
			warn!("skipped {} received bytes ({reason}): {}", skipped.len(), hex(&skipped));
		}
		found
	}

	fn handle_frame(&mut self, f: Frame) -> Result<Event> {
		if f.service & svc::ACK != 0 {
			return Ok(Event::Ack {
				service: f.service & !svc::ACK,
				seq: f.seq,
			});
		}
		if f.opt & OPT_ACK != 0 {
			self.write(&f.ack().encode())?;
			if self.n_last_rx == Some(f.seq) {
				debug!("duplicate NNSE frame {:04x} dropped", f.seq);
				return Ok(Event::Other);
			}
			self.n_last_rx = Some(f.seq);
		}
		match (f.service, f.payload.first()) {
			(svc::ADDRESS, Some(3)) => {
				// A node reset (§5.6): TI answers 83. The handheld's NavNet sessions are taken as gone, so the request in
				// flight is abandoned and frame numbers count afresh; the link stays up.
				if self.up {
					warn!("the calculator asked for a node reset");
					self.restarted = true;
					self.inbox.clear();
				}
				self.n_last_rx = None;
				self.send_unacked(svc::ADDRESS, vec![0x83])?;
			}
			(svc::ADDRESS, Some(0)) => {
				if self.up {
					warn!("the calculator restarted the NNSE handshake");
					self.restarted = true;
					self.inbox.clear();
				}
				self.up = false;
				self.n_addr = true;
				self.n_ctrl = false;
				self.n_last_rx = None;
				self.send_unacked(svc::ADDRESS, vec![0x80])?;
			}
			(svc::CONTROL, Some(1)) => {
				self.n_ctrl = true;
				self.send_unacked(svc::CONTROL, vec![0x81, 0x03])?;
			}
			(svc::TIME, Some(0)) => {
				self.send_unacked(svc::TIME, self.cfg.time.reply())?;
				if !self.up {
					self.up = true;
					self.need_assign = true;
				}
			}
			(svc::NAVNET, _) => match Packet::decode(&f.payload) {
				Ok((p, _)) => self.route(p),
				Err(e) => warn!("bad NavNet packet in NNSE frame {:04x}: {e:?}", f.seq),
			},
			(service, op) => debug!("NNSE service {service:02x} opcode {op:02x?} ignored"),
		}
		Ok(Event::Other)
	}

	fn handle_classic(&mut self, p: Packet) -> Result<Event> {
		if p.ack == ACK_FLAG {
			return Ok(match p.src_sid {
				sid::ACK | sid::ACK_SEQ0 => Event::Ack {
					service: 0,
					seq: u16::from(p.seq),
				},
				sid::NACK => Event::Nack {
					seq: u16::from(p.seq),
					service: be16(&p.data).unwrap_or(p.dst_sid),
				},
				other => {
					debug!("classic ACK-flagged packet from {other:04x} ignored");
					Event::Other
				}
			});
		}
		if p.src_sid == sid::ADDRESS && p.dst_sid == sid::ADDRESS {
			if self.up {
				warn!("the calculator asked for an address again; re-assigning");
				self.restarted = true;
				self.inbox.clear();
			}
			// Not acknowledged by either side (§4.2).
			let assign = Packet {
				src_addr: addr::HOST,
				src_sid: sid::ADDRESS,
				dst_addr: addr::CALC,
				dst_sid: sid::ADDRESS,
				ack: 0,
				seq: 1,
				data: vec![0x64, 0x01, 0xFF, 0x00],
			};
			self.write(&assign.encode())?;
			self.c_seq = 1;
			self.c_last_rx = None;
			self.up = true;
			return Ok(Event::Other);
		}
		if p.dst_addr != addr::HOST {
			debug!("classic packet for {:04x} ignored", p.dst_addr);
			return Ok(Event::Other);
		}
		if self.c_last_rx == Some(p.seq) {
			debug!("duplicate classic packet seq {} acknowledged again", p.seq);
			let reply = self.c_last_reply.clone();
			self.write(&reply)?;
			return Ok(Event::Other);
		}
		let (reply, deliver) = if self.host_files && p.dst_sid == sid::FILE {
			(classic_reply(&p, sid::ACK, Peer::of(&p).client), true)
		} else if p.src_sid == sid::DISCONNECT {
			// The calculator closes one of its sessions: ACK to the client ID it names (§4.6).
			(classic_reply(&p, sid::ACK, be16(&p.data).unwrap_or(p.src_sid)), false)
		} else if p.dst_sid == sid::DISCONNECT {
			// A service answering our disconnect (seen from the echo service with NNSE, §5.8).
			(classic_reply(&p, sid::ACK, p.src_sid), false)
		} else if p.dst_sid < sid::FIRST_CLIENT {
			debug!("NACK for unsolicited packet to host service {:04x}", p.dst_sid);
			(classic_reply(&p, sid::NACK, p.src_sid), false)
		} else {
			(classic_reply(&p, sid::ACK, p.src_sid), true)
		};
		let bytes = reply.encode();
		self.write(&bytes)?;
		self.c_last_rx = Some(p.seq);
		self.c_last_reply = bytes;
		if deliver {
			self.route(p);
		}
		Ok(Event::Other)
	}

	/// Queue a packet for a client or the host's file service; drop it if it addresses another host service.
	fn route(&mut self, p: Packet) {
		let served = p.dst_sid >= sid::FIRST_CLIENT || (self.host_files && p.dst_sid == sid::FILE);
		if p.dst_addr != addr::HOST || !served {
			debug!(
				"unsolicited packet {:04x}:{:04x} -> {:04x}:{:04x} {} dropped",
				p.src_addr,
				p.src_sid,
				p.dst_addr,
				p.dst_sid,
				hex(&p.data)
			);
			return;
		}
		if self.inbox.len() >= INBOX_LIMIT {
			warn!("too many unclaimed packets; dropping the oldest");
			self.inbox.pop_front();
		}
		self.inbox.push_back(p);
	}
}

/// The calculator's end of a session it opened to a host service. Over NNSE its address is C801, not 6401 (§12.10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Peer {
	pub addr: u16,
	pub client: u16,
}

impl Peer {
	/// The session `p` belongs to; a disconnect names it in its data.
	pub fn of(p: &Packet) -> Peer {
		let client = if p.src_sid == sid::DISCONNECT {
			be16(&p.data).unwrap_or(p.src_sid)
		} else {
			p.src_sid
		};
		Peer {
			addr: p.src_addr,
			client,
		}
	}
}

/// Classic ACK (`kind` 00FF) or NACK (00D3) for `p`.
fn classic_reply(p: &Packet, kind: u16, dst_sid: u16) -> Packet {
	Packet {
		src_addr: addr::HOST,
		src_sid: if kind == sid::ACK && p.seq == 0 {
			sid::ACK_SEQ0
		} else {
			kind
		},
		dst_addr: p.src_addr,
		dst_sid,
		ack: ACK_FLAG,
		seq: p.seq,
		data: p.dst_sid.to_be_bytes().to_vec(),
	}
}

/// Classic sequence numbers run 1..=255 and skip 0 at the wrap (§4.3).
fn next_classic_seq(s: u8) -> u8 {
	if s == 255 { 1 } else { s + 1 }
}

fn be16(b: &[u8]) -> Option<u16> {
	Some(u16::from_be_bytes([*b.first()?, *b.get(1)?]))
}

/// `timeout` from now, capped at a day so that `Duration::MAX` ("wait forever") cannot overflow.
pub(crate) fn deadline(timeout: Duration) -> Instant {
	let now = Instant::now();
	now.checked_add(timeout)
		.unwrap_or_else(|| now + Duration::from_secs(86_400))
}

pub(crate) fn hex(b: &[u8]) -> String {
	let mut s = String::with_capacity(b.len() * 3);
	for (i, x) in b.iter().take(64).enumerate() {
		if i > 0 {
			s.push(' ');
		}
		s.push_str(&format!("{x:02x}"));
	}
	if b.len() > 64 {
		s.push_str(&format!(" ... ({} bytes)", b.len()));
	}
	s
}

#[cfg(test)]
mod tests {
	use super::*;
	use proptest::prelude::*;

	#[test]
	fn classic_seq_skips_zero() {
		assert_eq!(next_classic_seq(1), 2);
		assert_eq!(next_classic_seq(254), 255);
		assert_eq!(next_classic_seq(255), 1);
	}

	#[test]
	fn hex_is_bounded() {
		assert_eq!(hex(&[0, 0xAB]), "00 ab");
		assert!(hex(&[0; 100]).ends_with("(100 bytes)"));
	}

	/// Hands out queued transfers, records every write.
	struct Feed(VecDeque<Vec<u8>>, Vec<Vec<u8>>);

	impl Transport for Feed {
		fn family(&self) -> Family {
			Family::CxII
		}
		fn write(&mut self, data: &[u8], _: Duration) -> std::result::Result<(), TransportError> {
			self.1.push(data.to_vec());
			Ok(())
		}
		fn read(&mut self, buf: &mut [u8], _: Duration) -> std::result::Result<usize, TransportError> {
			let b = self.0.pop_front().ok_or(TransportError::Timeout)?;
			buf[..b.len()].copy_from_slice(&b);
			Ok(b.len())
		}
	}

	/// A calculator stream frame carrying `data` to client 8000.
	fn frame(seq: u16, opt: u8, data: &[u8]) -> Vec<u8> {
		let p = Packet {
			src_addr: addr::CALC,
			src_sid: sid::FILE,
			dst_addr: addr::HOST,
			dst_sid: 0x8000,
			ack: 0,
			seq: 0,
			data: data.to_vec(),
		};
		Frame {
			misc: 0,
			service: svc::NAVNET,
			src: nnse::addr::CALC,
			dst: nnse::addr::HOST,
			unknown: 0,
			opt,
			seq,
			payload: p.encode(),
		}
		.encode()
	}

	/// Deliver `transfers`, then return the data parts that reached client 8000, in order.
	fn delivered(transfers: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
		let mut link = Link::new(Feed(transfers.into(), Vec::new()), LinkConfig::default());
		let far = Instant::now() + Duration::from_secs(60);
		while link.pump(far).is_ok() {}
		link.inbox.into_iter().map(|p| p.data).collect()
	}

	/// The hardware case: a 576-byte screenshot frame padded with 0x97 (not 00), then an ACK. The ACK used to be
	/// dropped together with the stray byte.
	#[test]
	fn non_zero_padding_byte_keeps_the_next_frame() {
		let data = vec![0x97; 576 - 32];
		let mut first = frame(0x5DD6, OPT_ACK, &data);
		assert_eq!(first.len(), 576);
		first.push(0x97);
		let ack = Frame::decode(&frame(0x60, OPT_ACK, &[])).unwrap().0;
		let mut ack = Frame {
			service: svc::NAVNET | svc::ACK,
			opt: 0,
			payload: vec![],
			..ack
		};
		ack.seq = 0x60;
		let mut link = Link::new(
			Feed(vec![first, ack.encode()].into(), Vec::new()),
			LinkConfig::default(),
		);
		let far = Instant::now() + Duration::from_secs(60);
		assert_eq!(link.pump(far).unwrap(), Event::Other);
		assert_eq!(
			link.pump(far).unwrap(),
			Event::Ack {
				service: svc::NAVNET,
				seq: 0x60
			}
		);
		assert_eq!(link.inbox.len(), 1);
	}

	/// ADDRESS `03` from the handheld: answered with `83`, the request in flight is abandoned, its packets are
	/// dropped, and a frame number seen before the reset counts as new.
	#[test]
	fn node_reset_is_answered_and_abandons_the_request() {
		let mut payload = vec![0x03];
		payload.resize(65, 0);
		let reset = Frame {
			misc: 0,
			service: svc::ADDRESS,
			src: nnse::addr::BROADCAST,
			dst: nnse::addr::BROADCAST,
			unknown: 0,
			opt: 0,
			seq: 9,
			payload,
		};
		let transfers = vec![frame(5, OPT_ACK, b"a"), reset.encode(), frame(5, OPT_ACK, b"b")];
		let mut link = Link::new(Feed(transfers.into(), Vec::new()), LinkConfig::default());
		link.up = true;
		let far = Duration::from_secs(60);
		assert!(matches!(
			link.recv(sid::ECHO, 0x8000, far),
			Err(Error::Protocol(m)) if m.contains("abandoned")
		));
		assert!(link.inbox.is_empty() && link.up);
		let replies: Vec<Frame> = link
			.t
			.1
			.iter()
			.filter_map(|w| Frame::decode(w).ok())
			.map(|f| f.0)
			.collect();
		assert!(
			replies
				.iter()
				.any(|f| f.service == svc::ADDRESS && f.payload == [0x83] && f.opt == 0),
			"{replies:?}"
		);
		assert_eq!(link.recv(sid::FILE, 0x8000, far).unwrap().data, b"b");
	}

	#[test]
	fn stray_byte_transfer_before_a_frame() {
		// The padding byte alone in a transfer, then frames with and without the ACK flag (whose misread length is
		// over 256 and used to hold the frame back as incomplete).
		let got = delivered(vec![
			frame(1, 0, b"a"),
			vec![0x00],
			frame(2, OPT_ACK, b"bb"),
			vec![0x97],
			frame(3, 0, b"c"),
		]);
		assert_eq!(got, [b"a".to_vec(), b"bb".to_vec(), b"c".to_vec()]);
	}

	#[test]
	fn two_frames_in_one_transfer_and_split_frames() {
		let (f1, f2, f3) = (
			frame(1, 0, &[1; 36]),
			frame(2, OPT_ACK, b"x"),
			frame(3, OPT_ACK, &[3; 900]),
		);
		assert_eq!(f1.len(), 64);
		let mut both = f1.clone();
		both.extend_from_slice(&f2);
		let got = delivered(vec![both, f3[..10].to_vec(), f3[10..].to_vec()]);
		assert_eq!(got, [vec![1; 36], b"x".to_vec(), vec![3; 900]]);
	}

	proptest::proptest! {
		/// Frames of every size (many a multiple of 64, each followed by a padding byte of any value), stray
		/// single-byte transfers between them, and transfers split in two: every frame arrives, in order.
		#[test]
		fn every_frame_survives_padding_strays_and_splits(
			items in proptest::collection::vec(
				(
					prop_oneof![Just(36usize), Just(100), Just(544), Just(1440), Just(480), Just(992), 1usize..=1440],
					any::<u8>(),
					any::<bool>(),
					proptest::option::of(any::<u8>()),
					proptest::option::of(1usize..1400),
				),
				1..25,
			)
		) {
			let (transfers, expected) = padded_strayed_split(items);
			proptest::prop_assert_eq!(delivered(transfers), expected);
		}
	}

	type Item = (usize, u8, bool, Option<u8>, Option<usize>);

	/// The transfers for the property above: one frame of `len` bytes of `fill` per item, a padding byte after
	/// a frame whose length is a multiple of 64, a stray byte transfer before it, the frame split at `split`.
	fn padded_strayed_split(items: Vec<Item>) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
		let mut transfers = Vec::new();
		let mut expected = Vec::new();
		for (i, (len, fill, ack, stray, split)) in items.into_iter().enumerate() {
			let data = vec![fill; len];
			let mut t = frame(i as u16 + 100, if ack { OPT_ACK } else { 0 }, &data);
			if t.len().is_multiple_of(64) {
				t.push(fill ^ 0x5A);
			}
			if let Some(b) = stray {
				transfers.push(vec![b]);
			}
			match split {
				Some(at) if at < t.len() => {
					transfers.push(t[..at].to_vec());
					transfers.push(t[at..].to_vec());
				}
				_ => transfers.push(t),
			}
			expected.push(data);
		}
		(transfers, expected)
	}

	/// Leftover bytes in front of a frame of one repeated byte: a false frame starting in them passes the checksum
	/// (found by the property above).
	#[test]
	fn leftover_that_passes_the_checksum_keeps_the_frame() {
		for case in [
			(544, 255, true, Some(255), None),
			(992, 255, true, Some(255), Some(1)),
			(992, 255, true, Some(255), Some(259)),
		] {
			let (transfers, expected) = padded_strayed_split(vec![case]);
			assert_eq!(delivered(transfers), expected, "{case:?}");
		}
	}
}
