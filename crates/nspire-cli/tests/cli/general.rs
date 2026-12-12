//! Help, completions, man page, usage errors, device selection, info, error reporting.

use predicates::prelude::*;
use predicates::str::contains;
use serde_json::json;

use crate::common::*;

const COMMANDS: [&str; 20] = [
	"devices",
	"info",
	"ls",
	"tree",
	"get",
	"put",
	"rm",
	"mkdir",
	"rmdir",
	"mv",
	"cp",
	"cat",
	"shot",
	"key",
	"type",
	"backup",
	"restore",
	"os-install",
	"completions",
	"man",
];

#[test]
fn help_lists_every_command_and_the_exit_codes() {
	let a = bare().arg("--help").assert().success();
	let text = stdout(&a);
	for c in COMMANDS {
		assert!(text.contains(&format!("  {c} ")), "{c} missing from --help:\n{text}");
	}
	for line in ["Exit status:", " 7  the target already exists", "10  cancelled"] {
		assert!(text.contains(line), "{line:?} missing");
	}
	// Without a command: the help, as a usage error.
	bare().assert().code(2).stderr(contains("Usage: nspire"));
}

#[test]
fn every_command_has_help_in_british_english() {
	let mut all = stdout(&bare().arg("--help").assert().success());
	for c in COMMANDS {
		let a = bare().args([c, "--help"]).assert().success();
		let text = stdout(&a);
		assert!(text.contains(&format!("Usage: nspire {c}")), "{c}:\n{text}");
		for flag in ["--device", "--json", "--quiet", "--verbose"] {
			assert!(text.contains(flag), "{c} --help lacks the global {flag}");
		}
		all.push_str(&text);
	}
	for american in [
		"color",
		"behavior",
		"recognize",
		"organize",
		"initialize",
		"favorite",
		"center",
		"canceled",
		"analyze",
	] {
		assert!(
			!all.to_lowercase().contains(american),
			"American spelling {american:?} in the help"
		);
	}
}

#[test]
fn version() {
	bare()
		.arg("--version")
		.assert()
		.success()
		.stdout(format!("nspire {}\n", env!("CARGO_PKG_VERSION")));
}

#[test]
fn completions_and_man_pages() {
	for shell in ["bash", "zsh", "fish", "elvish", "powershell"] {
		let a = bare().args(["completions", shell]).assert().success();
		let text = stdout(&a);
		assert!(text.contains("nspire") && text.contains("os-install"), "{shell}");
	}
	bare().args(["completions", "tcsh"]).assert().code(2);
	let man = stdout(&bare().arg("man").assert().success());
	assert!(man.contains(".TH nspire 1"), "{man}");
	assert!(man.contains("os\\-install"), "{man}");
	let dir = tempfile::tempdir().unwrap();
	bare().args(["man", "--dir"]).arg(dir.path()).assert().success();
	for page in ["nspire.1", "nspire-get.1", "nspire-os-install.1", "nspire-restore.1"] {
		assert!(dir.path().join(page).is_file(), "{page}");
	}
}

#[test]
fn usage_errors_exit_2() {
	let s = Sim::populated("cx2tcas");
	for args in [
		&["get", "/a.tns"][..],
		&["put", "x.py"],
		&["mv", "/a.tns"],
		&["cp"],
		&["rm"],
		&["key"],
		&["type"],
		&["os-install"],
		&["restore"],
		&["--quiet", "--verbose", "info"],
		&["frobnicate"],
		&["put", "--as", "pdf", "x", "/"],
		&["put", "--module", "--as", "notes", "x.py", "/"],
	] {
		s.run(args).code(2);
	}
	assert!(s.log().is_empty(), "nothing reached the calculator");
}

#[test]
fn no_calculator() {
	let empty = || {
		let mut c = bare();
		c.env("NSPIRE_SIM", "");
		c
	};
	empty()
		.arg("info")
		.assert()
		.code(3)
		.stderr(contains("no calculator found"))
		.stderr(contains("hint: plug the calculator in"));
	empty()
		.arg("devices")
		.assert()
		.success()
		.stdout("")
		.stderr(contains("no calculator connected"));
	empty().args(["--json", "devices"]).assert().success().stdout("[]\n");
	let a = empty().args(["--json", "ls"]).assert().code(3);
	assert_eq!(json_error(&a)["kind"], "no_device");
}

#[test]
fn choosing_among_several_calculators() {
	let a = tempfile::tempdir().unwrap();
	let b = tempfile::tempdir().unwrap();
	let two = format!("cx2tcas={},cx={}", a.path().display(), b.path().display());
	let run = |args: &[&str]| {
		let mut c = bare();
		c.env("NSPIRE_SIM", &two).args(args);
		c.assert()
	};
	let e = run(&["--json", "info"]).code(3);
	assert_eq!(json_error(&e)["kind"], "several_devices");
	let model = |args: &[&str]| {
		let mut all = args.to_vec();
		all.extend(["--json", "info"]);
		let out = run(&all).success();
		let v: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
		v["model"].as_str().unwrap().to_owned()
	};
	assert_eq!(model(&["--device", "0"]), "TI-Nspire CX II CAS");
	assert_eq!(model(&["--device", "1"]), "TI-Nspire CX");
	assert_eq!(model(&["-d", "usb:1-2"]), "TI-Nspire CX");
	assert_eq!(model(&["-d", "1-1"]), "TI-Nspire CX II CAS");
	assert_eq!(model(&["-d", "ti-nspire cx"]), "TI-Nspire CX");
	assert_eq!(model(&["-d", "1C0000000000000000000000000"]), "TI-Nspire CX II CAS");
	assert_eq!(model(&["-d", "1000"]), "TI-Nspire CX", "unique ID prefix");
	assert_eq!(model(&["-d", "1c00"]), "TI-Nspire CX II CAS", "unique ID prefix");
	let mut c = bare();
	c.env("NSPIRE_SIM", &two)
		.env("NSPIRE_DEVICE", "1")
		.args(["--json", "info"]);
	assert!(stdout(&c.assert().success()).contains("\"TI-Nspire CX\""));
	let e = run(&["--json", "-d", "nothing like it", "info"]).code(3);
	assert_eq!(json_error(&e)["kind"], "no_match");
	let e = run(&["--json", "-d", "2", "info"]).code(3);
	assert_eq!(json_error(&e)["kind"], "no_match");
	// Writes go to the chosen calculator only.
	run(&["-d", "1", "mkdir", "/OnlyHere"]).success();
	assert!(b.path().join("OnlyHere").is_dir());
	assert!(!a.path().join("OnlyHere").exists());

	// Two of the same model share a name: the name is ambiguous, the ID is not.
	let same = "cx,cx";
	let mut c = bare();
	c.env("NSPIRE_SIM", same).args(["--json", "-d", "TI-Nspire CX", "info"]);
	assert_eq!(json_error(&c.assert().code(3))["kind"], "ambiguous_device");
	let mut c = bare();
	c.env("NSPIRE_SIM", same)
		.args(["--json", "-d", "10000000000000000000000001", "info"]);
	assert!(stdout(&c.assert().success()).contains("10000000000000000000000001"));
}

#[test]
fn devices_lists_every_calculator() {
	let mut c = bare();
	c.env("NSPIRE_SIM", "cx2tcas,cx,casclickpad");
	let a = c.args(["--json", "devices"]).assert().success();
	let v: serde_json::Value = serde_json::from_slice(&a.get_output().stdout).unwrap();
	snapshot("devices", &v);
	let mut c = bare();
	c.env("NSPIRE_SIM", "cx2tcas,cx").arg("devices");
	let text = stdout(&c.assert().success());
	assert!(text.starts_with("INDEX  NAME"), "{text}");
	assert!(
		text.contains("TI-Nspire CX II CAS") && text.contains("usb:1-2  ready"),
		"{text}"
	);
	// A calculator that cannot be opened is listed with the reason and the fix.
	let mut c = bare();
	c.env("NSPIRE_SIM", "cx2tcas")
		.env("NSPIRE_SIM_FAULTS", "permission-denied")
		.arg("devices");
	c.assert()
		.success()
		.stdout(contains("TI-Nspire CX II handheld"))
		.stdout(contains("permission_denied"))
		.stderr(contains("No permission to open the TI-Nspire at usb:1-1"))
		.stderr(contains("udev"));
}

#[test]
fn info_for_each_model() {
	for model in MODELS {
		let s = Sim::populated(model);
		snapshot(&format!("info-{model}"), &s.json(&["info"]));
		let text = stdout(&s.run(&["info"]).success());
		let ext = if model == "cx" { ".tco" } else { ".tcc2" };
		assert!(text.contains(&format!("OS images  {ext}")), "{text}");
		assert!(text.lines().next().unwrap().starts_with("Name "), "{text}");
	}
	// Every simulated model answers.
	for model in [
		"clickpad",
		"casclickpad",
		"touchpad",
		"castouchpad",
		"cxcas",
		"cxc",
		"cxcasc",
		"cmc",
		"cmcasc",
		"cx2",
		"cx2cas",
		"cx2t",
		"cx2ccas",
	] {
		let v = Sim::new(model).json(&["info"]);
		assert!(v["model"].as_str().unwrap().starts_with("TI-Nspire"), "{model}: {v}");
	}
}

#[test]
fn open_failures_explain_the_fix() {
	for model in MODELS {
		let s = Sim::populated(model);
		s.faulty("permission-denied", &["info"])
			.code(4)
			.stderr(contains("No permission to open the TI-Nspire at usb:1-1"))
			.stderr(contains("udev rule is missing"))
			.stderr(contains("ATTR{idVendor}==\"0451\""));
		s.faulty("busy", &["ls"])
			.code(5)
			.stderr(contains("held by another program"))
			.stderr(contains("hint: another program has the calculator open"));
		let e = s.faulty("stall", &["--json", "ls"]).code(9);
		let err = json_error(&e);
		assert_eq!(err["kind"], "timeout");
		assert_eq!(err["code"], 9);
		assert!(err["hint"].as_str().unwrap().contains("wake the calculator"));
		// A classic handheld that does not acknowledge is given up on after 5 s; a CX II gets 60 s of resends.
		let said = stderr(&e)
			.matches("still waiting for the calculator (Ctrl+C stops)")
			.count();
		assert_eq!(
			said,
			usize::from(model == "cx2tcas"),
			"{model}: a long wait is reported once"
		);
		let e = s.faulty("stall", &["--quiet", "ls"]).code(9);
		assert!(!stderr(&e).contains("still waiting"), "{model}: --quiet");
		let e = s.faulty("permission-denied", &["--json", "info"]).code(4);
		assert_eq!(json_error(&e)["kind"], "permission_denied");
		assert!(stdout(&e).is_empty());
	}
}

#[test]
fn json_errors_go_to_standard_error() {
	let s = Sim::populated("cx2tcas");
	let a = s.run(&["--json", "ls", "/missing"]).code(6);
	assert!(stdout(&a).is_empty());
	let e = json_error(&a);
	assert_eq!(e["kind"], "not_found");
	assert_eq!(e["code"], 6);
	assert!(e["message"].as_str().unwrap().contains("/missing"));
	assert_eq!(e["hint"], json!(null));
}

#[test]
fn quiet_and_verbose() {
	let s = Sim::populated("cx2tcas");
	s.write_local("q.py", b"print(1)\n");
	s.run(&["-q", "put", "q.py", "/"]).success().stderr("").stdout("");
	s.run(&["put", "q.py", "/r.tns"])
		.success()
		.stderr(contains("sent q.py -> /r.tns"));
	s.run(&["-v", "info"])
		.success()
		.stderr(contains("nspire: info: link up"));
	s.run(&["-vvv", "info"]).success().stderr(contains("nspire: trace:"));
	s.run(&["info"])
		.success()
		.stderr(predicate::str::contains("nspire: info").not());
	// Errors still show with --quiet.
	s.run(&["-q", "ls", "/missing"])
		.code(6)
		.stderr(contains("no such file"));
}

#[test]
fn invalid_calculator_paths() {
	let s = Sim::populated("cx2tcas");
	let a = s.run(&["--json", "mkdir", "/bad:name"]).code(2);
	assert_eq!(json_error(&a)["kind"], "invalid_path");
	let long = format!("/{}", "x".repeat(250));
	s.run(&["mkdir", &long]).code(2).stderr(contains("200 bytes"));
	assert!(!s.calc_exists("/bad:name"));
}
