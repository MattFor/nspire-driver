//! TIXC0100: TI's XML token stream (spec section 4).

use crate::Error;

const MAGIC: &[u8] = b"TIXC0100-";
/// The declaration the decoder emits, and the encoder requires, for version 1.0.
pub(crate) const DECLARATION: &str = r#"<?xml version="1.0" encoding="UTF-8" ?>"#;
const DICT_MAX: usize = 256;

/// Letter table (lead `0xA_`): END = 0xA, SHIFT = 0xF (spec section 4.3).
const LETTERS: [&str; 32] = [
	" ", "e", "t", "a", "i", "o", "n", "s", "r", "h", "", "l", "c", "d", "u", "", "m", "f", "p", "g", "y", "b", "w",
	"v", "k", "x", "q", "j", "z", ",", ".", "'",
];
/// Math table (lead `0xF_`): SHIFT = 0xA, END = 0xF.
const MATH: [&str; 32] = [
	"0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "", "\u{2212}", ",", ".", "\u{F000}", "", "x", ";", " ", "(",
	")", "{", "}", "[", "]", "^", "+", "-", "/", "*", "))", "][",
];

/// Expands a TIXC stream to XML bytes, failing once the output would exceed `limit` bytes.
pub(crate) fn decode(input: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
	let mut d = Decoder {
		input,
		pos: 0,
		out: Vec::new(),
		tags: Vec::new(),
		attrs: Vec::new(),
		limit,
	};
	d.run()?;
	Ok(d.out)
}

struct Decoder<'a> {
	input: &'a [u8],
	pos: usize,
	out: Vec<u8>,
	tags: Vec<&'a [u8]>,
	attrs: Vec<&'a [u8]>,
	limit: usize,
}

impl<'a> Decoder<'a> {
	fn err(&self, reason: &'static str) -> Error {
		Error::Tixc {
			offset: self.pos,
			reason,
		}
	}

	fn peek(&self, ahead: usize) -> Option<u8> {
		self.input.get(self.pos.checked_add(ahead)?).copied()
	}

	fn next(&mut self, reason: &'static str) -> Result<u8, Error> {
		let b = self.peek(0).ok_or_else(|| self.err(reason))?;
		self.pos += 1;
		Ok(b)
	}

	fn check_limit(&self) -> Result<(), Error> {
		if self.out.len() > self.limit {
			return Err(Error::TooLarge {
				entry: "TIXC stream".into(),
				limit: self.limit,
			});
		}
		Ok(())
	}

	fn find(&self, needle: &[u8], from: usize) -> Option<usize> {
		self.input
			.get(from..)?
			.windows(needle.len())
			.position(|w| w == needle)
			.map(|p| from + p)
	}

	fn run(&mut self) -> Result<(), Error> {
		if !self.input.starts_with(MAGIC) {
			return Err(self.err("missing TIXC0100 header"));
		}
		let end = self
			.find(b"?>", MAGIC.len())
			.filter(|&e| e - MAGIC.len() <= 16)
			.ok_or_else(|| self.err("unterminated TIXC header"))?;
		let version = &self.input[MAGIC.len()..end];
		self.out.extend_from_slice(b"<?xml version=\"");
		self.out.extend_from_slice(version);
		self.out.extend_from_slice(b"\" encoding=\"UTF-8\" ?>");
		self.pos = end + 2;
		while let Some(b) = self.peek(0) {
			match b {
				b'<' if self.peek(1) == Some(b'/') => self.copy_through(b">", "unterminated close tag")?,
				b'<' if self.input[self.pos..].starts_with(b"<![CDATA[") => {
					self.copy_through(b"]]>", "unterminated CDATA section")?
				}
				b'<' => {
					self.pos += 1;
					let name = self.name(&[0x0e, 0x0f, b' ', b'/', b'>'], "empty tag name")?;
					if self.tags.len() < DICT_MAX {
						self.tags.push(name);
					}
					self.open_tag(name);
					self.tag_state()?;
				}
				0x0c => {
					self.pos += 1;
					let name = self.dict_ref(true)?;
					self.open_tag(name);
					match (self.peek(0), self.peek(1)) {
						(Some(b' ' | 0x0f), _) | (Some(b'/'), Some(b'>')) => self.tag_state()?,
						// Implicit '>': the next byte already belongs to the content.
						_ => self.out.push(b'>'),
					}
				}
				0x0e => {
					self.pos += 1;
					let name = self.dict_ref(true)?;
					self.close_tag(name);
				}
				_ => self.text(&[b'<', 0x0c, 0x0e])?,
			}
			self.check_limit()?;
		}
		Ok(())
	}

	fn copy_through(&mut self, terminator: &[u8], reason: &'static str) -> Result<(), Error> {
		let at = self.find(terminator, self.pos + 1).ok_or_else(|| self.err(reason))?;
		let end = at + terminator.len();
		self.out.extend_from_slice(&self.input[self.pos..end]);
		self.pos = end;
		Ok(())
	}

	fn name(&mut self, stops: &[u8], reason: &'static str) -> Result<&'a [u8], Error> {
		let start = self.pos;
		let input: &'a [u8] = self.input;
		let len = input[start..]
			.iter()
			.position(|b| stops.contains(b))
			.unwrap_or(input.len() - start);
		if len == 0 {
			return Err(self.err(reason));
		}
		self.pos += len;
		Ok(&input[start..start + len])
	}

	fn dict_ref(&mut self, tags: bool) -> Result<&'a [u8], Error> {
		let idx = usize::from(self.next("truncated dictionary reference")?);
		let dict = if tags { &self.tags } else { &self.attrs };
		dict.get(idx)
			.copied()
			.ok_or_else(|| self.err("dictionary reference out of range"))
	}

	fn open_tag(&mut self, name: &[u8]) {
		self.out.push(b'<');
		self.out.extend_from_slice(name);
	}

	fn close_tag(&mut self, name: &[u8]) {
		self.out.extend_from_slice(b"</");
		self.out.extend_from_slice(name);
		self.out.push(b'>');
	}

	/// After a start-tag name: attributes, then `>`, `/>` or `0x0E idx`.
	fn tag_state(&mut self) -> Result<(), Error> {
		loop {
			match self.next("unterminated start tag")? {
				b' ' => {
					let name = self.name(&[b'=', b' ', b'>', b'"', 0x0e, 0x0f], "empty attribute name")?;
					if self.next("truncated attribute")? != b'=' || self.next("truncated attribute")? != b'"' {
						return Err(self.err("attribute without =\""));
					}
					if self.attrs.len() < DICT_MAX {
						self.attrs.push(name);
					}
					self.attribute(name)?;
				}
				0x0f => {
					let name = self.dict_ref(false)?;
					self.attribute(name)?;
				}
				b'>' => {
					self.out.push(b'>');
					return Ok(());
				}
				b'/' if self.peek(0) == Some(b'>') => {
					self.pos += 1;
					self.out.extend_from_slice(b"/>");
					return Ok(());
				}
				0x0e => {
					let name = self.dict_ref(true)?;
					self.out.push(b'>');
					self.close_tag(name);
					return Ok(());
				}
				_ => {
					self.pos -= 1;
					return Err(self.err("unexpected byte in start tag"));
				}
			}
			self.check_limit()?;
		}
	}

	fn attribute(&mut self, name: &[u8]) -> Result<(), Error> {
		self.out.push(b' ');
		self.out.extend_from_slice(name);
		self.out.extend_from_slice(b"=\"");
		self.text(b"\"")?;
		if self.next("unterminated attribute value")? != b'"' {
			return Err(self.err("unterminated attribute value"));
		}
		self.out.push(b'"');
		Ok(())
	}

	/// Text up to (not including) a byte in `stops` at a token boundary, or the end of the input.
	fn text(&mut self, stops: &[u8]) -> Result<(), Error> {
		while let Some(b) = self.peek(0) {
			if stops.contains(&b) {
				return Ok(());
			}
			self.pos += 1;
			match b {
				0x09 | 0x0a | 0x0d | 0x20..=0x7e => self.out.push(b),
				0x00..=0x07 => {
					let lo = self.next("truncated 2-byte character")?;
					self.char(u32::from(b & 7) << 8 | u32::from(lo))?;
				}
				0x08 => {
					let cp = self.be(3)?;
					self.char(cp)?;
				}
				0x0b => {
					let cp = self.be(4)?;
					self.char(cp)?;
				}
				0x80..=0x8f => {
					for _ in 0..=(b & 0x0f) {
						let cp = self.be(2)?;
						self.char(cp)?;
					}
				}
				0xa0..=0xaf => self.packed(b, &LETTERS, 0xa, 0xf)?,
				0xf0..=0xff => self.packed(b, &MATH, 0xf, 0xa)?,
				_ => {
					self.pos -= 1;
					return Err(self.err("reserved or structural byte in text"));
				}
			}
			self.check_limit()?;
		}
		Ok(())
	}

	fn be(&mut self, n: usize) -> Result<u32, Error> {
		let mut v = 0u32;
		for _ in 0..n {
			v = v << 8 | u32::from(self.next("truncated multi-byte character")?);
		}
		Ok(v)
	}

	fn char(&mut self, cp: u32) -> Result<(), Error> {
		let c = char::from_u32(cp).ok_or_else(|| self.err("invalid code point"))?;
		let mut buf = [0u8; 4];
		self.out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
		Ok(())
	}

	/// A packed nibble run; the lead byte's low nibble is the first code.
	fn packed(&mut self, lead: u8, table: &[&str; 32], end: u8, shift: u8) -> Result<(), Error> {
		let mut shifted = false;
		let mut feed = |out: &mut Vec<u8>, c: u8| -> bool {
			if shifted {
				out.extend_from_slice(table[usize::from(16 + c)].as_bytes());
				shifted = false;
			} else if c == end {
				return true;
			} else if c == shift {
				shifted = true;
			} else {
				out.extend_from_slice(table[usize::from(c)].as_bytes());
			}
			false
		};
		if feed(&mut self.out, lead & 0x0f) {
			return Ok(());
		}
		loop {
			let b = self.next("truncated packed run")?;
			// END in a high nibble ends the run; the low nibble is ignored.
			if feed(&mut self.out, b >> 4) || feed(&mut self.out, b & 0x0f) {
				return Ok(());
			}
			if self.out.len() > self.limit {
				return self.check_limit();
			}
		}
	}
}

/// Encodes compact XML (starting with [`DECLARATION`]) with the writer subset of spec section 4.5: literal
/// start tags and attributes, dictionary close tags, Unicode escapes, CDATA verbatim, no packed runs.
pub(crate) fn encode(xml: &str) -> Result<Vec<u8>, Error> {
	let bad = |what: &str| Error::InvalidInput(format!("XML cannot be TIXC-encoded: {what}"));
	let mut rest = xml
		.strip_prefix(DECLARATION)
		.ok_or_else(|| bad("missing the UTF-8 XML declaration"))?;
	let mut out = b"TIXC0100-1.0?>".to_vec();
	let mut tags: Vec<&str> = Vec::new();
	while !rest.is_empty() {
		if let Some(after) = rest.strip_prefix("<![CDATA[") {
			let end = after.find("]]>").ok_or_else(|| bad("unterminated CDATA"))?;
			let len = 9 + end + 3;
			out.extend_from_slice(&rest.as_bytes()[..len]);
			rest = &rest[len..];
		} else if let Some(after) = rest.strip_prefix("</") {
			let end = after.find('>').ok_or_else(|| bad("unterminated close tag"))?;
			let name = &after[..end];
			match tags.iter().position(|t| *t == name) {
				Some(idx) => out.extend_from_slice(&[0x0e, idx as u8]),
				None => out.extend_from_slice(&rest.as_bytes()[..end + 3]),
			}
			rest = &after[end + 1..];
		} else if rest.starts_with("<!") || rest.starts_with("<?") {
			return Err(bad("comments, DOCTYPE and processing instructions are not supported"));
		} else if let Some(after) = rest.strip_prefix('<') {
			let name_len = after
				.find(|c: char| c.is_whitespace() || c == '/' || c == '>')
				.unwrap_or(after.len());
			let name = &after[..name_len];
			if name.is_empty() || name.chars().any(char::is_control) {
				return Err(bad("bad element name"));
			}
			out.push(b'<');
			out.extend_from_slice(name.as_bytes());
			if tags.len() < DICT_MAX {
				tags.push(name);
			}
			rest = &after[name_len..];
			loop {
				let trimmed = rest.trim_start();
				if let Some(r) = trimmed.strip_prefix("/>") {
					out.extend_from_slice(b"/>");
					rest = r;
					break;
				}
				if let Some(r) = trimmed.strip_prefix('>') {
					out.push(b'>');
					rest = r;
					break;
				}
				if trimmed.len() == rest.len() {
					return Err(bad("attribute without leading space"));
				}
				let eq = trimmed.find("=\"").ok_or_else(|| bad("attribute without =\""))?;
				let attr = &trimmed[..eq];
				if attr.is_empty()
					|| attr
						.chars()
						.any(|c| c.is_whitespace() || c.is_control() || "<>\"/".contains(c))
				{
					return Err(bad("bad attribute name"));
				}
				let value_start = &trimmed[eq + 2..];
				let close = value_start
					.find('"')
					.ok_or_else(|| bad("unterminated attribute value"))?;
				out.push(b' ');
				out.extend_from_slice(attr.as_bytes());
				out.extend_from_slice(b"=\"");
				encode_text(&value_start[..close], &mut out);
				out.push(b'"');
				rest = &value_start[close + 1..];
			}
		} else {
			let end = rest.find('<').unwrap_or(rest.len());
			encode_text(&rest[..end], &mut out);
			rest = &rest[end..];
		}
	}
	Ok(out)
}

/// Text and attribute values: printable ASCII literal, everything else as a Unicode escape.
fn encode_text(text: &str, out: &mut Vec<u8>) {
	for c in text.chars() {
		let cp = u32::from(c);
		let [_, b2, b1, b0] = cp.to_be_bytes();
		match cp {
			0x09 | 0x0a | 0x0d | 0x20..=0x7e => out.push(b0),
			// Lead 0x00..=0x07 carries bits 8..10.
			0..=0x7ff => out.extend_from_slice(&[b1, b0]),
			0x800..=0xffff => out.extend_from_slice(&[0x80, b1, b0]),
			_ => out.extend_from_slice(&[0x08, b2, b1, b0]),
		}
	}
}

#[cfg(test)]
pub(crate) mod tests {
	use proptest::prelude::*;

	use super::*;

	const LIMIT: usize = 1 << 20;

	fn text_of(code: &[u8]) -> String {
		let mut stream = b"TIXC0100-1.0?><a>".to_vec();
		stream.extend_from_slice(code);
		stream.extend_from_slice(&[0x0e, 0]);
		let xml = String::from_utf8(decode(&stream, LIMIT).unwrap()).unwrap();
		xml.strip_prefix(&format!("{DECLARATION}<a>"))
			.unwrap()
			.strip_suffix("</a>")
			.unwrap()
			.to_owned()
	}

	#[test]
	fn spec_text_vectors() {
		let cases: &[(&[u8], &str)] = &[
			(&[0xa8, 0x5f, 0x5b, 0x1f, 0x0a], "roblem"),
			(&[0xa9, 0x47, 0x0a], "his "),
			(&[0xa0, 0xd1, 0xf5, 0xef, 0x30, 0xaa], " debug "),
			(&[0xa0, 0xaa], " "),
			(&[0xf1, 0x00, 0x00, 0xff], "10000"),
			(&[0xf5, 0xd3, 0xd0, 0xd0, 0xa2, 0xff], "5.3.0.0 "),
			(&[0xfa, 0x51, 0xc2, 0xc3, 0xd4, 0x56, 0xc7, 0xa6, 0xff], "{1,2,3.456,7}"),
			(&[0xf1, 0x25, 0xd0, 0x00, 0x00, 0x0f], "125.000000"),
			(&[0xfb, 0xff], "\u{2212}"),
			(&[0xfa, 0x0e, 0xff], "x\u{F000}"),
			(&[0x00, 0xe9], "é"),
			(&[0x81, 0x22, 0x11, 0x22, 0x2b], "∑∫"),
			(&[0x08, 0x01, 0xf6, 0x00], "\u{1F600}"),
			(&[0x0b, 0x00, 0x01, 0xf6, 0x00], "\u{1F600}"),
			(&[0xfa, 0xea, 0xff], "))]["),
		];
		for (code, want) in cases {
			assert_eq!(text_of(code), *want, "{code:02x?}");
		}
	}

	#[test]
	fn spec_worked_example_document_xml() {
		// Spec section 10 (ti_system.tns Document.xml), closed off after </swver>.
		let mut stream =
			b"TIXC0100-1.0?><doc ver=\"1.0\"><properties><product>0\x0e\x02<platform>4\x0e\x03<swver>".to_vec();
		stream.extend_from_slice(&[0xf5, 0xd3, 0xd0, 0xd0, 0xa2, 0xff]);
		stream.extend_from_slice(b"CE CAS");
		stream.extend_from_slice(&[0xa0, 0xd1, 0xf5, 0xef, 0x30, 0xaa]);
		stream.extend_from_slice(b"Win \x0e\x04\x0e\x01\x0e\x00");
		let want = format!(
			"{DECLARATION}<doc ver=\"1.0\"><properties><product>0</product><platform>4</platform>\
			 <swver>5.3.0.0 CE CAS debug Win </swver></properties></doc>"
		);
		assert_eq!(String::from_utf8(decode(&stream, LIMIT).unwrap()).unwrap(), want);
	}

	#[test]
	fn encoder_matches_spec_python_stream() {
		// Spec section 8.2: the Problem1.xml of the minimal Python document and its TIXC stream.
		let xml = format!(
			"{DECLARATION}<prob xmlns=\"urn:TI.Problem\" ver=\"1.0\" pbname=\"\"><sym></sym><card clay=\"0\" h1=\"10000\" \
			 h2=\"10000\" w1=\"10000\" w2=\"10000\"><isDummyCard>0</isDummyCard><flag>0</flag><wdgt \
			 xmlns:py=\"urn:TI.PythonEditor\" type=\"TI.PythonEditor\" ver=\"1.0\"><py:data><py:name>hello.py</py:name>\
			 <py:dirf>0</py:dirf></py:data><py:mFlags>1024</py:mFlags><py:value>10</py:value></wdgt></card></prob>"
		);
		let want =
			b"TIXC0100-1.0?><prob xmlns=\"urn:TI.Problem\" ver=\"1.0\" pbname=\"\"><sym>\x0e\x01<card clay=\"0\" \
			h1=\"10000\" h2=\"10000\" w1=\"10000\" w2=\"10000\"><isDummyCard>0\x0e\x03<flag>0\x0e\x04<wdgt \
			xmlns:py=\"urn:TI.PythonEditor\" type=\"TI.PythonEditor\" ver=\"1.0\"><py:data><py:name>hello.py\x0e\x07\
			<py:dirf>0\x0e\x08\x0e\x06<py:mFlags>1024\x0e\x09<py:value>10\x0e\x0a\x0e\x05\x0e\x02\x0e\x00";
		assert_eq!(encode(&xml).unwrap(), want.to_vec());
		assert_eq!(decode(want, LIMIT).unwrap(), xml.as_bytes());
	}

	#[test]
	fn referenced_start_tags_and_implicit_close() {
		// Repeats of <b> as 0x0C references: with attributes, empty, and with the implicit '>'.
		let stream = b"TIXC0100-1.0?><a><b>x\x0e\x01\x0c\x01 k=\"v\">y\x0e\x01\x0c\x01/>\x0c\x01z\x0e\x01\x0e\x00";
		let want = format!("{DECLARATION}<a><b>x</b><b k=\"v\">y</b><b/><b>z</b></a>");
		assert_eq!(String::from_utf8(decode(stream, LIMIT).unwrap()).unwrap(), want);
	}

	#[test]
	fn attribute_references_and_empty_element_close() {
		let stream = b"TIXC0100-1.0?><a k=\"1\"><b\x0f\x002\"\x0e\x01\x0e\x00";
		let want = format!("{DECLARATION}<a k=\"1\"><b k=\"2\"></b></a>");
		assert_eq!(String::from_utf8(decode(stream, LIMIT).unwrap()).unwrap(), want);
	}

	#[test]
	fn cdata_and_literal_close_are_verbatim() {
		let stream = "TIXC0100-1.0?><a><![CDATA[<x> & ünï]]></a>".as_bytes();
		let want = format!("{DECLARATION}<a><![CDATA[<x> & ünï]]></a>");
		assert_eq!(String::from_utf8(decode(stream, LIMIT).unwrap()).unwrap(), want);
	}

	#[test]
	fn dictionary_is_capped_at_256() {
		let mut xml = format!("{DECLARATION}<r>");
		for i in 0..300 {
			xml.push_str(&format!("<e{i}>{i}</e{i}>"));
		}
		xml.push_str("</r>");
		let stream = encode(&xml).unwrap();
		// Names past the cap are closed literally.
		assert!(stream.windows(7).any(|w| w == b"</e299>"));
		assert!(!stream.windows(6).any(|w| w == b"</e10>"));
		assert_eq!(decode(&stream, LIMIT).unwrap(), xml.as_bytes());
	}

	#[test]
	fn malformed_streams_are_errors() {
		let bad: &[&[u8]] = &[
			b"",
			b"TIXC",
			b"TIXC0100-1.0",
			b"TIXC0100-1.0?><a>\x0e\x05",
			b"TIXC0100-1.0?>\x0c",
			b"TIXC0100-1.0?><a>\x01",
			b"TIXC0100-1.0?><a>\x08\x00",
			b"TIXC0100-1.0?><a>\x81\x00\x41",
			b"TIXC0100-1.0?><a>\xa1",
			b"TIXC0100-1.0?><a>\x10",
			b"TIXC0100-1.0?><a>\x9f",
			b"TIXC0100-1.0?><a k=\"x",
			b"TIXC0100-1.0?><a k>",
			b"TIXC0100-1.0?><a\x0f\x00\"x\">",
			b"TIXC0100-1.0?><a>\x80\xd8\x00",
			b"TIXC0100-1.0?><a>\x0b\x00\x11\x00\x00",
			b"TIXC0100-1.0?><![CDATA[x",
			b"TIXC0100-1.0?></a",
			b"TIXC0100-1.0?><>",
			b"TIXC0100-1.0?><a/x",
			b"TIXC0100-1.0?><a k=\"\x0c\x00\">",
		];
		for stream in bad {
			assert!(decode(stream, LIMIT).is_err(), "{:?}", String::from_utf8_lossy(stream));
		}
	}

	#[test]
	fn expansion_is_capped() {
		// 2-byte close references to a long name: a TIXC-level bomb.
		let mut stream = b"TIXC0100-1.0?><".to_vec();
		stream.extend(std::iter::repeat_n(b'n', 4000));
		stream.push(b'>');
		for _ in 0..10_000 {
			stream.extend_from_slice(&[0x0e, 0]);
		}
		assert!(matches!(decode(&stream, 1 << 20), Err(Error::TooLarge { limit, .. }) if limit == 1 << 20));
	}

	#[test]
	fn encoder_rejects_unsupported_xml() {
		for bad in ["<a/>", "<?xml version=\"1.0\"?><a/>"] {
			assert!(encode(bad).is_err());
		}
		for bad in [
			"<!-- c --><a/>",
			"<!DOCTYPE a><a/>",
			"<?pi?><a/>",
			"<a k='v'/>",
			"<a",
			"<a k=\"v></a>",
			"<a/",
			"<![CDATA[x",
		] {
			assert!(encode(&format!("{DECLARATION}{bad}")).is_err(), "{bad}");
		}
	}

	/// Packs `s` as one letter (or math) run; test-only, writers never pack.
	fn pack(s: &str, table: &[&str; 32], lead: u8, end: u8, shift: u8) -> Option<Vec<u8>> {
		let mut codes = Vec::new();
		let mut rest = s;
		while !rest.is_empty() {
			let (i, sym) = table
				.iter()
				.enumerate()
				.filter(|(i, t)| !t.is_empty() && *i as u8 != end && *i as u8 != shift && rest.starts_with(**t))
				.max_by_key(|(_, t)| t.len())?;
			if i >= 16 {
				codes.push(shift);
			}
			codes.push((i % 16) as u8);
			rest = &rest[sym.len()..];
		}
		codes.push(end);
		let mut out = vec![lead | codes[0]];
		for pair in codes[1..].chunks(2) {
			out.push(pair[0] << 4 | pair.get(1).copied().unwrap_or(0));
		}
		Some(out)
	}

	pub(crate) fn xml_tree() -> impl Strategy<Value = String> {
		let name = "[a-zA-Z_][a-zA-Z0-9_.:-]{0,6}";
		let text = prop_oneof![
			"[^<&\"]{0,12}",
			"[ -~]{0,12}".prop_map(|s| s.replace(['<', '&', '"'], "")),
			"\\PC{0,8}".prop_map(|s| s.replace(['<', '&', '"'], "")),
			"[^]]{0,10}".prop_map(|s| format!("<![CDATA[{s}]]>")),
		];
		let leaf = (name, proptest::collection::vec((name, "[^<&\"]{0,6}"), 0..3), text).prop_map(|(n, attrs, t)| {
			let attrs: String = attrs.iter().map(|(k, v)| format!(" {k}=\"{v}\"")).collect();
			if t.is_empty() {
				format!("<{n}{attrs}/>")
			} else {
				format!("<{n}{attrs}>{t}</{n}>")
			}
		});
		leaf.prop_recursive(4, 64, 6, move |inner| {
			(name, proptest::collection::vec(inner, 0..6)).prop_map(|(n, kids)| format!("<{n}>{}</{n}>", kids.concat()))
		})
	}

	proptest! {
		#[test]
		fn encode_decode_round_trip(body in xml_tree()) {
			let xml = format!("{DECLARATION}{body}");
			let stream = encode(&xml).unwrap();
			prop_assert_eq!(decode(&stream, LIMIT).unwrap(), xml.into_bytes());
		}

		#[test]
		fn any_text_round_trips(text in "\\PC*", ctrl in proptest::collection::vec(0u32..0x20, 0..4)) {
			let mut t: String = text.replace(['<', '"'], "");
			t.extend(ctrl.iter().filter_map(|&c| char::from_u32(c)));
			let xml = format!("{DECLARATION}<a k=\"{t}\">{t}</a>");
			prop_assert_eq!(decode(&encode(&xml).unwrap(), LIMIT).unwrap(), xml.into_bytes());
		}

		#[test]
		fn packed_runs_decode(letters in "[ etaionsrhlcdumfpgybwvkxqjz,.']{0,40}", math in "[0-9,.x; (){}\\[\\]^+*/-]{0,40}") {
			let l = pack(&letters, &LETTERS, 0xa0, 0xa, 0xf).unwrap();
			prop_assert_eq!(text_of(&l), letters);
			let m = pack(&math, &MATH, 0xf0, 0xf, 0xa).unwrap();
			prop_assert_eq!(text_of(&m), math);
		}

		#[test]
		fn random_streams_never_panic(body in proptest::collection::vec(any::<u8>(), 0..400)) {
			let mut stream = b"TIXC0100-1.0?>".to_vec();
			stream.extend_from_slice(&body);
			let _ = decode(&stream, 4096);
		}

		#[test]
		fn mutated_streams_never_panic(body in xml_tree(), flips in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..8)) {
			let mut stream = encode(&format!("{DECLARATION}{body}")).unwrap();
			for (at, v) in flips {
				let i = at % stream.len();
				stream[i] = v;
			}
			let _ = decode(&stream, 1 << 16);
		}
	}
}
