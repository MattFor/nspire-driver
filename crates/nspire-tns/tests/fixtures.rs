//! Committed fixtures, all made by this crate's writers: the writers must keep producing exactly these bytes,
//! and the reader must keep decoding them. `NSPIRE_TNS_BLESS=1 cargo test` rewrites them after an intended
//! change.

use std::path::PathBuf;

use nspire_tns::{Document, PageContent};

/// (file name, bytes); also the documents of the hardware check.
fn fixtures() -> Vec<(&'static str, Vec<u8>)> {
	let module = "def greet(who):\n    return 'Hello, ' + who + '!'\n";
	vec![
		(
			"ntt_hello.tns",
			nspire_tns::python_program(
				"ntt_hello",
				"print('Hello from nspire-tns')\nfor i in range(3):\n    print(i, i * i)\n",
			),
		),
		(
			"ntt_unicode.tns",
			nspire_tns::python_program(
				"ntt_unicode",
				"# Zażółć gęślą jaźń\ns = 'zażółć ∑ π ≤'\nprint(s)\nprint(len(s))\n",
			),
		),
		("ntt_mod.tns", nspire_tns::python_module("ntt_mod", module)),
		(
			"ntt_usemod.tns",
			nspire_tns::python_program("ntt_usemod", "import ntt_mod\nprint(ntt_mod.greet('calc'))\n"),
		),
		(
			"ntt_notes.tns",
			nspire_tns::notes(
				"nspire-tns test",
				"First paragraph with <, & and \"quotes\".\n\nPolish: zażółć gęślą jaźń. Math: ∑ π √ ≤\nThis line is long on \
				 purpose, so that the handheld has to wrap it over several screen lines when it lays out the page.",
			),
		),
		(
			"ntt_lua.tns",
			nspire_tns::lua_script(
				"function on.paint(gc)\n  gc:drawString(\"nspire-tns ]]> zażółć\", 10, 20)\n  gc:drawString(\"Lua OK\", 10, \
				 50)\nend\n",
			),
		),
	]
	.into_iter()
	.map(|(name, bytes)| (name, bytes.expect(name)))
	.collect()
}

fn dir() -> PathBuf {
	PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

#[test]
fn writers_still_produce_the_fixtures() {
	let bless = std::env::var_os("NSPIRE_TNS_BLESS").is_some();
	for (name, bytes) in fixtures() {
		let path = dir().join(name);
		if bless {
			std::fs::create_dir_all(dir()).unwrap();
			std::fs::write(&path, &bytes).unwrap();
		}
		let stored = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
		assert!(
			stored == bytes,
			"{name} changed; rerun with NSPIRE_TNS_BLESS=1 if intended"
		);
	}
}

#[test]
fn fixtures_decode() {
	let read = |name: &str| Document::read(&std::fs::read(dir().join(name)).unwrap()).unwrap();
	let content = |doc: &Document| doc.problems[0].pages[0].panes[0].content.clone();
	match content(&read("ntt_unicode.tns")) {
		PageContent::Python {
			name, source: Some(s), ..
		} => {
			assert_eq!(name, "ntt_unicode.py");
			assert!(s.contains("zażółć ∑ π ≤"));
		}
		other => panic!("{other:?}"),
	}
	match content(&read("ntt_notes.tns")) {
		PageContent::Notes(t) => {
			let text = t.plain_text();
			assert!(text.starts_with("nspire-tns test\nFirst paragraph with <, & and \"quotes\".\n\nPolish"));
		}
		other => panic!("{other:?}"),
	}
	match content(&read("ntt_lua.tns")) {
		PageContent::Lua { source, .. } => assert!(source.contains("\"nspire-tns ]]> zażółć\"")),
		other => panic!("{other:?}"),
	}
	for (name, _) in fixtures() {
		let doc = read(name);
		assert!(doc.warnings.is_empty(), "{name}");
		// Regression: without cardIntendedData, Run in the Python editor hangs the handheld.
		assert_eq!(doc.page_size, Some((320, 217)), "{name}");
	}
}
