//! Framebuffer, the screenshot RLE (protocol.md §10.3) and a home-screen-like test pattern.
//!
//! The encoder reproduces TI's own choices byte for byte (checked against a 22 247-byte capture from the
//! CX II-T CAS): greedy, a repeat only for runs of 3 or more units (at most 128), literals of up to 129 units
//! that stop where a run of 3 starts, a lone unit as a repeat of 1, and no break at row ends.

/// A screen in the handheld's own pixel format, rows top to bottom, no padding: 4 bpp grey (two pixels per
/// byte, high nibble left, 0 black), 8 bpp grey (one byte per pixel) or 16 bpp RGB565 little-endian.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
	/// Width in pixels (even).
	pub width: u16,
	/// Height in pixels.
	pub height: u16,
	/// Bits per pixel: 4, 8 or 16.
	pub bpp: u8,
	/// Pixel data, `width * height * bpp / 8` bytes.
	pub data: Vec<u8>,
}

fn luma(r: u8, g: u8, b: u8) -> u8 {
	((u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000) as u8
}

impl Screen {
	/// A black screen. `bpp` other than 4, 8 or 16 is treated as 16.
	pub fn new(width: u16, height: u16, bpp: u8) -> Screen {
		let bpp = if matches!(bpp, 4 | 8 | 16) { bpp } else { 16 };
		let len = usize::from(width) * usize::from(height) * usize::from(bpp) / 8;
		Screen {
			width,
			height,
			bpp,
			data: vec![0; len],
		}
	}

	/// Build from 8-bit RGB (`width * height * 3` bytes), converting to the device format.
	pub fn from_rgb(width: u16, height: u16, bpp: u8, rgb: &[u8]) -> Option<Screen> {
		let mut s = Screen::new(width, height, bpp);
		if rgb.len() != usize::from(width) * usize::from(height) * 3 {
			return None;
		}
		for (i, px) in rgb.as_chunks::<3>().0.iter().enumerate() {
			let (x, y) = (i % usize::from(width), i / usize::from(width));
			s.set_pixel(x, y, (px[0], px[1], px[2]));
		}
		Some(s)
	}

	/// Bytes per RLE unit (2 pixels): 1 at 4 bpp, 2 at 8 bpp, 4 at 16 bpp.
	pub fn unit(&self) -> usize {
		usize::from(self.bpp) / 4
	}

	/// Decode to 8-bit RGB: grey levels scaled to 0-255, RGB565 expanded by bit replication.
	pub fn to_rgb(&self) -> Vec<u8> {
		let n = usize::from(self.width) * usize::from(self.height);
		let mut out = Vec::with_capacity(n * 3);
		for i in 0..n {
			let (r, g, b) = self.pixel(i);
			out.extend_from_slice(&[r, g, b]);
		}
		out
	}

	fn pixel(&self, i: usize) -> (u8, u8, u8) {
		match self.bpp {
			4 => {
				let byte = self.data.get(i / 2).copied().unwrap_or(0);
				let g = if i.is_multiple_of(2) { byte >> 4 } else { byte & 0x0F } * 17;
				(g, g, g)
			}
			8 => {
				let g = self.data.get(i).copied().unwrap_or(0);
				(g, g, g)
			}
			_ => {
				let lo = self.data.get(2 * i).copied().unwrap_or(0);
				let hi = self.data.get(2 * i + 1).copied().unwrap_or(0);
				let p = u16::from_le_bytes([lo, hi]);
				let (r, g, b) = ((p >> 11) as u8, ((p >> 5) & 0x3F) as u8, (p & 0x1F) as u8);
				((r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2))
			}
		}
	}

	/// Set one pixel from 8-bit RGB; out-of-range coordinates are ignored.
	pub fn set_pixel(&mut self, x: usize, y: usize, (r, g, b): (u8, u8, u8)) {
		if x >= usize::from(self.width) || y >= usize::from(self.height) {
			return;
		}
		let i = y * usize::from(self.width) + x;
		match self.bpp {
			4 => {
				let g4 = luma(r, g, b) >> 4;
				if let Some(byte) = self.data.get_mut(i / 2) {
					*byte = if i.is_multiple_of(2) {
						(*byte & 0x0F) | (g4 << 4)
					} else {
						(*byte & 0xF0) | g4
					};
				}
			}
			8 => {
				if let Some(byte) = self.data.get_mut(i) {
					*byte = luma(r, g, b);
				}
			}
			_ => {
				let p = (u16::from(r >> 3) << 11) | (u16::from(g >> 2) << 5) | u16::from(b >> 3);
				if let Some(px) = self.data.get_mut(2 * i..2 * i + 2) {
					px.copy_from_slice(&p.to_le_bytes());
				}
			}
		}
	}

	/// Fill a rectangle, clipped to the screen.
	pub fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, rgb: (u8, u8, u8)) {
		for yy in y..y + h {
			for xx in x..x + w {
				self.set_pixel(xx, yy, rgb);
			}
		}
	}

	/// A home-screen-like picture: title bar, two menu columns with a selection bar, a row of seven coloured
	/// app icons and a gradient strip (so the RLE has long runs, short runs and literals).
	pub fn test_pattern(width: u16, height: u16, bpp: u8) -> Screen {
		let mut s = Screen::new(width, height, bpp);
		let (w, h) = (usize::from(width), usize::from(height));
		s.fill_rect(0, 0, w, 18, (0x30, 0x30, 0x30));
		s.fill_rect(4, 4, 10, 10, (0xFF, 0xFF, 0xFF));
		s.fill_rect(w.saturating_sub(14), 3, 8, 12, (0x40, 0xC0, 0x40));
		s.fill_rect(w / 2 - 15, 5, 30, 8, (0xFF, 0xFF, 0xFF));
		for (row, &width) in [60usize, 70, 50].iter().enumerate() {
			s.fill_rect(10, 34 + row * 20, width, 8, (0xFF, 0xFF, 0xFF));
			s.fill_rect(w / 2 + 10, 34 + row * 20, width + 10, 8, (0xFF, 0xFF, 0xFF));
		}
		s.fill_rect(8, 52, w / 2 - 16, 16, (0x20, 0x70, 0xD0));
		let icons = [
			(0x60, 0x60, 0x70),
			(0x60, 0xB0, 0xF0),
			(0x20, 0x50, 0xB0),
			(0x10, 0x90, 0x90),
			(0xC0, 0x30, 0xA0),
			(0xF0, 0x90, 0x20),
			(0x80, 0xC0, 0x20),
		];
		for (i, &c) in icons.iter().enumerate() {
			s.fill_rect(22 + i * 40, h.saturating_sub(68), 32, 32, c);
		}
		for y in h.saturating_sub(16)..h {
			for x in 0..w {
				s.set_pixel(x, y, ((x * 255 / w.max(1)) as u8, (y * 7) as u8, 0x80));
			}
		}
		s
	}

	/// This screen with `dialog` drawn on top: a box whose "text" stripes depend on the dialog's kind, folder
	/// and document, so different dialogs look different, as on the handheld.
	pub(crate) fn with_dialog(&self, dialog: &crate::Dialog) -> Screen {
		use crate::Dialog::*;
		let (kind, folder, document) = match dialog {
			DocumentReceived { folder, document } => (1u8, folder, document),
			DocumentSent { folder, document } => (2, folder, document),
			DocumentDeleted { folder, document } => (3, folder, document),
		};
		let mut s = self.clone();
		let (w, h) = (usize::from(self.width), usize::from(self.height));
		let (bw, bh) = (w * 5 / 8, h / 3);
		let (x, y) = ((w - bw) / 2, (h - bh) / 2);
		s.fill_rect(x, y, bw, bh, (0xE8, 0xE8, 0xE8));
		s.fill_rect(x, y, bw, 14, (0x20, 0x50, 0xB0));
		let buttons = if kind == 1 { 3 } else { 1 };
		for b in 0..buttons {
			s.fill_rect(x + 8 + b * 46, y + bh - 20, 40, 14, (0x20, 0x70, 0xD0));
		}
		for (row, text) in [folder, document].into_iter().enumerate() {
			for (i, byte) in text.bytes().chain([kind]).take(bw / 4 - 4).enumerate() {
				let shade = 0x20 + (byte % 8) * 0x10;
				s.fill_rect(x + 8 + i * 4, y + 22 + row * 12, 3, 8, (shade, shade, shade));
			}
		}
		s
	}

	/// RLE-encode the whole screen as the handheld does.
	pub fn rle(&self) -> Vec<u8> {
		rle_encode(&self.data, self.unit())
	}
}

/// Encode `data` (a whole number of `unit`-byte units) with TI's screenshot RLE.
pub fn rle_encode(data: &[u8], unit: usize) -> Vec<u8> {
	let unit = unit.max(1);
	let units: Vec<&[u8]> = data.chunks(unit).collect();
	let n = units.len();
	let run = |i: usize| {
		let mut r = 1;
		while i + r < n && r < 128 && units[i + r] == units[i] {
			r += 1;
		}
		r
	};
	let mut out = Vec::with_capacity(data.len() / 4);
	let mut i = 0;
	while i < n {
		let r = run(i);
		if r >= 3 {
			out.push((r - 1) as u8);
			out.extend_from_slice(units[i]);
			i += r;
			continue;
		}
		let mut j = i;
		while j < n && j - i < 129 && run(j) < 3 {
			j += 1;
		}
		if j - i == 1 {
			out.push(0);
			out.extend_from_slice(units[i]);
		} else {
			out.push((1 - (j - i) as i32) as u8);
			for u in &units[i..j] {
				out.extend_from_slice(u);
			}
		}
		i = j;
	}
	out
}

/// Decode TI's screenshot RLE into exactly `out_len` bytes; `None` if the input ends early.
pub fn rle_decode(rle: &[u8], unit: usize, out_len: usize) -> Option<Vec<u8>> {
	let unit = unit.max(1);
	let mut out = Vec::with_capacity(out_len);
	let mut i = 0;
	while out.len() < out_len {
		let c = *rle.get(i)? as i8;
		i += 1;
		if c >= 0 {
			let u = rle.get(i..i + unit)?;
			i += unit;
			for _ in 0..=c {
				out.extend_from_slice(u);
			}
		} else {
			let len = (1 - i32::from(c)) as usize * unit;
			out.extend_from_slice(rle.get(i..i + len)?);
			i += len;
		}
	}
	out.truncate(out_len);
	Some(out)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn encoder_matches_ti_rules() {
		// Run of 2 stays literal, run of 3 repeats, lone unit is a repeat of 1.
		assert_eq!(rle_encode(&[1, 1, 2], 1), [0xFE, 1, 1, 2]);
		assert_eq!(rle_encode(&[1, 1, 1], 1), [0x02, 1]);
		assert_eq!(rle_encode(&[7], 1), [0x00, 7]);
		assert_eq!(rle_encode(&[1, 2, 2, 2], 1), [0x00, 1, 0x02, 2]);
		// Maximum lengths.
		assert_eq!(rle_encode(&[5; 128], 1), [0x7F, 5]);
		assert_eq!(rle_encode(&[5; 129], 1), [0x7F, 5, 0x00, 5]);
		let lit: Vec<u8> = (0..130u8).collect();
		let enc = rle_encode(&lit, 1);
		assert_eq!(enc[0], 0x80);
		assert_eq!(enc[130], 0x00);
		// Multi-byte units compare whole units.
		assert_eq!(rle_encode(&[1, 2, 1, 2, 1, 2], 2), [0x02, 1, 2]);
	}

	#[test]
	fn round_trip_every_bpp() {
		for bpp in [4u8, 8, 16] {
			let s = Screen::test_pattern(320, 240, bpp);
			let rle = s.rle();
			assert_eq!(rle_decode(&rle, s.unit(), s.data.len()).as_deref(), Some(&s.data[..]));
			assert!(rle.len() < s.data.len());
		}
	}

	#[test]
	fn decode_rejects_short_input() {
		assert_eq!(rle_decode(&[0x05], 4, 24), None);
		assert_eq!(rle_decode(&[0xFE, 1], 1, 3), None);
	}

	#[test]
	fn pixel_formats() {
		let mut s = Screen::new(2, 1, 4);
		s.set_pixel(0, 0, (255, 255, 255));
		assert_eq!(s.data, [0xF0]);
		let mut s = Screen::new(2, 1, 16);
		s.set_pixel(1, 0, (255, 0, 0));
		assert_eq!(s.data, [0, 0, 0x00, 0xF8]);
		assert_eq!(&s.to_rgb()[3..], [255, 0, 0]);
		assert_eq!(Screen::from_rgb(2, 1, 16, &[0; 5]), None);
	}
}
