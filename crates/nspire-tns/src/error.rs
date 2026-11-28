//! The crate's error type.

/// Everything that can go wrong reading or writing a `.tns` document.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// The document is password-protected or carries encrypted content; it is never opened.
	#[error("document is protected ({reason}); nspire-tns does not open protected documents")]
	Protected {
		/// What marked the document as protected.
		reason: String,
	},
	/// The data is not a `.tns` document at all.
	#[error("not a .tns document: {0}")]
	NotTns(String),
	/// The ZIP-like container is damaged.
	#[error("malformed container at byte {offset}: {reason}")]
	Container {
		/// File offset of the faulty record.
		offset: usize,
		/// What is wrong.
		reason: String,
	},
	/// An entry is damaged (bad cipher header, DEFLATE, TIXC or XML).
	#[error("{entry}: {reason}")]
	Entry {
		/// Entry name.
		entry: String,
		/// What is wrong.
		reason: String,
	},
	/// An entry expands beyond the size limit (zip bomb guard).
	#[error("{entry}: expands beyond the {limit}-byte limit")]
	TooLarge {
		/// Entry name.
		entry: String,
		/// The limit that was hit, in bytes.
		limit: usize,
	},
	/// A TIXC token stream is malformed.
	#[error("TIXC stream: {reason} at byte {offset}")]
	Tixc {
		/// Offset in the TIXC stream.
		offset: usize,
		/// What is wrong.
		reason: &'static str,
	},
	/// A writer was given input it cannot encode.
	#[error("invalid input: {0}")]
	InvalidInput(String),
}

impl Error {
	pub(crate) fn entry(entry: &str, reason: impl std::fmt::Display) -> Self {
		Error::Entry {
			entry: entry.to_owned(),
			reason: reason.to_string(),
		}
	}

	pub(crate) fn container(offset: usize, reason: impl Into<String>) -> Self {
		Error::Container {
			offset,
			reason: reason.into(),
		}
	}
}
