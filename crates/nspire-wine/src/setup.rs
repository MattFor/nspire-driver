//! `nspired wine-setup <prefix>` and `--undo` (wine-bridge.md §4.1): make TI's software in a Wine prefix see
//! the handheld through the bridge, and take that out again.
//!
//! [`install`] copies the shim to `<app>\jre\bin\winusb.dll` for every TI product in the prefix, links the fake
//! device path in `dosdevices` to `/dev/null`, and imports the fake device node, its interface under TI's GUID,
//! and a `winusb` DLL override scoped to `java.exe` (`wine reg import`). Running it again changes nothing; run
//! it after a TI update, which replaces `jre\`. [`undo`] removes all of it except the parent registry keys the
//! install may have created, which stay behind empty (harmless). Neither touches a `winusb.dll` it did not
//! install, and [`install`] refuses a prefix without TI's software.
//!
//! `wineusb.sys` stays enabled: it only `libusb_open()`s the handheld and never claims its interface or selects
//! a configuration, so `nspired` keeps the device; disabling it would change every other USB device in the
//! prefix for nothing.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::MARKER;

/// Name of the device-path link in `$WINEPREFIX/dosdevices` (the lowercased interface path without `\\?\`).
pub const DOSDEVICE: &str = "usb#vid_0451&pid_e022#nspired0#{a532d1a2-13a7-4099-94be-c74535e35eaf}";

/// Fake device node, its interface under TI's GUID (from `tinspirecxii.inf`), and the per-exe override.
const REG_INSTALL: &str = r#"Windows Registry Editor Version 5.00

[HKEY_LOCAL_MACHINE\System\CurrentControlSet\Enum\USB\VID_0451&PID_E022\NSPIRED0]
"ClassGUID"="{1FBBCFCD-B7E9-4F70-9B2A-9090E6C47911}"

[HKEY_LOCAL_MACHINE\System\CurrentControlSet\Control\DeviceClasses\{A532D1A2-13A7-4099-94BE-C74535E35EAF}\##?#USB#VID_0451&PID_E022#NSPIRED0#{A532D1A2-13A7-4099-94BE-C74535E35EAF}]
"DeviceInstance"="USB\\VID_0451&PID_E022\\NSPIRED0"

[HKEY_LOCAL_MACHINE\System\CurrentControlSet\Control\DeviceClasses\{A532D1A2-13A7-4099-94BE-C74535E35EAF}\##?#USB#VID_0451&PID_E022#NSPIRED0#{A532D1A2-13A7-4099-94BE-C74535E35EAF}\#\Control]
"Linked"=dword:00000001

[HKEY_CURRENT_USER\Software\Wine\AppDefaults\java.exe\DllOverrides]
"winusb"="native,builtin"
"#;

const REG_UNDO: &str = r#"Windows Registry Editor Version 5.00

[-HKEY_LOCAL_MACHINE\System\CurrentControlSet\Enum\USB\VID_0451&PID_E022\NSPIRED0]

[-HKEY_LOCAL_MACHINE\System\CurrentControlSet\Control\DeviceClasses\{A532D1A2-13A7-4099-94BE-C74535E35EAF}\##?#USB#VID_0451&PID_E022#NSPIRED0#{A532D1A2-13A7-4099-94BE-C74535E35EAF}]

[HKEY_CURRENT_USER\Software\Wine\AppDefaults\java.exe\DllOverrides]
"winusb"=-
"#;

/// What the connector must still contain for the bridge to work (wine-bridge.md §6): the notify window class,
/// TI's interface GUID (binary, little-endian) and the nine WinUSB imports.
const CONNECTOR_NEEDS: [&[u8]; 11] = [
	b"WinUSBNotifyClass",
	&[
		0xA2, 0xD1, 0x32, 0xA5, 0xA7, 0x13, 0x99, 0x40, 0x94, 0xBE, 0xC7, 0x45, 0x35, 0xE3, 0x5E, 0xAF,
	],
	b"WinUsb_Initialize",
	b"WinUsb_QueryInterfaceSettings",
	b"WinUsb_QueryPipe",
	b"WinUsb_SetPipePolicy",
	b"WinUsb_ReadPipe",
	b"WinUsb_WritePipe",
	b"WinUsb_GetOverlappedResult",
	b"WinUsb_AbortPipe",
	b"WinUsb_Free",
];

/// Why setup refused or failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SetupError {
	/// No `system.reg` and `drive_c`.
	#[error("{0} is not a Wine prefix")]
	NotAPrefix(PathBuf),
	/// No TI product with `jre\bin\java.exe` and the WinUSB connector.
	#[error(
		"no TI-Nspire software in {0} (looked for Program Files\\TI Education\\*\\lib\\connectors\\nwb_nspire_connector.dll)"
	)]
	NoTiSoftware(PathBuf),
	/// The file to install is not the bridge shim.
	#[error("{0} is not the nspire-wine winusb.dll")]
	NotTheShim(PathBuf),
	/// A `winusb.dll` that is not ours is in the way.
	#[error("{0} exists and is not the nspire-wine shim; refusing to replace it")]
	ForeignDll(PathBuf),
	/// Something other than a symlink sits at the `dosdevices` path.
	#[error("{0} exists and is not a symlink; refusing to replace it")]
	ForeignLink(PathBuf),
	/// A file operation failed.
	#[error("{what}: {source}")]
	Io {
		/// The operation and path.
		what: String,
		/// The error.
		source: io::Error,
	},
	/// `wine reg` failed.
	#[error("wine reg: {0}")]
	Wine(String),
}

/// What setup did, for the user.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct Report {
	/// One line per change made.
	pub changes: Vec<String>,
	/// Things that look wrong but did not stop the setup.
	pub warnings: Vec<String>,
}

fn io_err(what: impl std::fmt::Display, path: &Path) -> impl FnOnce(io::Error) -> SetupError {
	let what = format!("{what} {}", path.display());
	move |source| SetupError::Io { what, source }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
	hay.windows(needle.len()).any(|w| w == needle)
}

fn check_prefix(prefix: &Path) -> Result<(), SetupError> {
	if prefix.join("system.reg").is_file() && prefix.join("drive_c").is_dir() {
		Ok(())
	} else {
		Err(SetupError::NotAPrefix(prefix.to_owned()))
	}
}

/// Every `Program Files*\TI Education\<product>` directory.
fn app_dirs(prefix: &Path) -> Vec<PathBuf> {
	let mut apps: Vec<PathBuf> = ["Program Files", "Program Files (x86)"]
		.iter()
		.filter_map(|pf| fs::read_dir(prefix.join("drive_c").join(pf).join("TI Education")).ok())
		.flat_map(|rd| rd.flatten().map(|e| e.path()))
		.collect();
	apps.sort();
	apps
}

/// The `winusb.dll` in `dir`, whatever its case (Wine resolves names case-insensitively).
fn find_winusb(dir: &Path) -> Option<PathBuf> {
	fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| {
		p.file_name()
			.and_then(OsStr::to_str)
			.is_some_and(|n| n.eq_ignore_ascii_case("winusb.dll"))
	})
}

/// Replace `path` by a new inode, so a running TI process keeps its mapping of the old file intact.
fn write_new(path: &Path, data: &[u8]) -> Result<(), SetupError> {
	let dir = path.parent().unwrap_or(Path::new("."));
	let tmp = write_temp(dir, "tmp", data)?;
	fs::rename(&tmp, path).map_err(|e| {
		let _ = fs::remove_file(&tmp);
		io_err("rename to", path)(e)
	})
}

/// Write `data` to a new file with a random name in `dir`; `create_new` never follows a planted symlink.
fn write_temp(dir: &Path, ext: &str, data: &[u8]) -> Result<PathBuf, SetupError> {
	let n = getrandom::u64().map_err(|e| io_err("pick a temporary name in", dir)(io::Error::other(e.to_string())))?;
	let path = dir.join(format!("nspire-wine-{n:016x}.{ext}"));
	let mut f = fs::OpenOptions::new()
		.write(true)
		.create_new(true)
		.mode(0o600)
		.open(&path)
		.map_err(io_err("create", &path))?;
	f.write_all(data).map_err(|e| {
		let _ = fs::remove_file(&path);
		io_err("write", &path)(e)
	})?;
	Ok(path)
}

fn wine_cmd(wine: &OsStr, prefix: &Path, args: &[&str]) -> Result<std::process::Output, SetupError> {
	Command::new(wine)
		.args(args)
		.env("WINEPREFIX", prefix)
		.env("WINEDEBUG", "-all")
		// No Mono/Gecko install prompt if this happens to be the prefix's first start.
		.env("WINEDLLOVERRIDES", "mscoree,mshtml=")
		.stdin(Stdio::null())
		.output()
		.map_err(|e| SetupError::Wine(format!("could not run {}: {e}", wine.to_string_lossy())))
}

/// `wine reg import` of `contents`, through a file in the prefix's own `C:\windows\temp`.
fn reg_import(wine: &OsStr, prefix: &Path, contents: &str) -> Result<(), SetupError> {
	let dir = prefix.join("drive_c/windows/temp");
	fs::create_dir_all(&dir).map_err(io_err("create", &dir))?;
	let file = write_temp(&dir, "reg", contents.replace('\n', "\r\n").as_bytes())?;
	let name = file.file_name().and_then(OsStr::to_str).unwrap_or_default();
	let out = wine_cmd(wine, prefix, &["reg", "import", &format!(r"C:\windows\temp\{name}")]);
	let _ = fs::remove_file(&file);
	let out = out?;
	if out.status.success() {
		Ok(())
	} else {
		Err(SetupError::Wine(format!(
			"import failed: {}",
			String::from_utf8_lossy(&out.stderr).trim()
		)))
	}
}

/// Install the bridge into `prefix`: `dll` is the built shim (`nspire_wine.dll`), `wine` the wine binary.
pub fn install(prefix: &Path, dll: &Path, wine: &OsStr) -> Result<Report, SetupError> {
	check_prefix(prefix)?;
	let apps: Vec<PathBuf> = app_dirs(prefix)
		.into_iter()
		.filter(|a| a.join("jre/bin/java.exe").is_file() && a.join("lib/connectors/nwb_nspire_connector.dll").is_file())
		.collect();
	if apps.is_empty() {
		return Err(SetupError::NoTiSoftware(prefix.to_owned()));
	}
	let shim = fs::read(dll).map_err(io_err("read", dll))?;
	if !contains(&shim, MARKER.as_bytes()) {
		return Err(SetupError::NotTheShim(dll.to_owned()));
	}
	let mut report = Report::default();
	for app in &apps {
		let connector = app.join("lib/connectors/nwb_nspire_connector.dll");
		let code = fs::read(&connector).map_err(io_err("read", &connector))?;
		for need in CONNECTOR_NEEDS.iter().filter(|n| !contains(&code, n)) {
			report.warnings.push(format!(
				"{} no longer contains {:?}; a TI update may have changed how it finds handhelds",
				connector.display(),
				String::from_utf8_lossy(need)
			));
		}
		let bin = app.join("jre/bin");
		let target = find_winusb(&bin).unwrap_or_else(|| bin.join("winusb.dll"));
		match fs::read(&target) {
			Ok(cur) if cur == shim => continue,
			Ok(cur) if !contains(&cur, MARKER.as_bytes()) => return Err(SetupError::ForeignDll(target)),
			Ok(_) => report.changes.push(format!("updated {}", target.display())),
			Err(e) if e.kind() == io::ErrorKind::NotFound => {
				report.changes.push(format!("installed {}", target.display()))
			}
			Err(e) => return Err(io_err("read", &target)(e)),
		}
		write_new(&target, &shim)?;
	}
	let link = prefix.join("dosdevices").join(DOSDEVICE);
	match fs::symlink_metadata(&link) {
		Ok(m) if !m.file_type().is_symlink() => return Err(SetupError::ForeignLink(link)),
		Ok(_) if fs::read_link(&link).is_ok_and(|t| t == Path::new("/dev/null")) => {}
		found => {
			if found.is_ok() {
				fs::remove_file(&link).map_err(io_err("remove", &link))?;
			}
			std::os::unix::fs::symlink("/dev/null", &link).map_err(io_err("create", &link))?;
			report.changes.push(format!("linked {} -> /dev/null", link.display()));
		}
	}
	reg_import(wine, prefix, REG_INSTALL)?;
	report
		.changes
		.push("imported the fake device node, its interface and the java.exe winusb override".into());
	Ok(report)
}

/// Remove everything [`install`] added to `prefix`.
pub fn undo(prefix: &Path, wine: &OsStr) -> Result<Report, SetupError> {
	check_prefix(prefix)?;
	let mut report = Report::default();
	for bin in app_dirs(prefix).into_iter().map(|a| a.join("jre/bin")) {
		let Some(dll) = find_winusb(&bin) else { continue };
		let ours = fs::read(&dll).map_err(io_err("read", &dll))?;
		if contains(&ours, MARKER.as_bytes()) {
			fs::remove_file(&dll).map_err(io_err("remove", &dll))?;
			report.changes.push(format!("removed {}", dll.display()));
		} else {
			report
				.warnings
				.push(format!("left {} alone: it is not the nspire-wine shim", dll.display()));
		}
	}
	let link = prefix.join("dosdevices").join(DOSDEVICE);
	if fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()) {
		fs::remove_file(&link).map_err(io_err("remove", &link))?;
		report.changes.push(format!("removed {}", link.display()));
	}
	reg_import(wine, prefix, REG_UNDO)?;
	report
		.changes
		.push("removed the fake device node, its interface and the java.exe winusb override".into());
	Ok(report)
}

#[cfg(test)]
mod tests {
	use super::*;

	const APP: &str = "drive_c/Program Files/TI Education/TI-Nspire CX CAS Student Software";

	/// A fake prefix with TI's layout and a fake `wine` that logs its calls and keeps every imported .reg.
	struct Fake {
		root: PathBuf,
		prefix: PathBuf,
		wine: PathBuf,
		dll: PathBuf,
	}

	impl Fake {
		fn new(name: &str, with_ti: bool) -> Fake {
			let root = std::env::temp_dir().join(format!("nspire-wine-setup-{name}-{}", std::process::id()));
			let _ = fs::remove_dir_all(&root);
			let prefix = root.join("prefix");
			fs::create_dir_all(prefix.join("dosdevices")).unwrap();
			fs::create_dir_all(prefix.join("drive_c/windows/temp")).unwrap();
			fs::write(prefix.join("system.reg"), "WINE REGISTRY Version 2\n").unwrap();
			if with_ti {
				let app = prefix.join(APP);
				fs::create_dir_all(app.join("jre/bin")).unwrap();
				fs::create_dir_all(app.join("lib/connectors")).unwrap();
				fs::write(app.join("jre/bin/java.exe"), b"MZ").unwrap();
				fs::write(
					app.join("lib/connectors/nwb_nspire_connector.dll"),
					CONNECTOR_NEEDS.concat(),
				)
				.unwrap();
			}
			let source = root.join("wine.sh");
			fs::write(
				&source,
				r#"#!/bin/sh
printf '%s\n' "$*" >> "$WINEPREFIX/../wine-calls.log"
case "$2" in
import) f="$WINEPREFIX/drive_c/$(printf '%s' "$3" | cut -c4- | tr '\\' '/')"; cat "$f" >> "$WINEPREFIX/../imported.reg" ;;
esac
"#,
			)
			.unwrap();
			// A test on another thread that forks while we hold a program open for writing makes it "Text file busy"
			// here, so another process writes the program.
			let wine = root.join("wine");
			let installed = Command::new("install")
				.arg("-m755")
				.args([&source, &wine])
				.status()
				.unwrap();
			assert!(installed.success());
			let dll = root.join("nspire_wine.dll");
			fs::write(&dll, format!("MZ...{MARKER}...v1")).unwrap();
			Fake {
				root,
				prefix,
				wine,
				dll,
			}
		}

		fn installed(&self) -> PathBuf {
			self.prefix.join(APP).join("jre/bin/winusb.dll")
		}

		fn link(&self) -> PathBuf {
			self.prefix.join("dosdevices").join(DOSDEVICE)
		}

		fn log(&self, name: &str) -> String {
			fs::read_to_string(self.root.join(name))
				.unwrap_or_default()
				.replace("\r\n", "\n")
		}

		fn install(&self) -> Result<Report, SetupError> {
			install(&self.prefix, &self.dll, self.wine.as_os_str())
		}

		fn undo(&self) -> Result<Report, SetupError> {
			undo(&self.prefix, self.wine.as_os_str())
		}
	}

	impl Drop for Fake {
		fn drop(&mut self) {
			let _ = fs::remove_dir_all(&self.root);
		}
	}

	#[test]
	fn install_is_idempotent_and_undo_reverts_it() {
		let f = Fake::new("roundtrip", true);
		let r = f.install().unwrap();
		assert!(r.warnings.is_empty(), "{:?}", r.warnings);
		assert_eq!(r.changes.len(), 3, "{:?}", r.changes);
		assert_eq!(fs::read(f.installed()).unwrap(), fs::read(&f.dll).unwrap());
		assert_eq!(fs::read_link(f.link()).unwrap(), Path::new("/dev/null"));
		assert_eq!(f.log("imported.reg"), REG_INSTALL);
		assert_eq!(
			fs::read_dir(f.prefix.join("drive_c/windows/temp")).unwrap().count(),
			0,
			"temp .reg cleaned up"
		);

		let inode = |p: &Path| std::os::unix::fs::MetadataExt::ino(&fs::metadata(p).unwrap());
		let before = inode(&f.installed());
		let r = f.install().unwrap();
		assert_eq!(
			r.changes.len(),
			1,
			"only the (idempotent) registry import: {:?}",
			r.changes
		);
		assert_eq!(inode(&f.installed()), before, "an up-to-date DLL is not rewritten");
		assert_eq!(f.log("imported.reg"), REG_INSTALL.repeat(2));

		// A newer shim replaces the old one.
		fs::write(&f.dll, format!("MZ...{MARKER}...v2")).unwrap();
		let r = f.install().unwrap();
		assert!(r.changes[0].starts_with("updated"), "{:?}", r.changes);
		assert_eq!(fs::read(f.installed()).unwrap(), fs::read(&f.dll).unwrap());

		let r = f.undo().unwrap();
		assert!(!f.installed().exists());
		assert!(fs::symlink_metadata(f.link()).is_err());
		assert!(f.log("imported.reg").ends_with(REG_UNDO));
		let calls = f.log("wine-calls.log");
		assert!(!calls.contains("reg delete"), "undo never deletes whole keys:\n{calls}");
		assert_eq!(r.changes.len(), 3, "{:?}", r.changes);
		let r = f.undo().unwrap();
		assert!(
			r.changes
				.iter()
				.all(|c| !c.starts_with("removed /") && !c.contains("dosdevices")),
			"{:?}",
			r.changes
		);
	}

	#[test]
	fn temporary_files_never_follow_planted_symlinks() {
		let f = Fake::new("symlinks", true);
		let victim = f.root.join("victim");
		fs::write(&victim, b"untouched").unwrap();
		// Where earlier versions wrote their temporary .reg and DLL copy.
		let temp = f.prefix.join("drive_c/windows/temp/nspire-wine-setup.reg");
		let dll_tmp = f.prefix.join(APP).join("jre/bin/winusb.dll.nspire-wine-tmp");
		std::os::unix::fs::symlink(&victim, &temp).unwrap();
		std::os::unix::fs::symlink(&victim, &dll_tmp).unwrap();
		f.install().unwrap();
		f.undo().unwrap();
		assert_eq!(fs::read(&victim).unwrap(), b"untouched");
		assert!(fs::symlink_metadata(&temp).unwrap().file_type().is_symlink());
		assert_eq!(f.log("imported.reg"), format!("{REG_INSTALL}{REG_UNDO}"));
	}

	#[test]
	fn install_into_a_differently_cased_dll_name() {
		let f = Fake::new("case", true);
		let upper = f.prefix.join(APP).join("jre/bin/WINUSB.DLL");
		fs::write(&upper, format!("old {MARKER}")).unwrap();
		f.install().unwrap();
		assert_eq!(fs::read(&upper).unwrap(), fs::read(&f.dll).unwrap());
		assert!(!f.installed().exists(), "no second copy next to it");
		f.undo().unwrap();
		assert!(!upper.exists());
	}

	#[test]
	fn refuses_what_is_not_ours() {
		let f = Fake::new("refuse", true);
		fs::write(f.installed(), b"MZ someone else's winusb").unwrap();
		assert!(matches!(f.install(), Err(SetupError::ForeignDll(_))));
		assert_eq!(fs::read(f.installed()).unwrap(), b"MZ someone else's winusb");
		let r = f.undo().unwrap();
		assert!(f.installed().exists(), "undo leaves a foreign DLL");
		assert_eq!(r.warnings.len(), 1);
		fs::remove_file(f.installed()).unwrap();

		fs::create_dir(f.link()).unwrap();
		assert!(matches!(f.install(), Err(SetupError::ForeignLink(_))));
		fs::remove_dir(f.link()).unwrap();

		fs::write(&f.dll, b"MZ not the shim").unwrap();
		assert!(matches!(f.install(), Err(SetupError::NotTheShim(_))));
		assert!(
			f.log("wine-calls.log").lines().all(|l| !l.starts_with("reg import"))
				|| f.log("imported.reg").ends_with(REG_UNDO)
		);
	}

	#[test]
	fn refuses_a_prefix_without_ti_software() {
		let f = Fake::new("no-ti", false);
		assert!(matches!(f.install(), Err(SetupError::NoTiSoftware(_))));
		assert!(f.log("wine-calls.log").is_empty(), "nothing touched");
		assert!(fs::symlink_metadata(f.link()).is_err());
		let not_prefix = f.root.join("empty");
		fs::create_dir(&not_prefix).unwrap();
		assert!(matches!(
			install(&not_prefix, &f.dll, f.wine.as_os_str()),
			Err(SetupError::NotAPrefix(_))
		));
		assert!(matches!(
			undo(&not_prefix, f.wine.as_os_str()),
			Err(SetupError::NotAPrefix(_))
		));
	}

	#[test]
	fn warns_when_the_connector_changed() {
		let f = Fake::new("changed", true);
		fs::write(
			f.prefix.join(APP).join("lib/connectors/nwb_nspire_connector.dll"),
			b"MZ new connector",
		)
		.unwrap();
		let r = f.install().unwrap();
		assert_eq!(r.warnings.len(), CONNECTOR_NEEDS.len());
	}
}
