//! Raw, lossless access for editors: the container as ordered entries, written back byte for byte.

use crate::container::{self, Entry, METHOD_DEFLATE, METHOD_STORED, METHOD_TI, ZipAttributes};
use crate::crypto::{HEADER_LEN, LUNA_HEADER, open_header};
use crate::read::{MAX_ENTRY, expand};
use crate::{Document, Error, tixc, writer};

/// A `.tns` document as its container holds it: the version stamp and the entries in file order.
///
/// [`Package::write`] emits every entry's stored bytes and fields verbatim, in the canonical layout of spec
/// sections 2.2 and 2.3 (no extra fields, comments or gaps between records). A document already in that layout,
/// as every known TI- and Luna-written one is, therefore comes back byte for byte when nothing was changed, and
/// an edit changes only the edited entries' records (and the offsets after them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
	/// The 4 bytes after `*TIMLP`, e.g. `b"0601"` (spec section 2.4); `None` for a plain ZIP (pre-OS-1.2).
	pub version: Option<[u8; 4]>,
	/// The entries in file order. `Document.xml` comes first in every document (spec section 2.6).
	pub entries: Vec<RawEntry>,
}

/// One container entry, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawEntry {
	/// Flat entry name, e.g. `Problem1.xml` or `hello.py`.
	pub name: String,
	/// ZIP method: [`METHOD_TI`] (deflated TIXC XML encrypted under a `TIEN` header, the only encryption a
	/// document uses), [`METHOD_DEFLATE`] or [`METHOD_STORED`]. Other methods are kept but cannot be decoded.
	pub method: u16,
	/// The ZIP fields without content meaning: versions, flags, DOS time and date, file attributes.
	pub attributes: ZipAttributes,
	/// CRC-32 as stored (spec section 2.5).
	pub crc: u32,
	/// Uncompressed size as stored; never trusted for allocation.
	pub uncompressed_size: u32,
	/// The stored payload. For method 13: the 40-byte `TIEN` header, then the ciphertext.
	pub stored: Vec<u8>,
}

impl Package {
	/// Reads a document's entries without building a model.
	///
	/// It accepts exactly what [`Document::read`] accepts: every entry is decoded once under the same caps (32 MiB
	/// per entry, [`crate::MAX_XML`] for the XML, [`crate::MAX_TOTAL`] in total), damaged entries are errors and
	/// protected documents are refused.
	///
	/// # Errors
	/// As [`Document::read`].
	pub fn read(data: &[u8]) -> Result<Package, Error> {
		// The checks (caps, damage, protection); the model itself is not needed.
		Document::read(data)?;
		let archive = container::parse(data)?;
		Ok(Package {
			version: archive.version,
			entries: archive
				.entries
				.into_iter()
				.map(|e| RawEntry {
					name: e.name,
					method: e.method,
					attributes: e.attrs,
					crc: e.crc,
					uncompressed_size: e.uncompressed_size,
					stored: e.payload.to_vec(),
				})
				.collect(),
		})
	}

	/// Writes the document: `*TIMLP` + version on the first entry and a `TIPD` end record, or a plain ZIP when
	/// `version` is `None`.
	///
	/// # Errors
	/// [`Error::InvalidInput`] for an empty, dot or path-like entry name, more than 65535 entries, or a document
	/// past 4 GiB.
	pub fn write(&self) -> Result<Vec<u8>, Error> {
		let entries = self
			.entries
			.iter()
			.map(|e| {
				container::check_name(&e.name).map_err(|r| Error::InvalidInput(format!("{:?}: {r}", e.name)))?;
				Ok(e.as_entry())
			})
			.collect::<Result<Vec<_>, Error>>()?;
		container::write(self.version.as_ref(), &entries)
	}
}

impl RawEntry {
	/// A new method 13 XML entry with TI's attribute values; see [`RawEntry::set_xml`].
	///
	/// # Errors
	/// As [`RawEntry::set_xml`], and [`Error::InvalidInput`] for an empty, dot or path-like name.
	pub fn new_xml(name: &str, xml: &str, header: Option<[u8; 40]>) -> Result<RawEntry, Error> {
		let mut e = RawEntry::empty(name)?;
		e.set_xml(xml, header)?;
		Ok(e)
	}

	/// A new deflated entry with TI's attribute values; see [`RawEntry::set_file`].
	///
	/// # Errors
	/// As [`RawEntry::set_file`], and [`Error::InvalidInput`] for an empty, dot or path-like name.
	pub fn new_file(name: &str, data: &[u8]) -> Result<RawEntry, Error> {
		let mut e = RawEntry::empty(name)?;
		e.set_file(data)?;
		Ok(e)
	}

	/// Replaces the contents with `xml` as a method 13 entry: TIXC with the writer subset (spec section 4.5),
	/// DEFLATE, then encryption under a `TIEN` header (spec section 8.1). Name and attributes are kept; CRC and
	/// size follow TI's convention (of the XML).
	///
	/// `header` picks the keys: `None` uses the fixed header nspire-tns writers use (spec section 3.6); `Some`
	/// reuses a header, normally the entry's own [`RawEntry::cipher_header`] so an edited entry keeps TI's keys.
	///
	/// # Errors
	/// [`Error::InvalidInput`] if `xml` cannot be TIXC-encoded (see [`tixc_encode`]), [`Error::TooLarge`] past the
	/// 32 MiB reader cap, [`Error::Entry`] if `header` does not decrypt to a `TIEN` header.
	pub fn set_xml(&mut self, xml: &str, header: Option<[u8; 40]>) -> Result<(), Error> {
		let size = self.checked_size(xml.len())?;
		let header = header.unwrap_or(LUNA_HEADER);
		let keys = open_header(&header, &self.name)?;
		self.stored = writer::xml_payload(xml, &header, &keys)?;
		self.method = METHOD_TI;
		self.crc = crc32fast::hash(xml.as_bytes());
		self.uncompressed_size = size;
		Ok(())
	}

	/// Replaces the contents with `data`, deflated (method 8). Name and attributes are kept.
	///
	/// # Errors
	/// [`Error::TooLarge`] past the 32 MiB reader cap.
	pub fn set_file(&mut self, data: &[u8]) -> Result<(), Error> {
		let size = self.checked_size(data.len())?;
		self.stored = miniz_oxide::deflate::compress_to_vec(data, 6);
		self.method = METHOD_DEFLATE;
		self.crc = crc32fast::hash(data);
		self.uncompressed_size = size;
		Ok(())
	}

	/// The expanded contents: for an XML entry the XML exactly as decoded from TIXC, otherwise the file's bytes.
	///
	/// # Errors
	/// [`Error::TooLarge`] past 32 MiB, [`Error::Entry`] or [`Error::Tixc`] for damaged data or an unknown method.
	pub fn decode(&self) -> Result<Vec<u8>, Error> {
		expand(&self.as_entry(), MAX_ENTRY)
	}

	/// [`RawEntry::decode`] as text: the XML of an XML entry, byte for byte as decoded.
	///
	/// # Errors
	/// As [`RawEntry::decode`], and [`Error::Entry`] if the contents are not UTF-8.
	pub fn xml(&self) -> Result<String, Error> {
		String::from_utf8(self.decode()?).map_err(|_| Error::entry(&self.name, "contents are not UTF-8"))
	}

	/// The 40-byte `TIEN` header of a method 13 entry (its per-entry keys, spec section 3.2); `None` for other
	/// methods.
	pub fn cipher_header(&self) -> Option<[u8; 40]> {
		self.stored
			.first_chunk::<HEADER_LEN>()
			.filter(|_| self.method == METHOD_TI)
			.copied()
	}

	fn empty(name: &str) -> Result<RawEntry, Error> {
		container::check_name(name).map_err(|r| Error::InvalidInput(format!("{name:?}: {r}")))?;
		Ok(RawEntry {
			name: name.to_owned(),
			method: METHOD_STORED,
			attributes: ZipAttributes::default(),
			crc: 0,
			uncompressed_size: 0,
			stored: Vec::new(),
		})
	}

	/// Contents past the reader cap would make a document this crate refuses to open.
	fn checked_size(&self, len: usize) -> Result<u32, Error> {
		match u32::try_from(len) {
			Ok(n) if len <= MAX_ENTRY => Ok(n),
			_ => Err(Error::TooLarge {
				entry: self.name.clone(),
				limit: MAX_ENTRY,
			}),
		}
	}

	fn as_entry(&self) -> Entry<'_> {
		Entry {
			name: self.name.clone(),
			method: self.method,
			attrs: self.attributes,
			crc: self.crc,
			uncompressed_size: self.uncompressed_size,
			payload: &self.stored,
		}
	}
}

/// Encodes XML text as a TIXC0100 stream with the writer subset of spec section 4.5, and checks the result by
/// decoding it.
///
/// `xml` must start with `<?xml version="1.0" encoding="UTF-8" ?>` (what [`tixc_decode`] and
/// [`RawEntry::xml`] produce) and hold no comments, DOCTYPE or processing instructions; attribute values are
/// double-quoted with one space before each attribute.
///
/// # Errors
/// [`Error::InvalidInput`] for XML outside that subset.
pub fn tixc_encode(xml: &str) -> Result<Vec<u8>, Error> {
	let stream = tixc::encode(xml)?;
	if tixc::decode(&stream, xml.len()).ok().as_deref() != Some(xml.as_bytes()) {
		return Err(Error::InvalidInput("TIXC self-check failed".into()));
	}
	Ok(stream)
}

/// Expands a TIXC0100 stream to XML text (spec section 4), declaration included.
///
/// Untrusted input is safe: every reference and multi-byte code is bounds-checked and the output is capped at
/// 32 MiB.
///
/// # Errors
/// [`Error::Tixc`] for a malformed stream, [`Error::TooLarge`] past the cap, [`Error::InvalidInput`] if the
/// result is not UTF-8.
pub fn tixc_decode(stream: &[u8]) -> Result<String, Error> {
	String::from_utf8(tixc::decode(stream, MAX_ENTRY)?)
		.map_err(|_| Error::InvalidInput("TIXC stream expands to text that is not UTF-8".into()))
}

#[cfg(test)]
mod tests {
	use proptest::prelude::*;

	use super::*;
	use crate::crypto::{EntryKeys, seal_header};
	use crate::tests::{
		CALCULATOR, LUA_TI, Seal, card, corpus, data_part, doc_xml, package, prob_xml, rich_document, sample_files,
		xml_part,
	};
	use crate::tixc::DECLARATION;
	use crate::tixc::tests::xml_tree;
	use crate::{PageContent, python_program};

	/// Inserts attribute `edit<n>` holding `text` into the root element: a valid edit of any document XML.
	fn edit(xml: &str, n: usize, text: &str) -> String {
		let body = &xml[DECLARATION.len()..];
		let at = DECLARATION.len() + body.find([' ', '>', '/']).expect("root element");
		let value = text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;");
		format!("{} edit{n}=\"{value}\"{}", &xml[..at], &xml[at..])
	}

	fn ti_header(seed: u32) -> [u8; 40] {
		seal_header(&EntryKeys {
			key: [seed as u8 | 1; 24],
			seed,
			period: 0x400,
		})
	}

	#[test]
	fn unedited_documents_write_back_identically() {
		for doc in corpus() {
			assert_eq!(Package::read(&doc).unwrap().write().unwrap(), doc);
		}
	}

	#[test]
	fn read_exposes_entries() {
		let tns = python_program("hello", "print('hi')\n").unwrap();
		let pkg = Package::read(&tns).unwrap();
		assert_eq!(pkg.version, Some(*b"0500"));
		let names: Vec<_> = pkg.entries.iter().map(|e| e.name.as_str()).collect();
		assert_eq!(names, ["Document.xml", "Problem1.xml", "hello.py"]);
		let problem = &pkg.entries[1];
		assert_eq!(problem.method, METHOD_TI);
		assert_eq!(problem.attributes, ZipAttributes::default());
		assert_eq!(problem.cipher_header(), Some(LUNA_HEADER));
		let xml = problem.xml().unwrap();
		assert!(xml.starts_with(DECLARATION));
		assert!(xml.contains("<py:name>hello.py</py:name>"));
		assert_eq!(problem.crc, crc32fast::hash(xml.as_bytes()));
		let py = &pkg.entries[2];
		assert_eq!((py.method, py.cipher_header()), (METHOD_DEFLATE, None));
		assert_eq!(py.decode().unwrap(), b"print('hi')\n");
	}

	#[test]
	fn read_keeps_attributes_and_ti_headers() {
		let tns = rich_document(Seal::Ti(9));
		let archive = container::parse(&tns).unwrap();
		let odd = ZipAttributes {
			version_needed: 10,
			made_by: 0x031e,
			flags: 0x0800,
			time: 0x6a3c,
			date: 0x5a8f,
			internal: 0,
			external: 0x81a4_0000,
		};
		let entries: Vec<_> = archive
			.entries
			.iter()
			.enumerate()
			.map(|(i, e)| Entry {
				attrs: if i % 2 == 0 { odd } else { e.attrs },
				..e.clone()
			})
			.collect();
		let data = container::write(Some(b"0601"), &entries).unwrap();
		let pkg = Package::read(&data).unwrap();
		assert_eq!(pkg.entries[0].attributes, odd);
		assert_eq!(pkg.entries[1].attributes, ZipAttributes::default());
		let headers: Vec<_> = pkg.entries[..3].iter().map(|e| e.cipher_header().unwrap()).collect();
		assert!(headers[0] != headers[1] && headers[1] != headers[2] && headers[0] != LUNA_HEADER);
		assert_eq!(pkg.write().unwrap(), data);
	}

	#[test]
	fn read_refuses_what_document_read_refuses() {
		let lua_cry = LUA_TI.replace("<sc:cry>0</sc:cry>", "<sc:cry>1</sc:cry>");
		let protected = package(&[
			xml_part("Document.xml", &doc_xml("", 1), Seal::Luna, 0),
			xml_part("Problem1.xml", &prob_xml("", &card(&lua_cry)), Seal::Luna, 1),
		]);
		assert!(matches!(Package::read(&protected), Err(Error::Protected { .. })));
		assert!(matches!(Package::read(b"not a document"), Err(Error::NotTns(_))));
		let tns = python_program("t", "1\n").unwrap();
		assert!(Package::read(&tns[..tns.len() - 1]).is_err());
	}

	#[test]
	fn plain_zip_round_trips() {
		let tns = package(&[
			data_part("Document.xml", doc_xml("", 1).as_bytes()),
			data_part("Problem1.xml", prob_xml("", &card(CALCULATOR)).as_bytes()),
		]);
		let mut zip = b"PK\x03\x04".to_vec();
		zip.extend_from_slice(&tns[10..]);
		let eocd = zip.len() - 22;
		zip[eocd..eocd + 4].copy_from_slice(b"PK\x05\x06");
		// Offsets lose the 6 bytes the *TIMLP signature took.
		let cd = u32::from_le_bytes(zip[eocd + 16..eocd + 20].try_into().unwrap()) - 6;
		zip[eocd + 16..eocd + 20].copy_from_slice(&cd.to_le_bytes());
		let second = cd as usize + 46 + "Document.xml".len() + 42;
		let local = u32::from_le_bytes(zip[second..second + 4].try_into().unwrap()) - 6;
		zip[second..second + 4].copy_from_slice(&local.to_le_bytes());
		let pkg = Package::read(&zip).unwrap();
		assert_eq!(pkg.version, None);
		assert_eq!(pkg.entries[1].xml().unwrap(), prob_xml("", &card(CALCULATOR)));
		assert_eq!(pkg.write().unwrap(), zip);
	}

	#[test]
	fn bad_names_are_refused() {
		let mut pkg = Package::read(&python_program("t", "1\n").unwrap()).unwrap();
		for bad in ["", "..", "a/b", "C:x", "a\nb"] {
			pkg.entries[2].name = bad.into();
			assert!(matches!(pkg.write(), Err(Error::InvalidInput(_))), "{bad:?}");
			assert!(
				matches!(RawEntry::new_file(bad, b""), Err(Error::InvalidInput(_))),
				"{bad:?}"
			);
			assert!(matches!(
				RawEntry::new_xml(bad, &format!("{DECLARATION}<a/>"), None),
				Err(Error::InvalidInput(_))
			));
		}
	}

	#[test]
	fn set_xml_keeps_or_replaces_the_header() {
		let tns = rich_document(Seal::Ti(3));
		let original = Package::read(&tns).unwrap();
		let mut pkg = original.clone();
		let entry = &mut pkg.entries[1];
		let ti = entry.cipher_header().unwrap();
		let edited = entry
			.xml()
			.unwrap()
			.replacen("<sym>", "<sym><e t=\"1\" f=\"0\"><n>zz</n><v>{1.}</v></e>", 1);
		entry.set_xml(&edited, entry.cipher_header()).unwrap();
		assert_eq!(entry.cipher_header(), Some(ti));
		assert_eq!(entry.xml().unwrap(), edited);
		assert_eq!(entry.crc, crc32fast::hash(edited.as_bytes()));
		assert_eq!(entry.uncompressed_size as usize, edited.len());
		assert_eq!(entry.attributes, original.entries[1].attributes);
		entry.set_xml(&edited, None).unwrap();
		assert_eq!(entry.cipher_header(), Some(LUNA_HEADER));
		assert_eq!(entry.xml().unwrap(), edited);

		let written = pkg.write().unwrap();
		let back = Package::read(&written).unwrap();
		assert_eq!(back.entries[1].xml().unwrap(), edited);
		for i in [0, 2, 3, 4, 5, 6] {
			assert_eq!(back.entries[i], original.entries[i]);
		}
		let doc = Document::read(&written).unwrap();
		assert_eq!(doc.problems[0].variables[0].name, "zz");
	}

	#[test]
	fn set_xml_errors() {
		let mut e = RawEntry::new_xml("Problem1.xml", &prob_xml("", ""), None).unwrap();
		assert!(matches!(e.set_xml("<a/>", None), Err(Error::InvalidInput(_))));
		let comment = format!("{DECLARATION}<!-- c --><a/>");
		assert!(matches!(e.set_xml(&comment, None), Err(Error::InvalidInput(_))));
		let xml = format!("{DECLARATION}<a/>");
		assert!(matches!(e.set_xml(&xml, Some([0; 40])), Err(Error::Entry { .. })));
		let huge = format!("{DECLARATION}<a>{}</a>", "x".repeat(MAX_ENTRY));
		assert!(matches!(e.set_xml(&huge, None), Err(Error::TooLarge { .. })));
		assert!(matches!(e.set_file(huge.as_bytes()), Err(Error::TooLarge { .. })));
		// A failed edit leaves the entry as it was.
		assert_eq!(e.xml().unwrap(), prob_xml("", ""));
	}

	#[test]
	fn file_entries() {
		let mut e = RawEntry::new_file("data.bin", b"\xff\x01binary").unwrap();
		assert_eq!((e.method, e.attributes), (METHOD_DEFLATE, ZipAttributes::default()));
		assert_eq!((e.crc, e.uncompressed_size), (crc32fast::hash(b"\xff\x01binary"), 8));
		assert_eq!(e.decode().unwrap(), b"\xff\x01binary");
		assert!(matches!(e.xml(), Err(Error::Entry { .. })));
		e.attributes.time = 0x1234;
		e.set_file("print(2)\n".as_bytes()).unwrap();
		assert_eq!(e.attributes.time, 0x1234);
		assert_eq!(e.xml().unwrap(), "print(2)\n");
		let mut odd = e.clone();
		odd.method = 99;
		assert!(matches!(odd.decode(), Err(Error::Entry { .. })));
	}

	#[test]
	fn new_entries_extend_a_document() {
		let mut pkg = Package::read(&python_program("p", "x = 1\n").unwrap()).unwrap();
		let problem = prob_xml("", &card(CALCULATOR));
		pkg.entries
			.insert(2, RawEntry::new_xml("Problem2.xml", &problem, None).unwrap());
		pkg.entries.push(RawEntry::new_file("q.py", b"y = 2\n").unwrap());
		let doc = Document::read(&pkg.write().unwrap()).unwrap();
		assert_eq!(doc.problems.len(), 2);
		assert!(matches!(
			doc.problems[1].pages[0].panes[0].content,
			PageContent::Calculator(_)
		));
		assert_eq!(doc.attachment("q.py").unwrap().data, b"y = 2\n");
	}

	#[test]
	fn tixc_functions() {
		// Spec section 10: TI's own stream with packed runs and dictionary closes.
		let mut stream =
			b"TIXC0100-1.0?><doc ver=\"1.0\"><properties><product>0\x0e\x02<platform>4\x0e\x03<swver>".to_vec();
		stream.extend_from_slice(&[0xf5, 0xd3, 0xd0, 0xd0, 0xa2, 0xff]);
		stream.extend_from_slice(b"CE\x0e\x04\x0e\x01\x0e\x00");
		let xml = tixc_decode(&stream).unwrap();
		assert_eq!(
			xml,
			format!(
				"{DECLARATION}<doc ver=\"1.0\"><properties><product>0</product><platform>4</platform><swver>5.3.0.0 \
				 CE</swver></properties></doc>"
			)
		);
		let ours = tixc_encode(&xml).unwrap();
		assert!(ours.starts_with(b"TIXC0100-1.0?><doc ver=\"1.0\">"));
		assert_eq!(tixc_decode(&ours).unwrap(), xml);
		assert!(matches!(tixc_encode("<a/>"), Err(Error::InvalidInput(_))));
		assert!(matches!(tixc_decode(b"junk"), Err(Error::Tixc { .. })));
		assert!(matches!(
			tixc_decode(b"TIXC0100-1.0?><a>\x0e\x07"),
			Err(Error::Tixc { .. })
		));
		let mut bomb = b"TIXC0100-1.0?><".to_vec();
		bomb.extend(std::iter::repeat_n(b'n', 60_000));
		bomb.push(b'>');
		bomb.extend(std::iter::repeat_n([0x0e, 0], 600).flatten());
		assert!(matches!(
			tixc_decode(&bomb),
			Err(Error::TooLarge { limit: MAX_ENTRY, .. })
		));
		// CDATA is copied verbatim, so it can smuggle bytes that are not UTF-8.
		assert!(matches!(
			tixc_decode(b"TIXC0100-1.0?><a><![CDATA[\xff]]></a>"),
			Err(Error::InvalidInput(_))
		));
	}

	proptest! {
		#![proptest_config(ProptestConfig::with_cases(256))]

		#[test]
		fn xml_entries_round_trip(body in xml_tree(), seed in any::<u32>(), keep in any::<bool>()) {
			let xml = format!("{DECLARATION}{body}");
			let header = keep.then(|| ti_header(seed));
			let e = RawEntry::new_xml("Problem1.xml", &xml, header).unwrap();
			prop_assert_eq!(e.xml().unwrap(), xml);
			prop_assert_eq!(e.cipher_header().unwrap(), header.unwrap_or(LUNA_HEADER));
			prop_assert_eq!(tixc_decode(&tixc_encode(&e.xml().unwrap()).unwrap()).unwrap(), e.xml().unwrap());
		}

		#[test]
		fn file_entries_round_trip(data in proptest::collection::vec(any::<u8>(), 0..4096)) {
			prop_assert_eq!(RawEntry::new_file("f.bin", &data).unwrap().decode().unwrap(), data);
		}

		#[test]
		fn random_edits(edits in proptest::collection::vec((0..7usize, any::<bool>(), "\\PC{0,24}"), 0..6)) {
			let original = Package::read(&rich_document(Seal::Ti(11))).unwrap();
			let mut pkg = original.clone();
			let mut want: Vec<Option<(Vec<u8>, bool)>> = vec![None; pkg.entries.len()];
			for (n, (i, keep, text)) in edits.into_iter().enumerate() {
				let e = &mut pkg.entries[i];
				let content = if e.method == METHOD_TI {
					let xml = edit(&e.xml().unwrap(), n, &text);
					let header = if keep { e.cipher_header() } else { None };
					e.set_xml(&xml, header).unwrap();
					xml.into_bytes()
				} else {
					e.set_file(text.as_bytes()).unwrap();
					text.into_bytes()
				};
				// A later edit with a fresh header replaces TI's keys for good.
				let kept = keep && want[i].as_ref().is_none_or(|(_, k)| *k);
				want[i] = Some((content, kept));
			}
			let written = pkg.write().unwrap();
			let back = Package::read(&written).unwrap();
			prop_assert_eq!(back.write().unwrap(), written);
			for (i, w) in want.iter().enumerate() {
				let (b, o) = (&back.entries[i], &original.entries[i]);
				match w {
					None => prop_assert_eq!(b, o),
					Some((content, kept)) => {
						prop_assert_eq!(&b.decode().unwrap(), content);
						prop_assert_eq!(&b.attributes, &o.attributes);
						if b.method == METHOD_TI {
							let header = if *kept { o.cipher_header() } else { Some(LUNA_HEADER) };
							prop_assert_eq!(b.cipher_header(), header);
						}
					}
				}
			}
		}
	}

	/// Every `.tns` below `$NSPIRE_TNS_SAMPLES`: written back unedited it is byte-identical, and every entry,
	/// edited (XML: with TI's header and with the writer's), decodes to the edit while all others stay identical.
	#[test]
	#[ignore = "needs NSPIRE_TNS_SAMPLES=<folder of .tns documents>"]
	fn real_documents_raw() {
		let mut failures = Vec::new();
		let (mut files, mut edits) = (0, 0);
		for path in sample_files() {
			let name = path.display().to_string();
			let data = std::fs::read(&path).unwrap();
			let pkg = match Package::read(&data) {
				Ok(p) => p,
				Err(Error::Protected { reason }) => {
					eprintln!("{name}: protected ({reason})");
					continue;
				}
				Err(e) => {
					failures.push(format!("{name}: {e}"));
					continue;
				}
			};
			files += 1;
			if pkg.write().ok().as_deref() != Some(&data[..]) {
				failures.push(format!("{name}: unedited write differs"));
			}
			for i in 0..pkg.entries.len() {
				let e = &pkg.entries[i];
				let variants: Vec<(Vec<u8>, Option<[u8; 40]>)> = if e.method == METHOD_TI {
					let xml = e.xml().unwrap();
					// The decoded XML itself must also re-encode.
					if RawEntry::new_xml(&e.name, &xml, None)
						.and_then(|n| n.xml())
						.ok()
						.as_deref()
						!= Some(&xml)
					{
						failures.push(format!("{name}: {} does not re-encode", e.name));
					}
					let edited = edit(&xml, 0, "zażółć ∑ <&> \u{1F600}");
					vec![
						(edited.clone().into_bytes(), e.cipher_header()),
						(edited.into_bytes(), None),
					]
				} else {
					let mut data = e.decode().unwrap();
					data.extend_from_slice(b"\n# edited\n");
					vec![(data, None)]
				};
				for (content, header) in variants {
					edits += 1;
					let mut edited = pkg.clone();
					let entry = &mut edited.entries[i];
					let set = match std::str::from_utf8(&content) {
						Ok(xml) if entry.method == METHOD_TI => entry.set_xml(xml, header),
						_ => entry.set_file(&content),
					};
					if let Err(err) = set {
						failures.push(format!("{name}: {} edit refused: {err}", e.name));
						continue;
					}
					let back = match edited.write().and_then(|w| Package::read(&w)) {
						Ok(b) => b,
						Err(err) => {
							failures.push(format!("{name}: {} edited document unreadable: {err}", e.name));
							continue;
						}
					};
					if back.entries[i].decode().ok().as_ref() != Some(&content) {
						failures.push(format!("{name}: {} edit does not decode back", e.name));
					}
					if e.method == METHOD_TI && back.entries[i].cipher_header() != header.or(Some(LUNA_HEADER)) {
						failures.push(format!("{name}: {} header not as chosen", e.name));
					}
					if (0..pkg.entries.len()).any(|j| j != i && back.entries[j] != pkg.entries[j]) {
						failures.push(format!("{name}: editing {} changed another entry", e.name));
					}
				}
			}
		}
		eprintln!("{files} documents written back unedited; {edits} single-entry edits checked");
		assert!(failures.is_empty(), "{failures:#?}");
	}
}
