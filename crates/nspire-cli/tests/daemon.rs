//! The daemon path: when `nspired` listens on `$XDG_RUNTIME_DIR/nspired/nspired.sock`, the CLI lists and reaches
//! calculators through it. A stand-in daemon in this process speaks the socket protocol (`nspired::proto`) and
//! forwards each request to a simulated calculator, so the CLI's side of the protocol is exercised end to end.
//! What only the daemon does (ending a request whose client left) runs against the real one over simulated USB.
//! Needs no cargo feature: the binary runs its normal daemon client.

#![allow(dead_code)]

#[path = "cli/common.rs"]
mod common;

use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nspire_link::{Calculator, Device, Error, Key, Options, TimeSource};
use nspire_sim::{Model, SimCalculator};
use nspired::proto::{self, WireEntry, WireInfo, WireKey};
use nspired::{DeviceState, DeviceSummary};
use predicates::str::contains;
use serde_json::{Value, json};

use crate::common::*;

type Calc = Arc<Mutex<Device<SimCalculator>>>;

/// A listening stand-in daemon; dropping the folder ends it for the CLI.
struct FakeDaemon {
	dir: tempfile::TempDir,
	work: tempfile::TempDir,
}

impl FakeDaemon {
	fn start(devices: Vec<(DeviceSummary, Option<Calc>)>) -> FakeDaemon {
		let dir = tempfile::tempdir().expect("temporary folder");
		std::fs::set_permissions(dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o700)).expect("chmod");
		// Otherwise the CLI skips this daemon and falls back to whatever calculator is plugged in.
		let socket = dir.path().join(nspired::SOCKET_FILE);
		let folder = socket.parent().expect("the socket's folder");
		std::fs::DirBuilder::new()
			.mode(0o700)
			.create(folder)
			.expect("socket folder");
		for d in [dir.path(), folder] {
			nspired::check_private_dir(d).expect("a runtime folder the CLI accepts");
		}
		let listener = UnixListener::bind(&socket).expect("socket");
		let devices = Arc::new(devices);
		std::thread::spawn(move || {
			for stream in listener.incoming().flatten() {
				let devices = Arc::clone(&devices);
				std::thread::spawn(move || serve(&stream, &devices));
			}
		});
		FakeDaemon {
			dir,
			work: tempfile::tempdir().expect("temporary folder"),
		}
	}

	fn cmd(&self) -> assert_cmd::Command {
		let mut c = bare();
		c.env("XDG_RUNTIME_DIR", self.dir.path()).current_dir(self.work.path());
		c
	}
}

fn serve(stream: &UnixStream, devices: &[(DeviceSummary, Option<Calc>)]) {
	loop {
		let frame = match proto::read_frame(
			&mut &*stream,
			|t| stream.set_read_timeout(t),
			None,
			Duration::from_secs(5),
		) {
			Ok(Some(f)) => f,
			_ => return,
		};
		let id = frame.json.get("id").cloned().unwrap_or(Value::Null);
		let (reply, payload) = match handle(&frame, devices) {
			Ok((v, p)) => (proto::ok_reply(&id, v), p),
			Err(e) => (proto::error_reply(&id, &e), None),
		};
		if proto::write_frame(&mut &*stream, &reply, payload.as_deref()).is_err() {
			return;
		}
	}
}

fn handle(
	f: &proto::Frame,
	devices: &[(DeviceSummary, Option<Calc>)],
) -> nspire_link::Result<(Value, Option<Vec<u8>>)> {
	let arg = |k: &str| f.json.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
	let op = arg("op");
	if op == "devices" {
		let list: Vec<&DeviceSummary> = devices.iter().map(|(s, _)| s).collect();
		return Ok((json!(list), None));
	}
	let sel = arg("device");
	let calc = devices
		.iter()
		.find(|(s, _)| s.id.as_deref() == Some(sel.as_str()) || s.port == sel)
		.and_then(|(_, c)| c.clone())
		.ok_or_else(|| Error::Refused(format!("no usable calculator {sel}")))?;
	let mut c = calc.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
	let none = |v: Value| Ok((v, None));
	match op.as_str() {
		"info" => none(json!(WireInfo::from(&c.info()?))),
		"list_dir" => none(json!(
			c.list_dir(&arg("path"))?
				.iter()
				.map(WireEntry::from)
				.collect::<Vec<_>>()
		)),
		"stat" => none(json!(WireEntry::from(&c.stat(&arg("path"))?))),
		"read_file" => {
			let data = c.read_file(&arg("path"), &mut |_| {})?;
			Ok((json!({ "size": data.len() }), Some(data)))
		}
		"write_file" => {
			c.write_file(&arg("path"), f.payload.as_deref().unwrap_or_default(), &mut |_| {})?;
			none(Value::Null)
		}
		"delete_file" => none(json!(c.delete_file(&arg("path"))?)),
		"create_dir" => none(json!(c.create_dir(&arg("path"))?)),
		"delete_dir" => none(json!(c.delete_dir(&arg("path"))?)),
		"rename" => none(json!(c.rename(&arg("from"), &arg("to"))?)),
		"copy_file" => {
			let overwrite = f.json.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
			none(json!(c.copy_file(&arg("from"), &arg("to"), overwrite)?))
		}
		"send_key" => {
			let key: WireKey =
				serde_json::from_value(f.json["key"].clone()).map_err(|e| Error::Protocol(e.to_string()))?;
			none(json!(c.send_key(Key::from(key))?))
		}
		"screenshot" => {
			let shot = c.screenshot()?;
			let png = shot.to_png().map_err(|e| Error::Protocol(e.to_string()))?;
			Ok((
				json!({ "width": shot.width, "height": shot.height, "format": "png" }),
				Some(png),
			))
		}
		other => Err(Error::Unsupported(other.to_owned())),
	}
}

fn sim(model: Model) -> (SimCalculator, Calc) {
	let sim = SimCalculator::new(model.profile());
	sim.add_file("/School/notes.tns", &notes_doc()).expect("added");
	let opts = Options {
		time: TimeSource::Fixed(1_763_400_000),
		..Options::default()
	};
	let dev = Device::connect_with(sim.clone(), opts).expect("handshake");
	(sim, Arc::new(Mutex::new(dev)))
}

fn summary(sim: &SimCalculator, port: &str, mount: &str) -> DeviceSummary {
	let p = sim.profile();
	DeviceSummary {
		id: Some(p.device_id.clone()),
		port: port.into(),
		name: p.name.clone(),
		model: Some(p.model.label().into()),
		os_version: Some("6.4.0.74".into()),
		state: DeviceState::Ready,
		message: None,
		mount: Some(format!("/run/user/1000/nspire/{mount}").into()),
		product_id: p.usb_product_id,
	}
}

/// Without the simulator, `NSPIRE_SIM` ends the program: the test that sets it would get a real calculator.
#[cfg(not(feature = "sim"))]
#[test]
fn a_build_without_the_simulator_refuses_its_variable() {
	let (handheld, calc) = sim(Model::NspireCx2TCas);
	let d = FakeDaemon::start(vec![(summary(&handheld, "usb:3-1", "My CX II"), Some(calc))]);
	d.cmd()
		.env("NSPIRE_SIM", "cx2tcas")
		.arg("devices")
		.assert()
		.code(2)
		.stdout("")
		.stderr(contains("built without the `sim` feature"));
}

#[test]
fn commands_go_through_the_daemon() {
	let (handheld, calc) = sim(Model::NspireCx2TCas);
	let d = FakeDaemon::start(vec![(summary(&handheld, "usb:3-1", "My CX II"), Some(calc))]);
	let text = stdout(&d.cmd().arg("devices").assert().success());
	assert!(text.contains("usb:3-1  ready"), "{text}");
	let a = d.cmd().args(["--json", "devices"]).assert().success();
	let v: Value = serde_json::from_slice(&a.get_output().stdout).unwrap();
	assert_eq!(v[0]["mount"], "/run/user/1000/nspire/My CX II");
	assert_eq!(v[0]["state"], "ready");

	let a = d.cmd().args(["--json", "info"]).assert().success();
	let v: Value = serde_json::from_slice(&a.get_output().stdout).unwrap();
	assert_eq!(v["os_extension"], ".tcc2");
	d.cmd()
		.args(["ls", "/School"])
		.assert()
		.success()
		.stdout(contains("notes.tns"));
	d.cmd()
		.args(["cat", "/School/notes.tns"])
		.assert()
		.success()
		.stdout(contains("Line one"));
	std::fs::write(d.work.path().join("hello.py"), "print('daemon')\n").unwrap();
	d.cmd().args(["put", "hello.py", "/School"]).assert().success();
	assert!(handheld.file("/School/hello.tns").is_some());
	d.cmd()
		.args(["mv", "/School/hello.tns", "/hello.tns"])
		.assert()
		.success();
	d.cmd().args(["cp", "/hello.tns", "/copy.tns"]).assert().success();
	d.cmd().args(["get", "/copy.tns", "."]).assert().success();
	assert_eq!(
		std::fs::read(d.work.path().join("copy.tns")).unwrap(),
		handheld.file("/hello.tns").unwrap()
	);
	d.cmd().args(["rm", "/copy.tns"]).assert().success();
	assert!(handheld.file("/copy.tns").is_none());
	d.cmd().args(["key", "esc"]).assert().success();
	assert_eq!(handheld.keys().last(), Some(&nspire_link::keys::ESC));
	let a = d.cmd().args(["shot", "-"]).assert().success();
	assert_eq!(png_size(&a.get_output().stdout), (320, 240));
	// Errors keep their kind across the socket.
	d.cmd().args(["ls", "/missing"]).assert().code(6);
	d.cmd().args(["mkdir", "/School"]).assert().code(7);
}

#[test]
fn choosing_a_calculator_the_daemon_knows() {
	let (cx2, cx2_calc) = sim(Model::NspireCx2TCas);
	let (cx, cx_calc) = sim(Model::NspireCx);
	let locked = DeviceSummary {
		id: None,
		port: "usb:1-9".into(),
		name: "TI-Nspire CX II handheld".into(),
		model: None,
		os_version: None,
		state: DeviceState::PermissionDenied,
		message: Some(nspired::permission_fix("usb:1-9")),
		mount: None,
		product_id: 0xE022,
	};
	let d = FakeDaemon::start(vec![
		(summary(&cx2, "usb:3-1", "Algebra"), Some(cx2_calc)),
		(summary(&cx, "usb:3-2", "Geometry"), Some(cx_calc)),
		(locked, None),
	]);
	let model = |sel: &str| {
		let a = d.cmd().args(["--json", "-d", sel, "info"]).assert().success();
		let v: Value = serde_json::from_slice(&a.get_output().stdout).unwrap();
		v["model"].as_str().unwrap().to_owned()
	};
	assert_eq!(model("Geometry"), "TI-Nspire CX", "mount folder name");
	assert_eq!(model("usb:3-1"), "TI-Nspire CX II CAS");
	assert_eq!(model("3-2"), "TI-Nspire CX");
	assert_eq!(model("ti-nspire cx"), "TI-Nspire CX");
	assert_eq!(model("1C00"), "TI-Nspire CX II CAS");
	assert_eq!(model("0"), "TI-Nspire CX II CAS");
	d.cmd()
		.args(["info"])
		.assert()
		.code(3)
		.stderr(contains("3 calculators are connected"));
	d.cmd()
		.args(["-d", "usb:1-9", "info"])
		.assert()
		.code(4)
		.stderr(contains("udev rule is missing"));
	d.cmd()
		.arg("devices")
		.assert()
		.success()
		.stdout(contains("permission_denied"))
		.stderr(contains("calculator 2 (usb:1-9): No permission"));
	d.cmd().args(["-d", "nothing", "info"]).assert().code(3);
}

#[test]
fn the_only_usable_calculator_needs_no_device_option() {
	let (cx2, calc) = sim(Model::NspireCx2TCas);
	let mut broken = summary(&cx2, "usb:1-4", "x");
	broken.state = DeviceState::Failed;
	broken.id = None;
	broken.message = Some("handshake failed".into());
	let d = FakeDaemon::start(vec![(summary(&cx2, "usb:3-1", "CX"), Some(calc)), (broken, None)]);
	d.cmd()
		.args(["ls", "/School"])
		.assert()
		.success()
		.stdout(contains("notes.tns"));
}

/// Ctrl+C on a command that waits for a silent calculator ends it at once, and the real daemon ends its request
/// with it: the next command gets the calculator. It would get Busy after the 1 s queue wait if the first request
/// still ran, since the calculator answers nothing until 1.5 s.
#[test]
fn ctrl_c_frees_the_calculator_for_the_next_command() {
	use std::os::unix::process::ExitStatusExt;
	use std::time::Instant;

	use nspired::daemon::{Config, Daemon, LogNotifier, SimUsb};

	let dir = tempfile::tempdir().expect("temporary folder");
	std::fs::set_permissions(dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o700)).expect("chmod");
	let mut config = Config::new(dir.path().to_owned());
	config.queue_wait = Duration::from_secs(1);
	let usb = SimUsb::new();
	let daemon = Daemon::start(config, Arc::new(usb.clone()), None, Arc::new(LogNotifier)).expect("daemon");
	// Otherwise the CLI skips this daemon and falls back to whatever calculator is plugged in.
	for d in [dir.path(), daemon.socket().parent().expect("the socket's folder")] {
		nspired::check_private_dir(d).expect("a runtime folder the CLI accepts");
	}
	let sim = SimCalculator::new(Model::NspireCx2TCas.profile());
	sim.add_file("/x/b.tns", b"B").expect("added");
	usb.bus.attach(&sim);
	assert!(
		daemon.wait_until(Duration::from_secs(20), |d| d
			.iter()
			.any(|d| d.state == DeviceState::Ready)),
		"{:?}",
		daemon.devices()
	);
	let nspire = |args: &[&str]| {
		let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_nspire"));
		for v in ["NSPIRE_SIM", "NSPIRE_SIM_FAULTS", "NSPIRE_SIM_LOG", "NSPIRE_DEVICE"] {
			c.env_remove(v);
		}
		c.env("XDG_RUNTIME_DIR", dir.path()).env("NO_COLOR", "1").args(args);
		c
	};

	sim.clear_frames();
	sim.hold();
	let mut first = nspire(&["ls", "/"])
		.stdout(std::process::Stdio::null())
		.stderr(std::process::Stdio::null())
		.spawn()
		.expect("nspire starts");
	let t = Instant::now();
	while sim.frames().is_empty() {
		assert!(
			t.elapsed() < Duration::from_secs(10),
			"the request never reached the calculator"
		);
		std::thread::sleep(Duration::from_millis(5));
	}
	let ok = std::process::Command::new("kill")
		.args(["-INT", &first.id().to_string()])
		.status()
		.is_ok_and(|s| s.success());
	assert!(ok, "kill -INT");
	let t = Instant::now();
	let status = loop {
		if let Some(s) = first.try_wait().expect("wait") {
			break s;
		}
		assert!(t.elapsed() < Duration::from_secs(2), "Ctrl+C did not end nspire");
		std::thread::sleep(Duration::from_millis(10));
	};
	assert_eq!(status.signal(), Some(2), "{status:?}");

	let t = Instant::now();
	let mut ls = nspire(&["ls", "/x"]);
	let next = std::thread::spawn(move || ls.output().expect("nspire runs"));
	std::thread::sleep(Duration::from_millis(1500));
	sim.release();
	let out = next.join().expect("joined");
	assert!(
		out.status.success() && String::from_utf8_lossy(&out.stdout).contains("b.tns"),
		"{}",
		String::from_utf8_lossy(&out.stderr)
	);
	assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
	daemon.shutdown();
}
