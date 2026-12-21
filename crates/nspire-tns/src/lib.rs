//! TI-Nspire `.tns` documents: read them for preview, write Python, Notes and Lua documents, and edit existing
//! documents losslessly.
//!
//! The format is specified in `docs/tns-format.md` of the nspire-driver repository.
//!
//! Reading:
//!
//! ```no_run
//! # fn main() -> Result<(), nspire_tns::Error> {
//! let bytes = std::fs::read("Getting Started.tns").expect("readable file");
//! let doc = nspire_tns::Document::read(&bytes)?;
//! let kinds: Vec<String> = doc.problems.iter().flat_map(|p| &p.pages).map(|g| g.kind().to_string()).collect();
//! println!("{} pages: {}", kinds.len(), kinds.join(", "));
//! # Ok(())
//! # }
//! ```
//!
//! Writing:
//!
//! ```
//! let tns = nspire_tns::python_program("hello", "print('Hello')\n")?;
//! let doc = nspire_tns::Document::read(&tns)?;
//! assert_eq!(doc.problems[0].pages.len(), 1);
//! # Ok::<(), nspire_tns::Error>(())
//! ```
//!
//! Editing an existing document losslessly: [`Package`] holds the container's entries as stored, so entries that
//! were not edited are written back byte for byte, and an unedited document comes back identical.
//!
//! ```
//! use nspire_tns::{Package, RawEntry};
//!
//! let original = nspire_tns::notes("Title", "Some text")?;
//! let mut pkg = Package::read(&original)?;
//! assert_eq!(pkg.write()?, original);
//! let problem = pkg.entries.iter_mut().find(|e| e.name == "Problem1.xml").expect("one problem");
//! let xml = problem.xml()?.replace("Some text", "Other text");
//! // Keep the entry's own cipher header, as TI wrote it (`None` would use the writer's fixed header).
//! problem.set_xml(&xml, problem.cipher_header())?;
//! pkg.entries.push(RawEntry::new_file("data.py", b"x = 1\n")?);
//! let edited = Package::read(&pkg.write()?)?;
//! assert_eq!(edited.entries[1].xml()?, xml);
//! # Ok::<(), nspire_tns::Error>(())
//! ```
//!
//! Password-protected documents, and pages with encrypted content, are refused with [`Error::Protected`]; no
//! sample of a protected document exists yet, so detection is a best effort (a non-zero `cry` element or a
//! non-empty password-like element anywhere in the XML).

mod container;
mod crypto;
mod error;
mod model;
mod parse;
mod raw;
mod read;
mod tixc;
mod writer;

#[cfg(test)]
mod tests;

pub use container::{METHOD_DEFLATE, METHOD_STORED, METHOD_TI, ZipAttributes};
pub use error::Error;
pub use model::{
	Attachment, CalcEntry, Cell, Column, Document, Page, PageContent, PageKind, Pane, Paragraph, Problem, RichText,
	Run, RunStyle, Variable, VariableKind,
};
pub use raw::{Package, RawEntry, tixc_decode, tixc_encode};
pub use read::{MAX_ENTRY, MAX_TOTAL, MAX_XML};
pub use writer::{lua_script, notes, python_module, python_program};
