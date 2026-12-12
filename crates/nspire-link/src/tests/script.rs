//! A strict scripted transport and builders that write calculator-side scripts for both framings.

use std::collections::VecDeque;
use std::time::Duration;

use crate::Options;
use crate::link::hex;
use crate::nnse::{self, Frame, OPT_ACK};
use crate::packet::{ACK_FLAG, Packet, addr, sid};
use crate::transport::{Family, Transport, TransportError};

/// One scripted event. Reads return queued `In` steps in order and time out while the next step is a write;
/// writes must match the next `Out` step exactly.
#[derive(Debug)]
pub(crate) enum Step {
	In(Vec<u8>),
	InErr(TransportError),
	Out(Vec<u8>),
	OutAny,
	OutErr(TransportError),
	Reset(Result<(), TransportError>),
}

pub(crate) struct Script {
	family: Family,
	steps: VecDeque<Step>,
	pub writes: Vec<Vec<u8>>,
	/// Each pause: how many writes came before it, and how long it was. Scripts take no time.
	pub sleeps: Vec<(usize, Duration)>,
}

impl Script {
	pub fn new(family: Family, steps: Vec<Step>) -> Script {
		Script {
			family,
			steps: steps.into(),
			writes: Vec::new(),
			sleeps: Vec::new(),
		}
	}

	/// Every step was used.
	pub fn done(&self) {
		assert!(self.steps.is_empty(), "unused script steps: {:#?}", self.steps);
	}

	pub fn remaining(&self) -> usize {
		self.steps.len()
	}

	pub fn take_step(&mut self) -> Step {
		self.steps.pop_front().expect("a step")
	}
}

impl Transport for Script {
	fn family(&self) -> Family {
		self.family
	}

	fn write(&mut self, data: &[u8], _: Duration) -> Result<(), TransportError> {
		self.writes.push(data.to_vec());
		match self.steps.pop_front() {
			Some(Step::Out(want)) => {
				assert_eq!(hex_all(data), hex_all(&want), "write #{} differs", self.writes.len());
				Ok(())
			}
			Some(Step::OutAny) => Ok(()),
			Some(Step::OutErr(e)) => Err(e),
			other => panic!("unexpected write {} (next step {other:?})", hex(data)),
		}
	}

	fn read(&mut self, buf: &mut [u8], _: Duration) -> Result<usize, TransportError> {
		match self.steps.front() {
			Some(Step::In(_) | Step::InErr(_)) => {}
			_ => return Err(TransportError::Timeout),
		}
		match self.steps.pop_front() {
			Some(Step::In(b)) => {
				buf[..b.len()].copy_from_slice(&b);
				Ok(b.len())
			}
			Some(Step::InErr(e)) => Err(e),
			_ => Err(TransportError::Timeout),
		}
	}

	fn sleep(&mut self, d: Duration) {
		self.sleeps.push((self.writes.len(), d));
	}

	fn reset(&mut self) -> Result<(), TransportError> {
		match self.steps.pop_front() {
			Some(Step::Reset(r)) => r,
			other => panic!("unexpected reset (next step {other:?})"),
		}
	}
}

fn hex_all(b: &[u8]) -> String {
	b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

/// Options for scripted tests: no dialog screenshots, a fixed TIME reply.
pub(crate) fn opts() -> Options {
	Options {
		dismiss_dialogs: false,
		time: crate::TimeSource::Fixed(0x6AFC_D197),
		..Options::default()
	}
}

/// Builds calculator-side scripts. Implemented for both framings so device tests run on each.
pub(crate) trait Builder {
	fn family(&self) -> Family;
	/// The host sends `data` from `src_sid` to device service `dst_sid`; the calculator acknowledges it.
	fn host(&mut self, src_sid: u16, dst_sid: u16, data: &[u8]);
	/// The calculator sends `data` from `src_addr:src_sid` to host `dst_sid`; the host acknowledges it.
	fn calc(&mut self, src_addr: u16, src_sid: u16, dst_sid: u16, data: &[u8]);
	/// The host's reply to a calculator packet addressed to a host service (NACK on classic, ACK only on NNSE).
	fn calc_unsolicited(&mut self, src_addr: u16, src_sid: u16, dst_sid: u16, data: &[u8]);
	/// The full handshake.
	fn handshake(&mut self);
	/// The host resets the transport (it succeeds).
	fn reset(&mut self);
	fn into_script(self) -> Script;

	fn request(&mut self, client: u16, service: u16, data: &[u8]) {
		self.host(client, service, data);
	}
	fn reply(&mut self, service: u16, client: u16, data: &[u8]) {
		self.calc(addr::CALC, service, client, data);
	}
	fn close(&mut self, client: u16, service: u16) {
		self.host(sid::DISCONNECT, service, &client.to_be_bytes());
	}
	/// A whole session: requests and replies alternate as given, then the disconnect.
	fn session(&mut self, client: u16, service: u16, exchange: &[(&[u8], &[&[u8]])]) {
		for (req, replies) in exchange {
			self.request(client, service, req);
			for r in *replies {
				self.reply(service, client, r);
			}
		}
		self.close(client, service);
	}
}

fn navnet(src_addr: u16, src_sid: u16, dst_addr: u16, dst_sid: u16, data: &[u8]) -> Packet {
	Packet {
		src_addr,
		src_sid,
		dst_addr,
		dst_sid,
		ack: 0,
		seq: 0,
		data: data.to_vec(),
	}
}

/// NNSE scripts.
pub(crate) struct Nnse {
	pub steps: Vec<Step>,
	pub hseq: u16,
	pub cseq: u16,
}

impl Nnse {
	pub fn new() -> Nnse {
		Nnse {
			steps: Vec::new(),
			hseq: 0,
			cseq: 0x0542,
		}
	}

	pub fn with_handshake() -> Nnse {
		let mut b = Nnse::new();
		b.handshake();
		b
	}

	pub fn calc_frame(service: u8, opt: u8, seq: u16, payload: &[u8]) -> Vec<u8> {
		Frame {
			misc: 0,
			service,
			src: nnse::addr::CALC,
			dst: nnse::addr::HOST,
			unknown: 0,
			opt,
			seq,
			payload: payload.to_vec(),
		}
		.encode()
	}

	pub fn host_frame(service: u8, opt: u8, seq: u16, payload: &[u8]) -> Vec<u8> {
		Frame {
			misc: 0,
			service,
			src: nnse::addr::HOST,
			dst: nnse::addr::CALC,
			unknown: 0,
			opt,
			seq,
			payload: payload.to_vec(),
		}
		.encode()
	}

	/// ACK from the calculator for host frame `seq`.
	pub fn calc_ack(seq: u16, opt: u8) -> Vec<u8> {
		Self::calc_frame(nnse::svc::NAVNET | nnse::svc::ACK, opt, seq, &[])
	}

	/// ACK from the host for calculator frame `seq`.
	pub fn host_ack(seq: u16, opt: u8) -> Vec<u8> {
		Self::host_frame(nnse::svc::NAVNET | nnse::svc::ACK, opt, seq, &[])
	}

	/// The host's stream frame for a NavNet packet, without its ACK; returns its seq.
	pub fn host_noack(&mut self, src_sid: u16, dst_sid: u16, data: &[u8], opt: u8) -> u16 {
		let p = navnet(addr::HOST, src_sid, addr::CALC, dst_sid, data).encode();
		let seq = self.hseq;
		self.steps
			.push(Step::Out(Self::host_frame(nnse::svc::NAVNET, opt, seq, &p)));
		seq
	}

	/// The calculator's stream frame, without the host's ACK; returns its seq.
	pub fn calc_noack(&mut self, src_addr: u16, src_sid: u16, dst_sid: u16, data: &[u8], opt: u8) -> u16 {
		let p = navnet(src_addr, src_sid, addr::HOST, dst_sid, data).encode();
		let seq = self.cseq;
		self.steps
			.push(Step::In(Self::calc_frame(nnse::svc::NAVNET, opt, seq, &p)));
		seq
	}
}

impl Builder for Nnse {
	fn family(&self) -> Family {
		Family::CxII
	}

	fn host(&mut self, src_sid: u16, dst_sid: u16, data: &[u8]) {
		let seq = self.host_noack(src_sid, dst_sid, data, OPT_ACK);
		self.steps.push(Step::In(Self::calc_ack(seq, 0)));
		self.hseq += 1;
	}

	fn calc(&mut self, src_addr: u16, src_sid: u16, dst_sid: u16, data: &[u8]) {
		let seq = self.calc_noack(src_addr, src_sid, dst_sid, data, OPT_ACK);
		self.steps.push(Step::Out(Self::host_ack(seq, 0)));
		self.cseq += 1;
	}

	fn calc_unsolicited(&mut self, src_addr: u16, src_sid: u16, dst_sid: u16, data: &[u8]) {
		self.calc(src_addr, src_sid, dst_sid, data);
	}

	fn handshake(&mut self) {
		// §15.1 byte for byte.
		for fx in super::fixtures::section("15.1") {
			self.steps.push(if fx.inbound {
				Step::In(fx.bytes)
			} else {
				Step::Out(fx.bytes)
			});
		}
		self.hseq = 4;
		self.cseq = 0x0545;
	}

	fn reset(&mut self) {
		self.steps.push(Step::Reset(Ok(())));
	}

	fn into_script(self) -> Script {
		Script::new(Family::CxII, self.steps)
	}
}

/// Classic scripts.
pub(crate) struct Classic {
	pub steps: Vec<Step>,
	pub hseq: u8,
	pub cseq: u8,
}

fn next(s: u8) -> u8 {
	if s == 255 { 1 } else { s + 1 }
}

impl Classic {
	pub fn new() -> Classic {
		Classic {
			steps: Vec::new(),
			hseq: 1,
			cseq: 1,
		}
	}

	/// The handshake, then the OS-version query the device makes before its first operation on classic framing
	/// (record `01` on [`crate::device`]'s reserved client `FFFF`; OS 3.6 here, so no per-operation resets).
	pub fn with_handshake() -> Classic {
		let mut b = Classic::new();
		b.handshake();
		let mut r1 = vec![1u8; 41];
		r1[37..41].copy_from_slice(&[3, 60, 0, 99]);
		b.session(0xFFFF, sid::DEVICE_INFO, &[(&[1], &[&r1])]);
		b
	}

	pub fn packet(src_addr: u16, src_sid: u16, dst_addr: u16, dst_sid: u16, ack: u8, seq: u8, data: &[u8]) -> Vec<u8> {
		Packet {
			src_addr,
			src_sid,
			dst_addr,
			dst_sid,
			ack,
			seq,
			data: data.to_vec(),
		}
		.encode()
	}

	/// The host's ACK (00FF) of calculator packet `seq` that was sent from `src_sid` to `dst_sid`.
	pub fn host_ack(seq: u8, src_sid: u16, dst_sid: u16) -> Vec<u8> {
		let kind = if seq == 0 { sid::ACK_SEQ0 } else { sid::ACK };
		Self::packet(
			addr::HOST,
			kind,
			addr::CALC,
			src_sid,
			ACK_FLAG,
			seq,
			&dst_sid.to_be_bytes(),
		)
	}

	/// The calculator's ACK of host packet `seq` from `client` to `service`.
	pub fn calc_ack(seq: u8, client: u16, service: u16) -> Vec<u8> {
		Self::packet(
			addr::CALC,
			sid::ACK,
			addr::HOST,
			client,
			ACK_FLAG,
			seq,
			&service.to_be_bytes(),
		)
	}
}

impl Builder for Classic {
	fn family(&self) -> Family {
		Family::Classic
	}

	fn host(&mut self, src_sid: u16, dst_sid: u16, data: &[u8]) {
		let seq = self.hseq;
		self.steps.push(Step::Out(Self::packet(
			addr::HOST,
			src_sid,
			addr::CALC,
			dst_sid,
			0,
			seq,
			data,
		)));
		// A disconnect is acknowledged to the client ID it carries (§4.5).
		let acked = if src_sid == sid::DISCONNECT {
			u16::from_be_bytes([data[0], data[1]])
		} else {
			src_sid
		};
		self.steps.push(Step::In(Self::calc_ack(seq, acked, dst_sid)));
		self.hseq = next(seq);
	}

	fn calc(&mut self, src_addr: u16, src_sid: u16, dst_sid: u16, data: &[u8]) {
		let seq = self.cseq;
		self.steps.push(Step::In(Self::packet(
			src_addr,
			src_sid,
			addr::HOST,
			dst_sid,
			0,
			seq,
			data,
		)));
		self.steps.push(Step::Out(Self::host_ack(seq, src_sid, dst_sid)));
		self.cseq = next(seq);
	}

	fn calc_unsolicited(&mut self, src_addr: u16, src_sid: u16, dst_sid: u16, data: &[u8]) {
		let seq = self.cseq;
		self.steps.push(Step::In(Self::packet(
			src_addr,
			src_sid,
			addr::HOST,
			dst_sid,
			0,
			seq,
			data,
		)));
		let reply = if src_sid == sid::DISCONNECT {
			let client = u16::from_be_bytes([data[0], data[1]]);
			Self::packet(
				addr::HOST,
				sid::ACK,
				addr::CALC,
				client,
				ACK_FLAG,
				seq,
				&dst_sid.to_be_bytes(),
			)
		} else {
			Self::packet(
				addr::HOST,
				sid::NACK,
				addr::CALC,
				src_sid,
				ACK_FLAG,
				seq,
				&dst_sid.to_be_bytes(),
			)
		};
		self.steps.push(Step::Out(reply));
		self.cseq = next(seq);
	}

	fn handshake(&mut self) {
		// §15.6: address request, assignment.
		let f = super::fixtures::section("15.6");
		self.steps.push(Step::In(f[0].bytes.clone()));
		self.steps.push(Step::Out(f[1].bytes.clone()));
		self.hseq = 1;
		self.cseq = 1;
	}

	fn reset(&mut self) {
		self.steps.push(Step::Reset(Ok(())));
	}

	fn into_script(self) -> Script {
		Script::new(Family::Classic, self.steps)
	}
}
