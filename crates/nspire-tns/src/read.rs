//! Reading: container, entries, XML, model.

use std::cell::Cell;

use miniz_oxide::inflate::TINFLStatus;

use crate::container::{self, Entry, METHOD_DEFLATE, METHOD_STORED, METHOD_TI};
use crate::crypto::{EntryKeys, HEADER_LEN, apply_keystream, open_header};
use crate::model::{Attachment, Document};
use crate::{Error, parse, tixc};

/// Largest expansion of one entry (TI's largest XML in the corpus is 633 KB).
pub const MAX_ENTRY: usize = 32 << 20;
/// Largest expansion of all entries of a document together, in bytes: [`Document::read`] and [`Package::read`]
/// refuse more. It only stops a file that expands without end; a page of photos stays far below it.
///
/// [`Package::read`]: crate::Package::read
pub const MAX_TOTAL: usize = 1 << 30;
/// Largest expansion of `Document.xml` and all problems together, in bytes, within [`MAX_TOTAL`]. XML takes many
/// times its size in memory; 20 full spreadsheets fit.
pub const MAX_XML: usize = 128 << 20;

impl Document {
	/// Decodes a `.tns` document (or a pre-OS-1.2 plain ZIP one).
	///
	/// Untrusted input is safe: every offset is checked, expansion is capped at 32 MiB per entry, [`MAX_XML`] for
	/// the XML and [`MAX_TOTAL`] in total, and XML with a DTD is refused. Checksum mismatches are reported in
	/// [`Document::warnings`], not rejected, because the handheld does not check them either.
	///
	/// # Errors
	/// [`Error::Protected`] for protected documents, [`Error::TooLarge`] past the caps, and
	/// [`Error::NotTns`], [`Error::Container`] or [`Error::Entry`] for damaged input.
	pub fn read(data: &[u8]) -> Result<Document, Error> {
		let archive = container::parse(data)?;
		let (mut xml, mut files) = (MAX_XML, MAX_TOTAL - MAX_XML);
		let mut warnings = Vec::new();
		let doc_entry = archive
			.entries
			.iter()
			.find(|e| e.name == "Document.xml")
			.ok_or_else(|| Error::NotTns("no Document.xml entry".into()))?;
		let work = Cell::new(parse::MAX_WORK);
		let info = parse::document(&utf8(take(doc_entry, &mut xml, &mut warnings)?, "Document.xml")?, &work)?;

		let mut problems: Vec<(u32, &Entry<'_>)> = archive
			.entries
			.iter()
			.filter_map(|e| problem_number(&e.name).map(|n| (n, e)))
			.collect();
		problems.sort_by_key(|(n, _)| *n);
		let mut attachments = Vec::new();
		for e in archive
			.entries
			.iter()
			.filter(|e| e.name != "Document.xml" && problem_number(&e.name).is_none())
		{
			attachments.push(Attachment {
				name: e.name.clone(),
				data: take(e, &mut files, &mut warnings)?,
			});
		}
		let mut parsed = Vec::with_capacity(problems.len());
		for (_, e) in problems {
			let source = utf8(take(e, &mut xml, &mut warnings)?, &e.name)?;
			parsed.push(parse::problem(&source, &e.name, &attachments, &mut warnings, &work)?);
		}
		if let Some(n) = info.problem_count.filter(|&n| n != parsed.len()) {
			warnings.push(format!(
				"Document.xml announces {n} problems, the document holds {}",
				parsed.len()
			));
		}
		Ok(Document {
			version: archive.version.map(|v| String::from_utf8_lossy(&v).into_owned()),
			saved_by: info.saved_by,
			saved_on: info.saved_on,
			cas: info.cas,
			page_size: info.page_size,
			read_only: info.read_only,
			settings: info.settings,
			problems: parsed,
			attachments,
			warnings,
		})
	}
}

/// Expands an entry within the remaining budget and checks its CRC.
pub(crate) fn take(e: &Entry<'_>, budget: &mut usize, warnings: &mut Vec<String>) -> Result<Vec<u8>, Error> {
	let out = expand(e, (*budget).min(MAX_ENTRY))?;
	*budget -= out.len();
	if !crc_ok(e, &out) {
		warnings.push(format!("{}: CRC-32 does not match the contents", e.name));
	}
	Ok(out)
}

/// TI's convention (CRC of the expanded bytes) or, for method 13, Luna's (CRC of the stored payload).
pub(crate) fn crc_ok(e: &Entry<'_>, expanded: &[u8]) -> bool {
	crc32fast::hash(expanded) == e.crc || (e.method == METHOD_TI && crc32fast::hash(e.payload) == e.crc)
}

/// The expanded bytes of an entry: the XML for XML entries, the contents otherwise.
pub(crate) fn expand(e: &Entry<'_>, limit: usize) -> Result<Vec<u8>, Error> {
	let raw = match e.method {
		METHOD_TI => decrypt_inflate(e, limit)?.1,
		METHOD_DEFLATE => inflate(e.payload, &e.name, limit)?,
		METHOD_STORED if e.payload.len() <= limit => e.payload.to_vec(),
		METHOD_STORED => {
			return Err(Error::TooLarge {
				entry: e.name.clone(),
				limit,
			});
		}
		m => return Err(Error::entry(&e.name, format!("unsupported compression method {m}"))),
	};
	if !(e.name.to_ascii_lowercase().ends_with(".xml") && raw.starts_with(b"TIXC")) {
		return Ok(raw);
	}
	tixc::decode(&raw, limit).map_err(|err| match err {
		Error::TooLarge { limit, .. } => Error::TooLarge {
			entry: e.name.clone(),
			limit,
		},
		other => Error::entry(&e.name, other),
	})
}

/// Opens a method 13 entry down to its TIXC stream; also returns the entry's cipher parameters.
pub(crate) fn decrypt_inflate(e: &Entry<'_>, limit: usize) -> Result<(EntryKeys, Vec<u8>), Error> {
	let (header, body) = e
		.payload
		.split_first_chunk::<HEADER_LEN>()
		.ok_or_else(|| Error::entry(&e.name, "method 13 payload is shorter than its 40-byte header"))?;
	let keys = open_header(header, &e.name)?;
	let mut body = body.to_vec();
	apply_keystream(&mut body, &keys);
	Ok((keys, inflate(&body, &e.name, limit)?))
}

fn inflate(data: &[u8], entry: &str, limit: usize) -> Result<Vec<u8>, Error> {
	miniz_oxide::inflate::decompress_to_vec_with_limit(data, limit).map_err(|e| match e.status {
		TINFLStatus::HasMoreOutput => Error::TooLarge {
			entry: entry.to_owned(),
			limit,
		},
		_ => Error::entry(entry, format!("corrupt DEFLATE stream ({e})")),
	})
}

fn utf8(bytes: Vec<u8>, entry: &str) -> Result<String, Error> {
	String::from_utf8(bytes).map_err(|_| Error::entry(entry, "XML is not UTF-8"))
}

fn problem_number(name: &str) -> Option<u32> {
	let digits = name.strip_prefix("Problem")?.strip_suffix(".xml")?;
	if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
		return None;
	}
	digits.parse().ok()
}
