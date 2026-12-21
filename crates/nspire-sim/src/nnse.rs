//! NNSE framing, device side (protocol.md §5): the device-driven handshake, 16-bit sequence numbers that
//! never restart, ACKs, retransmission every 1.23 s, duplicate and stale-frame detection, NNSE echo.

use std::time::Duration;

use crate::codec::{NNSE_ACK_FLAG, NNSE_OPT_ACK, NNSE_OPT_RETRANSMIT, NavPacket, NnseFrame};
use crate::device::{Awaiting, Device, InKind, Link, LinkState, OutKind, Timer};
use crate::fault::Phase;

const ADDR_HOST: u8 = 0xFE;
const ADDR_CALC: u8 = 0x01;
const ADDR_BROADCAST: u8 = 0xFF;
const SVC_ADDRESS: u8 = 0x01;
const SVC_TIME: u8 = 0x02;
const SVC_ECHO: u8 = 0x03;
const SVC_NAVNET: u8 = 0x04;
const SVC_CTRL: u8 = 0x08;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum NnseState {
	#[default]
	WaitAddr,
	WaitSvc8,
	WaitTime,
	Up,
	Stale,
}

/// Per-reset state of the NNSE link. The device's own sequence counter lives in [`Device`] because it
/// survives resets.
#[derive(Clone, Debug, Default)]
pub(crate) struct NnseLink {
	pub(crate) state: NnseState,
	/// Last host sequence number accepted from a frame that asked for an ACK.
	pub(crate) last_host_seq: Option<u16>,
	/// Seconds since 1970 from the host's TIME reply.
	pub(crate) host_time: Option<u32>,
	/// The time zone in the same reply: seconds west of UTC and the daylight-saving flag.
	pub(crate) host_zone: Option<(i32, u32)>,
}

impl NnseLink {
	pub(crate) fn state(&self) -> LinkState {
		match self.state {
			NnseState::WaitAddr => LinkState::WaitingForAddress,
			NnseState::WaitSvc8 | NnseState::WaitTime => LinkState::Handshake,
			NnseState::Up => LinkState::Up,
			NnseState::Stale => LinkState::Stale,
		}
	}

	/// Another host process opened the device without a reset (§2.8).
	pub(crate) fn go_stale(&mut self) {
		if self.state != NnseState::WaitAddr {
			self.state = NnseState::Stale;
		}
	}
}

impl Device {
	fn nnse(&mut self) -> Option<&mut NnseLink> {
		match &mut self.link {
			Link::Nnse(n) => Some(n),
			Link::Classic(_) => None,
		}
	}

	/// A device frame with the next sequence number.
	fn nnse_frame(&mut self, service: u8, opt: u8, payload: Vec<u8>) -> NnseFrame {
		let seq = self.nnse_seq;
		self.nnse_seq = seq.wrapping_add(1);
		NnseFrame {
			misc: 0,
			service,
			src: ADDR_CALC,
			dst: ADDR_HOST,
			unknown: 0,
			opt,
			seq,
			payload,
		}
	}

	/// ADDRESS request `op` (`00` address, `03` node reset) with this handheld's client ID.
	fn addr_request(&mut self, op: u8) {
		let mut payload = vec![op, 0, 0, 0, 0x02, 0, 0, 0, 0, 0, 0];
		payload.extend_from_slice(self.profile.device_id.as_bytes());
		payload.resize(1 + 63, 0);
		payload.push(0x11);
		let mut f = self.nnse_frame(SVC_ADDRESS, 0, payload);
		f.src = ADDR_BROADCAST;
		f.dst = ADDR_BROADCAST;
		self.push_in(f.encode(), Duration::ZERO, InKind::Plain, false);
	}

	/// Right after a reset: the ADDR request, repeated every ~15 s while unanswered (§2.7).
	pub(crate) fn nnse_start(&mut self) {
		self.addr_request(0x00);
		let at = self.now + Duration::from_secs(15);
		self.schedule(at, Timer::NnseAddrRepeat);
	}

	pub(crate) fn nnse_node_reset(&mut self) {
		if self.nnse().is_some() {
			self.addr_request(0x03);
		}
	}

	pub(crate) fn nnse_addr_repeat(&mut self) {
		if self.nnse().is_some_and(|n| n.state == NnseState::WaitAddr) {
			self.nnse_start();
		}
	}

	pub(crate) fn nnse_send(&mut self, kind: OutKind, delay: Duration, disconnect_after: bool) {
		let (service, payload) = match kind {
			OutKind::Nav {
				src_addr,
				src_sid,
				dst_addr,
				dst_sid,
				data,
			} => {
				let p = NavPacket {
					src_addr,
					src_sid,
					dst_addr,
					dst_sid,
					ack: 0,
					seq: 0,
					data,
				};
				(SVC_NAVNET, p.encode())
			}
			OutKind::Control { service, payload } => (service, payload),
		};
		let f = self.nnse_frame(service, NNSE_OPT_ACK, payload);
		self.push_in(f.encode(), delay, InKind::Awaited(f.seq), disconnect_after);
		self.awaiting = Some(Awaiting {
			seq: f.seq,
			frame: Some(f),
		});
	}

	/// No ACK 1.23 s after the host read our frame: send it again with the retransmission bit (§5.5).
	pub(crate) fn retransmit(&mut self, seq: u16) {
		let Some(Awaiting { seq: s, frame: Some(f) }) = &mut self.awaiting else {
			return;
		};
		if *s != seq {
			return;
		}
		f.opt |= NNSE_OPT_RETRANSMIT;
		let bytes = f.encode();
		self.push_in(bytes, Duration::ZERO, InKind::Awaited(seq), false);
	}

	fn nnse_ack(&mut self, to: &NnseFrame) {
		let ack = NnseFrame {
			misc: to.misc,
			service: to.service | NNSE_ACK_FLAG,
			src: to.dst,
			dst: to.src,
			unknown: to.unknown,
			opt: to.opt & !NNSE_OPT_ACK,
			seq: to.seq,
			payload: Vec::new(),
		};
		self.push_ack(ack.encode());
	}

	pub(crate) fn nnse_rx(&mut self, t: &[u8]) {
		let Ok(f) = NnseFrame::decode(t) else { return };
		// One frame per transfer, optionally followed by one padding byte (§2.6).
		if t.len() != f.len() && t.len() != f.len() + 1 {
			return;
		}
		if f.dst != ADDR_CALC && f.dst != ADDR_BROADCAST {
			return;
		}
		if f.service & NNSE_ACK_FLAG != 0 {
			let ours = self.awaiting.as_ref().is_some_and(|a| {
				a.seq == f.seq
					&& a.frame
						.as_ref()
						.is_some_and(|x| x.service == f.service & !NNSE_ACK_FLAG)
			});
			if ours {
				self.awaiting = None;
				self.pump();
			}
			return;
		}
		let Some(link) = self.nnse() else { return };
		if link.state == NnseState::WaitAddr {
			if f.service == SVC_ADDRESS && f.payload.first() == Some(&0x80) {
				if self.hit(Phase::Handshake) {
					return;
				}
				if let Some(link) = self.nnse() {
					link.state = NnseState::WaitSvc8;
				}
				self.enqueue(
					OutKind::Control {
						service: SVC_CTRL,
						payload: vec![0x01],
					},
					Duration::from_millis(5),
				);
			}
			return;
		}
		let (state, last) = (link.state, link.last_host_seq);
		// The link is up only once the TIME reply arrived (§5.6): earlier stream frames are neither ACKed nor
		// processed. [inferred: the real unit was never sent one that early]
		if f.service == SVC_NAVNET && matches!(state, NnseState::WaitSvc8 | NnseState::WaitTime) {
			return;
		}
		let wants_ack = f.opt & NNSE_OPT_ACK != 0;
		if wants_ack {
			match last {
				Some(last) if last == f.seq => {
					// Already processed: its ACK was lost or withheld. ACK again, do not process twice.
					if !self.withhold_ack() {
						self.nnse_ack(&f);
					}
					return;
				}
				// A sequence number behind the last one: neither ACKed nor answered (§5.5).
				Some(last) if (f.seq.wrapping_sub(last) as i16) < 0 => return,
				_ => link.last_host_seq = Some(f.seq),
			}
		}
		if f.service == SVC_ECHO {
			if f.payload.first() == Some(&0x00) {
				// The echo reply goes out before the ACK of the request (§5.4).
				let reply = self.nnse_frame(SVC_ECHO, 0, vec![0x80]);
				self.push_in(reply.encode(), Duration::ZERO, InKind::Plain, false);
			}
			if wants_ack && !self.withhold_ack() {
				self.nnse_ack(&f);
			}
			return;
		}
		if wants_ack && !self.withhold_ack() {
			self.nnse_ack(&f);
		}
		match f.service {
			SVC_ADDRESS if f.payload == [0x83] => self.node_resets += 1,
			SVC_TIME if f.payload.first() == Some(&0x80) && f.payload.len() >= 5 => {
				let p = &f.payload;
				if let Some(link) = self.nnse() {
					link.host_time = Some(u32::from_be_bytes([p[1], p[2], p[3], p[4]]));
					link.host_zone = match p[..] {
						[_, _, _, _, _, _, _, _, _, a, b, c, d, e, f, g, h] => {
							Some((i32::from_be_bytes([a, b, c, d]), u32::from_be_bytes([e, f, g, h])))
						}
						_ => None,
					};
					if link.state == NnseState::WaitTime {
						link.state = NnseState::Up;
					}
				}
			}
			SVC_CTRL if f.payload.first() == Some(&0x81) && state == NnseState::WaitSvc8 => {
				if let Some(link) = self.nnse() {
					link.state = NnseState::WaitTime;
				}
				let time = self.nnse_frame(SVC_TIME, 0, vec![0x00]);
				self.push_in(time.encode(), Duration::from_millis(15), InKind::Plain, false);
			}
			SVC_NAVNET if state != NnseState::Stale => {
				if let Ok((p, used, _)) = NavPacket::decode(&f.payload)
					&& used == f.payload.len()
				{
					self.nnse_navnet(p);
				}
			}
			_ => {}
		}
	}

	/// A NavNet packet over NNSE: no NavNet ACKs, silence for unknown services (§5.8).
	fn nnse_navnet(&mut self, p: NavPacket) {
		if p.src_sid == 0x4003 && p.dst_sid == 0x4003 {
			if p.data.len() >= 2 {
				self.nav_addr = u16::from_be_bytes([p.data[0], p.data[1]]);
			}
			return;
		}
		if p.dst_addr != self.nav_addr && !self.answers_host_put(&p) {
			return;
		}
		if p.src_sid != 0x40DE && self.dead_clients.contains(&p.src_sid) {
			return;
		}
		self.navnet_in(p);
	}
}
