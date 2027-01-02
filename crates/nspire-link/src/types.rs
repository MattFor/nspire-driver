//! Data types shared by the library, the daemon, the filesystem and the CLI.

use std::time::SystemTime;

use crate::transport::Family;

/// Progress of a transfer, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
	/// Bytes transferred so far.
	pub done: u64,
	/// Total bytes in the transfer.
	pub total: u64,
}

/// File or directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EntryKind {
	/// A regular file (normally a .tns document).
	File,
	/// A folder.
	Directory,
}

/// One directory entry or the attributes of one path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
	/// Name without any directory part.
	pub name: String,
	/// File or directory.
	pub kind: EntryKind,
	/// Size in bytes (0 for directories).
	pub size: u64,
	/// Last modification time, or `None` when the calculator's clock value is not a plausible calendar time.
	/// Handhelds whose clock was never set count seconds since their last reboot (protocol.md §12.8); values
	/// before 2007-01-01 are reported as `None`.
	pub modified: Option<SystemTime>,
}

/// A four-part version number such as OS 6.4.0.74.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Version {
	/// Major.
	pub major: u8,
	/// Minor.
	pub minor: u8,
	/// Patch.
	pub patch: u8,
	/// Build.
	pub build: u16,
}

/// Battery state as reported by the calculator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Battery {
	/// Powered and healthy.
	Ok,
	/// Low.
	Low,
	/// A value this library does not know how to interpret.
	Unknown(u8),
}

/// Device information (service 0x4020).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
	/// User-visible calculator name, e.g. "TI-Nspire CX II CAS".
	pub name: String,
	/// Unique electronic ID ("serial number").
	pub id: String,
	/// Raw hardware type byte.
	pub hardware_type: u8,
	/// Human-readable model derived from the hardware type and USB product ID.
	pub model: String,
	/// Whether the model has a CAS.
	pub cas: bool,
	/// Operating system version.
	pub os_version: Version,
	/// Boot1 version.
	pub boot1_version: Version,
	/// Boot2 version.
	pub boot2_version: Version,
	/// Free storage in bytes.
	pub free_storage: u64,
	/// Total storage in bytes.
	pub total_storage: u64,
	/// Free RAM in bytes.
	pub free_ram: u64,
	/// Total RAM in bytes.
	pub total_ram: u64,
	/// Battery state.
	pub battery: Battery,
	/// Whether the battery is charging.
	pub charging: bool,
	/// Screen width in pixels.
	pub lcd_width: u16,
	/// Screen height in pixels.
	pub lcd_height: u16,
	/// Screen bits per pixel.
	pub lcd_bpp: u8,
	/// File extension for OS images this calculator accepts, e.g. ".tcc2".
	pub os_extension: String,
	/// File extension for documents, e.g. ".tns".
	pub file_extension: String,
	/// Raw run level (normal OS vs maintenance/boot loader).
	pub run_level: u8,
	/// Link framing in use.
	pub family: Family,
	/// CX II extended device-info records `04`-`08` as `(record, bytes after the record byte)`. Record `04` holds the
	/// battery level ([`DeviceInfo::battery_percent`]); most of the rest is unknown (protocol.md §9.3). Empty on classic
	/// framing.
	pub extended_records: Vec<(u8, Vec<u8>)>,
}

impl DeviceInfo {
	/// Charge of the battery in percent, from record `04` of a CX II (protocol.md §9.3). `None` on classic framing and
	/// when the calculator sends no level.
	pub fn battery_percent(&self) -> Option<u8> {
		let (_, record) = self.extended_records.iter().find(|(r, _)| *r == 4)?;
		// Byte 0 is the version of the record, byte 1 the keypad. TI's software cuts a level above 100.
		match *record.get(2)? {
			level @ 0..=0x7F if record[0] < 0x80 => Some(level.min(100)),
			_ => None,
		}
	}
}

/// A decoded screenshot: `rgb` holds `width * height` pixels, 3 bytes each (R, G, B), row-major.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screenshot {
	/// Width in pixels.
	pub width: u16,
	/// Height in pixels.
	pub height: u16,
	/// Pixel data, 8-bit RGB.
	pub rgb: Vec<u8>,
}

impl Screenshot {
	/// Encode as an 8-bit RGB PNG.
	///
	/// ```
	/// let shot = nspire_link::Screenshot { width: 2, height: 1, rgb: vec![255, 0, 0, 0, 0, 255] };
	/// let png = shot.to_png().unwrap();
	/// assert_eq!(&png[1..4], b"PNG");
	/// ```
	#[cfg(feature = "png")]
	pub fn to_png(&self) -> std::io::Result<Vec<u8>> {
		let expected = usize::from(self.width) * usize::from(self.height) * 3;
		if self.rgb.len() != expected || expected == 0 {
			return Err(std::io::Error::new(
				std::io::ErrorKind::InvalidInput,
				format!(
					"{} bytes of pixels for a {}x{} image",
					self.rgb.len(),
					self.width,
					self.height
				),
			));
		}
		let mut out = Vec::new();
		let mut encoder = png::Encoder::new(&mut out, u32::from(self.width), u32::from(self.height));
		encoder.set_color(png::ColorType::Rgb);
		encoder.set_depth(png::BitDepth::Eight);
		let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
		writer.write_image_data(&self.rgb).map_err(std::io::Error::other)?;
		writer.finish().map_err(std::io::Error::other)?;
		Ok(out)
	}
}

/// One key press (service 0x4042): the ASCII value (0 for non-character keys), the keypad scan code and a
/// modifier (0 none, 3 shift, 4 ctrl). Named keys live in [`crate::keys`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
	/// ASCII value, or 0.
	pub ascii: u8,
	/// Keypad scan code.
	pub scancode: u8,
	/// Modifier: 0 none, 3 shift, 4 ctrl.
	pub modifier: u8,
}
