//! ls, tree, get, put, rm, mkdir, rmdir, mv, cp.

use std::fs;

use nspire_tns::PageContent;
use predicates::prelude::*;
use predicates::str::contains;

use crate::common::*;

#[test]
fn ls() {
	for model in MODELS {
		let s = Sim::populated(model);
		let text = stdout(&s.run(&["ls"]).success());
		let names: Vec<&str> = text.lines().map(|l| l.rsplit("  ").next().unwrap()).collect();
		assert_eq!(names, ["a.tns", "b.tns", "Empty/", "School/"], "{model}: {text}");
		assert!(text.contains("    200000  2025-11-17 17:20  b.tns"), "{text}");
		assert!(text.contains("         -  2025-11-17 17:20  School/"), "{text}");
		snapshot("ls-root", &s.json(&["ls", "/"]));
		// A leading / is optional; ., .. and repeated slashes are understood.
		for arg in ["School", "/School/", "//School/./Math/.."] {
			let v = s.json(&["ls", arg]);
			let names: Vec<&str> = v
				.as_array()
				.unwrap()
				.iter()
				.map(|e| e["name"].as_str().unwrap())
				.collect();
			assert_eq!(names, ["Math", "notes.tns"], "{arg}");
			assert_eq!(v[1]["path"], "/School/notes.tns");
		}
		// A document lists itself; an empty folder lists nothing.
		let v = s.json(&["ls", "/a.tns"]);
		assert_eq!(v.as_array().unwrap().len(), 1);
		assert_eq!(v[0]["size"], 10);
		s.run(&["ls", "/Empty"]).success().stdout("");
		assert_eq!(s.json(&["ls", "/Empty"]), serde_json::json!([]));
		// Wildcards.
		let v = s.json(&["ls", "/*.tns"]);
		assert_eq!(v.as_array().unwrap().len(), 2, "{v}");
		let v = s.json(&["ls", "/School/?ath"]);
		assert_eq!(v[0]["kind"], "folder");
		s.run(&["ls", "/*.xyz"]).code(6).stderr(contains("no match for /*.xyz"));
		s.run(&["ls", "/missing"])
			.code(6)
			.stderr(contains("no such file or directory: /missing"));
	}
}

#[test]
fn tree() {
	for model in MODELS {
		let s = Sim::populated(model);
		let text = stdout(&s.run(&["tree"]).success());
		assert_eq!(
			text,
			"/\n├── a.tns  (10 B)\n├── b.tns  (195.3 KiB)\n├── Empty/\n└── School/\n    ├── Math/\n    │   └── \
			 algebra.tns  (7 B)\n    └── notes.tns  ("
				.to_owned()
				+ &output_size(s.calc_read("/School/notes.tns").unwrap().len())
				+ ")\n\n3 folders, 4 documents, "
				+ &output_size(200_000 + 10 + 7 + s.calc_read("/School/notes.tns").unwrap().len())
				+ "\n",
			"{model}"
		);
		snapshot("tree", &s.json(&["tree"]));
		let v = s.json(&["tree", "School"]);
		assert_eq!(v["path"], "/School");
		assert_eq!(v["children"][0]["children"][0]["name"], "algebra.tns");
		assert!(v["children"][1].get("children").is_none(), "documents have no children");
		s.run(&["tree", "/nope"]).code(6);
	}
}

fn output_size(n: usize) -> String {
	if n < 1024 {
		format!("{n} B")
	} else {
		format!("{:.1} KiB", n as f64 / 1024.0)
	}
}

#[test]
fn get_documents() {
	for model in MODELS {
		let s = Sim::populated(model);
		s.run(&["get", "/a.tns", "."])
			.success()
			.stderr(contains("received /a.tns -> ./a.tns"));
		assert_eq!(fs::read(s.local("a.tns")).unwrap(), b"document a");
		// One document to a file name.
		s.run(&["get", "/School/Math/algebra.tns", "copy.tns"]).success();
		assert_eq!(fs::read(s.local("copy.tns")).unwrap(), b"algebra");
		// Several, with a wildcard, into a folder.
		fs::create_dir(s.local("out")).unwrap();
		let v = s.json(&["get", "/*.tns", "/School/notes.tns", "out"]);
		snapshot("get", &v);
		assert_eq!(fs::read(s.local("out/b.tns")).unwrap(), big());
		assert_eq!(fs::read(s.local("out/notes.tns")).unwrap(), notes_doc());
		// Several need an existing folder.
		s.run(&["get", "/a.tns", "/b.tns", "nofolder"])
			.code(2)
			.stderr(contains("not a folder"));
		assert!(!s.local("nofolder").exists());
		// Existing files are kept unless --force.
		fs::write(s.local("a.tns"), b"mine").unwrap();
		s.run(&["get", "/a.tns", "/b.tns", "."])
			.code(7)
			.stderr(contains("already exists: ./a.tns"))
			.stderr(contains("--force"));
		assert_eq!(fs::read(s.local("a.tns")).unwrap(), b"mine");
		assert!(!s.local("b.tns").exists(), "checked before anything was downloaded");
		s.run(&["get", "-f", "/a.tns", "."]).success();
		assert_eq!(fs::read(s.local("a.tns")).unwrap(), b"document a");
		// Two sources with the same name into one folder.
		s.calc_write("/School/a.tns", b"other a");
		s.run(&["get", "-f", "/a.tns", "/School/a.tns", "out"])
			.code(2)
			.stderr(contains("two documents would be saved as"));
		// Never a temporary file left behind.
		assert!(!paths_below(&s.work()).iter().any(|p| p.contains("nspire-partial")));
	}
}

#[test]
fn get_folders() {
	for model in MODELS {
		let s = Sim::populated(model);
		s.run(&["get", "/School", "."])
			.code(1)
			.stderr(contains("/School is a folder"))
			.stderr(contains("get -r"));
		s.run(&["get", "-r", "/School", "."]).success();
		assert_eq!(
			paths_below(&s.local("School")),
			["/Math/", "/Math/algebra.tns", "/notes.tns"]
		);
		// The whole calculator into a new folder.
		s.run(&["get", "-r", "/", "all"]).success();
		assert_eq!(paths_below(&s.local("all")), s.calc_tree());
		// Again: everything exists now.
		s.run(&["get", "-r", "/", "all"]).code(7);
		s.run(&["get", "-rf", "/", "all"]).success();
		// A local document where a folder must go.
		fs::write(s.local("blocker"), b"x").unwrap();
		s.run(&["get", "-r", "/School", "blocker"])
			.code(1)
			.stderr(contains("is not a folder"));
	}
}

#[test]
fn get_errors() {
	for model in MODELS {
		let s = Sim::populated(model);
		s.run(&["get", "/nope.tns", "."]).code(6);
		s.run(&["get", "/a.tns", "/nope.tns", "."]).code(6);
		assert!(
			!s.local("a.tns").exists(),
			"nothing downloaded when one source is missing"
		);
		s.run(&["get", "/*.zip", "."]).code(6).stderr(contains("no match"));
		s.run(&["get", "/*/a.tns", "."])
			.code(2)
			.stderr(contains("only in the last path component"));
		s.run(&["get", "/a.tns", "missing-dir/a.tns"]).code(6);
		s.run(&["get", "/a.tns", "new-dir/"])
			.code(6)
			.stderr(contains("no such local folder: new-dir/"));
		// Unplugged in the middle of a download.
		let a = s.faulty("unplug-download", &["get", "/b.tns", "."]).code(9);
		assert!(stderr(&a).contains("disconnected"), "{}", stderr(&a));
		assert!(!s.local("b.tns").exists());
		assert!(
			paths_below(&s.work()).is_empty(),
			"no partial file: {:?}",
			paths_below(&s.work())
		);
	}
}

#[test]
fn put_documents_unchanged() {
	for model in MODELS {
		let s = Sim::populated(model);
		let doc = notes_doc();
		s.write_local("doc.tns", &doc);
		s.run(&["put", "doc.tns", "/"])
			.success()
			.stderr(contains("sent doc.tns -> /doc.tns\n"));
		assert_eq!(s.calc_read("/doc.tns").unwrap(), doc);
		// To a new name; the folder must exist.
		s.run(&["put", "doc.tns", "School/renamed.tns"]).success();
		assert_eq!(s.calc_read("/School/renamed.tns").unwrap(), doc);
		s.run(&["put", "doc.tns", "/Nowhere/x.tns"]).code(6);
		s.run(&["put", "doc.tns", "/Nowhere"])
			.code(6)
			.stderr(contains("no such folder on the calculator: /Nowhere"))
			.stderr(contains("nspire mkdir /Nowhere"));
		// Replacing needs --force; nothing is sent otherwise.
		s.write_local("a.tns", b"new a");
		s.run(&["put", "a.tns", "doc.tns", "/"])
			.code(7)
			.stderr(contains("already exists: /a.tns"));
		assert_eq!(s.calc_read("/a.tns").unwrap(), b"document a");
		let v = s.json(&["put", "-f", "a.tns", "doc.tns", "/"]);
		snapshot("put", &v);
		assert_eq!(s.calc_read("/a.tns").unwrap(), b"new a");
		// Several files need a folder; a folder is no document.
		s.run(&["put", "a.tns", "doc.tns", "/a.tns"])
			.code(1)
			.stderr(contains("several files need a folder"));
		s.run(&["put", "doc.tns", "/School/Math/../../Empty/../School"])
			.success();
		s.calc_mkdir("/Clash/doc.tns");
		s.run(&["put", "doc.tns", "/Clash"])
			.code(1)
			.stderr(contains("/Clash/doc.tns is a folder"));
		// Local problems.
		s.run(&["put", "missing.tns", "/"]).code(6);
		fs::create_dir(s.local("dir.tns")).unwrap();
		s.run(&["put", "dir.tns", "/"]).code(1).stderr(contains("is a folder"));
		s.write_local("x/same.tns", b"1");
		s.write_local("y/same.tns", b"2");
		s.run(&["put", "x/same.tns", "y/same.tns", "/"])
			.code(2)
			.stderr(contains("two files would be sent as /same.tns"));
		// Not a document: sent anyway (like TI's software), with a warning.
		s.write_local("junk.tns", b"not a document");
		s.run(&["put", "junk.tns", "/"])
			.success()
			.stderr(contains("does not look like a TI-Nspire document"));
		// Press-to-Test's exit document is never sent, in any spelling.
		s.write_local("Exit Test Mode.tns", &doc);
		s.run(&["put", "Exit Test Mode.tns", "/"])
			.code(1)
			.stderr(contains("ends Press-to-Test"));
		s.run(&["put", "Exit Test Mode.tns", "/exit test mode.tns"]).code(1);
		assert!(!s.calc_exists("/Exit Test Mode.tns"));
		assert!(!s.calc_exists("/exit test mode.tns"));
	}
}

#[test]
fn put_converts_python() {
	for model in MODELS {
		let s = Sim::populated(model);
		let source = "\u{feff}import math\r\nprint('zażółć', math.pi)\r\n";
		s.write_local("hello.py", source.as_bytes());
		s.run(&["put", "hello.py", "/School"])
			.success()
			.stderr(contains("sent hello.py -> /School/hello.tns (as a Python program)"));
		match &contents(&s.calc_read("/School/hello.tns").unwrap())[..] {
			[
				PageContent::Python {
					name,
					source: Some(src),
					dirty: false,
				},
			] => {
				assert_eq!(name, "hello.py");
				assert_eq!(src, "import math\nprint('zażółć', math.pi)\n");
			}
			other => panic!("{other:?}"),
		}
		// The handheld gets the same document as nspire-tns writes.
		assert_eq!(
			s.calc_read("/School/hello.tns").unwrap(),
			nspire_tns::python_program("hello", source).unwrap()
		);
		// The file name is the program name, so it must be a Python identifier.
		s.write_local("my-prog.py", b"print(1)\n");
		s.run(&["put", "my-prog.py", "/"])
			.code(2)
			.stderr(contains("ASCII identifier"))
			.stderr(contains("rename the file"));
		s.write_local("latin1.py", b"print('\xe9')\n");
		s.run(&["put", "latin1.py", "/"]).code(2).stderr(contains("not UTF-8"));
		// --as python for another extension.
		s.write_local("script.txt", b"x = 1\n");
		s.run(&["put", "--as", "python", "script.txt", "/"]).success();
		assert!(matches!(
			&contents(&s.calc_read("/script.tns").unwrap())[..],
			[PageContent::Python { name, .. }] if name == "script.py"
		));
		// Refused files were not sent.
		assert!(!s.calc_exists("/my-prog.tns") && !s.calc_exists("/latin1.tns"));
	}
}

#[test]
fn put_python_modules() {
	for model in MODELS {
		let s = Sim::populated(model);
		s.write_local("mylib.py", b"def twice(x):\n    return 2 * x\n");
		s.run(&["put", "--module", "mylib.py", "/PyLib"])
			.success()
			.stderr(contains("created /PyLib"))
			.stderr(contains("(as a Python module)"));
		assert_eq!(
			s.calc_read("/PyLib/mylib.tns").unwrap(),
			nspire_tns::python_module("mylib", "def twice(x):\n    return 2 * x\n").unwrap()
		);
		// Elsewhere it is sent, with a warning.
		s.run(&["put", "--module", "mylib.py", "/"])
			.success()
			.stderr(contains("Python imports modules only from /PyLib"));
		s.run(&["put", "--module", "-f", "mylib.py", "/PyLib"]).success();
	}
}

#[test]
fn put_notes_and_lua_on_request() {
	for model in MODELS {
		let s = Sim::populated(model);
		s.write_local("Shopping list.txt", "Milk\nBread & <butter>\n".as_bytes());
		s.run(&["put", "Shopping list.txt", "/"])
			.code(2)
			.stderr(contains("--as notes"));
		s.run(&["put", "--as", "notes", "Shopping list.txt", "/"]).success();
		match &contents(&s.calc_read("/Shopping list.tns").unwrap())[..] {
			[PageContent::Notes(t)] => assert_eq!(t.plain_text(), "Shopping list\nMilk\nBread & <butter>"),
			other => panic!("{other:?}"),
		}
		s.write_local("clock.lua", b"function on.paint(gc) gc:drawString('hi', 0, 0) end\n");
		s.run(&["put", "clock.lua", "/"]).code(2).stderr(contains("--as lua"));
		s.run(&["put", "--as", "lua", "clock.lua", "/"]).success();
		assert!(matches!(
			&contents(&s.calc_read("/clock.tns").unwrap())[..],
			[PageContent::Lua { source, .. }] if source.contains("drawString('hi'")
		));
		// Unknown extensions are refused, or sent as they are with --as tns.
		s.write_local("data.bin", &notes_doc());
		s.run(&["put", "data.bin", "/"])
			.code(2)
			.stderr(contains("only .tns documents"));
		s.run(&["put", "--as", "tns", "data.bin", "/"]).success();
		assert_eq!(s.calc_read("/data.tns").unwrap(), notes_doc());
	}
}

#[test]
fn put_failures() {
	for model in MODELS {
		let s = Sim::populated(model);
		s.write_local("doc.tns", &big());
		let a = s.faulty("storage-full", &["--json", "put", "doc.tns", "/"]).code(8);
		assert_eq!(json_error(&a)["kind"], "storage_full");
		assert!(!s.calc_exists("/doc.tns"));
		s.faulty("unplug-upload", &["put", "doc.tns", "/"])
			.code(9)
			.stderr(contains("disconnected"));
		assert!(!s.calc_exists("/doc.tns"));
		// The transfer dialog is closed after a successful upload.
		s.run(&["put", "doc.tns", "/"]).success();
		assert!(s.log().trim_end().contains("dialog none"), "{}", s.log());
		assert!(!s.log().contains("dialog Document"), "{}", s.log());
	}
}

#[test]
fn rm() {
	for model in MODELS {
		let s = Sim::populated(model);
		s.run(&["rm", "/a.tns"]).success().stderr(contains("deleted /a.tns"));
		assert!(!s.calc_exists("/a.tns"));
		s.run(&["rm", "/b.tns", "/missing.tns"]).code(6);
		assert!(s.calc_exists("/b.tns"), "checked before deleting");
		s.run(&["rm", "/School"])
			.code(1)
			.stderr(contains("/School is a folder"))
			.stderr(contains("rm -r"));
		s.run(&["rm", "/"]).code(2).stderr(contains("root folder"));
		s.run(&["rm", "-r", "/"]).code(2);
		let v = s.json(&["rm", "-r", "/School", "/*.tns"]);
		assert_eq!(
			v["deleted"],
			serde_json::json!([
				"/School/notes.tns",
				"/School/Math/algebra.tns",
				"/School/Math",
				"/School",
				"/b.tns"
			])
		);
		assert_eq!(s.calc_tree(), ["/Empty/"]);
		s.run(&["rm", "/*.tns"]).code(6).stderr(contains("no match"));
	}
}

#[test]
fn mkdir_and_rmdir() {
	for model in MODELS {
		let s = Sim::populated(model);
		s.run(&["mkdir", "/New", "Other"]).success();
		assert!(s.calc_is_dir("/New") && s.calc_is_dir("/Other"));
		s.run(&["mkdir", "/New"])
			.code(7)
			.stderr(contains("already exists: /New"))
			.stderr(contains("mkdir -p"));
		s.run(&["mkdir", "/"]).code(7);
		let v = s.json(&["mkdir", "-p", "/X/Y/Z", "/School/Math", "/"]);
		assert_eq!(v["created"], serde_json::json!(["/X", "/X/Y", "/X/Y/Z"]));
		assert!(s.calc_is_dir("/X/Y/Z"));
		s.run(&["mkdir", "/Missing/Sub"]).code(6);
		s.run(&["mkdir", "/a.tns/Sub"]).code(1);
		s.run(&["mkdir", "-p", "/a.tns/Sub"])
			.code(1)
			.stderr(contains("/a.tns is a document"));
		s.run(&["rmdir", "/Empty", "/X/Y/Z"]).success();
		assert!(!s.calc_exists("/Empty") && !s.calc_exists("/X/Y/Z"));
		s.run(&["rmdir", "/School"])
			.code(1)
			.stderr(contains("directory not empty: /School"))
			.stderr(contains("rm -r"));
		s.run(&["rmdir", "/a.tns"]).code(1);
		s.run(&["rmdir", "/missing"]).code(6);
		s.run(&["rmdir", "/"]).code(2);
		assert!(s.calc_exists("/a.tns") && s.calc_is_dir("/School"));
	}
}

#[test]
fn mv() {
	for model in MODELS {
		let s = Sim::populated(model);
		s.run(&["mv", "/a.tns", "/c.tns"])
			.success()
			.stderr(contains("moved /a.tns -> /c.tns"));
		assert_eq!(s.calc_read("/c.tns").unwrap(), b"document a");
		s.run(&["mv", "c.tns", "School"]).success();
		assert!(s.calc_exists("/School/c.tns"));
		// Onto an existing document only with --force.
		s.run(&["mv", "/b.tns", "/School/c.tns"])
			.code(7)
			.stderr(contains("--force"));
		assert!(s.calc_exists("/b.tns"));
		s.run(&["mv", "-f", "/b.tns", "/School/c.tns"]).success();
		assert_eq!(s.calc_read("/School/c.tns").unwrap(), big());
		// Several into a folder; folders too.
		let v = s.json(&["mv", "/School/*.tns", "/School/Math", "/Empty"]);
		assert_eq!(v["moved"].as_array().unwrap().len(), 3);
		assert_eq!(
			s.calc_tree(),
			[
				"/Empty/",
				"/Empty/Math/",
				"/Empty/Math/algebra.tns",
				"/Empty/c.tns",
				"/Empty/notes.tns",
				"/School/"
			]
		);
		s.run(&["mv", "/Empty", "/Archive"]).success();
		assert!(s.calc_is_dir("/Archive/Math"));
		// Mistakes.
		s.run(&["mv", "/Archive", "/Archive/Math"])
			.code(2)
			.stderr(contains("into itself"));
		s.run(&["mv", "/Archive/c.tns", "/Archive"])
			.code(2)
			.stderr(contains("are the same"));
		s.run(&["mv", "/Archive/c.tns", "/Archive/notes.tns", "/Nowhere"])
			.code(6)
			.stderr(contains("several sources need an existing folder"));
		s.run(&["mv", "/missing.tns", "/x.tns"]).code(6);
		s.run(&["mv", "-f", "/Archive", "/Archive2/../Archive/c.tns"])
			.code(2)
			.stderr(contains("into itself"));
		s.run(&["mv", "-f", "/Archive/Math", "/Archive/c.tns"])
			.code(1)
			.stderr(contains("with a folder"));
		s.run(&["mv", "/Archive/c.tns", "/bad|name.tns"]).code(2);
		assert!(s.calc_exists("/Archive/c.tns"));
	}
}

#[test]
fn mv_treats_case_variants_as_the_same_entry() {
	for model in MODELS {
		let s = Sim::populated(model);
		// A new case of the name renames the entry (with or without --force) and never deletes it.
		s.run(&["mv", "-f", "/a.tns", "/A.tns"]).success();
		assert_eq!(s.calc_read("/A.tns").unwrap(), b"document a");
		assert!(!s.calc_tree().contains(&"/a.tns".to_owned()), "{:?}", s.calc_tree());
		s.run(&["mv", "/A.tns", "/a.tns"]).success();
		assert_eq!(s.calc_read("/a.tns").unwrap(), b"document a");
		s.run(&["mv", "/School", "/SCHOOL"]).success();
		assert_eq!(s.calc_read("/SCHOOL/notes.tns").unwrap(), notes_doc());
		assert!(!paths_below(&s.calc_dir()).iter().any(|p| p.contains("recase")));
		// The same name in another case of its folder is the same entry.
		s.run(&["mv", "/school/notes.tns", "/School"])
			.code(2)
			.stderr(contains("are the same"));
		s.run(&["cp", "-f", "/a.tns", "/A.tns"])
			.code(2)
			.stderr(contains("are the same"));
		s.run(&["mv", "/SCHOOL", "/school/Math"])
			.code(2)
			.stderr(contains("into itself"));
		s.run(&["mv", "/a.tns", "/A.tns", "/Empty"]).success();
		assert_eq!(s.calc_read("/Empty/a.tns").unwrap(), b"document a");
		// Replacing a case variant writes over the calculator's own name.
		s.write_local("Notes.tns", &notes_doc());
		s.run(&["put", "-f", "Notes.tns", "/SCHOOL"]).success();
		s.run(&["cp", "-f", "/Empty/a.tns", "/SCHOOL/NOTES.tns"]).success();
		assert_eq!(s.calc_read("/SCHOOL/notes.tns").unwrap(), b"document a");
		s.run(&["mv", "-f", "/b.tns", "/school/Notes.tns"]).success();
		assert_eq!(s.calc_read("/SCHOOL/notes.tns").unwrap(), big());
		assert!(!s.calc_exists("/b.tns"));
	}
}

#[test]
fn mv_force_never_loses_the_target_to_a_refused_request() {
	for model in MODELS {
		let s = Sim::populated(model);
		// Each path is short enough, the rename request carrying both is not.
		let src = format!("/{}.tns", "s".repeat(116));
		let dst = format!("/{}.tns", "t".repeat(116));
		s.calc_write(&src, b"source");
		s.calc_write(&dst, b"target");
		s.run(&["mv", "-f", &src, &dst])
			.code(2)
			.stderr(contains("exceeds the safe limit"));
		assert_eq!(s.calc_read(&src).unwrap(), b"source");
		assert_eq!(s.calc_read(&dst).unwrap(), b"target");
		// A replace that fits copies over the target, then deletes the source.
		s.run(&["mv", "-f", "/a.tns", "/b.tns"]).success();
		assert_eq!(s.calc_read("/b.tns").unwrap(), b"document a");
		assert!(!s.calc_exists("/a.tns"));
		s.calc_write("/big.tns", &big());
		s.faulty("storage-full", &["mv", "-f", "/big.tns", "/School/notes.tns"])
			.code(8);
		assert_eq!(s.calc_read("/big.tns").unwrap(), big());
		assert_eq!(s.calc_read("/School/notes.tns").unwrap(), notes_doc());
	}
}

#[test]
fn cp() {
	for model in MODELS {
		let s = Sim::populated(model);
		s.run(&["cp", "/a.tns", "/c.tns"])
			.success()
			.stderr(contains("copied /a.tns -> /c.tns"));
		assert_eq!(s.calc_read("/c.tns").unwrap(), b"document a");
		assert!(s.calc_exists("/a.tns"));
		s.run(&["cp", "/a.tns", "/b.tns", "/Empty"]).success();
		assert_eq!(s.calc_read("/Empty/b.tns").unwrap(), big());
		s.run(&["cp", "/b.tns", "/c.tns"])
			.code(7)
			.stderr(contains("already exists: /c.tns"))
			.stderr(contains("--force"));
		assert_eq!(s.calc_read("/c.tns").unwrap(), b"document a");
		let v = s.json(&["cp", "--force", "/b.tns", "/c.tns"]);
		assert_eq!(v["copied"][0]["to"], "/c.tns");
		assert_eq!(s.calc_read("/c.tns").unwrap(), big());
		s.run(&["cp", "/School", "/Copy"])
			.code(1)
			.stderr(contains("cp copies documents"));
		s.run(&["cp", "/a.tns", "/a.tns"]).code(2);
		s.run(&["cp", "/missing.tns", "/x.tns"]).code(6);
		s.run(&["cp", "/a.tns", "/b.tns", "/c.tns"])
			.code(1)
			.stderr(contains("not a folder"));
		s.faulty("storage-full", &["cp", "/a.tns", "/d.tns"]).code(8);
		assert!(!s.calc_exists("/d.tns"));
		s.run(&["cp", "/a.tns", "/Nowhere/a.tns"]).code(6);
	}
}

#[test]
fn quiet_transfers_print_nothing() {
	let s = Sim::populated("cx2tcas");
	s.run(&["-q", "get", "/a.tns", "."])
		.success()
		.stdout("")
		.stderr(predicate::str::is_empty());
}
