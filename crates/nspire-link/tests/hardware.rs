//! Tests against a real calculator. Ignored by default; run them, one at a time, under the hardware lock:
//!
//! ```text
//! NSPIRE_HW=1 flock <lock> cargo test -p nspire-link --test hardware -- --ignored --test-threads=1
//! ```
//!
//! They only touch `/nspire-driver-test-core` (created and removed here) and press only Esc and Home. Every
//! test checks that the handheld's screen ends as it started (no transfer dialog left open). Name-length
//! limits are never tested here: a too-long folder name rebooted OS 6.4 (protocol.md §12.9).

use std::sync::Mutex;
use std::time::Instant;

use nspire_link::usb::{self, Config, UsbTransport};
use nspire_link::{Calculator, Device, EntryKind, Error, Family, Options, keys};

const T: &str = "/nspire-driver-test-core";
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn enabled() -> bool {
	std::env::var("NSPIRE_HW").as_deref() == Ok("1")
}

fn open(config: Config) -> Device<UsbTransport> {
	let dev = usb::list()
		.expect("usb")
		.into_iter()
		.next()
		.expect("no calculator on USB");
	Device::connect_with(UsbTransport::open(&dev, config).expect("open"), Options::default()).expect("handshake")
}

fn data(n: usize) -> Vec<u8> {
	(0..n).map(|i| (i * 131 + n) as u8).collect()
}

/// Run `f` with the device; afterwards the screen must be what it was before.
fn with_calc(config: Config, f: impl FnOnce(&mut Device<UsbTransport>)) {
	let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
	let mut calc = open(config);
	let before = calc.screenshot().expect("screenshot");
	f(&mut calc);
	let after = calc.screenshot().expect("screenshot");
	// The status bar (top eighth) changes on its own; a dialog left open shows below it.
	let body = |s: &nspire_link::Screenshot| s.rgb[usize::from(s.height / 8) * usize::from(s.width) * 3..].to_vec();
	if body(&after) != body(&before) {
		let w = usize::from(after.width);
		let changed: Vec<(usize, usize)> = (0..after.rgb.len() / 3)
			.filter(|&i| after.rgb[i * 3..i * 3 + 3] != before.rgb[i * 3..i * 3 + 3])
			.map(|i| (i % w, i / w))
			.collect();
		let (x0, x1) = (changed.iter().map(|p| p.0).min(), changed.iter().map(|p| p.0).max());
		let (y0, y1) = (changed.iter().map(|p| p.1).min(), changed.iter().map(|p| p.1).max());
		eprintln!(
			"{} pixels changed in x {x0:?}..={x1:?}, y {y0:?}..={y1:?}",
			changed.len()
		);
		std::fs::write(
			std::env::temp_dir().join("nspire-hw-before.png"),
			before.to_png().expect("png"),
		)
		.ok();
		std::fs::write(
			std::env::temp_dir().join("nspire-hw-after.png"),
			after.to_png().expect("png"),
		)
		.ok();
		// Leave the handheld clean for the next run before failing.
		calc.send_key(keys::ESC).ok();
		panic!("the screen changed during the test (saved to the temp dir as nspire-hw-after.png)");
	}
}

fn ensure_dir(calc: &mut Device<UsbTransport>, path: &str) {
	match calc.create_dir(path) {
		Ok(()) | Err(Error::AlreadyExists(_)) => {}
		Err(e) => panic!("create {path}: {e}"),
	}
}

/// Delete a folder and everything below it (only ever called inside the test folder).
fn remove_tree(calc: &mut Device<UsbTransport>, path: &str) {
	assert!(path.starts_with(T), "{path} is outside the test folder");
	let Ok(entries) = calc.list_dir(path) else { return };
	for e in entries {
		let p = format!("{path}/{}", e.name);
		match e.kind {
			EntryKind::File => calc.delete_file(&p).unwrap_or_else(|e| panic!("delete {p}: {e}")),
			EntryKind::Directory => remove_tree(calc, &p),
		}
	}
	calc.delete_dir(path).unwrap_or_else(|e| panic!("delete {path}: {e}"));
}

/// An empty folder for one test, inside the test folder.
fn fresh(calc: &mut Device<UsbTransport>, name: &str) -> String {
	ensure_dir(calc, T);
	let dir = format!("{T}/{name}");
	remove_tree(calc, &dir);
	calc.create_dir(&dir).expect("test folder");
	dir
}

#[test]
#[ignore]
fn hw_info_and_listing() {
	if !enabled() {
		return;
	}
	with_calc(Config::Nnse, |calc| {
		let info = calc.info().unwrap();
		eprintln!(
			"{} OS {:?} boot2 {:?} free {}",
			info.model, info.os_version, info.boot2_version, info.free_storage
		);
		assert!(info.name.starts_with("TI-Nspire CX II"), "{}", info.name);
		assert_eq!((info.lcd_width, info.lcd_height, info.lcd_bpp), (320, 240, 16));
		assert_eq!(info.family, Family::CxII);
		assert_eq!(info.os_extension, ".tcc2");
		assert_eq!(info.extended_records.len(), 5);
		assert!(info.free_storage > 0 && info.free_storage <= info.total_storage);
		let root = calc.list_dir("/").unwrap();
		assert!(root.iter().any(|e| e.kind == EntryKind::Directory), "{root:?}");
		assert_eq!(calc.stat("/").unwrap().kind, EntryKind::Directory);
		for n in [1usize, 254, 255, 480, 992, 1000, 1440] {
			assert_eq!(calc.echo(&data(n)).unwrap(), data(n), "echo {n}");
		}
	});
}

#[test]
#[ignore]
fn hw_put_get_sizes() {
	if !enabled() {
		return;
	}
	with_calc(Config::Nnse, |calc| {
		let t = fresh(calc, "sizes");
		for n in [0usize, 1, 511, 512, 513, 1439, 1440, 1441, 64 << 10, 1 << 20] {
			let path = format!("{t}/size{n}.tns");
			let t = Instant::now();
			calc.write_file(&path, &data(n), &mut |_| {})
				.unwrap_or_else(|e| panic!("put {n}: {e}"));
			let put = t.elapsed();
			let t = Instant::now();
			let back = calc
				.read_file(&path, &mut |_| {})
				.unwrap_or_else(|e| panic!("get {n}: {e}"));
			eprintln!("{n} bytes: put {put:?}, get {:?}", t.elapsed());
			assert_eq!(back.len(), n, "size {n}");
			assert!(back == data(n), "contents of {n}");
			assert_eq!(calc.stat(&path).unwrap().size, n as u64);
			calc.delete_file(&path).unwrap();
			assert!(matches!(calc.stat(&path), Err(Error::NotFound(_))));
		}
		remove_tree(calc, &t);
	});
}

#[test]
#[ignore]
fn hw_rename_copy_delete() {
	if !enabled() {
		return;
	}
	with_calc(Config::Nnse, |calc| {
		let t = fresh(calc, "rename");
		let (a, b, c) = (format!("{t}/a.tns"), format!("{t}/b.tns"), format!("{t}/c.tns"));
		calc.write_file(&a, &data(300), &mut |_| {}).unwrap();
		calc.rename(&a, &b).unwrap();
		assert!(matches!(calc.stat(&a), Err(Error::NotFound(_))));
		calc.copy_file(&b, &c, false).unwrap();
		assert_eq!(calc.read_file(&c, &mut |_| {}).unwrap(), data(300));
		calc.write_file(&a, &data(10), &mut |_| {}).unwrap();
		assert!(matches!(calc.copy_file(&a, &c, false), Err(Error::AlreadyExists(_))));
		assert_eq!(
			calc.read_file(&c, &mut |_| {}).unwrap(),
			data(300),
			"copy must not overwrite"
		);
		calc.copy_file(&a, &c, true).unwrap();
		assert_eq!(calc.read_file(&c, &mut |_| {}).unwrap(), data(10));
		assert!(matches!(calc.rename(&a, &b), Err(Error::AlreadyExists(_))));
		// Moving into a folder and back.
		ensure_dir(calc, &format!("{t}/sub"));
		calc.rename(&b, &format!("{t}/sub/b.tns")).unwrap();
		calc.rename(&format!("{t}/sub/b.tns"), &b).unwrap();
		calc.delete_dir(&format!("{t}/sub")).unwrap();
		for p in [&a, &b, &c] {
			calc.delete_file(p).unwrap();
		}
		remove_tree(calc, &t);
	});
}

#[test]
#[ignore]
fn hw_folders() {
	if !enabled() {
		return;
	}
	with_calc(Config::Nnse, |calc| {
		let t = fresh(calc, "folders");
		let (sub, inner) = (format!("{t}/dir"), format!("{t}/dir/inner"));
		calc.create_dir(&sub).unwrap();
		assert!(matches!(calc.create_dir(&sub), Err(Error::AlreadyExists(_))));
		calc.create_dir(&inner).unwrap();
		assert!(matches!(calc.delete_dir(&sub), Err(Error::NotEmpty(_))));
		let listed = calc.list_dir(&sub).unwrap();
		assert_eq!(
			listed.iter().map(|e| (e.name.as_str(), e.kind)).collect::<Vec<_>>(),
			[("inner", EntryKind::Directory)]
		);
		calc.delete_dir(&inner).unwrap();
		calc.delete_dir(&sub).unwrap();
		assert!(matches!(calc.delete_dir(&sub), Err(Error::NotFound(_))));
		let m = calc.stat(&t).unwrap();
		eprintln!("folder mtime: {:?}", m.modified);
		remove_tree(calc, &t);
	});
}

#[test]
#[ignore]
fn hw_error_paths() {
	if !enabled() {
		return;
	}
	with_calc(Config::Nnse, |calc| {
		let t = fresh(calc, "errors");
		assert!(matches!(
			calc.read_file(&format!("{t}/missing.tns"), &mut |_| {}),
			Err(Error::NotFound(_))
		));
		assert!(matches!(
			calc.stat(&format!("{t}/missing.tns")),
			Err(Error::NotFound(_))
		));
		assert!(matches!(
			calc.delete_file(&format!("{t}/missing.tns")),
			Err(Error::NotFound(_))
		));
		assert!(matches!(
			calc.write_file(&format!("{t}/nodir/x.tns"), b"x", &mut |_| {}),
			Err(Error::NotFound(_))
		));
		assert!(matches!(
			calc.create_dir(&format!("{t}/nodir/x")),
			Err(Error::NotFound(_))
		));
		assert!(matches!(calc.list_dir(&format!("{t}/nodir")), Err(Error::NotFound(_))));
		assert!(matches!(
			calc.rename(&format!("{t}/missing.tns"), &format!("{t}/x.tns")),
			Err(Error::NotFound(_))
		));
		// The calculator refuses these itself.
		assert!(matches!(
			calc.write_file(&format!("{t}/plain.txt"), b"x", &mut |_| {}),
			Err(Error::InvalidPath(_))
		));
		ensure_dir(calc, &format!("{t}/d"));
		assert!(matches!(
			calc.delete_file(&format!("{t}/d")),
			Err(Error::IsDirectory(_))
		));
		assert!(matches!(
			calc.copy_file(&format!("{t}/d"), &format!("{t}/e.tns"), false),
			Err(Error::IsDirectory(_))
		));
		assert!(matches!(
			calc.write_file(&format!("{t}/d"), b"x", &mut |_| {}),
			Err(Error::IsDirectory(_))
		));
		calc.write_file(&format!("{t}/f.tns"), b"x", &mut |_| {}).unwrap();
		assert!(matches!(
			calc.list_dir(&format!("{t}/f.tns")),
			Err(Error::NotDirectory(_))
		));
		assert!(matches!(
			calc.delete_dir(&format!("{t}/f.tns")),
			Err(Error::NotDirectory(_))
		));
		// Names ignore case on the calculator: A.tns must not replace f.tns's sibling a.tns.
		calc.write_file(&format!("{t}/a.tns"), b"lower", &mut |_| {}).unwrap();
		assert!(matches!(
			calc.write_file(&format!("{t}/A.tns"), b"upper", &mut |_| {}),
			Err(Error::AlreadyExists(_))
		));
		assert_eq!(calc.read_file(&format!("{t}/a.tns"), &mut |_| {}).unwrap(), b"lower");
		assert!(matches!(
			calc.write_file(&format!("{t}/b.TNS"), b"x", &mut |_| {}),
			Err(Error::InvalidPath(_))
		));
		calc.delete_file(&format!("{t}/a.tns")).unwrap();
		calc.delete_file(&format!("{t}/f.tns")).ok();
		calc.delete_dir(&format!("{t}/d")).unwrap();
		// The link still works after every error.
		assert_eq!(calc.echo(b"still here").unwrap(), b"still here");
		remove_tree(calc, &t);
	});
}

#[test]
#[ignore]
fn hw_screenshot_and_keys() {
	if !enabled() {
		return;
	}
	with_calc(Config::Nnse, |calc| {
		let t = Instant::now();
		let shot = calc.screenshot().unwrap();
		eprintln!("screenshot in {:?}", t.elapsed());
		assert_eq!((shot.width, shot.height, shot.rgb.len()), (320, 240, 320 * 240 * 3));
		assert!(shot.to_png().unwrap().len() > 100);
		calc.send_key(keys::ESC).unwrap();
		calc.send_key(keys::HOME).unwrap();
		std::thread::sleep(std::time::Duration::from_millis(500));
		calc.send_key(keys::ESC).unwrap();
		std::thread::sleep(std::time::Duration::from_millis(300));
	});
}

#[test]
#[ignore]
fn hw_repeated_connect() {
	if !enabled() {
		return;
	}
	let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
	for i in 0..5 {
		let t = Instant::now();
		let mut calc = open(Config::Nnse);
		let connected = t.elapsed();
		calc.info().unwrap_or_else(|e| panic!("round {i}: {e}"));
		eprintln!("round {i}: connected in {connected:?}");
	}
	// Reconnect on the same handle.
	let mut calc = open(Config::Nnse);
	calc.reconnect().unwrap();
	calc.info().unwrap();
}

/// The same operations in USB configuration 2 (classic framing). Ends by reopening in configuration 1 so the
/// handheld charges again.
#[test]
#[ignore]
fn hw_classic_framing() {
	if !enabled() {
		return;
	}
	with_calc(Config::Classic, |calc| {
		assert_eq!(calc.family(), Family::Classic);
		let info = calc.info().unwrap();
		assert_eq!(info.family, Family::Classic);
		assert!(info.extended_records.is_empty());
		assert!(!calc.list_dir("/").unwrap().is_empty());
		for n in [1usize, 5, 254] {
			assert_eq!(calc.echo(&data(n)).unwrap(), data(n));
		}
		let t = fresh(calc, "classic");
		for n in [0usize, 1, 252, 253, 254, 255, 506, 1000, 64 << 10] {
			let path = format!("{t}/c{n}.tns");
			let t = Instant::now();
			calc.write_file(&path, &data(n), &mut |_| {})
				.unwrap_or_else(|e| panic!("put {n}: {e}"));
			let back = calc
				.read_file(&path, &mut |_| {})
				.unwrap_or_else(|e| panic!("get {n}: {e}"));
			eprintln!("classic {n} bytes: put+get {:?}", t.elapsed());
			assert!(back == data(n), "contents of {n}");
		}
		calc.rename(&format!("{t}/c1.tns"), &format!("{t}/r1.tns")).unwrap();
		calc.copy_file(&format!("{t}/r1.tns"), &format!("{t}/k1.tns"), false)
			.unwrap();
		assert!(matches!(
			calc.copy_file(&format!("{t}/r1.tns"), &format!("{t}/k1.tns"), false),
			Err(Error::AlreadyExists(_))
		));
		ensure_dir(calc, &format!("{t}/cdir"));
		assert!(matches!(
			calc.delete_dir(&format!("{t}/cdir/none")),
			Err(Error::NotFound(_))
		));
		calc.delete_dir(&format!("{t}/cdir")).unwrap();
		for e in calc.list_dir(&t).unwrap() {
			calc.delete_file(&format!("{t}/{}", e.name)).unwrap();
		}
		assert_eq!(calc.screenshot().unwrap().width, 320);
		calc.send_key(keys::ESC).unwrap();
	});
	let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
	let mut calc = open(Config::Nnse);
	assert_eq!(calc.family(), Family::CxII);
	calc.info().unwrap();
}

/// Remove the test folder (run last).
#[test]
#[ignore]
fn hw_zz_cleanup() {
	if !enabled() {
		return;
	}
	with_calc(Config::Nnse, |calc| {
		remove_tree(calc, T);
		assert!(matches!(calc.stat(T), Err(Error::NotFound(_))));
	});
}
