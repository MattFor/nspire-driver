//! Automount end to end with real FUSE mounts (nspire-fs) over simulated calculators, in a scratch folder: file
//! operations through the kernel, unmount on removal (also with files open), eject from outside, and cleanup of
//! mounts a killed daemon left behind. Skipped where `/dev/fuse` is unusable.

#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use common::{Recorder, SimUsb, TestDir, WAIT};
use nspire_sim::{DeviceId, Model, SimCalculator};
use nspired::DeviceState;
use nspired::daemon::{Daemon, FuseMounter, Mounter, is_mounted};

fn fuse_usable() -> bool {
	let ok = fs::OpenOptions::new().read(true).write(true).open("/dev/fuse").is_ok()
		&& Command::new("fusermount3").arg("--version").output().is_ok();
	if !ok {
		eprintln!("skipping: /dev/fuse or fusermount3 unavailable");
	}
	ok
}

struct Fuse {
	daemon: Option<Daemon>,
	usb: SimUsb,
	notes: Arc<Recorder>,
	dir: TestDir,
}

impl Fuse {
	fn start(dir: TestDir) -> Fuse {
		let usb = SimUsb::new();
		let notes = Arc::new(Recorder::default());
		let daemon = Daemon::start(
			common::config(&dir),
			Arc::new(usb.clone()),
			Some(Arc::new(FuseMounter) as Arc<dyn Mounter>),
			notes.clone(),
		)
		.unwrap();
		Fuse {
			daemon: Some(daemon),
			usb,
			notes,
			dir,
		}
	}

	fn mounted(&self, id: DeviceId) -> std::path::PathBuf {
		let port = SimUsb::port(id);
		let d = self.daemon.as_ref().unwrap();
		assert!(
			d.wait_until(WAIT, |l| l.iter().any(|d| d.port == port && d.mount.is_some())),
			"{:#?}",
			d.devices()
		);
		d.devices().into_iter().find(|d| d.port == port).unwrap().mount.unwrap()
	}

	fn wait(&self, done: impl Fn(&[nspired::DeviceSummary]) -> bool) {
		let d = self.daemon.as_ref().unwrap();
		assert!(d.wait_until(WAIT, done), "{:#?}", d.devices());
	}
}

impl Drop for Fuse {
	fn drop(&mut self) {
		if let Some(d) = self.daemon.take() {
			d.shutdown();
		}
	}
}

fn sh(cmd: &str, args: &[&Path]) -> String {
	let out = Command::new(cmd).args(args).output().unwrap();
	assert!(
		out.status.success(),
		"{cmd} {args:?}: {}",
		String::from_utf8_lossy(&out.stderr)
	);
	String::from_utf8(out.stdout).unwrap()
}

#[test]
fn files_through_the_kernel_then_unmount_on_removal() {
	if !fuse_usable() {
		return;
	}
	let f = Fuse::start(TestDir::new());
	let sim = SimCalculator::new(Model::NspireCx2TCas.profile());
	sim.add_file("/School/notes.tns", b"hello").unwrap();
	let id = f.usb.bus.attach(&sim);
	let m = f.mounted(id);
	assert!(is_mounted(&m));
	assert_eq!(m.parent().unwrap(), f.dir.path().join("mnt"));
	assert!(
		nspired::daemon::mounts()
			.unwrap()
			.iter()
			.any(|e| e.point == m && e.fstype == "fuse.nspire" && e.source == format!("nspire:{}", SimUsb::port(id)))
	);

	// ls, cat, cp, mv, rm, mkdir, rmdir as a user would run them.
	assert!(sh("ls", &[&m]).lines().any(|l| l == "School"));
	assert_eq!(sh("cat", &[&m.join("School/notes.tns")]), "hello");
	let local = f.dir.path().join("local.tns");
	fs::write(&local, b"from the PC").unwrap();
	sh("cp", &[&local, &m.join("School/copy.tns")]);
	assert_eq!(sim.file("/School/copy.tns").unwrap(), b"from the PC");
	sh("mv", &[&m.join("School/copy.tns"), &m.join("moved.tns")]);
	assert_eq!(sim.file("/moved.tns").unwrap(), b"from the PC");
	assert!(sim.file("/School/copy.tns").is_none());
	sh("cp", &[&m.join("moved.tns"), &f.dir.path().join("back.tns")]);
	assert_eq!(fs::read(f.dir.path().join("back.tns")).unwrap(), b"from the PC");
	sh("rm", &[&m.join("moved.tns")]);
	assert!(sim.file("/moved.tns").is_none());
	sh("mkdir", &[&m.join("New")]);
	assert!(sim.with_fs(|fs| fs.walk().iter().any(|(p, e)| p == "/New" && e.is_dir)));
	sh("rmdir", &[&m.join("New")]);
	// The calculator stores only documents.
	assert!(fs::write(m.join("photo.jpg"), b"x").is_err());

	// Unplugged: unmounted and the folder removed.
	f.usb.bus.detach(id);
	f.wait(|d| d.is_empty());
	assert!(!is_mounted(&m));
	assert!(!m.exists());
	f.notes.wait_for("disconnected");
}

#[test]
fn removal_with_open_files_detaches_lazily() {
	if !fuse_usable() {
		return;
	}
	let f = Fuse::start(TestDir::new());
	let sim = SimCalculator::new(Model::NspireCx2TCas.profile());
	sim.add_file("/a.tns", &vec![3u8; 50_000]).unwrap();
	let id = f.usb.bus.attach(&sim);
	let m = f.mounted(id);
	let mut open = fs::File::open(m.join("a.tns")).unwrap();
	let mut first = [0u8; 10];
	open.read_exact(&mut first).unwrap();
	assert_eq!(first, [3; 10]);
	let mut writing = fs::File::create(m.join("w.tns")).unwrap();
	let t0 = Instant::now();
	f.usb.bus.detach(id);
	f.wait(|d| d.is_empty());
	assert!(
		t0.elapsed() < Duration::from_secs(10),
		"removal does not wait for open files"
	);
	assert!(!is_mounted(&m), "detached from the namespace at once");
	assert!(!m.exists());
	// The open handles still answer (cached data or an error), never hang.
	let mut rest = Vec::new();
	let _ = open.read_to_end(&mut rest);
	let _ = std::io::Write::write_all(&mut writing, b"late");
	drop((open, writing));
}

#[test]
fn eject_from_the_file_manager_is_respected() {
	if !fuse_usable() {
		return;
	}
	let f = Fuse::start(TestDir::new());
	let sim = SimCalculator::new(Model::NspireCx.profile());
	let id = f.usb.bus.attach(&sim);
	let m = f.mounted(id);
	// What Thunar's eject button runs for a user FUSE mount. A desktop's volume monitors look into a new mount for
	// a few milliseconds, which makes it busy: eject again then, as a user does.
	let deadline = Instant::now() + WAIT;
	loop {
		let out = Command::new("umount").arg(&m).output().unwrap();
		if out.status.success() {
			break;
		}
		let err = String::from_utf8_lossy(&out.stderr);
		if !err.contains("busy") {
			sh("fusermount3", &[Path::new("-u"), &m]);
			break;
		}
		assert!(Instant::now() < deadline, "{err}");
		thread::sleep(Duration::from_millis(50));
	}
	let port = SimUsb::port(id);
	f.wait(|d| {
		d.iter()
			.any(|d| d.port == port && d.state == DeviceState::Ready && d.mount.is_none())
	});
	assert!(!m.exists());
	// Still usable over IPC, and mounted again when plugged in again.
	let mut c = nspired::Client::open(&f.dir.path().join(nspired::SOCKET_FILE), &nspired::Selector::Any).unwrap();
	assert!(nspire_link::Calculator::info(&mut c).is_ok());
	sim.unplug();
	f.wait(|d| d.is_empty());
	sim.plug();
	assert_eq!(f.mounted(id), m);
}

#[test]
fn identical_names_get_numbered_folders() {
	if !fuse_usable() {
		return;
	}
	let f = Fuse::start(TestDir::new());
	let a = f.usb.bus.attach(&SimCalculator::new(Model::NspireCx2TCas.profile()));
	let b = f.usb.bus.attach(&SimCalculator::new(Model::NspireCx2TCas.profile()));
	let (ma, mb) = (f.mounted(a), f.mounted(b));
	assert_ne!(ma, mb);
	assert!(is_mounted(&ma) && is_mounted(&mb));
	let name = Model::NspireCx2TCas.profile().name;
	let mut names = vec![ma.file_name().unwrap().to_owned(), mb.file_name().unwrap().to_owned()];
	names.sort();
	assert_eq!(
		names,
		vec![name.clone().into(), std::ffi::OsString::from(format!("{name} (2)"))]
	);
	let base = ma.parent().unwrap().to_owned();
	drop(f);
	assert!(!is_mounted(&ma) && !is_mounted(&mb), "shutdown unmounts");
	assert!(!base.exists(), "and removes the folders it made");
}

#[test]
fn mounts_left_by_a_killed_daemon_are_cleaned_up() {
	if !fuse_usable() || Command::new("rofiles-fuse").arg("--help").output().is_err() {
		eprintln!("skipping: needs rofiles-fuse to make a dead FUSE mount");
		return;
	}
	let dir = TestDir::new();
	let base = dir.path().join("mnt");
	let dead = base.join("Old Calculator");
	let src = dir.path().join("src");
	fs::create_dir_all(&dead).unwrap();
	fs::create_dir_all(&src).unwrap();
	let mut child = Command::new("rofiles-fuse")
		.arg("-f")
		.arg(&src)
		.arg(&dead)
		.args(["-o", "fsname=nspire:usb:9-9"])
		.spawn()
		.unwrap();
	let deadline = Instant::now() + Duration::from_secs(5);
	while !is_mounted(&dead) && Instant::now() < deadline {
		thread::sleep(Duration::from_millis(20));
	}
	assert!(is_mounted(&dead));
	child.kill().unwrap();
	child.wait().unwrap();
	// ECONNREFUSED when the server died before answering FUSE's init, ENOTCONN after.
	assert!(matches!(
		fs::metadata(&dead).unwrap_err().kind(),
		std::io::ErrorKind::NotConnected | std::io::ErrorKind::ConnectionRefused
	));
	let f = Fuse::start(dir);
	let deadline = Instant::now() + WAIT;
	// Unmounted first, the folder removed a moment later.
	while (is_mounted(&dead) || dead.exists()) && Instant::now() < deadline {
		thread::sleep(Duration::from_millis(20));
	}
	assert!(!is_mounted(&dead), "the dead mount was unmounted");
	assert!(!dead.exists());
	drop(f);
}
