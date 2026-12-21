//! Reader tests on synthetic documents, fuzzing at every layer, and the real-document corpus test.

use proptest::prelude::*;

use crate::container::{self, Entry, METHOD_DEFLATE, METHOD_STORED, METHOD_TI};
use crate::crypto::{EntryKeys, LUNA_HEADER, LUNA_KEYS, apply_keystream, seal_header};
use crate::model::*;
use crate::read::{MAX_ENTRY, crc_ok, decrypt_inflate, expand, take};
use crate::tixc::{self, DECLARATION};
use crate::{Error, lua_script, notes, python_program};

/// How method 13 headers are made: Luna's constant, or TI-style fresh keys per entry.
#[derive(Clone, Copy)]
pub(crate) enum Seal {
	Luna,
	Ti(u32),
}

pub(crate) struct Part {
	name: String,
	method: u16,
	payload: Vec<u8>,
	crc: u32,
	size: u32,
}

fn sealed(stream: &[u8], seal: Seal, index: u32) -> Vec<u8> {
	let keys = match seal {
		Seal::Luna => LUNA_KEYS,
		Seal::Ti(seed) => {
			let s = seed.wrapping_add(index.wrapping_mul(0x9e37_79b9));
			let mut key = [0u8; 24];
			for (i, k) in key.iter_mut().enumerate() {
				*k = (s >> (i % 4 * 8)) as u8 ^ (i as u8).wrapping_mul(37);
			}
			EntryKeys {
				key,
				seed: s,
				period: 0x400,
			}
		}
	};
	let header = match seal {
		Seal::Luna => LUNA_HEADER,
		Seal::Ti(_) => seal_header(&keys),
	};
	let mut payload = header.to_vec();
	payload.extend_from_slice(&miniz_oxide::deflate::compress_to_vec(stream, 6));
	apply_keystream(&mut payload[40..], &keys);
	payload
}

pub(crate) fn xml_part(name: &str, xml: &str, seal: Seal, index: u32) -> Part {
	let stream = tixc::encode(xml).unwrap();
	Part {
		name: name.into(),
		method: METHOD_TI,
		payload: sealed(&stream, seal, index),
		crc: crc32fast::hash(xml.as_bytes()),
		size: xml.len() as u32,
	}
}

pub(crate) fn data_part(name: &str, data: &[u8]) -> Part {
	Part {
		name: name.into(),
		method: METHOD_DEFLATE,
		payload: miniz_oxide::deflate::compress_to_vec(data, 6),
		crc: crc32fast::hash(data),
		size: data.len() as u32,
	}
}

pub(crate) fn package(parts: &[Part]) -> Vec<u8> {
	let entries: Vec<Entry<'_>> = parts
		.iter()
		.map(|p| Entry::new(&p.name, p.method, p.crc, p.size, &p.payload))
		.collect();
	container::write(Some(b"0601"), &entries).unwrap()
}

pub(crate) fn doc_xml(extra_settings: &str, nps: usize) -> String {
	format!(
		"{DECLARATION}<doc ver=\"1.0\"><properties><product>15</product><platform>2</platform><swver>6.0.3.374 CE CAS \
		 Win </swver><date>2021-6-28</date></properties><settings><readOnlyMode>1</readOnlyMode><lang>en</lang>\
		 {extra_settings}</settings><cardIntendedData><cardIntendedWidth>320</cardIntendedWidth><cardIntendedHeight>217\
		 </cardIntendedHeight><cardIntendedDensity>125.000000</cardIntendedDensity></cardIntendedData><rights></rights>\
		 <nps>{nps}</nps><imgsize>0</imgsize></doc>"
	)
}

pub(crate) fn card(widgets: &str) -> String {
	format!(
		"<card clay=\"0\" h1=\"10000\" h2=\"10000\" w1=\"10000\" w2=\"10000\"><isDummyCard>0</isDummyCard><flag>0</flag>\
		 {widgets}</card>"
	)
}

pub(crate) fn prob_xml(sym: &str, cards: &str) -> String {
	format!("{DECLARATION}<prob xmlns=\"urn:TI.Problem\" ver=\"1.0\" pbname=\"\"><sym>{sym}</sym>{cards}</prob>")
}

pub(crate) const CALCULATOR: &str = "<wdgt xmlns:sp=\"urn:TI.Scratchpad\" type=\"TI.Scratchpad\" ver=\"1.0\"><sp:mFlags>0</sp:mFlags>\
	<sp:value>0</sp:value><sp:erow><sp:entr>1+1</sp:entr><sp:exct>1+1</sp:exct><sp:rslt><sp:warn>0</sp:warn>\
	<sp:disp>2</sp:disp><sp:full>2</sp:full></sp:rslt><sp:ctxt ang=\"1\" cplx=\"1\" comp=\"1\"/></sp:erow><sp:erow>\
	<sp:entr>Define f(x)=x^2</sp:entr><sp:rslt><sp:disp>Done</sp:disp></sp:rslt></sp:erow></wdgt>";
const PROGRAM: &str = "<wdgt xmlns:pe=\"urn:TI.ProgramEditor\" type=\"TI.ProgramEditor\" ver=\"1.0\"><pe:data>\
	<pe:dirty>0</pe:dirty><pe:visibility>LibPub </pe:visibility><pe:name>greet</pe:name><pe:type>Prgm</pe:type>\
	<pe:laststoredexpr>Define LibPub greet()=&#10;Prgm&#13;:Disp &quot;hi&quot;&#13;:EndPrgm</pe:laststoredexpr>\
	<pe:editor></pe:editor></pe:data><pe:mFlags>1024</pe:mFlags><pe:value>6</pe:value></wdgt>";
pub(crate) const LUA_TI: &str = "<wdgt xmlns:sc=\"urn:TI.ScriptApp\" type=\"TI.ScriptApp\" ver=\"1.0\"><sc:mFlags>0</sc:mFlags>\
	<sc:value>0</sc:value><sc:cry>0</sc:cry><sc:legal>none</sc:legal><sc:schk>false</sc:schk>\
	<sc:guid>00112233445566778899AABBCCDDEEFF</sc:guid><sc:md><sc:mde name=\"_VER\" prop=\"134217728\">1:1</sc:mde>\
	<sc:mde name=\"TITLE\" prop=\"2147549184\">Clock</sc:mde><sc:mde name=\"TARAL\" prop=\"134217728\">2:7</sc:mde>\
	</sc:md><sc:script version=\"34013703\" id=\"0\">function on.paint(gc) gc:drawString(&quot;a&lt;b&quot;, 0, 0) end\
	</sc:script></wdgt>";
const SPREADSHEET: &str = "<wdgt xmlns:tb=\"urn:tabulator\" type=\"tabulator\" ver=\"1.0\"><tb:showingLnS>1</tb:showingLnS>\
	<tb:table><tb:rowHeights></tb:rowHeights><tb:columns><tb:column type=\"cell-column\"><tb:globalName>xs\
	</tb:globalName><tb:columnWidth>80</tb:columnWidth><tb:cells><tb:cell><tb:rowId>1</tb:rowId><tb:formula>=2\
	</tb:formula><tb:data>2.</tb:data></tb:cell><tb:cell><tb:rowId>2</tb:rowId><tb:data>3.</tb:data></tb:cell>\
	</tb:cells></tb:column><tb:column type=\"formula-column\"><tb:formula>=xs*2</tb:formula><tb:cells></tb:cells>\
	</tb:column></tb:columns></tb:table></wdgt>";
const QUESTION: &str = "<wdgt xmlns:qn=\"urn:TI.QuestionApp\" type=\"TI.QuestionApp\" ver=\"1.0\"><qn:ques tmpl=\"2\" \
	vers=\"2.0\"><qn:mltc type=\"1\"><qn:mtxt>&lt;r2dtotree&gt;&lt;node name=&quot;1doc&quot;&gt;&lt;node \
	name=&quot;1para&quot;&gt;&lt;node name=&quot;1rtline&quot;&gt;&lt;leaf name=&quot;1word&quot;&gt;Pick \
	&lt;/leaf&gt;&lt;leaf name=&quot;1word&quot;&gt;one&lt;/leaf&gt;&lt;/node&gt;&lt;/node&gt;&lt;/node&gt;\
	&lt;/r2dtotree&gt;</qn:mtxt><qn:rlbl idnt=\"1\" crct=\"true\"></qn:rlbl></qn:mltc></qn:ques><qn:mFlags>0\
	</qn:mFlags><qn:value>7</qn:value></wdgt>";

fn other(kind: &str) -> String {
	let ns = kind.rsplit('.').next().unwrap_or(kind);
	format!("<wdgt xmlns:x=\"urn:{kind}\" type=\"{kind}\" ver=\"1.0\"><x:mFlags>0</x:mFlags><x:{ns}>1</x:{ns}></wdgt>")
}

fn python_widget(name: &str, dirf: &str) -> String {
	format!(
		"<wdgt xmlns:py=\"urn:TI.PythonEditor\" type=\"TI.PythonEditor\" ver=\"1.0\"><py:data><py:name>{name}</py:name>\
		 <py:dirf>{dirf}</py:dirf></py:data><py:mFlags>1024</py:mFlags><py:value>10</py:value></wdgt>"
	)
}

/// A two-problem document with every page kind, a split page and variables.
pub(crate) fn rich_document(seal: Seal) -> Vec<u8> {
	let sym = "<e t=\"1\" f=\"0\"><n>xs</n><v>{2.,3.}</v></e><e t=\"7\" f=\"65536\"><n>greet</n><p></p>\
		<v>Prgm&#13;:Disp 1&#13;:EndPrgm</v></e><e t=\"9\" f=\"0\"><n>odd</n><v>?</v></e>";
	let split = format!(
		"<card clay=\"2\" h1=\"5921\" h2=\"5921\" w1=\"9500\" w2=\"9500\"><flag>0</flag>{CALCULATOR}{}</card>",
		other("TI.GeoGrapher")
	);
	let problem1 = prob_xml(
		sym,
		&[
			card(CALCULATOR),
			card(PROGRAM),
			card(LUA_TI),
			card(SPREADSHEET),
			card(QUESTION),
			split,
		]
		.concat(),
	);
	let problem2 = prob_xml(
		"",
		&[
			card(&python_widget("a.py", "-10000000")),
			card(&python_widget("b.py", "0")),
			card(&python_widget("gone.py", "0")),
			card(&other("TI.PythonShell")),
			card(&other("TI.DataGrapher")),
			card(&other("TI.vstAppC1W")),
			card(&other("TI.Future")),
		]
		.concat(),
	);
	package(&[
		xml_part("Document.xml", &doc_xml("", 2), seal, 0),
		xml_part("Problem1.xml", &problem1, seal, 1),
		xml_part("Problem2.xml", &problem2, seal, 2),
		data_part("a.py", b"old"),
		data_part("a.pyt", b"new"),
		data_part("b.py", "print('b')\n".as_bytes()),
		data_part("b.pyt", b"stale"),
	])
}

fn kinds(p: &Problem) -> Vec<PageKind> {
	p.pages.iter().map(|page| page.kind().clone()).collect()
}

#[test]
fn every_page_kind_is_recognised() {
	for seal in [Seal::Luna, Seal::Ti(0xdead_beef)] {
		let doc = Document::read(&rich_document(seal)).unwrap();
		assert_eq!(doc.version.as_deref(), Some("0601"));
		assert_eq!(doc.saved_by.as_deref(), Some("6.0.3.374 CE CAS Win"));
		assert_eq!(doc.saved_on.as_deref(), Some("2021-6-28"));
		assert_eq!(doc.cas, Some(true));
		assert_eq!(doc.page_size, Some((320, 217)));
		assert!(doc.read_only);
		assert_eq!(doc.settings[1], ("lang".into(), "en".into()));
		assert_eq!(doc.problems.len(), 2);
		use PageKind::*;
		assert_eq!(
			kinds(&doc.problems[0]),
			[
				Calculator,
				ProgramEditor,
				LuaScript,
				ListsSpreadsheet,
				Question,
				Calculator
			]
		);
		assert_eq!(
			kinds(&doc.problems[1]),
			[
				PythonEditor,
				PythonEditor,
				PythonEditor,
				PythonShell,
				DataStatistics,
				Vernier,
				Unknown("TI.Future".into())
			]
		);
		assert_eq!(doc.warnings, ["Problem2.xml: Python source gone.py is missing"]);
	}
}

#[test]
fn page_contents() {
	let doc = Document::read(&rich_document(Seal::Luna)).unwrap();
	let p1 = &doc.problems[0];
	let content = |p: &Problem, i: usize| p.pages[i].panes[0].content.clone();
	assert_eq!(
		content(p1, 0),
		PageContent::Calculator(vec![
			CalcEntry {
				input: "1+1".into(),
				result: "2".into()
			},
			CalcEntry {
				input: "Define f(x)=x^2".into(),
				result: "Done".into()
			},
		])
	);
	assert_eq!(
		content(p1, 1),
		PageContent::Program {
			name: "greet".into(),
			kind: "Prgm".into(),
			visibility: "LibPub".into(),
			source: "Define LibPub greet()=\nPrgm\nDisp \"hi\"\nEndPrgm".into(),
		}
	);
	assert_eq!(
		content(p1, 2),
		PageContent::Lua {
			title: Some("Clock".into()),
			api_level: Some("2:7".into()),
			source: "function on.paint(gc) gc:drawString(\"a<b\", 0, 0) end".into(),
		}
	);
	let PageContent::Spreadsheet(cols) = content(p1, 3) else {
		panic!("not a spreadsheet")
	};
	assert_eq!(cols.len(), 2);
	assert_eq!(cols[0].name.as_deref(), Some("xs"));
	assert_eq!(
		cols[0].cells[0],
		Cell {
			row: 1,
			formula: Some("=2".into()),
			value: Some("2.".into())
		}
	);
	assert_eq!(
		cols[0].cells[1],
		Cell {
			row: 2,
			formula: None,
			value: Some("3.".into())
		}
	);
	assert_eq!(cols[1].formula.as_deref(), Some("=xs*2"));
	let PageContent::Question(q) = content(p1, 4) else {
		panic!("not a question")
	};
	assert_eq!(q.plain_text(), "Pick one");
	let split = &p1.pages[5];
	assert_eq!(split.layout, 2);
	assert_eq!(split.panes[1].kind, PageKind::GraphsGeometry);
	assert_eq!(split.panes[1].content, PageContent::None);

	let p2 = &doc.problems[1];
	let python = |i| match content(p2, i) {
		PageContent::Python { name, source, dirty } => (name, source, dirty),
		other => panic!("{other:?}"),
	};
	// Dirty editor: the .pyt working copy; clean: the .py even when a .pyt exists.
	assert_eq!(python(0), ("a.py".into(), Some("new".into()), true));
	assert_eq!(python(1), ("b.py".into(), Some("print('b')\n".into()), false));
	assert_eq!(python(2), ("gone.py".into(), None, false));
	assert_eq!(doc.attachment("a.pyt").map(|a| a.data.as_slice()), Some(&b"new"[..]));

	let vars = &p1.variables;
	assert_eq!(vars.len(), 3);
	assert_eq!((vars[0].kind, vars[0].value.as_str()), (VariableKind::List, "{2.,3.}"));
	assert_eq!(
		(vars[1].kind, vars[1].flags, vars[1].params.as_deref()),
		(VariableKind::Program, 65536, Some(""))
	);
	assert_eq!(vars[1].value, "Prgm\r:Disp 1\r:EndPrgm");
	assert_eq!(vars[2].kind, VariableKind::Other(9));
}

#[test]
fn ti_style_headers_with_long_bodies_decode() {
	// Pseudo-random text deflates poorly, so the body passes the 8 KiB keystream period several times.
	let mut x = 1u32;
	let text: String = (0..60_000)
		.map(|_| {
			x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
			char::from(b'a' + (x >> 16) as u8 % 26)
		})
		.collect();
	let mut tree = String::from("<r2dtotree><node name=\"1doc\"><node name=\"1para\"><node name=\"1rtline\">");
	tree.push_str(&format!(
		"<leaf name=\"1word\">{text}</leaf></node></node></node></r2dtotree>"
	));
	let widget = format!(
		"<wdgt xmlns:np=\"urn:TI.Notepad\" type=\"TI.Notepad\" ver=\"2.0\"><np:fmtxt>{}</np:fmtxt></wdgt>",
		tree.replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
	);
	let problem = prob_xml("", &card(&widget));
	for seed in [0, 0xffff_fff0, 0x1234_5678] {
		let parts = [
			xml_part("Document.xml", &doc_xml("", 1), Seal::Ti(seed), 0),
			xml_part("Problem1.xml", &problem, Seal::Ti(seed), 1),
		];
		assert!(parts[1].payload.len() > 3 * 8192);
		let doc = Document::read(&package(&parts)).unwrap();
		let PageContent::Notes(t) = &doc.problems[0].pages[0].panes[0].content else {
			panic!()
		};
		assert_eq!(t.plain_text(), text);
		assert!(doc.warnings.is_empty());
	}
}

#[test]
fn protected_documents_are_refused() {
	let lua_cry = LUA_TI.replace("<sc:cry>0</sc:cry>", "<sc:cry>1</sc:cry>");
	let cases = [
		(doc_xml("", 1), prob_xml("", &card(&lua_cry))),
		(
			doc_xml("<docPassword>c2VjcmV0</docPassword>", 1),
			prob_xml("", &card(CALCULATOR)),
		),
		(doc_xml("", 1), prob_xml("<pwd>eA==</pwd>", &card(CALCULATOR))),
	];
	for (d, p) in cases {
		let data = package(&[
			xml_part("Document.xml", &d, Seal::Luna, 0),
			xml_part("Problem1.xml", &p, Seal::Luna, 1),
		]);
		assert!(matches!(Document::read(&data), Err(Error::Protected { .. })), "{d} {p}");
	}
	// Empty markers mean "no password".
	let d = doc_xml("<password></password>", 1);
	let data = package(&[
		xml_part("Document.xml", &d, Seal::Luna, 0),
		xml_part("Problem1.xml", &prob_xml("", &card(LUA_TI)), Seal::Luna, 1),
	]);
	assert!(Document::read(&data).is_ok());
}

#[test]
fn checksum_and_count_mismatches_are_warnings() {
	let mut parts = [
		xml_part("Document.xml", &doc_xml("", 3), Seal::Luna, 0),
		xml_part("Problem1.xml", &prob_xml("", &card(CALCULATOR)), Seal::Luna, 1),
		data_part("x.py", b"x"),
	];
	parts[2].crc ^= 1;
	// Luna's convention: CRC of the stored payload. Accepted silently.
	parts[1].crc = crc32fast::hash(&parts[1].payload);
	let doc = Document::read(&package(&parts)).unwrap();
	assert_eq!(
		doc.warnings,
		[
			"x.py: CRC-32 does not match the contents",
			"Document.xml announces 3 problems, the document holds 1"
		]
	);
}

#[test]
fn plain_zip_with_plain_xml_reads() {
	// Pre-OS-1.2 style: standard ZIP signatures, XML stored deflated without encryption or TIXC.
	let d = doc_xml("", 1);
	let p = prob_xml("", &card(CALCULATOR));
	let tns = package(&[
		data_part("Document.xml", d.as_bytes()),
		data_part("Problem1.xml", p.as_bytes()),
	]);
	let mut zip = b"PK\x03\x04".to_vec();
	zip.extend_from_slice(&tns[10..]);
	let eocd = zip.len() - 22;
	zip[eocd..eocd + 4].copy_from_slice(b"PK\x05\x06");
	let doc = Document::read(&zip).unwrap();
	assert_eq!(doc.version, None);
	assert_eq!(doc.problems[0].pages[0].kind(), &PageKind::Calculator);
}

#[test]
fn missing_document_xml_and_bad_entries_are_errors() {
	let p = xml_part("Problem1.xml", &prob_xml("", ""), Seal::Luna, 0);
	assert!(matches!(Document::read(&package(&[p])), Err(Error::NotTns(_))));
	let mut short = xml_part("Document.xml", &doc_xml("", 0), Seal::Luna, 0);
	short.payload.truncate(39);
	assert!(matches!(Document::read(&package(&[short])), Err(Error::Entry { .. })));
	let mut odd = data_part("Document.xml", b"x");
	odd.method = 99;
	assert!(matches!(Document::read(&package(&[odd])), Err(Error::Entry { .. })));
	let not_xml = data_part("Document.xml", b"<doc><unclosed></doc>");
	assert!(matches!(Document::read(&package(&[not_xml])), Err(Error::Entry { .. })));
	let not_utf8 = data_part("Document.xml", b"<doc>\xff</doc>");
	assert!(matches!(
		Document::read(&package(&[not_utf8])),
		Err(Error::Entry { .. })
	));
	let dtd = data_part("Document.xml", b"<!DOCTYPE d [<!ENTITY a \"aaaa\">]><doc>&a;</doc>");
	assert!(matches!(Document::read(&package(&[dtd])), Err(Error::Entry { .. })));
}

#[test]
fn zip_bombs_hit_the_cap() {
	let zeros = vec![0u8; MAX_ENTRY + 1];
	let doc = xml_part("Document.xml", &doc_xml("", 0), Seal::Luna, 0);
	// Method 8 attachment.
	let bomb = data_part("bomb.bin", &zeros);
	assert!(bomb.payload.len() < 64 * 1024);
	let err = Document::read(&package(&[
		xml_part("Document.xml", &doc_xml("", 0), Seal::Luna, 0),
		bomb,
	]))
	.unwrap_err();
	assert!(
		matches!(err, Error::TooLarge { ref entry, .. } if entry == "bomb.bin"),
		"{err}"
	);
	// Method 13 entry whose DEFLATE layer explodes.
	let bomb = Part {
		name: "Problem1.xml".into(),
		method: METHOD_TI,
		payload: sealed(&zeros, Seal::Luna, 0),
		crc: 0,
		size: 1,
	};
	let err = Document::read(&package(&[doc, bomb])).unwrap_err();
	assert!(
		matches!(err, Error::TooLarge { ref entry, .. } if entry == "Problem1.xml"),
		"{err}"
	);
	// Stored entries are bounded by the file itself, but the budget still applies.
	let stored = Part {
		name: "s".into(),
		method: METHOD_STORED,
		payload: vec![1; 10],
		crc: 0,
		size: 10,
	};
	assert!(expand(&Entry::new(&stored.name, stored.method, 0, 10, &stored.payload), 5).is_err());
}

#[test]
fn entries_share_one_budget() {
	let part = data_part("photo.bin", &[7; 1000]);
	let entry = Entry::new(&part.name, part.method, part.crc, 1000, &part.payload);
	let (mut budget, mut warnings) = (2500, Vec::new());
	assert!(take(&entry, &mut budget, &mut warnings).is_ok());
	assert!(take(&entry, &mut budget, &mut warnings).is_ok());
	assert!(matches!(
		take(&entry, &mut budget, &mut warnings),
		Err(Error::TooLarge { limit: 500, .. })
	));
}

/// Six photos of 24 MB each are a document like any other.
#[test]
fn many_large_attachments_are_read() {
	let photo = vec![0u8; 24 << 20];
	let mut parts = vec![xml_part("Document.xml", &doc_xml("", 0), Seal::Luna, 0)];
	parts.extend((0..6).map(|i| data_part(&format!("{i}.BMP"), &photo)));
	assert_eq!(Document::read(&package(&parts)).unwrap().attachments.len(), 6);
}

/// Four full spreadsheets in one problem open; XML has a smaller cap than photos.
#[test]
fn full_spreadsheets_are_read_and_xml_has_its_own_cap() {
	let plain = |name: &str, xml: &str| data_part(name, xml.as_bytes());
	let doc = || plain("Document.xml", &doc_xml("", 0));
	let cells = "<c><r>1</r><f>=a1</f><d>1.5</d></c>".repeat(4 * 26 * 2500);
	let sheets = [doc(), plain("Problem1.xml", &prob_xml("", &cells))];
	assert_eq!(Document::read(&package(&sheets)).unwrap().problems.len(), 1);

	let long = prob_xml("", &"x".repeat(30 << 20));
	let mut parts = vec![doc()];
	parts.extend((1..=5).map(|i| plain(&format!("Problem{i}.xml"), &long)));
	assert!(matches!(Document::read(&package(&parts)), Err(Error::TooLarge { .. })));
}

#[test]
fn tixc_bomb_hits_the_cap() {
	// Small DEFLATE output, huge TIXC expansion: close references to a 60 KB tag name.
	let mut stream = b"TIXC0100-1.0?><".to_vec();
	stream.extend(std::iter::repeat_n(b'n', 60_000));
	stream.push(b'>');
	for _ in 0..600 {
		stream.extend_from_slice(&[0x0e, 0]);
	}
	let bomb = Part {
		name: "Problem1.xml".into(),
		method: METHOD_TI,
		payload: sealed(&stream, Seal::Luna, 0),
		crc: 0,
		size: 1,
	};
	let entry = Entry::new(&bomb.name, bomb.method, 0, 1, &bomb.payload);
	assert!(matches!(expand(&entry, 1 << 20), Err(Error::TooLarge { .. })));
}

#[test]
fn every_truncation_is_an_error() {
	let data = python_program("t", "print(1)\n").unwrap();
	for len in 0..data.len() {
		assert!(Document::read(&data[..len]).is_err(), "prefix {len}");
	}
}

pub(crate) fn corpus() -> Vec<Vec<u8>> {
	vec![
		python_program("hello", "print('hi')\n").unwrap(),
		notes("Title", "Some text\n\nmore & <less>").unwrap(),
		lua_script("function on.paint(gc) end").unwrap(),
		rich_document(Seal::Luna),
		rich_document(Seal::Ti(7)),
	]
}

proptest! {
	#![proptest_config(ProptestConfig::with_cases(512))]

	#[test]
	fn mutated_containers_never_panic(which in 0..5usize, edits in proptest::collection::vec((any::<usize>(), any::<u8>(), 0..3u8), 1..10)) {
		let mut data = corpus().swap_remove(which);
		for (at, value, op) in edits {
			let i = at % (data.len() + 1);
			match op {
				0 if i < data.len() => data[i] = value,
				1 => data.insert(i, value),
				_ if i < data.len() => { data.remove(i); }
				_ => {}
			}
		}
		let _ = Document::read(&data);
	}

	#[test]
	fn mutated_tixc_never_panics(which in 0..2usize, flips in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..12)) {
		// Mutate below the cipher and DEFLATE layers so the TIXC decoder, XML parser and model see the damage.
		let data = corpus().swap_remove(3 + which);
		let archive = container::parse(&data).unwrap();
		let mut parts = Vec::new();
		for (i, e) in archive.entries.iter().enumerate() {
			if e.method == METHOD_TI {
				let (_, mut stream) = decrypt_inflate(e, MAX_ENTRY).unwrap();
				for &(at, v) in &flips {
					let n = stream.len();
					stream[at % n] = v;
				}
				parts.push(Part { name: e.name.clone(), method: METHOD_TI, payload: sealed(&stream, Seal::Luna, i as u32), crc: e.crc, size: e.uncompressed_size });
			} else {
				parts.push(Part { name: e.name.clone(), method: e.method, payload: e.payload.to_vec(), crc: e.crc, size: e.uncompressed_size });
			}
		}
		let _ = Document::read(&package(&parts));
	}

	#[test]
	fn mutated_xml_never_panics(cut in any::<usize>(), insert in "[<>&;\"'/=a-z#0-9 ]{0,8}") {
		let p = prob_xml("<e t=\"1\"><n>a</n><v>1</v></e>", &[card(CALCULATOR), card(PROGRAM), card(LUA_TI), card(SPREADSHEET), card(QUESTION)].concat());
		let at = DECLARATION.len() + cut % (p.len() - DECLARATION.len());
		let at = (at..p.len()).find(|&i| p.is_char_boundary(i)).unwrap_or(p.len());
		let mutated = format!("{}{insert}{}", &p[..at], &p[at..]);
		if let Ok(stream) = tixc::encode(&mutated) {
			let parts = [xml_part("Document.xml", &doc_xml("", 1), Seal::Luna, 0), Part { name: "Problem1.xml".into(), method: METHOD_TI, payload: sealed(&stream, Seal::Luna, 1), crc: 0, size: 0 }];
			let _ = Document::read(&package(&parts));
		}
	}
}

/// Decodes every `.tns` below `$NSPIRE_TNS_SAMPLES`: checks every entry's CRC-32, reads the model, rebuilds the
/// container byte for byte, and re-deflates every entry with zlib level 6 (TI's settings, spec section 3.5).
#[test]
#[ignore = "needs NSPIRE_TNS_SAMPLES=<folder of .tns documents>"]
fn real_documents() {
	use std::io::Write;

	let files = sample_files();
	let zlib6 = |data: &[u8]| {
		let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(6));
		z.write_all(data).unwrap();
		z.finish().unwrap()
	};
	let mut failures = Vec::new();
	let (mut entries_checked, mut identical, mut other_deflater) = (0, 0, Vec::new());
	for path in &files {
		let name = path.display();
		let data = std::fs::read(path).unwrap();
		let archive = match container::parse(&data) {
			Ok(a) => a,
			Err(e) => {
				failures.push(format!("{name}: {e}"));
				continue;
			}
		};
		for e in &archive.entries {
			entries_checked += 1;
			match expand(e, MAX_ENTRY) {
				Ok(x) if crc_ok(e, &x) => {}
				Ok(_) => failures.push(format!("{name}: {} CRC-32 mismatch", e.name)),
				Err(err) => failures.push(format!("{name}: {err}")),
			}
		}
		let mut ti_saved = false;
		match Document::read(&data) {
			Ok(doc) => {
				eprintln!("{name}: {:?} {:?}", doc.version, doc.saved_by);
				for (p, problem) in doc.problems.iter().enumerate() {
					for (n, page) in problem.pages.iter().enumerate() {
						let preview: String = page.panes.iter().map(preview).collect::<Vec<_>>().join(" | ");
						eprintln!(
							"  {}.{} {}: {}",
							p + 1,
							n + 1,
							page.kind(),
							preview.chars().take(100).collect::<String>()
						);
					}
				}
				if !doc.warnings.is_empty() {
					eprintln!("  warnings: {:?}", doc.warnings);
				}
				ti_saved = doc.saved_by.is_some();
			}
			Err(Error::Protected { reason }) => eprintln!("{name}: protected ({reason})"),
			Err(e) => failures.push(format!("{name}: read: {e}")),
		}
		let Some(version) = archive.version else {
			continue;
		};
		// Container fidelity: same records, same payloads.
		if container::write(Some(&version), &archive.entries).ok().as_deref() != Some(&data[..]) {
			failures.push(format!("{name}: container rebuild differs"));
		}
		// Full rebuild through every layer with zlib level 6.
		let payloads: Vec<Vec<u8>> = archive
			.entries
			.iter()
			.map(|e| match e.method {
				METHOD_TI => {
					let (keys, stream) = decrypt_inflate(e, MAX_ENTRY).unwrap();
					let mut p = e.payload[..40].to_vec();
					p.extend_from_slice(&zlib6(&stream));
					apply_keystream(&mut p[40..], &keys);
					p
				}
				METHOD_DEFLATE => zlib6(&expand(e, MAX_ENTRY).unwrap()),
				_ => e.payload.to_vec(),
			})
			.collect();
		let rebuilt: Vec<Entry<'_>> = archive
			.entries
			.iter()
			.zip(&payloads)
			.map(|(e, p)| Entry {
				payload: p,
				..e.clone()
			})
			.collect();
		if container::write(Some(&version), &rebuilt).ok().as_deref() == Some(&data[..]) {
			identical += 1;
		} else if ti_saved {
			// Spec section 3.5: TI software since OS 3.2 deflates exactly like zlib level 6.
			failures.push(format!("{name}: TI-saved document does not rebuild byte-identically"));
		} else {
			other_deflater.push(format!("{name} ({})", String::from_utf8_lossy(&version)));
		}
	}
	eprintln!(
		"{} files, {entries_checked} entries; {identical} rebuild byte-identically with zlib 6; not zlib's DEFLATE: {other_deflater:#?}",
		files.len()
	);
	assert!(failures.is_empty(), "{failures:#?}");
}

/// Every `.tns` below `$NSPIRE_TNS_SAMPLES`, sorted.
pub(crate) fn sample_files() -> Vec<std::path::PathBuf> {
	let dir = std::env::var_os("NSPIRE_TNS_SAMPLES").expect("set NSPIRE_TNS_SAMPLES to a folder of .tns files");
	let mut files = Vec::new();
	let mut stack = vec![std::path::PathBuf::from(dir)];
	while let Some(d) = stack.pop() {
		for e in std::fs::read_dir(&d).unwrap() {
			let p = e.unwrap().path();
			if p.is_dir() {
				stack.push(p);
			} else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("tns")) {
				files.push(p);
			}
		}
	}
	files.sort();
	assert!(!files.is_empty(), "no .tns files found");
	files
}

/// One line of what a previewer would show for a pane.
fn preview(pane: &Pane) -> String {
	let line = |s: &str| s.replace(['\n', '\r'], " / ");
	match &pane.content {
		PageContent::Notes(t) | PageContent::Question(t) => line(&t.plain_text()),
		PageContent::Calculator(rows) => rows
			.iter()
			.map(|r| format!("{} = {}", r.input, r.result))
			.collect::<Vec<_>>()
			.join("; "),
		PageContent::Python { name, source, dirty } => {
			format!("{name} dirty={dirty} {:?}", source.as_deref().map(line))
		}
		PageContent::Program {
			name,
			kind,
			visibility,
			source,
		} => format!("{visibility} {kind} {name}: {}", line(source)),
		PageContent::Lua {
			title,
			api_level,
			source,
		} => format!("{title:?} {api_level:?} {}", line(source)),
		PageContent::Spreadsheet(cols) => cols
			.iter()
			.map(|c| {
				format!(
					"{:?}{:?}",
					c.name,
					c.cells
						.iter()
						.map(|x| x.value.clone().unwrap_or_default())
						.collect::<Vec<_>>()
				)
			})
			.collect::<Vec<_>>()
			.join(" "),
		_ => String::new(),
	}
}
