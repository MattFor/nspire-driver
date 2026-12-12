//! The filesystem mounted through the kernel over a simulated calculator: `ls`, `stat`, `cat`, `cp`, `mv`,
//! `rm`, `rsync`, editors' save patterns, read-only mounts and faults, for a classic model and a CX II.
//!
//! Mount points go below `$NSPIRE_FS_TEST_DIR` (default: `nspire-fs-tests` in the temp directory). Every test
//! is skipped with a message when `/dev/fuse` or `fusermount3` is missing.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use nspire_fs::{Mount, MountOptions, SharedCalculator};
use nspire_link::{Device, Options, TimeSource};
use nspire_sim::{Fault, Model, Phase, Profile, SimCalculator};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn base() -> PathBuf {
	std::env::var_os("NSPIRE_FS_TEST_DIR")
		.map(PathBuf::from)
		.unwrap_or_else(|| std::env::temp_dir().join("nspire-fs-tests"))
}

fn fuse_available() -> bool {
	Path::new("/dev/fuse").exists()
		&& ["fusermount3", "fusermount"]
			.iter()
			.any(|h| Command::new(h).arg("-V").output().is_ok())
}

macro_rules! need_fuse {
	() => {
		if !fuse_available() {
			eprintln!("skipped: /dev/fuse or fusermount3 is not available");
			return;
		}
	};
}

/// A classic-framing model and the CX II the protocol was verified on.
fn profiles() -> [(&'static str, Profile); 2] {
	[
		("cx", Model::NspireCx.profile()),
		("cx2", Model::NspireCx2TCas.profile()),
	]
}

/// Hidden from file managers (a desktop's GIO would otherwise list test mounts and look into them), and saving
/// leftover temporary files below the test base, never in the user's cache.
fn opts() -> MountOptions {
	MountOptions {
		fs_name: "nspire-test".into(),
		cache_ttl: Duration::from_secs(1),
		show_in_file_managers: false,
		recovery_dir: Some(base().join(format!("unsaved-{}", std::process::id()))),
		..MountOptions::default()
	}
}

/// Whether `cond` holds within five seconds. The kernel sends `release` after `close` returns, so what the last
/// close of a file does (dropping a document that was never saved) shows a moment later.
fn eventually(cond: impl Fn() -> bool) -> bool {
	let end = Instant::now() + Duration::from_secs(5);
	while !cond() {
		if Instant::now() > end {
			return false;
		}
		thread::sleep(Duration::from_millis(20));
	}
	true
}

fn data(n: usize) -> Vec<u8> {
	(0..n).map(|i| (i * 31 + n) as u8).collect()
}

/// A fresh, unique, empty folder below the test base.
fn scratch(name: &str) -> PathBuf {
	let dir = base().join(format!(
		"{name}-{}-{}",
		std::process::id(),
		NEXT.fetch_add(1, Ordering::Relaxed)
	));
	fs::create_dir_all(&dir).expect("scratch folder");
	dir
}

fn mounted(dir: &Path) -> bool {
	let info = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
	let dir = dir.to_string_lossy();
	info.lines().any(|l| l.split(' ').nth(4) == Some(dir.as_ref()))
}

struct Env {
	sim: SimCalculator,
	calc: SharedCalculator,
	mount: Option<Mount>,
	dir: PathBuf,
	label: String,
}

impl Env {
	fn new(label: &str, profile: Profile, opts: MountOptions) -> Env {
		Env::build(label, profile, opts, false, |_| {})
	}

	/// Mounted after `setup` filled the calculator: desktop services (gvfsd-trash) may list a new mount at once,
	/// and that listing stays cached for the TTL.
	fn with(label: &str, profile: Profile, opts: MountOptions, setup: impl FnOnce(&SimCalculator)) -> Env {
		Env::build(label, profile, opts, false, setup)
	}

	fn build(
		label: &str,
		profile: Profile,
		opts: MountOptions,
		dismiss_dialogs: bool,
		setup: impl FnOnce(&SimCalculator),
	) -> Env {
		let sim = SimCalculator::new(profile);
		setup(&sim);
		let options = Options {
			dismiss_dialogs,
			time: TimeSource::Fixed(1_763_400_000),
			..Options::default()
		};
		let dev = Device::connect_with(sim.clone(), options).expect("handshake");
		let calc: SharedCalculator = Arc::new(Mutex::new(Box::new(dev)));
		let dir = scratch(label);
		let mount = nspire_fs::mount(Arc::clone(&calc), &dir, opts).expect("mount");
		assert!(mounted(&dir), "{label}: not in mountinfo");
		Env {
			sim,
			calc,
			mount: Some(mount),
			dir,
			label: label.into(),
		}
	}

	fn p(&self, rel: &str) -> PathBuf {
		self.dir.join(rel)
	}

	/// Run a command; returns its output.
	fn run(&self, cmd: &str, args: &[&dyn AsRef<std::ffi::OsStr>]) -> Output {
		let mut c = Command::new(cmd);
		for a in args {
			c.arg(a);
		}
		c.output().unwrap_or_else(|e| panic!("{}: {cmd}: {e}", self.label))
	}

	fn ok(&self, cmd: &str, args: &[&dyn AsRef<std::ffi::OsStr>]) -> String {
		let out = self.run(cmd, args);
		assert!(
			out.status.success(),
			"{}: {cmd} failed: {}",
			self.label,
			String::from_utf8_lossy(&out.stderr)
		);
		String::from_utf8_lossy(&out.stdout).into_owned()
	}

	/// Every path on the calculator with its contents (`None` for folders).
	fn tree(&self) -> BTreeMap<String, Option<Vec<u8>>> {
		let sim = self.sim.clone();
		let walk = sim.with_fs(|fs| fs.walk());
		walk.into_iter()
			.map(|(p, e)| {
				let contents = (!e.is_dir).then(|| sim.file(&p).unwrap_or_default());
				(p, contents)
			})
			.collect()
	}

	fn unmount(&mut self) {
		if let Some(m) = self.mount.take() {
			m.unmount().unwrap_or_else(|e| panic!("{}: unmount: {e}", self.label));
		}
		assert!(!mounted(&self.dir), "{}: still mounted", self.label);
	}
}

impl Drop for Env {
	fn drop(&mut self) {
		drop(self.mount.take());
		// Only ever removes the empty mount point.
		let _ = fs::remove_dir(&self.dir);
	}
}

fn errno(e: &std::io::Error) -> i32 {
	e.raw_os_error().unwrap_or(0)
}

#[test]
fn browse_stat_and_read() {
	need_fuse!();
	for (name, profile) in profiles() {
		let env = Env::with(&format!("browse-{name}"), profile.clone(), opts(), |sim| {
			sim.add_file("/School/notes.tns", &data(3000)).unwrap();
			sim.add_file("/School/Physics/waves.tns", b"w").unwrap();
			sim.add_dir("/Empty").unwrap();
			sim.add_file("/themes.csv", b"theme").unwrap();
			sim.add_file("/zażółć ü.tns", b"utf8").unwrap();
		});

		let mut names: Vec<String> = fs::read_dir(&env.dir)
			.unwrap()
			.map(|e| e.unwrap().file_name().into_string().unwrap())
			.collect();
		names.sort();
		assert_eq!(names, ["Empty", "School", "themes.csv", "zażółć ü.tns"], "{name}");
		let notes = fs::metadata(env.p("School/notes.tns")).unwrap();
		assert!(notes.is_file());
		assert_eq!(notes.len(), 3000);
		assert_eq!(notes.permissions().mode() & 0o777, 0o644);
		assert!(fs::metadata(env.p("School/Physics")).unwrap().is_dir());
		assert_eq!(
			fs::metadata(env.p("themes.csv")).unwrap().permissions().mode() & 0o777,
			0o444,
			"the calculator does not take non-.tns files back"
		);
		assert_eq!(fs::read(env.p("School/notes.tns")).unwrap(), data(3000));
		assert_eq!(fs::read(env.p("zażółć ü.tns")).unwrap(), b"utf8");
		assert_eq!(fs::read(env.p("themes.csv")).unwrap(), b"theme");
		assert_eq!(fs::read_dir(env.p("Empty")).unwrap().count(), 0);
		let e = fs::metadata(env.p("School/missing.tns")).unwrap_err();
		assert_eq!(e.kind(), ErrorKind::NotFound);
		let e = fs::read_dir(env.p("School/notes.tns")).unwrap_err();
		assert_eq!(errno(&e), libc::ENOTDIR);

		let ls = env.ok("ls", &[&"-laR", &env.dir]);
		assert!(ls.contains("waves.tns"), "{ls}");
		// Free space from the device information.
		let df = env.ok("stat", &[&"-f", &"-c", &"%S %b %a %l %T", &env.dir]);
		let f: Vec<&str> = df.split_whitespace().collect();
		assert_eq!(f[0], "4096", "{df}");
		assert_eq!(f[1].parse::<u64>().unwrap(), profile.storage_total / 4096, "{df}");
		assert!(f[2].parse::<u64>().unwrap() > 0, "{df}");
		assert_eq!(f[3], "199", "{df}");
		let info = fs::read_to_string("/proc/self/mountinfo").unwrap();
		let line = info
			.lines()
			.find(|l| l.split(' ').nth(4) == Some(&*env.dir.to_string_lossy()))
			.unwrap();
		assert!(line.contains(" - fuse.nspire nspire-test "), "{line}");
		assert!(
			line.contains("noexec") && line.contains("nosuid") && line.contains("nodev"),
			"{line}"
		);
	}
}

#[test]
fn copy_in_and_out_at_boundary_sizes() {
	need_fuse!();
	for (name, profile) in profiles() {
		let env = Env::new(&format!("sizes-{name}"), profile, opts());
		let src = scratch(&format!("sizes-src-{name}"));
		let out = scratch(&format!("sizes-out-{name}"));
		for n in [0usize, 1, 511, 512, 513, 1439, 1440, 1441, 64 << 10, 5 << 20] {
			let file = format!("size{n}.tns");
			fs::write(src.join(&file), data(n)).unwrap();
			let t = Instant::now();
			env.ok("cp", &[&src.join(&file), &env.dir]);
			assert_eq!(env.sim.file(&format!("/{file}")), Some(data(n)), "{name} {n} in");
			env.ok("cp", &[&env.p(&file), &out]);
			assert!(fs::read(out.join(&file)).unwrap() == data(n), "{name} {n} out");
			assert_eq!(fs::metadata(env.p(&file)).unwrap().len(), n as u64);
			eprintln!("{name}: {n} bytes in and out in {:?}", t.elapsed());
		}
		fs::remove_dir_all(&src).unwrap();
		fs::remove_dir_all(&out).unwrap();
	}
}

/// Every file below `dir`, relative, with its contents (`None` for folders).
fn local_tree(dir: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
	fn go(root: &Path, dir: &Path, out: &mut BTreeMap<String, Option<Vec<u8>>>) {
		for e in fs::read_dir(dir).expect("readable folder") {
			let path = e.expect("folder entry").path();
			let rel = path
				.strip_prefix(root)
				.expect("below the root")
				.to_string_lossy()
				.into_owned();
			if path.is_dir() {
				out.insert(rel, None);
				go(root, &path, out);
			} else {
				out.insert(rel, Some(fs::read(&path).expect("readable file")));
			}
		}
	}
	let mut out = BTreeMap::new();
	go(dir, dir, &mut out);
	out
}

fn make_tree(dir: &Path) {
	for d in ["a/b", "empty"] {
		fs::create_dir_all(dir.join(d)).expect("folder");
	}
	for (f, n) in [("a/b/c.tns", 2000), ("a/d.tns", 1), ("e.tns", 0), ("a/b/f.tns", 70_000)] {
		fs::write(dir.join(f), data(n)).expect("file");
	}
}

#[test]
fn copy_trees_both_ways() {
	need_fuse!();
	for (name, profile) in profiles() {
		let env = Env::new(&format!("tree-{name}"), profile, opts());
		let src = scratch(&format!("tree-src-{name}"));
		make_tree(&src);
		env.ok("cp", &[&"-r", &src, &env.p("tree")]);
		let on_calc: BTreeMap<String, Option<Vec<u8>>> = env
			.tree()
			.into_iter()
			.map(|(p, c)| (p.trim_start_matches("/tree/").trim_start_matches("/tree").to_owned(), c))
			.filter(|(p, _)| !p.is_empty())
			.collect();
		assert_eq!(on_calc, local_tree(&src), "{name}: calculator after cp -r");
		let out = scratch(&format!("tree-out-{name}"));
		env.ok("cp", &[&"-r", &env.p("tree"), &out.join("back")]);
		assert_eq!(local_tree(&out.join("back")), local_tree(&src), "{name}: cp -r back");
		fs::remove_dir_all(&src).unwrap();
		fs::remove_dir_all(&out).unwrap();
	}
}

#[test]
fn move_rename_and_overwrite() {
	need_fuse!();
	for (name, profile) in profiles() {
		let env = Env::with(&format!("mv-{name}"), profile, opts(), |sim| {
			sim.add_file("/a.tns", b"a").unwrap();
			sim.add_file("/b.tns", b"b").unwrap();
			sim.add_file("/F/c.tns", b"c").unwrap();
			sim.add_dir("/G").unwrap();
		});

		fs::rename(env.p("a.tns"), env.p("a2.tns")).unwrap();
		fs::rename(env.p("a2.tns"), env.p("F/a3.tns")).unwrap();
		env.ok("mv", &[&env.p("F/c.tns"), &env.p("G/")]);
		assert_eq!(env.sim.file("/F/a3.tns").unwrap(), b"a", "{name}");
		assert_eq!(env.sim.file("/G/c.tns").unwrap(), b"c", "{name}");
		assert!(env.sim.file("/a.tns").is_none() && env.sim.file("/F/c.tns").is_none());

		// Over an existing file: POSIX replace.
		fs::rename(env.p("F/a3.tns"), env.p("b.tns")).unwrap();
		assert_eq!(fs::read(env.p("b.tns")).unwrap(), b"a", "{name}");
		assert_eq!(env.sim.file("/b.tns").unwrap(), b"a");
		assert!(!env.p("F/a3.tns").exists());

		// Folders: rename, move, over an empty folder, not over a full one, not into themselves.
		fs::rename(env.p("G"), env.p("H")).unwrap();
		fs::rename(env.p("H"), env.p("F/H")).unwrap();
		assert_eq!(env.sim.file("/F/H/c.tns").unwrap(), b"c");
		fs::create_dir(env.p("Empty")).unwrap();
		fs::rename(env.p("F/H"), env.p("Empty")).unwrap();
		assert_eq!(fs::read(env.p("Empty/c.tns")).unwrap(), b"c");
		fs::create_dir(env.p("Full")).unwrap();
		fs::write(env.p("Full/x.tns"), b"x").unwrap();
		assert_eq!(
			errno(&fs::rename(env.p("Empty"), env.p("Full")).unwrap_err()),
			libc::ENOTEMPTY
		);
		assert_eq!(
			errno(&fs::rename(env.p("Full"), env.p("Full/In")).unwrap_err()),
			libc::EINVAL
		);
		assert_eq!(
			errno(&fs::rename(env.p("b.tns"), env.p("Full")).unwrap_err()),
			libc::EISDIR
		);
		assert_eq!(
			errno(&fs::rename(env.p("Full"), env.p("b.tns")).unwrap_err()),
			libc::ENOTDIR
		);
		// `mv` across mounts copies; from the calculator to a local folder that works too.
		let out = scratch(&format!("mv-out-{name}"));
		env.ok("mv", &[&env.p("Full/x.tns"), &out]);
		assert_eq!(fs::read(out.join("x.tns")).unwrap(), b"x");
		assert!(env.sim.file("/Full/x.tns").is_none());
		fs::remove_dir_all(&out).unwrap();
	}
}

#[test]
fn remove_files_and_folders() {
	need_fuse!();
	for (name, profile) in profiles() {
		let env = Env::new(&format!("rm-{name}"), profile, opts());
		fs::create_dir(env.p("D")).unwrap();
		fs::create_dir(env.p("D/E")).unwrap();
		fs::write(env.p("D/E/f.tns"), b"f").unwrap();
		assert!(env.sim.with_fs(|fs| fs.exists("/D/E")), "{name}");
		assert_eq!(errno(&fs::remove_dir(env.p("D/E")).unwrap_err()), libc::ENOTEMPTY);
		assert_eq!(errno(&fs::remove_file(env.p("D/E")).unwrap_err()), libc::EISDIR);
		assert_eq!(errno(&fs::create_dir(env.p("D")).unwrap_err()), libc::EEXIST);
		fs::remove_file(env.p("D/E/f.tns")).unwrap();
		assert!(env.sim.file("/D/E/f.tns").is_none());
		fs::remove_dir(env.p("D/E")).unwrap();
		fs::write(env.p("D/g.tns"), b"g").unwrap();
		env.ok("rm", &[&"-r", &env.p("D")]);
		assert!(env.tree().is_empty(), "{name}: {:?}", env.tree());
		assert_eq!(fs::read_dir(&env.dir).unwrap().count(), 0);
	}
}

#[test]
fn concurrent_readers() {
	need_fuse!();
	for (name, profile) in profiles() {
		let env = Env::with(&format!("readers-{name}"), profile, opts(), |sim| {
			sim.add_file("/big.tns", &data(200_000)).unwrap();
			sim.add_file("/small.tns", &data(10)).unwrap();
		});
		let path = env.p("big.tns");
		let readers: Vec<_> = (0..8)
			.map(|i| {
				let (path, small) = (path.clone(), env.p("small.tns"));
				thread::spawn(move || {
					for _ in 0..3 {
						assert!(fs::read(&path).unwrap() == data(200_000), "reader {i}");
						assert_eq!(fs::read(&small).unwrap(), data(10));
					}
				})
			})
			.collect();
		for r in readers {
			r.join().unwrap();
		}
		// The calculator stays usable for others sharing it while mounted.
		let listed = env.calc.lock().unwrap().list_dir("/").unwrap();
		assert_eq!(listed.len(), 2, "{name}");
	}
}

/// A process started while a file is open for writing closes its copy of the handle at exec. That close must not
/// save the half-written file: after O_TRUNC it would empty the calculator's copy, also on a full calculator.
#[test]
fn a_child_closing_an_inherited_handle_saves_nothing() {
	need_fuse!();
	for (name, profile) in profiles() {
		let env = Env::with(&format!("inherit-{name}"), profile, opts(), |sim| {
			sim.add_file("/keep.tns", b"old").unwrap();
		});
		let mut f = File::create(env.p("keep.tns")).unwrap();
		env.ok("true", &[]);
		assert_eq!(env.sim.file("/keep.tns").unwrap(), b"old", "{name}");
		// The writer's own close uploads, from any of its threads.
		thread::spawn(move || {
			f.write_all(b"new").unwrap();
			drop(f);
		})
		.join()
		.unwrap();
		assert_eq!(env.sim.file("/keep.tns").unwrap(), b"new", "{name}");
	}
}

#[test]
fn full_storage_fails_the_writer() {
	need_fuse!();
	for (name, profile) in profiles() {
		let env = Env::with(&format!("full-{name}"), profile, opts(), |sim| {
			sim.add_file("/keep.tns", b"old").unwrap();
		});
		let src = scratch(&format!("full-src-{name}"));
		fs::write(src.join("x.tns"), data(5000)).unwrap();
		env.sim.inject(Fault::StorageFull);
		let out = env.run("cp", &[&src.join("x.tns"), &env.dir]);
		assert!(!out.status.success(), "{name}: cp succeeded on a full calculator");
		let stderr = String::from_utf8_lossy(&out.stderr);
		assert!(stderr.contains("No space left on device"), "{name}: {stderr}");
		assert!(env.sim.file("/x.tns").is_none());
		assert!(
			eventually(|| !env.p("x.tns").exists()),
			"{name}: a file that was never saved is listed"
		);

		// The error reaches fsync and close; an overwrite keeps the old version.
		let mut f = File::create(env.p("keep.tns")).unwrap();
		f.write_all(&data(100)).unwrap();
		assert_eq!(errno(&f.sync_all().unwrap_err()), libc::ENOSPC, "{name}");
		drop(f);
		assert_eq!(env.sim.file("/keep.tns").unwrap(), b"old");
		assert!(
			eventually(|| fs::read(env.p("keep.tns")).is_ok_and(|d| d == b"old")),
			"{name}: the unsaved version is still shown"
		);

		env.sim.clear_faults();
		env.ok("cp", &[&src.join("x.tns"), &env.dir]);
		assert_eq!(env.sim.file("/x.tns").unwrap(), data(5000));
		fs::remove_dir_all(&src).unwrap();
	}
}

#[test]
fn unplug_mid_read_and_write() {
	need_fuse!();
	for (name, profile) in profiles() {
		for phase in [Phase::FileDownload, Phase::FileUpload] {
			let label = format!("unplug-{name}-{phase:?}");
			let mut env = Env::with(&label, profile.clone(), opts(), |sim| {
				sim.add_file("/in.tns", &data(20_000)).unwrap();
			});
			fs::read_dir(&env.dir).unwrap().count();
			env.sim.inject(Fault::DisconnectAt(phase));
			let t = Instant::now();
			let e = match phase {
				Phase::FileDownload => fs::read(env.p("in.tns")).unwrap_err(),
				_ => {
					let mut f = File::create(env.p("out.tns")).unwrap();
					f.write_all(&data(20_000)).unwrap();
					f.sync_all().unwrap_err()
				}
			};
			assert_eq!(errno(&e), libc::EIO, "{label}: {e}");
			assert!(t.elapsed() < Duration::from_secs(10), "{label}: not prompt");
			assert!(env.sim.faults().is_empty(), "{label}: fault did not fire");
			// Gone for good: every operation that needs the calculator fails, the mount stays.
			thread::sleep(Duration::from_millis(1100));
			assert_eq!(errno(&fs::read_dir(&env.dir).unwrap_err()), libc::EIO, "{label}");
			assert_eq!(
				errno(&fs::write(env.p("n.tns"), b"n").unwrap_err()),
				libc::EIO,
				"{label}"
			);
			assert!(mounted(&env.dir));
			env.unmount();
		}
	}
}

#[test]
fn editor_and_file_manager_save_patterns() {
	need_fuse!();
	for (name, profile) in profiles() {
		let env = Env::with(&format!("save-{name}"), profile, opts(), |sim| {
			sim.add_file("/doc.tns", b"version 1").unwrap();
		});

		// GIO's g_file_replace (gedit, Nautilus): write a hidden temporary file, rename it over the target.
		let tmp = env.p(".goutputstream-K3J9QZ");
		fs::write(&tmp, b"version 2").unwrap();
		fs::rename(&tmp, env.p("doc.tns")).unwrap();
		assert_eq!(env.sim.file("/doc.tns").unwrap(), b"version 2", "{name}");

		// Vim: a swap file (kept in memory); its 4913 probe and a `~` backup are refused, so it writes in place.
		fs::write(env.p(".doc.tns.swp"), b"swap").unwrap();
		assert_eq!(errno(&File::create(env.p("4913")).unwrap_err()), libc::EINVAL);
		assert_eq!(
			errno(&fs::copy(env.p("doc.tns"), env.p("doc.tns~")).unwrap_err()),
			libc::EINVAL
		);
		fs::write(env.p("doc.tns"), b"version 3").unwrap();
		fs::remove_file(env.p(".doc.tns.swp")).unwrap();

		// A browser download: an empty placeholder, the data in name.part, renamed over the placeholder.
		File::create(env.p("dl.tns")).unwrap();
		fs::write(env.p("dl.tns.part"), data(3000)).unwrap();
		fs::rename(env.p("dl.tns.part"), env.p("dl.tns")).unwrap();

		let tree = env.tree();
		assert_eq!(
			tree.keys().collect::<Vec<_>>(),
			["/dl.tns", "/doc.tns"],
			"{name}: scratch files reached the calculator"
		);
		assert_eq!(tree["/doc.tns"].as_deref(), Some(&b"version 3"[..]));
		assert_eq!(tree["/dl.tns"].as_deref(), Some(&data(3000)[..]));
		assert_eq!(fs::read(env.p("dl.tns")).unwrap(), data(3000));
	}
}

#[test]
fn rsync_into_the_mount() {
	need_fuse!();
	if Command::new("rsync").arg("--version").output().is_err() {
		eprintln!("skipped: rsync is not installed");
		return;
	}
	for (name, profile) in profiles() {
		let env = Env::new(&format!("rsync-{name}"), profile, opts());
		let src = scratch(&format!("rsync-src-{name}"));
		make_tree(&src);
		let from = format!("{}/", src.display());
		let to = format!("{}/", env.p("r").display());
		env.ok("rsync", &[&"-r", &from, &to]);
		let on_calc: BTreeMap<String, Option<Vec<u8>>> = env
			.tree()
			.into_iter()
			.filter_map(|(p, c)| p.strip_prefix("/r/").map(|p| (p.to_owned(), c)))
			.collect();
		assert_eq!(on_calc, local_tree(&src), "{name}: rsync -r");
		// -a sets times and modes, which the calculator does not store: accepted and ignored.
		fs::write(src.join("e.tns"), b"changed").unwrap();
		env.ok("rsync", &[&"-a", &from, &to]);
		assert_eq!(env.sim.file("/r/e.tns").unwrap(), b"changed");
		assert!(
			env.tree().keys().all(|p| !p.contains("/.")),
			"{name}: rsync's temporary files reached the calculator: {:?}",
			env.tree().keys()
		);
		fs::remove_dir_all(&src).unwrap();
	}
}

#[test]
fn read_only_mount() {
	need_fuse!();
	for (name, profile) in profiles() {
		let o = MountOptions {
			read_only: true,
			..opts()
		};
		let env = Env::with(&format!("ro-{name}"), profile, o, |sim| {
			sim.add_file("/D/a.tns", b"a").unwrap();
		});
		let before = env.tree();
		assert_eq!(fs::read(env.p("D/a.tns")).unwrap(), b"a");
		assert_eq!(
			fs::metadata(env.p("D/a.tns")).unwrap().permissions().mode() & 0o777,
			0o444
		);
		for e in [
			fs::write(env.p("D/a.tns"), b"x").unwrap_err(),
			fs::write(env.p("n.tns"), b"x").unwrap_err(),
			fs::write(env.p(".scratch"), b"x").unwrap_err(),
			fs::create_dir(env.p("N")).unwrap_err(),
			fs::remove_file(env.p("D/a.tns")).unwrap_err(),
			fs::remove_dir(env.p("D")).unwrap_err(),
			fs::rename(env.p("D/a.tns"), env.p("D/b.tns")).unwrap_err(),
			File::options().write(true).open(env.p("D/a.tns")).unwrap_err(),
		] {
			assert_eq!(errno(&e), libc::EROFS, "{name}: {e}");
		}
		assert_eq!(env.tree(), before, "{name}: a read-only mount changed the calculator");
	}
}

#[test]
fn hidden_and_foreign_names() {
	need_fuse!();
	for (name, profile) in profiles() {
		let recovery = scratch(&format!("names-unsaved-{name}"));
		let o = MountOptions {
			recovery_dir: Some(recovery.clone()),
			..opts()
		};
		let mut env = Env::new(&format!("names-{name}"), profile.clone(), o.clone());
		// A hidden document is a document; desktop metadata files are refused, not held in memory.
		fs::write(env.p(".homework.tns"), b"hidden").unwrap();
		assert_eq!(env.sim.file("/.homework.tns").unwrap(), b"hidden", "{name}");
		for junk in [".DS_Store", ".directory", "notes.tns~", "report.tmp"] {
			assert_eq!(
				errno(&fs::write(env.p(junk), b"x").unwrap_err()),
				libc::EINVAL,
				"{junk}"
			);
		}
		// A tool's temporary file lives in memory.
		fs::write(env.p(".goutputstream-NAMES1"), b"temporary").unwrap();
		assert_eq!(fs::read(env.p(".goutputstream-NAMES1")).unwrap(), b"temporary");
		assert_eq!(errno(&fs::create_dir(env.p(".Trash-1000")).unwrap_err()), libc::EPERM);
		assert_eq!(errno(&fs::write(env.p("photo.jpg"), b"jpg").unwrap_err()), libc::EINVAL);
		let out = env.run("cp", &[&"/proc/self/status", &env.p("status.txt")]);
		assert!(
			String::from_utf8_lossy(&out.stderr).contains("Invalid argument"),
			"{name}"
		);
		assert_eq!(errno(&fs::write(env.p("a?b.tns"), b"x").unwrap_err()), libc::EINVAL);
		let long = format!("{}.tns", "n".repeat(196));
		assert_eq!(errno(&fs::write(env.p(&long), b"x").unwrap_err()), libc::ENAMETOOLONG);
		assert_eq!(
			errno(&fs::rename(env.p(".goutputstream-NAMES1"), env.p("x.txt")).unwrap_err()),
			libc::EINVAL
		);
		env.ok("touch", &[&env.p("new.tns")]);
		fs::write(env.p("zażółć ü.tns"), b"utf8").unwrap();
		assert_eq!(
			env.tree().keys().collect::<Vec<_>>(),
			["/.homework.tns", "/new.tns", "/zażółć ü.tns"],
			"{name}"
		);
		assert_eq!(env.sim.file("/new.tns").unwrap(), b"");
		// The calculator matches names without regard to case (PutFile of NEW.tns would replace new.tns) and
		// stores only lowercase .tns.
		assert_eq!(errno(&fs::write(env.p("NEW.tns"), b"x").unwrap_err()), libc::EEXIST);
		assert_eq!(errno(&fs::create_dir(env.p("NEW.TNS")).unwrap_err()), libc::EEXIST);
		assert_eq!(errno(&fs::write(env.p("UPPER.TNS"), b"x").unwrap_err()), libc::EINVAL);
		fs::rename(env.p("new.tns"), env.p("New.tns")).unwrap();
		assert_eq!(env.sim.file("/New.tns").unwrap(), b"");
		assert!(env.sim.file("/new.tns").is_none());
		let ls = env.ok("ls", &[&"-a", &env.dir]);
		assert!(
			ls.contains(".goutputstream-NAMES1") && ls.contains(".homework.tns"),
			"{ls}"
		);
		// Symbolic and hard links do not exist on the calculator.
		assert_eq!(
			errno(&std::os::unix::fs::symlink("New.tns", env.p("link.tns")).unwrap_err()),
			libc::EPERM
		);
		assert_eq!(
			errno(&fs::hard_link(env.p("New.tns"), env.p("hard.tns")).unwrap_err()),
			libc::EPERM
		);

		// The temporary file left at unmount is saved, and gone from the next mount.
		env.unmount();
		assert_eq!(fs::read(recovery.join(".goutputstream-NAMES1")).unwrap(), b"temporary");
		let calc = Arc::clone(&env.calc);
		let again = nspire_fs::mount(calc, &env.dir, o).unwrap();
		assert!(!env.p(".goutputstream-NAMES1").exists(), "{name}");
		assert!(env.p("New.tns").exists() && env.p(".homework.tns").exists());
		again.unmount().unwrap();
		fs::remove_dir_all(&recovery).unwrap();
	}
}

#[test]
fn moving_files_in_never_loses_them() {
	need_fuse!();
	for (name, profile) in profiles() {
		let env = Env::new(&format!("mv-in-{name}"), profile, opts());
		let src = scratch(&format!("mv-in-src-{name}"));
		for file in [".homework.tns", "notes.tns~", "report.tmp"] {
			fs::write(src.join(file), b"precious").unwrap();
			let out = env.run("mv", &[&src.join(file), &env.dir]);
			if file == ".homework.tns" {
				assert!(out.status.success(), "{name}: {}", String::from_utf8_lossy(&out.stderr));
				assert_eq!(env.sim.file("/.homework.tns").unwrap(), b"precious");
				assert!(!src.join(file).exists());
			} else {
				assert!(!out.status.success(), "{name}: mv {file} succeeded");
				assert_eq!(fs::read(src.join(file)).unwrap(), b"precious", "{name}: {file} lost");
			}
		}
		fs::remove_dir_all(&src).unwrap();
	}
}

#[test]
fn truncate_with_a_reader_open() {
	need_fuse!();
	if Command::new("python3").arg("-V").output().is_err() {
		eprintln!("skipped: python3 (for truncate(2) on a path) is not installed");
		return;
	}
	for (name, profile) in profiles() {
		let env = Env::with(&format!("truncate-{name}"), profile, opts(), |sim| {
			sim.add_file("/a.tns", &[7; 3000]).unwrap();
		});
		let p = env.p("a.tns");
		let mut reader = File::open(&p).unwrap();
		let mut first = [0u8; 4];
		reader.read_exact(&mut first).unwrap();
		env.ok(
			"python3",
			&[&"-I", &"-c", &"import os, sys; os.truncate(sys.argv[1], 10)", &p],
		);
		assert_eq!(
			env.sim.file("/a.tns").unwrap(),
			[7; 10],
			"{name}: truncate(2) did not reach the calculator"
		);
		assert_eq!(fs::metadata(&p).unwrap().len(), 10);
		drop(reader);
		thread::sleep(Duration::from_millis(1100));
		assert_eq!(fs::metadata(&p).unwrap().len(), 10);
		assert_eq!(env.sim.file("/a.tns").unwrap(), [7; 10]);
	}
}

#[test]
fn temporary_files_are_saved_when_the_calculator_goes() {
	need_fuse!();
	for (name, profile) in profiles() {
		let recovery = scratch(&format!("unplug-unsaved-{name}"));
		let o = MountOptions {
			recovery_dir: Some(recovery.clone()),
			..opts()
		};
		let mut env = Env::with(&format!("rescue-{name}"), profile, o, |sim| {
			sim.add_dir("/D").unwrap();
		});
		fs::write(env.p("D/doc.tns.part"), data(5000)).unwrap();
		fs::write(env.p(".goutputstream-RESCUE"), b"unsaved").unwrap();
		env.sim.unplug();
		// Its upload fails, so it stays a temporary file.
		assert_eq!(
			errno(&fs::rename(env.p("D/doc.tns.part"), env.p("D/doc.tns")).unwrap_err()),
			libc::EIO
		);
		env.unmount();
		assert_eq!(fs::read(recovery.join("D/doc.tns.part")).unwrap(), data(5000), "{name}");
		assert_eq!(fs::read(recovery.join(".goutputstream-RESCUE")).unwrap(), b"unsaved");
		fs::remove_dir_all(&recovery).unwrap();
	}
}

#[test]
fn transfer_dialogs_are_dismissed() {
	need_fuse!();
	let env = Env::build("dialogs", Model::NspireCx2TCas.profile(), opts(), true, |_| {});
	fs::write(env.p("a.tns"), b"a").unwrap();
	assert_eq!(fs::read(env.p("a.tns")).unwrap(), b"a");
	fs::remove_file(env.p("a.tns")).unwrap();
	assert_eq!(env.sim.dialog(), None, "a transfer dialog was left open");
	// The upload and the delete showed dialogs; the read may have been served from memory (release is
	// asynchronous).
	assert!(env.sim.keys().len() >= 2, "{:?}", env.sim.keys());
}

#[test]
fn busy_mount_unmounts_lazily() {
	need_fuse!();
	let mut env = Env::with("lazy", Model::NspireCx2TCas.profile(), opts(), |sim| {
		sim.add_file("/a.tns", &data(1000)).unwrap();
	});
	let mut f = File::open(env.p("a.tns")).unwrap();
	let mut head = [0u8; 10];
	f.read_exact(&mut head).unwrap();
	let t = Instant::now();
	env.unmount();
	assert!(t.elapsed() < Duration::from_secs(5), "unmount waited for the open file");
	// The open file still works until it is closed.
	let mut rest = Vec::new();
	f.read_to_end(&mut rest).unwrap();
	assert_eq!([&head[..], &rest[..]].concat(), data(1000));
	drop(f);
}

#[test]
fn concurrent_writers_and_listing() {
	need_fuse!();
	for (name, profile) in profiles() {
		let env = Env::new(&format!("writers-{name}"), profile, opts());
		let dir = env.dir.clone();
		let writers: Vec<_> = (0..6)
			.map(|i| {
				let dir = dir.clone();
				thread::spawn(move || {
					for j in 0..5 {
						fs::write(dir.join(format!("w{i}-{j}.tns")), data(i * 1000 + j)).unwrap();
						fs::read_dir(&dir).unwrap().count();
					}
				})
			})
			.collect();
		for w in writers {
			w.join().unwrap();
		}
		for i in 0..6 {
			for j in 0..5 {
				let p = format!("/w{i}-{j}.tns");
				assert_eq!(env.sim.file(&p), Some(data(i * 1000 + j)), "{name} {p}");
			}
		}
		assert_eq!(fs::read_dir(&dir).unwrap().count(), 30);
	}
}

#[test]
fn hidden_from_file_managers() {
	need_fuse!();
	let env = Env::new("gvfs", Model::NspireCx2TCas.profile(), opts());
	let utab = fs::read_to_string("/run/mount/utab").unwrap_or_default();
	let target = format!("TARGET={}", env.dir.display());
	match utab.lines().find(|l| l.split(' ').any(|f| f == target)) {
		Some(line) => assert!(line.contains("x-gvfs-hide"), "{line}"),
		None => eprintln!("skipped: this fusermount keeps no utab entry"),
	}
}

/// A program that reads from the mount on a silent calculator ends at once on Ctrl+C, `kill` or `kill -9`, and so
/// does its read in the mount, which would otherwise hold the calculator (and the page, for the next reader) for
/// TI's 62 s: the kernel holds even SIGKILL while a request is with the filesystem, fuser never passes its
/// interrupt on, and a read-ahead outlives the reader that started it.
#[test]
fn a_stop_signal_ends_a_program_waiting_in_the_mount() {
	use std::os::unix::process::ExitStatusExt;
	need_fuse!();
	let o = MountOptions {
		cache_ttl: Duration::from_secs(600),
		..opts()
	};
	let env = Env::with("eintr", Model::NspireCx2TCas.profile(), o, |sim| {
		sim.add_file("/a.tns", &data(1000)).unwrap();
	});
	// Cached now: only the read reaches the calculator, and a read waits as long as TI's software does (62 s).
	assert_eq!(fs::metadata(env.p("a.tns")).unwrap().len(), 1000);
	for (sig, n) in [("-INT", 2), ("-TERM", 15), ("-KILL", 9)] {
		env.sim.hold();
		let mut cat = Command::new("cat")
			.arg(env.p("a.tns"))
			.stdout(std::process::Stdio::null())
			.spawn()
			.unwrap();
		// After a stop the link is reset first, which a held calculator never answers: no frame shows.
		assert!(
			eventually(|| env.calc.try_lock().is_err()),
			"{sig}: no request reached the calculator"
		);
		let t = Instant::now();
		assert!(
			Command::new("kill")
				.args([sig, &cat.id().to_string()])
				.status()
				.unwrap()
				.success()
		);
		let status = loop {
			if let Some(s) = cat.try_wait().unwrap() {
				break s;
			}
			if t.elapsed() > Duration::from_secs(5) {
				let _ = cat.kill();
				env.sim.release();
				let _ = cat.wait();
				panic!("{sig}: cat still waits in the mount after 5 s");
			}
			thread::sleep(Duration::from_millis(20));
		};
		assert_eq!(status.signal(), Some(n), "{sig}");
		assert!(t.elapsed() < Duration::from_secs(2), "{sig}: {:?}", t.elapsed());
		// Within 15 s, not TI's 62 s: a desktop's gvfsd-trash may look into the mount meanwhile, and its lookup
		// gives a silent calculator 10 s.
		let t = Instant::now();
		while env.calc.try_lock().is_err() {
			assert!(
				t.elapsed() < Duration::from_secs(15),
				"{sig}: the read still holds the calculator"
			);
			thread::sleep(Duration::from_millis(20));
		}
		env.sim.release();
	}
	assert_eq!(fs::read(env.p("a.tns")).unwrap(), data(1000));
}

/// Another client grows a file after the mount listed it: a copy out of the mount still gets all of it, while the
/// kernel still holds the old size.
#[test]
fn a_file_grown_elsewhere_is_read_whole() {
	need_fuse!();
	let o = MountOptions {
		cache_ttl: Duration::from_secs(600),
		..opts()
	};
	let env = Env::with("grown", Model::NspireCx2TCas.profile(), o, |sim| {
		sim.add_file("/a.tns", &data(1000)).unwrap();
	});
	assert_eq!(fs::metadata(env.p("a.tns")).unwrap().len(), 1000);
	env.sim.add_file("/a.tns", &data(30_000)).unwrap();
	assert_eq!(fs::read(env.p("a.tns")).unwrap(), data(30_000));
}

/// Wait up to `limit` for `child` to end; `None` when it still runs.
fn ended_within(child: &mut std::process::Child, limit: Duration) -> Option<Duration> {
	let t = Instant::now();
	while t.elapsed() < limit {
		if child.try_wait().expect("try_wait").is_some() {
			return Some(t.elapsed());
		}
		thread::sleep(Duration::from_millis(10));
	}
	None
}

/// Four reads that wait for a slow calculator (as a file manager reads the start of each file to guess its type)
/// must not freeze the mount: a listing the cache answers still comes at once. Each such request runs on a thread
/// of its own; with the mount's four FUSE threads all waiting, `ls` waited up to a minute.
#[test]
fn slow_reads_never_hold_up_cached_listings() {
	need_fuse!();
	let o = MountOptions {
		cache_ttl: Duration::from_secs(600),
		..opts()
	};
	let env = Env::with("slow-reads", Model::NspireCx2TCas.profile(), o, |sim| {
		for i in 0..4 {
			sim.add_file(&format!("/d{i}.tns"), &data(1000 + i)).unwrap();
		}
	});
	// Listed and cached now; the documents themselves are not.
	assert_eq!(env.ok("ls", &[&"-l", &env.dir]).lines().count(), 5);
	env.sim.hold();
	let heads: Vec<_> = (0..4)
		.map(|i| {
			Command::new("head")
				.arg("-c1")
				.arg(env.p(&format!("d{i}.tns")))
				.stdout(std::process::Stdio::piped())
				.spawn()
				.unwrap()
		})
		.collect();
	assert!(
		eventually(|| env.calc.try_lock().is_err()),
		"no read reached the calculator"
	);
	// The other three reads wait for the calculator meanwhile.
	thread::sleep(Duration::from_millis(300));
	let mut ls = Command::new("ls")
		.arg("-l")
		.arg(&env.dir)
		.stdout(std::process::Stdio::null())
		.spawn()
		.unwrap();
	let listed = ended_within(&mut ls, Duration::from_secs(5));
	env.sim.release();
	assert!(ls.wait().unwrap().success());
	for (i, h) in heads.into_iter().enumerate() {
		let out = h.wait_with_output().unwrap();
		assert!(out.status.success(), "head d{i}.tns");
		assert_eq!(out.stdout, data(1000 + i)[..1], "d{i}.tns");
	}
	assert!(
		listed.is_some_and(|t| t < Duration::from_secs(2)),
		"ls behind four slow reads took {listed:?}"
	);
}

/// A read-ahead carries the thread id of the thread that started it. When that thread ends while its process lives
/// on, the mount stops the read (its sender is gone), and another thread of the process that waits for the same page
/// still gets it: the kernel reads the page again for that thread, with its own id. Python's `ctypes` calls
/// `readahead(2)` and `read(2)` directly (Rust forbids `unsafe` here; Python's own `read` retries EINTR).
#[test]
fn a_read_ahead_whose_thread_ended_never_fails_a_live_reader() {
	need_fuse!();
	if Command::new("python3").arg("-V").output().is_err() {
		eprintln!("skipped: python3 is not available");
		return;
	}
	const SCRIPT: &str = r#"
import ctypes, os, sys, threading, time
libc = ctypes.CDLL(None, use_errno=True)
path = sys.argv[1]
go = threading.Event()
def ahead():
    fd = os.open(path, os.O_RDONLY)
    if libc.readahead(fd, ctypes.c_longlong(0), ctypes.c_size_t(4096)) != 0:
        os._exit(3)
    go.wait()
got = {}
def read():
    fd = os.open(path, os.O_RDONLY)
    buf = ctypes.create_string_buffer(8192)
    n = libc.read(fd, buf, ctypes.c_size_t(8192))
    got["data"] = buf.raw[:n] if n >= 0 else None
    got["errno"] = ctypes.get_errno()
starter = threading.Thread(target=ahead)
starter.start()
time.sleep(0.3)
reader = threading.Thread(target=read)
reader.start()
time.sleep(0.5)
go.set()
starter.join()
reader.join()
if got["data"] is None:
    sys.exit("read: " + os.strerror(got["errno"]))
sys.stdout.buffer.write(got["data"])
"#;
	let o = MountOptions {
		cache_ttl: Duration::from_secs(600),
		..opts()
	};
	let env = Env::with("read-ahead", Model::NspireCx2TCas.profile(), o, |sim| {
		sim.add_file("/a.tns", &data(1000)).unwrap();
	});
	assert_eq!(fs::metadata(env.p("a.tns")).unwrap().len(), 1000);
	env.sim.hold();
	let py = Command::new("python3")
		.args(["-c", SCRIPT])
		.arg(env.p("a.tns"))
		.stdout(std::process::Stdio::piped())
		.stderr(std::process::Stdio::piped())
		.spawn()
		.unwrap();
	assert!(
		eventually(|| env.calc.try_lock().is_err()),
		"the read-ahead did not reach the calculator"
	);
	// The reader waits for the page, the read-ahead's thread ends, the mount stops its read, and the kernel asks
	// again for the reader, which waits for the held calculator until it answers.
	thread::sleep(Duration::from_millis(2000));
	env.sim.release();
	let out = py.wait_with_output().unwrap();
	assert!(
		out.status.success(),
		"the live reader failed: {}",
		String::from_utf8_lossy(&out.stderr)
	);
	assert_eq!(out.stdout, data(1000));
}

/// Many threads read documents that are not in memory at once (a parallel copy, an indexer): each read waits for
/// its turn in arrival order, none fails however long the earlier transfers take, and a cached listing still
/// answers meanwhile.
#[test]
fn parallel_readers_of_uncached_documents_take_turns() {
	need_fuse!();
	const N: usize = 16;
	let o = MountOptions {
		cache_ttl: Duration::from_secs(600),
		..opts()
	};
	let env = Env::with("readers", Model::NspireCx2TCas.profile(), o, |sim| {
		for i in 0..N {
			sim.add_file(&format!("/d{i}.tns"), &data(20_000 + i)).unwrap();
		}
	});
	assert_eq!(fs::read_dir(&env.dir).unwrap().count(), N);
	env.sim.hold();
	env.sim.clear_frames();
	let readers: Vec<_> = (0..N)
		.map(|i| {
			let p = env.p(&format!("d{i}.tns"));
			let reader = thread::spawn(move || fs::read(p));
			thread::sleep(Duration::from_millis(50));
			reader
		})
		.collect();
	let t = Instant::now();
	assert_eq!(fs::read_dir(&env.dir).unwrap().count(), N);
	assert!(t.elapsed() < Duration::from_secs(2), "listing took {:?}", t.elapsed());
	env.sim.release();
	for (i, r) in readers.into_iter().enumerate() {
		assert_eq!(r.join().unwrap().unwrap(), data(20_000 + i), "d{i}.tns");
	}
	// The order in which the requests for the documents went to the calculator.
	let sent: Vec<Vec<u8>> = env
		.sim
		.frames()
		.into_iter()
		.filter(|f| f.direction == nspire_sim::Direction::Out)
		.map(|f| f.data)
		.collect();
	let first = |i: usize| {
		let name = format!("d{i}.tns").into_bytes();
		sent.iter()
			.position(|d| d.windows(name.len()).any(|w| w == name))
			.unwrap_or(usize::MAX)
	};
	let order: Vec<usize> = (0..N).map(first).collect();
	assert!(order[0] != usize::MAX, "no request names d0.tns");
	assert!(order.windows(2).all(|w| w[0] < w[1]), "served out of order: {order:?}");
}
