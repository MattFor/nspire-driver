//! Every TI-Nspire USB product ID and handheld model (protocol.md §2.1-2.2).
//!
//! ```
//! use nspire_link::model;
//!
//! let usb = model::usb_product(0xE022).unwrap();
//! assert_eq!(usb.kind, model::UsbKind::Handheld);
//!
//! // Product ID 0x1C (first two hex digits of the device ID) is a CX II CAS or CX II-T CAS.
//! let m = model::identify(Some(0x1C), 0x1C, "TI-Nspire CX II CAS", nspire_link::Family::CxII).unwrap();
//! assert!(m.cas);
//! assert_eq!(m.os_extension, ".tcc2");
//! ```

use crate::transport::Family;

/// Texas Instruments' USB vendor ID.
pub const VENDOR_ID: u16 = 0x0451;
/// USB product ID of every pre-CX II handheld.
pub const PID_CLASSIC: u16 = 0xE012;
/// USB product ID of the CX II family.
pub const PID_CX_II: u16 = 0xE022;

/// What a TI USB product ID is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum UsbKind {
	/// A handheld this library talks to.
	Handheld,
	/// Nspire-family hardware whose link protocol is unknown (cradles, access points, prototypes).
	Accessory,
	/// Another TI product that must not be mistaken for an Nspire.
	Other,
}

/// One TI USB product ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct UsbProduct {
	/// USB product ID (vendor [`VENDOR_ID`]).
	pub pid: u16,
	/// What the ID is used by.
	pub name: &'static str,
	/// Handheld, accessory or other product.
	pub kind: UsbKind,
}

/// Known TI product IDs (§2.1).
pub const USB_PRODUCTS: &[UsbProduct] = &[
	UsbProduct {
		pid: 0xE001,
		name: "TI SilverLink cable",
		kind: UsbKind::Other,
	},
	UsbProduct {
		pid: 0xE003,
		name: "TI-84 Plus",
		kind: UsbKind::Other,
	},
	UsbProduct {
		pid: 0xE004,
		name: "TI-89 Titanium (or a Nspire in TI-84 keypad mode)",
		kind: UsbKind::Other,
	},
	UsbProduct {
		pid: 0xE008,
		name: "TI-84 Plus Silver Edition / CE",
		kind: UsbKind::Other,
	},
	UsbProduct {
		pid: 0xE011,
		name: "TI-Nspire CAS+ prototype",
		kind: UsbKind::Accessory,
	},
	UsbProduct {
		pid: PID_CLASSIC,
		name: "TI-Nspire handheld",
		kind: UsbKind::Handheld,
	},
	UsbProduct {
		pid: 0xE013,
		name: "TI-Navigator Network Bridge",
		kind: UsbKind::Accessory,
	},
	UsbProduct {
		pid: 0xE01C,
		name: "TI-Nspire Lab Cradle / Datatracker Cradle",
		kind: UsbKind::Accessory,
	},
	UsbProduct {
		pid: 0xE01E,
		name: "TI-Nspire CX Navigator Access Point",
		kind: UsbKind::Accessory,
	},
	UsbProduct {
		pid: 0xE01F,
		name: "TI-Python adapter (firmware mode)",
		kind: UsbKind::Other,
	},
	UsbProduct {
		pid: 0xE020,
		name: "TI-Python adapter",
		kind: UsbKind::Other,
	},
	UsbProduct {
		pid: PID_CX_II,
		name: "TI-Nspire CX II handheld",
		kind: UsbKind::Handheld,
	},
];

/// Range of product IDs the Nspire family uses; unknown IDs inside it are tried as handhelds (with a warning).
pub const NSPIRE_PID_RANGE: std::ops::RangeInclusive<u16> = 0xE010..=0xE03F;

/// Look up a TI product ID.
pub fn usb_product(pid: u16) -> Option<&'static UsbProduct> {
	USB_PRODUCTS.iter().find(|p| p.pid == pid)
}

/// Whether a host should try to talk to this product ID: the two handheld IDs, and unknown IDs in
/// [`NSPIRE_PID_RANGE`].
pub fn is_candidate(vendor_id: u16, pid: u16) -> bool {
	vendor_id == VENDOR_ID
		&& match usb_product(pid) {
			Some(p) => p.kind == UsbKind::Handheld,
			None => NSPIRE_PID_RANGE.contains(&pid),
		}
}

/// Framing for a product ID in its native USB configuration: NNSE for the CX II ID, classic for the older ID.
/// Unknown IDs above the CX II's are assumed to be newer NNSE devices.
pub fn native_family(pid: u16) -> Family {
	if pid >= PID_CX_II {
		Family::CxII
	} else {
		Family::Classic
	}
}

/// Screen pixel format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Screen {
	/// 4-bit greyscale (Clickpad / Touchpad).
	Grey4,
	/// RGB565 colour.
	Rgb565,
}

impl Screen {
	/// Bits per pixel.
	pub fn bpp(self) -> u8 {
		match self {
			Screen::Grey4 => 4,
			Screen::Rgb565 => 16,
		}
	}
}

/// One handheld model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Model {
	/// Marketing name.
	pub name: &'static str,
	/// Product ID byte of the factory data: the first two hex digits of the device ID (`None` if unknown).
	pub product_id: Option<u8>,
	/// Device-info hardware type byte, where known.
	pub hw_type: Option<u8>,
	/// Has a CAS.
	pub cas: bool,
	/// Native link framing.
	pub family: Family,
	/// Screen width in pixels.
	pub lcd_width: u16,
	/// Screen height in pixels.
	pub lcd_height: u16,
	/// Screen format.
	pub screen: Screen,
	/// Extension of the OS images it accepts.
	pub os_extension: &'static str,
}

const fn model(
	name: &'static str,
	product_id: Option<u8>,
	hw_type: Option<u8>,
	cas: bool,
	family: Family,
	screen: Screen,
	os_extension: &'static str,
) -> Model {
	Model {
		name,
		product_id,
		hw_type,
		cas,
		family,
		lcd_width: 320,
		lcd_height: 240,
		screen,
		os_extension,
	}
}

/// Every handheld model (§2.2). Regional CX-C / CX CAS-C units identify as CX / CX CAS; the CX II-T CAS and the
/// CX II-C CAS identify as CX II CAS.
pub const MODELS: &[Model] = &[
	model(
		"TI-Nspire",
		Some(0x0E),
		Some(0x1E),
		false,
		Family::Classic,
		Screen::Grey4,
		".tno",
	),
	model(
		"TI-Nspire CAS",
		Some(0x0C),
		Some(0x0E),
		true,
		Family::Classic,
		Screen::Grey4,
		".tnc",
	),
	model(
		"TI-Nspire CX",
		Some(0x10),
		Some(0x1F),
		false,
		Family::Classic,
		Screen::Rgb565,
		".tco",
	),
	model(
		"TI-Nspire CX CAS",
		Some(0x0F),
		Some(0x0F),
		true,
		Family::Classic,
		Screen::Rgb565,
		".tcc",
	),
	model(
		"TI-Nspire CM-C",
		Some(0x12),
		Some(0x20),
		false,
		Family::Classic,
		Screen::Rgb565,
		".tmo",
	),
	model(
		"TI-Nspire CM-C CAS",
		Some(0x11),
		Some(0x10),
		true,
		Family::Classic,
		Screen::Rgb565,
		".tmc",
	),
	model(
		"TI-Nspire CX II",
		Some(0x1D),
		Some(0x1D),
		false,
		Family::CxII,
		Screen::Rgb565,
		".tco2",
	),
	model(
		"TI-Nspire CX II CAS",
		Some(0x1C),
		Some(0x1C),
		true,
		Family::CxII,
		Screen::Rgb565,
		".tcc2",
	),
	model(
		"TI-Nspire CX II-T",
		Some(0x1E),
		Some(0x2E),
		false,
		Family::CxII,
		Screen::Rgb565,
		".tct2",
	),
];

/// Find a model by its product ID byte.
pub fn by_product_id(product_id: u8) -> Option<&'static Model> {
	MODELS.iter().find(|m| m.product_id == Some(product_id))
}

/// Product ID byte from a device ID string (its first two hex digits).
pub fn product_id_of(device_id: &str) -> Option<u8> {
	device_id.get(..2).and_then(|h| u8::from_str_radix(h, 16).ok())
}

/// Identify a model from what device information reports. The product ID decides when known; otherwise the
/// HW type of that framing, then the product name ("CAS"). `None` if nothing matches.
pub fn identify(product_id: Option<u8>, hw_type: u8, name: &str, family: Family) -> Option<&'static Model> {
	if let Some(m) = product_id.and_then(by_product_id) {
		return Some(m);
	}
	let cas = name.contains("CAS");
	let found = MODELS.iter().find(|m| m.family == family && m.hw_type == Some(hw_type));
	found.or_else(|| {
		let wanted = match (family, cas, name.contains("CX")) {
			(Family::CxII, true, _) => "TI-Nspire CX II CAS",
			(Family::CxII, false, _) => "TI-Nspire CX II",
			(Family::Classic, true, true) => "TI-Nspire CX CAS",
			(Family::Classic, false, true) => "TI-Nspire CX",
			_ => return None,
		};
		MODELS.iter().find(|m| m.name == wanted)
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn usb_ids() {
		assert!(is_candidate(VENDOR_ID, PID_CLASSIC));
		assert!(is_candidate(VENDOR_ID, PID_CX_II));
		assert!(is_candidate(VENDOR_ID, 0xE030), "unknown in-range IDs are tried");
		for other in [
			0xE001, 0xE003, 0xE004, 0xE008, 0xE01F, 0xE020, 0xE01C, 0xE01E, 0xE011, 0xE013,
		] {
			assert!(!is_candidate(VENDOR_ID, other), "{other:04x}");
		}
		assert!(!is_candidate(0x1234, PID_CX_II));
		assert_eq!(native_family(PID_CLASSIC), Family::Classic);
		assert_eq!(native_family(PID_CX_II), Family::CxII);
	}

	#[test]
	fn every_model_by_product_id() {
		for m in MODELS {
			let id = m.product_id.unwrap_or_default();
			assert_eq!(by_product_id(id).map(|x| x.name), Some(m.name));
			assert_eq!(identify(Some(id), 0, "", m.family).map(|x| x.name), Some(m.name));
		}
	}

	#[test]
	fn fallbacks() {
		assert_eq!(product_id_of("1C40000000000000000000000000"), Some(0x1C));
		assert_eq!(product_id_of("Z"), None);
		assert_eq!(product_id_of(""), None);
		assert_eq!(product_id_of("é1"), None);
		let classic_cas = identify(None, 0x0E, "", Family::Classic).map(|m| m.name);
		assert_eq!(classic_cas, Some("TI-Nspire CAS"));
		assert_eq!(
			identify(None, 0x1F, "", Family::Classic).map(|m| m.name),
			Some("TI-Nspire CX")
		);
		assert_eq!(
			identify(None, 0x55, "TI-Nspire CX II CAS", Family::CxII).map(|m| m.name),
			Some("TI-Nspire CX II CAS")
		);
		assert_eq!(
			identify(None, 0x55, "TI-Nspire CX II", Family::CxII).map(|m| m.name),
			Some("TI-Nspire CX II")
		);
		// TI's device type codes identify a model whose product ID is unknown.
		let cx2t = identify(None, 0x2E, "TI-Nspire CX II-T", Family::CxII).map(|m| m.name);
		assert_eq!(cx2t, Some("TI-Nspire CX II-T"));
		let cm = identify(None, 0x20, "TI-Nspire CM", Family::Classic).map(|m| m.name);
		assert_eq!(cm, Some("TI-Nspire CM-C"));
		assert_eq!(identify(None, 0x55, "?", Family::Classic), None);
		assert_eq!(MODELS.iter().filter(|m| m.screen == Screen::Grey4).count(), 2);
	}
}
