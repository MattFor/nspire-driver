//! Service message parsing (protocol.md §7, §9, §12): status codes, device information, directory entries.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::Error;
use crate::model;
use crate::path::read_cstr;
use crate::transport::Family;
use crate::types::{Battery, DeviceInfo, DirEntry, EntryKind, Version};

/// File-service command bytes (§12.1).
pub(crate) mod file {
	pub const PUT: u8 = 0x03;
	pub const OK: u8 = 0x04;
	pub const CONTENTS: u8 = 0x05;
	pub const GET: u8 = 0x07;
	pub const DELETE: u8 = 0x09;
	pub const NEW_FOLDER: u8 = 0x0A;
	pub const DELETE_FOLDER: u8 = 0x0B;
	pub const COPY: u8 = 0x0C;
	pub const DIR_INIT: u8 = 0x0D;
	pub const DIR_NEXT: u8 = 0x0E;
	pub const DIR_DONE: u8 = 0x0F;
	pub const DIR_ENTRY: u8 = 0x10;
	pub const ATTRIBUTES: u8 = 0x20;
	pub const RENAME: u8 = 0x21;
	/// Object type byte for documents.
	pub const DOCUMENT: u8 = 0x01;
	/// Object type byte for folders.
	pub const FOLDER: u8 = 0x03;
}

/// Status `00`: success.
pub(crate) const OK: u8 = 0x00;
/// Status `11`: no more directory entries.
pub(crate) const NO_MORE_ENTRIES: u8 = 0x11;
/// The host stops a download.
pub(crate) const CANCELLED: u8 = 0x0D;

/// The code of an `FF xx` status packet.
pub(crate) fn status(data: &[u8]) -> Option<u8> {
	match data {
		[0xFF, code, ..] => Some(*code),
		_ => None,
	}
}

/// Map a failure status to an error naming the operation and path (§7).
pub(crate) fn status_error(code: u8, op: &str, path: &str) -> Error {
	let at = |why: &str| {
		if path.is_empty() {
			format!("{op}: {why}")
		} else {
			format!("{op} {path}: {why}")
		}
	};
	match code {
		// TI: 01 is storage full; 02 is "unknown" for files but storage full for an OS install.
		0x01 | 0x02 => Error::StorageFull,
		0x04 => Error::Refused(at("OS installation failed (image corrupted or unsuitable)")),
		0x06 => Error::Refused(at("calculator out of memory")),
		0x07 => Error::InvalidPath(at("request too large")),
		0x09 => Error::NotFound(format!("{path} (parent folder)")),
		0x0A => Error::NotFound(path.to_owned()),
		0x0C => Error::IsDirectory(path.to_owned()),
		0x0D => Error::Refused(at("cancelled on the calculator")),
		0x0E => Error::CalculatorBusy(at("the calculator is busy")),
		0x0F => Error::InvalidPath(at("invalid name")),
		0x10 => Error::Protocol(at("not listing a directory")),
		0x12 => Error::AlreadyExists(path.to_owned()),
		0x13 => Error::InvalidPath(at("path too long")),
		0x14 => Error::InvalidPath(at("folders nested too deep")),
		0x15 => Error::InvalidPath(at("wrong extension (only .tns documents can be stored)")),
		0x16 => Error::InvalidPath(at("forbidden characters in the name")),
		0x18 => Error::NotEmpty(path.to_owned()),
		0x20 => Error::Refused(at("OS image type not recognised")),
		0x80 => Error::Refused(at("anti-downgrade protection refuses this OS version")),
		_ => Error::Refused(at(&format!("device error 0x{code:02X}"))),
	}
}

/// Map an OS-install failure status: TI reads some codes of this service differently from the file codes (§7).
pub(crate) fn install_error(code: u8) -> Error {
	let refused = |why: &str| Error::Refused(format!("install OS: {why}"));
	match code {
		0x01 => Error::Busy("install OS: the calculator is busy".into()),
		0x84 => Error::StorageFull,
		0x08 => refused("battery too low"),
		0x10 => refused("OS image corrupted or unsuitable"),
		0x86 => refused("calculator out of memory"),
		_ => status_error(code, "install OS", ""),
	}
}

/// Clock values before 2007-01-01 (the first Nspire) are not calendar times (§12.8).
const PLAUSIBLE_SINCE: u32 = 1_167_609_600;

pub(crate) fn mtime(secs: u32) -> Option<SystemTime> {
	(secs >= PLAUSIBLE_SINCE).then(|| UNIX_EPOCH + Duration::from_secs(u64::from(secs)))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
	let s = b.get(at..at + 4)?;
	Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be64(b: &[u8], at: usize) -> Option<u64> {
	Some(u64::from(be32(b, at)?) << 32 | u64::from(be32(b, at + 4)?))
}

/// A directory entry (§12.2): `10 00 n name… size mtime kind 00`, fixed fields parsed from the end.
pub(crate) fn parse_entry(d: &[u8]) -> Result<DirEntry, Error> {
	let bad = || Error::Protocol(format!("malformed directory entry of {} bytes", d.len()));
	let n = usize::from(*d.get(2).ok_or_else(bad)?);
	let entry = d.get(..n + 3).ok_or_else(bad)?;
	if entry.len() < 3 + 1 + 10 {
		return Err(bad());
	}
	let end = entry.len();
	let name = read_cstr(&entry[3..end - 10]);
	if name.is_empty() || name.contains('/') {
		return Err(Error::Protocol(format!("directory entry with name {name:?}")));
	}
	Ok(DirEntry {
		name,
		kind: if entry[end - 2] == 0 {
			EntryKind::File
		} else {
			EntryKind::Directory
		},
		size: u64::from(be32(entry, end - 10).ok_or_else(bad)?),
		modified: mtime(be32(entry, end - 6).ok_or_else(bad)?),
	})
}

/// An attributes reply (§12.3) after its `20` command byte: `size mtime is_dir 00`.
pub(crate) fn parse_attributes(d: &[u8], name: &str) -> Result<DirEntry, Error> {
	let (Some(size), Some(time), Some(&dir)) = (be32(d, 0), be32(d, 4), d.get(8)) else {
		return Err(Error::Protocol(format!("attributes reply of {} bytes", d.len())));
	};
	Ok(DirEntry {
		name: name.to_owned(),
		kind: if dir == 0 {
			EntryKind::File
		} else {
			EntryKind::Directory
		},
		size: u64::from(size),
		modified: mtime(time),
	})
}

pub(crate) fn version(b: &[u8]) -> Version {
	// Byte 1 packs minor*10 + patch on every OS that reports four parts (§9.2).
	Version {
		major: b[0],
		minor: b[1] / 10,
		patch: b[1] % 10,
		build: u16::from_be_bytes([b[2], b[3]]),
	}
}

/// Build [`DeviceInfo`] from records `01` (bytes after the record byte), `02` and `03`.
pub(crate) fn parse_info(
	r1: &[u8],
	r2: &[u8],
	r3: &[u8],
	family: Family,
	extended_records: Vec<(u8, Vec<u8>)>,
) -> Result<DeviceInfo, Error> {
	if r1.len() < 65 {
		return Err(Error::Protocol(format!(
			"device information record 01 of {} bytes",
			r1.len()
		)));
	}
	let be16 = |at: usize| u16::from_be_bytes([r1[at], r1[at + 1]]);
	let id = read_cstr(r1.get(82..).unwrap_or_default());
	let name = read_cstr(r2);
	let doc_ext = read_cstr(r3);
	let os_ext = read_cstr(r3.get(doc_ext.len() + 1..).unwrap_or_default());
	let hw_type = r1[64];
	let found = model::identify(model::product_id_of(&id), hw_type, &name, family);
	let (mut lcd_width, mut lcd_height, mut lcd_bpp) = (be16(58), be16(60), r1[62]);
	if let Some(m) = found.filter(|_| lcd_width == 0 || lcd_height == 0 || lcd_bpp == 0) {
		(lcd_width, lcd_height, lcd_bpp) = (m.lcd_width, m.lcd_height, m.screen.bpp());
	}
	Ok(DeviceInfo {
		model: found.map_or_else(
			|| {
				if name.is_empty() {
					"unknown TI-Nspire".into()
				} else {
					name.clone()
				}
			},
			|m| m.name.into(),
		),
		cas: if name.is_empty() {
			found.is_some_and(|m| m.cas)
		} else {
			name.contains("CAS")
		},
		id,
		hardware_type: hw_type,
		os_version: version(&r1[36..40]),
		boot1_version: version(&r1[40..44]),
		boot2_version: version(&r1[44..48]),
		free_storage: be64(r1, 0).unwrap_or_default(),
		total_storage: be64(r1, 8).unwrap_or_default(),
		free_ram: be64(r1, 16).unwrap_or_default(),
		total_ram: be64(r1, 24).unwrap_or_default(),
		battery: match r1[32] {
			0x7F => Battery::Ok,
			0x01 | 0xF1 => Battery::Low,
			v => Battery::Unknown(v),
		},
		charging: r1[33] != 0 || r1[34] != 0,
		lcd_width,
		lcd_height,
		lcd_bpp,
		os_extension: if os_ext.is_empty() {
			found.map(|m| m.os_extension.to_owned()).unwrap_or_default()
		} else {
			os_ext
		},
		file_extension: if doc_ext.is_empty() { ".tns".into() } else { doc_ext },
		run_level: r1[53],
		name,
		family,
		extended_records,
	})
}

#[cfg(test)]
pub(crate) mod tests {
	use super::*;

	#[test]
	fn status_codes() {
		assert_eq!(status(&[0xFF, 0x00]), Some(0));
		assert_eq!(status(&[0xFF, 0x0A]), Some(0x0A));
		assert_eq!(status(&[0xFF]), None);
		assert_eq!(status(&[0x04]), None);
		assert_eq!(status(&[]), None);
		let p = "/a/b.tns";
		assert!(matches!(status_error(0x0A, "read", p), Error::NotFound(s) if s == p));
		assert!(matches!(status_error(0x09, "write", p), Error::NotFound(s) if s.contains("parent")));
		assert!(matches!(status_error(0x0C, "delete", p), Error::IsDirectory(_)));
		assert!(matches!(status_error(0x12, "mkdir", p), Error::AlreadyExists(_)));
		assert!(matches!(status_error(0x18, "rmdir", p), Error::NotEmpty(_)));
		for c in [0x07, 0x0F, 0x13, 0x14, 0x15, 0x16] {
			assert!(
				matches!(status_error(c, "x", p), Error::InvalidPath(m) if m.contains(p)),
				"{c:02x}"
			);
		}
		assert!(matches!(status_error(0x02, "x", p), Error::StorageFull));
		// Codes from TI's status table.
		assert!(matches!(status_error(0x01, "write", p), Error::StorageFull));
		assert!(matches!(status_error(0x0E, "write", p), Error::CalculatorBusy(m) if m.contains(p)));
		assert!(status_error(0x14, "write", p).to_string().contains("too deep"));
		assert!(matches!(install_error(0x01), Error::Busy(_)));
		assert!(install_error(0x08).to_string().contains("battery"));
		assert!(matches!(install_error(0x10), Error::Refused(_)));
		assert!(matches!(install_error(0x02), Error::StorageFull));
		assert!(matches!(install_error(0x80), Error::Refused(m) if m.contains("downgrade")));
		for c in [0x04, 0x20, 0x80] {
			assert!(matches!(status_error(c, "install OS", ""), Error::Refused(_)));
		}
		assert!(matches!(status_error(0x10, "list", p), Error::Protocol(_)));
		let e = status_error(0x77, "copy", p).to_string();
		assert!(e.contains("0x77") && e.contains(p), "{e}");
	}

	#[test]
	fn entries_from_fixtures() {
		// §15.4, data parts after the NavNet header.
		let school = [
			0x10, 0x00, 0x13, 0x53, 0x63, 0x68, 0x6f, 0x6f, 0x6c, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01, 0x6f, 0x01, 0x00,
		];
		let e = parse_entry(&school).unwrap();
		assert_eq!(
			(e.name.as_str(), e.kind, e.size, e.modified),
			("School", EntryKind::Directory, 0, None)
		);
		let themes = [
			0x10, 0x00, 0x15, 0x74, 0x68, 0x65, 0x6d, 0x65, 0x73, 0x2e, 0x63, 0x73, 0x76, 0x00, 0, 0, 0, 0xbf, 0, 0, 0,
			0x0b, 0x00, 0x00,
		];
		let e = parse_entry(&themes).unwrap();
		assert_eq!((e.name.as_str(), e.kind, e.size), ("themes.csv", EntryKind::File, 191));
	}

	#[test]
	fn entries_reject_garbage() {
		for d in [
			&[][..],
			&[0x10],
			&[0x10, 0, 50, 1, 2, 3],
			&[0x10, 0, 4, 0, 0, 0, 0],
			&[0x10, 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
		] {
			assert!(parse_entry(d).is_err(), "{d:?}");
		}
		let slash = [0x10, 0, 13, b'a', b'/', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
		assert!(parse_entry(&slash).is_err());
	}

	#[test]
	fn attributes() {
		let a = parse_attributes(&[0, 0, 8, 0x25, 0x6A, 0xFC, 0xD1, 0x97, 0, 0], "x.tns").unwrap();
		assert_eq!(a.size, 2085);
		assert_eq!(a.kind, EntryKind::File);
		assert_eq!(a.modified, Some(UNIX_EPOCH + Duration::from_secs(0x6AFC_D197)));
		assert!(parse_attributes(&[0; 8], "x").is_err());
		assert_eq!(
			parse_attributes(&[0, 0, 0, 0, 0, 0, 0, 0, 1, 0], "/").unwrap().kind,
			EntryKind::Directory
		);
	}

	#[test]
	fn mtime_plausibility() {
		assert_eq!(mtime(5240), None);
		assert_eq!(mtime(69), None);
		assert!(mtime(PLAUSIBLE_SINCE).is_some());
	}

	/// Record 01 of §15.2 (IDs zeroed), after the record byte.
	pub(crate) fn record01_fixture() -> Vec<u8> {
		let hex = "00 00 00 00 05 84 a8 00 00 00 00 00 05 c6 00 00 00 00 00 00 01 ea 61 14 00 00 00 00 02 1f fc 78 \
			ff 01 00 20 06 28 00 4a 05 00 00 2a 06 14 00 07 00 00 00 04 00 04 00 00 00 00 01 40 00 f0 10 01 1c \
			30 30 30 30 30 30 30 30 30 30 30 30 30 30 30 30 00 31 43 30 30 30 30 30 30 30 30 30 30 30 30 30 30 \
			30 30 30 30 30 30 30 30 30 30 30 00";
		hex.split_whitespace()
			.map(|h| u8::from_str_radix(h, 16).unwrap())
			.collect()
	}

	#[test]
	fn record01() {
		let r1 = record01_fixture();
		assert_eq!(r1.len(), 110);
		let info = parse_info(&r1, b"TI-Nspire CX II CAS\0", b".tns\0.tcc2\0", Family::CxII, vec![]).unwrap();
		assert_eq!(info.free_storage, 92_579_840);
		assert_eq!(info.total_storage, 96_862_208);
		assert_eq!(info.free_ram, 32_137_492);
		assert_eq!(info.total_ram, 35_650_680);
		assert_eq!(info.battery, Battery::Unknown(0xFF));
		assert!(info.charging);
		assert_eq!(info.battery_percent(), None);
		let level = |record: &[u8]| {
			let info = parse_info(
				&r1,
				b"\0",
				b"\0",
				Family::CxII,
				vec![(5, vec![0; 6]), (4, record.to_vec())],
			);
			info.unwrap().battery_percent()
		};
		// §9.3: version, keypad, level, charging, cradle (attached, type, level, charging)
		assert_eq!(level(&[2, 4, 100, 1, 0, 0xFF, 0xFF, 0]), Some(100));
		assert_eq!(level(&[2, 4, 37, 0, 0, 0xFF, 0xFF, 0]), Some(37));
		assert_eq!(level(&[2, 4, 0, 0, 0, 0xFF, 0xFF, 0]), Some(0));
		assert_eq!(level(&[2, 4, 101, 0, 0, 0xFF, 0xFF, 0]), Some(100));
		assert_eq!(level(&[2, 4, 0xFF, 1, 0, 0xFF, 0xFF, 0]), None);
		assert_eq!(level(&[2, 4]), None);
		assert_eq!(level(&[]), None);
		assert_eq!(
			info.os_version,
			Version {
				major: 6,
				minor: 4,
				patch: 0,
				build: 74
			}
		);
		assert_eq!(
			info.boot1_version,
			Version {
				major: 5,
				minor: 0,
				patch: 0,
				build: 42
			}
		);
		assert_eq!(
			info.boot2_version,
			Version {
				major: 6,
				minor: 2,
				patch: 0,
				build: 7
			}
		);
		assert_eq!((info.lcd_width, info.lcd_height, info.lcd_bpp), (320, 240, 16));
		assert_eq!(info.hardware_type, 0x1C);
		assert_eq!(info.run_level, 4);
		assert_eq!(info.id, format!("1C{}", "0".repeat(25)));
		assert_eq!(info.model, "TI-Nspire CX II CAS");
		assert!(info.cas);
		assert_eq!(
			(info.file_extension.as_str(), info.os_extension.as_str()),
			(".tns", ".tcc2")
		);
		assert!(parse_info(&r1[..64], b"", b"", Family::CxII, vec![]).is_err());
		// Truncated after the fixed fields: IDs are empty, nothing panics.
		let short = parse_info(&r1[..65], b"", b"", Family::Classic, vec![]).unwrap();
		assert_eq!(short.id, "");
	}

	proptest::proptest! {
		#[test]
		fn parsers_never_panic(a in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..300),
			b in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..40)) {
			let _ = parse_entry(&a);
			let _ = parse_attributes(&a, "x");
			let _ = parse_info(&a, &b, &b, Family::CxII, vec![]);
		}
	}
}
