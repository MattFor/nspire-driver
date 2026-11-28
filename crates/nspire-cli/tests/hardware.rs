//! The `nspire` binary against the real calculator. Ignored by default; run under the hardware lock:
//!
//! ```text
//! NSPIRE_HW=1 flock <lock> cargo test -p nspire-cli --test hardware -- --ignored --test-threads=1
//! ```
//!
//! Only `/nspire-driver-test-cli` (created and removed here) and `/nspire-driver-test-cli-keep` (which keeps one
//! Python document, `hello_cli.tns`, to open on the handheld) are touched; the only key pressed is Esc. The
//! screen must end as it started (no transfer dialog left open). Never installs an OS.

use std::fs;
use std::path::Path;
use std::process::Output;

use nspire_link::usb::{self, Config};
use nspire_link::{Calculator, Device, Screenshot};

const T: &str = "/nspire-driver-test-cli";
const KEEP: &str = "/nspire-driver-test-cli-keep";
const HELLO: &str = "# Sent by nspire put (nspire-driver CLI test)\nprint(\"Hello from the nspire CLI!\")\nfor i in \
	range(1, 6):\n    print(i, \"squared is\", i * i)\n";

fn enabled() -> bool {
	std::env::var("NSPIRE_HW").as_deref() == Ok("1")
}

fn nspire(dir: &Path, args: &[&str]) -> Output {
	let out = std::process::Command::new(env!("CARGO_BIN_EXE_nspire"))
		.current_dir(dir)
		.env_remove("NSPIRE_SIM")
		.env_remove("NSPIRE_DEVICE")
		.args(args)
		.output()
		.expect("nspire runs");
	eprintln!(
		"$ nspire {}\n{}{}",
		args.join(" "),
		String::from_utf8_lossy(&out.stdout),
		String::from_utf8_lossy(&out.stderr)
	);
	out
}

fn ok(dir: &Path, args: &[&str]) -> String {
	let out = nspire(dir, args);
	assert!(out.status.success(), "nspire {args:?} failed: {:?}", out.status);
	String::from_utf8_lossy(&out.stdout).into_owned()
}

fn screen() -> Screenshot {
	let dev = usb::list()
		.expect("usb")
		.into_iter()
		.next()
		.expect("no calculator on USB");
	Device::open_usb(&dev, Config::Nnse)
		.expect("open")
		.screenshot()
		.expect("screenshot")
}

/// The screen below the status bar (top eighth), which changes on its own.
fn body(s: &Screenshot) -> &[u8] {
	&s.rgb[usize::from(s.height / 8) * usize::from(s.width) * 3..]
}

#[test]
#[ignore = "needs the real calculator: NSPIRE_HW=1 under the hardware lock"]
fn cli_on_hardware() {
	if !enabled() {
		eprintln!("skipped: set NSPIRE_HW=1");
		return;
	}
	let tmp = tempfile::tempdir().expect("temporary folder");
	let dir = tmp.path();
	let before = screen();

	let info = ok(dir, &["info"]);
	assert!(info.contains("TI-Nspire CX II"), "{info}");
	let v: serde_json::Value = serde_json::from_str(&ok(dir, &["--json", "info"])).expect("JSON");
	assert_eq!(v["os_extension"], ".tcc2");
	let devices = ok(dir, &["devices"]);
	assert_eq!(devices.lines().count(), 2, "{devices}");

	// A leftover from an interrupted run.
	if nspire(dir, &["ls", T]).status.success() {
		ok(dir, &["rm", "-r", T]);
	}
	ok(dir, &["mkdir", T]);
	let note =
		nspire_tns::notes("nspire CLI test", "Written by nspire put.\nDeleted again by the test.").expect("notes");
	fs::write(dir.join("note.tns"), &note).expect("write");
	ok(dir, &["put", "note.tns", T]);
	assert!(
		nspire(dir, &["put", "note.tns", T]).status.code() == Some(7),
		"no silent overwrite"
	);
	ok(dir, &["put", "--force", "note.tns", T]);
	let listing = ok(dir, &["ls", T]);
	assert!(listing.contains("note.tns"), "{listing}");
	assert!(ok(dir, &["ls", "/"]).contains("nspire-driver-test-cli/"));

	fs::create_dir(dir.join("out")).expect("mkdir");
	ok(dir, &["get", &format!("{T}/note.tns"), "out"]);
	assert_eq!(fs::read(dir.join("out/note.tns")).expect("downloaded"), note);
	ok(dir, &["cp", &format!("{T}/note.tns"), &format!("{T}/copy.tns")]);
	ok(dir, &["mv", &format!("{T}/copy.tns"), &format!("{T}/moved.tns")]);
	ok(dir, &["mkdir", &format!("{T}/Sub")]);
	ok(dir, &["mv", &format!("{T}/moved.tns"), &format!("{T}/Sub")]);
	let tree = ok(dir, &["tree", T]);
	assert!(
		tree.contains("note.tns") && tree.contains("Sub/") && tree.contains("moved.tns"),
		"{tree}"
	);
	let text = ok(dir, &["cat", &format!("{T}/Sub/moved.tns")]);
	assert!(text.contains("Written by nspire put."), "{text}");
	ok(dir, &["get", "-r", T, "copy"]);
	assert_eq!(fs::read(dir.join("copy/Sub/moved.tns")).expect("downloaded"), note);

	// The Python document left for the user.
	fs::write(dir.join("hello_cli.py"), HELLO).expect("write");
	ok(dir, &["mkdir", "-p", KEEP]);
	ok(dir, &["put", "--force", "hello_cli.py", KEEP]);
	let text = ok(dir, &["cat", &format!("{KEEP}/hello_cli.tns")]);
	assert!(text.contains("print(\"Hello from the nspire CLI!\")"), "{text}");

	ok(dir, &["shot", "shot.png"]);
	let png = fs::read(dir.join("shot.png")).expect("screenshot file");
	assert_eq!(&png[1..4], b"PNG");
	ok(dir, &["key", "esc"]);

	ok(dir, &["rm", "-r", T]);
	assert_eq!(nspire(dir, &["ls", T]).status.code(), Some(6));

	let after = screen();
	if body(&after) != body(&before) {
		fs::write(dir.join("before.png"), before.to_png().expect("png")).expect("write");
		fs::write(dir.join("after.png"), after.to_png().expect("png")).expect("write");
		let keep = tmp.keep();
		panic!("the screen changed; see {}", keep.display());
	}
}
