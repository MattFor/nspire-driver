//! Classic framing, device side (protocol.md §4, especially §4.9): one NavNet packet per transfer, address
//! request and assignment, 8-bit sequence numbers 1-255, stop-and-wait with ACK/NACK, no retransmission.

use std::time::Duration;

use crate::codec::{DecodeError, NavPacket};
use crate::device::{Awaiting, Device, InKind, Link, LinkState, OutKind, Timer};
use crate::fault::Phase;
use crate::profile::Login;
use crate::services::device_service_exists;

pub(crate) const SID_ADDRESS: u16 = 0x4003;
pub(crate) const SID_ACK: u16 = 0x00FF;
pub(crate) const SID_ACK0: u16 = 0x00FE;
pub(crate) const SID_NACK: u16 = 0x00D3;
pub(crate) const SID_DISCONNECT: u16 = 0x40DE;
pub(crate) const SID_LOGIN: u16 = 0x4050;

/// Per-reset state of the classic link.
#[derive(Clone, Debug, Default)]
pub(crate) struct ClassicLink {
	/// The address the host assigned.
	pub(crate) address: Option<u16>,
	/// The device's next sequence number (1-255).
	pub(crate) next_seq: u8,
}

impl ClassicLink {
	pub(crate) fn state(&self) -> LinkState {
		if self.address.is_some() {
			LinkState::Up
		} else {
			LinkState::WaitingForAddress
		}
	}
}

impl Device {
	pub(crate) fn classic_start(&mut self) {
		let now = self.now;
		self.schedule(now + Duration::from_millis(500), Timer::ClassicAddrRequest);
		if self.profile.quirks.login != Login::None {
			self.schedule(now + Duration::from_secs(3), Timer::Login);
		}
	}

	fn classic(&mut self) -> Option<&mut ClassicLink> {
		match &mut self.link {
			Link::Classic(c) => Some(c),
			Link::Nnse(_) => None,
		}
	}

	pub(crate) fn classic_timer(&mut self, timer: Timer) {
		let now = self.now;
		let assigned = self.classic().and_then(|c| c.address).is_some();
		match timer {
			Timer::ClassicAddrRequest if !assigned => {
				let request = NavPacket {
					src_addr: 0,
					src_sid: SID_ADDRESS,
					dst_addr: 0,
					dst_sid: SID_ADDRESS,
					ack: 0,
					seq: 1,
					data: vec![0x0F, 0xEC],
				};
				self.push_in(request.encode(), Duration::ZERO, InKind::Plain, false);
				self.schedule(now + Duration::from_secs(5), Timer::ClassicAddrRequest);
			}
			Timer::Login if !assigned => self.schedule(now + Duration::from_secs(1), Timer::Login),
			Timer::Login => {
				let client = self.next_device_client();
				self.send_nav(client, SID_LOGIN, vec![0x02, 0, 0, 0, 0, 0], Duration::ZERO);
				if self.profile.quirks.login == Login::RequestThenDisconnect {
					self.send_nav(
						SID_DISCONNECT,
						SID_LOGIN,
						client.to_be_bytes().to_vec(),
						Duration::from_millis(5),
					);
				}
			}
			_ => {}
		}
	}

	pub(crate) fn classic_send(&mut self, kind: OutKind, delay: Duration, disconnect_after: bool) {
		let OutKind::Nav {
			src_addr,
			src_sid,
			dst_addr,
			dst_sid,
			data,
		} = kind
		else {
			return;
		};
		let Some(link) = self.classic() else { return };
		let seq = link.next_seq.max(1);
		link.next_seq = if seq == 255 { 1 } else { seq + 1 };
		let packet = NavPacket {
			src_addr,
			src_sid,
			dst_addr,
			dst_sid,
			ack: 0,
			seq,
			data,
		};
		self.awaiting = Some(Awaiting {
			seq: u16::from(seq),
			frame: None,
		});
		self.push_in(
			packet.encode(),
			delay,
			InKind::Awaited(u16::from(seq)),
			disconnect_after,
		);
	}

	fn classic_ack(&mut self, to: &NavPacket, src_sid: u16) {
		let dst_sid = if to.src_sid == SID_DISCONNECT && to.data.len() >= 2 {
			// A disconnect is ACKed to the client ID it closes (§4.4).
			u16::from_be_bytes([to.data[0], to.data[1]])
		} else {
			to.src_sid
		};
		let ack = NavPacket {
			src_addr: self.nav_addr,
			src_sid,
			dst_addr: to.src_addr,
			dst_sid: if src_sid == SID_NACK { to.src_sid } else { dst_sid },
			ack: 0x0A,
			seq: to.seq,
			data: to.dst_sid.to_be_bytes().to_vec(),
		};
		self.push_ack(ack.encode());
	}

	pub(crate) fn classic_rx(&mut self, t: &[u8]) {
		let (p, total, big) = match NavPacket::decode(t) {
			Ok(x) => x,
			Err(DecodeError::BadDataSum) => return self.classic_damaged(t),
			Err(_) => return,
		};
		// One packet per transfer; one trailing padding byte is tolerated, anything else is a merged transfer.
		if t.len() != total && t.len() != total + 1 {
			return;
		}
		if big && p.data.len() > self.profile.max_navnet_data() {
			return;
		}
		let Some(link) = self.classic() else { return };
		let Some(addr) = link.address else {
			if p.src_sid == SID_ADDRESS && p.dst_sid == SID_ADDRESS && p.data.len() >= 2 {
				if self.hit(Phase::Handshake) {
					return;
				}
				let addr = u16::from_be_bytes([p.data[0], p.data[1]]);
				if let Some(link) = self.classic() {
					link.address = Some(addr);
					link.next_seq = 1;
				}
				self.nav_addr = addr;
			}
			return;
		};
		if p.dst_addr != addr {
			return;
		}
		if p.ack == 0x0A {
			// The host's ACK or NACK of our packet; a NACK (host has no such service) also ends the wait.
			if self.awaiting.as_ref().is_some_and(|a| a.seq == u16::from(p.seq)) {
				self.awaiting = None;
				self.pump();
			}
			return;
		}
		if p.dst_sid == SID_ADDRESS || p.seq == 0 {
			return;
		}
		if p.src_sid != SID_DISCONNECT && self.dead_clients.contains(&p.src_sid) {
			return;
		}
		if !device_service_exists(p.dst_sid) && !self.answers_host_put(&p) {
			self.classic_ack(&p, SID_NACK);
			return;
		}
		if !self.withhold_ack() {
			self.classic_ack(&p, if p.seq == 0 { SID_ACK0 } else { SID_ACK });
		}
		self.navnet_in(p);
	}

	/// A genuine classic handheld acknowledges reception, not validity (§3.3): ACK a packet whose header is
	/// sound but whose data checksum is wrong, and drop it.
	fn classic_damaged(&mut self, t: &[u8]) {
		if !self.profile.is_genuine_classic() {
			return;
		}
		let Some(addr) = self.classic().and_then(|c| c.address) else {
			return;
		};
		let be16 = |i: usize| u16::from_be_bytes([t[i], t[i + 1]]);
		let p = NavPacket {
			src_addr: be16(2),
			src_sid: be16(4),
			dst_addr: be16(6),
			dst_sid: be16(8),
			ack: t[13],
			seq: t[14],
			data: Vec::new(),
		};
		if p.dst_addr == addr && p.ack != 0x0A && p.seq != 0 && device_service_exists(p.dst_sid) {
			self.classic_ack(&p, SID_ACK);
		}
	}
}
