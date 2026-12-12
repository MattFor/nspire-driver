//! shot, key, type, os-install.

use std::fs;

use nspire_link::Version;
use predicates::prelude::*;
use predicates::str::contains;

use crate::common::*;

#[test]
fn shot() {
	for model in MODELS.into_iter().chain(["touchpad"]) {
		let s = Sim::new(model);
		s.run(&["shot"])
			.success()
			.stderr(contains("saved 320x240 screenshot to nspire.png"));
		assert_eq!(
			png_size(&fs::read(s.local("nspire.png")).unwrap()),
			(320, 240),
			"{model}"
		);
		// The named file is replaced.
		fs::write(s.local("screen.png"), b"old").unwrap();
		let v = s.json(&["shot", "screen.png"]);
		assert_eq!((v["width"].as_u64(), v["height"].as_u64()), (Some(320), Some(240)));
		assert_eq!(png_size(&fs::read(s.local("screen.png")).unwrap()), (320, 240));
		// Standard output (not a terminal here).
		let a = s.run(&["shot", "-"]).success();
		assert_eq!(png_size(&a.get_output().stdout), (320, 240));
		s.run(&["shot", "missing-dir/x.png"]).code(6);
		s.faulty("unplug-screenshot", &["shot", "lost.png"]).code(9);
		assert!(!s.local("lost.png").exists());
	}
}

#[test]
fn keys() {
	for model in MODELS {
		let s = Sim::new(model);
		s.run(&["key", "esc", "Ctrl-Home", "ENTER"])
			.success()
			.stderr(contains("pressed 3 keys"));
		assert_eq!(s.keys(), ["27 150 0", "0 254 0", "13 16 0"]);
		let a = s.run(&["key", "esc", "hom"]).code(2);
		assert!(stderr(&a).contains("unknown key \"hom\""));
		assert!(stderr(&a).contains("did you mean") && stderr(&a).contains("home"));
		let a = s.run(&["key", "homee"]).code(2);
		assert!(stderr(&a).contains("did you mean home?"), "{}", stderr(&a));
		s.run(&["key", "zzzz"]).code(2).stderr(contains("nspire key --list"));
		assert_eq!(s.keys().len(), 3, "nothing pressed after a bad name");
		let v = s.json(&["key", "tab"]);
		assert_eq!(v["keys"], 1);
	}
	// The list needs no calculator.
	let a = bare().args(["key", "--list"]).assert().success();
	let names = stdout(&a);
	assert_eq!(names.lines().count(), 196);
	assert!(names.lines().any(|l| l == "esc") && names.lines().any(|l| l == "ctrl_home"));
	let a = bare().args(["--json", "key", "--list"]).assert().success();
	let v: serde_json::Value = serde_json::from_slice(&a.get_output().stdout).unwrap();
	assert_eq!(v.as_array().unwrap().len(), 196);
}

#[test]
fn keys_are_paced() {
	let s = Sim::new("cx2tcas");
	let names = vec!["one"; 20];
	s.run(&[&["key"], names.as_slice()].concat()).success();
	s.run(&["type", "x^2+1=0"]).success();
	assert_eq!(s.keys().len(), 27);
	let log = s.log();
	let values = |name: &str| -> Vec<u128> {
		log.lines()
			.filter_map(|l| l.strip_prefix(name)?.trim().parse().ok())
			.collect()
	};
	assert_eq!(values("key-bursts "), [0, 0], "no key came faster than TI's pause");
	let ms = values("sim-ms ");
	assert!(ms[0] >= 20 * 250 && ms[1] >= 7 * 250, "{ms:?}");
}

#[test]
fn type_text() {
	for model in MODELS {
		let s = Sim::new(model);
		s.run(&["type", "x^2"]).success().stderr(contains("pressed 3 keys"));
		let typed: Vec<nspire_link::Key> = nspire_link::keys::text("x^2").unwrap();
		let want: Vec<String> = typed
			.iter()
			.map(|k| format!("{} {} {}", k.ascii, k.scancode, k.modifier))
			.collect();
		assert_eq!(s.keys(), want);
		// Arguments are joined with spaces.
		s.run(&["type", "a", "B"]).success().stderr(contains("pressed 3 keys"));
		assert_eq!(s.keys().len(), 6);
		s.run(&["type", "zażółć"])
			.code(2)
			.stderr(contains("no key types 'ż'"))
			.stderr(contains("nspire key"));
		assert_eq!(s.keys().len(), 6, "nothing typed when a character has no key");
	}
}

pub fn os_file(s: &Sim, name: &str, ext: &str, v: (u8, u8)) -> String {
	let image = nspire_sim::os_image(
		ext,
		Version {
			major: v.0,
			minor: v.1,
			patch: 0,
			build: 1,
		},
		5000,
	);
	s.write_local(name, &image);
	name.to_owned()
}

pub fn installs(s: &Sim) -> usize {
	s.log()
		.lines()
		.filter_map(|l| l.strip_prefix("os-installs "))
		.map(|n| n.parse::<usize>().expect("a count"))
		.sum()
}

#[test]
fn os_install_refuses_the_wrong_image() {
	for (model, right, wrong, wrong_model) in [
		("cx", ".tco", ".tcc2", "TI-Nspire CX II CAS"),
		("cx2tcas", ".tcc2", ".tco", "TI-Nspire CX"),
	] {
		let s = Sim::new(model);
		let f = os_file(&s, &format!("os{wrong}"), wrong, (9, 0));
		let a = s.run(&["--json", "os-install", "--yes", &f]).code(2);
		let e = json_error(&a);
		assert_eq!(e["kind"], "wrong_os_image");
		assert!(e["message"].as_str().unwrap().contains(wrong_model), "{e}");
		assert!(e["hint"].as_str().unwrap().contains(right), "{e}");
		s.write_local("update.zip", b"PK\x03\x04");
		s.run(&["os-install", "--yes", "update.zip"])
			.code(2)
			.stderr(contains("not a TI-Nspire OS image"));
		s.run(&["os-install", "--yes", "missing.tcc2"]).code(6);
		// A saved web page (TI's soft 404) with the right extension: no OS header, never sent, even with --force.
		let page = format!("TI-Nspire-9.9.0.1{right}");
		s.write_local(&page, b"<!doctype html><title>404  - No Page Found</title>");
		let a = s.run(&["--json", "os-install", "--yes", "--force", &page]).code(2);
		assert_eq!(json_error(&a)["kind"], "wrong_os_image");
		s.write_local(&format!("empty{right}"), b"");
		s.run(&["os-install", "--yes", &format!("empty{right}")])
			.code(2)
			.stderr(contains("is empty"));
		assert_eq!(installs(&s), 0);
	}
}

#[test]
fn os_install_asks_for_confirmation() {
	for (model, ext) in [("cx", ".tco"), ("cx2tcas", ".tcc2")] {
		let s = Sim::new(model);
		let f = os_file(&s, &format!("new{ext}"), ext, (9, 1));
		for answer in ["no\n", "", "yes\n", "INSTALL\n", "install now\n"] {
			let a = s.cmd().args(["os-install", &f]).write_stdin(answer).assert().code(10);
			let err = stderr(&a);
			assert!(err.contains("Type \"install\" to continue"), "{err}");
			assert!(err.contains("About to install OS 9.1.0.1 on"), "{err}");
			assert!(err.contains("nothing was sent"), "{err}");
		}
		// --json does not imply --yes.
		s.cmd()
			.args(["--json", "os-install", &f])
			.write_stdin("")
			.assert()
			.code(10);
		assert_eq!(installs(&s), 0);
		s.cmd()
			.args(["os-install", &f])
			.write_stdin("  install \n")
			.assert()
			.success()
			.stderr(contains("the calculator installs it and restarts"));
		assert_eq!(installs(&s), 1);
		let v = s.json(&["os-install", "--yes", &f]);
		assert_eq!(v["new_os"], "9.1.0.1");
		assert_eq!(installs(&s), 2);
	}
}

#[test]
fn os_install_warnings_and_refusals() {
	let s = Sim::new("cx2tcas");
	let old = os_file(&s, "old.tcc2", ".tcc2", (5, 0));
	let a = s.run(&["--json", "os-install", "--yes", &old]).code(1);
	let e = json_error(&a);
	assert_eq!(e["kind"], "downgrade");
	assert!(
		e["message"]
			.as_str()
			.unwrap()
			.contains("older than the installed OS (6.4.0.74)"),
		"{e}"
	);
	assert!(e["hint"].as_str().unwrap().contains("--force"), "{e}");
	s.cmd()
		.args(["os-install", "--force", &old])
		.write_stdin("no\n")
		.assert()
		.code(10)
		.stderr(contains("older than the installed OS (6.4.0.74)"));
	assert_eq!(installs(&s), 0);
	let f = os_file(&s, "new.tcc2", ".tcc2", (9, 9));
	s.faulty("refuse-os=128", &["os-install", "--yes", &f])
		.code(1)
		.stderr(contains("refused"));
	s.faulty("unplug-os", &["os-install", "--yes", &f]).code(9);
	// Quiet still asks.
	s.cmd()
		.args(["-q", "os-install", &f])
		.write_stdin("")
		.assert()
		.code(10)
		.stderr(contains("Type \"install\"").and(contains("older").not()));
}
