//! The outer container: a ZIP archive whose first local header signature is `*TIMLPxxxx` and whose end
//! record signature is `TIPD` (spec section 2). Plain ZIP signatures are accepted as well.

use crate::Error;

const TIMLP: &[u8; 6] = b"*TIMLP";
const LOCAL: &[u8; 4] = b"PK\x03\x04";
const CENTRAL: &[u8; 4] = b"PK\x01\x02";
const TIPD: &[u8; 4] = b"TIPD";
const EOCD: &[u8; 4] = b"PK\x05\x06";
const EOCD_LEN: usize = 22;
const CENTRAL_LEN: usize = 46;
const LOCAL_LEN: usize = 26;
/// Offset slack a tolerant reader retries when a record is not where the directory says (spec section 2.1).
const SLACK: usize = 6;

/// Method 13: TI's XML entries, a deflated TIXC stream encrypted under a `TIEN` header (spec section 3).
pub const METHOD_TI: u16 = 13;
/// Method 8: raw DEFLATE.
pub const METHOD_DEFLATE: u16 = 8;
/// Method 0: stored.
pub const METHOD_STORED: u16 = 0;

/// The ZIP fields of an entry that carry no content: copied verbatim on a rewrite (spec sections 2.2, 2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ZipAttributes {
	/// "Version needed to extract".
	pub version_needed: u16,
	/// "Version made by" (central directory only).
	pub made_by: u16,
	/// General purpose flags.
	pub flags: u16,
	/// DOS modification time.
	pub time: u16,
	/// DOS modification date.
	pub date: u16,
	/// Internal file attributes.
	pub internal: u16,
	/// External file attributes.
	pub external: u32,
}

impl Default for ZipAttributes {
	/// The values TI writes (spec section 2.3), dated 1980-01-01.
	fn default() -> Self {
		ZipAttributes {
			version_needed: 20,
			made_by: 0x14,
			flags: 0,
			time: 0,
			// 1980-01-01, the first valid DOS date.
			date: 0x0021,
			internal: 1,
			external: 0x20,
		}
	}
}

/// One archive member, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry<'a> {
	pub name: String,
	pub method: u16,
	pub attrs: ZipAttributes,
	pub crc: u32,
	pub uncompressed_size: u32,
	pub payload: &'a [u8],
}

impl<'a> Entry<'a> {
	/// A new entry with the attribute values TI writes (spec section 2.3).
	pub(crate) fn new(name: &str, method: u16, crc: u32, uncompressed_size: u32, payload: &'a [u8]) -> Self {
		Entry {
			name: name.to_owned(),
			method,
			attrs: ZipAttributes::default(),
			crc,
			uncompressed_size,
			payload,
		}
	}
}

/// A parsed container.
#[derive(Debug)]
pub(crate) struct Archive<'a> {
	/// The 4 bytes after `*TIMLP` (`None` for a plain ZIP).
	pub version: Option<[u8; 4]>,
	pub entries: Vec<Entry<'a>>,
}

/// Parses the container. Every length and offset is checked against the data.
pub(crate) fn parse(data: &[u8]) -> Result<Archive<'_>, Error> {
	let version = if data.starts_with(TIMLP) {
		let v = data
			.get(6..10)
			.and_then(|v| <[u8; 4]>::try_from(v).ok())
			.ok_or_else(|| Error::NotTns("truncated *TIMLP header".into()))?;
		Some(v)
	} else if data.starts_with(LOCAL) {
		None
	} else {
		return Err(Error::NotTns("no *TIMLP or PK header".into()));
	};
	let eocd = find_eocd(data)?;
	let count = usize::from(u16_at(data, eocd + 10));
	let cd_size = u32_at(data, eocd + 12) as usize;
	let cd_offset = u32_at(data, eocd + 16) as usize;
	let mut pos = retry(cd_offset, |o| bytes(data, o, 4) == Some(CENTRAL))
		.ok_or_else(|| Error::container(cd_offset, "central directory not found"))?;
	let cd_end = pos.saturating_add(cd_size).min(eocd);
	let mut entries = Vec::with_capacity(count.min(data.len() / CENTRAL_LEN));
	for _ in 0..count {
		if pos + CENTRAL_LEN > cd_end || &data[pos..pos + 4] != CENTRAL {
			return Err(Error::container(pos, "bad central directory record"));
		}
		let method = u16_at(data, pos + 10);
		let name_len = usize::from(u16_at(data, pos + 28));
		let extra_len = usize::from(u16_at(data, pos + 30));
		let comment_len = usize::from(u16_at(data, pos + 32));
		let name_bytes = data
			.get(pos + CENTRAL_LEN..pos + CENTRAL_LEN + name_len)
			.ok_or_else(|| Error::container(pos, "central directory name runs past the end"))?;
		let name = String::from_utf8_lossy(name_bytes).into_owned();
		check_name(&name).map_err(|r| Error::container(pos, r))?;
		let compressed = u32_at(data, pos + 20) as usize;
		let local = u32_at(data, pos + 42) as usize;
		let payload = local_payload(data, local, compressed, &name)?;
		entries.push(Entry {
			name,
			method,
			attrs: ZipAttributes {
				version_needed: u16_at(data, pos + 6),
				made_by: u16_at(data, pos + 4),
				flags: u16_at(data, pos + 8),
				time: u16_at(data, pos + 12),
				date: u16_at(data, pos + 14),
				internal: u16_at(data, pos + 36),
				external: u32_at(data, pos + 38),
			},
			crc: u32_at(data, pos + 16),
			uncompressed_size: u32_at(data, pos + 24),
			payload,
		});
		pos += CENTRAL_LEN + name_len + extra_len + comment_len;
	}
	Ok(Archive { version, entries })
}

/// Writes a container: `*TIMLP` + `version` on the first entry, `TIPD` end record (spec section 8.1); without a
/// version, a plain ZIP.
pub(crate) fn write(version: Option<&[u8; 4]>, entries: &[Entry<'_>]) -> Result<Vec<u8>, Error> {
	let too_big = || Error::InvalidInput("document exceeds the 4 GiB ZIP limit".into());
	let u32_of = |n: usize| u32::try_from(n).map_err(|_| too_big());
	let u16_of =
		|n: usize| u16::try_from(n).map_err(|_| Error::InvalidInput("too many entries or name too long".into()));
	let mut out = Vec::new();
	let mut cd = Vec::new();
	for (i, e) in entries.iter().enumerate() {
		let offset = u32_of(out.len())?;
		if let (0, Some(version)) = (i, version) {
			out.extend_from_slice(TIMLP);
			out.extend_from_slice(version);
		} else {
			out.extend_from_slice(LOCAL);
		}
		let name_len = u16_of(e.name.len())?;
		let size = u32_of(e.payload.len())?;
		let common = |buf: &mut Vec<u8>| {
			for v in [
				e.attrs.version_needed,
				e.attrs.flags,
				e.method,
				e.attrs.time,
				e.attrs.date,
			] {
				buf.extend_from_slice(&v.to_le_bytes());
			}
			for v in [e.crc, size, e.uncompressed_size] {
				buf.extend_from_slice(&v.to_le_bytes());
			}
			buf.extend_from_slice(&name_len.to_le_bytes());
			buf.extend_from_slice(&0u16.to_le_bytes());
		};
		common(&mut out);
		out.extend_from_slice(e.name.as_bytes());
		out.extend_from_slice(e.payload);
		cd.extend_from_slice(CENTRAL);
		cd.extend_from_slice(&e.attrs.made_by.to_le_bytes());
		common(&mut cd);
		// Comment length, disk number.
		cd.extend_from_slice(&[0, 0, 0, 0]);
		cd.extend_from_slice(&e.attrs.internal.to_le_bytes());
		cd.extend_from_slice(&e.attrs.external.to_le_bytes());
		cd.extend_from_slice(&offset.to_le_bytes());
		cd.extend_from_slice(e.name.as_bytes());
	}
	let count = u16_of(entries.len())?;
	let cd_offset = u32_of(out.len())?;
	let cd_size = u32_of(cd.len())?;
	out.extend_from_slice(&cd);
	out.extend_from_slice(if version.is_some() { TIPD } else { EOCD });
	out.extend_from_slice(&[0, 0, 0, 0]);
	out.extend_from_slice(&count.to_le_bytes());
	out.extend_from_slice(&count.to_le_bytes());
	out.extend_from_slice(&cd_size.to_le_bytes());
	out.extend_from_slice(&cd_offset.to_le_bytes());
	out.extend_from_slice(&[0, 0]);
	u32_of(out.len())?;
	Ok(out)
}

/// Entry names are flat in every known document; anything path-like is refused so callers can never be led
/// outside a directory when extracting.
pub(crate) fn check_name(name: &str) -> Result<(), &'static str> {
	if name.is_empty() || name == "." || name == ".." {
		return Err("empty or dot entry name");
	}
	if name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':')) {
		return Err("entry name with a path separator or control character");
	}
	Ok(())
}

fn find_eocd(data: &[u8]) -> Result<usize, Error> {
	let last = data
		.len()
		.checked_sub(EOCD_LEN)
		.ok_or_else(|| Error::NotTns("too short".into()))?;
	// The record is normally last; a ZIP comment can push it back by up to 64 KiB.
	let first = last.saturating_sub(usize::from(u16::MAX));
	(first..=last)
		.rev()
		.find(|&o| matches!(&data[o..o + 4], s if s == TIPD || s == EOCD))
		.ok_or_else(|| Error::NotTns("no TIPD end record".into()))
}

fn local_payload<'a>(data: &'a [u8], offset: usize, compressed: usize, name: &str) -> Result<&'a [u8], Error> {
	let sig_len = |o: usize| {
		if o == 0 && data.starts_with(TIMLP) {
			Some(10)
		} else if bytes(data, o, 4) == Some(LOCAL) {
			Some(4)
		} else {
			None
		}
	};
	let start = retry(offset, |o| sig_len(o).is_some())
		.ok_or_else(|| Error::container(offset, format!("local header of {name} not found")))?;
	let fields = start + sig_len(start).unwrap_or(4);
	if fields + LOCAL_LEN > data.len() {
		return Err(Error::container(start, format!("local header of {name} is truncated")));
	}
	let name_len = usize::from(u16_at(data, fields + 22));
	let extra_len = usize::from(u16_at(data, fields + 24));
	let body = fields + LOCAL_LEN + name_len + extra_len;
	body.checked_add(compressed)
		.and_then(|end| data.get(body..end))
		.ok_or_else(|| Error::container(start, format!("data of {name} runs past the end")))
}

/// Tries `offset`, then `offset - 6` and `offset + 6`.
fn retry(offset: usize, ok: impl Fn(usize) -> bool) -> Option<usize> {
	[Some(offset), offset.checked_sub(SLACK), offset.checked_add(SLACK)]
		.into_iter()
		.flatten()
		.find(|&o| ok(o))
}

fn bytes(data: &[u8], at: usize, len: usize) -> Option<&[u8]> {
	data.get(at..at.checked_add(len)?)
}

/// Callers have bounds-checked `at`; a short read yields 0.
fn u16_at(data: &[u8], at: usize) -> u16 {
	bytes(data, at, 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(data: &[u8], at: usize) -> u32 {
	bytes(data, at, 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn sample() -> Vec<u8> {
		let a = Entry::new("Document.xml", METHOD_TI, 1, 2, b"payload-one");
		let b = Entry::new("hello.py", METHOD_DEFLATE, 3, 4, b"two");
		write(Some(b"0500"), &[a, b]).unwrap()
	}

	#[test]
	fn write_then_parse() {
		let data = sample();
		assert!(data.starts_with(b"*TIMLP0500\x14\x00"));
		let archive = parse(&data).unwrap();
		assert_eq!(archive.version, Some(*b"0500"));
		assert_eq!(archive.entries.len(), 2);
		assert_eq!(
			archive.entries[0],
			Entry::new("Document.xml", METHOD_TI, 1, 2, b"payload-one")
		);
		assert_eq!(archive.entries[1], Entry::new("hello.py", METHOD_DEFLATE, 3, 4, b"two"));
	}

	#[test]
	fn layout_matches_spec() {
		let data = sample();
		// TIPD record is the last 22 bytes and nothing follows it.
		let eocd = data.len() - 22;
		assert_eq!(&data[eocd..eocd + 4], b"TIPD");
		assert_eq!(u16_at(&data, eocd + 8), 2);
		let cd = u32_at(&data, eocd + 16) as usize;
		assert_eq!(&data[cd..cd + 4], CENTRAL);
		// Second local header offset is absolute, including the 10-byte first signature.
		let second = u32_at(&data, cd + CENTRAL_LEN + 12 + 42) as usize;
		assert_eq!(second, 10 + 26 + 12 + 11);
		assert_eq!(&data[second..second + 4], LOCAL);
		// Central directory attributes as TI writes them.
		assert_eq!(u16_at(&data, cd + 4), 0x14);
		assert_eq!(u16_at(&data, cd + 36), 1);
		assert_eq!(u32_at(&data, cd + 38), 0x20);
	}

	#[test]
	fn plain_zip_is_accepted() {
		// Convert to a standard ZIP as spec section 2.1 describes.
		let tns = sample();
		let mut zip = b"PK\x03\x04".to_vec();
		zip.extend_from_slice(&tns[10..]);
		let eocd = zip.len() - 22;
		zip[eocd..eocd + 4].copy_from_slice(EOCD);
		let cd = u32_at(&zip, eocd + 16) - 6;
		zip[eocd + 16..eocd + 20].copy_from_slice(&cd.to_le_bytes());
		let cd = cd as usize;
		let second = cd + CENTRAL_LEN + 12 + 42;
		let fixed = u32_at(&zip, second) - 6;
		zip[second..second + 4].copy_from_slice(&fixed.to_le_bytes());
		let archive = parse(&zip).unwrap();
		assert_eq!(archive.version, None);
		assert_eq!(archive.entries[1].payload, b"two");
	}

	#[test]
	fn offsets_off_by_six_are_tolerated() {
		let mut data = sample();
		let eocd = data.len() - 22;
		let cd = u32_at(&data, eocd + 16) as usize;
		let second = cd + CENTRAL_LEN + 12 + 42;
		let shifted = u32_at(&data, second) + 6;
		data[second..second + 4].copy_from_slice(&shifted.to_le_bytes());
		let cd_shifted = (cd as u32) - 6;
		data[eocd + 16..eocd + 20].copy_from_slice(&cd_shifted.to_le_bytes());
		assert_eq!(parse(&data).unwrap().entries[1].payload, b"two");
	}

	#[test]
	fn rejects_garbage_and_truncation() {
		assert!(matches!(parse(b""), Err(Error::NotTns(_))));
		assert!(matches!(
			parse(b"hello world, this is not a tns"),
			Err(Error::NotTns(_))
		));
		assert!(matches!(parse(b"*TIMLP"), Err(Error::NotTns(_))));
		let data = sample();
		for len in 0..data.len() {
			assert!(parse(&data[..len]).is_err(), "prefix of {len} bytes parsed");
		}
	}

	#[test]
	fn rejects_path_like_names() {
		for bad in ["", "..", "a/b", "..\\x", "C:x", "a\nb", "/abs"] {
			let data = write(Some(b"0500"), &[Entry::new(bad, 8, 0, 0, b"")]).unwrap();
			assert!(matches!(parse(&data), Err(Error::Container { .. })), "{bad:?}");
		}
	}

	#[test]
	fn huge_sizes_do_not_overflow() {
		let mut data = sample();
		let eocd = data.len() - 22;
		let cd = u32_at(&data, eocd + 16) as usize;
		data[cd + 20..cd + 24].copy_from_slice(&u32::MAX.to_le_bytes());
		data[cd + 42..cd + 46].copy_from_slice(&u32::MAX.to_le_bytes());
		assert!(parse(&data).is_err());
		data[eocd + 12..eocd + 20].copy_from_slice(&[0xff; 8]);
		assert!(parse(&data).is_err());
	}
}
