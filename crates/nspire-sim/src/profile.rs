//! Model profiles: everything that differs between handheld models and OS versions (protocol.md §2.1-2.2,
//! §4.8, §9, §14.2). The simulator keeps its own table, built from the spec, so it can be compared with
//! `nspire`'s.

use nspire_link::{Family, Version};

/// USB vendor ID of every TI handheld.
pub const TI_VENDOR_ID: u16 = 0x0451;
/// USB product ID of every pre-CX II Nspire.
pub const PID_CLASSIC: u16 = 0xE012;
/// USB product ID of the CX II family.
pub const PID_CX2: u16 = 0xE022;

/// Every TI-Nspire handheld model with a USB link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Model {
	/// TI-Nspire with the original Clickpad keypad.
	NspireClickpad,
	/// TI-Nspire CAS, Clickpad.
	NspireCasClickpad,
	/// TI-Nspire with the Touchpad keypad (2010).
	NspireTouchpad,
	/// TI-Nspire CAS, Touchpad.
	NspireCasTouchpad,
	/// TI-Nspire CX.
	NspireCx,
	/// TI-Nspire CX CAS.
	NspireCxCas,
	/// TI-Nspire CX-C (China; CX hardware).
	NspireCxC,
	/// TI-Nspire CX CAS-C (China; CX CAS hardware).
	NspireCxCasC,
	/// TI-Nspire CM-C (China, reduced CX).
	NspireCmC,
	/// TI-Nspire CM-C CAS.
	NspireCmCasC,
	/// TI-Nspire CX II.
	NspireCx2,
	/// TI-Nspire CX II CAS.
	NspireCx2Cas,
	/// TI-Nspire CX II-T (Europe, exact arithmetic).
	NspireCx2T,
	/// TI-Nspire CX II-T CAS (Europe); the hardware the spec was verified on.
	NspireCx2TCas,
	/// TI-Nspire CX II-C CAS (China).
	NspireCx2CCas,
}

impl Model {
	/// Every model, oldest first.
	pub const ALL: [Model; 15] = [
		Model::NspireClickpad,
		Model::NspireCasClickpad,
		Model::NspireTouchpad,
		Model::NspireCasTouchpad,
		Model::NspireCx,
		Model::NspireCxCas,
		Model::NspireCxC,
		Model::NspireCxCasC,
		Model::NspireCmC,
		Model::NspireCmCasC,
		Model::NspireCx2,
		Model::NspireCx2Cas,
		Model::NspireCx2T,
		Model::NspireCx2TCas,
		Model::NspireCx2CCas,
	];

	/// Human-readable model name.
	pub fn label(self) -> &'static str {
		match self {
			Model::NspireClickpad => "TI-Nspire (Clickpad)",
			Model::NspireCasClickpad => "TI-Nspire CAS (Clickpad)",
			Model::NspireTouchpad => "TI-Nspire (Touchpad)",
			Model::NspireCasTouchpad => "TI-Nspire CAS (Touchpad)",
			Model::NspireCx => "TI-Nspire CX",
			Model::NspireCxCas => "TI-Nspire CX CAS",
			Model::NspireCxC => "TI-Nspire CX-C",
			Model::NspireCxCasC => "TI-Nspire CX CAS-C",
			Model::NspireCmC => "TI-Nspire CM-C",
			Model::NspireCmCasC => "TI-Nspire CM-C CAS",
			Model::NspireCx2 => "TI-Nspire CX II",
			Model::NspireCx2Cas => "TI-Nspire CX II CAS",
			Model::NspireCx2T => "TI-Nspire CX II-T",
			Model::NspireCx2TCas => "TI-Nspire CX II-T CAS",
			Model::NspireCx2CCas => "TI-Nspire CX II-C CAS",
		}
	}

	/// The model's default profile.
	pub fn profile(self) -> Profile {
		Profile::new(self)
	}

	/// Whether the model belongs to the CX II family (USB PID `0xE022`).
	pub fn is_cx2(self) -> bool {
		matches!(
			self,
			Model::NspireCx2 | Model::NspireCx2Cas | Model::NspireCx2T | Model::NspireCx2TCas | Model::NspireCx2CCas
		)
	}
}

/// What a classic handheld does after the address assignment (§4.6, §4.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Login {
	/// Nothing (OS 1.1, every CX II).
	None,
	/// A LOGIN request to host service `0x4050` about 3 s after the reset (OS 1.2, 1.3).
	Request,
	/// LOGIN followed by a `40DE -> 4050` disconnect (OS ≥ 1.4).
	RequestThenDisconnect,
}

/// OS-version-dependent behaviour. [`Profile::with_os`] derives it; tests may override single fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Quirks {
	/// LOGIN behaviour after the classic address assignment.
	pub login: Login,
	/// DeleteFolder removes a non-empty folder with its contents (OS 1.x) instead of `FF 18`.
	pub recursive_delete_folder: bool,
	/// Deepest folder level allowed below `/` (OS 1.x: 1), `None` = unlimited.
	pub max_folder_depth: Option<usize>,
	/// Every successful PutFile, GetFile and DeleteFile opens a modal dialog on the handheld (OS 6.4, §12.11).
	pub transfer_dialogs: bool,
}

impl Quirks {
	/// Behaviour of `os` on a genuine classic handheld (`classic`) or a CX II. Facts from §4.8 for the
	/// versions the sources name; OS 6.4 behaviour where nothing is known.
	pub fn for_os(classic: bool, os: Version) -> Quirks {
		let v1 = os.major <= 1;
		let login = if !classic || (v1 && os.minor < 2) {
			Login::None
		} else if v1 && os.minor < 4 {
			Login::Request
		} else {
			Login::RequestThenDisconnect
		};
		Quirks {
			login,
			recursive_delete_folder: v1,
			max_folder_depth: v1.then_some(1),
			// Verified on OS 6.4 only; older sources never mention them, so only CX II OSes (5.x+) show them.
			transfer_dialogs: os.major >= 5,
		}
	}
}

/// Everything the simulator needs to impersonate one handheld. Build with [`Model::profile`] and adjust the
/// public fields or use the `with_*` helpers.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Profile {
	/// The model.
	pub model: Model,
	/// USB product ID (`0xE012` or `0xE022`).
	pub usb_product_id: u16,
	/// USB product string.
	pub usb_product_string: String,
	/// `bcdDevice`.
	pub usb_bcd_device: u16,
	/// Selected USB configuration: 1 everywhere; a CX II in configuration 2 speaks classic framing (§2.5).
	pub usb_config: u8,
	/// Factory product ID byte; also the first two hex digits of the device ID (§2.2).
	pub product_id: u8,
	/// Hardware type, byte 64 of device-info record `01`.
	pub hw_type: u8,
	/// Product name returned by device info `02`.
	pub name: String,
	/// CAS model.
	pub cas: bool,
	/// OS image extension, e.g. `.tcc2`.
	pub os_extension: String,
	/// Document extension, `.tns` on every model.
	pub doc_extension: String,
	/// Screen width in pixels.
	pub lcd_width: u16,
	/// Screen height in pixels.
	pub lcd_height: u16,
	/// Bits per pixel: 4 (grey), 8 (grey, no known model) or 16 (RGB565).
	pub lcd_bpp: u8,
	/// Device-info sample-mode byte (CX II: 1; the screenshot header still says 0).
	pub lcd_sample_mode: u8,
	/// OS version.
	pub os_version: Version,
	/// Boot1 version.
	pub boot1_version: Version,
	/// Boot2 version.
	pub boot2_version: Version,
	/// Device-info `hw_version` field.
	pub hw_version: u32,
	/// Device-info run level (classic 2 = OS, CX II 4).
	pub run_level: u16,
	/// Device-info battery byte (`7F` OK, `FF` on the CX II).
	pub battery: u8,
	/// Level in percent in record `04` of the CX II (`FF`: none).
	pub battery_percent: u8,
	/// Device-info charging flag.
	pub charging: bool,
	/// Device-info byte 35 (classic: CPU MHz; CX II: `20` in configuration 1, `8C` in configuration 2).
	pub clock_byte: u8,
	/// Total storage in bytes.
	pub storage_total: u64,
	/// Storage used by the system and files not modelled by the simulator's filesystem.
	pub storage_reserved: u64,
	/// Total RAM in bytes.
	pub ram_total: u64,
	/// Free RAM in bytes.
	pub ram_free: u64,
	/// Device ID ("serial"): product ID in hex followed by 24 (classic) or 25 (CX II) characters.
	pub device_id: String,
	/// First NNSE sequence number the device uses (its counter never restarts, §5.5).
	pub nnse_initial_seq: u16,
	/// First client service ID the device allocates for its own sessions (LOGIN, notifications): `0x8010`
	/// over NNSE, where the counter runs on across resets; `0x8000` in classic framing, from every reset.
	pub device_client_base: u16,
	/// OS-version-dependent behaviour.
	pub quirks: Quirks,
}

fn v(major: u8, minor: u8, patch: u8, build: u16) -> Version {
	Version {
		major,
		minor,
		patch,
		build,
	}
}

impl Profile {
	/// The default profile of `model`. CX II profiles copy the verified CX II-T CAS (OS 6.4.0.74); classic
	/// profiles use the last OS of their line and plausible storage figures.
	pub fn new(model: Model) -> Profile {
		use Model::*;
		// (product id, hw type, cas, name, os extension)
		let (product_id, hw_type, cas, name, ext) = match model {
			NspireClickpad | NspireTouchpad => (0x0E, 0x1E, false, "TI-Nspire", ".tno"),
			NspireCasClickpad | NspireCasTouchpad => (0x0C, 0x0E, true, "TI-Nspire CAS", ".tnc"),
			NspireCx | NspireCxC => (0x10, 0x1F, false, "TI-Nspire CX", ".tco"),
			NspireCxCas | NspireCxCasC => (0x0F, 0x0F, true, "TI-Nspire CX CAS", ".tcc"),
			// HW types from TI's device type table (protocol.md §2.2).
			NspireCmC => (0x12, 0x20, false, "TI-Nspire CM", ".tmo"),
			NspireCmCasC => (0x11, 0x10, true, "TI-Nspire CM CAS", ".tmc"),
			NspireCx2 => (0x1D, 0x1D, false, "TI-Nspire CX II", ".tco2"),
			NspireCx2Cas | NspireCx2TCas | NspireCx2CCas => (0x1C, 0x1C, true, "TI-Nspire CX II CAS", ".tcc2"),
			NspireCx2T => (0x1E, 0x2E, false, "TI-Nspire CX II-T", ".tct2"),
		};
		let grey = matches!(
			model,
			NspireClickpad | NspireTouchpad | NspireCasClickpad | NspireCasTouchpad
		);
		let cm = matches!(model, NspireCmC | NspireCmCasC);
		if model.is_cx2() {
			let os = v(6, 4, 0, 74);
			return Profile {
				model,
				usb_product_id: PID_CX2,
				usb_product_string: "TI-Nspire(tm) CX II Handheld".into(),
				usb_bcd_device: 0x0201,
				usb_config: 1,
				product_id,
				hw_type,
				name: name.into(),
				cas,
				os_extension: ext.into(),
				doc_extension: ".tns".into(),
				lcd_width: 320,
				lcd_height: 240,
				lcd_bpp: 16,
				lcd_sample_mode: 1,
				os_version: os,
				boot1_version: v(5, 0, 0, 42),
				boot2_version: v(6, 2, 0, 7),
				hw_version: 4,
				run_level: 4,
				battery: 0xFF,
				battery_percent: 100,
				charging: true,
				clock_byte: 0x20,
				storage_total: 96_862_208,
				storage_reserved: 96_862_208 - 92_579_840,
				ram_total: 35_650_680,
				ram_free: 32_137_492,
				device_id: format!("{product_id:02X}{}", "0".repeat(25)),
				nnse_initial_seq: 0x0542,
				device_client_base: 0x8010,
				quirks: Quirks::for_os(false, os),
			};
		}
		let (os, boot2, storage_total, ram_total, mhz) = if grey {
			(v(3, 6, 0, 546), v(3, 6, 0, 546), 20_971_520, 33_554_432, 90)
		} else if cm {
			(v(3, 1, 0, 392), v(3, 1, 0, 392), 25_165_824, 33_554_432, 132)
		} else {
			(v(4, 5, 5, 79), v(4, 5, 5, 79), 104_857_600, 67_108_864, 132)
		};
		Profile {
			model,
			usb_product_id: PID_CLASSIC,
			usb_product_string: "TI-Nspire(tm) Handheld".into(),
			usb_bcd_device: 0x0100,
			usb_config: 1,
			product_id,
			hw_type,
			name: name.into(),
			cas,
			os_extension: ext.into(),
			doc_extension: ".tns".into(),
			lcd_width: 320,
			lcd_height: 240,
			lcd_bpp: if grey { 4 } else { 16 },
			lcd_sample_mode: 0,
			os_version: os,
			boot1_version: v(1, 1, 0, 8916),
			boot2_version: boot2,
			hw_version: u32::from(cas),
			run_level: 2,
			battery: 0x7F,
			battery_percent: 0xFF,
			charging: !grey,
			clock_byte: mhz,
			storage_total,
			storage_reserved: storage_total / 16,
			ram_total,
			ram_free: ram_total / 2,
			device_id: format!("{product_id:02X}{}", "0".repeat(24)),
			nnse_initial_seq: 0,
			device_client_base: 0x8000,
			quirks: Quirks::for_os(true, os),
		}
	}

	/// Profile of the verified hardware: TI-Nspire CX II-T CAS, OS 6.4.0.74, configuration 1.
	pub fn cx2_t_cas() -> Profile {
		Profile::new(Model::NspireCx2TCas)
	}

	/// One default profile per model.
	pub fn all() -> Vec<Profile> {
		Model::ALL.iter().map(|m| m.profile()).collect()
	}

	/// Replace the OS version and re-derive [`Quirks`] from it.
	pub fn with_os(mut self, os: Version) -> Profile {
		self.os_version = os;
		self.quirks = Quirks::for_os(!self.model.is_cx2(), os);
		self
	}

	/// Select the USB configuration of a CX II: 1 (NNSE, charging) or 2 (classic framing, no charging,
	/// device-info byte 35 = `8C`). Ignored on classic models.
	pub fn with_usb_config(mut self, config: u8) -> Profile {
		if self.model.is_cx2() && (config == 1 || config == 2) {
			self.usb_config = config;
			self.charging = config == 1;
			self.clock_byte = if config == 1 { 0x20 } else { 0x8C };
			self.device_client_base = if config == 1 { 0x8010 } else { 0x8000 };
		}
		self
	}

	/// Replace the device ID; the short ID in device info is derived from it.
	pub fn with_device_id(mut self, id: &str) -> Profile {
		self.device_id = id.into();
		self
	}

	/// Link framing: NNSE for a CX II in configuration 1, classic otherwise.
	pub fn family(&self) -> Family {
		if self.model.is_cx2() && self.usb_config == 1 {
			Family::CxII
		} else {
			Family::Classic
		}
	}

	/// Whether this is a pre-CX II handheld (PID `0xE012`).
	pub fn is_genuine_classic(&self) -> bool {
		!self.model.is_cx2()
	}

	/// Bulk endpoint packet size: 64 bytes at full speed (classic), 512 at high speed (CX II).
	pub fn max_packet(&self) -> usize {
		if self.is_genuine_classic() { 64 } else { 512 }
	}

	/// Largest NavNet data part the device accepts: classic handhelds never take big packets; the CX II
	/// takes them in both configurations (§2.5).
	pub fn max_navnet_data(&self) -> usize {
		if self.is_genuine_classic() {
			crate::codec::NAV_MAX_PLAIN
		} else {
			crate::codec::NAV_MAX_BIG
		}
	}

	/// Data per packet of a split message: 253 bytes in classic framing, 1439 in NNSE (§3.6).
	pub fn chunk_size(&self) -> usize {
		match self.family() {
			Family::Classic => crate::codec::NAV_MAX_PLAIN - 1,
			Family::CxII => crate::codec::NAV_MAX_BIG - 1,
		}
	}

	/// The short ID of device-info record `01`: the device ID without its first 3 (CX II) or 2 (classic)
	/// and last 8 characters.
	pub fn short_id(&self) -> String {
		let skip = if self.model.is_cx2() { 3 } else { 2 };
		let id = self.device_id.as_bytes();
		let end = id.len().saturating_sub(8).max(skip.min(id.len()));
		String::from_utf8_lossy(&id[skip.min(id.len())..end]).into_owned()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_model_has_a_consistent_profile() {
		for p in Profile::all() {
			assert!(
				p.device_id.starts_with(&format!("{:02X}", p.product_id)),
				"{:?}",
				p.model
			);
			let id_len = if p.model.is_cx2() { 27 } else { 26 };
			assert_eq!(p.device_id.len(), id_len, "{:?}", p.model);
			assert_eq!(p.short_id().len(), 16, "{:?}", p.model);
			assert_eq!(p.name.contains("CAS"), p.cas, "{:?}", p.model);
			assert_eq!(p.family() == Family::CxII, p.model.is_cx2());
			assert!(p.os_extension.starts_with(".t"));
			assert_eq!(p.doc_extension, ".tns");
			assert!(matches!(p.lcd_bpp, 4 | 16));
		}
	}

	#[test]
	fn quirks_follow_the_os_table() {
		let classic = |maj, min| Quirks::for_os(true, v(maj, min, 0, 0));
		assert_eq!(classic(1, 1).login, Login::None);
		assert_eq!(classic(1, 2).login, Login::Request);
		assert_eq!(classic(1, 3).login, Login::Request);
		assert_eq!(classic(1, 4).login, Login::RequestThenDisconnect);
		assert_eq!(classic(1, 7).login, Login::RequestThenDisconnect);
		assert_eq!(classic(3, 6).login, Login::RequestThenDisconnect);
		assert!(classic(1, 7).recursive_delete_folder);
		assert_eq!(classic(1, 7).max_folder_depth, Some(1));
		assert!(!classic(3, 6).recursive_delete_folder);
		let cx2 = Quirks::for_os(false, v(6, 4, 0, 74));
		assert_eq!(cx2.login, Login::None);
		assert!(cx2.transfer_dialogs && !cx2.recursive_delete_folder);
	}

	#[test]
	fn cx2_configuration_two_is_classic_framing() {
		let p = Profile::cx2_t_cas().with_usb_config(2);
		assert_eq!(p.family(), Family::Classic);
		assert_eq!(
			(p.charging, p.clock_byte, p.chunk_size(), p.max_navnet_data()),
			(false, 0x8C, 253, 1440)
		);
		assert_eq!(Model::NspireCx.profile().with_usb_config(2).usb_config, 1);
	}
}
