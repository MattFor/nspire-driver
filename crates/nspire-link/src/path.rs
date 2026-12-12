//! Calculator path validation and the padded string encoding of protocol.md §6.
//!
//! Limits are deliberately below what the handheld accepts: a create-folder request of exactly 254 bytes (a
//! 231-character name) rebooted a CX II on OS 6.4 (§12.9), and paths of 247-252 bytes are refused with `FF 13`.

use crate::error::{Error, Result};

/// Longest path, in UTF-8 bytes, including the leading `/`.
pub const MAX_PATH: usize = 200;
/// Longest request (command bytes + every string + size fields) the library sends to the file service; keeps
/// every request in one plain packet (≤ 254 bytes) and clear of the size that crashed OS 6.4.
pub(crate) const MAX_REQUEST: usize = 240;
/// Characters refused in names: `:` and `?` are refused by OS 6.4 (`FF 16`); the rest are refused by TI's
/// desktop software and Windows, which share these documents.
pub const FORBIDDEN: &[char] = &[':', '?', '*', '"', '<', '>', '|', '\\'];

/// Whether `name` reads "Exit Test Mode" (with or without `.tns`), ignoring case, spaces and punctuation. TI's
/// computer software ends Press-to-Test on a handheld by sending a document of that name, so nothing here writes
/// one: [`crate::Device`] refuses it as a write, copy or rename target.
pub fn is_exit_test_mode(name: &str) -> bool {
	let letters: String = name
		.chars()
		.filter(|c| c.is_alphanumeric())
		.flat_map(char::to_lowercase)
		.collect();
	let mut stem = letters.as_str();
	while let Some(s) = stem.strip_suffix("tns") {
		stem = s;
	}
	stem == "exittestmode"
}

/// [`Error::NotAllowed`] for a document at the valid path `path` that could end Press-to-Test
/// ([`is_exit_test_mode`]).
pub(crate) fn refuse_exit_test_mode(path: &str) -> Result<()> {
	if is_exit_test_mode(name(path)) {
		return Err(Error::NotAllowed(format!(
			"{path}: a document of this name ends Press-to-Test (exam mode), so it is never written; end the mode on \
			 the handheld"
		)));
	}
	Ok(())
}

/// Validate an absolute calculator path; returns it unchanged. `/` itself is valid.
pub(crate) fn validate(path: &str) -> Result<&str> {
	let bad = |why: &str| Err(Error::InvalidPath(format!("{path:?}: {why}")));
	if !path.starts_with('/') {
		return bad("must be absolute (start with /)");
	}
	if path.len() > MAX_PATH {
		return bad(&format!("longer than {MAX_PATH} bytes"));
	}
	if path == "/" {
		return Ok(path);
	}
	if path.ends_with('/') {
		return bad("trailing /");
	}
	for name in path[1..].split('/') {
		if name.is_empty() {
			return bad("empty path component");
		}
		if name == "." || name == ".." {
			return bad("relative component . or ..");
		}
		if let Some(c) = name.chars().find(|c| FORBIDDEN.contains(c) || c.is_control()) {
			return bad(&format!("forbidden character {c:?}"));
		}
	}
	Ok(path)
}

/// Parent folder of a valid path (`/` for top-level entries and for `/`).
pub(crate) fn parent(path: &str) -> &str {
	match path.rfind('/') {
		Some(0) | None => "/",
		Some(i) => &path[..i],
	}
}

/// Last component of a valid path (`/` for the root).
pub(crate) fn name(path: &str) -> &str {
	if path == "/" {
		"/"
	} else {
		path.rsplit('/').next().unwrap_or(path)
	}
}

/// A name or path as the calculator compares it: ASCII letters fold, nothing else does (§12.9: `q`/`Q` collide,
/// `ż`/`Ż` and `é`/`É` are distinct names).
pub(crate) fn fold(s: &str) -> String {
	s.to_ascii_lowercase()
}

/// Whether `inner` is `outer` or lies below it, compared as the calculator does ([`fold`]).
pub(crate) fn is_within(inner: &str, outer: &str) -> bool {
	let (inner, outer) = (fold(inner), fold(outer));
	outer == "/" || inner == outer || inner.strip_prefix(&outer).is_some_and(|rest| rest.starts_with('/'))
}

/// Append a string NUL-terminated and padded with zeros to at least 9 bytes (§6).
pub(crate) fn push_padded(out: &mut Vec<u8>, s: &str) {
	out.extend_from_slice(s.as_bytes());
	out.push(0);
	for _ in s.len() + 1..9 {
		out.push(0);
	}
}

/// Build a request `prefix + padded strings + suffix`, refusing anything above [`MAX_REQUEST`].
pub(crate) fn request(prefix: &[u8], strings: &[&str], suffix: &[u8]) -> Result<Vec<u8>> {
	let mut out = prefix.to_vec();
	for s in strings {
		push_padded(&mut out, s);
	}
	out.extend_from_slice(suffix);
	if out.len() > MAX_REQUEST {
		return Err(Error::InvalidPath(format!(
			"{}: request of {} bytes exceeds the safe limit of {MAX_REQUEST}",
			strings.join(" -> "),
			out.len()
		)));
	}
	Ok(out)
}

/// Read a NUL-terminated UTF-8 string at the start of `bytes` (lossy; a missing NUL ends at the slice end).
pub(crate) fn read_cstr(bytes: &[u8]) -> String {
	let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
	String::from_utf8_lossy(&bytes[..end]).into_owned()
}

#[cfg(test)]
mod tests {
	use super::*;
	use proptest::prelude::*;

	#[test]
	fn accepts() {
		for p in [
			"/",
			"/a.tns",
			"/School/notes.tns",
			"/zażółć ü.tns",
			"/a b/c d.tns",
			"/x",
		] {
			assert_eq!(validate(p).ok(), Some(p));
		}
		let longest = format!("/{}", "a".repeat(MAX_PATH - 1));
		assert!(validate(&longest).is_ok());
	}

	#[test]
	fn refuses() {
		let too_long = format!("/{}", "a".repeat(MAX_PATH));
		// The 231-character folder name that rebooted OS 6.4.
		let crash = format!("/nspire-driver-test/{}", "x".repeat(231));
		for p in [
			"",
			"a.tns",
			"School/x.tns",
			"//",
			"/a//b",
			"/a/",
			"/.",
			"/..",
			"/a/../b",
			"/a:b",
			"/a?.tns",
			"/a*b",
			"/\"",
			"/<",
			"/>",
			"/|",
			"/a\\b",
			"/a\0b",
			"/a\nb",
			&too_long,
			&crash,
		] {
			assert!(matches!(validate(p), Err(Error::InvalidPath(_))), "{p:?} accepted");
		}
	}

	#[test]
	fn padding() {
		let mut v = Vec::new();
		push_padded(&mut v, "/");
		assert_eq!(v, [0x2F, 0, 0, 0, 0, 0, 0, 0, 0]);
		let mut v = Vec::new();
		push_padded(&mut v, "/12345678");
		assert_eq!(v, b"/12345678\0");
		let mut v = Vec::new();
		push_padded(&mut v, "");
		assert_eq!(v, [0; 9]);
	}

	#[test]
	fn request_limit() {
		let p = format!("/{}", "a".repeat(199));
		assert!(request(&[0x0A, 0x03], &[&p], &[]).is_ok());
		let q = format!("/{}", "b".repeat(100));
		// Two long paths in one rename stay under the limit only when short enough together.
		assert!(request(&[0x21, 0x01], &[&p, &q], &[]).is_err());
		assert!(request(&[0x21, 0x01], &[&q, &q], &[]).is_ok());
	}

	#[test]
	fn helpers() {
		assert_eq!(parent("/a.tns"), "/");
		assert_eq!(parent("/a/b/c.tns"), "/a/b");
		assert_eq!(parent("/"), "/");
		assert_eq!(name("/a/b/c.tns"), "c.tns");
		assert_eq!(name("/"), "/");
		assert!(is_within("/a/b", "/a"));
		assert!(is_within("/a", "/a"));
		assert!(!is_within("/ab", "/a"));
		assert!(is_within("/x", "/"));
		assert!(is_within("/docs/Sub", "/Docs"));
		assert!(!is_within("/żb/c", "/Żb"));
		assert_eq!(fold("A/Ż/É.tns"), "a/Ż/É.tns");
		assert_eq!(read_cstr(b"abc\0def"), "abc");
		assert_eq!(read_cstr(b"abc"), "abc");
		assert_eq!(read_cstr(b""), "");
	}

	proptest! {
		#[test]
		fn validated_paths_fit_every_request(s in "\\PC{0,300}") {
			let p = format!("/{s}");
			if let Ok(v) = validate(&p) {
				prop_assert!(v.len() <= MAX_PATH);
				prop_assert!(request(&[0x03, 0x01], &[v], &[0; 4]).is_ok());
				prop_assert!(!v.contains("//"));
			}
		}
	}
}
