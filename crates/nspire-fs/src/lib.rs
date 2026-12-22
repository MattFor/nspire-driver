//! Mount a TI-Nspire calculator as a folder (FUSE) over any [`nspire_link::Calculator`]: a USB
//! [`nspire_link::Device`], the daemon's client, or the simulator in tests.
//!
//! ```no_run
//! use std::path::Path;
//! use std::sync::{Arc, Mutex};
//!
//! use nspire_fs::{MountOptions, SharedCalculator};
//! use nspire_link::{Device, usb};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let found = usb::list()?.into_iter().next().ok_or("no calculator")?;
//! let calc: SharedCalculator = Arc::new(Mutex::new(Box::new(Device::open_usb(&found, usb::Config::Nnse)?)));
//! let mount = nspire_fs::mount(calc, Path::new("/run/media/me/Nspire"), MountOptions::default())?;
//! // The calculator's documents are files and folders below the mount point now.
//! mount.unmount()?;
//! # Ok(())
//! # }
//! ```
//!
//! Mounting needs `/dev/fuse` and `fusermount3` (or `fusermount`); libfuse is not linked.
//!
//! # How file operations map onto the calculator
//!
//! The calculator's file service moves whole files only (protocol.md §12): no reads or writes at an offset,
//! no appends, no attributes besides size and a modification time.
//!
//! **Listings and attributes.** Each folder is listed when first needed and the listing is kept for
//! [`MountOptions::cache_ttl`]; the kernel caches entries and attributes for the same time. This mount's own
//! changes update the cache directly; changes made by other users of the calculator (the daemon's other
//! clients, the handheld itself) show after at most that time. Inode numbers stay the same for an entry for
//! the life of the mount, also across renames. Sizes come from the listings. A modification time is shown when
//! the calculator's clock gives a plausible calendar time; handhelds whose clock was never set count seconds
//! since their last reboot (§12.8), and their entries show the time this mount first saw or last wrote them.
//! Permissions are `0644`/`0755`, and `0444`/`0555` on a read-only mount. Changes of mode, owner and times are
//! accepted and ignored, since the calculator stores none of them, so `cp -p` and `rsync -a` work (rsync then
//! sends unchanged files again unless given `--size-only` or `--checksum`).
//!
//! **Reading.** The first read of an open file fetches all of it; handles open on the same file share that
//! copy, which is dropped when the last one closes. Even reading a few bytes therefore transfers the whole
//! file, and on OS 6.4 every transfer shows a dialog on the handheld, which the daemon has `nspire-link`
//! dismiss. File managers sniff the first bytes of files whose name does not tell their type. GIO marks such an
//! open with `O_NOATIME`: the mount refuses it (`EACCES`) for a file it has not fetched, and GIO goes by the name.
//! For the others, a MIME type registered for `*.tns` (shared-mime-info glob) saves a download per file. When the
//! fetched copy's size
//! differs from the listed one (another program changed the file), the kernel is told to drop the size it
//! cached, so a reader gets the whole file.
//!
//! **Writing.** Writes go to a copy in memory, uploaded as one whole file when the writer closes the file
//! (`flush`) or calls `fsync`. Only the process that opened the file uploads at `close`: a child started
//! meanwhile closes its inherited copy at exec, which must not save a half-written (after `O_TRUNC`, empty)
//! file. `close` and `fsync` return the upload's error: `ENOSPC` when the calculator is
//! full, `EIO` when the link failed, `EBUSY` while TI's software holds the calculator through the Wine bridge.
//! After a failed upload the folder is listed again, so the mount shows what the calculator kept (the previous
//! version, when it refused the file for lack of space); a new file whose upload failed disappears when it is
//! closed. Changes that never reached the calculator (the last close failed, a release gave up after 10 minutes
//! of a busy calculator, or the mount ended first) are written to the recovery folder described below, at the
//! file's path, with ` (2)`, ` (3)`, ... for each later failed edit. A write into part of an existing file
//! fetches the file first;
//! `O_TRUNC` and `truncate` to zero do not. `truncate(2)` on a file that no handle has open for writing changes
//! the calculator at once (readers then see the new length) and returns the upload's error; with a writer open
//! it waits for that writer's close. An upload that only `release` can do (writes through `mmap` after
//! `close`) has nobody to report a failure to and logs it as an error. Files are limited to 128 MiB, more than
//! any calculator stores (`EFBIG`).
//!
//! **Renaming.** The calculator renames and moves files and folders, but refuses a target that exists, while
//! POSIX `rename` replaces it atomically. Over an existing file the mount copies the source onto the target
//! (the calculator's copy overwrites) and then deletes the source, so the target name holds a complete file at
//! every moment; when there is no room for the copy it deletes the target and renames instead, and a link
//! failure between those two steps leaves the new contents under the old name. A folder replaces an empty
//! folder by deleting it first. `RENAME_EXCHANGE` and `RENAME_WHITEOUT` give `EINVAL`.
//!
//! **Names.** The calculator stores only `.tns` documents: PutFile and the targets of Rename and Copy are
//! refused with `FF 15` otherwise (§12.4, §12.6), also for an uppercase `.TNS` (verified on OS 6.4). Its own OS
//! keeps a few other files (`themes.csv`, `NspireLogs.zip`); they are listed and can be read, deleted and
//! renamed to a `.tns` name, but they are read-only, since the calculator would not take them back. A new file
//! is handled by its name:
//!
//! - a name ending in lowercase `.tns`, hidden ones (`.homework.tns`) included: a document, uploaded as
//!   described above;
//! - the temporary file of a tool that writes next to a file and then renames or deletes it: GIO's
//!   `.goutputstream-XXXXXX` (gedit, Nautilus), mkstemp's `.name.XXXXXX` (rsync), vim's swap files `.name.sw?`,
//!   Emacs's auto-saves `#name#`, partial downloads `name.part` (Firefox, KIO) and `name.crdownload` (Chromium).
//!   These stay in memory and never reach the calculator, so that saving through a temporary file, rsync and
//!   browser downloads work: renaming one to a document name uploads it. Together they may take 256 MiB
//!   (`ENOSPC` beyond). Whatever is still there when the mount ends (unmount, also after the calculator was
//!   unplugged, or the owner dropping the [`Mount`] at shutdown) is written to the recovery folder,
//!   [`MountOptions::recovery_dir`] ([`default_recovery_dir`] of the `fs_name` by default), at its
//!   path on the calculator and readable by the user only, and each file is logged as a warning; a name taken by
//!   an earlier mount gets ` (2)`, ` (3)`, ... The mount deletes a file there only once the calculator has taken
//!   the same bytes at the same path; every other one stays until the user deletes it. A process killed outright
//!   loses the files in memory. A calculator file is never
//!   renamed to such a name (`EPERM`): its contents would only live in memory;
//! - any other name (`photo.jpg`, `notes.tns~`, `report.tmp`, `.DS_Store`, `.directory`, vim's `4913` probe):
//!   refused at once with `EINVAL`, so a `mv` or `cp` into the mount fails visibly and keeps the source, instead
//!   of seeming to store a file that the calculator cannot hold.
//!
//! Folders may have any name except a hidden one (`EPERM`). That keeps `.Trash-1000` and `.git` off the
//! calculator; file managers then offer to delete permanently instead of moving to the trash.
//!
//! **Letter case.** The calculator matches names without regard to case (OS 6.4): an Attributes request for
//! `CASE.TNS` finds `case.tns`, a PutFile of `A.tns` silently replaces `a.tns` (taking the new spelling), and
//! NewFolder and Rename refuse a name that differs from an existing one only in case. The mount keeps names as
//! the calculator spells them and looks them up exactly, but refuses with `EEXIST` to create a document or
//! folder, or to rename something, to a name that differs only in case from another entry of the folder, so
//! that `cp Notes.tns` into a folder holding `notes.tns` cannot overwrite it unseen. Renaming an entry to
//! another case of its own name works: it goes through a temporary name (`.nspire-recase-<inode>`), and a
//! failed second step renames it back.
//!
//! The characters `: ? * " < > |` and `\`, control characters and names that are not UTF-8 give `EINVAL`, and
//! paths longer than [`nspire_link::path::MAX_PATH`] bytes `ENAMETOOLONG` (a too-long folder name rebooted OS
//! 6.4, §12.9); all of this is checked before anything is sent. Symbolic and hard links, device nodes and
//! extended attributes do not exist on the calculator.
//!
//! **Errors.** Calculator errors map to errno values: not found `ENOENT`, exists `EEXIST`, not empty
//! `ENOTEMPTY`, is a folder `EISDIR`, not a folder `ENOTDIR`, invalid path `EINVAL`, storage full `ENOSPC`,
//! refused `EPERM`, unsupported `ENOTSUP`, busy `EBUSY`, a calculator that stops answering `ETIMEDOUT`, protocol
//! errors and other transport failures `EIO`. A calculator that is unplugged answers `EIO` to every operation
//! that needs it (cached listings still answer until they expire) and the mount stays until its owner unmounts
//! it.
//!
//! **Concurrency.** Four threads take requests from the kernel. Each request that may need the calculator runs on
//! a thread of its own and waits there for the calculator's mutex, which other users of the [`SharedCalculator`]
//! share; cached lookups, attributes and listings, and reads and writes of files already in memory never wait
//! for a transfer, also while slow requests wait.
//!
//! **Mount.** The mount is of type `fuse.nspire`, its source is [`MountOptions::fs_name`], and it is mounted
//! with `default_permissions,noexec,nosuid,nodev,noatime`, plus `ro` for a read-only mount. Only the mounting
//! user can access it.
//!
//! [`MountOptions::show_in_file_managers`] adds the mount option `x-gvfs-show` (or `x-gvfs-hide`).
//! `fusermount3` (verified with 3.18) records such options in libmount's `/run/mount/utab`, where GIO reads
//! them: with `x-gvfs-show`, `gio mount -l` listed a mount in `/tmp`, which GIO otherwise never shows (it shows
//! mounts below `/media`, `/run/media/$USER` and the home folder, outside hidden folders). A `fusermount` that
//! refuses `x-` options gets the mount without them, and then only the mount location counts. KDE's Solid has
//! rules of its own and was not tested.
//!
//! **Unmount.** [`Mount::unmount`] and dropping the [`Mount`] unmount lazily (`fusermount3 -u -z`): a mount in
//! use disappears from the namespace at once and its filesystem keeps serving open files until they are
//! closed. Temporary files and unsaved changes still in memory are saved to the recovery folder before `unmount`
//! returns, and again, if they changed, when a lazily unmounted filesystem finally ends. If the process dies
//! without unmounting, the mount point is left "not connected" until `fusermount3 -u` runs on it.

mod caller;
mod core;
mod fuse;
mod names;

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fuser::{BackgroundSession, Config, MountOption};
use log::{info, warn};
use nspire_link::Calculator;

/// A calculator shared between the filesystem and other users of the same device (the daemon serialises
/// requests on this mutex).
pub type SharedCalculator = Arc<Mutex<Box<dyn Calculator>>>;

/// Request threads of a mount.
const THREADS: usize = 4;
/// How long [`Mount::unmount`] waits for the filesystem to finish before leaving a busy mount to end by itself.
const UNMOUNT_WAIT: Duration = Duration::from_secs(2);

/// How to mount a calculator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountOptions {
	/// Refuse every change (`EROFS`); reading never modifies the calculator.
	pub read_only: bool,
	/// Source shown in the mount table (`/proc/self/mountinfo`, `df`, `mount`). Characters other than ASCII
	/// letters, digits and `._+-:@` become `_`, since the mount helper splits options at `,`; empty becomes
	/// `nspire`.
	pub fs_name: String,
	/// How long folder listings, attributes and the free-space figure stay cached.
	pub cache_ttl: Duration,
	/// List the mount among the devices of GIO-based file managers (Nautilus, Thunar, Nemo, Caja) wherever it
	/// is mounted (mount option `x-gvfs-show`), or hide it even where they would list it by its location
	/// (`x-gvfs-hide`). See the crate documentation.
	pub show_in_file_managers: bool,
	/// Where temporary files that only ever lived in this mount's memory are saved when it ends (see the crate
	/// documentation). `None`: [`default_recovery_dir`] of `fs_name`. Give each calculator its own: a mount deletes
	/// the copies here that hold what its calculator has just taken at the same path.
	pub recovery_dir: Option<PathBuf>,
}

impl Default for MountOptions {
	/// Read-write, source `nspire`, two-second cache, shown in file managers, default recovery folder.
	fn default() -> Self {
		MountOptions {
			read_only: false,
			fs_name: "nspire".into(),
			cache_ttl: Duration::from_secs(2),
			show_in_file_managers: true,
			recovery_dir: None,
		}
	}
}

/// `$XDG_CACHE_HOME/nspire/unsaved/<name>`, or `~/.cache/nspire/unsaved/<name>`; the characters of `name` are
/// limited as those of [`MountOptions::fs_name`].
pub fn default_recovery_dir(name: &str) -> PathBuf {
	let cache = std::env::var_os("XDG_CACHE_HOME")
		.map(PathBuf::from)
		.filter(|p| p.is_absolute())
		.or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
		.unwrap_or_else(std::env::temp_dir);
	cache.join("nspire").join("unsaved").join(source_name(name))
}

/// A mounted calculator. Dropping it unmounts, like [`Mount::unmount`].
pub struct Mount {
	session: Option<BackgroundSession>,
	core: Arc<core::Core>,
	mountpoint: PathBuf,
}

impl std::fmt::Debug for Mount {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Mount")
			.field("mountpoint", &self.mountpoint)
			.field("mounted", &self.session.is_some())
			.finish()
	}
}

impl Mount {
	/// Where the calculator is mounted.
	pub fn mountpoint(&self) -> &Path {
		&self.mountpoint
	}

	/// Unmount. A mount in use (an open file, a shell inside it) is detached at once and its filesystem ends
	/// when the last file is closed (lazy unmount); this returns after at most about two seconds either way.
	/// Temporary files and unsaved changes still in memory are saved to the recovery folder before it returns.
	pub fn unmount(mut self) -> io::Result<()> {
		self.finish()
	}

	fn finish(&mut self) -> io::Result<()> {
		let Some(session) = self.session.take() else {
			return Ok(());
		};
		let (tx, rx) = mpsc::channel();
		let spawned = std::thread::Builder::new()
			.name("nspire-fs-unmount".into())
			.spawn(move || {
				// The receiver is gone only when the mount was busy and nobody waits any more.
				let _ = tx.send(session.umount_and_join());
			});
		// Also when the process exits right after: a busy mount's filesystem saves again when it ends.
		let waited = spawned.map(|_| rx.recv_timeout(UNMOUNT_WAIT));
		self.core.rescue();
		match waited? {
			Ok(result) => {
				info!("unmounted {}", self.mountpoint.display());
				result
			}
			Err(_) => {
				info!(
					"{} is busy: detached; it ends when its last file is closed",
					self.mountpoint.display()
				);
				Ok(())
			}
		}
	}
}

impl Drop for Mount {
	fn drop(&mut self) {
		if let Err(e) = self.finish() {
			warn!("unmounting {}: {e}", self.mountpoint.display());
		}
	}
}

fn mount_options(opts: &MountOptions) -> Vec<MountOption> {
	vec![
		MountOption::FSName(source_name(&opts.fs_name)),
		MountOption::Subtype("nspire".into()),
		MountOption::DefaultPermissions,
		MountOption::NoExec,
		MountOption::NoSuid,
		MountOption::NoDev,
		MountOption::NoAtime,
		if opts.read_only {
			MountOption::RO
		} else {
			MountOption::RW
		},
		// GIO reads these from libmount's utab, where fusermount3 records them.
		MountOption::CUSTOM(
			if opts.show_in_file_managers {
				"x-gvfs-show"
			} else {
				"x-gvfs-hide"
			}
			.into(),
		),
	]
}

/// Keep `fs_name` to characters the mount helper passes through unchanged.
fn source_name(fs_name: &str) -> String {
	let s: String = fs_name
		.chars()
		.map(|c| {
			if c.is_ascii_alphanumeric() || "._+-:@".contains(c) {
				c
			} else {
				'_'
			}
		})
		.collect();
	if s.is_empty() { "nspire".into() } else { s }
}

/// Mount `calc` at `mountpoint`, an existing folder. The filesystem runs on background threads until the
/// returned [`Mount`] is unmounted or dropped.
pub fn mount(calc: SharedCalculator, mountpoint: &Path, opts: MountOptions) -> io::Result<Mount> {
	// `/proc/self` belongs to the process's effective user and group: files appear as the mounting user's.
	let me = std::fs::metadata("/proc/self")?;
	let core = Arc::new(core::Core::new(
		calc,
		opts.cache_ttl,
		opts.read_only,
		(me.uid(), me.gid()),
		opts.recovery_dir
			.clone()
			.unwrap_or_else(|| default_recovery_dir(&opts.fs_name)),
	));
	let fs = || fuse::NspireFs {
		core: Arc::clone(&core),
		openers: Arc::default(),
	};
	let mut config = Config::default();
	config.n_threads = Some(THREADS);
	config.mount_options = mount_options(&opts);
	let session = match fuser::Session::new(fs(), mountpoint, &config) {
		// Older fusermount builds (and the kernel, when mounting as root) refuse `x-` options.
		Err(e) if e.to_string().contains("x-gvfs") => {
			warn!(
				"mounting {} with x-gvfs options failed ({e}); mounting without them",
				mountpoint.display()
			);
			config.mount_options.retain(|o| !matches!(o, MountOption::CUSTOM(_)));
			fuser::Session::new(fs(), mountpoint, &config)?
		}
		session => session?,
	}
	.spawn()?;
	let _ = core.kernel.set(session.notifier());
	info!(
		"mounted {} at {}{}",
		opts.fs_name,
		mountpoint.display(),
		if opts.read_only { " (read-only)" } else { "" }
	);
	Ok(Mount {
		session: Some(session),
		core,
		mountpoint: mountpoint.to_owned(),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn options() {
		let o = mount_options(&MountOptions::default());
		assert!(o.contains(&MountOption::CUSTOM("x-gvfs-show".into())));
		assert!(o.contains(&MountOption::RW) && o.contains(&MountOption::DefaultPermissions));
		assert!(o.contains(&MountOption::FSName("nspire".into())));
		let o = mount_options(&MountOptions {
			read_only: true,
			show_in_file_managers: false,
			fs_name: "a,b".into(),
			..MountOptions::default()
		});
		assert!(o.contains(&MountOption::CUSTOM("x-gvfs-hide".into())));
		assert!(o.contains(&MountOption::RO) && !o.contains(&MountOption::RW));
		assert!(o.contains(&MountOption::FSName("a_b".into())));
	}

	#[test]
	fn default_recovery_dirs() {
		let dir = default_recovery_dir("1012AB/x");
		assert!(dir.ends_with("nspire/unsaved/1012AB_x"), "{}", dir.display());
	}

	#[test]
	fn source_names() {
		assert_eq!(source_name("nspire:1C0000"), "nspire:1C0000");
		assert_eq!(
			source_name("TI-Nspire CX II, x=allow_other"),
			"TI-Nspire_CX_II__x_allow_other"
		);
		assert_eq!(source_name("ż"), "_");
		assert_eq!(source_name(""), "nspire");
	}
}
