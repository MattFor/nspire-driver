//! In-memory document filesystem with the semantics OS 6.4 shows on the link (protocol.md §12). Entries keep
//! insertion order, like the handheld's unsorted listings. Errors are the `FF xx` status codes of §7.

/// Status codes (§7) the filesystem produces.
pub mod status {
	/// Success.
	pub const OK: u8 = 0x00;
	/// Out of memory (storage full).
	pub const OUT_OF_MEMORY: u8 = 0x02;
	/// OS installation failed.
	pub const OS_FAILED: u8 = 0x04;
	/// Request too large (path of 260 bytes or more).
	pub const TOO_LARGE: u8 = 0x07;
	/// Parent folder does not exist (PutFile, after the data).
	pub const NO_PARENT: u8 = 0x09;
	/// File or folder does not exist.
	pub const NOT_FOUND: u8 = 0x0A;
	/// Not a file.
	pub const NOT_A_FILE: u8 = 0x0C;
	/// Invalid name: unpadded or empty path.
	pub const INVALID_NAME: u8 = 0x0F;
	/// Not currently listing.
	pub const NOT_LISTING: u8 = 0x10;
	/// No more entries.
	pub const NO_MORE_ENTRIES: u8 = 0x11;
	/// Already exists.
	pub const EXISTS: u8 = 0x12;
	/// Path too long.
	pub const PATH_TOO_LONG: u8 = 0x13;
	/// Invalid file name; TI's status table calls it "folders nested too deep".
	pub const BAD_FILE_NAME: u8 = 0x14;
	/// Wrong or missing extension; also Copy of a folder.
	pub const BAD_EXTENSION: u8 = 0x15;
	/// Forbidden characters in the name.
	pub const FORBIDDEN_CHARS: u8 = 0x16;
	/// Folder not empty.
	pub const NOT_EMPTY: u8 = 0x18;
	/// OS upgrade type not recognised.
	pub const OS_UNRECOGNISED: u8 = 0x20;
	/// Anti-downgrade protection.
	pub const OS_DOWNGRADE: u8 = 0x80;
}

use status::*;

/// One file or folder as the handheld reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Entry {
	/// Name without a path.
	pub name: String,
	/// Folder.
	pub is_dir: bool,
	/// Size in bytes (0 for folders).
	pub size: u64,
	/// Modification time in the handheld's clock (§12.8).
	pub mtime: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Node {
	File { data: Vec<u8>, mtime: u32 },
	Dir { children: Vec<(String, Node)>, mtime: u32 },
}

impl Node {
	fn entry(&self, name: &str) -> Entry {
		match self {
			Node::File { data, mtime } => Entry {
				name: name.into(),
				is_dir: false,
				size: data.len() as u64,
				mtime: *mtime,
			},
			Node::Dir { mtime, .. } => Entry {
				name: name.into(),
				is_dir: true,
				size: 0,
				mtime: *mtime,
			},
		}
	}

	fn bytes(&self) -> u64 {
		match self {
			Node::File { data, .. } => data.len() as u64,
			Node::Dir { children, .. } => children.iter().map(|(_, n)| n.bytes()).sum(),
		}
	}
}

/// Names match case-insensitively; an entry keeps the case it was created with (§12.9). Only ASCII case was
/// verified, so only ASCII letters fold.
fn same(a: &str, b: &str) -> bool {
	a.eq_ignore_ascii_case(b)
}

fn same_path(a: &[&str], b: &[&str]) -> bool {
	a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y))
}

/// Split an absolute path into its components. `/` has none; relative paths, empty components and a trailing
/// `/` are refused.
pub(crate) fn components(path: &str) -> Option<Vec<&str>> {
	let rest = path.strip_prefix('/')?;
	if rest.is_empty() {
		return Some(Vec::new());
	}
	let parts: Vec<&str> = rest.split('/').collect();
	if parts.iter().any(|p| p.is_empty()) {
		return None;
	}
	Some(parts)
}

/// The document filesystem ("My Documents").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fs {
	root: Node,
}

impl Default for Fs {
	fn default() -> Self {
		Fs::new()
	}
}

impl Fs {
	/// An empty filesystem.
	pub fn new() -> Fs {
		Fs {
			root: Node::Dir {
				children: Vec::new(),
				mtime: 0,
			},
		}
	}

	fn node(&self, parts: &[&str]) -> Option<&Node> {
		let mut node = &self.root;
		for part in parts {
			let Node::Dir { children, .. } = node else {
				return None;
			};
			node = &children.iter().find(|(n, _)| same(n, part))?.1;
		}
		Some(node)
	}

	fn dir_mut(&mut self, parts: &[&str]) -> Option<&mut Vec<(String, Node)>> {
		let mut node = &mut self.root;
		for part in parts {
			let Node::Dir { children, .. } = node else {
				return None;
			};
			node = &mut children.iter_mut().find(|(n, _)| same(n, part))?.1;
		}
		match node {
			Node::Dir { children, .. } => Some(children),
			Node::File { .. } => None,
		}
	}

	fn lookup(&self, path: &str) -> Result<&Node, u8> {
		let parts = components(path).ok_or(NOT_FOUND)?;
		self.node(&parts).ok_or(NOT_FOUND)
	}

	/// Insert or replace `node` at `parts`, keeping the position of a replaced entry.
	fn insert(&mut self, parts: &[&str], node: Node) -> Result<(), u8> {
		let (name, parent) = parts.split_last().ok_or(BAD_FILE_NAME)?;
		let children = self.dir_mut(parent).ok_or(NOT_FOUND)?;
		match children.iter_mut().find(|(n, _)| same(n, name)) {
			Some(slot) => slot.1 = node,
			None => children.push(((*name).into(), node)),
		}
		Ok(())
	}

	fn remove(&mut self, parts: &[&str]) -> Option<Node> {
		let (name, parent) = parts.split_last()?;
		let children = self.dir_mut(parent)?;
		let i = children.iter().position(|(n, _)| same(n, name))?;
		Some(children.remove(i).1)
	}

	/// Create `path` and any missing parent folders (test setup; no name rules). Replaces an existing file.
	pub fn add_file(&mut self, path: &str, data: &[u8], mtime: u32) -> Result<(), u8> {
		let parts = components(path).ok_or(BAD_FILE_NAME)?;
		let (_, parent) = parts.split_last().ok_or(BAD_FILE_NAME)?;
		self.add_dirs(parent, mtime)?;
		self.insert(
			&parts,
			Node::File {
				data: data.to_vec(),
				mtime,
			},
		)
	}

	/// Create folder `path` and any missing parents (test setup; no name rules).
	pub fn add_dir(&mut self, path: &str, mtime: u32) -> Result<(), u8> {
		let parts = components(path).ok_or(BAD_FILE_NAME)?;
		self.add_dirs(&parts, mtime)
	}

	fn add_dirs(&mut self, parts: &[&str], mtime: u32) -> Result<(), u8> {
		for i in 1..=parts.len() {
			match self.node(&parts[..i]) {
				Some(Node::Dir { .. }) => {}
				Some(Node::File { .. }) => return Err(NOT_A_FILE),
				None => self.insert(
					&parts[..i],
					Node::Dir {
						children: Vec::new(),
						mtime,
					},
				)?,
			}
		}
		Ok(())
	}

	/// Set the modification time of an existing path.
	pub fn set_mtime(&mut self, path: &str, new: u32) -> Result<(), u8> {
		let parts = components(path).ok_or(NOT_FOUND)?;
		let (name, parent) = parts.split_last().ok_or(NOT_FOUND)?;
		let children = self.dir_mut(parent).ok_or(NOT_FOUND)?;
		let node = &mut children.iter_mut().find(|(n, _)| same(n, name)).ok_or(NOT_FOUND)?.1;
		match node {
			Node::File { mtime, .. } | Node::Dir { mtime, .. } => *mtime = new,
		}
		Ok(())
	}

	/// Contents of a file.
	pub fn read(&self, path: &str) -> Result<&[u8], u8> {
		match self.lookup(path)? {
			Node::File { data, .. } => Ok(data),
			Node::Dir { .. } => Err(NOT_A_FILE),
		}
	}

	/// Contents of the file stored under exactly `path` (case-sensitive, unlike the handheld's own lookups).
	pub fn read_exact(&self, path: &str) -> Result<&[u8], u8> {
		let mut node = &self.root;
		for part in components(path).ok_or(NOT_FOUND)? {
			let Node::Dir { children, .. } = node else {
				return Err(NOT_FOUND);
			};
			node = &children.iter().find(|(n, _)| n == part).ok_or(NOT_FOUND)?.1;
		}
		match node {
			Node::File { data, .. } => Ok(data),
			Node::Dir { .. } => Err(NOT_A_FILE),
		}
	}

	/// Attributes of a path; `/` is a folder with mtime 0.
	pub fn stat(&self, path: &str) -> Result<Entry, u8> {
		let parts = components(path).ok_or(NOT_FOUND)?;
		let node = self.node(&parts).ok_or(NOT_FOUND)?;
		Ok(node.entry(parts.last().copied().unwrap_or("")))
	}

	/// Entries of a folder in the handheld's order.
	pub fn list(&self, path: &str) -> Result<Vec<Entry>, u8> {
		match self.lookup(path)? {
			Node::Dir { children, .. } => Ok(children.iter().map(|(n, node)| node.entry(n)).collect()),
			Node::File { .. } => Err(NOT_FOUND),
		}
	}

	/// Every path below `/` with its attributes, depth first.
	pub fn walk(&self) -> Vec<(String, Entry)> {
		fn go(prefix: &str, node: &Node, out: &mut Vec<(String, Entry)>) {
			if let Node::Dir { children, .. } = node {
				for (name, child) in children {
					let path = format!("{prefix}/{name}");
					out.push((path.clone(), child.entry(name)));
					go(&path, child, out);
				}
			}
		}
		let mut out = Vec::new();
		go("", &self.root, &mut out);
		out
	}

	/// Bytes used by file contents.
	pub fn used(&self) -> u64 {
		self.root.bytes()
	}

	/// Whether `path` exists.
	pub fn exists(&self, path: &str) -> bool {
		self.lookup(path).is_ok()
	}

	/// Store a whole file (end of PutFile): `FF 09` if the parent folder is missing, `FF 0C` if a folder has
	/// that name.
	pub(crate) fn write(&mut self, path: &str, data: Vec<u8>, mtime: u32) -> Result<(), u8> {
		let parts = components(path).ok_or(BAD_FILE_NAME)?;
		let (_, parent) = parts.split_last().ok_or(BAD_FILE_NAME)?;
		if !matches!(self.node(parent), Some(Node::Dir { .. })) {
			return Err(NO_PARENT);
		}
		if let Some(Node::Dir { .. }) = self.node(&parts) {
			return Err(NOT_A_FILE);
		}
		self.insert(&parts, Node::File { data, mtime })
	}

	pub(crate) fn delete_file(&mut self, path: &str) -> Result<(), u8> {
		let parts = components(path).ok_or(NOT_FOUND)?;
		match self.node(&parts) {
			None => Err(NOT_FOUND),
			Some(Node::Dir { .. }) => Err(NOT_A_FILE),
			Some(Node::File { .. }) => {
				self.remove(&parts);
				Ok(())
			}
		}
	}

	pub(crate) fn mkdir(&mut self, path: &str, mtime: u32, max_depth: Option<usize>) -> Result<(), u8> {
		let parts = components(path).ok_or(BAD_FILE_NAME)?;
		let (_, parent) = parts.split_last().ok_or(EXISTS)?;
		if self.node(&parts).is_some() {
			return Err(EXISTS);
		}
		if !matches!(self.node(parent), Some(Node::Dir { .. })) {
			return Err(NOT_FOUND);
		}
		if max_depth.is_some_and(|d| parts.len() > d) {
			return Err(BAD_FILE_NAME);
		}
		self.insert(
			&parts,
			Node::Dir {
				children: Vec::new(),
				mtime,
			},
		)
	}

	pub(crate) fn rmdir(&mut self, path: &str, recursive: bool) -> Result<(), u8> {
		let parts = components(path).ok_or(NOT_FOUND)?;
		if parts.is_empty() {
			return Err(BAD_FILE_NAME);
		}
		match self.node(&parts) {
			Some(Node::Dir { children, .. }) if children.is_empty() || recursive => {
				self.remove(&parts);
				Ok(())
			}
			Some(Node::Dir { .. }) => Err(NOT_EMPTY),
			_ => Err(NOT_FOUND),
		}
	}

	/// Move `src` to `dst`. `dst_is_file_ok` decides the extension rule for files.
	pub(crate) fn rename(&mut self, src: &str, dst: &str, ext_ok: impl Fn(&str) -> bool) -> Result<(), u8> {
		let sp = components(src).ok_or(NOT_FOUND)?;
		let dp = components(dst).ok_or(BAD_FILE_NAME)?;
		let src_node = self.node(&sp).ok_or(NOT_FOUND)?;
		if sp.is_empty() {
			return Err(BAD_FILE_NAME);
		}
		let (dname, dparent) = dp.split_last().ok_or(EXISTS)?;
		if self.node(&dp).is_some() {
			return Err(EXISTS);
		}
		if matches!(src_node, Node::File { .. }) && !ext_ok(dname) {
			return Err(BAD_EXTENSION);
		}
		if !matches!(self.node(dparent), Some(Node::Dir { .. })) {
			return Err(NOT_FOUND);
		}
		// A folder cannot move into itself (names compared case-insensitively). [inferred: FF 14 is not verified]
		if dp.len() > sp.len() && same_path(&dp[..sp.len()], &sp) {
			return Err(BAD_FILE_NAME);
		}
		let node = self.remove(&sp).ok_or(NOT_FOUND)?;
		self.insert(&dp, node)
	}

	/// Copy file `src` to `dst`, overwriting a file there.
	pub(crate) fn copy(&mut self, src: &str, dst: &str, mtime: u32, ext_ok: impl Fn(&str) -> bool) -> Result<u64, u8> {
		let sp = components(src).ok_or(NOT_FOUND)?;
		let dp = components(dst).ok_or(BAD_FILE_NAME)?;
		let data = match self.node(&sp) {
			None => return Err(NOT_FOUND),
			Some(Node::Dir { .. }) => return Err(BAD_EXTENSION),
			Some(Node::File { data, .. }) => data.clone(),
		};
		let (dname, dparent) = dp.split_last().ok_or(BAD_FILE_NAME)?;
		if !ext_ok(dname) {
			return Err(BAD_EXTENSION);
		}
		match self.node(&dp) {
			Some(Node::Dir { .. }) => return Err(NOT_A_FILE),
			Some(Node::File { .. }) if same_path(&sp, &dp) => return Ok(0),
			_ => {}
		}
		if !matches!(self.node(dparent), Some(Node::Dir { .. })) {
			return Err(NOT_FOUND);
		}
		let len = data.len() as u64;
		self.insert(&dp, Node::File { data, mtime })?;
		Ok(len)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn tns(name: &str) -> bool {
		name.ends_with(".tns")
	}

	#[test]
	fn paths() {
		assert_eq!(components("/"), Some(vec![]));
		assert_eq!(components("/a/b.tns"), Some(vec!["a", "b.tns"]));
		assert_eq!(components("a"), None);
		assert_eq!(components("/a//b"), None);
		assert_eq!(components("/a/"), None);
		assert_eq!(components(""), None);
	}

	#[test]
	fn os64_semantics() {
		let mut fs = Fs::new();
		fs.add_file("/School/a.tns", b"abc", 5).expect("setup");
		assert_eq!(fs.stat("/").map(|e| (e.is_dir, e.size, e.mtime)), Ok((true, 0, 0)));
		assert_eq!(fs.list("/School").map(|l| l.len()), Ok(1));
		assert_eq!(fs.list("/nope"), Err(NOT_FOUND));
		assert_eq!(fs.list("/School/a.tns"), Err(NOT_FOUND));
		assert_eq!(fs.rmdir("/School", false), Err(NOT_EMPTY));
		assert_eq!(fs.delete_file("/School"), Err(NOT_A_FILE));
		assert_eq!(fs.delete_file("/School/x.tns"), Err(NOT_FOUND));
		assert_eq!(fs.mkdir("/School", 1, None), Err(EXISTS));
		assert_eq!(fs.mkdir("/x/y", 1, None), Err(NOT_FOUND));
		assert_eq!(fs.mkdir("/School/Sub", 1, Some(1)), Err(BAD_FILE_NAME));
		assert_eq!(fs.write("/missing/f.tns", vec![], 1), Err(NO_PARENT));
		assert_eq!(fs.copy("/School/a.tns", "/b.tns", 9, tns), Ok(3));
		assert_eq!(fs.copy("/School/a.tns", "/b.tns", 9, tns), Ok(3));
		assert_eq!(fs.copy("/School", "/c.tns", 9, tns), Err(BAD_EXTENSION));
		assert_eq!(fs.copy("/School/a.tns", "/c.txt", 9, tns), Err(BAD_EXTENSION));
		assert_eq!(fs.rename("/b.tns", "/School/a.tns", tns), Err(EXISTS));
		assert_eq!(fs.rename("/b.tns", "/b.txt", tns), Err(BAD_EXTENSION));
		assert_eq!(fs.rename("/School", "/School/In", tns), Err(BAD_FILE_NAME));
		assert_eq!(fs.rename("/School", "/Uni", tns), Ok(()));
		assert_eq!(fs.read("/Uni/a.tns"), Ok(&b"abc"[..]));
		assert_eq!(fs.rmdir("/Uni", true), Ok(()));
		assert_eq!(fs.used(), 3);
		assert_eq!(fs.walk().len(), 1);
	}

	#[test]
	fn names_match_case_insensitively_and_keep_their_case() {
		let mut fs = Fs::new();
		fs.add_file("/Docs/a.tns", b"1", 0).expect("setup");
		assert_eq!(fs.read("/DOCS/A.TNS"), Ok(&b"1"[..]));
		fs.write("/docs/A.tns", b"2".to_vec(), 1).expect("replace");
		assert_eq!(
			fs.walk().iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(),
			["/Docs", "/Docs/a.tns"]
		);
		assert_eq!(fs.read("/Docs/a.tns"), Ok(&b"2"[..]));
		assert_eq!(fs.read_exact("/Docs/a.tns"), Ok(&b"2"[..]));
		assert_eq!(fs.read_exact("/docs/a.tns"), Err(NOT_FOUND));
		assert_eq!(fs.mkdir("/dOcS", 2, None), Err(EXISTS));
		assert_eq!(fs.rename("/Docs/a.tns", "/Docs/A.tns", tns), Err(EXISTS));
		assert_eq!(fs.copy("/Docs/a.tns", "/docs/A.TNS", 3, |_| true), Ok(0));
		assert_eq!(fs.rename("/Docs", "/docs/Sub", tns), Err(BAD_FILE_NAME));
		fs.delete_file("/DOCS/A.TNS").expect("delete");
		assert_eq!(fs.rmdir("/docs", false), Ok(()));
	}

	#[test]
	fn replace_keeps_order() {
		let mut fs = Fs::new();
		for n in ["/c.tns", "/a.tns", "/b.tns"] {
			fs.add_file(n, b"x", 0).expect("setup");
		}
		fs.write("/a.tns", b"yy".to_vec(), 3).expect("overwrite");
		let names: Vec<_> = fs.list("/").expect("list").into_iter().map(|e| e.name).collect();
		assert_eq!(names, ["c.tns", "a.tns", "b.tns"]);
	}
}
