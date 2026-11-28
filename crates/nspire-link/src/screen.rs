//! Screenshot decoding (protocol.md §10): the header, RLE in units of two pixels, and pixel formats to RGB8.

use crate::error::{Error, Result};
use crate::types::Screenshot;

/// Largest screen side accepted from a header (real screens are 320x240).
const MAX_SIDE: u16 = 2048;

/// The 14-byte header after the `01` command byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Header {
	pub rle_size: u32,
	pub width: u16,
	pub height: u16,
	pub bpp: u8,
}

impl Header {
	/// Parse the bytes after `01`.
	pub fn parse(b: &[u8]) -> Result<Header> {
		if b.len() < 14 {
			return Err(Error::Protocol(format!("screenshot header of {} bytes", b.len())));
		}
		let h = Header {
			rle_size: u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
			width: u16::from_be_bytes([b[8], b[9]]),
			height: u16::from_be_bytes([b[10], b[11]]),
			bpp: b[12],
		};
		if !matches!(h.bpp, 4 | 8 | 16) || h.width == 0 || h.height == 0 || h.width > MAX_SIDE || h.height > MAX_SIDE {
			return Err(Error::Protocol(format!(
				"unsupported screen {}x{} at {} bpp",
				h.width, h.height, h.bpp
			)));
		}
		// A 2-unit literal run costs 1 header byte per 2 units at worst; anything larger is not an RLE image.
		if u64::from(h.rle_size) > h.raw_len() as u64 * 2 + 16 {
			return Err(Error::Protocol(format!(
				"screenshot announces {} RLE bytes",
				h.rle_size
			)));
		}
		if h.bpp == 4 && (usize::from(h.width) * usize::from(h.height)) % 2 != 0 {
			return Err(Error::Protocol("odd pixel count at 4 bpp".into()));
		}
		Ok(h)
	}

	/// Decoded size in bytes.
	pub fn raw_len(&self) -> usize {
		usize::from(self.width) * usize::from(self.height) * usize::from(self.bpp) / 8
	}
}

/// Decode RLE in units of `unit` bytes until `out_len` bytes are produced. Errors if the input ends early;
/// trailing input is ignored. Never panics.
pub(crate) fn rle_decode(input: &[u8], unit: usize, out_len: usize) -> Result<Vec<u8>> {
	let mut out = Vec::with_capacity(out_len);
	let mut i = 0;
	while out.len() < out_len {
		let Some(&c) = input.get(i) else {
			return Err(Error::Protocol(format!(
				"RLE data ends after {} of {out_len} bytes",
				out.len()
			)));
		};
		i += 1;
		let c = c as i8;
		let (repeat, literal) = if c >= 0 {
			(usize::from(c as u8) + 1, 1)
		} else {
			(1, usize::from(c.unsigned_abs()) + 1)
		};
		let n = unit * literal;
		let Some(chunk) = input.get(i..i + n) else {
			return Err(Error::Protocol("RLE run past the end of the data".into()));
		};
		i += n;
		for _ in 0..repeat {
			out.extend_from_slice(chunk);
		}
	}
	out.truncate(out_len);
	Ok(out)
}

/// Convert raw pixels to RGB8: 4-bit grey (high nibble = left pixel), 8-bit grey, RGB565 little-endian.
pub(crate) fn to_rgb(raw: &[u8], h: &Header) -> Vec<u8> {
	let pixels = usize::from(h.width) * usize::from(h.height);
	let mut rgb = Vec::with_capacity(pixels * 3);
	let grey = |rgb: &mut Vec<u8>, v: u8| rgb.extend_from_slice(&[v, v, v]);
	match h.bpp {
		4 => {
			for &b in raw {
				grey(&mut rgb, (b >> 4) * 17);
				grey(&mut rgb, (b & 0x0F) * 17);
			}
		}
		8 => raw.iter().for_each(|&v| grey(&mut rgb, v)),
		_ => {
			for p in raw.as_chunks::<2>().0 {
				let v = u16::from_le_bytes([p[0], p[1]]);
				let (r, g, b) = ((v >> 11) as u8, ((v >> 5) & 0x3F) as u8, (v & 0x1F) as u8);
				rgb.extend_from_slice(&[(r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2)]);
			}
		}
	}
	rgb.truncate(pixels * 3);
	rgb
}

/// Decode a whole capture.
pub(crate) fn decode(h: &Header, rle: &[u8]) -> Result<Screenshot> {
	let unit = usize::from(h.bpp) * 2 / 8;
	let raw = rle_decode(rle, unit, h.raw_len())?;
	Ok(Screenshot {
		width: h.width,
		height: h.height,
		rgb: to_rgb(&raw, h),
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use proptest::prelude::*;

	/// Reference encoder: runs of equal units, literal runs otherwise (2-129 units), as the handheld does.
	pub(crate) fn rle_encode(raw: &[u8], unit: usize) -> Vec<u8> {
		let units: Vec<&[u8]> = raw.chunks(unit).collect();
		let mut out = Vec::new();
		let mut i = 0;
		while i < units.len() {
			let mut run = 1;
			while i + run < units.len() && units[i + run] == units[i] && run < 128 {
				run += 1;
			}
			if run > 1 || i + 1 == units.len() {
				out.push((run - 1) as u8);
				out.extend_from_slice(units[i]);
				i += run;
			} else {
				let mut lit = 1;
				while i + lit < units.len()
					&& lit < 129
					&& (i + lit + 1 >= units.len() || units[i + lit] != units[i + lit + 1])
				{
					lit += 1;
				}
				if lit == 1 {
					out.push(0);
					out.extend_from_slice(units[i]);
				} else {
					out.push((-(lit as i32 - 1)) as i8 as u8);
					for u in &units[i..i + lit] {
						out.extend_from_slice(u);
					}
				}
				i += lit;
			}
		}
		out
	}

	#[test]
	fn header_from_fixture() {
		// §15.3: 22221 RLE bytes, 320x240, 16 bpp.
		let b = [0x00, 0x00, 0x56, 0xCD, 0, 0, 0, 0, 0x01, 0x40, 0x00, 0xF0, 0x10, 0x00];
		let h = Header::parse(&b).unwrap();
		assert_eq!(
			h,
			Header {
				rle_size: 22221,
				width: 320,
				height: 240,
				bpp: 16
			}
		);
		assert_eq!(h.raw_len(), 153_600);
	}

	#[test]
	fn header_rejects() {
		let mut b = [0x00, 0x00, 0x56, 0xCD, 0, 0, 0, 0, 0x01, 0x40, 0x00, 0xF0, 0x10, 0x00];
		assert!(Header::parse(&b[..13]).is_err());
		b[12] = 15;
		assert!(Header::parse(&b).is_err());
		b[12] = 16;
		b[0] = 0xFF;
		assert!(Header::parse(&b).is_err(), "absurd RLE size");
		b[0] = 0;
		b[8] = 0;
		b[9] = 0;
		assert!(Header::parse(&b).is_err(), "zero width");
	}

	#[test]
	fn rle_semantics() {
		// c >= 0 repeats the next unit c+1 times; c < 0 copies -c+1 literal units.
		assert_eq!(rle_decode(&[0x02, 0xAB], 1, 3).unwrap(), [0xAB; 3]);
		assert_eq!(rle_decode(&[0xFF, 1, 2], 1, 2).unwrap(), [1, 2]);
		assert!(
			rle_decode(&[0x80, 0x7F], 1, 129)
				.unwrap_err()
				.to_string()
				.contains("past the end")
		);
		assert_eq!(rle_decode(&[0x7F, 9], 1, 128).unwrap(), [9; 128]);
		assert_eq!(rle_decode(&[0x00, 1, 2, 3, 4], 4, 4).unwrap(), [1, 2, 3, 4]);
		assert_eq!(
			rle_decode(&[0xFF, 1, 2, 3, 4, 5, 6, 7, 8], 4, 8).unwrap(),
			[1, 2, 3, 4, 5, 6, 7, 8]
		);
		assert!(rle_decode(&[], 4, 4).is_err());
		assert!(rle_decode(&[0x00, 1, 2], 4, 4).is_err());
		// Output stops at the expected length even if a run overshoots.
		assert_eq!(rle_decode(&[0x05, 7], 1, 3).unwrap(), [7; 3]);
		assert_eq!(rle_decode(&[], 4, 0).unwrap(), Vec::<u8>::new());
	}

	#[test]
	fn pixel_formats() {
		let h4 = Header {
			rle_size: 0,
			width: 2,
			height: 1,
			bpp: 4,
		};
		assert_eq!(to_rgb(&[0xF0], &h4), [255, 255, 255, 0, 0, 0]);
		let h8 = Header {
			rle_size: 0,
			width: 2,
			height: 1,
			bpp: 8,
		};
		assert_eq!(to_rgb(&[0x00, 0x80], &h8), [0, 0, 0, 0x80, 0x80, 0x80]);
		let h16 = Header {
			rle_size: 0,
			width: 4,
			height: 1,
			bpp: 16,
		};
		// Red, green, blue, white as RGB565 little-endian.
		let raw = [0x00, 0xF8, 0xE0, 0x07, 0x1F, 0x00, 0xFF, 0xFF];
		assert_eq!(to_rgb(&raw, &h16), [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]);
	}

	#[test]
	fn full_frame_every_bpp() {
		for bpp in [4u8, 8, 16] {
			let h = Header {
				rle_size: 0,
				width: 320,
				height: 240,
				bpp,
			};
			let raw: Vec<u8> = (0..h.raw_len()).map(|i| ((i / 37) % 7) as u8 * 31).collect();
			let rle = rle_encode(&raw, usize::from(bpp) / 4);
			let shot = decode(
				&Header {
					rle_size: rle.len() as u32,
					..h
				},
				&rle,
			)
			.unwrap();
			assert_eq!(shot.rgb.len(), 320 * 240 * 3);
			assert_eq!(rle_decode(&rle, usize::from(bpp) / 4, raw.len()).unwrap(), raw);
		}
	}

	proptest! {
		#[test]
		fn rle_never_panics(input in proptest::collection::vec(any::<u8>(), 0..2000), unit in 1usize..5, out in 0usize..5000) {
			let _ = rle_decode(&input, unit, out);
		}

		#[test]
		fn rle_round_trip(units in proptest::collection::vec(proptest::collection::vec(0u8..3, 4), 1..600)) {
			let raw: Vec<u8> = units.concat();
			prop_assert_eq!(rle_decode(&rle_encode(&raw, 4), 4, raw.len()).unwrap(), raw);
		}

		#[test]
		fn header_never_panics(b in proptest::collection::vec(any::<u8>(), 0..20)) {
			let _ = Header::parse(&b);
		}
	}
}
