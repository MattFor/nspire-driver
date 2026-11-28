//! cat: previews of local and calculator documents.

use std::fs;

use predicates::str::contains;

use crate::common::*;

#[test]
fn cat_local_documents() {
	let s = Sim::new("cx2tcas");
	s.write_local(
		"hello.tns",
		&nspire_tns::python_program("hello", "print('hi')\nfor i in range(3):\n    print(i)\n").unwrap(),
	);
	s.write_local("notes.tns", &notes_doc());
	s.write_local(
		"clock.tns",
		&nspire_tns::lua_script("function on.paint(gc) end").unwrap(),
	);
	s.run(&["cat", "hello.tns"])
		.success()
		.stdout("--- 1.1 Python ---\n# hello.py\nprint('hi')\nfor i in range(3):\n    print(i)\n");
	s.run(&["cat", "notes.tns"])
		.success()
		.stdout("--- 1.1 Notes ---\nHomework\nLine one\nLine two\n");
	s.run(&["cat", "clock.tns"])
		.success()
		.stdout("--- 1.1 Lua script ---\nfunction on.paint(gc) end\n");
	// Several documents get headers.
	let text = stdout(&s.run(&["cat", "notes.tns", "hello.tns"]).success());
	assert!(text.starts_with("==> notes.tns <==\n--- 1.1 Notes ---\n"), "{text}");
	assert!(text.contains("\n\n==> hello.tns <==\n--- 1.1 Python ---\n"), "{text}");
	// A local preview needs no calculator.
	assert!(s.log().is_empty());
	let mut c = bare();
	c.current_dir(s.work()).env("NSPIRE_SIM", "").args(["cat", "notes.tns"]);
	c.assert().success();
}

#[test]
fn cat_rich_documents() {
	let s = Sim::new("cx2tcas");
	s.write_local("rich.tns", &rich_doc());
	let text = stdout(&s.run(&["cat", "rich.tns"]).success());
	let want = "\
--- 1.1 Calculator ---
> 1+1
  2
> Define f(x)=x^2
  Done

--- 1.2 Program Editor ---
# Prgm greet LibPub
Define LibPub greet()=
Prgm
Disp \"hi\"
EndPrgm

--- 1.3 Lists & Spreadsheet ---
   A xs  B
=        =xs*2
1  2.
2  3.

--- problem 1 variables ---
xs := {2.,3.}
hello() :=
Prgm
Disp 1
EndPrgm
";
	assert_eq!(text, want);
	let v = s.json(&["cat", "rich.tns"]);
	snapshot("cat-rich", &v);
	assert_eq!(
		v[0]["problems"][0]["pages"][2]["panes"][0]["content"]["type"],
		"spreadsheet"
	);
}

#[test]
fn cat_calculator_documents() {
	for model in MODELS {
		let s = Sim::populated(model);
		s.run(&["cat", "School/notes.tns"])
			.success()
			.stdout("--- 1.1 Notes ---\nHomework\nLine one\nLine two\n");
		// A local file of the same name wins, unless --remote.
		s.calc_write("/notes.tns", &nspire_tns::python_program("calc", "print(1)\n").unwrap());
		fs::write(s.local("notes.tns"), notes_doc()).unwrap();
		s.run(&["cat", "notes.tns"]).success().stdout(contains("Notes"));
		s.run(&["cat", "--remote", "notes.tns"])
			.success()
			.stdout(contains("# calc.py"));
		let v = s.json(&["cat", "--remote", "/notes.tns", "/School/notes.tns"]);
		assert_eq!(v[0]["source"], "/notes.tns");
		assert_eq!(
			v[1]["problems"][0]["pages"][0]["panes"][0]["content"]["text"],
			"Homework\nLine one\nLine two"
		);
		// The download dialog is closed afterwards.
		assert!(s.log().trim_end().ends_with("os-installs 0"));
		assert!(!s.log().contains("dialog Document"), "{}", s.log());
	}
}

#[test]
fn cat_errors() {
	let s = Sim::populated("cx");
	s.run(&["cat", "/missing.tns"]).code(6);
	s.run(&["cat", "/a.tns"])
		.code(1)
		.stderr(contains("/a.tns: not a .tns document"));
	let a = s.run(&["--json", "cat", "/a.tns"]).code(1);
	assert_eq!(json_error(&a)["kind"], "not_tns");
	fs::create_dir(s.local("folder.tns")).unwrap();
	s.run(&["cat", "folder.tns"]).code(1).stderr(contains("is a folder"));
	s.write_local("empty.tns", b"");
	s.run(&["cat", "empty.tns"]).code(1).stderr(contains("empty.tns: "));
	s.faulty("unplug-download", &["cat", "/School/notes.tns"]).code(9);
}
