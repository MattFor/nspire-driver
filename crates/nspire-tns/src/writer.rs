//! Writing new documents (spec section 8). Output is deterministic: same input, same bytes.

use crate::Error;
use crate::container::{self, Entry, METHOD_DEFLATE, METHOD_TI};
use crate::crypto::{EntryKeys, HEADER_LEN, LUNA_HEADER, LUNA_KEYS, apply_keystream};
use crate::tixc::DECLARATION;

/// Document format version for Python, Notes and Lua documents (spec section 2.4).
const VERSION: &[u8; 4] = b"0500";
/// Python file stems are Python identifiers of at most 237 characters (spec section 7.3).
const MAX_PY_NAME: usize = 237;

/// Luna's Document.xml with `lastview` 1 and TI's handheld page size (spec section 8.2). Without
/// `cardIntendedData`, Run in the Python editor hangs the handheld for hours (OS 6.4.0.74).
const DOCUMENT_BODY: &str = "<doc ver=\"1.0\"><settings><assessmentMode>0</assessmentMode><lastview>1</lastview>\
	<readOnlyMode>0</readOnlyMode><lang>en</lang><dfmt>0</dfmt><tfmt>0</tfmt><curr>0</curr><expf>1</expf><ddig>7</ddig>\
	<angf>1</angf><exapp>1</exapp><cplxf>1</cplxf><unit>1</unit><vectf>1</vectf><base>1</base><gg_ddig>4</gg_ddig>\
	<gg_graphang>1</gg_graphang><gg_geomang>2</gg_geomang><gg_axisendv>1</gg_axisendv>\
	<gg_tooltipfunman>0</gg_tooltipfunman><gg_autopoi>1</gg_autopoi><gg_calcmenu>0</gg_calcmenu>\
	<gg_hideplotlabels>0</gg_hideplotlabels></settings><cardIntendedData><cardIntendedWidth>320</cardIntendedWidth>\
	<cardIntendedHeight>217</cardIntendedHeight><cardIntendedDensity>125.000000</cardIntendedDensity>\
	</cardIntendedData><rights></rights><nps>1</nps><imgsize>0</imgsize></doc>";

/// A one-page document holding a Python program in the Python editor.
///
/// `name` is the program name with or without `.py` (an ASCII Python identifier, at most 237 characters);
/// it names the `.py` entry. Line endings are normalised to LF and a UTF-8 BOM is dropped.
///
/// # Errors
/// [`Error::InvalidInput`] if `name` is not a valid program name.
pub fn python_program(name: &str, source: &str) -> Result<Vec<u8>, Error> {
	let stem = name.strip_suffix(".py").unwrap_or(name);
	let valid_start = stem.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
	if !valid_start || stem.len() > MAX_PY_NAME || !stem.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
		return Err(Error::InvalidInput(format!(
			"Python program name {name:?} must be an ASCII identifier (letters, digits, _) of at most {MAX_PY_NAME} characters"
		)));
	}
	let file = format!("{stem}.py");
	let widget = format!(
		"<wdgt xmlns:py=\"urn:TI.PythonEditor\" type=\"TI.PythonEditor\" ver=\"1.0\"><py:data><py:name>{file}</py:name>\
		 <py:dirf>0</py:dirf></py:data><py:mFlags>1024</py:mFlags><py:value>10</py:value></wdgt>"
	);
	build(&widget, Some((&file, normalise(source).as_bytes())))
}

/// A Python module for the handheld's `/PyLib` folder: the same document as [`python_program`].
///
/// Save it as `/PyLib/<name>.tns` with the same `name` so `import name` finds it (spec section 8.3).
///
/// # Errors
/// [`Error::InvalidInput`] if `name` is not a valid module name.
pub fn python_module(name: &str, source: &str) -> Result<Vec<u8>, Error> {
	python_program(name, source)
}

/// A one-page Notes document: an optional title paragraph (title style), then one paragraph per line of `text`.
///
/// # Errors
/// [`Error::InvalidInput`] if the text holds characters XML cannot carry (control characters other than tab
/// and newline, U+FFFE, U+FFFF).
pub fn notes(title: &str, text: &str) -> Result<Vec<u8>, Error> {
	let title = normalise(title);
	let text = normalise(text);
	check_xml_chars(&title)?;
	check_xml_chars(&text)?;
	let mut tree = String::from("<r2dtotree><node name=\"1doc\">");
	let lines = |s: &str| {
		s.strip_suffix('\n')
			.unwrap_or(s)
			.split('\n')
			.map(str::to_owned)
			.collect::<Vec<_>>()
	};
	if !title.is_empty() {
		for line in lines(&title) {
			paragraph(&mut tree, &line, "1title");
		}
	}
	for line in lines(&text) {
		paragraph(&mut tree, &line, "1word");
	}
	tree.push_str("</node></r2dtotree>");
	let widget = format!(
		"<wdgt xmlns:np=\"urn:TI.Notepad\" type=\"TI.Notepad\" ver=\"2.0\"><np:mFlags>1024</np:mFlags>\
		 <np:value>3</np:value><np:fmtxt>{}</np:fmtxt></wdgt>",
		escape(&tree)
	);
	build(&widget, None)
}

/// A one-page Lua script document (Luna's minimal ScriptApp page, source in CDATA).
///
/// # Errors
/// [`Error::InvalidInput`] if the source holds characters XML cannot carry.
pub fn lua_script(source: &str) -> Result<Vec<u8>, Error> {
	let source = normalise(source);
	check_xml_chars(&source)?;
	let widget = format!(
		"<wdgt xmlns:sc=\"urn:TI.ScriptApp\" type=\"TI.ScriptApp\" ver=\"1.0\"><sc:mFlags>0</sc:mFlags>\
		 <sc:value>-1</sc:value><sc:script version=\"512\" id=\"0\"><![CDATA[{}]]></sc:script></wdgt>",
		source.replace("]]>", "]]]]><![CDATA[>")
	);
	build(&widget, None)
}

/// One `1para` with one `1rtline`; each word carries its trailing spaces (spec section 8.4).
fn paragraph(tree: &mut String, line: &str, leaf: &str) {
	tree.push_str("<node name=\"1para\"><node name=\"1rtline\">");
	if line.is_empty() {
		tree.push_str("<leaf name=\"1word\"/>");
	}
	let mut start = 0;
	let mut in_space = false;
	for (i, c) in line.char_indices() {
		if c == ' ' {
			in_space = true;
		} else if in_space {
			word(tree, &line[start..i], leaf);
			start = i;
			in_space = false;
		}
	}
	if start < line.len() {
		word(tree, &line[start..], leaf);
	}
	tree.push_str("</node></node>");
}

fn word(tree: &mut String, text: &str, leaf: &str) {
	tree.push_str(&format!("<leaf name=\"{leaf}\">{}</leaf>", escape(text)));
}

/// Builds the package: Document.xml, Problem1.xml with one card holding `widget`, then the attachment.
fn build(widget: &str, attachment: Option<(&str, &[u8])>) -> Result<Vec<u8>, Error> {
	let document = format!("{DECLARATION}{DOCUMENT_BODY}");
	let problem = format!(
		"{DECLARATION}<prob xmlns=\"urn:TI.Problem\" ver=\"1.0\" pbname=\"\"><sym></sym><card clay=\"0\" h1=\"10000\" \
		 h2=\"10000\" w1=\"10000\" w2=\"10000\"><isDummyCard>0</isDummyCard><flag>0</flag>{widget}</card></prob>"
	);
	let size = |n: usize| u32::try_from(n).map_err(|_| Error::InvalidInput("content exceeds 4 GiB".into()));
	let mut payloads = Vec::new();
	for (name, xml) in [("Document.xml", &document), ("Problem1.xml", &problem)] {
		payloads.push((
			name,
			METHOD_TI,
			xml_payload(xml, &LUNA_HEADER, &LUNA_KEYS)?,
			crc32fast::hash(xml.as_bytes()),
			size(xml.len())?,
		));
	}
	if let Some((name, data)) = attachment {
		let deflated = miniz_oxide::deflate::compress_to_vec(data, 6);
		payloads.push((name, METHOD_DEFLATE, deflated, crc32fast::hash(data), size(data.len())?));
	}
	let entries: Vec<Entry<'_>> = payloads
		.iter()
		.map(|(name, method, payload, crc, len)| Entry::new(name, *method, *crc, *len, payload))
		.collect();
	container::write(Some(VERSION), &entries)
}

/// TIXC-encode (checked by decoding), deflate, encrypt under `header`, whose keys are `keys` (spec section 8.1,
/// steps 2 to 4).
pub(crate) fn xml_payload(xml: &str, header: &[u8; HEADER_LEN], keys: &EntryKeys) -> Result<Vec<u8>, Error> {
	let stream = crate::tixc_encode(xml)?;
	let mut payload = header.to_vec();
	payload.extend_from_slice(&miniz_oxide::deflate::compress_to_vec(&stream, 6));
	apply_keystream(&mut payload[HEADER_LEN..], keys);
	Ok(payload)
}

/// LF line endings, no BOM.
fn normalise(text: &str) -> String {
	text.strip_prefix('\u{feff}')
		.unwrap_or(text)
		.replace("\r\n", "\n")
		.replace('\r', "\n")
}

fn check_xml_chars(text: &str) -> Result<(), Error> {
	match text
		.chars()
		.find(|&c| (c < ' ' && c != '\t' && c != '\n') || c == '\u{fffe}' || c == '\u{ffff}')
	{
		Some(c) => Err(Error::InvalidInput(format!(
			"character U+{:04X} cannot be stored in a document",
			u32::from(c)
		))),
		None => Ok(()),
	}
}

fn escape(text: &str) -> String {
	text.replace('&', "&amp;")
		.replace('<', "&lt;")
		.replace('>', "&gt;")
		.replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::container::parse;

	#[test]
	fn package_matches_spec_layout() {
		let doc = python_program("hello", "print('hi')\n").unwrap();
		assert!(doc.starts_with(b"*TIMLP0500\x14\x00\x00\x00\x0d\x00"));
		let archive = parse(&doc).unwrap();
		let names: Vec<_> = archive.entries.iter().map(|e| e.name.as_str()).collect();
		assert_eq!(names, ["Document.xml", "Problem1.xml", "hello.py"]);
		for e in &archive.entries[..2] {
			assert_eq!(e.method, METHOD_TI);
			assert_eq!(&e.payload[..40], &LUNA_HEADER);
		}
		let py = &archive.entries[2];
		assert_eq!(py.method, METHOD_DEFLATE);
		assert_eq!(py.crc, crc32fast::hash(b"print('hi')\n"));
		assert_eq!(py.uncompressed_size, 12);
	}

	#[test]
	fn crc_and_size_follow_ti_convention() {
		let doc = notes("", "x").unwrap();
		let archive = parse(&doc).unwrap();
		let e = &archive.entries[0];
		let xml = format!("{DECLARATION}{DOCUMENT_BODY}");
		assert_eq!(e.crc, crc32fast::hash(xml.as_bytes()));
		assert_eq!(e.uncompressed_size as usize, xml.len());
	}

	#[test]
	fn document_xml_is_the_spec_text() {
		// Spec section 8.2 prints it as one line: 801 bytes with the declaration.
		assert_eq!(DECLARATION.len() + DOCUMENT_BODY.len(), 801);
		assert!(DOCUMENT_BODY.contains("</settings><cardIntendedData><cardIntendedWidth>320</cardIntendedWidth>"));
	}

	#[test]
	fn notes_tree_matches_spec_example() {
		let mut tree = String::new();
		paragraph(&mut tree, "Hello world", "1word");
		assert_eq!(
			tree,
			"<node name=\"1para\"><node name=\"1rtline\"><leaf name=\"1word\">Hello </leaf><leaf name=\"1word\">world\
			 </leaf></node></node>"
		);
		let mut tree = String::new();
		paragraph(&mut tree, "  a  b ", "1word");
		assert!(tree.contains(">  </leaf><leaf name=\"1word\">a  </leaf><leaf name=\"1word\">b </leaf>"));
	}

	#[test]
	fn names_are_validated() {
		for bad in ["", ".py", "1abc", "a-b", "a b", "ąę", "a.b.py", &"x".repeat(238)] {
			assert!(
				matches!(python_program(bad, ""), Err(Error::InvalidInput(_))),
				"{bad:?}"
			);
		}
		for good in ["a", "_x", "hello.py", "Z9_", &"x".repeat(237)] {
			assert!(python_program(good, "").is_ok(), "{good:?}");
		}
	}

	#[test]
	fn control_characters_are_refused() {
		assert!(matches!(notes("", "a\u{1}b"), Err(Error::InvalidInput(_))));
		assert!(matches!(notes("\u{0}", ""), Err(Error::InvalidInput(_))));
		assert!(matches!(lua_script("\u{ffff}"), Err(Error::InvalidInput(_))));
		// Python sources are not XML: anything goes.
		assert!(python_program("p", "\u{0}\u{1}").is_ok());
	}
}
