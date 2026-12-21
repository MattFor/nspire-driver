//! File commands: ls, tree, get, put, rm, mkdir, rmdir, mv, cp.
//!
//! Commands that change several things first check every argument and target, so that a mistake in one of
//! them is reported before anything is transferred, replaced or deleted.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use nspire_link::{DirEntry, EntryKind, Error as LinkError};
use serde_json::{Value, json};

use crate::Ctx;
use crate::cli::{GetArgs, Kind, MoveArgs, PutArgs};
use crate::error::{CliError, Result};
use crate::output::{self, entry_json, entry_line};
use crate::remote::{self, Node};

pub fn ls(ctx: &mut Ctx, arg: &str) -> Result<()> {
	let out = ctx.out;
	let calc = ctx.calc()?;
	let path = remote::normalise(arg);
	let mut entries: Vec<(String, DirEntry)> = if remote::has_wildcard(&path) {
		remote::resolve(calc, &path)?
	} else {
		match calc.list_dir(&path) {
			Ok(list) => list.into_iter().map(|e| (remote::join(&path, &e.name), e)).collect(),
			Err(LinkError::NotDirectory(_)) => vec![(path.clone(), calc.stat(&path)?)],
			Err(e) => return Err(e.into()),
		}
	};
	remote::sort(&mut entries);
	if out.json {
		return out.json(&Value::Array(entries.iter().map(|(p, e)| entry_json(p, e)).collect()));
	}
	let text: String = entries.iter().map(|(_, e)| entry_line(e)).collect();
	out.print(&text)
}

pub fn tree(ctx: &mut Ctx, arg: &str) -> Result<()> {
	let out = ctx.out;
	let calc = ctx.calc()?;
	let path = remote::normalise(arg);
	let entry = calc.stat(&path)?;
	let root = remote::tree(calc, &path, entry)?;
	if out.json {
		return out.json(&node_json(&root));
	}
	let mut text = format!("{}\n", root.path);
	draw(&root, "", &mut text);
	let all = root.descendants();
	let folders = all.iter().filter(|n| n.entry.kind == EntryKind::Directory).count();
	let bytes: u64 = all.iter().map(|n| n.entry.size).sum();
	text.push_str(&format!(
		"\n{}, {}, {}\n",
		count(folders, "folder", "folders"),
		count(all.len() - folders, "document", "documents"),
		output::size(bytes)
	));
	out.print(&text)
}

/// `1 document`, `2 documents`.
pub fn count(n: usize, one: &str, many: &str) -> String {
	format!("{n} {}", if n == 1 { one } else { many })
}

fn draw(node: &Node, indent: &str, text: &mut String) {
	for (i, c) in node.children.iter().enumerate() {
		let last = i + 1 == node.children.len();
		let (branch, more) = if last {
			("└── ", "    ")
		} else {
			("├── ", "│   ")
		};
		match c.entry.kind {
			EntryKind::Directory => text.push_str(&format!("{indent}{branch}{}/\n", c.entry.name)),
			EntryKind::File => text.push_str(&format!(
				"{indent}{branch}{}  ({})\n",
				c.entry.name,
				output::size(c.entry.size)
			)),
		}
		draw(c, &format!("{indent}{more}"), text);
	}
}

fn node_json(n: &Node) -> Value {
	let mut v = entry_json(&n.path, &n.entry);
	if n.entry.kind == EntryKind::Directory {
		v["children"] = Value::Array(n.children.iter().map(node_json).collect());
	}
	v
}

/// Write a file through a temporary name in the same folder and flush it and the folder to disk, so that no
/// truncated file is left behind and a file that exists is complete.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
	let name = path
		.file_name()
		.map(|n| n.to_string_lossy().into_owned())
		.unwrap_or_default();
	let tmp = path.with_file_name(format!(".{name}.nspire-partial"));
	// A leftover (or a link someone planted at this name) goes first; create_new never follows a link.
	let _ = fs::remove_file(&tmp);
	let old = fs::metadata(path).map(|m| m.permissions());
	let written = fs::OpenOptions::new()
		.write(true)
		.create_new(true)
		.open(&tmp)
		.and_then(|mut f| {
			// A private file stays private when it is replaced.
			if let Ok(old) = old {
				f.set_permissions(old)?;
			}
			f.write_all(data).and_then(|()| f.sync_all())
		})
		.and_then(|()| fs::rename(&tmp, path));
	written.map_err(|e| {
		let _ = fs::remove_file(&tmp);
		CliError::io(path, &e)
	})?;
	sync_dir(path)
}

/// Flush the folder holding `path`, so that a rename or a new entry in it survives a crash.
pub fn sync_dir(path: &Path) -> Result<()> {
	let dir = match path.parent() {
		Some(d) if !d.as_os_str().is_empty() => d,
		_ => Path::new("."),
	};
	fs::File::open(dir)
		.and_then(|d| d.sync_all())
		.map_err(|e| CliError::io(dir, &e))
}

pub fn get(ctx: &mut Ctx, a: &GetArgs) -> Result<()> {
	let out = ctx.out;
	let calc = ctx.calc()?;
	let items = remote::resolve_all(calc, &a.remote)?;
	let into_dir = a.local.is_dir();
	if !into_dir && a.local.as_os_str().to_string_lossy().ends_with('/') {
		return Err(CliError::not_found(format!(
			"no such local folder: {}",
			a.local.display()
		)));
	}
	if !into_dir && items.len() > 1 {
		return Err(CliError::usage(format!(
			"{} is not a folder; several documents need an existing local folder",
			a.local.display()
		)));
	}
	// Plan: local folders to create and (remote, local, size) downloads.
	let mut dirs: Vec<PathBuf> = Vec::new();
	let mut files: Vec<(String, PathBuf, u64)> = Vec::new();
	for (path, entry) in items {
		// The root's contents go straight into LOCAL.
		let dest = if into_dir && path != "/" {
			remote::check_name(remote::parent(&path), &entry.name)?;
			a.local.join(&entry.name)
		} else {
			a.local.clone()
		};
		match entry.kind {
			EntryKind::File => files.push((path, dest, entry.size)),
			EntryKind::Directory if !a.recursive => {
				return Err(CliError::failure("is_directory", format!("{path} is a folder"))
					.hint("use get -r to download folders"));
			}
			EntryKind::Directory => {
				let node = remote::tree(calc, &path, entry)?;
				dirs.push(dest.clone());
				for d in node.descendants() {
					let local = dest.join(d.path[path.len()..].trim_start_matches('/'));
					match d.entry.kind {
						EntryKind::Directory => dirs.push(local),
						EntryKind::File => files.push((d.path.clone(), local, d.entry.size)),
					}
				}
			}
		}
	}
	for (i, (path, local, _)) in files.iter().enumerate() {
		if files[..i].iter().any(|f| f.1 == *local) {
			return Err(CliError::usage(format!(
				"two documents would be saved as {}",
				local.display()
			)));
		}
		if local.is_dir() {
			return Err(CliError::failure(
				"is_directory",
				format!("cannot save {path}: {} is a folder", local.display()),
			));
		}
		if local.exists() && !a.force {
			return Err(CliError::exists(local.display()));
		}
	}
	if let Some(d) = dirs.iter().find(|d| d.exists() && !d.is_dir()) {
		return Err(CliError::failure(
			"not_directory",
			format!("{} exists and is not a folder", d.display()),
		));
	}
	for d in &dirs {
		fs::create_dir_all(d).map_err(|e| CliError::io(d, &e))?;
	}
	let mut done = Vec::new();
	for (path, local, size) in files {
		let bar = out.bar(size, remote::name(&path));
		let data = calc.read_file(&path, &mut |p| bar.update(p))?;
		bar.finish();
		write_atomic(&local, &data)?;
		out.status(format!("received {path} -> {}", local.display()));
		done.push(json!({ "remote": path, "local": local, "size": data.len() }));
	}
	if out.json {
		out.json(&json!({ "files": done, "folders": dirs }))?;
	}
	Ok(())
}

/// One file `put` sends: the local file, the document bytes, its file name and what it was converted from.
struct Upload {
	local: PathBuf,
	name: String,
	data: Vec<u8>,
	converted: Option<&'static str>,
}

fn prepare(path: &Path, kind: Option<Kind>, module: bool, out: crate::output::Out) -> Result<Upload> {
	let meta = fs::metadata(path).map_err(|e| CliError::io(path, &e))?;
	if meta.is_dir() {
		return Err(
			CliError::failure("is_directory", format!("{} is a folder", path.display()))
				.hint("put sends files; nspire restore uploads a backup folder"),
		);
	}
	let stem = path
		.file_stem()
		.map(|s| s.to_string_lossy().into_owned())
		.unwrap_or_default();
	let ext = path
		.extension()
		.map(|e| e.to_string_lossy().to_ascii_lowercase())
		.unwrap_or_default();
	let kind = if module {
		Kind::Python
	} else if let Some(k) = kind {
		k
	} else {
		match ext.as_str() {
			"tns" => Kind::Tns,
			"py" => Kind::Python,
			"txt" => {
				return Err(CliError::usage(format!("{}: a text file", path.display()))
					.hint("pass --as notes to send it as a Notes document"));
			}
			"lua" => {
				return Err(CliError::usage(format!("{}: a Lua script", path.display()))
					.hint("pass --as lua to send it as a Lua script document"));
			}
			_ => {
				return Err(
					CliError::usage(format!("{}: calculators store only .tns documents", path.display())).hint(
						"convert it with --as python, --as notes or --as lua, or send it unchanged with --as tns",
					),
				);
			}
		}
	};
	let data = fs::read(path).map_err(|e| CliError::io(path, &e))?;
	let text = || {
		String::from_utf8(data.clone()).map_err(|_| CliError::usage(format!("{} is not UTF-8 text", path.display())))
	};
	let upload = |name: String, data: Vec<u8>, converted| Upload {
		local: path.to_owned(),
		name,
		data,
		converted,
	};
	Ok(match kind {
		Kind::Tns => {
			if let Err(e @ (nspire_tns::Error::NotTns(_) | nspire_tns::Error::Container { .. })) =
				nspire_tns::Document::read(&data)
			{
				out.warn(format!(
					"{} does not look like a TI-Nspire document ({e})",
					path.display()
				));
			}
			let file = path
				.file_name()
				.map(|n| n.to_string_lossy().into_owned())
				.unwrap_or_default();
			let name = if ext == "tns" { file } else { format!("{stem}.tns") };
			upload(name, data, None)
		}
		Kind::Python => {
			let source = text()?;
			let doc = if module {
				nspire_tns::python_module(&stem, &source)
			} else {
				nspire_tns::python_program(&stem, &source)
			}
			.map_err(|e| {
				CliError::from(e).hint("the file name is the Python name: rename the file to letters, digits and _")
			})?;
			upload(
				format!("{stem}.tns"),
				doc,
				Some(if module { "python-module" } else { "python" }),
			)
		}
		Kind::Notes => upload(
			format!("{stem}.tns"),
			nspire_tns::notes(&stem, &text()?)?,
			Some("notes"),
		),
		Kind::Lua => upload(format!("{stem}.tns"), nspire_tns::lua_script(&text()?)?, Some("lua")),
	})
}

pub fn put(ctx: &mut Ctx, a: &PutArgs) -> Result<()> {
	let out = ctx.out;
	let uploads = a
		.local
		.iter()
		.map(|p| prepare(p, a.kind, a.module, out))
		.collect::<Result<Vec<_>>>()?;
	let calc = ctx.calc()?;
	let dest = remote::normalise(&a.remote);
	let mut create_pylib = false;
	let targets: Vec<String> = match remote::stat_opt(calc, &dest)? {
		Some(e) if e.kind == EntryKind::Directory => uploads.iter().map(|u| remote::join(&dest, &u.name)).collect(),
		Some(_) if uploads.len() == 1 => vec![dest.clone()],
		Some(_) => {
			return Err(CliError::failure(
				"not_directory",
				format!("{dest} is a document; several files need a folder"),
			));
		}
		None if uploads.len() == 1 && dest.to_ascii_lowercase().ends_with(".tns") => vec![dest.clone()],
		None if a.module && dest == "/PyLib" => {
			create_pylib = true;
			uploads.iter().map(|u| remote::join(&dest, &u.name)).collect()
		}
		None => {
			return Err(CliError::not_found(format!("no such folder on the calculator: {dest}"))
				.hint(format!("create it first: nspire mkdir {dest}")));
		}
	};
	let mut targets = targets;
	for i in 0..targets.len() {
		let t = targets[i].clone();
		if targets[..i].iter().any(|x| remote::same_path(x, &t)) {
			return Err(CliError::usage(format!("two files would be sent as {t}")));
		}
		match remote::stat_opt(calc, &t)? {
			Some(e) if e.kind == EntryKind::Directory => {
				return Err(CliError::failure("is_directory", format!("{t} is a folder")));
			}
			Some(_) if !a.force => return Err(CliError::exists(&t)),
			Some(_) => targets[i] = remote::spelling(calc, &t)?,
			None => {}
		}
		if a.module && remote::parent(&t) != "/PyLib" {
			out.warn(format!("{t}: Python imports modules only from /PyLib"));
		}
	}
	if create_pylib {
		calc.create_dir("/PyLib")?;
		out.status("created /PyLib");
	}
	let mut done = Vec::new();
	for (u, target) in uploads.iter().zip(&targets) {
		let bar = out.bar(u.data.len() as u64, &u.name);
		calc.write_file(target, &u.data, &mut |p| bar.update(p))?;
		bar.finish();
		let how = match u.converted {
			Some("python") => " (as a Python program)",
			Some("python-module") => " (as a Python module)",
			Some("notes") => " (as a Notes document)",
			Some("lua") => " (as a Lua script)",
			_ => "",
		};
		out.status(format!("sent {} -> {target}{how}", u.local.display()));
		done.push(json!({
			"local": u.local,
			"remote": target,
			"size": u.data.len(),
			"converted": u.converted,
		}));
	}
	if out.json {
		out.json(&json!({ "files": done }))?;
	}
	Ok(())
}

pub fn rm(ctx: &mut Ctx, args: &[String], recursive: bool) -> Result<()> {
	let out = ctx.out;
	let calc = ctx.calc()?;
	let items = remote::resolve_all(calc, args)?;
	for (path, e) in &items {
		if path == "/" {
			return Err(CliError::usage("refusing to delete the root folder"));
		}
		if e.kind == EntryKind::Directory && !recursive {
			return Err(CliError::failure("is_directory", format!("{path} is a folder"))
				.hint("rmdir deletes empty folders, rm -r deletes a folder with everything inside"));
		}
	}
	let mut removed = Vec::new();
	for (path, e) in items {
		if e.kind == EntryKind::File {
			calc.delete_file(&path)?;
			out.status(format!("deleted {path}"));
			removed.push(path);
			continue;
		}
		let node = remote::tree(calc, &path, e)?;
		let mut below = node.descendants();
		// Deepest first: a folder is empty when its turn comes.
		below.reverse();
		for n in below.into_iter().chain([&node]) {
			match n.entry.kind {
				EntryKind::File => calc.delete_file(&n.path)?,
				EntryKind::Directory => calc.delete_dir(&n.path)?,
			}
			out.status(format!("deleted {}", n.path));
			removed.push(n.path.clone());
		}
	}
	if out.json {
		out.json(&json!({ "deleted": removed }))?;
	}
	Ok(())
}

pub fn mkdir(ctx: &mut Ctx, args: &[String], parents: bool) -> Result<()> {
	let out = ctx.out;
	let calc = ctx.calc()?;
	let mut created = Vec::new();
	for arg in args {
		let path = remote::normalise(arg);
		if path == "/" {
			if parents {
				continue;
			}
			return Err(CliError::new(
				crate::error::code::EXISTS,
				"already_exists",
				"already exists: /",
			));
		}
		if !parents {
			calc.create_dir(&path)
				.map_err(|e| CliError::from(e).hint_if_exists("mkdir -p accepts folders that already exist"))?;
			out.status(format!("created {path}"));
			created.push(path);
			continue;
		}
		let mut at = String::new();
		for part in path[1..].split('/') {
			at = remote::join(if at.is_empty() { "/" } else { &at }, part);
			match remote::stat_opt(calc, &at)? {
				Some(e) if e.kind == EntryKind::Directory => {}
				Some(_) => return Err(CliError::failure("not_directory", format!("{at} is a document"))),
				None => {
					calc.create_dir(&at)?;
					out.status(format!("created {at}"));
					created.push(at.clone());
				}
			}
		}
	}
	if out.json {
		out.json(&json!({ "created": created }))?;
	}
	Ok(())
}

pub fn rmdir(ctx: &mut Ctx, args: &[String]) -> Result<()> {
	let out = ctx.out;
	let calc = ctx.calc()?;
	let mut removed = Vec::new();
	for arg in args {
		let path = remote::normalise(arg);
		calc.delete_dir(&path)?;
		out.status(format!("deleted {path}"));
		removed.push(path);
	}
	if out.json {
		out.json(&json!({ "deleted": removed }))?;
	}
	Ok(())
}

/// How `mv` carries out one move.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
	Rename,
	/// Over an existing document (`--force`): copy over it, then delete the source, so that a refused request
	/// never costs the target.
	Replace,
	/// Only the letter case changes: the calculator sees one name, so go through a temporary one.
	Recase,
}

/// `mv` and, with `copy`, `cp`.
pub fn mv(ctx: &mut Ctx, a: &MoveArgs, copy: bool) -> Result<()> {
	let out = ctx.out;
	let calc = ctx.calc()?;
	let sources = remote::resolve_all(calc, &a.from)?;
	let to = remote::normalise(&a.to);
	let to_entry = remote::stat_opt(calc, &to)?;
	// `mv /School /SCHOOL` names the source itself in a new case, not a folder to move it into.
	let into = to_entry.as_ref().is_some_and(|e| e.kind == EntryKind::Directory)
		&& !(sources.len() == 1 && remote::same_path(&to, &sources[0].0));
	if !into && sources.len() > 1 {
		return Err(match to_entry {
			Some(_) => CliError::failure("not_directory", format!("{to} is not a folder")),
			None => CliError::not_found(format!("no such folder on the calculator: {to}")),
		}
		.hint("several sources need an existing folder as the target"));
	}
	let mut plan: Vec<(String, String, Step)> = Vec::new();
	for (src, e) in &sources {
		if copy && e.kind == EntryKind::Directory {
			return Err(CliError::failure("is_directory", format!("{src} is a folder")).hint("cp copies documents"));
		}
		let target = if into { remote::join(&to, &e.name) } else { to.clone() };
		if remote::same_path(&target, src) {
			// The calculator ignores case: a new case of the name is the same entry, never another one.
			if copy || remote::name(&target) == remote::name(src) {
				return Err(CliError::usage(format!("{src} and {target} are the same")));
			}
			plan.push((src.clone(), target, Step::Recase));
			continue;
		}
		if !copy && e.kind == EntryKind::Directory && remote::is_within(&target, src) {
			return Err(CliError::usage(format!("cannot move {src} into itself")));
		}
		if plan.iter().any(|p| remote::same_path(&p.1, &target)) {
			return Err(CliError::usage(format!("two sources would end up as {target}")));
		}
		let existing = if into {
			remote::stat_opt(calc, &target)?
		} else {
			to_entry.clone()
		};
		let step = match existing {
			None => Step::Rename,
			Some(t) if t.kind == EntryKind::Directory => {
				return Err(CliError::failure("is_directory", format!("{target} is a folder")));
			}
			Some(_) if e.kind == EntryKind::Directory => {
				return Err(CliError::failure(
					"not_directory",
					format!("cannot replace the document {target} with a folder"),
				));
			}
			Some(_) if !a.force => return Err(CliError::exists(&target)),
			Some(_) => Step::Replace,
		};
		let target = if step == Step::Replace {
			remote::spelling(calc, &target)?
		} else {
			target
		};
		plan.push((src.clone(), target, step));
	}
	let mut done = Vec::new();
	for (i, (src, target, step)) in plan.into_iter().enumerate() {
		if copy {
			calc.copy_file(&src, &target, step == Step::Replace)
				.map_err(|e| CliError::from(e).force_hint())?;
			out.status(format!("copied {src} -> {target}"));
		} else {
			match step {
				Step::Rename => calc.rename(&src, &target)?,
				Step::Replace => {
					calc.copy_file(&src, &target, true)?;
					calc.delete_file(&src)?;
				}
				Step::Recase => recase(calc, &src, &target, i)?,
			}
			out.status(format!("moved {src} -> {target}"));
		}
		done.push(json!({ "from": src, "to": target }));
	}
	if out.json {
		let mut v = json!({});
		v[if copy { "copied" } else { "moved" }] = Value::Array(done);
		out.json(&v)?;
	}
	Ok(())
}

/// Rename `from` to `to`, a name differing only in case, through a temporary name next to it; if the second
/// step fails the entry gets its old name back.
fn recase(calc: &mut dyn nspire_link::Calculator, from: &str, to: &str, n: usize) -> Result<()> {
	let suffix = if calc.stat(from)?.kind == EntryKind::File {
		".tns"
	} else {
		""
	};
	let tmp = remote::join(remote::parent(from), &format!(".nspire-recase-{n}{suffix}"));
	calc.rename(from, &tmp)?;
	calc.rename(&tmp, to).map_err(|e| {
		let _ = calc.rename(&tmp, from);
		CliError::from(e)
	})
}

impl CliError {
	fn hint_if_exists(self, hint: &str) -> CliError {
		if self.kind == "already_exists" {
			self.hint(hint)
		} else {
			self
		}
	}
}

#[cfg(test)]
mod tests {
	use std::os::unix::fs::{PermissionsExt, symlink};

	use super::*;

	#[test]
	fn a_file_is_replaced_without_following_a_planted_link() {
		let dir = tempfile::tempdir().expect("tempdir");
		let victim = dir.path().join("victim");
		fs::write(&victim, b"keep").expect("victim");
		let f = dir.path().join("a.tns");
		symlink(&victim, dir.path().join(".a.tns.nspire-partial")).expect("symlink");
		write_atomic(&f, b"one").expect("written");
		assert_eq!(fs::read(&victim).expect("victim"), b"keep");
		assert!(fs::symlink_metadata(&f).expect("metadata").is_file());
		// A private file stays private.
		fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).expect("chmod");
		write_atomic(&f, b"two").expect("replaced");
		assert_eq!(fs::read(&f).expect("file"), b"two");
		assert_eq!(fs::metadata(&f).expect("metadata").permissions().mode() & 0o777, 0o600);
	}
}
