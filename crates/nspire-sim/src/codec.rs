//! Wire codecs: NavNet packets (protocol.md §3) and NNSE frames (§5), implemented independently of the
//! `nspire` crate so the two cross-check each other. Public so tests can craft or inspect raw traffic.

/// NavNet magic, the first two bytes of every packet.
pub const NAV_MAGIC: [u8; 2] = [0x54, 0xFD];
/// NavNet header length.
pub const NAV_HEADER_LEN: usize = 16;
/// Largest data part of a plain NavNet packet.
pub const NAV_MAX_PLAIN: usize = 254;
/// Largest data part of a big NavNet packet.
pub const NAV_MAX_BIG: usize = 1440;
/// NNSE header length.
pub const NNSE_HEADER_LEN: usize = 12;
/// Largest NNSE frame.
pub const NNSE_MAX_FRAME: usize = NNSE_HEADER_LEN + NAV_HEADER_LEN + 4 + NAV_MAX_BIG;

/// NNSE `service` bit marking an acknowledgement.
pub const NNSE_ACK_FLAG: u8 = 0x80;
/// NNSE `opt` bit: the receiver must acknowledge.
pub const NNSE_OPT_ACK: u8 = 0x01;
/// NNSE `opt` bit: retransmission.
pub const NNSE_OPT_RETRANSMIT: u8 = 0x08;

/// Why a byte string is not a valid packet or frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecodeError {
	/// Fewer bytes than the header or the announced length.
	Truncated,
	/// NavNet magic is not `54 FD`.
	BadMagic,
	/// NavNet header checksum mismatch.
	BadHeaderSum,
	/// NavNet data checksum mismatch.
	BadDataSum,
	/// Big-packet length outside 255..=1440, or NNSE length outside 12..=1472.
	BadLength,
	/// NNSE checksum mismatch.
	BadChecksum,
}

/// NavNet data checksum (§3.3).
pub fn navnet_data_sum(data: &[u8]) -> u16 {
	let mut c: u16 = 0;
	for &b in data {
		let t = (c << 12) ^ (c << 8);
		c = ((u16::from(b) << 8) | (c >> 8)) ^ t ^ (t >> 5) ^ (t >> 12);
	}
	c
}

/// NavNet header checksum: low byte of the sum of header bytes 0-14.
pub fn navnet_header_sum(header: &[u8]) -> u8 {
	header.iter().take(15).fold(0u8, |acc, &b| acc.wrapping_add(b))
}

/// Internet checksum (RFC 1071) as NNSE uses it (§5.2): the checksum field must already be zero.
pub fn nnse_checksum(frame: &[u8]) -> u16 {
	let mut acc: u32 = 0;
	for pair in frame.chunks(2) {
		let word = u16::from_be_bytes([pair[0], pair.get(1).copied().unwrap_or(0)]);
		acc += u32::from(word);
	}
	while acc >> 16 != 0 {
		acc = (acc & 0xFFFF) + (acc >> 16);
	}
	// The fold above leaves at most 16 bits.
	!(acc as u16)
}

/// One NavNet packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavPacket {
	/// Source address (`0x6400` host, `0x6401` handheld).
	pub src_addr: u16,
	/// Source service ID.
	pub src_sid: u16,
	/// Destination address.
	pub dst_addr: u16,
	/// Destination service ID.
	pub dst_sid: u16,
	/// `0x0A` for classic ACK/NACK packets, `0x00` otherwise.
	pub ack: u8,
	/// Classic sequence number; `0` under NNSE.
	pub seq: u8,
	/// Data part (without the big-packet length prefix).
	pub data: Vec<u8>,
}

impl NavPacket {
	/// Encode, choosing the big form for 255 bytes of data and more. Data longer than 1440 bytes is a caller
	/// bug and is truncated.
	pub fn encode(&self) -> Vec<u8> {
		let data = &self.data[..self.data.len().min(NAV_MAX_BIG)];
		let big = data.len() > NAV_MAX_PLAIN;
		let mut body = Vec::with_capacity(data.len() + 4);
		if big {
			body.extend_from_slice(&(data.len() as u32).to_be_bytes());
		}
		body.extend_from_slice(data);
		let mut out = Vec::with_capacity(NAV_HEADER_LEN + body.len());
		out.extend_from_slice(&NAV_MAGIC);
		out.extend_from_slice(&self.src_addr.to_be_bytes());
		out.extend_from_slice(&self.src_sid.to_be_bytes());
		out.extend_from_slice(&self.dst_addr.to_be_bytes());
		out.extend_from_slice(&self.dst_sid.to_be_bytes());
		out.extend_from_slice(&navnet_data_sum(&body).to_be_bytes());
		out.push(if big { 0xFF } else { data.len() as u8 });
		out.push(self.ack);
		out.push(self.seq);
		out.push(navnet_header_sum(&out));
		out.extend_from_slice(&body);
		out
	}

	/// Decode one packet from the start of `bytes`. Returns the packet, its encoded length and whether it
	/// used the big form. Trailing bytes are left to the caller.
	pub fn decode(bytes: &[u8]) -> Result<(NavPacket, usize, bool), DecodeError> {
		if bytes.len() < NAV_HEADER_LEN {
			return Err(DecodeError::Truncated);
		}
		if bytes[0..2] != NAV_MAGIC {
			return Err(DecodeError::BadMagic);
		}
		if navnet_header_sum(bytes) != bytes[15] {
			return Err(DecodeError::BadHeaderSum);
		}
		let be16 = |i: usize| u16::from_be_bytes([bytes[i], bytes[i + 1]]);
		let (big, body_len, data_start) = if bytes[12] == 0xFF {
			let Some(len) = bytes.get(16..20) else {
				return Err(DecodeError::Truncated);
			};
			let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
			if !(NAV_MAX_PLAIN + 1..=NAV_MAX_BIG).contains(&len) {
				return Err(DecodeError::BadLength);
			}
			(true, len + 4, 20)
		} else {
			(false, usize::from(bytes[12]), 16)
		};
		let total = NAV_HEADER_LEN + body_len;
		let Some(body) = bytes.get(NAV_HEADER_LEN..total) else {
			return Err(DecodeError::Truncated);
		};
		if navnet_data_sum(body) != be16(10) {
			return Err(DecodeError::BadDataSum);
		}
		let packet = NavPacket {
			src_addr: be16(2),
			src_sid: be16(4),
			dst_addr: be16(6),
			dst_sid: be16(8),
			ack: bytes[13],
			seq: bytes[14],
			data: bytes[data_start..total].to_vec(),
		};
		Ok((packet, total, big))
	}
}

/// One NNSE frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NnseFrame {
	/// Byte 0, `00` in every frame seen.
	pub misc: u8,
	/// NNSE service, with [`NNSE_ACK_FLAG`] set on acknowledgements.
	pub service: u8,
	/// Source NNSE address (`0xFE` host, `0x01` handheld, `0xFF` unassigned).
	pub src: u8,
	/// Destination NNSE address.
	pub dst: u8,
	/// Byte 4, `00` in every frame seen.
	pub unknown: u8,
	/// Option bits ([`NNSE_OPT_ACK`], [`NNSE_OPT_RETRANSMIT`]).
	pub opt: u8,
	/// Sequence number.
	pub seq: u16,
	/// Payload.
	pub payload: Vec<u8>,
}

impl NnseFrame {
	/// Encode with a fresh checksum. Payloads beyond the 1460-byte maximum are a caller bug and are truncated.
	pub fn encode(&self) -> Vec<u8> {
		let payload = &self.payload[..self.payload.len().min(NNSE_MAX_FRAME - NNSE_HEADER_LEN)];
		let len = (NNSE_HEADER_LEN + payload.len()) as u16;
		let mut out = Vec::with_capacity(usize::from(len));
		out.extend_from_slice(&[self.misc, self.service, self.src, self.dst, self.unknown, self.opt]);
		out.extend_from_slice(&len.to_be_bytes());
		out.extend_from_slice(&self.seq.to_be_bytes());
		out.extend_from_slice(&[0, 0]);
		out.extend_from_slice(payload);
		let sum = nnse_checksum(&out);
		out[10..12].copy_from_slice(&sum.to_be_bytes());
		out
	}

	/// Decode one frame from the start of `bytes`; bytes beyond the `length` field are ignored.
	pub fn decode(bytes: &[u8]) -> Result<NnseFrame, DecodeError> {
		if bytes.len() < NNSE_HEADER_LEN {
			return Err(DecodeError::Truncated);
		}
		let len = usize::from(u16::from_be_bytes([bytes[6], bytes[7]]));
		if !(NNSE_HEADER_LEN..=NNSE_MAX_FRAME).contains(&len) {
			return Err(DecodeError::BadLength);
		}
		let Some(frame) = bytes.get(..len) else {
			return Err(DecodeError::Truncated);
		};
		let mut zeroed = frame.to_vec();
		zeroed[10] = 0;
		zeroed[11] = 0;
		if nnse_checksum(&zeroed).to_be_bytes() != [frame[10], frame[11]] {
			return Err(DecodeError::BadChecksum);
		}
		Ok(NnseFrame {
			misc: frame[0],
			service: frame[1],
			src: frame[2],
			dst: frame[3],
			unknown: frame[4],
			opt: frame[5],
			seq: u16::from_be_bytes([frame[8], frame[9]]),
			payload: frame[NNSE_HEADER_LEN..].to_vec(),
		})
	}

	/// The frame length the header announces.
	pub fn len(&self) -> usize {
		NNSE_HEADER_LEN + self.payload.len()
	}

	/// Whether the payload is empty (an ACK).
	pub fn is_empty(&self) -> bool {
		self.payload.is_empty()
	}
}

/// Parse a request string field (§6): UTF-8 up to the first `00`, occupying at least 9 bytes. Returns the
/// string bytes, whether the field was padded to 9 bytes, and the offset after the field.
pub(crate) fn take_string(data: &[u8]) -> Option<(&[u8], bool, usize)> {
	let nul = data.iter().position(|&b| b == 0)?;
	let field = (nul + 1).max(9);
	let padded = data.len() >= field && data[nul..field].iter().all(|&b| b == 0);
	Some((&data[..nul], padded, field.min(data.len())))
}

/// Encode a string field as the handheld does: NUL-terminated, padded with zeros to at least 9 bytes.
pub(crate) fn put_string(out: &mut Vec<u8>, s: &[u8]) {
	out.extend_from_slice(s);
	out.push(0);
	for _ in s.len() + 1..9 {
		out.push(0);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn data_sum_vectors() {
		assert_eq!(navnet_data_sum(&[]), 0x0000);
		assert_eq!(navnet_data_sum(&[0x00, 0xFF]), 0xFF00);
		assert_eq!(navnet_data_sum(&[0x05, 0x00, 0x00]), 0x57AD);
		assert_eq!(navnet_data_sum(&[0x20, 0, 0, 0, 0, 0, 0, 0, 0x05, 0x01, 0x00]), 0xA095);
		assert_eq!(navnet_data_sum(b"123456789"), 0x507F);
		assert_eq!(navnet_data_sum(&[0xAB]), 0xAB00);
		assert_eq!(navnet_data_sum(&[0x12, 0x34]), 0x3412);
	}

	#[test]
	fn nnse_checksum_worked_example() {
		let frame = [
			0x00, 0x01, 0xFE, 0x01, 0x00, 0x00, 0x00, 0x0D, 0x00, 0x00, 0x00, 0x00, 0x80,
		];
		assert_eq!(nnse_checksum(&frame), 0x81EF);
	}

	#[test]
	fn classic_device_info_request_bytes() {
		let p = NavPacket {
			src_addr: 0x6400,
			src_sid: 0x8001,
			dst_addr: 0x6401,
			dst_sid: 0x4020,
			ack: 0,
			seq: 1,
			data: vec![1],
		};
		let bytes = p.encode();
		assert_eq!(
			bytes,
			[
				0x54, 0xFD, 0x64, 0x00, 0x80, 0x01, 0x64, 0x01, 0x40, 0x20, 0x01, 0x00, 0x01, 0x00, 0x01, 0xFE, 0x01
			]
		);
		assert_eq!(NavPacket::decode(&bytes), Ok((p, 17, false)));
	}

	#[test]
	fn big_packet_round_trip_and_bounds() {
		for len in [254usize, 255, 1000, 1440] {
			let p = NavPacket {
				src_addr: 1,
				src_sid: 2,
				dst_addr: 3,
				dst_sid: 4,
				ack: 0,
				seq: 0,
				data: (0..len).map(|i| i as u8).collect(),
			};
			let bytes = p.encode();
			let (q, used, big) = NavPacket::decode(&bytes).expect("valid");
			assert_eq!((q, used, big), (p, bytes.len(), len > 254));
		}
		let mut bad = NavPacket {
			src_addr: 0,
			src_sid: 0,
			dst_addr: 0,
			dst_sid: 0,
			ack: 0,
			seq: 0,
			data: vec![0; 300],
		}
		.encode();
		bad[16..20].copy_from_slice(&100u32.to_be_bytes());
		bad[15] = navnet_header_sum(&bad);
		assert_eq!(NavPacket::decode(&bad), Err(DecodeError::BadLength));
	}

	#[test]
	fn decode_rejects_damage() {
		let good = NavPacket {
			src_addr: 0x6400,
			src_sid: 0x8001,
			dst_addr: 0x6401,
			dst_sid: 0x4020,
			ack: 0,
			seq: 1,
			data: vec![1, 2],
		}
		.encode();
		let mut b = good.clone();
		b[0] = 0;
		assert_eq!(NavPacket::decode(&b), Err(DecodeError::BadMagic));
		let mut b = good.clone();
		b[15] ^= 1;
		assert_eq!(NavPacket::decode(&b), Err(DecodeError::BadHeaderSum));
		let mut b = good.clone();
		b[17] ^= 1;
		assert_eq!(NavPacket::decode(&b), Err(DecodeError::BadDataSum));
		assert_eq!(NavPacket::decode(&good[..17]), Err(DecodeError::Truncated));
	}

	#[test]
	fn nnse_round_trip_and_damage() {
		let f = NnseFrame {
			misc: 0,
			service: 4,
			src: 0xFE,
			dst: 1,
			unknown: 0,
			opt: 1,
			seq: 0x1234,
			payload: vec![9; 33],
		};
		let mut bytes = f.encode();
		assert_eq!(NnseFrame::decode(&bytes), Ok(f.clone()));
		bytes.push(0);
		assert_eq!(NnseFrame::decode(&bytes), Ok(f));
		bytes[20] ^= 0x40;
		assert_eq!(NnseFrame::decode(&bytes), Err(DecodeError::BadChecksum));
		assert_eq!(NnseFrame::decode(&bytes[..5]), Err(DecodeError::Truncated));
	}

	#[test]
	fn strings() {
		assert_eq!(take_string(b"/\0\0\0\0\0\0\0\0rest"), Some((&b"/"[..], true, 9)));
		assert_eq!(take_string(b"/\0"), Some((&b"/"[..], false, 2)));
		assert_eq!(take_string(b"/abcdefghij\0x"), Some((&b"/abcdefghij"[..], true, 12)));
		assert_eq!(take_string(b"no nul"), None);
		let mut v = Vec::new();
		put_string(&mut v, b"ab");
		assert_eq!(v, b"ab\0\0\0\0\0\0\0");
	}
}
