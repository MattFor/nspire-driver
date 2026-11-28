//! backup and restore.

use std::fs;

use predicates::str::contains;
use serde_json::Value;

use crate::common::*;

fn manifest(s: &Sim, dir: &str) -> Value {
	serde_json::from_slice(&fs::read(s.local(dir).join("manifest.json")).expect("manifest")).expect("manifest JSON")
}

/// The manifest without the times of the run.
fn stable(mut m: Value) -> Value {
	m["started"] = 0.into();
	m["created_by"] = "nspire".into();
	if !m["finished"].is_null() {
		m["finished"] = 0.into();
	}
	m
}

#[test]
fn backup_and_restore_round_trip() {
	for (from, to) in [("cx2tcas", "cx"), ("cx", "cx2tcas")] {
		let a = Sim::populated(from);
		let v = a.json(&["backup", "bk"]);
		snapshot("backup", &v);
		let m = manifest(&a, "bk");
		assert_eq!(m["complete"], true);
		snapshot(&format!("manifest-{from}"), &stable(m));
		let docs = a.local("bk/documents");
		assert_eq!(paths_below(&docs), a.calc_tree());
		assert_eq!(fs::read(docs.join("b.tns")).unwrap(), big());

		// Restore onto another (empty) model.
		let b = Sim::new(to);
		let bk = a.local("bk");
		let bk = bk.to_str().unwrap();
		let v = b.json(&["restore", bk]);
		assert_eq!(v["documents"], 4);
		assert_eq!(v["folders_created"], 3);
		assert_eq!(b.calc_tree(), a.calc_tree());
		assert_eq!(b.calc_read("/School/notes.tns"), a.calc_read("/School/notes.tns"));
		assert!(!b.log().contains("dialog Document"), "{}", b.log());

		// Again: everything exists, nothing is sent without --force.
		b.calc_write("/a.tns", b"changed on the calculator");
		b.run(&["restore", bk])
			.code(7)
			.stderr(contains(
				"4 documents from the backup are already on the calculator (/a.tns, /b.tns, /School/Math/algebra.tns, ...)",
			))
			.stderr(contains("nothing was sent"));
		assert_eq!(b.calc_read("/a.tns").unwrap(), b"changed on the calculator");
		let v = b.json(&["restore", "--force", bk]);
		assert_eq!(v["replaced"], 4);
		assert_eq!(b.calc_read("/a.tns").unwrap(), b"document a");
	}
}

#[test]
fn backup_folder_rules() {
	let s = Sim::populated("cx2tcas");
	// Default name.
	s.run(&["backup"])
		.success()
		.stderr(contains("backed up 4 documents and 3 folders"));
	let made: Vec<String> = fs::read_dir(s.work())
		.unwrap()
		.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
		.collect();
	assert_eq!(made.len(), 1);
	assert!(made[0].starts_with("nspire-backup-2"), "{made:?}");
	// A folder that is not a backup.
	s.write_local("taken/file.txt", b"mine");
	s.run(&["backup", "taken"])
		.code(7)
		.stderr(contains("exists and is not an nspire backup"));
	assert_eq!(paths_below(&s.local("taken")), ["/file.txt"]);
	// An empty existing folder is fine.
	fs::create_dir(s.local("empty")).unwrap();
	s.run(&["backup", "empty"]).success();
	// A backup of another calculator.
	let other = Sim::populated("cx");
	other
		.run(&["backup", s.local("empty").to_str().unwrap()])
		.code(7)
		.stderr(contains("another calculator"));
	// Running it again on a finished backup refreshes all of it: a change that keeps the size is not missed.
	s.calc_write("/new.tns", b"new");
	s.calc_write("/School/Math/algebra.tns", b"ALGEBRA");
	s.calc_write("/a.tns", b"document a, longer now");
	let v = s.json(&["backup", "empty"]);
	assert_eq!((v["downloaded"].as_u64(), v["skipped"].as_u64()), (Some(5), Some(0)));
	assert_eq!(
		fs::read(s.local("empty/documents/School/Math/algebra.tns")).unwrap(),
		b"ALGEBRA"
	);
	assert!(!s.local("empty/progress.jsonl").exists());
	assert_eq!(
		fs::read(s.local("empty/documents/a.tns")).unwrap(),
		b"document a, longer now"
	);
}

#[test]
fn interrupted_backup_resumes() {
	for model in MODELS {
		let s = Sim::populated(model);
		// /a.tns comes through, the link drops inside /b.tns.
		let a = s.faulty("unplug-after=60000", &["backup", "bk"]).code(9);
		let err = stderr(&a);
		assert!(
			err.contains("run the same command again to resume it: nspire backup bk"),
			"{err}"
		);
		let m = manifest(&s, "bk");
		assert_eq!(m["complete"], false);
		assert!(m["finished"].is_null());
		assert_eq!(
			paths_below(&s.local("bk/documents")),
			["/Empty/", "/School/", "/School/Math/", "/a.tns"]
		);
		let journal = fs::read_to_string(s.local("bk/progress.jsonl")).unwrap();
		assert!(journal.contains("\"path\":\"/a.tns\""), "{journal}");
		// An unfinished backup cannot be restored.
		Sim::new(model)
			.run(&["restore", s.local("bk").to_str().unwrap()])
			.code(1)
			.stderr(contains("unfinished backup"))
			.stderr(contains("nspire backup"));
		let v = s.json(&["backup", "bk"]);
		assert_eq!((v["downloaded"].as_u64(), v["skipped"].as_u64()), (Some(3), Some(1)));
		assert_eq!(manifest(&s, "bk")["complete"], true);
		assert_eq!(paths_below(&s.local("bk/documents")), s.calc_tree());
		assert!(!paths_below(&s.local("bk")).iter().any(|p| p.contains("partial")));
		assert!(
			!s.local("bk/progress.jsonl").exists(),
			"the journal goes when the backup finishes"
		);

		// A document that changed between the interrupted run and the resume is downloaded again.
		let s = Sim::populated(model);
		s.faulty("unplug-after=60000", &["backup", "bk"]).code(9);
		s.calc_write("/a.tns", b"document a, changed");
		let v = s.json(&["backup", "bk"]);
		assert_eq!((v["downloaded"].as_u64(), v["skipped"].as_u64()), (Some(4), Some(0)));
		assert_eq!(fs::read(s.local("bk/documents/a.tns")).unwrap(), b"document a, changed");
	}
}

#[test]
fn refreshing_a_complete_backup_downloads_everything_again() {
	let s = Sim::new("cx2tcas");
	s.calc_write("/grade.tns", b"grade=A");
	s.json(&["backup", "bk"]);
	// Same size, new content: a size check alone would keep the old one (the CX II's clock gives no mtime).
	s.calc_write("/grade.tns", b"grade=F");
	let v = s.json(&["backup", "bk"]);
	assert_eq!((v["downloaded"].as_u64(), v["skipped"].as_u64()), (Some(1), Some(0)));
	assert_eq!(fs::read(s.local("bk/documents/grade.tns")).unwrap(), b"grade=F");
}

#[test]
fn restore_checks_the_backup_first() {
	let s = Sim::populated("cx2tcas");
	s.run(&["backup", "bk"]).success();
	let bk = s.local("bk");
	let target = Sim::new("cx2tcas");
	let restore = |args: &[&str]| {
		let mut all = vec!["restore", bk.to_str().unwrap()];
		all.extend(args);
		target.run(&all)
	};
	// Missing folder or manifest.
	target
		.run(&["restore", "/nonexistent-backup"])
		.code(6)
		.stderr(contains("not a backup made by nspire backup"));
	// A document changed after the backup.
	fs::write(bk.join("documents/a.tns"), b"edited").unwrap();
	restore(&[]).code(1).stderr(contains("changed since the backup"));
	fs::write(bk.join("documents/a.tns"), b"document a").unwrap();
	fs::remove_file(bk.join("documents/b.tns")).unwrap();
	restore(&[]).code(6);
	fs::write(bk.join("documents/b.tns"), big()).unwrap();
	// Paths that would leave the backup folder, foreign formats.
	let good = fs::read_to_string(bk.join("manifest.json")).unwrap();
	let mut m: Value = serde_json::from_str(&good).unwrap();
	m["files"][0]["path"] = "/../../etc/passwd.tns".into();
	fs::write(bk.join("manifest.json"), m.to_string()).unwrap();
	restore(&[]).code(1).stderr(contains("unsafe path"));
	let mut m: Value = serde_json::from_str(&good).unwrap();
	m["version"] = 99.into();
	fs::write(bk.join("manifest.json"), m.to_string()).unwrap();
	restore(&[]).code(1).stderr(contains("version 99 is not supported"));
	fs::write(bk.join("manifest.json"), "{not json").unwrap();
	restore(&[]).code(1).stderr(contains("manifest.json"));
	fs::write(bk.join("manifest.json"), &good).unwrap();
	// Not enough room: refused before anything is sent.
	target
		.faulty("storage-full", &["restore", bk.to_str().unwrap()])
		.code(8)
		.stderr(contains("nothing was sent"));
	assert!(target.calc_tree().is_empty(), "{:?}", target.calc_tree());
	// A folder in the backup where the calculator has a document.
	target.calc_write("/School", b"a document called School");
	restore(&[])
		.code(1)
		.stderr(contains("/School is a document on the calculator"));
	fs::remove_file(target.calc_dir().join("School")).unwrap();
	restore(&[]).success();
	assert_eq!(target.calc_tree(), s.calc_tree());
}

#[test]
fn restore_ignores_case_like_the_calculator() {
	let s = Sim::populated("cx2tcas");
	s.run(&["backup", "bk"]).success();
	let bk = s.local("bk");
	let bk = bk.to_str().unwrap();
	let t = Sim::new("cx2tcas");
	t.calc_write("/school/NOTES.tns", b"older notes");
	t.run(&["restore", bk]).code(7).stderr(contains(
		"1 document from the backup is already on the calculator (/School/notes.tns)",
	));
	assert_eq!(t.calc_read("/school/NOTES.tns").unwrap(), b"older notes");
	// --force replaces it and reuses the folder instead of failing to create /School.
	t.run(&["restore", "--force", bk]).success();
	assert_eq!(t.calc_read("/school/NOTES.tns").unwrap(), notes_doc());
	assert!(
		!t.calc_tree().iter().any(|p| p.starts_with("/School")),
		"{:?}",
		t.calc_tree()
	);
}

#[test]
fn restore_never_ends_press_to_test_implicitly() {
	let s = Sim::populated("cx2tcas");
	s.calc_write("/Exit Test Mode.tns", &notes_doc());
	s.calc_write("/themes.csv", b"a,b\n");
	s.run(&["backup", "bk"]).success();
	assert!(
		s.local("bk/documents/Exit Test Mode.tns").is_file(),
		"the backup keeps everything"
	);
	let t = Sim::new("cx2tcas");
	t.run(&["restore", s.local("bk").to_str().unwrap()])
		.success()
		.stderr(contains(
			"skipped /Exit Test Mode.tns: copying it to a calculator ends Press-to-Test",
		))
		.stderr(contains("skipped /themes.csv: calculators accept only .tns documents"));
	assert!(!t.calc_exists("/Exit Test Mode.tns"));
	assert!(!t.calc_exists("/themes.csv"));
	assert!(t.calc_exists("/School/notes.tns"));
}
