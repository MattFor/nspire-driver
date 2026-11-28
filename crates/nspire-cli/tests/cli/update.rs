//! os-update against a local stand-in for TI's feed (`NSPIRE_UPDATE_FEED`, honoured only by `sim` builds).

use std::fs;

use nspire_link::Version;
use nspire_update::test_server::{Route, Server};
use predicates::prelude::*;
use predicates::str::contains;

use crate::common::*;
use crate::device::{installs, os_file};

const NEW: Version = Version {
	major: 9,
	minor: 1,
	patch: 0,
	build: 1,
};

/// The simulated calculator's OS extension (without the dot) and installed version.
fn device(s: &Sim) -> (String, String) {
	let v = s.json(&["info"]);
	let ext = v["os_extension"]
		.as_str()
		.expect("os_extension")
		.trim_start_matches('.')
		.to_owned();
	(ext, v["os_version"].as_str().expect("os_version").to_owned())
}

/// A feed offering `version` for the calculator's model: a CX II image served directly, a classic one through a
/// redirect, as TI does. Classic models get an image in TI's real layout (with an archive to verify); the CX II
/// gets the simulator's own format, which is what the simulated handheld accepts.
fn feed(s: &Sim, version: Version) -> Server {
	let (ext, _) = device(s);
	let server = Server::start().expect("test server");
	let v = format!(
		"{}.{}.{}.{}",
		version.major, version.minor, version.patch, version.build
	);
	let name = format!("TI-NspireTest-{v}.{ext}");
	let dot = format!(".{ext}");
	if ext.ends_with('2') {
		server.route(
			"/version",
			Route::file(format!("{{\"{ext}\": \"{v}\"}}").into_bytes(), None),
		);
		server.route(
			&format!("/{ext}"),
			Route::file(nspire_sim::os_image(&dot, version, 5000), Some(&name)),
		);
	} else {
		server.route("/version", Route::file(b"{\"tcc2\": \"6.4.0.74\"}".to_vec(), None));
		server.route(&format!("/{ext}"), Route::Redirect("/-/media/x.ashx".into()));
		server.route(
			"/-/media/x.ashx",
			Route::file(nspire_update::fake::classic(&dot, version, 5000), Some(&name)),
		);
	}
	server
}

fn image_gets(server: &Server) -> usize {
	server
		.requests()
		.iter()
		.filter(|r| r.starts_with("GET ") && !r.starts_with("GET /version"))
		.count()
}

fn cached(s: &Sim) -> Vec<String> {
	paths_below(&s.root().join("cache"))
}

fn update(s: &Sim, server: &Server) -> assert_cmd::Command {
	let mut c = s.cmd();
	c.env("NSPIRE_UPDATE_FEED", server.url()).arg("os-update");
	c
}

#[test]
fn check_reports_and_exits_by_result() {
	for model in MODELS {
		let s = Sim::new(model);
		let (_, installed) = device(&s);
		let current = installed
			.split('.')
			.map(|p| p.parse::<u16>().unwrap())
			.collect::<Vec<_>>();
		let same = Version {
			major: current[0] as u8,
			minor: current[1] as u8,
			patch: current[2] as u8,
			build: current[3],
		};
		let server = feed(&s, same);
		let a = update(&s, &server).args(["--check", "--json"]).assert().success();
		let v: serde_json::Value = serde_json::from_slice(&a.get_output().stdout).unwrap();
		assert_eq!(v["update_available"], false, "{v}");
		assert_eq!(v["installed"], installed.as_str());
		assert_eq!(v["latest"], installed.as_str());
		assert!(
			v["license_url"]
				.as_str()
				.unwrap()
				.starts_with("https://education.ti.com/")
		);
		update(&s, &server)
			.arg("--check")
			.assert()
			.success()
			.stdout(contains("up to date"));

		let server = feed(&s, NEW);
		let a = update(&s, &server).args(["--json", "--check"]).assert().code(12);
		assert!(
			stderr(&a).is_empty(),
			"an available update is not an error: {}",
			stderr(&a)
		);
		let v: serde_json::Value = serde_json::from_slice(&a.get_output().stdout).unwrap();
		assert_eq!(v["update_available"], true);
		assert_eq!(v["latest"], "9.1.0.1");
		assert!(v["file"].as_str().unwrap().contains("9.1.0.1"), "{v}");
		update(&s, &server)
			.arg("--check")
			.assert()
			.code(12)
			.stdout(contains("9.1.0.1").and(contains("update available")));
		// --check downloads nothing and needs no licence.
		assert_eq!(image_gets(&server), 0);
		assert_eq!(installs(&s), 0);
	}
}

#[test]
fn licence_download_confirmation_install() {
	for model in MODELS {
		let s = Sim::new(model);
		let server = feed(&s, NEW);
		// The licence comes first; declining it downloads nothing.
		for answer in ["", "no\n", "install\n"] {
			let a = update(&s, &server).write_stdin(answer).assert().code(10);
			let err = stderr(&a);
			assert!(err.contains("Texas Instruments licenses this OS"), "{err}");
			assert!(err.contains("https://education.ti.com/"), "{err}");
			assert!(err.contains("nothing was downloaded"), "{err}");
		}
		// --yes does not accept the licence.
		update(&s, &server)
			.arg("--yes")
			.write_stdin("")
			.assert()
			.code(10)
			.stderr(contains("licence was not accepted"));
		assert_eq!(image_gets(&server), 0);
		assert!(cached(&s).is_empty());

		// Accepted at the prompt, downloaded and verified, then the install is declined.
		let a = update(&s, &server).write_stdin("accept\nno\n").assert().code(10);
		let err = stderr(&a);
		assert!(err.contains("downloaded and verified"), "{err}");
		assert!(err.contains("About to install OS 9.1.0.1"), "{err}");
		assert_eq!(installs(&s), 0);
		assert_eq!(cached(&s).len(), 3, "{:?}", cached(&s)); // nspire/, nspire/os/, the image
		assert_eq!(image_gets(&server), 1);

		// The acceptance is remembered and the download reused.
		let a = update(&s, &server).write_stdin("install\n").assert().success();
		let err = stderr(&a);
		assert!(!err.contains("licenses this OS"), "{err}");
		assert!(err.contains("the calculator installs it and restarts"), "{err}");
		assert_eq!(installs(&s), 1);
		assert_eq!(image_gets(&server), 1);
		assert!(fs::read_to_string(s.root().join("config/nspire/ti-licenses-accepted")).is_ok());
	}
}

#[test]
fn unattended_update_and_json() {
	for model in MODELS {
		let s = Sim::new(model);
		let server = feed(&s, NEW);
		// --json implies neither the licence nor the confirmation.
		update(&s, &server)
			.args(["--json", "--accept-ti-license"])
			.write_stdin("")
			.assert()
			.code(10);
		assert_eq!(installs(&s), 0);
		let a = update(&s, &server)
			.args(["--json", "--yes", "--accept-ti-license"])
			.assert()
			.success();
		let v: serde_json::Value = serde_json::from_slice(&a.get_output().stdout).unwrap();
		assert_eq!(v["update_available"], true);
		assert_eq!(v["install"]["new_os"], "9.1.0.1");
		assert!(
			v["install"]["file"]
				.as_str()
				.unwrap()
				.contains("nspire/os/TI-NspireTest-9.1.0.1.")
		);
		assert_eq!(installs(&s), 1);
	}
}

#[test]
fn up_to_date_and_force() {
	let s = Sim::new("cx2tcas");
	let server = feed(
		&s,
		Version {
			major: 6,
			minor: 4,
			patch: 0,
			build: 74,
		},
	);
	let a = update(&s, &server).args(["--json"]).assert().success();
	let v: serde_json::Value = serde_json::from_slice(&a.get_output().stdout).unwrap();
	assert_eq!(v["install"], serde_json::Value::Null);
	update(&s, &server).assert().success().stderr(contains("is up to date"));
	assert_eq!(image_gets(&server), 0);
	// --force reinstalls, still behind the licence and the confirmation.
	update(&s, &server)
		.args(["--force", "--accept-ti-license"])
		.write_stdin("no\n")
		.assert()
		.code(10)
		.stderr(contains("OS 6.4.0.74 is already installed"));
	assert_eq!(installs(&s), 0);
	// TI's newest older than the installed OS: up to date; --force sends it.
	let older = feed(
		&s,
		Version {
			major: 6,
			minor: 3,
			patch: 0,
			build: 1,
		},
	);
	update(&s, &older).assert().success().stderr(contains("up to date"));
	update(&s, &older)
		.args(["--force", "--yes"])
		.assert()
		.success()
		.stderr(contains("older than the installed OS"));
	assert_eq!(installs(&s), 1);
}

#[test]
fn offline_with_an_image_file() {
	let s = Sim::new("cx2tcas");
	let unreachable = "http://127.0.0.1:9/";
	let f = os_file(&s, "new.tcc2", ".tcc2", (9, 2));
	let a = s
		.cmd()
		.env("NSPIRE_UPDATE_FEED", unreachable)
		.args(["--json", "os-update", "--yes", "--os-file", &f])
		.assert()
		.success();
	let v: serde_json::Value = serde_json::from_slice(&a.get_output().stdout).unwrap();
	assert_eq!(v["new_os"], "9.2.0.1");
	assert_eq!(installs(&s), 1);
	let wrong = os_file(&s, "x.tco", ".tco", (9, 2));
	let a = s.run(&["--json", "os-update", "--yes", "--os-file", &wrong]).code(2);
	assert_eq!(json_error(&a)["kind"], "wrong_os_image");
	let old = os_file(&s, "old.tcc2", ".tcc2", (5, 0));
	let a = s.run(&["--json", "os-update", "--yes", "--os-file", &old]).code(1);
	assert_eq!(json_error(&a)["kind"], "downgrade");
	// A saved web page (TI's soft 404) named like an image: no OS header, never sent.
	s.write_local(
		"TI-NspireCXIICAS-9.9.0.1.tcc2",
		b"<!doctype html><title>404  - No Page Found</title>",
	);
	let a = s
		.run(&[
			"--json",
			"os-update",
			"--yes",
			"--force",
			"--os-file",
			"TI-NspireCXIICAS-9.9.0.1.tcc2",
		])
		.code(2);
	assert_eq!(json_error(&a)["kind"], "wrong_os_image");
	s.run(&["os-update", "--check", "--os-file", &f]).code(2);
	assert_eq!(installs(&s), 1);
}

#[test]
fn reinstalls_only_on_the_calculator_it_checked() {
	let s = Sim::new("cx2tcas");
	let server = feed(&s, NEW);
	// Another calculator answers when os-update reconnects after the download: nothing is sent.
	let a = update(&s, &server)
		.env("NSPIRE_SIM_FAULTS", "swap")
		.args(["--json", "--yes", "--accept-ti-license"])
		.assert()
		.code(3);
	let e = json_error(&a);
	assert_eq!(e["kind"], "device_changed", "{e}");
	assert!(e["message"].as_str().unwrap().contains("nothing was sent"), "{e}");
	assert_eq!(installs(&s), 0);
	// The same calculator: installed from the kept download.
	update(&s, &server)
		.args(["--yes", "--accept-ti-license"])
		.assert()
		.success();
	assert_eq!(installs(&s), 1);
	assert_eq!(image_gets(&server), 1);
}

#[test]
fn feed_failures() {
	// Unreachable: exit status 11.
	let s = Sim::new("cx2tcas");
	let a = s
		.cmd()
		.env("NSPIRE_UPDATE_FEED", "http://127.0.0.1:9/")
		.args(["--json", "os-update", "--check"])
		.assert()
		.code(11);
	let e = json_error(&a);
	assert_eq!(e["kind"], "network");
	assert!(e["hint"].as_str().unwrap().contains("--os-file"), "{e}");

	// A model TI no longer serves (the Clickpad's image ends at TI's soft 404).
	let s = Sim::new("casclickpad");
	let server = Server::start().unwrap();
	server.route("/version", Route::file(b"{}".to_vec(), None));
	server.route("/tnc", Route::Redirect("/en/404".into()));
	server.route("/en/404", Route::soft_404());
	let a = update(&s, &server).args(["--json", "--check"]).assert().code(1);
	let e = json_error(&a);
	assert_eq!(e["kind"], "not_served");
	assert!(e["message"].as_str().unwrap().contains(".tnc"), "{e}");

	// A corrupt download is refused and not kept.
	let s = Sim::new("cx");
	let server = feed(&s, NEW);
	let mut image = nspire_update::fake::classic(".tco", NEW, 5000);
	let at = image.len() - 1000;
	image[at] ^= 0x40;
	server.route("/-/media/x.ashx", Route::file(image, Some("TI-NspireTest-9.1.0.1.tco")));
	let a = update(&s, &server)
		.args(["--json", "--yes", "--accept-ti-license"])
		.assert()
		.code(1);
	let e = json_error(&a);
	assert_eq!(e["kind"], "corrupt_image");
	assert!(e["message"].as_str().unwrap().contains("CRC"), "{e}");
	assert_eq!(installs(&s), 0);
	assert_eq!(cached(&s), ["/nspire/", "/nspire/os/"]);
}
