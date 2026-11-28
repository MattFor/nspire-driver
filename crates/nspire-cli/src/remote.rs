//! Calculator paths: normalising what the user typed, wildcards, walking folders, and safe local names.

use nspire_link::{Calculator, DirEntry, EntryKind, Error as LinkError};

use crate::error::{CliError, Result};

/// An absolute path: a missing leading `/` is added, empty and `.` components are dropped and `..` goes up
/// (calculators have no links, so this is exact).
pub fn normalise(path: &str) -> String {
	let mut parts: Vec<&str> = Vec::new();
	for part in path.split('/') {
		match part {
			"" | "." => {}
			".." => {
				parts.pop();
			}
			p => parts.push(p),
		}
	}
	format!("/{}", parts.join("/"))
}

/// `dir/name`.
pub fn join(dir: &str, name: &str) -> String {
	if dir == "/" {
		format!("/{name}")
	} else {
		format!("{dir}/{name}")
	}
}

/// Parent folder (`/` for top-level paths and for `/`).
pub fn parent(path: &str) -> &str {
	match path.rfind('/') {
		Some(0) | None => "/",
		Some(i) => &path[..i],
	}
}

/// Last component (`/` for the root).
pub fn name(path: &str) -> &str {
	if path == "/" {
		"/"
	} else {
		path.rsplit('/').next().unwrap_or(path)
	}
}

/// Whether two paths name the same entry: calculators match names without regard to case.
pub fn same_path(a: &str, b: &str) -> bool {
	a.to_lowercase() == b.to_lowercase()
}

/// Whether `inner` is `outer` or below it (ignoring case, like the calculator).
pub fn is_within(inner: &str, outer: &str) -> bool {
	let (inner, outer) = (inner.to_lowercase(), outer.to_lowercase());
	outer == "/" || inner == outer || inner.strip_prefix(&outer).is_some_and(|r| r.starts_with('/'))
}

/// `*` and `?` cannot occur in calculator names, so they are always wildcards.
pub fn has_wildcard(s: &str) -> bool {
	s.contains(['*', '?'])
}

/// Shell-style match of `*` (any run) and `?` (one character), case-sensitive.
pub fn wildcard_match(pattern: &str, name: &str) -> bool {
	let p: Vec<char> = pattern.chars().collect();
	let n: Vec<char> = name.chars().collect();
	let (mut pi, mut ni) = (0, 0);
	let mut star: Option<(usize, usize)> = None;
	while ni < n.len() {
		if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
			pi += 1;
			ni += 1;
		} else if pi < p.len() && p[pi] == '*' {
			star = Some((pi, ni));
			pi += 1;
		} else if let Some((sp, sn)) = star {
			pi = sp + 1;
			ni = sn + 1;
			star = Some((sp, sn + 1));
		} else {
			return false;
		}
	}
	p[pi..].iter().all(|&c| c == '*')
}

/// Sort entries by name, ignoring case first.
pub fn sort(entries: &mut [(String, DirEntry)]) {
	entries.sort_by(|a, b| {
		a.1.name
			.to_lowercase()
			.cmp(&b.1.name.to_lowercase())
			.then_with(|| a.1.name.cmp(&b.1.name))
	});
}

/// What a user path argument names: the path itself, or every match of a wildcard in its last component.
/// A wildcard that matches nothing is an error.
pub fn resolve(calc: &mut dyn Calculator, arg: &str) -> Result<Vec<(String, DirEntry)>> {
	let path = normalise(arg);
	if !has_wildcard(&path) {
		let entry = calc.stat(&path)?;
		return Ok(vec![(path, entry)]);
	}
	let (dir, pattern) = (parent(&path), name(&path));
	if has_wildcard(dir) {
		return Err(CliError::usage(format!(
			"{arg}: wildcards are allowed only in the last path component"
		)));
	}
	let mut found: Vec<(String, DirEntry)> = calc
		.list_dir(dir)?
		.into_iter()
		.filter(|e| wildcard_match(pattern, &e.name))
		.map(|e| (join(dir, &e.name), e))
		.collect();
	if found.is_empty() {
		return Err(CliError::not_found(format!("no match for {arg}")));
	}
	sort(&mut found);
	Ok(found)
}

/// Resolve every argument, dropping repeats (also those that differ only in case).
pub fn resolve_all(calc: &mut dyn Calculator, args: &[String]) -> Result<Vec<(String, DirEntry)>> {
	let mut all: Vec<(String, DirEntry)> = Vec::new();
	for arg in args {
		for item in resolve(calc, arg)? {
			if !all.iter().any(|(p, _)| same_path(p, &item.0)) {
				all.push(item);
			}
		}
	}
	Ok(all)
}

/// The calculator's own spelling of the existing `path`: its names ignore case, and a document is replaced only
/// under the name it has.
pub fn spelling(calc: &mut dyn Calculator, path: &str) -> Result<String> {
	let (dir, wanted) = (parent(path), name(path));
	let entries = calc.list_dir(dir)?;
	let found = entries
		.iter()
		.find(|e| e.name == wanted)
		.or_else(|| entries.iter().find(|e| same_path(&e.name, wanted)));
	Ok(found.map_or_else(|| path.to_owned(), |e| join(dir, &e.name)))
}

/// `stat`, with a missing path as `None`.
pub fn stat_opt(calc: &mut dyn Calculator, path: &str) -> Result<Option<DirEntry>> {
	match calc.stat(path) {
		Ok(e) => Ok(Some(e)),
		Err(LinkError::NotFound(_)) => Ok(None),
		Err(e) => Err(e.into()),
	}
}

/// A folder and everything below it.
pub struct Node {
	/// Absolute path.
	pub path: String,
	/// Attributes.
	pub entry: DirEntry,
	/// Entries of a folder, sorted by name; empty for files.
	pub children: Vec<Node>,
}

impl Node {
	/// Every node below this one (not itself), parents before children.
	pub fn descendants(&self) -> Vec<&Node> {
		let mut out = Vec::new();
		for c in &self.children {
			out.push(c);
			out.extend(c.descendants());
		}
		out
	}
}

/// Read the tree below `path` (one listing per folder). Depth is bounded by the 200-byte path limit.
pub fn tree(calc: &mut dyn Calculator, path: &str, entry: DirEntry) -> Result<Node> {
	let mut children = Vec::new();
	if entry.kind == EntryKind::Directory {
		let mut entries: Vec<(String, DirEntry)> = Vec::new();
		for e in calc.list_dir(path)? {
			check_name(path, &e.name)?;
			entries.push((join(path, &e.name), e));
		}
		sort(&mut entries);
		for (p, e) in entries {
			children.push(tree(calc, &p, e)?);
		}
	}
	Ok(Node {
		path: path.to_owned(),
		entry,
		children,
	})
}

/// Refuse names from the calculator that could escape a local folder or break a path.
pub fn check_name(dir: &str, name: &str) -> Result<()> {
	if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
		return Err(CliError::failure(
			"protocol",
			format!("the calculator listed an unusable name {name:?} in {dir}"),
		));
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn normalises() {
		for (input, want) in [
			("", "/"),
			("/", "/"),
			("School", "/School"),
			("/School/", "/School"),
			("//a///b/", "/a/b"),
			("/a/./b", "/a/b"),
			("/a/../b", "/b"),
			("../..", "/"),
			("a b/c.tns", "/a b/c.tns"),
		] {
			assert_eq!(normalise(input), want, "{input:?}");
		}
	}

	#[test]
	fn paths() {
		assert_eq!(join("/", "a"), "/a");
		assert_eq!(join("/a", "b"), "/a/b");
		assert_eq!(parent("/a"), "/");
		assert_eq!(parent("/a/b"), "/a");
		assert_eq!(parent("/"), "/");
		assert_eq!(name("/a/b.tns"), "b.tns");
		assert_eq!(name("/"), "/");
		assert!(is_within("/a/b", "/a"));
		assert!(is_within("/a", "/a"));
		assert!(!is_within("/ab", "/a"));
		assert!(is_within("/x", "/"));
		assert!(is_within("/A/b", "/a"), "case is ignored");
		assert!(is_within("/a", "/A"));
		assert!(!is_within("/Ab", "/a"));
		assert!(same_path("/School/A.tns", "/school/a.TNS"));
		assert!(!same_path("/a.tns", "/b.tns"));
	}

	#[test]
	fn wildcards() {
		for (p, n, want) in [
			("*", "", true),
			("*", "a.tns", true),
			("*.tns", "a.tns", true),
			("*.tns", "a.tns.bak", false),
			("a?c", "abc", true),
			("a?c", "ac", false),
			("*b*", "abc", true),
			("a*b*c", "aXbYbZc", true),
			("a*b*c", "aXbYbZ", false),
			("zażółć*", "zażółć gęślą.tns", true),
			("?", "ż", true),
			("**", "x", true),
			("A*", "a", false),
		] {
			assert_eq!(wildcard_match(p, n), want, "{p:?} {n:?}");
		}
		assert!(has_wildcard("/a/*.tns"));
		assert!(!has_wildcard("/a/b.tns"));
	}

	#[test]
	fn unsafe_names() {
		for bad in ["", ".", "..", "a/b", "a\0"] {
			assert!(check_name("/", bad).is_err(), "{bad:?}");
		}
		assert!(check_name("/", "...").is_ok());
		assert!(check_name("/", ".hidden").is_ok());
	}
}
