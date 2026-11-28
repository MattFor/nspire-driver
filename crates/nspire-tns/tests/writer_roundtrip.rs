//! Writer output read back through the public API.

use nspire_tns::{Document, Error, PageContent, PageKind, RunStyle, lua_script, notes, python_module, python_program};

fn only_pane(doc: &Document) -> &PageContent {
	assert_eq!(doc.problems.len(), 1);
	assert_eq!(doc.problems[0].pages.len(), 1);
	assert_eq!(doc.problems[0].pages[0].panes.len(), 1);
	&doc.problems[0].pages[0].panes[0].content
}

fn python_source(tns: &[u8]) -> (String, String) {
	let doc = Document::read(tns).expect("readable");
	assert!(doc.warnings.is_empty(), "{:?}", doc.warnings);
	assert_eq!(doc.version.as_deref(), Some("0500"));
	// Without the page size, Run in the handheld's Python editor hangs (spec section 8.7).
	assert_eq!(doc.page_size, Some((320, 217)));
	assert_eq!(doc.problems[0].pages[0].kind(), &PageKind::PythonEditor);
	match only_pane(&doc) {
		PageContent::Python {
			name,
			source: Some(source),
			dirty: false,
		} => (name.clone(), source.clone()),
		other => panic!("{other:?}"),
	}
}

fn notes_text(tns: &[u8]) -> nspire_tns::RichText {
	let doc = Document::read(tns).expect("readable");
	assert!(doc.warnings.is_empty(), "{:?}", doc.warnings);
	match only_pane(&doc) {
		PageContent::Notes(t) => t.clone(),
		other => panic!("{other:?}"),
	}
}

fn lua_source(tns: &[u8]) -> String {
	let doc = Document::read(tns).expect("readable");
	assert!(doc.warnings.is_empty(), "{:?}", doc.warnings);
	match only_pane(&doc) {
		PageContent::Lua {
			source,
			title: None,
			api_level: None,
		} => source.clone(),
		other => panic!("{other:?}"),
	}
}

/// About 200 KB of varied source text.
fn large_source() -> String {
	(0..5000)
		.map(|i| format!("print({i}, 'zażółć ∑ {}')  # line {i}\n", i * 31 % 97))
		.collect()
}

#[test]
fn python_round_trips() {
	let cases = [
		"print('hi')\n".to_owned(),
		String::new(),
		"s = 'Zażółć gęślą jaźń ∑∫ π ≤ 😀'\nprint(s)\n".to_owned(),
		format!("x = '{}'\n", "a".repeat(100_000)),
		"tab\tand \"quotes\" and <xml> & ]]> stay\n".to_owned(),
		large_source(),
	];
	for src in &cases {
		let (name, back) = python_source(&python_program("prog", src).unwrap());
		assert_eq!(name, "prog.py");
		assert_eq!(&back, src);
	}
	assert!(large_source().len() > 200_000);
}

#[test]
fn python_normalises_line_endings_and_bom() {
	let (_, back) = python_source(&python_program("p.py", "\u{feff}a = 1\r\nb = 2\rc = 3\n").unwrap());
	assert_eq!(back, "a = 1\nb = 2\nc = 3\n");
}

#[test]
fn python_module_is_a_program_document() {
	let module = python_module("mymod", "def f():\n    return 1\n").unwrap();
	assert_eq!(module, python_program("mymod", "def f():\n    return 1\n").unwrap());
	assert_eq!(python_source(&module).0, "mymod.py");
	assert!(matches!(python_module("my-mod", ""), Err(Error::InvalidInput(_))));
}

#[test]
fn python_attachment_is_exposed() {
	let doc = Document::read(&python_program("a", "pass\n").unwrap()).unwrap();
	assert_eq!(doc.attachments.len(), 1);
	assert_eq!(doc.attachment("a.py").unwrap().data, b"pass\n");
}

#[test]
fn notes_round_trip() {
	let text = "First line with <, & and \"quotes\" > end\n\nPolish: zażółć gęślą jaźń. Math: ∑ π √ ≤ 😀\n  indented  twice \n\ttab";
	let t = notes_text(&notes("My title", text).unwrap());
	let paras: Vec<String> = t.paragraphs.iter().map(|p| p.text()).collect();
	assert_eq!(paras[0], "My title");
	assert!(t.paragraphs[0].runs.iter().all(|r| r.style == RunStyle::Title));
	assert!(t.paragraphs[1].runs.iter().all(|r| r.style == RunStyle::Normal));
	assert_eq!(paras[1..].join("\n"), text);
}

#[test]
fn notes_edge_cases() {
	// No title, a trailing newline is not an extra paragraph, CRLF is a line break.
	assert_eq!(notes_text(&notes("", "a\r\nb\n").unwrap()).plain_text(), "a\nb");
	// Nothing at all is one empty paragraph.
	let empty = notes_text(&notes("", "").unwrap());
	assert_eq!(empty.paragraphs.len(), 1);
	assert_eq!(empty.plain_text(), "");
	// Blank lines survive.
	assert_eq!(notes_text(&notes("", "\n\n\nx").unwrap()).plain_text(), "\n\n\nx");
	let long = "word ".repeat(20_000);
	assert_eq!(notes_text(&notes("", &long).unwrap()).plain_text(), long);
	let large = large_source();
	assert_eq!(
		notes_text(&notes("t", &large).unwrap()).plain_text(),
		format!("t\n{}", large.trim_end_matches('\n'))
	);
	assert!(matches!(notes("", "bell\u{7}"), Err(Error::InvalidInput(_))));
}

#[test]
fn lua_round_trips() {
	let cases = [
		"function on.paint(gc) gc:drawString(\"]]>\", 10, 10) end".to_owned(),
		"s = \"]]>]]>\" .. 'a]]b' .. ']]]>' -- zażółć ∑".to_owned(),
		String::new(),
		"x = [[\n<xml> & \"q\"\n]]".to_owned(),
		large_source().replace("print", "print2"),
	];
	for src in &cases {
		assert_eq!(&lua_source(&lua_script(src).unwrap()), src);
	}
	assert_eq!(lua_source(&lua_script("a\r\nb").unwrap()), "a\nb");
}

#[test]
fn writers_are_deterministic() {
	assert_eq!(python_program("p", "x").unwrap(), python_program("p", "x").unwrap());
	assert_eq!(notes("t", "x").unwrap(), notes("t", "x").unwrap());
	assert_eq!(lua_script("x").unwrap(), lua_script("x").unwrap());
	assert_ne!(python_program("p", "x").unwrap(), python_program("p", "y").unwrap());
}
