//! Automount: where calculators are mounted and how the folders are named, behind a [`Mounter`] so tests can
//! run without FUSE.
//!
//! **Location.** File managers built on GIO (Thunar, Nautilus, Nemo, Caja, PCManFM) list a mount under
//! "Devices" only if its path is in `/media/`, `/run/media/$USER/` or the home directory, and not inside a
//! dot-folder (`g_unix_mount_guess_should_display`), and the first two need root. gvfs's udisks2 volume monitor,
//! which GIO uses instead whenever gvfs is installed, also lists a mount marked `x-gvfs-show` wherever it is;
//! `nspire-fs` adds that option and `fusermount3` (3.18) records it in `/run/mount/utab`. So the daemon mounts in
//! `$XDG_RUNTIME_DIR/nspire/<calculator name>` (nothing appears in the home folder, as with an MTP phone) when
//! the gvfs monitor is installed and the mark is in utab, and in `~/nspire/<calculator name>` otherwise
//! ([`MountDirs::with_fallback`]). Tested with GLib 2.88, gvfs 1.62 and Thunar 4.20; see the README. KDE's
//! Dolphin lists devices through Solid, which shows neither, so there the calculator is a folder like any other.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use log::{debug, info, warn};
use nspire_link::Calculator;

/// A calculator shared between the filesystem and the daemon's other users (the `nspire-fs` contract).
pub type SharedCalculator = Arc<Mutex<Box<dyn Calculator>>>;

/// Mounts calculators as filesystems.
pub trait Mounter: Send + Sync {
	/// Mount `calc` at `dir` (an existing, empty folder). `fs_name` is the source shown in the mount table
	/// (`nspire:<port>`), `label` the calculator's name.
	fn mount(&self, calc: SharedCalculator, dir: &Path, fs_name: &str, label: &str) -> io::Result<Box<dyn Mounted>>;

	/// [`Mounter::mount`] of the calculator with this ID ([`nspire_link::DeviceInfo::id`]): what a mount keeps for
	/// later belongs to the calculator, not to the port. The daemon calls this one.
	fn mount_with_id(
		&self,
		calc: SharedCalculator,
		dir: &Path,
		fs_name: &str,
		label: &str,
		id: &str,
	) -> io::Result<Box<dyn Mounted>> {
		let _ = id;
		self.mount(calc, dir, fs_name, label)
	}
}

/// The recovery folder's name for the calculator `id`: its letters and digits (the ID comes from the device).
/// `None` without any: the port's folder then.
fn recovery_name(id: &str) -> Option<String> {
	let name: String = id.chars().filter(char::is_ascii_alphanumeric).take(64).collect();
	(!name.is_empty()).then_some(name)
}

/// A live mount.
pub trait Mounted: Send {
	/// Whether the mount is still in place (the user can unmount it from the file manager: "eject").
	fn is_mounted(&self) -> bool;

	/// Unmount, lazily if files are still open.
	fn unmount(self: Box<Self>) -> io::Result<()>;
}

/// [`Mounter`] over `nspire-fs` (FUSE).
#[derive(Debug, Default)]
pub struct FuseMounter;

impl Mounter for FuseMounter {
	fn mount(&self, calc: SharedCalculator, dir: &Path, fs_name: &str, label: &str) -> io::Result<Box<dyn Mounted>> {
		self.mount_with_id(calc, dir, fs_name, label, "")
	}

	fn mount_with_id(
		&self,
		calc: SharedCalculator,
		dir: &Path,
		fs_name: &str,
		_label: &str,
		id: &str,
	) -> io::Result<Box<dyn Mounted>> {
		let opts = nspire_fs::MountOptions {
			fs_name: fs_name.to_owned(),
			recovery_dir: recovery_name(id).map(|n| nspire_fs::default_recovery_dir(&n)),
			..nspire_fs::MountOptions::default()
		};
		Ok(Box::new(nspire_fs::mount(calc, dir, opts)?))
	}
}

impl Mounted for nspire_fs::Mount {
	fn is_mounted(&self) -> bool {
		is_mounted(self.mountpoint())
	}

	fn unmount(self: Box<Self>) -> io::Result<()> {
		nspire_fs::Mount::unmount(*self)
	}
}

/// The calculator's name as a folder name: no `/`, control or format characters ([`crate::clean_text`]: no
/// U+202E to disguise it), no leading dots (GIO hides anything below a dot-folder), at most 200 bytes, never
/// empty.
pub fn folder_name(name: &str) -> String {
	let mut s: String = crate::clean_text(name).replace('/', "_");
	s = s.trim().trim_start_matches('.').trim_start().to_owned();
	if s.len() > 200 {
		let mut end = 200;
		while !s.is_char_boundary(end) {
			end -= 1;
		}
		s.truncate(end);
		s = s.trim_end().to_owned();
	}
	if s.is_empty() { "TI-Nspire".to_owned() } else { s }
}

/// The base folder and the folders made in it.
#[derive(Debug)]
pub struct MountDirs {
	base: PathBuf,
	/// Where to go if file managers would not list mounts in `base` (see [`MountDirs::fall_back`]).
	fallback: Option<PathBuf>,
	/// Bases that did not exist before; each is removed again once empty.
	created: Vec<PathBuf>,
}

/// Whether `path` is an empty directory (not following a symlink).
fn empty_dir(path: &Path) -> io::Result<bool> {
	let meta = fs::symlink_metadata(path)?;
	Ok(meta.is_dir() && fs::read_dir(path)?.next().is_none())
}

impl MountDirs {
	/// Mount folders go into `base` (created when first needed).
	pub fn new(base: PathBuf) -> MountDirs {
		MountDirs {
			base,
			fallback: None,
			created: Vec::new(),
		}
	}

	/// Like [`MountDirs::new`], with a base to switch to for good when mounts in `base` turn out invisible to
	/// file managers.
	pub fn with_fallback(base: PathBuf, fallback: PathBuf) -> MountDirs {
		MountDirs {
			fallback: Some(fallback),
			..MountDirs::new(base)
		}
	}

	/// The base folder.
	pub fn base(&self) -> &Path {
		&self.base
	}

	/// Whether a fallback base is still available.
	pub fn has_fallback(&self) -> bool {
		self.fallback.is_some()
	}

	/// Use the fallback base from now on; `false` if there is none.
	pub fn fall_back(&mut self) -> bool {
		let Some(f) = self.fallback.take() else { return false };
		warn!("mounting calculators in {} from now on", f.display());
		self.base = f;
		self.remove_empty_bases();
		true
	}

	fn remove_empty_bases(&mut self) {
		self.created
			.retain(|b| !(empty_dir(b).unwrap_or(false) && fs::remove_dir(b).is_ok()));
	}

	/// Make a mount folder for `wanted` (already a [`folder_name`]): `wanted`, else `wanted (2)`, `(3)`... skipping
	/// names in `taken` and anything in the way that is not an empty folder. A dead mount of ours in the way is
	/// unmounted first. Returns the name and path.
	pub fn prepare(&mut self, wanted: &str, taken: &HashSet<String>) -> io::Result<(String, PathBuf)> {
		if !self.base.exists() {
			fs::create_dir_all(&self.base)?;
			self.created.push(self.base.clone());
			info!("created the mount folder {}", self.base.display());
		}
		for n in 1..=99 {
			let name = if n == 1 {
				wanted.to_owned()
			} else {
				format!("{wanted} ({n})")
			};
			if taken.contains(&name) {
				continue;
			}
			let path = self.base.join(&name);
			match empty_dir(&path) {
				Err(e) if e.kind() == io::ErrorKind::NotFound => {
					fs::create_dir(&path)?;
					return Ok((name, path));
				}
				Ok(true) => return Ok((name, path)),
				Ok(false) => continue,
				Err(e) if is_dead_mount(&e) => {
					warn!("{} is a dead mount; unmounting it", path.display());
					lazy_unmount(&path)?;
					if empty_dir(&path).unwrap_or(false) {
						return Ok((name, path));
					}
				}
				Err(e) => debug!("skipping {}: {e}", path.display()),
			}
		}
		Err(io::Error::new(
			io::ErrorKind::AlreadyExists,
			format!("no free folder name for {wanted:?}"),
		))
	}

	/// Remove a mount folder after its unmount (only if empty), and the base folder if we made it and it is
	/// empty now.
	pub fn release(&mut self, dir: &Path) {
		match fs::remove_dir(dir) {
			Err(e) if e.kind() != io::ErrorKind::NotFound => debug!("left {} in place: {e}", dir.display()),
			_ => {}
		}
		self.remove_empty_bases();
	}

	/// Unmount dead mounts of ours (source `nspire:...`) in the base folders, left by a daemon that was killed.
	pub fn clean_stale(&self) {
		for m in mounts().unwrap_or_default() {
			let parent = m.point.parent();
			let ours = m.source.starts_with("nspire:")
				&& (parent == Some(self.base.as_path()) || parent.is_some() && parent == self.fallback.as_deref());
			if ours && matches!(fs::metadata(&m.point), Err(e) if is_dead_mount(&e)) {
				warn!("unmounting {} left behind by an earlier nspired", m.point.display());
				if lazy_unmount(&m.point).is_ok() {
					let _ = fs::remove_dir(&m.point);
				}
			}
		}
	}
}

/// A FUSE mount whose server is gone: `ENOTCONN`, or `ECONNREFUSED` when it died before answering FUSE's init.
fn is_dead_mount(e: &io::Error) -> bool {
	matches!(e.kind(), io::ErrorKind::NotConnected | io::ErrorKind::ConnectionRefused)
}

/// One line of `/proc/self/mountinfo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountEntry {
	/// Mount point.
	pub point: PathBuf,
	/// Filesystem type, e.g. `fuse.nspire`.
	pub fstype: String,
	/// Source, e.g. `nspire:usb:1-9`.
	pub source: String,
}

/// Undo the kernel's octal escapes (`\040` for a space).
fn unescape(s: &str) -> String {
	let b = s.as_bytes();
	let mut out = Vec::with_capacity(b.len());
	let mut i = 0;
	while i < b.len() {
		let octal = b
			.get(i + 1..i + 4)
			.filter(|o| o.iter().all(|c| (b'0'..=b'7').contains(c)));
		match (b[i], octal) {
			(b'\\', Some(o)) => {
				out.push((o[0] - b'0') * 64 + (o[1] - b'0') * 8 + (o[2] - b'0'));
				i += 4;
			}
			(c, _) => {
				out.push(c);
				i += 1;
			}
		}
	}
	String::from_utf8_lossy(&out).into_owned()
}

/// Parse mountinfo text.
pub fn parse_mountinfo(text: &str) -> Vec<MountEntry> {
	text.lines()
		.filter_map(|line| {
			let (left, right) = line.split_once(" - ")?;
			let point = left.split(' ').nth(4)?;
			let mut r = right.split(' ');
			Some(MountEntry {
				point: PathBuf::from(unescape(point)),
				fstype: unescape(r.next()?),
				source: unescape(r.next()?),
			})
		})
		.collect()
}

/// The current mount table.
pub fn mounts() -> io::Result<Vec<MountEntry>> {
	Ok(parse_mountinfo(&fs::read_to_string("/proc/self/mountinfo")?))
}

/// Whether something is mounted at `dir`.
pub fn is_mounted(dir: &Path) -> bool {
	mounts().is_ok_and(|m| m.iter().any(|e| e.point == dir))
}

/// Whether gvfs's udisks2 volume monitor is installed: GIO file managers then list mounts marked `x-gvfs-show`
/// wherever they are.
pub fn gvfs_lists_marked_mounts() -> bool {
	let data_home = std::env::var_os("XDG_DATA_HOME")
		.map(PathBuf::from)
		.or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
	let data_dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
	data_home
		.into_iter()
		.chain(data_dirs.split(':').filter(|d| !d.is_empty()).map(PathBuf::from))
		.any(|d| {
			d.join("dbus-1/services/org.gtk.vfs.UDisks2VolumeMonitor.service")
				.is_file()
		})
}

/// Whether libmount's `/run/mount/utab` marks the mount at `dir` `x-gvfs-show` (`fusermount3` 3.18 records the
/// `x-` options it is given there; older or stricter ones do not).
pub fn marked_for_file_managers(dir: &Path) -> bool {
	fs::read_to_string("/run/mount/utab").is_ok_and(|t| utab_marks(&t, dir))
}

fn utab_marks(utab: &str, dir: &Path) -> bool {
	utab.lines().any(|l| {
		let field = |k: &str| l.split(' ').find_map(|f| f.strip_prefix(k)).map(unescape);
		field("TARGET=").is_some_and(|t| Path::new(&t) == dir)
			&& field("OPTS=").is_some_and(|o| o.split(',').any(|o| o == "x-gvfs-show"))
	})
}

/// Detach a FUSE mount even if it is busy or dead (`fusermount3 -uz`, else `fusermount -uz`).
pub fn lazy_unmount(dir: &Path) -> io::Result<()> {
	let mut last = io::Error::other("no fusermount found");
	for prog in ["fusermount3", "fusermount"] {
		match Command::new(prog)
			.arg("-u")
			.arg("-z")
			.arg(dir)
			.stdin(Stdio::null())
			.stderr(Stdio::piped())
			.output()
		{
			Ok(o) if o.status.success() => return Ok(()),
			Ok(o) => {
				last = io::Error::other(format!("{prog}: {}", String::from_utf8_lossy(&o.stderr).trim()));
			}
			Err(e) => last = e,
		}
	}
	Err(last)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn folder_names() {
		assert_eq!(folder_name("TI-Nspire CX II CAS"), "TI-Nspire CX II CAS");
		assert_eq!(folder_name("a/b"), "a_b");
		assert_eq!(folder_name("  ..hidden "), "hidden");
		assert_eq!(folder_name("."), "TI-Nspire");
		assert_eq!(folder_name(""), "TI-Nspire");
		assert_eq!(folder_name("x\ny\0z"), "xyz");
		assert_eq!(folder_name("x\u{202e}gpj.exe"), "xgpj.exe");
		let long = "é".repeat(150);
		let f = folder_name(&long);
		assert!(f.len() <= 200 && f.chars().all(|c| c == 'é'));
	}

	#[test]
	fn recovery_names() {
		assert_eq!(recovery_name("10-12 AB").as_deref(), Some("1012AB"));
		assert_eq!(recovery_name("../../x\u{202e}").as_deref(), Some("x"));
		assert_eq!(recovery_name(&"7".repeat(300)).unwrap().len(), 64);
		for none in ["", "..", "/", "é"] {
			assert_eq!(recovery_name(none), None);
		}
	}

	#[test]
	fn mountinfo_lines() {
		let text = "36 35 98:0 /mnt1 /mnt/parent rw,noatime master:1 - ext3 /dev/root rw,errors=continue\n\
			80 47 0:52 / /home/u/nspire/TI-Nspire\\040CX\\040II rw,nosuid shared:5 - fuse.nspire nspire:usb:1-9 rw\n\
			garbage\n";
		let m = parse_mountinfo(text);
		assert_eq!(m.len(), 2);
		assert_eq!(m[0].point, Path::new("/mnt/parent"));
		assert_eq!(m[1].point, Path::new("/home/u/nspire/TI-Nspire CX II"));
		assert_eq!(
			(m[1].fstype.as_str(), m[1].source.as_str()),
			("fuse.nspire", "nspire:usb:1-9")
		);
		assert_eq!(unescape("a\\134b\\0"), "a\\b\\0");
	}

	#[test]
	fn utab_lines() {
		let utab = "SRC=nspire:usb:1-1 TARGET=/run/user/1000/nspire/TI-Nspire\\040CX ROOT=/ OPTS=x-gvfs-show\n\
			SRC=x TARGET=/mnt/other ROOT=/ OPTS=x-gvfs-hide,x-y\n";
		assert!(utab_marks(utab, Path::new("/run/user/1000/nspire/TI-Nspire CX")));
		assert!(!utab_marks(utab, Path::new("/mnt/other")));
		assert!(!utab_marks(utab, Path::new("/run/user/1000/nspire")));
		assert!(!utab_marks("", Path::new("/")));
	}

	#[test]
	fn proc_mountinfo_has_the_root() {
		assert!(is_mounted(Path::new("/")));
	}

	#[test]
	fn prepare_skips_taken_and_occupied_names() {
		let base = std::env::temp_dir().join(format!("nspired-dirs-{}", std::process::id()));
		let _ = fs::remove_dir_all(&base);
		let mut dirs = MountDirs::new(base.join("nspire"));
		let none = HashSet::new();
		let (n, p) = dirs.prepare("Calc", &none).unwrap();
		assert_eq!((n.as_str(), p.is_dir()), ("Calc", true));
		// An empty folder is reused; a non-empty one or a file is never mounted over.
		assert_eq!(dirs.prepare("Calc", &none).unwrap().0, "Calc");
		fs::write(p.join("user file"), b"x").unwrap();
		assert_eq!(dirs.prepare("Calc", &none).unwrap().0, "Calc (2)");
		fs::write(dirs.base().join("Calc (3)"), b"x").unwrap();
		let taken: HashSet<String> = ["Calc (2)".to_owned()].into();
		assert_eq!(dirs.prepare("Calc", &taken).unwrap().0, "Calc (4)");
		// Release removes only empty folders, and the base once empty.
		dirs.release(&p);
		assert!(p.exists());
		for n in ["Calc (2)", "Calc (4)"] {
			dirs.release(&dirs.base().join(n));
		}
		fs::remove_file(p.join("user file")).unwrap();
		fs::remove_file(dirs.base().join("Calc (3)")).unwrap();
		dirs.release(&p);
		assert!(!dirs.base().exists());
		// Falling back moves to the other base for good and removes the first one once empty.
		let mut dirs = MountDirs::with_fallback(base.join("a"), base.join("b"));
		let (_, p) = dirs.prepare("Calc", &none).unwrap();
		dirs.release(&p);
		assert!(!base.join("a").exists());
		let (_, p) = dirs.prepare("Calc", &none).unwrap();
		assert!(dirs.fall_back() && !dirs.has_fallback() && !dirs.fall_back());
		dirs.release(&p);
		assert!(!base.join("a").exists());
		let (_, q) = dirs.prepare("Calc", &none).unwrap();
		assert_eq!(q, base.join("b/Calc"));
		dirs.release(&q);
		assert!(!base.join("b").exists());
		fs::remove_dir_all(&base).unwrap();
	}
}
