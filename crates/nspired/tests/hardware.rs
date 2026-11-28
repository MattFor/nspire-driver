//! The real daemon against the real calculator: arrival, info, mount, listing, reading a file, a test folder,
//! unmount; and `connect()` / `list_devices()` going to USB directly without a daemon. Ignored by default. Only
//! one process may use the calculator, so run them one at a time under the hardware lock, either
//!
//! ```text
//! NSPIRE_HW=1 flock <lock> cargo test -p nspired --test hardware -- --ignored --nocapture --test-threads=1
//! ```
//!
//! or with `NSPIRE_HW_LOCK=<lock>` set instead of the `flock` wrapper (each test then takes the lock itself).
//! They only read, except inside `/nspire-driver-test-daemon`, which is created and removed again.

#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{Recorder, TestDir};
use nspire_link::{Calculator, EntryKind};
use nspired::daemon::{Daemon, FuseMounter, Mounter, UsbBus, is_mounted};
use nspired::{Client, DeviceState, Selector};

const TEST_DIR: &str = "nspire-driver-test-daemon";

/// `None` unless `NSPIRE_HW` is set; otherwise the hardware lock if `NSPIRE_HW_LOCK` names it (held until drop).
fn hardware() -> Option<Option<fs::File>> {
	if std::env::var_os("NSPIRE_HW").is_none() {
		eprintln!("NSPIRE_HW is not set; skipping");
		return None;
	}
	let lock = std::env::var_os("NSPIRE_HW_LOCK").map(|p| {
		let f = fs::OpenOptions::new()
			.create(true)
			.truncate(false)
			.write(true)
			.open(p)
			.unwrap();
		rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive).unwrap();
		f
	});
	Some(lock)
}

#[test]
#[ignore = "needs the real calculator (NSPIRE_HW=1) and the hardware lock"]
fn real_calculator_session() {
	let Some(_lock) = hardware() else { return };
	let t0 = Instant::now();
	let dir = TestDir::new();
	let config = common::config(&dir);
	let notes = Arc::new(Recorder::default());
	let daemon = Daemon::start(
		config.clone(),
		Arc::new(UsbBus::new()),
		Some(Arc::new(FuseMounter) as Arc<dyn Mounter>),
		notes.clone(),
	)
	.unwrap();
	assert!(
		daemon.wait_until(Duration::from_secs(60), |d| d
			.iter()
			.any(|d| d.state == DeviceState::Ready && d.mount.is_some())),
		"{:#?}",
		daemon.devices()
	);
	let d = daemon
		.devices()
		.into_iter()
		.find(|d| d.state == DeviceState::Ready)
		.unwrap();
	let mount = d.mount.clone().unwrap();
	eprintln!("[{:5.1}s] ready: {d:?}", t0.elapsed().as_secs_f32());
	eprintln!("notifications: {:?}", notes.all());
	assert!(is_mounted(&mount));

	let mut c = Client::open(&config.socket(), &Selector::Any).unwrap();
	let info = c.info().unwrap();
	eprintln!(
		"[{:5.1}s] info: {} {} OS {}.{}.{}.{} free {}",
		t0.elapsed().as_secs_f32(),
		info.name,
		info.model,
		info.os_version.major,
		info.os_version.minor,
		info.os_version.patch,
		info.os_version.build,
		info.free_storage
	);

	// Listing through the kernel and over IPC agree.
	let mut via_fs: Vec<String> = fs::read_dir(&mount)
		.unwrap()
		.map(|e| e.unwrap().file_name().into_string().unwrap())
		.collect();
	let mut via_ipc: Vec<String> = c.list_dir("/").unwrap().into_iter().map(|e| e.name).collect();
	via_fs.sort();
	via_ipc.sort();
	eprintln!("[{:5.1}s] root: {via_fs:?}", t0.elapsed().as_secs_f32());
	assert_eq!(via_fs, via_ipc);

	// Read the smallest document in the root or one folder down, through the mount.
	let mut docs = Vec::new();
	for e in c.list_dir("/").unwrap() {
		match e.kind {
			EntryKind::File if e.name.ends_with(".tns") => docs.push((e.size, format!("/{}", e.name))),
			EntryKind::Directory if e.name != TEST_DIR => {
				for f in c.list_dir(&format!("/{}", e.name)).unwrap_or_default() {
					if f.kind == EntryKind::File && f.name.ends_with(".tns") {
						docs.push((f.size, format!("/{}/{}", e.name, f.name)));
					}
				}
			}
			_ => {}
		}
	}
	docs.sort();
	if let Some((size, path)) = docs.first() {
		let data = fs::read(mount.join(path.trim_start_matches('/'))).unwrap();
		assert_eq!(data.len() as u64, *size);
		eprintln!(
			"[{:5.1}s] read {path}: {} bytes",
			t0.elapsed().as_secs_f32(),
			data.len()
		);
	}

	// The test folder: made through the mount, a document written there, read back over IPC, all removed.
	let folder = mount.join(TEST_DIR);
	if folder.exists() {
		for e in fs::read_dir(&folder).unwrap() {
			fs::remove_file(e.unwrap().path()).unwrap();
		}
		fs::remove_dir(&folder).unwrap();
	}
	fs::create_dir(&folder).unwrap();
	fs::write(folder.join("probe.tns"), b"nspired hardware test").unwrap();
	assert_eq!(
		c.read_file(&format!("/{TEST_DIR}/probe.tns"), &mut |_| {}).unwrap(),
		b"nspired hardware test"
	);
	fs::remove_file(folder.join("probe.tns")).unwrap();
	fs::remove_dir(&folder).unwrap();
	assert!(c.stat(&format!("/{TEST_DIR}")).is_err());
	eprintln!("[{:5.1}s] test folder made and removed", t0.elapsed().as_secs_f32());

	let shot = c.screenshot().unwrap();
	let png = shot.to_png().unwrap();
	let shot_path = std::env::temp_dir().join("nspired-hw-final.png");
	fs::write(&shot_path, png).unwrap();
	eprintln!(
		"[{:5.1}s] final screen: {}",
		t0.elapsed().as_secs_f32(),
		shot_path.display()
	);

	drop(c);
	daemon.shutdown();
	assert!(!is_mounted(&mount));
	assert!(!mount.exists());
	eprintln!("[{:5.1}s] shut down, unmounted", t0.elapsed().as_secs_f32());
	assert!(t0.elapsed() < Duration::from_secs(170));
}

#[test]
#[ignore = "needs the real calculator (NSPIRE_HW=1) and the hardware lock"]
fn usb_fallback_without_the_daemon() {
	let Some(_lock) = hardware() else { return };
	let dir = TestDir::new();
	let nowhere = dir.path().join("no-daemon.sock");
	// Listing opens nothing.
	let listed = nspired::list_devices_via(Some(&nowhere)).unwrap();
	eprintln!("listed without the daemon: {listed:?}");
	let real = listed
		.iter()
		.find(|d| d.state == DeviceState::Available)
		.expect("an accessible calculator");
	assert!(real.port.starts_with("usb:") && real.mount.is_none());
	// A port that is not there never opens the calculator that is.
	assert!(matches!(
		nspired::connect_via(Some(&nowhere), &"usb:250-250".into()),
		Err(nspired::ConnectError::NotFound { .. })
	));
	// The calculator by its port, over USB directly.
	let mut c = nspired::connect_via(Some(&nowhere), &real.port.as_str().into()).unwrap();
	let info = c.info().unwrap();
	eprintln!("opened {} directly: {} OS {:?}", real.port, info.name, info.os_version);
	assert!(c.list_dir("/").unwrap().iter().any(|e| e.kind == EntryKind::Directory));
}
