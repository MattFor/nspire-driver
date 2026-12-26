//! Errors, exit codes and the hints printed with them.

use std::fmt::Display;
use std::io;
use std::path::Path;

use nspire_link::{Error as LinkError, TransportError};

/// Exit codes; the table is repeated in `nspire --help` and the README.
pub mod code {
	/// The calculator refused, a protocol error, a local I/O error.
	pub const FAILURE: u8 = 1;
	/// Invalid usage or argument (clap uses 2 for its own errors too).
	pub const USAGE: u8 = 2;
	/// No calculator, or `--device` matches none or several.
	pub const NO_DEVICE: u8 = 3;
	/// The USB device may not be opened (udev rule missing).
	pub const PERMISSION: u8 = 4;
	/// Another program holds the calculator.
	pub const BUSY: u8 = 5;
	/// No such file or folder.
	pub const NOT_FOUND: u8 = 6;
	/// The target exists; `--force` replaces it where offered.
	pub const EXISTS: u8 = 7;
	/// Calculator storage full.
	pub const STORAGE_FULL: u8 = 8;
	/// Unplugged, switched off or not answering.
	pub const DISCONNECTED: u8 = 9;
	/// Declined at a confirmation prompt.
	pub const CANCELLED: u8 = 10;
	/// Texas Instruments' update server unreachable, or its answer not understood.
	pub const NETWORK: u8 = 11;
	/// `os-update --check`: a newer OS is available (not an error).
	pub const UPDATE_AVAILABLE: u8 = 12;
}

/// A failed command: exit code, a stable kind for `--json`, the message and an optional fix.
#[derive(Debug)]
pub struct CliError {
	/// Process exit code.
	pub code: u8,
	/// Stable machine-readable kind (`not_found`, `storage_full`, ...).
	pub kind: &'static str,
	/// What went wrong.
	pub message: String,
	/// How to fix it.
	pub hint: Option<String>,
}

/// Result with [`CliError`].
pub type Result<T, E = CliError> = std::result::Result<T, E>;

impl CliError {
	/// An error with code, kind and message.
	pub fn new(code: u8, kind: &'static str, message: impl Into<String>) -> CliError {
		CliError {
			code,
			kind,
			message: message.into(),
			hint: None,
		}
	}

	/// Attach a hint.
	pub fn hint(mut self, hint: impl Into<String>) -> CliError {
		self.hint = Some(hint.into());
		self
	}

	/// Invalid usage or argument.
	pub fn usage(message: impl Into<String>) -> CliError {
		CliError::new(code::USAGE, "usage", message)
	}

	/// Generic failure.
	pub fn failure(kind: &'static str, message: impl Into<String>) -> CliError {
		CliError::new(code::FAILURE, kind, message)
	}

	/// Missing file or folder.
	pub fn not_found(message: impl Into<String>) -> CliError {
		CliError::new(code::NOT_FOUND, "not_found", message)
	}

	/// A target that exists and would be replaced only with `--force`.
	pub fn exists(what: impl Display) -> CliError {
		CliError::new(code::EXISTS, "already_exists", format!("already exists: {what}"))
			.hint("pass --force to replace it")
	}

	/// A local I/O error on `path`.
	pub fn io(path: &Path, e: &io::Error) -> CliError {
		let message = format!("{}: {e}", path.display());
		match e.kind() {
			io::ErrorKind::NotFound => CliError::not_found(message),
			io::ErrorKind::AlreadyExists => CliError::new(code::EXISTS, "already_exists", message),
			io::ErrorKind::BrokenPipe => CliError::broken_pipe(),
			_ => CliError::failure("io", message),
		}
	}

	/// Standard output was closed (`nspire ls | head`): stop quietly, like other Unix tools.
	pub fn broken_pipe() -> CliError {
		CliError::new(0, "broken_pipe", "")
	}

	/// An exit status without a message (`os-update --check` finding an update).
	pub fn silent(code: u8, kind: &'static str) -> CliError {
		CliError::new(code, kind, "")
	}

	/// Add `--force` advice to an "already exists" error from the calculator.
	pub fn force_hint(self) -> CliError {
		if self.kind == "already_exists" && self.hint.is_none() {
			self.hint("pass --force to replace it")
		} else {
			self
		}
	}

	/// Print to standard error, as text or as one JSON object.
	pub fn report(&self, json: bool) {
		if self.message.is_empty() {
			return;
		}
		if json {
			let v = serde_json::json!({ "error": {
				"kind": self.kind,
				"code": self.code,
				"message": self.message,
				"hint": self.hint,
			}});
			eprintln!("{v}");
			return;
		}
		eprintln!("nspire: error: {}", self.message);
		if let Some(hint) = &self.hint {
			eprintln!("  hint: {hint}");
		}
	}
}

impl From<LinkError> for CliError {
	fn from(e: LinkError) -> CliError {
		use code::*;
		let message = e.to_string();
		match e {
			LinkError::NotFound(_) => CliError::not_found(message),
			LinkError::AlreadyExists(_) => CliError::new(EXISTS, "already_exists", message),
			LinkError::NotEmpty(_) => CliError::new(FAILURE, "not_empty", message)
				.hint("delete its contents first, or delete it with everything inside: nspire rm -r"),
			LinkError::IsDirectory(_) => CliError::new(FAILURE, "is_directory", message),
			LinkError::NotDirectory(_) => CliError::new(FAILURE, "not_directory", message),
			LinkError::InvalidPath(_) => CliError::new(USAGE, "invalid_path", message).hint(
				"calculator paths are at most 200 bytes and names may not contain : ? * \" < > | \\ or control \
				 characters",
			),
			LinkError::StorageFull => CliError::new(STORAGE_FULL, "storage_full", message)
				.hint("free space by deleting documents (nspire rm); nspire info shows the free storage"),
			LinkError::Refused(_) => CliError::new(FAILURE, "refused", message),
			LinkError::NotAllowed(_) => CliError::new(FAILURE, "not_allowed", message),
			LinkError::Unsupported(_) => CliError::new(FAILURE, "unsupported", message),
			LinkError::Busy(_) => CliError::new(BUSY, "busy", message).hint(
				"another program is using the calculator (another nspire command, the file manager, or TI's software \
				 through the Wine bridge); retry when it is done, or close it",
			),
			LinkError::CalculatorBusy(_) => CliError::new(BUSY, "busy", message)
				.hint("the calculator is busy with something else; retry when it is done"),
			LinkError::Protocol(_) => CliError::new(FAILURE, "protocol", message)
				.hint("unplug and replug the calculator, then retry; -vvv logs the exchange"),
			LinkError::Transport(t) => match t {
				TransportError::Timeout => CliError::new(DISCONNECTED, "timeout", "the calculator stopped answering")
					.hint("wake the calculator (press a key) or unplug and replug it, then retry"),
				TransportError::Disconnected => {
					CliError::new(DISCONNECTED, "disconnected", "the calculator was disconnected")
						.hint("the calculator left the USB bus (unplugged or switched off); reconnect it and retry")
				}
				// The daemon's message already carries the fix.
				TransportError::PermissionDenied(m) if m.contains("udev rule is missing") => {
					CliError::new(PERMISSION, "permission_denied", m)
				}
				TransportError::PermissionDenied(m) => {
					CliError::new(PERMISSION, "permission_denied", format!("permission denied: {m}"))
						.hint("a udev rule is missing; nspire devices shows the rule that fixes it")
				}
				TransportError::Busy(m) => CliError::new(BUSY, "busy", format!("calculator is busy: {m}")).hint(
					"another program has the calculator open (TI's software, another nspire command); close it and retry",
				),
				TransportError::Io(m) => CliError::new(FAILURE, "io", format!("USB error: {m}")),
				// The library's error enums are non_exhaustive: a variant added later fails plainly.
				_ => CliError::new(FAILURE, "io", message),
			},
			_ => CliError::failure("error", message),
		}
	}
}

impl From<nspired::ConnectError> for CliError {
	fn from(e: nspired::ConnectError) -> CliError {
		use code::*;
		use nspired::{ConnectError as C, Selector};
		let message = e.to_string();
		match e {
			C::NoDevice => CliError::new(NO_DEVICE, "no_device", "no calculator found")
				.hint("plug the calculator in with a USB cable and switch it on"),
			C::Ambiguous {
				selector: Selector::Any,
				candidates,
			} => CliError::new(
				NO_DEVICE,
				"several_devices",
				format!("{} calculators are connected", candidates.len()),
			)
			.hint("choose one with --device <index, USB port, ID or name>; nspire devices lists them"),
			C::Ambiguous { .. } => CliError::new(NO_DEVICE, "ambiguous_device", message)
				.hint("use the calculator ID or USB port instead (nspire devices)"),
			C::NotFound { .. } => {
				CliError::new(NO_DEVICE, "no_match", message).hint("nspire devices lists indexes, ports, IDs and names")
			}
			// The message is the fix (a udev rule).
			C::PermissionDenied(m) => CliError::new(PERMISSION, "permission_denied", m),
			C::Busy(m) => CliError::new(BUSY, "busy", m).hint(
				"another program has the calculator open (TI's software, another nspire command); close it and retry",
			),
			C::Unavailable(m) => CliError::new(FAILURE, "unavailable", m),
			C::NoDaemon | C::Daemon(_) => CliError::new(FAILURE, "daemon", message),
			C::Link(e) => e.into(),
			_ => CliError::failure("error", message),
		}
	}
}

impl From<TransportError> for CliError {
	fn from(e: TransportError) -> CliError {
		LinkError::Transport(e).into()
	}
}

impl From<nspire_tns::Error> for CliError {
	fn from(e: nspire_tns::Error) -> CliError {
		match e {
			nspire_tns::Error::Protected { .. } => CliError::failure("protected", e.to_string()),
			nspire_tns::Error::InvalidInput(_) => CliError::usage(e.to_string()),
			_ => CliError::failure("not_tns", e.to_string()),
		}
	}
}

impl From<nspire_update::Error> for CliError {
	fn from(e: nspire_update::Error) -> CliError {
		use code::*;
		use nspire_update::Error as U;
		let message = e.to_string();
		match e {
			U::UnknownModel(_) => CliError::failure("unknown_model", message)
				.hint("download the OS from education.ti.com and install it with nspire os-install"),
			U::NotServed { .. } => CliError::failure("not_served", message)
				.hint("an OS image already on disk can still be installed with nspire os-install"),
			U::Network { .. } | U::Http { .. } => CliError::new(NETWORK, "network", message).hint(
				"check the internet connection and retry (an interrupted download resumes); offline, pass an image \
				 with --os-file",
			),
			U::Feed { .. } => CliError::new(NETWORK, "feed", message).hint(
				"TI may have changed its update service; download the OS from education.ti.com and pass it with \
				 --os-file",
			),
			U::Corrupt(_) => CliError::failure("corrupt_image", message),
			U::WrongImage(_) => CliError::new(USAGE, "wrong_os_image", message),
			U::Io { path, source } => CliError::io(&path, &source),
			_ => CliError::failure("error", message),
		}
	}
}
