//! OS image headers and integrity (docs/os-updates.md, "Image formats").
//!
//! - CX II (`.tcc2`, `.tco2`, `.tct2`): a ZIP archive whose first entry, `manifest.txt`, starts with
//!   `# TI-Nspire.<ext>` and the version (`6.40.74` = 6.4.0.74), followed by SHA-256 sums of the other entries;
//!   `manifest.sig` and `manifest.cer` sign it and the handheld checks them.
//! - Earlier models: a text line `TI-Nspire.<ext> <version> <total size> 0`, a `__RES__` line, `0x1A`, then a ZIP.
//! - The simulator's images (`nspire_sim::os_image`): `TI-Nspire.<ext> <a.b.c.d>` and a NUL.

use std::borrow::Cow;

use nspire_link::Version;

use crate::Error;

/// What an OS image says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ImageInfo {
	/// OS extension with the dot, lower case: `.tcc2`.
	pub extension: String,
	/// OS version.
	pub version: Version,
}

/// Read the extension and version from an image header; `None` if it is not a TI-Nspire OS image this crate knows.
///
/// ```
/// let info = nspire_update::image_info(b"TI-Nspire.tcc 4.55.79 13784836 0\n").unwrap();
/// assert_eq!(info.extension, ".tcc");
/// assert_eq!(nspire_update::version_string(info.version), "4.5.5.79");
/// ```
pub fn image_info(image: &[u8]) -> Option<ImageInfo> {
	if let Some(rest) = image.strip_prefix(b"TI-Nspire") {
		let line = &rest[..rest.len().min(128)];
		let end = line.iter().position(|&b| b == b'\n' || b == 0).unwrap_or(line.len());
		let mut words = std::str::from_utf8(&line[..end]).ok()?.split_whitespace();
		return info(words.next()?, words.next()?);
	}
	let mut at = 0;
	let manifest = loop {
		let (entry, next) = entry_at(image, at).ok()??;
		if entry.name == "manifest.txt" {
			break entry;
		}
		at = next;
	};
	let text = content(&manifest).ok()?;
	let mut lines = std::str::from_utf8(&text).ok()?.lines();
	let ext = lines
		.next()?
		.trim()
		.strip_prefix('#')?
		.trim()
		.strip_prefix("TI-Nspire")?;
	info(ext, lines.next()?.trim())
}

fn info(ext: &str, version: &str) -> Option<ImageInfo> {
	if ext.len() < 2 || !ext.starts_with('.') || !ext[1..].bytes().all(|b| b.is_ascii_alphanumeric()) {
		return None;
	}
	Some(ImageInfo {
		extension: ext.to_ascii_lowercase(),
		version: parse_version(version)?,
	})
}

/// `6.4.0.74`, or TI's three-part file form `6.40.74` (minor × 10 + patch, as in device information).
pub fn parse_version(text: &str) -> Option<Version> {
	let parts: Vec<u16> = text.trim().split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
	let (major, minor, patch, build) = match parts[..] {
		[a, b, c, d] => (a, b, c, d),
		[a, mp, d] => (a, mp / 10, mp % 10, d),
		_ => return None,
	};
	Some(Version {
		major: u8::try_from(major).ok()?,
		minor: u8::try_from(minor).ok()?,
		patch: u8::try_from(patch).ok()?,
		build,
	})
}

/// Check what the image itself can prove: the total size a classic header states, and the ZIP archive inside,
/// which must have exactly TI's layout (see [`verify_zip`]). Anything else fails, except the simulator's
/// header-only images in builds with the `test-server` feature.
pub(crate) fn verify_content(image: &[u8]) -> Result<(), Error> {
	let start = if image.starts_with(b"PK\x03\x04") {
		0
	} else if image.starts_with(b"TI-Nspire") {
		let head = &image[..image.len().min(512)];
		let line_end = head.iter().position(|&b| b == b'\n' || b == 0).unwrap_or(0);
		let stated = std::str::from_utf8(&head[..line_end])
			.ok()
			.and_then(|line| line.split_whitespace().nth(2))
			.and_then(|s| s.parse::<u64>().ok());
		if let Some(size) = stated
			&& size != image.len() as u64
		{
			return Err(Error::Corrupt(format!(
				"the image header states {size} bytes but the file has {}",
				image.len()
			)));
		}
		match find(head, b"\x1aPK\x03\x04") {
			Some(at) => at + 1,
			None if cfg!(feature = "test-server") => return Ok(()),
			None => return Err(Error::Corrupt("the image holds no archive after its header".into())),
		}
	} else {
		return Err(Error::Corrupt("not a TI-Nspire OS image".into()));
	};
	verify_zip(image, start).map_err(Error::Corrupt)
}

/// The ZIP archive at byte `start` of `image`, as every TI image has it (6.3/6.4 CX II, 4.5.5 CX, 3.2 CM): entries
/// stored or deflated, back to back from `start`; then a central directory listing exactly those entries in
/// that order, with offsets counted from `start`; then the end record as the last 22 bytes (no comment). Every
/// entry's CRC-32 must match. A cut-short, padded or otherwise different archive fails.
fn verify_zip(image: &[u8], start: usize) -> Result<(), String> {
	let truncated = || "the image's archive is truncated".to_owned();
	let le = |at: usize, n: usize| -> Result<usize, String> {
		let b = image.get(at..at + n).ok_or_else(truncated)?;
		Ok(b.iter().rev().fold(0, |v, &x| v << 8 | usize::from(x)))
	};
	let eocd = image
		.len()
		.checked_sub(22)
		.filter(|&at| at >= start && le(at, 4) == Ok(0x0605_4b50))
		.ok_or("the image's archive has no end record (cut short?)")?;
	let (entries, cd_size, cd_offset) = (le(eocd + 10, 2)?, le(eocd + 12, 4)?, le(eocd + 16, 4)?);
	if le(eocd + 4, 4)? != 0 || le(eocd + 8, 2)? != entries || le(eocd + 20, 2)? != 0 {
		return Err("the image's archive spans several parts or has a comment".into());
	}
	let cd_start = eocd
		.checked_sub(cd_size)
		.filter(|&at| at.checked_sub(start) == Some(cd_offset))
		.ok_or("the image's central directory is not where its end record says")?;
	let (mut local, mut central) = (start, cd_start);
	for _ in 0..entries {
		let damaged = || format!("the image's central directory is damaged at byte {central}");
		if le(central, 4)? != 0x0201_4b50 || le(central + 34, 2)? != 0 || start + le(central + 42, 4)? != local {
			return Err(damaged());
		}
		let (name_len, extra_len, comment_len) = (le(central + 28, 2)?, le(central + 30, 2)?, le(central + 32, 2)?);
		let listed_name = image.get(central + 46..central + 46 + name_len).ok_or_else(truncated)?;
		let Some((e, next)) = entry_at(image, local)? else {
			return Err(format!(
				"the image's archive has an entry of an unsupported kind at byte {local}"
			));
		};
		let agrees = e.name.as_bytes() == listed_name
			&& usize::from(e.method) == le(central + 10, 2)?
			&& e.crc as usize == le(central + 16, 4)?
			&& e.data.len() == le(central + 20, 4)?
			&& e.size == le(central + 24, 4)?;
		if !agrees || le(central + 8, 2)? & 0x0009 != 0 || !matches!(e.method, 0 | 8) {
			return Err(format!(
				"{} inside the image is of an unsupported kind or disagrees with the central directory",
				e.name
			));
		}
		let data = content(&e)?;
		if data.len() != e.size || crc32fast::hash(&data) != e.crc {
			return Err(format!("{} inside the image fails its CRC check", e.name));
		}
		local = next;
		central += 46 + name_len + extra_len + comment_len;
	}
	if local != cd_start || central != eocd {
		return Err("the image's archive holds data its central directory does not list".into());
	}
	Ok(())
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
	hay.windows(needle.len()).position(|w| w == needle)
}

struct Entry<'a> {
	name: &'a str,
	method: u16,
	crc: u32,
	size: usize,
	data: &'a [u8],
}

/// The entry at byte `at` of a ZIP archive and where the next one starts; `None` at the central directory or at
/// an entry whose sizes follow its data (a data descriptor: no TI image has one, and [`verify_zip`] refuses it).
fn entry_at(zip: &[u8], at: usize) -> Result<Option<(Entry<'_>, usize)>, String> {
	let u16_at = |off: usize| {
		zip.get(at + off..at + off + 2)
			.map(|b| u16::from_le_bytes([b[0], b[1]]))
	};
	let u32_at = |off: usize| {
		zip.get(at + off..at + off + 4)
			.map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
	};
	let truncated = || "the image's archive is truncated".to_owned();
	match u32_at(0).ok_or_else(truncated)? {
		0x0403_4b50 => {}
		0x0201_4b50 => return Ok(None),
		_ => return Err(format!("the image's archive is damaged at byte {at}")),
	}
	if u16_at(6).ok_or_else(truncated)? & 8 != 0 {
		return Ok(None);
	}
	let size = |off| u32_at(off).map(|v| v as usize).ok_or_else(truncated);
	let name_len = usize::from(u16_at(26).ok_or_else(truncated)?);
	let start = at + 30 + name_len + usize::from(u16_at(28).ok_or_else(truncated)?);
	let end = start.checked_add(size(18)?).ok_or_else(truncated)?;
	let entry = Entry {
		name: zip
			.get(at + 30..at + 30 + name_len)
			.and_then(|n| std::str::from_utf8(n).ok())
			.ok_or_else(truncated)?,
		method: u16_at(8).ok_or_else(truncated)?,
		crc: u32_at(14).ok_or_else(truncated)?,
		size: size(22)?,
		data: zip.get(start..end).ok_or_else(truncated)?,
	};
	Ok(Some((entry, end)))
}

/// Largest entry inflated from an image: TI's whole images are under 64 MiB, and a header may claim up to 4 GiB.
const MAX_INFLATE: usize = 64 << 20;

fn content<'a>(e: &Entry<'a>) -> Result<Cow<'a, [u8]>, String> {
	match e.method {
		0 => Ok(Cow::Borrowed(e.data)),
		8 => miniz_oxide::inflate::decompress_to_vec_with_limit(e.data, e.size.min(MAX_INFLATE))
			.map(Cow::Owned)
			.map_err(|_| format!("{} inside the image does not decompress", e.name)),
		m => Err(format!("{}: unknown compression method {m}", e.name)),
	}
}

/// Test images in TI's real layouts (no TI code: placeholder entries).
#[cfg(any(test, feature = "test-server"))]
pub mod fake {
	use nspire_link::Version;

	/// A ZIP archive in TI's layout; `method` 8 deflates the entries.
	pub(super) fn zip(entries: &[(&str, &[u8])], method: u16) -> Vec<u8> {
		let (mut out, mut cd) = (Vec::new(), Vec::new());
		for (name, data) in entries {
			let packed = if method == 8 {
				miniz_oxide::deflate::compress_to_vec(data, 6)
			} else {
				data.to_vec()
			};
			// Version, flags, method, time, date, CRC, sizes, name and extra lengths: alike in both headers.
			let common = [
				&[0x14, 0, 0, 0][..],
				&method.to_le_bytes(),
				&[0; 4],
				&crc32fast::hash(data).to_le_bytes(),
				&(packed.len() as u32).to_le_bytes(),
				&(data.len() as u32).to_le_bytes(),
				&(name.len() as u16).to_le_bytes(),
				&[0, 0],
			]
			.concat();
			cd.extend(
				[
					&b"PK\x01\x02\x14\x00"[..],
					&common,
					&[0; 10],
					&(out.len() as u32).to_le_bytes(),
				]
				.concat(),
			);
			cd.extend(name.as_bytes());
			out.extend([&b"PK\x03\x04"[..], &common, name.as_bytes(), &packed].concat());
		}
		let n = (entries.len() as u16).to_le_bytes();
		let end = [
			&b"PK\x05\x06\0\0\0\0"[..],
			&n,
			&n,
			&(cd.len() as u32).to_le_bytes(),
			&(out.len() as u32).to_le_bytes(),
			&[0, 0],
		]
		.concat();
		out.extend(cd);
		out.extend(end);
		out
	}

	fn file_version(v: Version) -> String {
		format!("{}.{}{}.{}", v.major, v.minor, v.patch, v.build)
	}

	/// A CX II image: `manifest.txt` naming `ext` (`.tcc2`) and `v`, then `TI-Nspire.img` of `payload` bytes.
	pub fn cx2(ext: &str, v: Version, payload: usize) -> Vec<u8> {
		let manifest = format!("# TI-Nspire{ext} \r\n{} \r\n5.00.0 \r\n \r\n", file_version(v));
		let img: Vec<u8> = (0..payload).map(|i| (i * 13 + 5) as u8).collect();
		zip(&[("manifest.txt", manifest.as_bytes()), ("TI-Nspire.img", &img)], 0)
	}

	/// A pre-CX II image: the text header with the total size, then a ZIP.
	pub fn classic(ext: &str, v: Version, payload: usize) -> Vec<u8> {
		let img: Vec<u8> = (0..payload).map(|i| (i * 13 + 5) as u8).collect();
		let body = zip(&[("TI-Nspire.img", &img)], 0);
		let header = |total: usize| {
			let fv = file_version(v);
			format!("TI-Nspire{ext} {fv} {total} 0\n__RES__ {fv} 0  1\n\x1a")
		};
		let mut total = header(0).len() + body.len();
		total = header(total).len() + body.len();
		let mut out = header(total).into_bytes();
		out.extend(body);
		out
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn v(a: u8, b: u8, c: u8, d: u16) -> Version {
		Version {
			major: a,
			minor: b,
			patch: c,
			build: d,
		}
	}

	#[test]
	fn versions() {
		assert_eq!(parse_version("6.4.0.74"), Some(v(6, 4, 0, 74)));
		assert_eq!(parse_version(" 6.40.74 "), Some(v(6, 4, 0, 74)));
		assert_eq!(parse_version("4.55.79"), Some(v(4, 5, 5, 79)));
		assert_eq!(parse_version("3.20.1219"), Some(v(3, 2, 0, 1219)));
		assert_eq!(parse_version("6.4"), None);
		assert_eq!(parse_version("6.4.0.74.1"), None);
		assert_eq!(parse_version("300.1.1.1"), None);
		assert_eq!(parse_version("6.x.0.1"), None);
		assert_eq!(parse_version(""), None);
	}

	#[test]
	fn headers_of_every_layout() {
		let info = |b: &[u8]| image_info(b).map(|i| (i.extension, i.version));
		// The first bytes of TI's files (6.3.0.119 .tcc2 is a ZIP and built below; these are verbatim).
		assert_eq!(
			info(b"TI-Nspire.tcc 4.55.79 13784836 0\n__RES__ 4.55.79 0  1319169\n\x1aPK"),
			Some((".tcc".into(), v(4, 5, 5, 79)))
		);
		assert_eq!(
			info(b"TI-Nspire.tmc 3.20.1219 11123901 0\n__RES__"),
			Some((".tmc".into(), v(3, 2, 0, 1219)))
		);
		// The simulator's convention.
		assert_eq!(
			info(b"TI-Nspire.tcc2 6.4.0.74\0rest"),
			Some((".tcc2".into(), v(6, 4, 0, 74)))
		);
		assert_eq!(
			info(b"TI-Nspire.TCO 3.6.0.546 more"),
			Some((".tco".into(), v(3, 6, 0, 546)))
		);
		assert_eq!(
			info(&fake::cx2(".tct2", v(6, 3, 0, 119), 10)),
			Some((".tct2".into(), v(6, 3, 0, 119)))
		);
		assert_eq!(
			info(&fake::classic(".tco", v(4, 5, 5, 79), 10)),
			Some((".tco".into(), v(4, 5, 5, 79)))
		);
		for bad in [
			&b"TI-Nspire.tcc2\0"[..],
			b"TI-Nspire.tcc2 6.4\0",
			b"TI-Nspire tcc2 6.4.0.74",
			b"TI-Nspire./x 6.4.0.74",
			b"PK\x03\x04",
			b"garbage",
			b"",
		] {
			assert_eq!(info(bad), None, "{:?}", String::from_utf8_lossy(bad));
		}
	}

	#[test]
	fn content_checks() {
		let good = fake::cx2(".tcc2", v(6, 4, 0, 74), 3000);
		verify_content(&good).unwrap();
		let at = good.len() - 300;
		let mut flipped = good.clone();
		flipped[at] ^= 1;
		assert!(matches!(verify_content(&flipped), Err(Error::Corrupt(m)) if m.contains("TI-Nspire.img")));
		// Cut short anywhere (inside the central directory or the end record too), or padded: refused.
		for cut in [1, 10, 21, 22, 30, 60, 100, 2000] {
			let r = verify_content(&good[..good.len() - cut]);
			assert!(matches!(r, Err(Error::Corrupt(_))), "cut by {cut}: {r:?}");
		}
		let mut padded = good.clone();
		padded.push(0);
		assert!(verify_content(&padded).is_err());

		let classic = fake::classic(".tco", v(4, 5, 5, 79), 3000);
		verify_content(&classic).unwrap();
		assert!(
			matches!(verify_content(&classic[..classic.len() - 1]), Err(Error::Corrupt(m)) if m.contains("states"))
		);
		let mut flipped = classic.clone();
		flipped[200] ^= 1;
		assert!(verify_content(&flipped).is_err());

		// The simulator's header-only images pass only in test builds; anything else never.
		assert_eq!(
			verify_content(b"TI-Nspire.tcc2 6.4.0.74\0filler").is_ok(),
			cfg!(feature = "test-server")
		);
		assert!(verify_content(b"anything").is_err());
		assert!(verify_content(b"<!doctype html><title>404</title>").is_err());
	}

	#[test]
	fn damaged_images_never_panic() {
		// Downloads and user-chosen files are untrusted: every flipped byte and every cut must end in a result.
		for good in [
			fake::cx2(".tcc2", v(6, 4, 0, 74), 300),
			fake::classic(".tco", v(4, 5, 5, 79), 300),
		] {
			for at in 0..good.len() {
				for bits in [0x01, 0x80, 0xFF] {
					let mut bad = good.clone();
					bad[at] ^= bits;
					let _ = (image_info(&bad), verify_content(&bad));
				}
				let _ = (image_info(&good[..at]), verify_content(&good[..at]));
			}
		}
	}

	#[test]
	fn inflating_stops_at_the_cap() {
		let bomb = miniz_oxide::deflate::compress_to_vec(&vec![0u8; MAX_INFLATE + 1], 6);
		let e = Entry {
			name: "TI-Nspire.img",
			method: 8,
			crc: 0,
			size: u32::MAX as usize,
			data: &bomb,
		};
		assert!(content(&e).is_err());
	}

	#[test]
	fn every_directory_byte_counts() {
		let data = vec![7u8; 500];
		let good = fake::zip(&[("a.bin", &data)], 0);
		verify_content(&good).unwrap();
		let cd = good.len() - 22 - 51;
		for at in cd..good.len() {
			let mut flipped = good.clone();
			flipped[at] ^= 1;
			// Made-by and needed version, the high flag byte, time and date, file attributes: not compared.
			let ignored = at < good.len() - 22 && matches!(at - cd, 4..=7 | 9 | 12..=15 | 36..=41);
			assert_eq!(
				verify_content(&flipped).is_ok(),
				ignored,
				"byte {} of the directory",
				at - cd
			);
		}
	}

	#[test]
	fn archive_structure() {
		let data = vec![7u8; 5000];
		let deflated = fake::zip(&[("a.bin", &data), ("b.bin", b"second")], 8);
		verify_content(&deflated).unwrap();
		let mut flipped = deflated.clone();
		flipped[60] ^= 0xFF;
		assert!(verify_content(&flipped).is_err());

		// Sizes in a trailing data descriptor, an unknown compression method, encryption: refused, even when
		// both headers agree.
		let good = fake::zip(&[("a.bin", &data)], 0);
		let cd = good.len() - 22 - 51;
		for (local, central, value) in [(6, 8, 8u8), (8, 10, 12), (6, 8, 1)] {
			let mut odd = good.clone();
			odd[local] = value;
			odd[cd + central] = value;
			let r = verify_content(&odd);
			assert!(matches!(r, Err(Error::Corrupt(_))), "{value}: {r:?}");
		}
		// An entry the central directory does not list.
		let mut hidden = fake::zip(&[("a.bin", &data), ("b.bin", b"x")], 0);
		let end = hidden.len() - 22;
		hidden[end + 8] = 1;
		hidden[end + 10] = 1;
		assert!(matches!(verify_content(&hidden), Err(Error::Corrupt(m)) if m.contains("does not list")));
	}
}
