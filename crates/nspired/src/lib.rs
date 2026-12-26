//! `nspired`, the TI-Nspire daemon, and its client library.
//!
//! The daemon owns every connected calculator: it watches USB hotplug, opens each handheld once, mounts it so it
//! shows up in the file manager, sends desktop notifications, serves other programs over a Unix socket and lends
//! a handheld to TI's own software under Wine. See the crate README for the behaviour and the socket protocol.
//!
//! Programs that want "a calculator" call [`connect`]: it talks to the daemon when it runs, and otherwise opens
//! the calculator over USB directly. Either way the result is a [`nspire_link::Calculator`].
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! for d in nspired::list_devices()? {
//!     println!("{} [{}] {:?}", d.name, d.port, d.state);
//! }
//! let mut calc = nspired::connect(&nspired::Selector::Any)?;
//! println!("{} files in /", calc.list_dir("/")?.len());
//! // Or a particular one: index, USB port, ID (or a unique start of it), name or mount folder name.
//! let mut other = nspired::connect(&"usb:1-9".parse()?)?;
//! # Ok(())
//! # }
//! ```
//!
//! With the default `daemon` feature the crate also contains the daemon itself (module `daemon`, the `nspired`
//! binary's internals, not a stable API); clients that only
//! need [`connect`], [`list_devices`], [`watch`] and [`Client`] depend on it with `default-features = false`.

mod client;
#[cfg(windows)]
mod no_socket;
// The IPC wire format: shared with the daemon, its tests and the CLI's, not a stable API.
#[doc(hidden)]
pub mod proto;
mod select;

// The binary's internals; public for `main.rs` and the integration tests.
#[cfg(feature = "daemon")]
#[doc(hidden)]
pub mod daemon;

#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

pub use client::{Client, Watch, connect, connect_via, list_devices, list_devices_via, watch, watch_via};
pub use proto::{DeviceEvent, DeviceState, DeviceSummary, MAX_PAYLOAD};
pub use select::{ConnectError, Selector, select, state_error};

/// The IPC socket, relative to the runtime directory. Its folder is private (0700) and also holds the Wine
/// bridge token, so a Flatpak reaches a host daemon with `--filesystem=xdg-run/nspired`.
pub const SOCKET_FILE: &str = "nspired/nspired.sock";

/// The per-user runtime directory: `$XDG_RUNTIME_DIR` if it is set to an absolute path, otherwise
/// `/run/user/<uid>` if that exists.
#[cfg(unix)]
pub fn runtime_dir() -> Option<PathBuf> {
	match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
		Some(d) if d.is_absolute() => Some(d),
		_ => {
			let d = PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw()));
			d.is_dir().then_some(d)
		}
	}
}

/// Where the daemon listens: `<runtime dir>/nspired/nspired.sock` ([`SOCKET_FILE`]). `None` if there is no runtime
/// directory, or it or the socket's folder is not private ([`check_private_dir`]): a socket there could belong to
/// anyone. Always `None` on Windows, where no daemon runs.
pub fn socket_path() -> Option<PathBuf> {
	#[cfg(unix)]
	match socket_in(&runtime_dir()?) {
		Ok(socket) => Some(socket),
		Err(e) => {
			log::warn!("not using nspired: {e}");
			None
		}
	}
	#[cfg(windows)]
	None
}

/// The socket below `runtime`, once both folders pass [`check_private_dir`]. A missing socket folder passes: no
/// daemon runs, and connecting then fails as for a missing socket.
#[cfg(unix)]
fn socket_in(runtime: &Path) -> std::io::Result<PathBuf> {
	check_private_dir(runtime)?;
	let socket = runtime.join(SOCKET_FILE);
	match socket.parent().map(check_private_dir) {
		Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
		_ => Ok(socket),
	}
}

/// Refuse a directory other users could plant files in or read: it must be a real directory (not a symlink)
/// owned by this user, with no permissions for group or others.
#[cfg(unix)]
pub fn check_private_dir(dir: &Path) -> std::io::Result<()> {
	use std::os::unix::fs::MetadataExt;
	let refuse = |why: String| {
		std::io::Error::new(
			std::io::ErrorKind::PermissionDenied,
			format!("{}: {why}", dir.display()),
		)
	};
	let meta = std::fs::symlink_metadata(dir)?;
	let me = rustix::process::getuid().as_raw();
	if !meta.is_dir() {
		return Err(refuse("not a directory".into()));
	}
	if meta.uid() != me {
		return Err(refuse(format!(
			"owned by uid {}, not by this user (uid {me})",
			meta.uid()
		)));
	}
	if meta.mode() & 0o077 != 0 {
		return Err(refuse(format!(
			"mode {:04o} lets other users in; it must be private (chmod 700)",
			meta.mode() & 0o7777
		)));
	}
	Ok(())
}

/// Give `dir` mode 0700 if it is a real directory owned by this user and open to others; anything else (a
/// symlink, another user's folder) is left for [`check_private_dir`] to refuse. Call it only on a folder whose
/// parent passed [`check_private_dir`], so nobody else can swap it in between.
#[cfg(unix)]
pub fn tighten_own_dir(dir: &Path) -> std::io::Result<()> {
	use std::os::unix::fs::{MetadataExt, PermissionsExt};
	let meta = std::fs::symlink_metadata(dir)?;
	if meta.is_dir() && meta.uid() == rustix::process::getuid().as_raw() && meta.mode() & 0o077 != 0 {
		log::warn!(
			"{}: tightening mode {:04o} to 0700",
			dir.display(),
			meta.mode() & 0o7777
		);
		std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
	}
	Ok(())
}

/// A string from the calculator or the USB bus, safe to show: control characters (Unicode Cc) and invisible
/// format characters (Cf: bidirectional overrides such as U+202E, zero-width characters, tags) removed, so a
/// device name cannot inject terminal escape sequences into logs or disguise a folder name.
pub fn clean_text(s: &str) -> String {
	s.chars().filter(|&c| !c.is_control() && !is_format_char(c)).collect()
}

/// Unicode general category Cf (Unicode 15.1).
fn is_format_char(c: char) -> bool {
	const CF: [(u32, u32); 21] = [
		(0x00AD, 0x00AD),
		(0x0600, 0x0605),
		(0x061C, 0x061C),
		(0x06DD, 0x06DD),
		(0x070F, 0x070F),
		(0x0890, 0x0891),
		(0x08E2, 0x08E2),
		(0x180E, 0x180E),
		(0x200B, 0x200F),
		(0x202A, 0x202E),
		(0x2060, 0x2064),
		(0x2066, 0x206F),
		(0xFEFF, 0xFEFF),
		(0xFFF9, 0xFFFB),
		(0x110BD, 0x110BD),
		(0x110CD, 0x110CD),
		(0x13430, 0x1343F),
		(0x1BCA0, 0x1BCA3),
		(0x1D173, 0x1D17A),
		(0xE0001, 0xE0001),
		(0xE0020, 0xE007F),
	];
	let c = u32::from(c);
	CF.iter().any(|&(lo, hi)| (lo..=hi).contains(&c))
}

/// `usb:<bus>-<port chain>`, e.g. `usb:1-9` or `usb:3-1.4`: where a device is plugged in, stable across
/// re-enumeration (unlike its address).
pub fn port_name(bus: u8, port_chain: &[u8]) -> String {
	let chain: Vec<String> = port_chain.iter().map(u8::to_string).collect();
	format!("usb:{bus}-{}", chain.join("."))
}

/// What to tell a user whose calculator cannot be opened for lack of permission: a udev rule that gives the
/// logged-in user access to TI-Nspire handhelds (vendor 0451, products e010-e03f), and how to apply it without
/// rebooting. The file hides one of that name from a package, so it holds the rule for Vernier's sensors too.
#[cfg(target_os = "linux")]
pub fn permission_fix(port: &str) -> String {
	format!(
		"No permission to open the TI-Nspire at {port}: a udev rule is missing. Install one and reload udev:\n  \
		 printf '%s\\n' 'SUBSYSTEM==\"usb\", ATTR{{idVendor}}==\"0451\", ATTR{{idProduct}}==\"e0[1-3][0-9a-f]\", \
		 MODE=\"0660\", TAG+=\"uaccess\"' 'SUBSYSTEM==\"hidraw\", KERNELS==\"0003:08F7:000[234].*|0003:08F7:0018.*\", \
		 MODE=\"0660\", TAG+=\"uaccess\"' | sudo tee /etc/udev/rules.d/70-ti-nspire.rules\n  \
		 sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=usb --attr-match=idVendor=0451"
	)
}

/// What to tell a user whose calculator macOS does not open.
#[cfg(target_os = "macos")]
pub fn permission_fix(port: &str) -> String {
	format!(
		"macOS does not let this program open the TI-Nspire at {port}. Close TI's software and other programs that use \
		 the TI-Nspire, then plug it in again."
	)
}

/// What to tell a user whose calculator has no WinUSB driver, the only one that programs can open.
#[cfg(windows)]
pub fn permission_fix(port: &str) -> String {
	format!(
		"Windows has no WinUSB driver for the TI-Nspire at {port}. Give it one with Zadig (https://zadig.akeo.ie); for a \
		 CX II, TI's Student Software or Computer Link also install it. Then plug the TI-Nspire in again."
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn device_text_is_cleaned() {
		assert_eq!(clean_text("TI-Nspire CX II"), "TI-Nspire CX II");
		assert_eq!(clean_text("a\u{1b}]52;c;Zm9v\u{7}b"), "a]52;c;Zm9vb");
		assert_eq!(clean_text("x\u{202e}gpj.exe"), "xgpj.exe");
		assert_eq!(clean_text("\u{feff}\u{200b}z\u{e0041}\u{ad}\n\t"), "z");
		assert_eq!(clean_text("Zoë 計算機 ✓"), "Zoë 計算機 ✓");
	}

	#[cfg(unix)]
	#[test]
	fn private_dirs() {
		use std::os::unix::fs::PermissionsExt;
		let d = std::env::temp_dir().join(format!("nspired-private-{}", std::process::id()));
		std::fs::create_dir_all(&d).unwrap();
		std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
		check_private_dir(&d).unwrap();
		std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o750)).unwrap();
		let e = check_private_dir(&d).unwrap_err();
		assert!(
			e.to_string().contains("0750") && e.to_string().contains("chmod 700"),
			"{e}"
		);
		let link = d.with_extension("link");
		let _ = std::fs::remove_file(&link);
		std::os::unix::fs::symlink(&d, &link).unwrap();
		std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
		assert!(
			check_private_dir(&link)
				.unwrap_err()
				.to_string()
				.contains("not a directory")
		);
		assert!(check_private_dir(Path::new("/")).is_err(), "owned by root");
		// Our own folder left open by an older build is tightened; a symlink to it is not followed.
		std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
		tighten_own_dir(&link).unwrap();
		assert!(check_private_dir(&d).is_err());
		tighten_own_dir(&d).unwrap();
		check_private_dir(&d).unwrap();
		tighten_own_dir(Path::new("/")).unwrap();
		std::fs::remove_file(&link).unwrap();
		std::fs::remove_dir(&d).unwrap();
	}

	#[cfg(unix)]
	#[test]
	fn socket_folder_must_be_private() {
		use std::os::unix::fs::PermissionsExt;
		let d = std::env::temp_dir().join(format!("nspired-socket-{}", std::process::id()));
		std::fs::create_dir_all(&d).unwrap();
		std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
		// No daemon has run yet: the path is still given.
		assert_eq!(socket_in(&d).unwrap(), d.join("nspired/nspired.sock"));
		let folder = d.join("nspired");
		std::fs::create_dir(&folder).unwrap();
		std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
		assert!(socket_in(&d).unwrap_err().to_string().contains("0755"));
		std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
		assert_eq!(socket_in(&d).unwrap(), folder.join("nspired.sock"));
		std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o750)).unwrap();
		assert!(socket_in(&d).is_err());
		std::fs::remove_dir_all(&d).unwrap();
	}

	#[test]
	fn port_names() {
		assert_eq!(port_name(1, &[9]), "usb:1-9");
		assert_eq!(port_name(3, &[1, 4, 2]), "usb:3-1.4.2");
	}

	#[cfg(target_os = "linux")]
	#[test]
	fn fix_names_the_port_and_the_rule() {
		let f = permission_fix("usb:1-9");
		assert!(f.contains("usb:1-9"));
		assert!(f.contains("ATTR{idVendor}==\"0451\""));
		assert!(f.contains("udevadm trigger"));
		// The file it writes hides the packaged one of that name.
		let packaged = include_str!("../../../packaging/udev/70-ti-nspire.rules");
		for matched in ["e0[1-3][0-9a-f]", "0003:08F7:000[234].*|0003:08F7:0018.*"] {
			assert!(f.contains(matched) && packaged.contains(matched), "{matched}");
		}
	}
}
