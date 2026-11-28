//! `backup` and `restore`: the whole calculator tree to a local folder and back.
//!
//! Layout: `<dir>/manifest.json` and `<dir>/documents/<calculator path>`. The manifest records the calculator,
//! every folder and document (path, size, modification time) and whether the backup finished; while it has not,
//! `<dir>/progress.jsonl` lists the documents already downloaded, so that the next run resumes.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use nspire_link::{DirEntry, EntryKind};
use serde_json::{Value, json};

use crate::Ctx;
use crate::error::{CliError, Result, code};
use crate::files::{count, write_atomic};
use crate::output::{self, version};
use crate::remote;

const MANIFEST: &str = "manifest.json";
/// Documents an unfinished backup has downloaded, one JSON object per line; removed when it finishes.
const JOURNAL: &str = "progress.jsonl";
const DOCUMENTS: &str = "documents";
const FORMAT: &str = "nspire-backup";
const FORMAT_VERSION: u64 = 1;
/// Copying this document to a calculator ends Press-to-Test; a restore never does it implicitly.
const EXIT_TEST_MODE: &str = "exit test mode.tns";

fn now() -> u64 {
	output::unix(SystemTime::now()).unwrap_or(0)
}

/// Local path of a calculator path below `<dir>/documents`. Every component was checked with
/// [`remote::check_name`] or [`checked_local`].
fn local_of(docs: &Path, path: &str) -> PathBuf {
	docs.join(path.trim_start_matches('/'))
}

pub fn backup(ctx: &mut Ctx, dir: Option<PathBuf>) -> Result<()> {
	let out = ctx.out;
	let dir = dir.unwrap_or_else(|| PathBuf::from(format!("nspire-backup-{}", output::stamp(SystemTime::now()))));
	let manifest_path = dir.join(MANIFEST);
	let calc = ctx.calc()?;
	let info = calc.info()?;
	// Read before it is overwritten below.
	let old = if manifest_path.exists() {
		Some(read_manifest(&dir)?)
	} else {
		None
	};
	if let Some(old) = &old {
		if old["device"]["id"].as_str() != Some(info.id.as_str()) {
			return Err(CliError::new(
				code::EXISTS,
				"other_device",
				format!(
					"{} holds a backup of another calculator (ID {})",
					dir.display(),
					old["device"]["id"].as_str().unwrap_or("unknown")
				),
			)
			.hint("choose a new folder for this calculator's backup"));
		}
	} else if dir.exists() && fs::read_dir(&dir).map_err(|e| CliError::io(&dir, &e))?.next().is_some() {
		return Err(CliError::new(
			code::EXISTS,
			"already_exists",
			format!("{} exists and is not an nspire backup", dir.display()),
		)
		.hint("choose a new folder name"));
	}
	let top = calc.stat("/")?;
	let root = remote::tree(calc, "/", top)?;
	let nodes = root.descendants();
	let folders: Vec<&str> = nodes
		.iter()
		.filter(|n| n.entry.kind == EntryKind::Directory)
		.map(|n| n.path.as_str())
		.collect();
	let files: Vec<(&str, &DirEntry)> = nodes
		.iter()
		.filter(|n| n.entry.kind == EntryKind::File)
		.map(|n| (n.path.as_str(), &n.entry))
		.collect();
	let mut manifest = json!({
		"format": FORMAT,
		"version": FORMAT_VERSION,
		"created_by": concat!("nspire ", env!("CARGO_PKG_VERSION")),
		"started": now(),
		"finished": null,
		"complete": false,
		"device": {
			"name": info.name,
			"id": info.id,
			"model": info.model,
			"os_version": version(info.os_version),
		},
		"folders": folders,
		"files": files.iter().map(|(p, e)| json!({
			"path": p,
			"size": e.size,
			"modified": e.modified.and_then(output::unix),
		})).collect::<Vec<_>>(),
	});
	// Only an unfinished run is resumed, from its journal; a finished backup is refreshed in full, since a
	// change that keeps the size cannot be seen without downloading.
	let journal = dir.join(JOURNAL);
	let saved = match &old {
		Some(m) if m["complete"] != true => read_journal(&journal)?,
		_ => HashMap::new(),
	};
	if saved.is_empty() && journal.exists() {
		fs::remove_file(&journal).map_err(|e| CliError::io(&journal, &e))?;
	}
	let docs = dir.join(DOCUMENTS);
	fs::create_dir_all(&docs).map_err(|e| CliError::io(&docs, &e))?;
	write_manifest(&dir, &manifest)?;
	for f in &folders {
		let local = local_of(&docs, f);
		fs::create_dir_all(&local).map_err(|e| CliError::io(&local, &e))?;
	}
	let (mut fetched, mut skipped, mut bytes) = (0usize, 0usize, 0u64);
	let resume_hint = format!(
		"the backup is incomplete; run the same command again to resume it: nspire backup {}",
		dir.display()
	);
	for (path, entry) in &files {
		let local = local_of(&docs, path);
		let modified = entry.modified.and_then(output::unix);
		let local_size = fs::metadata(&local).ok().filter(|m| m.is_file()).map(|m| m.len());
		if already_saved(saved.get(*path), entry.size, modified, local_size) {
			skipped += 1;
			continue;
		}
		let bar = out.bar(entry.size, remote::name(path));
		let data = calc
			.read_file(path, &mut |p| bar.update(p))
			.map_err(|e| CliError::from(e).hint(resume_hint.clone()))?;
		bar.finish();
		write_atomic(&local, &data)?;
		record(&journal, path, entry.size, modified)?;
		out.status(format!("received {path}"));
		fetched += 1;
		bytes += data.len() as u64;
	}
	manifest["complete"] = true.into();
	manifest["finished"] = now().into();
	write_manifest(&dir, &manifest)?;
	if journal.exists() {
		fs::remove_file(&journal).map_err(|e| CliError::io(&journal, &e))?;
	}
	out.status(format!(
		"backed up {} and {} from {} to {}{}",
		count(files.len(), "document", "documents"),
		count(folders.len(), "folder", "folders"),
		info.name,
		dir.display(),
		if skipped > 0 {
			format!(" ({skipped} already there)")
		} else {
			String::new()
		}
	));
	if out.json {
		out.json(&json!({
			"dir": dir,
			"documents": files.len(),
			"folders": folders.len(),
			"downloaded": fetched,
			"skipped": skipped,
			"bytes": bytes,
			"complete": true,
		}))?;
	}
	Ok(())
}

/// What an unfinished run downloaded: path -> (size, modification time) as listed then. A line cut short by a
/// crash is ignored.
fn read_journal(path: &Path) -> Result<HashMap<String, (u64, Option<u64>)>> {
	let text = match fs::read_to_string(path) {
		Ok(t) => t,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
		Err(e) => return Err(CliError::io(path, &e)),
	};
	Ok(text
		.lines()
		.filter_map(|l| serde_json::from_str::<Value>(l).ok())
		.filter_map(|v| {
			Some((
				v["path"].as_str()?.to_owned(),
				(v["size"].as_u64()?, v["modified"].as_u64()),
			))
		})
		.collect())
}

/// Append one downloaded document to the journal, after its file reached the disk.
fn record(journal: &Path, path: &str, size: u64, modified: Option<u64>) -> Result<()> {
	let mut line = json!({ "path": path, "size": size, "modified": modified }).to_string();
	line.push('\n');
	fs::OpenOptions::new()
		.create(true)
		.append(true)
		.open(journal)
		.and_then(|mut f| f.write_all(line.as_bytes()).and_then(|()| f.sync_data()))
		.map_err(|e| CliError::io(journal, &e))
}

/// Whether an unfinished run already saved this document as it is now: the journal has it with the same size
/// and modification time, and the local file has that size.
// ponytail: handhelds whose clock was never set report no time, so then only the size is compared.
fn already_saved(saved: Option<&(u64, Option<u64>)>, size: u64, modified: Option<u64>, local: Option<u64>) -> bool {
	saved == Some(&(size, modified)) && local == Some(size)
}

fn write_manifest(dir: &Path, manifest: &Value) -> Result<()> {
	let mut text = serde_json::to_string_pretty(manifest).map_err(|e| CliError::failure("json", e.to_string()))?;
	text.push('\n');
	write_atomic(&dir.join(MANIFEST), text.as_bytes())
}

fn read_manifest(dir: &Path) -> Result<Value> {
	let path = dir.join(MANIFEST);
	let text = fs::read_to_string(&path).map_err(|e| {
		CliError::io(&path, &e).hint(format!("{} is not a backup made by nspire backup", dir.display()))
	})?;
	let v: Value = serde_json::from_str(&text)
		.map_err(|e| CliError::failure("bad_manifest", format!("{}: {e}", path.display())))?;
	if v["format"] != FORMAT {
		return Err(CliError::failure(
			"bad_manifest",
			format!("{} is not an nspire backup manifest", path.display()),
		));
	}
	if v["version"].as_u64() != Some(FORMAT_VERSION) {
		return Err(CliError::failure(
			"bad_manifest",
			format!(
				"{}: backup format version {} is not supported",
				path.display(),
				v["version"]
			),
		)
		.hint("use the nspire version that made the backup"));
	}
	Ok(v)
}

/// A manifest path: absolute, already normal, with names a calculator and the local disk both accept.
fn checked_local(path: &str) -> Result<&str> {
	let bad = || CliError::failure("bad_manifest", format!("unsafe path {path:?} in the manifest"));
	if path == "/" || remote::normalise(path) != path {
		return Err(bad());
	}
	for part in path[1..].split('/') {
		remote::check_name("/", part).map_err(|_| bad())?;
	}
	Ok(path)
}

pub fn restore(ctx: &mut Ctx, dir: &Path, force: bool) -> Result<()> {
	let out = ctx.out;
	let manifest = read_manifest(dir)?;
	if manifest["complete"] != true {
		return Err(CliError::failure(
			"incomplete_backup",
			format!("{} is an unfinished backup", dir.display()),
		)
		.hint(format!("finish it first with: nspire backup {}", dir.display())));
	}
	let docs = dir.join(DOCUMENTS);
	let bad = |what: &str| CliError::failure("bad_manifest", format!("{}: {what}", dir.join(MANIFEST).display()));
	let mut folders = Vec::new();
	for f in manifest["folders"].as_array().ok_or_else(|| bad("no folder list"))? {
		folders.push(checked_local(f.as_str().ok_or_else(|| bad("a folder is not a string"))?)?.to_owned());
	}
	// Parents first.
	folders.sort_by_key(|f| f.matches('/').count());
	let mut files: Vec<(String, u64)> = Vec::new();
	for f in manifest["files"].as_array().ok_or_else(|| bad("no document list"))? {
		let path = checked_local(f["path"].as_str().ok_or_else(|| bad("a document has no path"))?)?;
		let size = f["size"].as_u64().ok_or_else(|| bad("a document has no size"))?;
		let name = remote::name(path).to_ascii_lowercase();
		if name == EXIT_TEST_MODE {
			out.warn(format!(
				"skipped {path}: copying it to a calculator ends Press-to-Test; send it with nspire put if that is \
				 what you want"
			));
			continue;
		}
		if !name.ends_with(".tns") {
			out.warn(format!("skipped {path}: calculators accept only .tns documents"));
			continue;
		}
		let local = local_of(&docs, path);
		let meta = fs::metadata(&local).map_err(|e| CliError::io(&local, &e))?;
		if !meta.is_file() || meta.len() != size {
			return Err(CliError::failure(
				"bad_backup",
				format!(
					"{} changed since the backup ({} bytes, expected {size})",
					local.display(),
					meta.len()
				),
			));
		}
		files.push((path.to_owned(), size));
	}
	let calc = ctx.calc()?;
	let top = calc.stat("/")?;
	// The calculator sees `/School` and `/school` as one entry: keyed without case, valued with the calculator's own spelling.
	let existing: HashMap<String, (String, DirEntry)> = remote::tree(calc, "/", top)?
		.descendants()
		.into_iter()
		.map(|n| (n.path.to_lowercase(), (n.path.clone(), n.entry.clone())))
		.collect();
	let on_calc = |p: &str| existing.get(&p.to_lowercase()).map(|(_, e)| e);
	let kind_at = |p: &str| on_calc(p).map(|e| e.kind);
	if let Some(f) = folders.iter().find(|f| kind_at(f) == Some(EntryKind::File)) {
		return Err(CliError::failure(
			"not_directory",
			format!("{f} is a document on the calculator but a folder in the backup"),
		));
	}
	if let Some((f, _)) = files.iter().find(|(f, _)| kind_at(f) == Some(EntryKind::Directory)) {
		return Err(CliError::failure(
			"is_directory",
			format!("{f} is a folder on the calculator but a document in the backup"),
		));
	}
	let replaced: Vec<&String> = files.iter().map(|(f, _)| f).filter(|f| on_calc(f).is_some()).collect();
	if !replaced.is_empty() && !force {
		let first: Vec<&str> = replaced.iter().take(3).map(|s| s.as_str()).collect();
		return Err(CliError::new(
			code::EXISTS,
			"already_exists",
			format!(
				"{} from the backup {} already on the calculator ({}{})",
				count(replaced.len(), "document", "documents"),
				if replaced.len() == 1 { "is" } else { "are" },
				first.join(", "),
				if replaced.len() > 3 { ", ..." } else { "" }
			),
		)
		.hint("nothing was sent; pass --force to replace them"));
	}
	let total: u64 = files.iter().map(|(_, s)| s).sum();
	let freed: u64 = replaced.iter().filter_map(|f| on_calc(f)).map(|e| e.size).sum();
	let free = calc.info()?.free_storage;
	if total.saturating_sub(freed) > free {
		return Err(CliError::new(
			code::STORAGE_FULL,
			"storage_full",
			format!(
				"the backup needs {} but the calculator has {} free",
				output::size(total.saturating_sub(freed)),
				output::size(free)
			),
		)
		.hint("nothing was sent; free space by deleting documents (nspire rm)"));
	}
	let mut created = 0;
	for f in &folders {
		if kind_at(f).is_none() {
			calc.create_dir(f)?;
			out.status(format!("created {f}"));
			created += 1;
		}
	}
	let finish_hint = format!(
		"the restore is incomplete; run nspire restore {} --force to finish it",
		dir.display()
	);
	for (i, (path, size)) in files.iter().enumerate() {
		let local = local_of(&docs, path);
		// A document is replaced under the name it has on the calculator.
		let path = existing.get(&path.to_lowercase()).map_or(path, |(p, _)| p);
		let data = fs::read(&local).map_err(|e| CliError::io(&local, &e))?;
		let bar = out.bar(*size, remote::name(path));
		calc.write_file(path, &data, &mut |p| bar.update(p)).map_err(|e| {
			let e = CliError::from(e);
			if i > 0 || created > 0 {
				e.hint(finish_hint.clone())
			} else {
				e
			}
		})?;
		bar.finish();
		out.status(format!("sent {path}"));
	}
	out.status(format!(
		"restored {} and {} from {}",
		count(files.len(), "document", "documents"),
		count(created, "new folder", "new folders"),
		dir.display()
	));
	if out.json {
		out.json(&json!({
			"dir": dir,
			"documents": files.len(),
			"replaced": replaced.len(),
			"folders_created": created,
			"bytes": total,
		}))?;
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn resume_skips_only_unchanged_documents() {
		let entry = (100, Some(1_763_400_000));
		assert!(already_saved(Some(&entry), 100, Some(1_763_400_000), Some(100)));
		assert!(
			!already_saved(Some(&entry), 100, Some(1_763_400_001), Some(100)),
			"modified since"
		);
		assert!(
			!already_saved(Some(&entry), 101, Some(1_763_400_000), Some(100)),
			"size changed"
		);
		assert!(
			!already_saved(Some(&entry), 100, Some(1_763_400_000), Some(99)),
			"local file damaged"
		);
		assert!(
			!already_saved(Some(&entry), 100, Some(1_763_400_000), None),
			"local file missing"
		);
		assert!(
			!already_saved(None, 100, Some(1_763_400_000), Some(100)),
			"not downloaded by the last run"
		);
		assert!(already_saved(Some(&(5, None)), 5, None, Some(5)), "no clock: size only");
	}

	#[test]
	fn manifest_paths_are_checked() {
		assert!(checked_local("/a/b.tns").is_ok());
		for bad in ["/", "a.tns", "/a/../b.tns", "/a//b.tns", "/a/", "/./a.tns", "/a\0b.tns"] {
			assert!(checked_local(bad).is_err(), "{bad:?}");
		}
	}
}
