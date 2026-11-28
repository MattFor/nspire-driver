//! The mount over a real calculator. Ignored by default; build first, then run it under the hardware lock:
//!
//! ```text
//! NSPIRE_HW=1 flock <lock> cargo test -p nspire-fs --test hardware -- --ignored --nocapture
//! ```
//!
//! It lists `/`, reads one existing file there, and otherwise only touches `/nspire-driver-test-fs`, which it
//! creates and removes. The handheld's screen must end as it started (no transfer dialog left open). The mount
//! point is below `$NSPIRE_FS_TEST_DIR` (default: `nspire-fs-tests` in the temp directory).

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nspire_fs::{MountOptions, SharedCalculator};
use nspire_link::usb::{self, Config};
use nspire_link::{Calculator, Device, EntryKind, Error, Screenshot, keys};

const T: &str = "/nspire-driver-test-fs";

/// Log lines of nspire-fs and nspire-link (debug) and of everything else (warnings) on stderr.
struct Stderr;

impl log::Log for Stderr {
	fn enabled(&self, m: &log::Metadata<'_>) -> bool {
		m.level() <= log::Level::Warn || (m.level() <= log::Level::Debug && m.target().starts_with("nspire"))
	}

	fn log(&self, r: &log::Record<'_>) {
		if self.enabled(r.metadata()) {
			eprintln!("[{} {}] {}", r.level(), r.target(), r.args());
		}
	}

	fn flush(&self) {}
}

static LOG: Stderr = Stderr;

fn data(n: usize) -> Vec<u8> {
	(0..n).map(|i| (i * 131 + n) as u8).collect()
}

/// The screen below the status bar, which changes by itself.
fn body(s: &Screenshot) -> &[u8] {
	s.rgb
		.get(usize::from(s.height / 8) * usize::from(s.width) * 3..)
		.unwrap_or_default()
}

/// Delete the test folder and everything in it, through the library (never anything outside it).
fn remove_test_folder(calc: &mut dyn Calculator, path: &str) {
	assert!(path.starts_with(T), "{path} is outside the test folder");
	let entries = match calc.list_dir(path) {
		Ok(e) => e,
		Err(Error::NotFound(_)) => return,
		Err(e) => panic!("list {path}: {e}"),
	};
	for e in entries {
		let p = format!("{path}/{}", e.name);
		match e.kind {
			EntryKind::File => calc.delete_file(&p).unwrap_or_else(|e| panic!("delete {p}: {e}")),
			EntryKind::Directory => remove_test_folder(calc, &p),
		}
	}
	calc.delete_dir(path).unwrap_or_else(|e| panic!("delete {path}: {e}"));
}

#[test]
#[ignore]
fn hw_mount_round_trip() {
	if std::env::var("NSPIRE_HW").as_deref() != Ok("1") {
		return;
	}
	if log::set_logger(&LOG).is_ok() {
		log::set_max_level(log::LevelFilter::Debug);
	}
	let start = Instant::now();
	let found = usb::list()
		.expect("usb")
		.into_iter()
		.next()
		.expect("no calculator on USB");
	let device = Device::open_usb(&found, Config::Nnse).expect("open");
	let calc: SharedCalculator = Arc::new(Mutex::new(Box::new(device)));
	let before = {
		let mut c = calc.lock().unwrap();
		remove_test_folder(&mut **c, T);
		c.screenshot().expect("screenshot")
	};
	let dir = std::env::var_os("NSPIRE_FS_TEST_DIR")
		.map(PathBuf::from)
		.unwrap_or_else(|| std::env::temp_dir().join("nspire-fs-tests"))
		.join(format!("hw-{}", std::process::id()));
	fs::create_dir_all(&dir).unwrap();
	let opts = MountOptions {
		fs_name: "nspire-hw".into(),
		recovery_dir: Some(dir.with_extension("unsaved")),
		..MountOptions::default()
	};
	let mount = nspire_fs::mount(Arc::clone(&calc), &dir, opts).expect("mount");
	let t = dir.join(&T[1..]);
	let step = |what: &str, since: Instant| eprintln!("{what}: {:?}", since.elapsed());

	// The root folder, and one existing file copied out.
	let s = Instant::now();
	let mut root: Vec<(String, bool, u64)> = fs::read_dir(&dir)
		.unwrap()
		.map(|e| {
			let e = e.unwrap();
			let m = e.metadata().unwrap();
			(e.file_name().into_string().unwrap(), m.is_dir(), m.len())
		})
		.collect();
	root.sort();
	eprintln!("/: {root:?}");
	assert!(!root.is_empty());
	step("list /", s);
	// The smallest document and the smallest other file (the OS keeps a few, e.g. themes.csv); the kernel never
	// asks for the contents of an empty file.
	for document in [true, false] {
		let smallest = root
			.iter()
			.filter(|(n, d, l)| !d && (1..=256 << 10).contains(l) && n.ends_with(".tns") == document)
			.min_by_key(|(_, _, l)| *l);
		if let Some((name, _, size)) = smallest {
			let s = Instant::now();
			let contents = fs::read(dir.join(name)).unwrap();
			assert_eq!(contents.len() as u64, *size, "{name}");
			step(&format!("read /{name} ({size} bytes)"), s);
		}
	}

	// Copies in and out, in a folder of our own; a hidden document too.
	fs::create_dir(&t).unwrap();
	fs::write(t.join(".hidden.tns"), b"hidden").unwrap();
	assert_eq!(fs::read(t.join(".hidden.tns")).unwrap(), b"hidden");
	for n in [0usize, 1, 1441, 70_000] {
		let s = Instant::now();
		let p = t.join(format!("size{n}.tns"));
		fs::write(&p, data(n)).unwrap();
		assert_eq!(fs::metadata(&p).unwrap().len(), n as u64);
		assert!(fs::read(&p).unwrap() == data(n), "contents of {n}");
		step(&format!("{n} bytes in and out"), s);
	}

	// Renames: within the folder, into a subfolder, over an existing file, and a save through a temporary file.
	let s = Instant::now();
	fs::create_dir(t.join("sub")).unwrap();
	fs::rename(t.join("size1.tns"), t.join("one.tns")).unwrap();
	fs::rename(t.join("one.tns"), t.join("sub/one.tns")).unwrap();
	fs::rename(t.join("size1441.tns"), t.join("size0.tns")).unwrap();
	assert!(fs::read(t.join("size0.tns")).unwrap() == data(1441));
	assert!(!t.join("size1441.tns").exists());
	fs::write(t.join(".goutputstream-HW1234"), b"saved").unwrap();
	fs::rename(t.join(".goutputstream-HW1234"), t.join("size0.tns")).unwrap();
	assert_eq!(fs::read(t.join("size0.tns")).unwrap(), b"saved");
	step("renames", s);

	// Letter case: no second name for the same file, uppercase .TNS refused, case-only renames work.
	let s = Instant::now();
	let errno = |r: std::io::Result<()>| r.unwrap_err().raw_os_error();
	assert_eq!(errno(fs::write(t.join("SIZE0.tns"), b"x")), Some(libc::EEXIST));
	assert_eq!(errno(fs::write(t.join("upper.TNS"), b"x")), Some(libc::EINVAL));
	fs::rename(t.join("size0.tns"), t.join("Size0.tns")).unwrap();
	fs::rename(t.join("sub"), t.join("Sub")).unwrap();
	assert_eq!(fs::read(t.join("Size0.tns")).unwrap(), b"saved");
	assert_eq!(fs::read(t.join("Sub/one.tns")).unwrap(), data(1));
	step("letter case", s);
	std::thread::sleep(Duration::from_millis(2100));
	let mut names: Vec<_> = fs::read_dir(&t)
		.unwrap()
		.map(|e| e.unwrap().file_name().into_string().unwrap())
		.collect();
	names.sort();
	assert_eq!(
		names,
		[".hidden.tns", "Size0.tns", "Sub", "size70000.tns"],
		"listing after the cache expired"
	);

	// Deleting everything again.
	let s = Instant::now();
	let names: Vec<_> = fs::read_dir(&t)
		.unwrap()
		.map(|e| e.unwrap().file_name().into_string().unwrap())
		.collect();
	eprintln!("{T}: {names:?}");
	assert!(
		names.iter().all(|n| !n.starts_with(".goutputstream")),
		"scratch file on the calculator: {names:?}"
	);
	assert_eq!(
		fs::remove_dir(t.join("Sub")).unwrap_err().raw_os_error(),
		Some(libc::ENOTEMPTY)
	);
	fs::remove_dir_all(&t).unwrap();
	assert!(!t.exists());
	step("delete", s);
	mount.unmount().unwrap();
	fs::remove_dir(&dir).unwrap();

	let mut c = calc.lock().unwrap();
	assert!(matches!(c.stat(T), Err(Error::NotFound(_))), "test folder left behind");

	// The calculator's own behaviour behind the rules above, inside the test folder.
	c.create_dir(T).unwrap();
	c.write_file(&format!("{T}/case.tns"), b"c", &mut |_| {}).unwrap();
	assert!(
		c.stat(&format!("{T}/CASE.TNS")).is_ok(),
		"names match without regard to case"
	);
	assert!(
		matches!(
			c.write_file(&format!("{T}/UPPER.TNS"), b"u", &mut |_| {}),
			Err(Error::InvalidPath(_))
		),
		"an uppercase .TNS is refused"
	);
	remove_test_folder(&mut **c, T);
	std::thread::sleep(Duration::from_millis(300));
	let after = c.screenshot().expect("screenshot");
	if body(&after) != body(&before) {
		c.send_key(keys::ESC).ok();
		panic!("the handheld's screen changed (a dialog was left open?)");
	}
	let took = start.elapsed();
	eprintln!("total {took:?}");
	assert!(took < Duration::from_secs(180), "{took:?}");
}
