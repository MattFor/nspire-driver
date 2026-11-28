//! NavNet packets (protocol.md §3): the 16-byte header, big packets and both checksums.

/// First two bytes of every packet.
pub(crate) const MAGIC: [u8; 2] = [0x54, 0xFD];
/// Header length.
pub(crate) const HEADER_LEN: usize = 16;
/// Largest data part of a plain packet.
pub(crate) const MAX_PLAIN: usize = 254;
/// Largest data part of a big packet (§3.2).
pub(crate) const MAX_BIG: usize = 1440;
/// `ack` byte of classic ACK and NACK packets.
pub(crate) const ACK_FLAG: u8 = 0x0A;

/// NavNet addresses (§3.4).
pub(crate) mod addr {
	/// The host.
	pub const HOST: u16 = 0x6400;
	/// The handheld.
	pub const CALC: u16 = 0x6401;
}

/// Service IDs (§3.5).
pub(crate) mod sid {
	/// Classic NACK source.
	pub const NACK: u16 = 0x00D3;
	/// Classic ACK source when the acknowledged seq is 0.
	pub const ACK_SEQ0: u16 = 0x00FE;
	/// Classic ACK source.
	pub const ACK: u16 = 0x00FF;
	/// Echo.
	pub const ECHO: u16 = 0x4002;
	/// Address request / assignment.
	pub const ADDRESS: u16 = 0x4003;
	/// Device information.
	pub const DEVICE_INFO: u16 = 0x4020;
	/// Screen capture, RLE.
	pub const SCREENSHOT: u16 = 0x4024;
	/// Key presses.
	pub const KEYS: u16 = 0x4042;
	/// File management.
	pub const FILE: u16 = 0x4060;
	/// OS installation.
	pub const OS: u16 = 0x4080;
	/// Service disconnect.
	pub const DISCONNECT: u16 = 0x40DE;
	/// First client (ephemeral) ID.
	pub const FIRST_CLIENT: u16 = 0x8000;
}

/// One NavNet packet. `data` is the data part without the big-packet length prefix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Packet {
	pub src_addr: u16,
	pub src_sid: u16,
	pub dst_addr: u16,
	pub dst_sid: u16,
	pub ack: u8,
	pub seq: u8,
	pub data: Vec<u8>,
}

/// Why bytes are not (yet) a packet or frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DecodeError {
	/// More bytes are needed.
	Incomplete,
	/// The bytes can never become a valid packet.
	Invalid(&'static str),
}

/// The data checksum of §3.3 (not a catalogued CRC-16).
pub(crate) fn data_checksum(data: &[u8]) -> u16 {
	let mut c: u16 = 0;
	for &b in data {
		let t = (c << 12) ^ (c << 8);
		c = ((u16::from(b) << 8) | (c >> 8)) ^ t ^ (t >> 5) ^ (t >> 12);
	}
	c
}

/// `(sum of bytes 0-14) & 0xFF`.
fn header_checksum(header: &[u8]) -> u8 {
	header.iter().take(15).fold(0u8, |a, &b| a.wrapping_add(b))
}

impl Packet {
	/// Encode, choosing the plain form for 0-254 data bytes and the big form above. The caller keeps `data` at
	/// most [`MAX_BIG`] bytes.
	pub fn encode(&self) -> Vec<u8> {
		debug_assert!(self.data.len() <= MAX_BIG);
		let big = self.data.len() > MAX_PLAIN;
		let mut body = Vec::with_capacity(self.data.len() + 4);
		if big {
			body.extend_from_slice(&(self.data.len() as u32).to_be_bytes());
		}
		body.extend_from_slice(&self.data);
		let mut out = Vec::with_capacity(HEADER_LEN + body.len());
		out.extend_from_slice(&MAGIC);
		out.extend_from_slice(&self.src_addr.to_be_bytes());
		out.extend_from_slice(&self.src_sid.to_be_bytes());
		out.extend_from_slice(&self.dst_addr.to_be_bytes());
		out.extend_from_slice(&self.dst_sid.to_be_bytes());
		out.extend_from_slice(&data_checksum(&body).to_be_bytes());
		out.push(if big { 0xFF } else { self.data.len() as u8 });
		out.push(self.ack);
		out.push(self.seq);
		out.push(header_checksum(&out));
		out.extend_from_slice(&body);
		out
	}

	/// Decode one packet from the start of `buf`; returns it and the number of bytes it occupied. Bytes after the
	/// packet are not looked at.
	pub fn decode(buf: &[u8]) -> Result<(Packet, usize), DecodeError> {
		if buf.len() >= 2 && buf[..2] != MAGIC {
			return Err(DecodeError::Invalid("bad magic"));
		}
		if buf.len() < HEADER_LEN {
			return Err(DecodeError::Incomplete);
		}
		if header_checksum(buf) != buf[15] {
			return Err(DecodeError::Invalid("bad header checksum"));
		}
		let size = buf[12];
		let (body_start, data_start, total) = if size == 0xFF {
			let Some(len) = buf.get(16..20) else {
				return Err(DecodeError::Incomplete);
			};
			let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
			if len > MAX_BIG {
				return Err(DecodeError::Invalid("big packet longer than 1440 bytes"));
			}
			(16, 20, 20 + len)
		} else {
			(16, 16, 16 + usize::from(size))
		};
		let Some(body) = buf.get(body_start..total) else {
			return Err(DecodeError::Incomplete);
		};
		if data_checksum(body) != u16::from_be_bytes([buf[10], buf[11]]) {
			return Err(DecodeError::Invalid("bad data checksum"));
		}
		let be = |i: usize| u16::from_be_bytes([buf[i], buf[i + 1]]);
		let packet = Packet {
			src_addr: be(2),
			src_sid: be(4),
			dst_addr: be(6),
			dst_sid: be(8),
			ack: buf[13],
			seq: buf[14],
			data: buf[data_start..total].to_vec(),
		};
		Ok((packet, total))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use proptest::prelude::*;

	#[test]
	fn checksum_vectors() {
		assert_eq!(data_checksum(&[]), 0x0000);
		assert_eq!(data_checksum(&[0x00, 0xFF]), 0xFF00);
		assert_eq!(data_checksum(&[0x05, 0x00, 0x00]), 0x57AD);
		assert_eq!(data_checksum(&[0x20, 0, 0, 0, 0, 0, 0, 0, 0x05, 0x01, 0x00]), 0xA095);
		assert_eq!(data_checksum(b"123456789"), 0x507F);
		for b in 0..=255u8 {
			assert_eq!(data_checksum(&[b]), u16::from(b) << 8);
			assert_eq!(data_checksum(&[b, 0x5A]), u16::from_be_bytes([0x5A, b]));
		}
	}

	#[test]
	fn classic_device_info_request() {
		// §3.3 complete packet.
		let p = Packet {
			src_addr: addr::HOST,
			src_sid: 0x8001,
			dst_addr: addr::CALC,
			dst_sid: sid::DEVICE_INFO,
			ack: 0,
			seq: 1,
			data: vec![1],
		};
		let bytes = [
			0x54, 0xFD, 0x64, 0x00, 0x80, 0x01, 0x64, 0x01, 0x40, 0x20, 0x01, 0x00, 0x01, 0x00, 0x01, 0xFE, 0x01,
		];
		assert_eq!(p.encode(), bytes);
		assert_eq!(Packet::decode(&bytes), Ok((p, bytes.len())));
	}

	#[test]
	fn plain_and_big_boundary() {
		for len in [0usize, 1, 253, 254, 255, 256, 1439, 1440] {
			let p = Packet {
				src_addr: 1,
				src_sid: 2,
				dst_addr: 3,
				dst_sid: 4,
				ack: 0,
				seq: 9,
				data: vec![0xA5; len],
			};
			let e = p.encode();
			if len <= MAX_PLAIN {
				assert_eq!(e[12] as usize, len);
				assert_eq!(e.len(), 16 + len);
			} else {
				assert_eq!(e[12], 0xFF);
				assert_eq!(e.len(), 20 + len);
				assert_eq!(&e[16..20], &(len as u32).to_be_bytes());
			}
			assert_eq!(Packet::decode(&e), Ok((p, e.len())));
		}
	}

	#[test]
	fn rejects_damage() {
		let p = Packet {
			src_addr: 1,
			src_sid: 2,
			dst_addr: 3,
			dst_sid: 4,
			ack: 0,
			seq: 9,
			data: vec![1, 2, 3],
		};
		let good = p.encode();
		for i in 0..good.len() {
			let mut bad = good.clone();
			bad[i] ^= 0x01;
			assert!(Packet::decode(&bad).is_err(), "flip at {i} accepted");
		}
		for n in 0..good.len() {
			assert_eq!(Packet::decode(&good[..n]).err(), Some(DecodeError::Incomplete));
		}
		let mut huge = good.clone();
		huge[12] = 0xFF;
		huge.splice(16..16, 2000u32.to_be_bytes());
		huge[15] = header_checksum(&huge);
		assert!(matches!(Packet::decode(&huge), Err(DecodeError::Invalid(_))));
	}

	proptest! {
		#[test]
		fn round_trip(src_addr: u16, src_sid: u16, dst_addr: u16, dst_sid: u16, ack: u8, seq: u8,
			data in proptest::collection::vec(any::<u8>(), 0..=MAX_BIG), tail in proptest::collection::vec(any::<u8>(), 0..8)) {
			let p = Packet { src_addr, src_sid, dst_addr, dst_sid, ack, seq, data };
			let mut e = p.encode();
			let len = e.len();
			e.extend_from_slice(&tail);
			prop_assert_eq!(Packet::decode(&e), Ok((p, len)));
		}

		#[test]
		fn decode_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..1600)) {
			let _ = Packet::decode(&bytes);
		}

		#[test]
		fn decode_never_panics_with_magic(bytes in proptest::collection::vec(any::<u8>(), 0..1600)) {
			let mut b = vec![0x54, 0xFD];
			b.extend_from_slice(&bytes);
			if b.len() > 15 {
				b[15] = header_checksum(&b);
			}
			let _ = Packet::decode(&b);
		}
	}
}
