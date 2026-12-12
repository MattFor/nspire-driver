//! Errors returned by calculator operations.

use crate::transport::TransportError;

/// Result alias for calculator operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Everything a calculator operation can fail with. Variants map to errno values in the FUSE layer. Messages
/// name the path or operation.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// The path (or its parent folder) does not exist on the calculator.
	#[error("no such file or directory: {0}")]
	NotFound(String),
	/// The target already exists.
	#[error("already exists: {0}")]
	AlreadyExists(String),
	/// The directory is not empty.
	#[error("directory not empty: {0}")]
	NotEmpty(String),
	/// A file operation was given a folder.
	#[error("is a directory: {0}")]
	IsDirectory(String),
	/// A folder operation was given a file, or a path goes through a file.
	#[error("not a directory: {0}")]
	NotDirectory(String),
	/// The path is malformed, too long or names something the calculator refuses (e.g. a non-.tns file).
	#[error("invalid path: {0}")]
	InvalidPath(String),
	/// Not enough free storage (or memory) on the calculator.
	#[error("calculator storage is full")]
	StorageFull,
	/// The calculator refused the request (e.g. OS image for another model, or a busy/locked state).
	#[error("calculator refused the request: {0}")]
	Refused(String),
	/// The library refused to send the request, to protect the handheld or an exam; nothing reached the calculator.
	/// Today only a document named "Exit Test Mode" ([`crate::path::is_exit_test_mode`]) as a write, copy or rename
	/// target. Retrying cannot help.
	#[error("not allowed: {0}")]
	NotAllowed(String),
	/// The operation is not supported by this model or OS.
	#[error("not supported: {0}")]
	Unsupported(String),
	/// The device is held by another user of the link (e.g. TI's software through the Wine bridge).
	#[error("calculator is busy: {0}")]
	Busy(String),
	/// The calculator itself answered that it is busy (file status `0E`). Unlike [`Error::Busy`], the request
	/// reached it: sending it again at once only repeats the transfer.
	#[error("calculator is busy: {0}")]
	CalculatorBusy(String),
	/// The calculator answered something the protocol does not allow.
	#[error("protocol error: {0}")]
	Protocol(String),
	/// Transport failure (timeout, unplugged, I/O).
	#[error(transparent)]
	Transport(#[from] TransportError),
}
