//! The `nspired` binary: command line, the `NSPIRE_SIM` test hook (what the CLI and MCP tests use), signals,
//! single instance, and `wine-setup` on a fake prefix with a stand-in for `wine`.

#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::TestDir;
use nspire_link::Calculator;
use nspired::{Client, DeviceState, Selector};

const BIN: &str = env!("CARGO_BIN_EXE_nspired");

fn nspired(dir: &TestDir) -> Command {
	let mut c = Command::new(BIN);
	c.env("XDG_RUNTIME_DIR", dir.path())
		.env("XDG_CONFIG_HOME", dir.path().join("config"))
		.env("HOME", dir.path().join("home"))
		.env("RUST_LOG", "debug")
		.stdin(Stdio::null());
	c
}

fn wait_for_socket(dir: &TestDir, child: &mut Child) {
	let socket = dir.path().join(nspired::SOCKET_FILE);
	let deadline = Instant::now() + Duration::from_secs(20);
	while Client::connect(&socket).is_err() {
		assert!(child.try_wait().unwrap().is_none(), "nspired exited early");
		assert!(Instant::now() < deadline, "no socket");
		thread::sleep(Duration::from_millis(20));
	}
}

fn stop(mut child: Child) -> std::process::ExitStatus {
	let pid = rustix::process::Pid::from_raw(child.id() as i32).unwrap();
	rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
	let deadline = Instant::now() + Duration::from_secs(20);
	loop {
		if let Some(s) = child.try_wait().unwrap() {
			return s;
		}
		assert!(Instant::now() < deadline, "nspired ignored SIGTERM");
		thread::sleep(Duration::from_millis(20));
	}
}

/// `cargo install` brings no bridge DLL: wine-setup names this version's download and its checksums.
#[test]
fn wine_setup_without_the_dll_names_the_download() {
	let dir = TestDir::new();
	let bin = dir.path().join("bin");
	fs::create_dir(&bin).unwrap();
	// `cp`, not `fs::copy`: a test that forks meanwhile would hold the copy open for writing ("Text file busy").
	assert!(Command::new("cp").arg(BIN).arg(&bin).status().unwrap().success());
	let prefix = dir.path().join("prefix");
	fs::create_dir(&prefix).unwrap();
	let out = Command::new(bin.join("nspired"))
		.args(["wine-setup".as_ref(), prefix.as_os_str()])
		.env("XDG_CONFIG_HOME", dir.path().join("config"))
		.output()
		.unwrap();
	assert_eq!(out.status.code(), Some(1));
	let err = String::from_utf8(out.stderr).unwrap();
	let release = format!(
		"https://github.com/MattFor/nspire-driver/releases/download/v{}",
		env!("CARGO_PKG_VERSION")
	);
	let dll = format!("{release}/nspire-wine-v{}-winusb.dll", env!("CARGO_PKG_VERSION"));
	assert!(err.contains(&dll), "{err}");
	assert!(err.contains(&format!("{release}/SHA256SUMS")), "{err}");
	assert!(!dir.path().join("config").exists(), "no prefix is recorded");
}

#[test]
fn a_wrong_time_zone_is_a_usage_error() {
	let dir = TestDir::new();
	for zone in [
		"", "1", "+1:00", "01:00", "+01:60", "+15:00", "+01:00,", "+é1:00", "+-1:00",
	] {
		let out = nspired(&dir).args(["--time-zone", zone]).output().unwrap();
		assert_eq!(out.status.code(), Some(2), "{zone}");
		assert!(String::from_utf8_lossy(&out.stderr).contains("+01:00,dst"), "{zone}");
	}
}

#[test]
fn version_help_and_usage_errors() {
	let out = Command::new(BIN).arg("--version").output().unwrap();
	assert!(out.status.success());
	assert_eq!(
		String::from_utf8(out.stdout).unwrap().trim(),
		format!("nspired {}", env!("CARGO_PKG_VERSION"))
	);
	let out = Command::new(BIN).arg("--help").output().unwrap();
	assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("wine-setup"));
	for bad in [
		&["--frobnicate"][..],
		&["--mount-dir"],
		&["wine-setup"],
		&["wine-setup", "a", "b"],
		&["wine-setup", "--x"],
	] {
		let out = Command::new(BIN).args(bad).output().unwrap();
		assert_eq!(out.status.code(), Some(2), "{bad:?}");
		assert!(String::from_utf8_lossy(&out.stderr).contains("Usage"));
	}
}

#[test]
fn simulated_calculators_through_the_real_binary() {
	let dir = TestDir::new();
	let mut child = nspired(&dir)
		.env("NSPIRE_SIM", "cx2tcas,cx")
		.stderr(Stdio::null())
		.spawn()
		.unwrap();
	wait_for_socket(&dir, &mut child);
	let socket = dir.path().join(nspired::SOCKET_FILE);
	let mut watch = nspired::watch_via(&socket).unwrap();
	let devs = {
		let deadline = Instant::now() + Duration::from_secs(20);
		loop {
			let d = nspired::list_devices_via(Some(&socket)).unwrap();
			if d.len() == 2 && d.iter().all(|d| d.state == DeviceState::Ready) {
				break d;
			}
			assert!(Instant::now() < deadline, "{d:#?}");
			thread::sleep(Duration::from_millis(20));
		}
	};
	assert_eq!(devs[0].port, "usb:1-1");
	assert!(
		devs.iter().all(|d| d.mount.is_none()),
		"no automount in simulator mode without --mount-dir"
	);
	assert_ne!(devs[0].id, devs[1].id);
	// State persists for the daemon's lifetime, across clients.
	let mut c = Client::open(&socket, &"usb:1-2".parse().unwrap()).unwrap();
	c.write_file("/kept.tns", b"kept", &mut |_| {}).unwrap();
	drop(c);
	let mut c = nspired::connect_via(Some(&socket), &Selector::Index(1)).unwrap();
	assert_eq!(c.read_file("/kept.tns", &mut |_| {}).unwrap(), b"kept");
	assert!(c.list_dir("/").unwrap().iter().any(|e| e.name == "kept.tns"));
	assert!(watch.next().is_some());
	// A second daemon is refused; SIGTERM stops the first cleanly.
	let out = nspired(&dir).env("NSPIRE_SIM", "cx").output().unwrap();
	assert_eq!(out.status.code(), Some(3));
	assert!(String::from_utf8_lossy(&out.stderr).contains("already running"));
	assert!(stop(child).success());
	assert!(!socket.exists());
	let rest: Vec<_> = watch.collect();
	assert!(
		rest.last()
			.is_some_and(|e| e.as_ref().is_err_and(|e| e.to_string().contains("shutting down")))
	);
}

#[test]
fn simulated_calculators_can_be_mounted() {
	if fs::OpenOptions::new().read(true).write(true).open("/dev/fuse").is_err() {
		return;
	}
	let dir = TestDir::new();
	let mnt = dir.path().join("mnt");
	let mut child = nspired(&dir)
		.env("NSPIRE_SIM", "cx2tcas")
		.arg("--mount-dir")
		.arg(&mnt)
		.stderr(Stdio::null())
		.spawn()
		.unwrap();
	wait_for_socket(&dir, &mut child);
	let socket = dir.path().join(nspired::SOCKET_FILE);
	let deadline = Instant::now() + Duration::from_secs(20);
	let mount = loop {
		let d = nspired::list_devices_via(Some(&socket)).unwrap();
		if let Some(m) = d.first().and_then(|d| d.mount.clone()) {
			break m;
		}
		assert!(Instant::now() < deadline);
		thread::sleep(Duration::from_millis(20));
	};
	assert!(mount.starts_with(&mnt));
	fs::write(mount.join("via-fuse.tns"), b"x").unwrap();
	let mut c = Client::open(&socket, &Selector::Any).unwrap();
	assert_eq!(c.read_file("/via-fuse.tns", &mut |_| {}).unwrap(), b"x");
	assert!(stop(child).success());
	assert!(!nspired::daemon::is_mounted(&mount));
}

#[test]
fn wine_setup_and_undo_on_a_fake_prefix() {
	let dir = TestDir::new();
	let prefix = dir.path().join("prefix");
	let app = prefix.join("drive_c/Program Files/TI Education/TI-Nspire CX CAS Student Software");
	fs::create_dir_all(app.join("jre/bin")).unwrap();
	fs::create_dir_all(app.join("lib/connectors")).unwrap();
	fs::create_dir_all(prefix.join("dosdevices")).unwrap();
	fs::write(prefix.join("system.reg"), b"WINE REGISTRY Version 2\n").unwrap();
	fs::write(app.join("jre/bin/java.exe"), b"MZ").unwrap();
	fs::write(
		app.join("lib/connectors/nwb_nspire_connector.dll"),
		b"MZ WinUSBNotifyClass",
	)
	.unwrap();
	let dll = dir.path().join("winusb.dll");
	fs::write(&dll, format!("MZ {}", nspire_wine::MARKER)).unwrap();
	let fake_wine = Path::new("/bin/true");
	let run = |args: &[&std::ffi::OsStr]| {
		let out = nspired(&dir)
			.arg("wine-setup")
			.args(args)
			.arg("--wine")
			.arg(fake_wine)
			.output()
			.unwrap();
		(
			out.status.code(),
			String::from_utf8_lossy(&out.stdout).into_owned(),
			String::from_utf8_lossy(&out.stderr).into_owned(),
		)
	};
	let (code, out, err) = run(&[prefix.as_os_str(), "--dll".as_ref(), dll.as_os_str()]);
	assert_eq!(code, Some(0), "{out}{err}");
	assert!(out.contains("installed") && out.contains("Restart nspired"), "{out}");
	assert!(err.contains("warning"), "the fake connector lacks TI's imports: {err}");
	assert_eq!(
		fs::read(app.join("jre/bin/winusb.dll")).unwrap(),
		fs::read(&dll).unwrap()
	);
	assert_eq!(
		fs::read_link(prefix.join("dosdevices").join(nspire_wine::setup::DOSDEVICE)).unwrap(),
		Path::new("/dev/null")
	);
	let listed = fs::read_to_string(dir.path().join("config/nspired/wine-prefixes")).unwrap();
	assert_eq!(listed.trim(), fs::canonicalize(&prefix).unwrap().to_str().unwrap());
	// Undo takes it all out again, and the bridge is no longer started by default.
	let (code, out, err) = run(&[prefix.as_os_str(), "--undo".as_ref()]);
	assert_eq!(code, Some(0), "{out}{err}");
	assert!(!app.join("jre/bin/winusb.dll").exists());
	assert!(!dir.path().join("config/nspired/wine-prefixes").exists());
	// Not a prefix: refused.
	fs::create_dir_all(dir.path().join("home")).unwrap();
	let (code, _, err) = run(&[dir.path().join("home").as_os_str(), "--dll".as_ref(), dll.as_os_str()]);
	assert_eq!(code, Some(1), "{err}");
	assert!(err.contains("not a Wine prefix"), "{err}");
}

#[test]
fn simulator_spec() {
	use nspired::daemon::{Bus, SimUsb};
	let usb = SimUsb::from_spec("cx2tcas, CX ,cx2tcas").unwrap();
	let devs = usb.devices().unwrap();
	assert_eq!(
		devs.iter().map(|d| d.port.as_str()).collect::<Vec<_>>(),
		["usb:1-1", "usb:1-2", "usb:1-3"]
	);
	assert_eq!(devs[1].product_id, 0xE012);
	let id = |i| usb.bus.sim(nspire_sim::DeviceId(i)).unwrap().profile().device_id;
	assert_ne!(id(1), id(3));
	assert!(SimUsb::from_spec("").unwrap().devices().unwrap().is_empty());
	assert!(SimUsb::from_spec("cx3").unwrap_err().contains("cx3"));
	let out = Command::new(BIN)
		.env("NSPIRE_SIM", "cx3")
		.env("XDG_RUNTIME_DIR", TestDir::new().path())
		.output()
		.unwrap();
	assert_eq!(out.status.code(), Some(2));
}
