//! Which names reach the calculator, which are tools' temporary files kept in memory, and which are refused.

use fuser::Errno;
use nspire_link::path::{FORBIDDEN, MAX_PATH, is_exit_test_mode};

/// Longest scratch-file name (Linux `NAME_MAX`). Scratch files never reach the calculator, so its path limit
/// does not apply to them.
pub(crate) const NAME_MAX: usize = 255;

/// Longest file-service request nspire-link sends (its `MAX_REQUEST`); a rename carries both paths in one.
const MAX_REQUEST: usize = 240;

/// Suffixes of partial downloads, renamed when complete (Firefox and KIO `.part`, Chromium `.crdownload`).
const PARTIAL_SUFFIXES: [&str; 2] = [".part", ".crdownload"];

/// Where a new regular file lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
	/// A document: uploaded to the calculator.
	Document,
	/// A tool's temporary file: kept in memory, never uploaded; saved to the recovery folder if it is still
	/// there when the mount ends.
	Scratch,
}

/// Whether `name` can name anything here: not empty, `.` or `..`, and free of `/`, control characters and
/// the characters the calculator refuses ([`FORBIDDEN`]).
pub(crate) fn valid(name: &str) -> bool {
	!name.is_empty()
		&& name != "."
		&& name != ".."
		&& !name
			.chars()
			.any(|c| c == '/' || c.is_control() || FORBIDDEN.contains(&c))
}

fn ends_with_ignore_case(name: &str, suffix: &str) -> bool {
	let Some(at) = name.len().checked_sub(suffix.len()).filter(|&at| at > 0) else {
		return false;
	};
	name.get(at..).is_some_and(|end| end.eq_ignore_ascii_case(suffix))
}

/// Whether a document named `name` may be written: the calculator answers `FF 15` to PutFile and Rename for other
/// names, also for `.TNS` (OS 6.4), and nspire-link refuses the name that ends Press-to-Test.
pub(crate) fn storable(name: &str) -> bool {
	valid(name) && name.len() > 4 && name.ends_with(".tns") && !is_exit_test_mode(name)
}

/// Class of a new regular file named `name`; `EPERM` for the name that ends Press-to-Test, `EINVAL` for any other
/// name that is neither a document nor scratch.
pub(crate) fn file_class(name: &str) -> Result<Class, Errno> {
	if storable(name) {
		Ok(Class::Document)
	} else if valid(name) && scratch(name) {
		Ok(Class::Scratch)
	} else if is_exit_test_mode(name) {
		Err(Errno::EPERM)
	} else {
		Err(Errno::EINVAL)
	}
}

/// The temporary files tools write next to a file and then rename or delete: GIO's `.goutputstream-XXXXXX`,
/// mkstemp's `.name.XXXXXX` (rsync), vim's swap files `.name.swp`, Emacs's auto-saves `#name#`, and partial
/// downloads.
fn scratch(name: &str) -> bool {
	// `.name.` followed by a tail of `len` characters that `ok` accepts.
	let hidden_tail = |len: usize, ok: fn(&str) -> bool| {
		name.strip_prefix('.')
			.and_then(|h| h.rsplit_once('.'))
			.is_some_and(|(base, tail)| !base.is_empty() && tail.len() == len && ok(tail))
	};
	let mkstemp = hidden_tail(6, |t| t.bytes().all(|b| b.is_ascii_alphanumeric()));
	let vim_swap = hidden_tail(3, |t| {
		t.starts_with("sw") && t.as_bytes().get(2).is_some_and(u8::is_ascii_lowercase)
	});
	let emacs = name.len() > 2 && name.starts_with('#') && name.ends_with('#');
	name.starts_with(".goutputstream-")
		|| mkstemp
		|| vim_swap
		|| emacs
		|| PARTIAL_SUFFIXES.iter().any(|s| ends_with_ignore_case(name, s))
}

/// Whether a new folder may be named `name`. Hidden folders are refused with `EPERM`: a `.Trash-1000` on the
/// calculator would turn "move to trash" into a move within the handheld, with the trash metadata lost on
/// unmount; refused, file managers offer to delete permanently instead.
pub(crate) fn dir_name(name: &str) -> Result<(), Errno> {
	if !valid(name) {
		Err(Errno::EINVAL)
	} else if name.starts_with('.') {
		Err(Errno::EPERM)
	} else {
		Ok(())
	}
}

/// `ENAMETOOLONG` for a calculator path longer than nspire-link accepts ([`MAX_PATH`]).
pub(crate) fn fits(path: &str) -> Result<(), Errno> {
	if path.len() <= MAX_PATH {
		Ok(())
	} else {
		Err(Errno::ENAMETOOLONG)
	}
}

/// `ENAMETOOLONG` when a rename or copy of `from` to `to` exceeds one request: two command bytes and each path
/// NUL-terminated, padded to at least 9 bytes (protocol.md §6).
pub(crate) fn pair_fits(from: &str, to: &str) -> Result<(), Errno> {
	let padded = |p: &str| (p.len() + 1).max(9);
	if 2 + padded(from) + padded(to) <= MAX_REQUEST {
		Ok(())
	} else {
		Err(Errno::ENAMETOOLONG)
	}
}

/// `parent/name` for an absolute calculator folder path.
pub(crate) fn join(parent: &str, name: &str) -> String {
	if parent == "/" {
		format!("/{name}")
	} else {
		format!("{parent}/{name}")
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn classes() {
		for n in [
			"a.tns",
			"A.tns",
			"zażółć ü.tns",
			"x y.tns",
			"#.tns",
			".homework.tns",
			"._a.tns",
			".a.tns.part.tns",
		] {
			assert_eq!(file_class(n), Ok(Class::Document), "{n}");
		}
		for n in [
			".goutputstream-ABC123",
			".a.tns.Xy12Zq",
			".homework.123456",
			".a.tns.swp",
			".a.tns.swo",
			"#a.tns#",
			"a.tns.part",
			"a.tns.PART",
			"x.crdownload",
		] {
			assert_eq!(file_class(n), Ok(Class::Scratch), "{n}");
		}
		for n in [
			"photo.jpg",
			"A.TNS",
			"x.Tns",
			"a.tns.bak",
			"notes.tns~",
			"report.tmp",
			"lu123.tmp",
			".DS_Store",
			".directory",
			".~lock.a.tns#",
			".tns",
			".a.Xy12Z",
			".Xy12Zq",
			".a.sw1",
			"4913",
			"tns",
			"a/b.tns",
			"a:b.tns",
			"a?.tns",
			"a*.tns",
			"a\\b.tns",
			"a\nb.tns",
			"",
			".",
			"..",
			"#",
			"##",
		] {
			assert_eq!(file_class(n), Err(Errno::EINVAL), "{n:?}");
		}
		assert!(!ends_with_ignore_case(".tns", ".tns"));
		assert!(!ends_with_ignore_case("ü", ".tns"));
	}

	#[test]
	fn folders_and_lengths() {
		assert_eq!(dir_name("School"), Ok(()));
		assert_eq!(dir_name(".Trash-1000"), Err(Errno::EPERM));
		assert_eq!(dir_name(".git"), Err(Errno::EPERM));
		assert_eq!(dir_name("a:b"), Err(Errno::EINVAL));
		assert_eq!(dir_name(".."), Err(Errno::EINVAL));
		assert_eq!(fits(&format!("/{}", "a".repeat(MAX_PATH - 1))), Ok(()));
		assert_eq!(fits(&format!("/{}", "a".repeat(MAX_PATH))), Err(Errno::ENAMETOOLONG));
		let long = format!("/{}", "a".repeat(199));
		assert_eq!(pair_fits(&long, "/b.tns"), Ok(()));
		assert_eq!(
			pair_fits(&long, &format!("/{}", "b".repeat(40))),
			Err(Errno::ENAMETOOLONG)
		);
		assert_eq!(join("/", "a.tns"), "/a.tns");
		assert_eq!(join("/x/y", "a.tns"), "/x/y/a.tns");
	}
}
