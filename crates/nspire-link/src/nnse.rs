//! NNSE frames (protocol.md §5.1-5.2): the CX II's 12-byte transport header and its Internet checksum.

use crate::packet::DecodeError;

/// Header length.
pub(crate) const HEADER_LEN: usize = 12;
/// Largest frame (12 + 16 + 4 + 1440).
pub(crate) const MAX_FRAME: usize = 1472;

/// NNSE services (§5.4).
pub(crate) mod svc {
	/// Address request (calculator) and reply (host).
	pub const ADDRESS: u8 = 0x01;
	/// Time request (calculator) and reply (host).
	pub const TIME: u8 = 0x02;
	/// One NavNet packet.
	pub const NAVNET: u8 = 0x04;
	/// The calculator's service 8 request during the handshake.
	pub const CONTROL: u8 = 0x08;
	/// Bit 7 of `service`: this frame is an ACK.
	pub const ACK: u8 = 0x80;
}

/// NNSE addresses (§5.3).
pub(crate) mod addr {
	/// Broadcast / unassigned.
	pub const BROADCAST: u8 = 0xFF;
	/// The host.
	pub const HOST: u8 = 0xFE;
	/// The calculator.
	pub const CALC: u8 = 0x01;
}

/// `opt` bit 0: ACK requested.
pub(crate) const OPT_ACK: u8 = 0x01;
/// `opt` bit 3: retransmission.
pub(crate) const OPT_RETRANSMIT: u8 = 0x08;

/// One NNSE frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Frame {
	pub misc: u8,
	pub service: u8,
	pub src: u8,
	pub dst: u8,
	pub unknown: u8,
	pub opt: u8,
	pub seq: u16,
	pub payload: Vec<u8>,
}

/// RFC 1071 sum, folded until no carry is left (one fold is not enough).
fn folded_sum(bytes: &[u8]) -> u16 {
	let mut acc: u32 = 0;
	let (words, rest) = bytes.as_chunks::<2>();
	for w in words {
		acc += u32::from(u16::from_be_bytes(*w));
	}
	if let [last] = rest {
		acc += u32::from(*last) << 8;
	}
	while acc >> 16 != 0 {
		acc = (acc & 0xFFFF) + (acc >> 16);
	}
	acc as u16
}

impl Frame {
	/// Encode with length and checksum filled in. The caller keeps the payload at most 1460 bytes.
	pub fn encode(&self) -> Vec<u8> {
		debug_assert!(self.payload.len() <= MAX_FRAME - HEADER_LEN);
		let len = (HEADER_LEN + self.payload.len()) as u16;
		let mut out = Vec::with_capacity(usize::from(len));
		out.extend_from_slice(&[self.misc, self.service, self.src, self.dst, self.unknown, self.opt]);
		out.extend_from_slice(&len.to_be_bytes());
		out.extend_from_slice(&self.seq.to_be_bytes());
		out.extend_from_slice(&[0, 0]);
		out.extend_from_slice(&self.payload);
		let sum = !folded_sum(&out);
		out[10..12].copy_from_slice(&sum.to_be_bytes());
		out
	}

	/// Decode one frame from the start of `buf`; returns it and its length. Bytes after the frame (the
	/// calculator's padding byte, §2.6) are not looked at.
	pub fn decode(buf: &[u8]) -> Result<(Frame, usize), DecodeError> {
		if buf.len() < 8 {
			return Err(DecodeError::Incomplete);
		}
		let len = usize::from(u16::from_be_bytes([buf[6], buf[7]]));
		if !(HEADER_LEN..=MAX_FRAME).contains(&len) {
			return Err(DecodeError::Invalid("frame length out of range"));
		}
		let Some(bytes) = buf.get(..len) else {
			return Err(DecodeError::Incomplete);
		};
		if folded_sum(bytes) != 0xFFFF {
			return Err(DecodeError::Invalid("bad checksum"));
		}
		let frame = Frame {
			misc: bytes[0],
			service: bytes[1],
			src: bytes[2],
			dst: bytes[3],
			unknown: bytes[4],
			opt: bytes[5],
			seq: u16::from_be_bytes([bytes[8], bytes[9]]),
			payload: bytes[HEADER_LEN..].to_vec(),
		};
		Ok((frame, len))
	}

	/// The ACK for this frame (§5.5).
	pub fn ack(&self) -> Frame {
		Frame {
			misc: self.misc,
			service: self.service | svc::ACK,
			src: self.dst,
			dst: self.src,
			unknown: self.unknown,
			opt: self.opt & !OPT_ACK,
			seq: self.seq,
			payload: Vec::new(),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use proptest::prelude::*;

	#[test]
	fn address_reply_worked_example() {
		// §5.2 worked example.
		let f = Frame {
			misc: 0,
			service: svc::ADDRESS,
			src: addr::HOST,
			dst: addr::CALC,
			unknown: 0,
			opt: 0,
			seq: 0,
			payload: vec![0x80],
		};
		let bytes = [
			0x00, 0x01, 0xFE, 0x01, 0x00, 0x00, 0x00, 0x0D, 0x00, 0x00, 0x81, 0xEF, 0x80,
		];
		assert_eq!(f.encode(), bytes);
		assert_eq!(Frame::decode(&bytes), Ok((f, 13)));
	}

	#[test]
	fn fold_needs_more_than_one_pass() {
		// 0xFFFF words overflow twice into the carry.
		let words = [0xFFu8; 64];
		let s = folded_sum(&words);
		assert_eq!(s, 0xFFFF);
	}

	#[test]
	fn ack_of_retransmission_keeps_bit_3() {
		let f = Frame {
			misc: 0,
			service: svc::NAVNET,
			src: addr::CALC,
			dst: addr::HOST,
			unknown: 0,
			opt: OPT_ACK | OPT_RETRANSMIT,
			seq: 0x0545,
			payload: vec![1, 2, 3],
		};
		let a = f.ack();
		assert_eq!(a.service, 0x84);
		assert_eq!(a.opt, 0x08);
		assert_eq!((a.src, a.dst, a.seq), (addr::HOST, addr::CALC, 0x0545));
		assert_eq!(a.encode().len(), 12);
	}

	#[test]
	fn rejects_damage_and_lengths() {
		let f = Frame {
			misc: 0,
			service: 4,
			src: 1,
			dst: 0xFE,
			unknown: 0,
			opt: 1,
			seq: 7,
			payload: vec![9; 20],
		};
		let good = f.encode();
		for i in 0..good.len() {
			for bit in 0..8 {
				let mut bad = good.clone();
				bad[i] ^= 1 << bit;
				// A flip in the length field may make the frame look longer (incomplete) or invalid; never valid.
				assert!(Frame::decode(&bad).is_err(), "flip {i}:{bit} accepted");
			}
		}
		assert_eq!(Frame::decode(&good[..good.len() - 1]), Err(DecodeError::Incomplete));
		let mut short = good.clone();
		short[6..8].copy_from_slice(&11u16.to_be_bytes());
		assert!(matches!(Frame::decode(&short), Err(DecodeError::Invalid(_))));
		let mut long = good;
		long[6..8].copy_from_slice(&1473u16.to_be_bytes());
		assert!(matches!(Frame::decode(&long), Err(DecodeError::Invalid(_))));
	}

	proptest! {
		#[test]
		fn round_trip(misc: u8, service: u8, src: u8, dst: u8, unknown: u8, opt: u8, seq: u16,
			payload in proptest::collection::vec(any::<u8>(), 0..=1460), pad in proptest::option::of(any::<u8>())) {
			let f = Frame { misc, service, src, dst, unknown, opt, seq, payload };
			let mut e = f.encode();
			let len = e.len();
			if let Some(p) = pad {
				e.push(p);
			}
			prop_assert_eq!(Frame::decode(&e), Ok((f, len)));
		}

		#[test]
		fn decode_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..1600)) {
			let _ = Frame::decode(&bytes);
		}
	}
}
