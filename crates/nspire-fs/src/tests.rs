//! Unit tests of the inode table, caching, open files, uploads, renames and name rules against an in-process
//! fake calculator that records every request.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use fuser::{Errno, FileType};
use nspire_link::{
	Battery, Calculator, Cancel, DeviceInfo, DirEntry, EntryKind, Error, Family, Key, Progress, Result, Screenshot,
	TransportError, Version,
};

use super::{Core, MAX_FILE, ROOT, SCRATCH_LIMIT, errno, save};
use crate::caller;

const LONG: Duration = Duration::from_secs(3600);

#[derive(Default)]
struct FakeState {
	/// Path to contents; `None` is a folder. `/` is implicit.
	fs: BTreeMap<String, Option<Vec<u8>>>,
	/// Every request as `op path`.
	calls: Vec<String>,
	/// One-shot failures: the next request whose `op path` starts with the prefix fails.
	fail: Vec<(&'static str, Error)>,
	/// Unplugged: every request fails.
	gone: bool,
	free: u64,
	/// Time a write takes.
	write_delay: Duration,
	/// Time a read takes.
	read_delay: Duration,
	/// The caller's cancel check, asked before every request.
	cancel: Option<Cancel>,
	/// How long the calculator seems silent to that check.
	quiet: Duration,
	/// Run once by the first request whose `op path` starts with the prefix, after its cancel check.
	on_call: Option<(&'static str, Hook)>,
}

type Hook = Box<dyn FnOnce() + Send>;

/// A calculator with nspire-link's semantics (rename refuses an existing target, copy overwrites only when
/// asked, only `.tns` documents are stored), in memory.
#[derive(Clone)]
struct Fake(Arc<Mutex<FakeState>>);

fn parent(path: &str) -> &str {
	match path.rfind('/') {
		Some(0) | None => "/",
		Some(i) => &path[..i],
	}
}

fn base(path: &str) -> &str {
	path.rsplit('/').next().unwrap_or(path)
}

fn tns(path: &str) -> bool {
	path.to_ascii_lowercase().ends_with(".tns")
}

impl Fake {
	fn new() -> Fake {
		Fake(Arc::new(Mutex::new(FakeState {
			free: 1 << 30,
			..FakeState::default()
		})))
	}

	fn st(&self) -> MutexGuard<'_, FakeState> {
		self.0.lock().unwrap()
	}

	fn put(&self, path: &str, data: &[u8]) -> &Fake {
		self.st().fs.insert(path.into(), Some(data.to_vec()));
		self
	}

	fn dir(&self, path: &str) -> &Fake {
		self.st().fs.insert(path.into(), None);
		self
	}

	fn file(&self, path: &str) -> Option<Vec<u8>> {
		self.st().fs.get(path).cloned().flatten()
	}

	fn exists(&self, path: &str) -> bool {
		self.st().fs.contains_key(path)
	}

	fn calls(&self) -> Vec<String> {
		self.st().calls.clone()
	}

	fn count(&self, op: &str) -> usize {
		self.st()
			.calls
			.iter()
			.filter(|c| c.split(' ').next() == Some(op))
			.count()
	}

	fn clear(&self) {
		self.st().calls.clear();
	}

	fn fail(&self, op: &'static str, e: Error) {
		self.st().fail.push((op, e));
	}

	fn on_call(&self, op: &'static str, f: impl FnOnce() + Send + 'static) {
		self.st().on_call = Some((op, Box::new(f)));
	}

	/// A core whose recovery folder is unused: tests that check it pass their own.
	fn core(&self, ttl: Duration, read_only: bool) -> Core {
		self.core_saving_to(
			ttl,
			read_only,
			std::env::temp_dir().join("nspire-fs-unit-never-written"),
		)
	}

	fn core_saving_to(&self, ttl: Duration, read_only: bool, recovery: PathBuf) -> Core {
		Core::new(
			Arc::new(Mutex::new(Box::new(self.clone()))),
			ttl,
			read_only,
			(1000, 1000),
			recovery,
		)
	}
}

impl FakeState {
	fn begin(&mut self, op: &'static str, path: &str) -> Result<()> {
		let call = format!("{op} {path}");
		if self.gone {
			self.calls.push(call);
			return Err(Error::Transport(TransportError::Disconnected));
		}
		if self.cancel.as_ref().is_some_and(|c| c(self.quiet)) {
			return Err(Error::Transport(TransportError::Io("cancelled".into())));
		}
		if self
			.on_call
			.as_ref()
			.is_some_and(|(prefix, _)| call.starts_with(prefix))
			&& let Some((_, f)) = self.on_call.take()
		{
			f();
		}
		let failure = self.fail.iter().position(|(prefix, _)| call.starts_with(prefix));
		self.calls.push(call);
		match failure {
			Some(i) => Err(self.fail.remove(i).1),
			None => Ok(()),
		}
	}

	fn kind(&self, path: &str) -> Option<EntryKind> {
		if path == "/" {
			return Some(EntryKind::Directory);
		}
		self.fs.get(path).map(|v| match v {
			Some(_) => EntryKind::File,
			None => EntryKind::Directory,
		})
	}

	fn parent_ok(&self, path: &str) -> Result<()> {
		match self.kind(parent(path)) {
			Some(EntryKind::Directory) => Ok(()),
			Some(EntryKind::File) => Err(Error::NotDirectory(parent(path).into())),
			None => Err(Error::NotFound(parent(path).into())),
		}
	}

	fn entry(&self, path: &str) -> Option<DirEntry> {
		let kind = self.kind(path)?;
		Some(DirEntry {
			name: base(path).into(),
			kind,
			size: self.fs.get(path).cloned().flatten().map_or(0, |d| d.len() as u64),
			modified: None,
		})
	}

	fn size(&self, path: &str) -> u64 {
		self.fs.get(path).cloned().flatten().map_or(0, |d| d.len() as u64)
	}
}

impl Calculator for Fake {
	fn set_cancel(&mut self, cancel: Option<Cancel>) {
		self.st().cancel = cancel;
	}

	fn info(&mut self) -> Result<DeviceInfo> {
		let mut s = self.st();
		s.begin("info", "")?;
		let v = Version::default();
		Ok(DeviceInfo {
			name: "Fake".into(),
			id: "0".into(),
			hardware_type: 0,
			model: "Fake".into(),
			cas: false,
			os_version: v,
			boot1_version: v,
			boot2_version: v,
			free_storage: s.free,
			total_storage: 100 << 20,
			free_ram: 0,
			total_ram: 0,
			battery: Battery::Ok,
			charging: false,
			lcd_width: 320,
			lcd_height: 240,
			lcd_bpp: 16,
			os_extension: ".tcc2".into(),
			file_extension: ".tns".into(),
			run_level: 4,
			family: Family::CxII,
			extended_records: Vec::new(),
		})
	}

	fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>> {
		let mut s = self.st();
		s.begin("list", path)?;
		match s.kind(path) {
			None => return Err(Error::NotFound(path.into())),
			Some(EntryKind::File) => return Err(Error::NotDirectory(path.into())),
			Some(EntryKind::Directory) => {}
		}
		Ok(s.fs
			.keys()
			.filter(|k| parent(k) == path)
			.filter_map(|k| s.entry(k))
			.collect())
	}

	fn stat(&mut self, path: &str) -> Result<DirEntry> {
		let mut s = self.st();
		s.begin("stat", path)?;
		s.entry(path).ok_or_else(|| Error::NotFound(path.into()))
	}

	fn read_file(&mut self, path: &str, _progress: &mut dyn FnMut(Progress)) -> Result<Vec<u8>> {
		let mut s = self.st();
		s.begin("read", path)?;
		thread::sleep(s.read_delay);
		match s.fs.get(path) {
			Some(Some(d)) => Ok(d.clone()),
			Some(None) => Err(Error::IsDirectory(path.into())),
			None => Err(Error::NotFound(path.into())),
		}
	}

	fn write_file(&mut self, path: &str, data: &[u8], _progress: &mut dyn FnMut(Progress)) -> Result<()> {
		let mut s = self.st();
		thread::sleep(s.write_delay);
		s.begin("write", path)?;
		s.parent_ok(path)?;
		if s.kind(path) == Some(EntryKind::Directory) {
			return Err(Error::IsDirectory(path.into()));
		}
		if !tns(path) {
			return Err(Error::InvalidPath(path.into()));
		}
		let old = s.size(path);
		if data.len() as u64 > s.free + old {
			return Err(Error::StorageFull);
		}
		s.free = s.free + old - data.len() as u64;
		s.fs.insert(path.into(), Some(data.to_vec()));
		Ok(())
	}

	fn delete_file(&mut self, path: &str) -> Result<()> {
		let mut s = self.st();
		s.begin("delete", path)?;
		match s.kind(path) {
			None => Err(Error::NotFound(path.into())),
			Some(EntryKind::Directory) => Err(Error::IsDirectory(path.into())),
			Some(EntryKind::File) => {
				s.free += s.size(path);
				s.fs.remove(path);
				Ok(())
			}
		}
	}

	fn create_dir(&mut self, path: &str) -> Result<()> {
		let mut s = self.st();
		s.begin("mkdir", path)?;
		if s.kind(path).is_some() {
			return Err(Error::AlreadyExists(path.into()));
		}
		s.parent_ok(path)?;
		s.fs.insert(path.into(), None);
		Ok(())
	}

	fn delete_dir(&mut self, path: &str) -> Result<()> {
		let mut s = self.st();
		s.begin("rmdir", path)?;
		match s.kind(path) {
			None => Err(Error::NotFound(path.into())),
			Some(EntryKind::File) => Err(Error::NotDirectory(path.into())),
			Some(EntryKind::Directory) if s.fs.keys().any(|k| parent(k) == path) => Err(Error::NotEmpty(path.into())),
			Some(EntryKind::Directory) => {
				s.fs.remove(path);
				Ok(())
			}
		}
	}

	fn rename(&mut self, from: &str, to: &str) -> Result<()> {
		let mut s = self.st();
		s.begin("rename", &format!("{from} {to}"))?;
		let Some(kind) = s.kind(from) else {
			return Err(Error::NotFound(from.into()));
		};
		if s.kind(to).is_some() {
			return Err(Error::AlreadyExists(to.into()));
		}
		s.parent_ok(to)?;
		if kind == EntryKind::File && !tns(to) {
			return Err(Error::InvalidPath(to.into()));
		}
		let moved: Vec<String> =
			s.fs.keys()
				.filter(|k| *k == from || k.starts_with(&format!("{from}/")))
				.cloned()
				.collect();
		for k in moved {
			let v = s.fs.remove(&k).flatten();
			s.fs.insert(format!("{to}{}", &k[from.len()..]), v);
		}
		Ok(())
	}

	fn copy_file(&mut self, from: &str, to: &str, overwrite: bool) -> Result<()> {
		let mut s = self.st();
		s.begin("copy", &format!("{from} {to}"))?;
		let data = match s.fs.get(from) {
			None => return Err(Error::NotFound(from.into())),
			Some(None) => return Err(Error::IsDirectory(from.into())),
			Some(Some(d)) => d.clone(),
		};
		match s.kind(to) {
			Some(EntryKind::Directory) => return Err(Error::IsDirectory(to.into())),
			Some(EntryKind::File) if !overwrite => return Err(Error::AlreadyExists(to.into())),
			_ => {}
		}
		if !tns(to) {
			return Err(Error::InvalidPath(to.into()));
		}
		s.parent_ok(to)?;
		let old = s.size(to);
		if data.len() as u64 > s.free + old {
			return Err(Error::StorageFull);
		}
		s.free = s.free + old - data.len() as u64;
		s.fs.insert(to.into(), Some(data));
		Ok(())
	}

	fn screenshot(&mut self) -> Result<Screenshot> {
		Err(Error::Unsupported("screenshot".into()))
	}

	fn send_key(&mut self, _key: Key) -> Result<()> {
		Err(Error::Unsupported("keys".into()))
	}

	fn install_os(&mut self, _image: &[u8], _progress: &mut dyn FnMut(Progress)) -> Result<()> {
		Err(Error::Unsupported("os".into()))
	}
}

fn os(s: &str) -> &OsStr {
	OsStr::new(s)
}

/// Inode of an absolute path, by lookups.
fn ino(core: &Core, path: &str) -> std::result::Result<u64, Errno> {
	let mut cur = ROOT;
	for part in path.split('/').filter(|p| !p.is_empty()) {
		cur = core.lookup(cur, os(part))?.ino.0;
	}
	Ok(cur)
}

/// `cp` into the mount: create, write in two chunks, close.
fn cp_in(core: &Core, dir: u64, name: &str, data: &[u8]) -> std::result::Result<(), Errno> {
	let (_, fh) = core.create(dir, os(name), false, true)?;
	let half = data.len() / 2;
	core.write(fh, half as u64, &data[half..])?;
	core.write(fh, 0, &data[..half])?;
	let r = core.flush(fh);
	core.release(fh);
	r
}

fn cat(core: &Core, ino: u64) -> std::result::Result<Vec<u8>, Errno> {
	let fh = core.open(ino, false)?;
	let r = core.read(fh, 0, u32::MAX);
	core.release(fh);
	r
}

#[test]
fn listings_are_cached_and_inodes_stable() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc").dir("/School").put("/School/b.tns", b"b");
	let core = fake.core(LONG, false);
	let a = core.lookup(ROOT, os("a.tns")).unwrap();
	assert_eq!(
		(a.size, a.kind, a.perm, a.nlink, a.uid),
		(3, FileType::RegularFile, 0o644, 1, 1000)
	);
	assert_eq!(core.lookup(ROOT, os("a.tns")).unwrap().ino, a.ino);
	assert_eq!(core.getattr(a.ino.0).unwrap().size, 3);
	assert_eq!(core.lookup(ROOT, os("nope.tns")), Err(Errno::ENOENT));
	assert_eq!(
		fake.calls(),
		["list /"],
		"one listing serves every lookup within the TTL"
	);
	let school = core.lookup(ROOT, os("School")).unwrap();
	assert_eq!((school.kind, school.perm), (FileType::Directory, 0o755));
	assert_eq!(core.lookup(school.ino.0, os("b.tns")).unwrap().size, 1);
	assert_eq!(core.lookup(a.ino.0, os("x")), Err(Errno::ENOTDIR));
	assert_eq!(core.getattr(ROOT).unwrap().kind, FileType::Directory);

	// Without a cache every request lists again, and the inode numbers stay.
	let core = fake.core(Duration::ZERO, false);
	fake.clear();
	let first = ino(&core, "/School/b.tns").unwrap();
	assert_eq!(ino(&core, "/School/b.tns").unwrap(), first);
	assert_eq!(fake.count("list"), 4);
}

#[test]
fn changes_by_others_show_after_the_ttl() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc");
	let core = fake.core(Duration::ZERO, false);
	let a = ino(&core, "/a.tns").unwrap();
	fake.put("/new.tns", b"n").put("/a.tns", b"abcdef");
	assert_eq!(core.lookup(ROOT, os("new.tns")).unwrap().size, 1);
	assert_eq!(core.getattr(a).unwrap().size, 6);
	fake.st().fs.remove("/a.tns");
	assert_eq!(core.lookup(ROOT, os("a.tns")), Err(Errno::ENOENT));
	assert_eq!(core.getattr(a), Err(Errno::ENOENT));
	// A file replaced by a folder of the same name is a new inode.
	fake.dir("/new.tns");
	let d = core.lookup(ROOT, os("new.tns")).unwrap();
	assert_eq!(d.kind, FileType::Directory);
}

#[test]
fn reading_fetches_once_per_open_file() {
	let fake = Fake::new();
	let data: Vec<u8> = (0..5000u32).map(|i| i as u8).collect();
	fake.put("/a.tns", &data);
	let core = fake.core(LONG, false);
	let a = ino(&core, "/a.tns").unwrap();
	let (h1, h2) = (core.open(a, false).unwrap(), core.open(a, false).unwrap());
	assert_eq!(core.read(h1, 0, 100).unwrap(), &data[..100]);
	assert_eq!(core.read(h2, 4990, 100).unwrap(), &data[4990..]);
	assert_eq!(core.read(h1, 6000, 100).unwrap(), b"");
	assert_eq!(fake.count("read"), 1, "handles share one copy");
	core.release(h1);
	assert_eq!(core.read(h2, 0, 3).unwrap(), &data[..3]);
	core.release(h2);
	assert_eq!(cat(&core, a).unwrap(), data);
	assert_eq!(fake.count("read"), 2, "the copy is dropped with the last handle");
	assert_eq!(core.read(h1, 0, 1), Err(Errno::EBADF));
	assert_eq!(core.open(ROOT, false), Err(Errno::EISDIR));
}

#[test]
fn writes_are_uploaded_once_on_close() {
	let fake = Fake::new();
	let core = fake.core(LONG, false);
	let data = vec![7u8; 3000];
	let (attr, fh) = core.create(ROOT, os("x.tns"), true, false).unwrap();
	assert_eq!(attr.size, 0);
	core.write(fh, 1500, &data[1500..]).unwrap();
	assert_eq!(core.getattr(attr.ino.0).unwrap().size, 3000, "size of the unsaved copy");
	core.write(fh, 0, &data[..1500]).unwrap();
	assert_eq!(fake.count("write"), 0, "nothing is sent before close");
	core.flush(fh).unwrap();
	core.flush(fh).unwrap();
	core.fsync(fh).unwrap();
	core.release(fh);
	assert_eq!(fake.count("write"), 1);
	assert_eq!(fake.file("/x.tns").unwrap(), data);
	fake.clear();
	assert_eq!(
		core.lookup(ROOT, os("x.tns")).unwrap().ino,
		attr.ino,
		"the cache knows the new file"
	);
	assert!(fake.calls().is_empty(), "{:?}", fake.calls());
	assert_eq!(core.create(ROOT, os("x.tns"), true, false).unwrap_err(), Errno::EEXIST);

	// A reader that closes does not upload someone else's unsaved changes.
	let w = core.open(attr.ino.0, true).unwrap();
	let r = core.open(attr.ino.0, false).unwrap();
	core.write(w, 0, b"Z").unwrap();
	assert_eq!(core.read(r, 0, 1).unwrap(), b"Z", "readers see the shared copy");
	core.flush(r).unwrap();
	core.release(r);
	assert_eq!(fake.count("write"), 0);
	assert_eq!(core.write(r, 0, b"x"), Err(Errno::EBADF));
	core.release(w);
	assert_eq!(
		fake.file("/x.tns").unwrap()[0],
		b'Z',
		"release uploads what flush did not (mmap)"
	);
}

#[test]
fn empty_files_and_mknod() {
	let fake = Fake::new();
	let core = fake.core(LONG, false);
	cp_in(&core, ROOT, "empty.tns", b"").unwrap();
	assert_eq!(fake.file("/empty.tns").unwrap(), b"");
	core.mknod(ROOT, os("node.tns"), true).unwrap();
	assert_eq!(fake.file("/node.tns").unwrap(), b"");
	assert_eq!(core.mknod(ROOT, os("fifo.tns"), false), Err(Errno::EPERM));
	assert_eq!(core.mknod(ROOT, os("node.tns"), true), Err(Errno::EEXIST));
}

#[test]
fn overwriting_and_truncating() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc");
	let core = fake.core(LONG, false);
	let a = ino(&core, "/a.tns").unwrap();

	// O_TRUNC: the kernel opens, then truncates through the handle.
	let fh = core.open(a, true).unwrap();
	core.setattr(a, Some(0)).unwrap();
	core.write(fh, 0, b"new").unwrap();
	core.flush(fh).unwrap();
	core.release(fh);
	assert_eq!(fake.count("read"), 0, "a truncated file is not fetched");
	assert_eq!(fake.file("/a.tns").unwrap(), b"new");

	// A write into the middle keeps the rest.
	let fh = core.open(a, true).unwrap();
	core.write(fh, 1, b"Z").unwrap();
	core.flush(fh).unwrap();
	core.release(fh);
	assert_eq!(fake.count("read"), 1);
	assert_eq!(fake.file("/a.tns").unwrap(), b"nZw");

	// Sparse write: the gap reads as zeros.
	let fh = core.open(a, true).unwrap();
	core.write(fh, 5, b"!").unwrap();
	core.release(fh);
	assert_eq!(fake.file("/a.tns").unwrap(), b"nZw\0\0!");

	// truncate(2) without an open file changes the calculator's copy at once.
	core.setattr(a, Some(2)).unwrap();
	assert_eq!(fake.file("/a.tns").unwrap(), b"nZ");
	fake.clear();
	core.setattr(a, Some(0)).unwrap();
	assert_eq!(fake.calls(), ["write /a.tns"], "truncating to zero needs no fetch");
	assert_eq!(core.getattr(a).unwrap().size, 0);
	assert_eq!(core.setattr(ROOT, Some(0)), Err(Errno::EISDIR));
	// Mode, owner and time changes are accepted and change nothing.
	assert_eq!(core.setattr(a, None).unwrap().size, 0);
}

#[test]
fn failed_upload_is_reported_and_kept_visible() {
	let fake = Fake::new();
	fake.put("/old.tns", b"old");
	fake.st().free = 10;
	let core = fake.core(LONG, false);
	let (_, fh) = core.create(ROOT, os("big.tns"), false, true).unwrap();
	core.write(fh, 0, &[1; 100]).unwrap();
	assert_eq!(core.flush(fh), Err(Errno::ENOSPC));
	assert_eq!(core.fsync(fh), Err(Errno::ENOSPC), "every later flush reports it again");
	core.release(fh);
	assert_eq!(fake.count("write"), 2, "release does not repeat a failed upload");
	assert_eq!(
		core.lookup(ROOT, os("big.tns")),
		Err(Errno::ENOENT),
		"a document never saved disappears"
	);
	assert!(!fake.exists("/big.tns"));

	// A failed overwrite leaves the old version, and the cache follows the calculator.
	let old = ino(&core, "/old.tns").unwrap();
	let fh = core.open(old, true).unwrap();
	core.setattr(old, Some(0)).unwrap();
	core.write(fh, 0, &[2; 100]).unwrap();
	assert_eq!(core.flush(fh), Err(Errno::ENOSPC));
	core.release(fh);
	assert_eq!(fake.file("/old.tns").unwrap(), b"old");
	assert_eq!(core.getattr(old).unwrap().size, 3);

	// A one-off failure, then the retry at the next close works.
	fake.st().free = 1 << 20;
	fake.fail("write", Error::Protocol("glitch".into()));
	let (_, fh) = core.create(ROOT, os("c.tns"), false, true).unwrap();
	core.write(fh, 0, b"c").unwrap();
	assert_eq!(core.flush(fh), Err(Errno::EIO));
	core.flush(fh).unwrap();
	core.release(fh);
	assert_eq!(fake.file("/c.tns").unwrap(), b"c");
}

#[test]
fn busy_and_unplugged() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc");
	let core = fake.core(Duration::ZERO, false);
	fake.fail("list", Error::Busy("wine".into()));
	assert_eq!(core.lookup(ROOT, os("a.tns")), Err(Errno::EBUSY));
	let a = ino(&core, "/a.tns").unwrap();
	let w = core.open(a, true).unwrap();
	fake.st().gone = true;
	assert_eq!(core.lookup(ROOT, os("a.tns")), Err(Errno::EIO));
	assert_eq!(core.opendir(ROOT), Err(Errno::EIO));
	assert_eq!(
		core.write(w, 0, b"x"),
		Err(Errno::EIO),
		"the fetch for a partial write fails"
	);
	assert_eq!(core.statfs(), Err(Errno::EIO));
	assert_eq!(cp_in(&core, ROOT, "b.tns", b"b"), Err(Errno::EIO));
	core.release(w);
	fake.st().gone = false;
	assert_eq!(
		cat(&core, a).unwrap(),
		b"abc",
		"the mount recovers when the calculator does"
	);
}

#[test]
fn unplugged_with_a_fresh_cache() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc");
	let core = fake.core(LONG, false);
	let a = ino(&core, "/a.tns").unwrap();
	fake.st().gone = true;
	assert_eq!(core.getattr(a).unwrap().size, 3, "cached attributes still answer");
	let (_, fh) = core.create(ROOT, os("n.tns"), false, true).unwrap();
	core.write(fh, 0, b"n").unwrap();
	assert_eq!(core.flush(fh), Err(Errno::EIO));
	core.release(fh);
	// A failure makes the folder's listing stale: from now on it needs the calculator too.
	assert_eq!(core.lookup(ROOT, os("n.tns")), Err(Errno::EIO));
	assert_eq!(cat(&core, a), Err(Errno::EIO));
	assert_eq!(core.unlink(ROOT, os("a.tns")), Err(Errno::EIO));
	assert_eq!(core.mkdir(ROOT, os("D")), Err(Errno::EIO));
}

#[test]
fn scratch_files_stay_in_memory() {
	let fake = Fake::new();
	fake.put("/doc.tns", b"old");
	let core = fake.core(LONG, false);
	for name in [
		".goutputstream-AB12CD",
		".doc.tns.Xy12Zq",
		".doc.tns.swp",
		"#doc.tns#",
		"a.part",
		"a.crdownload",
	] {
		cp_in(&core, ROOT, name, b"scratch").unwrap();
		let n = ino(&core, &format!("/{name}")).unwrap();
		assert_eq!(cat(&core, n).unwrap(), b"scratch", "{name}");
	}
	assert_eq!(fake.count("write"), 0);
	assert!(fake.st().fs.keys().all(|k| k == "/doc.tns"));

	// Editor save: temporary file renamed over the document uploads it.
	let (_, fh) = core.create(ROOT, os(".goutputstream-XYZ"), true, false).unwrap();
	core.write(fh, 0, b"new contents").unwrap();
	core.flush(fh).unwrap();
	core.release(fh);
	let doc = ino(&core, "/doc.tns").unwrap();
	core.rename(ROOT, os(".goutputstream-XYZ"), ROOT, os("doc.tns"), false)
		.unwrap();
	assert_eq!(fake.file("/doc.tns").unwrap(), b"new contents");
	assert_eq!(fake.count("write"), 1);
	assert_eq!(core.lookup(ROOT, os(".goutputstream-XYZ")), Err(Errno::ENOENT));
	assert_ne!(
		ino(&core, "/doc.tns").unwrap(),
		doc,
		"the renamed file replaced the old inode"
	);
	assert_eq!(cat(&core, ino(&core, "/doc.tns").unwrap()).unwrap(), b"new contents");

	// Scratch renames stay in memory; scratch files can be deleted and truncated.
	core.rename(ROOT, os(".doc.tns.swp"), ROOT, os(".doc.tns.swo"), false)
		.unwrap();
	let swo = ino(&core, "/.doc.tns.swo").unwrap();
	core.setattr(swo, Some(3)).unwrap();
	assert_eq!(cat(&core, swo).unwrap(), b"scr");
	core.unlink(ROOT, os(".doc.tns.swo")).unwrap();
	assert_eq!(core.lookup(ROOT, os(".doc.tns.swo")), Err(Errno::ENOENT));
	assert_eq!(fake.count("write") + fake.count("delete") + fake.count("rename"), 1);

	// A failed upload at the rename keeps the scratch file.
	fake.st().free = 0;
	assert_eq!(
		core.rename(ROOT, os("a.part"), ROOT, os("a.tns"), false),
		Err(Errno::ENOSPC)
	);
	assert!(core.lookup(ROOT, os("a.part")).is_ok());
}

#[test]
fn hidden_documents_and_foreign_names() {
	let fake = Fake::new();
	let core = fake.core(LONG, false);
	// The calculator stores hidden documents: they are uploaded like any other.
	cp_in(&core, ROOT, ".homework.tns", b"precious").unwrap();
	assert_eq!(fake.file("/.homework.tns").unwrap(), b"precious");
	// Backups and other temporary-looking names are not tools' scratch files: refused, never held in memory.
	for name in [
		"notes.tns~",
		"report.tmp",
		".DS_Store",
		".directory",
		".~lock.a.tns#",
		"4913",
	] {
		assert_eq!(
			core.create(ROOT, os(name), false, true).unwrap_err(),
			Errno::EINVAL,
			"{name}"
		);
	}
}

#[test]
fn names_the_calculator_refuses() {
	let fake = Fake::new();
	fake.put("/themes.csv", b"t")
		.put("/.hidden.tns", b"h")
		.put("/doc.tns", b"d");
	let core = fake.core(LONG, false);
	ino(&core, "/doc.tns").unwrap();
	fake.clear();
	for (name, e) in [
		("photo.jpg", Errno::EINVAL),
		("a?b.tns", Errno::EINVAL),
		("a:b.tns", Errno::EINVAL),
		("a\\b.tns", Errno::EINVAL),
		("a\u{1}.tns", Errno::EINVAL),
	] {
		assert_eq!(core.create(ROOT, os(name), false, true).unwrap_err(), e, "{name}");
	}
	assert_eq!(core.mkdir(ROOT, os(".Trash-1000")).unwrap_err(), Errno::EPERM);
	assert_eq!(core.mkdir(ROOT, os("a|b")).unwrap_err(), Errno::EINVAL);
	assert!(
		fake.calls().is_empty(),
		"refused before anything is sent: {:?}",
		fake.calls()
	);

	// Path length: the calculator's limit for documents and folders, NAME_MAX for scratch files.
	let long = format!("{}.tns", "a".repeat(196));
	assert_eq!(
		core.create(ROOT, os(&long), false, true).unwrap_err(),
		Errno::ENAMETOOLONG
	);
	assert_eq!(core.mkdir(ROOT, os(&"d".repeat(200))).unwrap_err(), Errno::ENAMETOOLONG);
	cp_in(&core, ROOT, &format!(".goutputstream-{}", "s".repeat(240)), b"").unwrap();
	assert_eq!(
		core.create(ROOT, os(&format!(".goutputstream-{}", "s".repeat(241))), false, true)
			.unwrap_err(),
		Errno::ENAMETOOLONG
	);
	assert_eq!(fake.count("write") + fake.count("mkdir"), 0);
	cp_in(&core, ROOT, &format!("{}.tns", "a".repeat(195)), b"x").unwrap();

	// Calculator files never move into memory, nor give way to scratch files (the OS may keep a file under such
	// a name).
	fake.put("/x.part", b"os");
	core.state().stale(ROOT);
	cp_in(&core, ROOT, "y.part", b"y").unwrap();
	assert_eq!(
		core.rename(ROOT, os("y.part"), ROOT, os("x.part"), false),
		Err(Errno::EPERM)
	);
	assert_eq!(fake.file("/x.part").unwrap(), b"os");
	assert_eq!(
		core.rename(ROOT, os("doc.tns"), ROOT, os(".doc.tns.swp"), false),
		Err(Errno::EPERM)
	);
	assert_eq!(
		core.rename(ROOT, os("doc.tns"), ROOT, os("doc.txt"), false),
		Err(Errno::EINVAL)
	);
	cp_in(&core, ROOT, ".hidden.tns.Ab12Cd", b"t").unwrap();
	assert_eq!(
		core.rename(ROOT, os(".hidden.tns.Ab12Cd"), ROOT, os(".hidden.tns.swp"), false),
		Ok(())
	);
	// A hidden document name is a document: the rename uploads over the calculator's file.
	core.rename(ROOT, os(".hidden.tns.swp"), ROOT, os(".hidden.tns"), false)
		.unwrap();
	assert_eq!(fake.file("/.hidden.tns").unwrap(), b"t");
	core.rename(ROOT, os("doc.tns"), ROOT, os(".doc.tns"), false).unwrap();
	assert_eq!(fake.file("/.doc.tns").unwrap(), b"d");

	// The calculator's own non-.tns files: readable, deletable, renamable to .tns, never written.
	let themes = core.lookup(ROOT, os("themes.csv")).unwrap();
	assert_eq!(themes.perm, 0o444);
	assert_eq!(core.open(themes.ino.0, true), Err(Errno::EACCES));
	assert_eq!(core.setattr(themes.ino.0, Some(0)), Err(Errno::EACCES));
	assert_eq!(
		core.create(ROOT, os("themes.csv"), false, true).unwrap_err(),
		Errno::EINVAL
	);
	assert_eq!(cat(&core, themes.ino.0).unwrap(), b"t");
	core.rename(ROOT, os("themes.csv"), ROOT, os("themes.tns"), false)
		.unwrap();
	assert_eq!(fake.file("/themes.tns").unwrap(), b"t");
	// A hidden document already on the calculator is an ordinary document.
	let hidden = ino(&core, "/.hidden.tns").unwrap();
	assert_eq!(core.getattr(hidden).unwrap().perm, 0o644);
	let fh = core.open(hidden, true).unwrap();
	core.write(fh, 0, b"H").unwrap();
	core.flush(fh).unwrap();
	core.release(fh);
	assert_eq!(fake.file("/.hidden.tns").unwrap(), b"H");
}

#[test]
fn exit_test_mode_is_never_written() {
	let fake = Fake::new();
	fake.put("/a.tns", b"a").put("/Exit Test Mode.tns", b"teacher");
	let core = fake.core(LONG, false);
	ino(&core, "/a.tns").unwrap();
	fake.clear();
	assert_eq!(
		core.create(ROOT, os("Exit Test Mode.tns"), false, true).unwrap_err(),
		Errno::EPERM
	);
	assert_eq!(
		core.create(ROOT, os("exit test mode.tns"), true, true).unwrap_err(),
		Errno::EPERM
	);
	// Renamed or moved over the existing one: refused before anything is sent, so the target is never deleted.
	assert_eq!(
		core.rename(ROOT, os("a.tns"), ROOT, os("Exit Test Mode.tns"), false),
		Err(Errno::EPERM)
	);
	cp_in(&core, ROOT, ".goutputstream-AB12CD", b"x").unwrap();
	assert_eq!(
		core.rename(ROOT, os(".goutputstream-AB12CD"), ROOT, os("Exit Test Mode.tns"), false),
		Err(Errno::EPERM)
	);
	assert!(
		fake.calls().iter().all(|c| c.starts_with("list ")),
		"nothing changed: {:?}",
		fake.calls()
	);
	assert_eq!(fake.file("/Exit Test Mode.tns").unwrap(), b"teacher");
	// The one on the calculator reads, and shows as read-only.
	let existing = ino(&core, "/Exit Test Mode.tns").unwrap();
	assert_eq!(core.getattr(existing).unwrap().perm, 0o444);
	assert_eq!(cat(&core, existing).unwrap(), b"teacher");
}

#[test]
fn renames() {
	let fake = Fake::new();
	fake.put("/a.tns", b"a")
		.put("/c.tns", b"c")
		.dir("/School")
		.dir("/Empty")
		.dir("/Full")
		.put("/Full/f.tns", b"f");
	let core = fake.core(LONG, false);
	let a = ino(&core, "/a.tns").unwrap();
	let school = ino(&core, "/School").unwrap();
	let empty = ino(&core, "/Empty").unwrap();
	for dir in [school, empty] {
		core.lookup(dir, os("none")).unwrap_err();
	}
	ino(&core, "/Full/f.tns").unwrap();
	fake.clear();

	core.rename(ROOT, os("a.tns"), ROOT, os("b.tns"), false).unwrap();
	core.rename(ROOT, os("b.tns"), school, os("b.tns"), false).unwrap();
	assert_eq!(fake.calls(), ["rename /a.tns /b.tns", "rename /b.tns /School/b.tns"]);
	assert_eq!(ino(&core, "/School/b.tns").unwrap(), a, "inode follows the file");

	// Over an existing file: copy onto it, then delete the source.
	fake.clear();
	core.rename(school, os("b.tns"), ROOT, os("c.tns"), false).unwrap();
	assert_eq!(fake.calls(), ["copy /School/b.tns /c.tns", "delete /School/b.tns"]);
	assert_eq!(fake.file("/c.tns").unwrap(), b"a");
	assert_eq!(ino(&core, "/c.tns").unwrap(), a);

	// No room for the copy: delete the target, then rename.
	fake.put("/d.tns", b"dd");
	fake.st().free = 0;
	core.state().stale(ROOT);
	ino(&core, "/d.tns").unwrap();
	fake.clear();
	core.rename(ROOT, os("d.tns"), ROOT, os("c.tns"), false).unwrap();
	assert_eq!(
		fake.calls(),
		["copy /d.tns /c.tns", "delete /c.tns", "rename /d.tns /c.tns"]
	);
	assert_eq!(fake.file("/c.tns").unwrap(), b"dd");
	fake.st().free = 1 << 20;

	// Folders: over an empty folder, not over a full one, not into themselves, not over files.
	fake.clear();
	core.rename(ROOT, os("School"), ROOT, os("Empty"), false).unwrap();
	assert_eq!(fake.calls(), ["rmdir /Empty", "rename /School /Empty"]);
	assert_eq!(ino(&core, "/Empty").unwrap(), school);
	assert_eq!(
		core.rename(ROOT, os("Empty"), ROOT, os("Full"), false),
		Err(Errno::ENOTEMPTY)
	);
	assert_eq!(
		core.rename(ROOT, os("Empty"), school, os("In"), false),
		Err(Errno::EINVAL)
	);
	assert_eq!(
		core.rename(ROOT, os("c.tns"), ROOT, os("Full"), false),
		Err(Errno::EISDIR)
	);
	assert_eq!(
		core.rename(ROOT, os("Full"), ROOT, os("c.tns"), false),
		Err(Errno::ENOTDIR)
	);
	assert_eq!(
		core.rename(ROOT, os("Full"), ROOT, os(".Full"), false),
		Err(Errno::EPERM)
	);
	assert_eq!(core.rename(ROOT, os("c.tns"), ROOT, os("c.tns"), false), Ok(()));
	assert_eq!(
		core.rename(ROOT, os("missing.tns"), ROOT, os("m.tns"), false),
		Err(Errno::ENOENT)
	);
	let full = ino(&core, "/Full").unwrap();
	assert_eq!(
		core.rename(full, os("f.tns"), ROOT, os("c.tns"), true),
		Err(Errno::EEXIST)
	);
	// Moving a folder moves what is below it.
	core.rename(ROOT, os("Full"), school, os("Moved"), false).unwrap();
	assert_eq!(fake.file("/Empty/Moved/f.tns").unwrap(), b"f");
	assert_eq!(cat(&core, ino(&core, "/Empty/Moved/f.tns").unwrap()).unwrap(), b"f");

	// Both paths must fit in one request.
	let deep = format!("/{}", "p".repeat(120));
	fake.dir(&deep).put(&format!("{deep}/x.tns"), b"x");
	core.state().stale(ROOT);
	let p = ino(&core, &deep).unwrap();
	ino(&core, &format!("{deep}/x.tns")).unwrap();
	fake.clear();
	assert_eq!(
		core.rename(p, os("x.tns"), ROOT, os(&format!("{}.tns", "q".repeat(110))), false),
		Err(Errno::ENAMETOOLONG)
	);
	assert!(fake.calls().iter().all(|c| c.starts_with("list")), "{:?}", fake.calls());
}

#[test]
fn renaming_open_files() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc");
	let core = fake.core(LONG, false);

	// Not uploaded yet: only the name changes, and the upload goes to the new name.
	let (_, fh) = core.create(ROOT, os("p.tns"), true, false).unwrap();
	core.write(fh, 0, b"p").unwrap();
	core.rename(ROOT, os("p.tns"), ROOT, os("q.tns"), false).unwrap();
	assert_eq!(fake.count("rename"), 0);
	core.flush(fh).unwrap();
	core.release(fh);
	assert_eq!(fake.file("/q.tns").unwrap(), b"p");
	assert!(!fake.exists("/p.tns"));

	// Unsaved changes of a calculator file follow a rename.
	let a = ino(&core, "/a.tns").unwrap();
	let fh = core.open(a, true).unwrap();
	core.setattr(a, Some(0)).unwrap();
	core.write(fh, 0, b"changed").unwrap();
	core.rename(ROOT, os("a.tns"), ROOT, os("b.tns"), false).unwrap();
	core.release(fh);
	assert_eq!(fake.file("/b.tns").unwrap(), b"changed");
	assert!(!fake.exists("/a.tns"));
}

#[test]
fn deleting() {
	let fake = Fake::new();
	fake.dir("/D").put("/D/f.tns", b"f").dir("/E").dir("/S");
	let core = fake.core(LONG, false);
	let d = ino(&core, "/D").unwrap();
	let s = ino(&core, "/S").unwrap();
	assert_eq!(core.rmdir(ROOT, os("D")), Err(Errno::ENOTEMPTY));
	assert_eq!(core.unlink(ROOT, os("D")), Err(Errno::EISDIR));
	assert_eq!(core.rmdir(d, os("f.tns")), Err(Errno::ENOTDIR));
	assert_eq!(core.unlink(d, os("missing.tns")), Err(Errno::ENOENT));
	core.unlink(d, os("f.tns")).unwrap();
	core.rmdir(ROOT, os("D")).unwrap();
	assert!(!fake.exists("/D"));
	assert_eq!(core.lookup(ROOT, os("D")), Err(Errno::ENOENT));
	core.rmdir(ROOT, os("E")).unwrap();

	// A scratch file keeps its folder from being removed, as `ls -a` shows it.
	cp_in(&core, s, ".x.tns.Ab12Cd", b"x").unwrap();
	fake.clear();
	assert_eq!(core.rmdir(ROOT, os("S")), Err(Errno::ENOTEMPTY));
	assert_eq!(fake.count("rmdir"), 0);
	core.unlink(s, os(".x.tns.Ab12Cd")).unwrap();
	core.rmdir(ROOT, os("S")).unwrap();

	// A file deleted while open: its handles keep the contents, nothing is uploaded.
	let (_, fh) = core.create(ROOT, os("gone.tns"), true, false).unwrap();
	core.write(fh, 0, b"gone").unwrap();
	core.unlink(ROOT, os("gone.tns")).unwrap();
	assert_eq!(core.read(fh, 0, 10).unwrap(), b"gone");
	core.flush(fh).unwrap();
	core.release(fh);
	assert_eq!(fake.count("write"), 0);
	assert!(!fake.exists("/gone.tns"));
}

#[test]
fn read_only_mounts_change_nothing() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc").dir("/D");
	let core = fake.core(LONG, true);
	let a = core.lookup(ROOT, os("a.tns")).unwrap();
	assert_eq!(a.perm, 0o444);
	assert_eq!(core.getattr(ROOT).unwrap().perm, 0o555);
	assert_eq!(cat(&core, a.ino.0).unwrap(), b"abc");
	assert_eq!(core.open(a.ino.0, true), Err(Errno::EROFS));
	assert_eq!(core.create(ROOT, os("n.tns"), false, true).unwrap_err(), Errno::EROFS);
	assert_eq!(core.create(ROOT, os(".s"), false, true).unwrap_err(), Errno::EROFS);
	assert_eq!(core.mkdir(ROOT, os("N")).unwrap_err(), Errno::EROFS);
	assert_eq!(core.unlink(ROOT, os("a.tns")), Err(Errno::EROFS));
	assert_eq!(core.rmdir(ROOT, os("D")), Err(Errno::EROFS));
	assert_eq!(
		core.rename(ROOT, os("a.tns"), ROOT, os("b.tns"), false),
		Err(Errno::EROFS)
	);
	assert_eq!(core.setattr(a.ino.0, Some(0)).unwrap_err(), Errno::EROFS);
	assert_eq!(core.mknod(ROOT, os("m.tns"), true).unwrap_err(), Errno::EROFS);
	core.statfs().unwrap();
	assert!(
		fake.calls()
			.iter()
			.all(|c| c.starts_with("list") || c.starts_with("read") || c.starts_with("info")),
		"{:?}",
		fake.calls()
	);
}

#[test]
fn free_space_is_cached() {
	let fake = Fake::new();
	let core = fake.core(LONG, false);
	let s = core.statfs().unwrap();
	assert_eq!(s.blocks, (100 << 20) / 4096);
	assert_eq!(s.free, (1 << 30) / 4096);
	core.statfs().unwrap();
	assert_eq!(fake.count("info"), 1);
	cp_in(&core, ROOT, "x.tns", &[0; 8192]).unwrap();
	assert_eq!(core.statfs().unwrap().free, s.free - 2, "an upload invalidates it");
	assert_eq!(fake.count("info"), 2);
}

#[test]
fn deleted_by_others_while_written() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc");
	let core = fake.core(Duration::ZERO, false);
	let a = ino(&core, "/a.tns").unwrap();
	let fh = core.open(a, true).unwrap();
	core.setattr(a, Some(0)).unwrap();
	core.write(fh, 0, b"mine").unwrap();
	fake.st().fs.remove("/a.tns");
	assert_eq!(
		core.lookup(ROOT, os("a.tns")).unwrap().ino.0,
		a,
		"still listed: we hold unsaved changes"
	);
	core.release(fh);
	assert_eq!(fake.file("/a.tns").unwrap(), b"mine");
}

#[test]
fn directory_snapshots() {
	let fake = Fake::new();
	for n in ["b.tns", "a.tns", "c.tns"] {
		fake.put(&format!("/{n}"), b"x");
	}
	fake.dir("/D");
	let core = fake.core(LONG, false);
	let fh = core.opendir(ROOT).unwrap();
	let mut seen = Vec::new();
	core.readdir(fh, 0, |ino, next, kind, name| {
		seen.push((ino, next, kind, name.to_owned()));
		seen.len() == 3
	})
	.unwrap();
	assert_eq!(seen.len(), 3, "stops when the buffer is full");
	assert_eq!((seen[0].0, seen[0].3.as_str()), (ROOT, "."));
	assert_eq!(seen[1].3, "..");
	let resume = seen[2].1;
	core.readdir(fh, resume, |ino, next, kind, name| {
		seen.push((ino, next, kind, name.to_owned()));
		false
	})
	.unwrap();
	let names: Vec<&str> = seen.iter().map(|s| s.3.as_str()).collect();
	assert_eq!(names, [".", "..", "D", "a.tns", "b.tns", "c.tns"]);
	assert_eq!(seen[2].2, FileType::Directory);
	assert_eq!(seen.iter().map(|s| s.1).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
	// A snapshot does not change under its reader.
	core.unlink(ROOT, os("a.tns")).unwrap();
	let mut again = 0;
	core.readdir(fh, 0, |_, _, _, _| {
		again += 1;
		false
	})
	.unwrap();
	assert_eq!(again, 6);
	core.releasedir(fh);
	assert_eq!(core.readdir(fh, 0, |_, _, _, _| false), Err(Errno::EBADF));
	assert_eq!(core.opendir(ino(&core, "/b.tns").unwrap()), Err(Errno::ENOTDIR));
}

#[test]
fn size_limit() {
	let fake = Fake::new();
	let core = fake.core(LONG, false);
	let (attr, fh) = core.create(ROOT, os("x.tns"), true, false).unwrap();
	assert_eq!(core.write(fh, MAX_FILE, b"x"), Err(Errno::EFBIG));
	assert_eq!(core.write(fh, u64::MAX, b"x"), Err(Errno::EFBIG));
	assert_eq!(core.setattr(attr.ino.0, Some(MAX_FILE + 1)), Err(Errno::EFBIG));
	core.write(fh, 3, b"x").unwrap();
	core.setattr(attr.ino.0, Some(1)).unwrap();
	core.release(fh);
	assert_eq!(fake.file("/x.tns").unwrap(), b"\0");
}

#[test]
fn error_mapping() {
	use nspire_link::TransportError as T;
	for (e, n) in [
		(Error::NotFound(String::new()), Errno::ENOENT),
		(Error::AlreadyExists(String::new()), Errno::EEXIST),
		(Error::NotEmpty(String::new()), Errno::ENOTEMPTY),
		(Error::IsDirectory(String::new()), Errno::EISDIR),
		(Error::NotDirectory(String::new()), Errno::ENOTDIR),
		(Error::InvalidPath(String::new()), Errno::EINVAL),
		(Error::StorageFull, Errno::ENOSPC),
		(Error::Refused(String::new()), Errno::EPERM),
		(Error::Unsupported(String::new()), Errno::ENOTSUP),
		(Error::Busy(String::new()), Errno::EBUSY),
		(Error::CalculatorBusy(String::new()), Errno::EBUSY),
		(Error::Transport(T::Busy(String::new())), Errno::EBUSY),
		(Error::Protocol(String::new()), Errno::EIO),
		(Error::Transport(T::Disconnected), Errno::EIO),
		(Error::Transport(T::Timeout), Errno::ETIMEDOUT),
		(Error::Transport(T::Io(String::new())), Errno::EIO),
		(Error::Transport(T::PermissionDenied(String::new())), Errno::EIO),
	] {
		assert_eq!(errno(&e), n, "{e:?}");
	}
}

#[test]
fn cached_requests_do_not_wait_for_a_transfer() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc");
	let core = Arc::new(fake.core(LONG, false));
	let a = ino(&core, "/a.tns").unwrap();
	let reader = core.open(a, false).unwrap();
	core.read(reader, 0, 1).unwrap();
	fake.st().write_delay = Duration::from_millis(800);
	let (_, fh) = core.create(ROOT, os("big.tns"), true, false).unwrap();
	core.write(fh, 0, &[1; 1000]).unwrap();
	let uploader = {
		let core = Arc::clone(&core);
		thread::spawn(move || core.flush(fh))
	};
	thread::sleep(Duration::from_millis(100));
	let t = Instant::now();
	assert_eq!(core.lookup(ROOT, os("a.tns")).unwrap().size, 3);
	assert_eq!(core.read(reader, 1, 2).unwrap(), b"bc");
	assert_eq!(core.getattr(a).unwrap().size, 3);
	assert!(
		t.elapsed() < Duration::from_millis(300),
		"cached requests waited for the upload"
	);
	let other = core.create(ROOT, os("x.tns"), true, false);
	assert!(
		t.elapsed() >= Duration::from_millis(500),
		"a change waits for the device"
	);
	other.unwrap();
	uploader.join().unwrap().unwrap();
	core.release(fh);
	core.release(reader);
	assert_eq!(fake.file("/big.tns").unwrap().len(), 1000);
}

/// Requests that wait for the calculator take turns in arrival order, and the transfers before them do not count as
/// waiting (`WAIT`, 300 ms in tests): the last of 12 reads of 60 ms waits 0.7 s and still succeeds.
#[test]
fn waiting_requests_take_turns_in_arrival_order() {
	let fake = Fake::new();
	for i in 0..12u8 {
		fake.put(&format!("/d{i}.tns"), &[i; 10]);
	}
	let core = Arc::new(fake.core(LONG, false));
	let handles: Vec<u64> = (0..12)
		.map(|i| core.open(ino(&core, &format!("/d{i}.tns")).unwrap(), false).unwrap())
		.collect();
	fake.clear();
	fake.st().read_delay = Duration::from_millis(60);
	let readers: Vec<_> = handles
		.into_iter()
		.enumerate()
		.map(|(i, fh)| {
			let issued = core.line.lock().unwrap().next;
			let reader = {
				let core = Arc::clone(&core);
				thread::spawn(move || core.read(fh, 0, 10))
			};
			// In line before the next one starts.
			while core.line.lock().unwrap().next == issued {
				thread::sleep(Duration::from_millis(1));
			}
			(i, reader)
		})
		.collect();
	for (i, r) in readers {
		assert_eq!(r.join().unwrap().unwrap(), vec![i as u8; 10], "d{i}");
	}
	let reads: Vec<String> = fake.calls().into_iter().filter(|c| c.starts_with("read")).collect();
	let arrived: Vec<String> = (0..12).map(|i| format!("read /d{i}.tns")).collect();
	assert_eq!(reads, arrived);
	assert!(core.line.lock().unwrap().waiting.is_empty());
}

/// The same through the kernel, on a simulated CX II: many threads read documents that are not in memory (a
/// parallel copy, an indexer). Each takes the calculator in the order it joined the line, none fails however
/// long the earlier transfers take, and a cached listing answers meanwhile without a place in the line.
#[test]
fn parallel_readers_of_uncached_documents_take_turns() {
	use std::fs;
	if !std::path::Path::new("/dev/fuse").exists()
		|| std::process::Command::new("fusermount3").arg("-V").output().is_err()
	{
		eprintln!("skipped: /dev/fuse or fusermount3 is not available");
		return;
	}
	const N: usize = 16;
	let doc = |i: usize| -> Vec<u8> { (0..20_000 + i).map(|b| (b * 31 + i) as u8).collect() };
	let sim = nspire_sim::SimCalculator::new(nspire_sim::Model::NspireCx2TCas.profile());
	for i in 0..N {
		sim.add_file(&format!("/d{i}.tns"), &doc(i)).unwrap();
	}
	let options = nspire_link::Options {
		dismiss_dialogs: false,
		time: nspire_link::TimeSource::Fixed(1_763_400_000),
		..nspire_link::Options::default()
	};
	let calc: crate::SharedCalculator = Arc::new(Mutex::new(Box::new(
		nspire_link::Device::connect_with(sim.clone(), options).unwrap(),
	)));
	let base = std::env::var_os("NSPIRE_FS_TEST_DIR")
		.map(PathBuf::from)
		.unwrap_or_else(|| std::env::temp_dir().join("nspire-fs-tests"));
	let dir = base.join(format!("line-{}", std::process::id()));
	fs::create_dir_all(&dir).unwrap();
	let opts = crate::MountOptions {
		fs_name: "nspire-test".into(),
		cache_ttl: Duration::from_secs(600),
		show_in_file_managers: false,
		recovery_dir: Some(base.join(format!("unsaved-{}", std::process::id()))),
		..crate::MountOptions::default()
	};
	let mount = crate::mount(calc, &dir, opts).unwrap();
	let core = Arc::clone(&mount.core);
	let joined = || core.line.lock().unwrap().next;
	let in_line = |before: u64, what: &str| {
		let end = Instant::now() + Duration::from_secs(30);
		while joined() == before {
			assert!(Instant::now() < end, "{what} never joined the line");
			thread::sleep(Duration::from_millis(1));
		}
	};
	assert_eq!(fs::read_dir(&dir).unwrap().count(), N);
	// Cached, so a `df` elsewhere takes no place in the line meanwhile.
	core.statfs().unwrap();
	sim.hold();
	sim.clear_frames();
	let readers: Vec<_> = (0..N)
		.map(|i| {
			let before = joined();
			let p = dir.join(format!("d{i}.tns"));
			let reader = thread::spawn(move || fs::read(p));
			// In line before the next one starts: the order of their arrival is then known.
			in_line(before, &format!("d{i}.tns"));
			reader
		})
		.collect();
	let before = joined();
	assert_eq!(fs::read_dir(&dir).unwrap().count(), N);
	assert_eq!(joined(), before, "the cached listing waited for the calculator");
	sim.release();
	for (i, r) in readers.into_iter().enumerate() {
		assert_eq!(r.join().unwrap().unwrap(), doc(i), "d{i}.tns");
	}
	// The order in which the requests for the documents went to the calculator.
	let sent: Vec<Vec<u8>> = sim
		.frames()
		.into_iter()
		.filter(|f| f.direction == nspire_sim::Direction::Out)
		.map(|f| f.data)
		.collect();
	let first = |i: usize| {
		let name = format!("d{i}.tns").into_bytes();
		sent.iter()
			.position(|d| d.windows(name.len()).any(|w| w == name))
			.unwrap_or(usize::MAX)
	};
	let order: Vec<usize> = (0..N).map(first).collect();
	assert!(order[0] != usize::MAX, "no request names d0.tns");
	assert!(order.windows(2).all(|w| w[0] < w[1]), "served out of order: {order:?}");
	assert!(core.line.lock().unwrap().waiting.is_empty());
	drop(mount);
	let _ = fs::remove_dir(&dir);
}

#[test]
fn concurrent_readers_and_writers() {
	let fake = Fake::new();
	let data: Vec<u8> = (0..20_000u32).map(|i| (i % 251) as u8).collect();
	fake.put("/shared.tns", &data);
	let core = Arc::new(fake.core(Duration::from_millis(1), false));
	let threads: Vec<_> = (0..8)
		.map(|i| {
			let (core, data) = (Arc::clone(&core), data.clone());
			thread::spawn(move || {
				for round in 0..20 {
					let s = ino(&core, "/shared.tns").unwrap();
					assert_eq!(cat(&core, s).unwrap(), data);
					cp_in(&core, ROOT, &format!("w{i}-{round}.tns"), &data[..i * 100]).unwrap();
				}
			})
		})
		.collect();
	for t in threads {
		t.join().unwrap();
	}
	for i in 0..8 {
		for round in 0..20 {
			assert_eq!(fake.file(&format!("/w{i}-{round}.tns")).unwrap(), &data[..i * 100]);
		}
	}
}

#[test]
fn letter_case() {
	let fake = Fake::new();
	fake.put("/a.tns", b"a").dir("/sub").put("/b.tns", b"b");
	let core = fake.core(LONG, false);
	let a = ino(&core, "/a.tns").unwrap();
	let sub = ino(&core, "/sub").unwrap();
	fake.clear();
	// The calculator matches names without regard to case: PutFile of A.tns would replace a.tns.
	assert_eq!(core.create(ROOT, os("A.tns"), false, true).unwrap_err(), Errno::EEXIST);
	assert_eq!(core.mkdir(ROOT, os("SUB")).unwrap_err(), Errno::EEXIST);
	assert_eq!(
		core.rename(ROOT, os("b.tns"), ROOT, os("A.tns"), false),
		Err(Errno::EEXIST)
	);
	assert_eq!(core.create(ROOT, os("b.TNS"), false, true).unwrap_err(), Errno::EINVAL);
	assert!(fake.calls().is_empty(), "{:?}", fake.calls());
	// Scratch files never reach the calculator, so their case does not matter.
	cp_in(&core, ROOT, ".A.tns.swp", b"s").unwrap();

	// A change of case only goes through a temporary name.
	core.rename(ROOT, os("a.tns"), ROOT, os("A.tns"), false).unwrap();
	let tmp = format!("/.nspire-recase-{a}.tns");
	assert_eq!(
		fake.calls(),
		[format!("rename /a.tns {tmp}"), format!("rename {tmp} /A.tns")]
	);
	assert_eq!(fake.file("/A.tns").unwrap(), b"a");
	assert_eq!(ino(&core, "/A.tns").unwrap(), a);
	assert_eq!(core.lookup(ROOT, os("a.tns")), Err(Errno::ENOENT));
	core.rename(ROOT, os("sub"), ROOT, os("Sub"), false).unwrap();
	assert!(fake.exists("/Sub") && !fake.exists("/sub"));
	assert_eq!(ino(&core, "/Sub").unwrap(), sub);
	assert_eq!(
		core.rename(ROOT, os("A.tns"), ROOT, os("A.TNS"), false),
		Err(Errno::EINVAL)
	);

	// The second step failing puts the old name back.
	fake.fail("rename /.nspire-recase", Error::Busy("wine".into()));
	assert_eq!(
		core.rename(ROOT, os("b.tns"), ROOT, os("B.tns"), false),
		Err(Errno::EBUSY)
	);
	assert!(fake.exists("/b.tns") && !fake.exists("/B.tns"));
	assert!(fake.st().fs.keys().all(|k| !k.contains("recase")));
	assert!(ino(&core, "/b.tns").is_ok());
}

/// An empty folder of its own for one test.
fn temp_folder(name: &str) -> PathBuf {
	let dir = std::env::temp_dir().join(format!("nspire-fs-unit-{name}-{}", std::process::id()));
	let _ = std::fs::remove_dir_all(&dir);
	dir
}

#[test]
fn temporary_files_are_saved_when_the_mount_ends() {
	let fake = Fake::new();
	fake.dir("/D");
	let dir = temp_folder("rescue");
	let core = fake.core_saving_to(LONG, false, dir.clone());
	let d = ino(&core, "/D").unwrap();
	cp_in(&core, d, "dl.tns.part", b"half a download").unwrap();
	cp_in(&core, ROOT, ".goutputstream-AB12CD", b"unsaved").unwrap();
	// Deleted on purpose, or uploaded under a document name: nothing to keep.
	cp_in(&core, ROOT, "#gone#", b"x").unwrap();
	core.unlink(ROOT, os("#gone#")).unwrap();
	cp_in(&core, ROOT, ".x.tns.Ab12Cd", b"up").unwrap();
	core.rename(ROOT, os(".x.tns.Ab12Cd"), ROOT, os("x.tns"), false)
		.unwrap();
	core.rescue();
	let saved = dir.join(".goutputstream-AB12CD");
	assert_eq!(std::fs::read(dir.join("D/dl.tns.part")).unwrap(), b"half a download");
	assert_eq!(std::fs::read(&saved).unwrap(), b"unsaved");
	assert_eq!(std::fs::metadata(&saved).unwrap().permissions().mode() & 0o777, 0o600);
	assert!(!dir.join("#gone#").exists() && !dir.join(".x.tns.Ab12Cd").exists() && !dir.join("x.tns").exists());

	// Saved again only when changed, to the same place.
	let g = ino(&core, "/.goutputstream-AB12CD").unwrap();
	let fh = core.open(g, true).unwrap();
	core.write(fh, 0, b"UN").unwrap();
	core.release(fh);
	core.rescue();
	core.rescue();
	assert_eq!(std::fs::read(&saved).unwrap(), b"UNsaved");
	assert!(!dir.join(".goutputstream-AB12CD (2)").exists());

	// A later mount never overwrites what an earlier one saved.
	let again = fake.core_saving_to(LONG, false, dir.clone());
	cp_in(&again, ROOT, ".goutputstream-AB12CD", b"second").unwrap();
	again.rescue();
	assert_eq!(std::fs::read(&saved).unwrap(), b"UNsaved");
	assert_eq!(std::fs::read(dir.join(".goutputstream-AB12CD (2)")).unwrap(), b"second");
	std::fs::remove_dir_all(&dir).unwrap();

	// A folder that cannot be written: logged, no panic.
	let nowhere = fake.core_saving_to(LONG, false, PathBuf::from("/proc/self/status/unsaved"));
	cp_in(&nowhere, ROOT, "a.part", b"a").unwrap();
	nowhere.rescue();
}

/// Changes the calculator never got are not dropped: a close that gives up keeps them, and so does the end of the
/// mount while a release still tries to save them.
#[test]
fn unsaved_documents_go_to_the_recovery_folder() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc").dir("/D");
	let dir = temp_folder("unsaved");
	let core = fake.core_saving_to(LONG, false, dir.clone());
	let d = ino(&core, "/D").unwrap();

	// A new document whose save fails, and a change to an existing one.
	fake.fail("write /D/n.tns", Error::Transport(TransportError::Disconnected));
	assert_eq!(cp_in(&core, d, "n.tns", b"new"), Err(Errno::EIO));
	let fh = core.open(ino(&core, "/a.tns").unwrap(), true).unwrap();
	core.write(fh, 0, b"xyz").unwrap();
	fake.fail("write /a.tns", Error::StorageFull);
	assert_eq!(core.flush(fh).unwrap_err(), Errno::ENOSPC);
	core.release(fh);
	assert_eq!(std::fs::read(dir.join("D/n.tns")).unwrap(), b"new");
	assert_eq!(std::fs::read(dir.join("a.tns")).unwrap(), b"xyz");
	assert_eq!(fake.file("/a.tns").unwrap(), b"abc");
	assert_eq!(
		std::fs::metadata(dir.join("a.tns")).unwrap().permissions().mode() & 0o777,
		0o600
	);

	// The mount ends while a document is still unsaved; a saved one is not copied.
	let fh = core.open(ino(&core, "/a.tns").unwrap(), true).unwrap();
	core.write(fh, 0, b"XY").unwrap();
	let (_, done) = core.create(ROOT, os("done.tns"), true, false).unwrap();
	core.write(done, 0, b"ok").unwrap();
	core.flush(done).unwrap();
	core.rescue();
	assert_eq!(std::fs::read(dir.join("a.tns")).unwrap(), b"xyz", "never overwritten");
	assert_eq!(std::fs::read(dir.join("a.tns (2)")).unwrap(), b"XYc");
	assert!(!dir.join("done.tns").exists());
	// The release saves it later: that copy goes, the one with other contents stays.
	core.release(fh);
	core.release(done);
	assert_eq!(fake.file("/a.tns").unwrap(), b"XYc");
	assert!(!dir.join("a.tns (2)").exists());
	assert_eq!(std::fs::read(dir.join("a.tns")).unwrap(), b"xyz");
	std::fs::remove_dir_all(&dir).unwrap();
}

/// A copy that cannot be written leaves the older one whole, and no part of itself.
#[test]
fn a_failed_copy_leaves_the_older_one() {
	let dir = temp_folder("failed-copy");
	let copy = dir.join("Maths/a.tns");
	save(&copy, b"first").unwrap();
	save(&copy, b"second").unwrap();
	assert_eq!(std::fs::read(&copy).unwrap(), b"second");
	// Nothing can be written beside it.
	std::fs::create_dir_all(dir.join("Maths/.nspire-partial/x")).unwrap();
	assert!(save(&copy, b"third").is_err());
	assert_eq!(std::fs::read(&copy).unwrap(), b"second");
	std::fs::remove_dir_all(dir.join("Maths/.nspire-partial")).unwrap();
	// Nothing can take the place of a folder.
	std::fs::create_dir_all(dir.join("Maths/b.tns/x")).unwrap();
	assert!(save(&dir.join("Maths/b.tns"), b"fourth").is_err());
	assert!(!dir.join("Maths/.nspire-partial").exists());
	std::fs::remove_dir_all(dir).unwrap();
}

/// A recovery copy goes only when the calculator takes the same bytes at the same path; the same failed save makes
/// one copy.
#[test]
fn a_recovery_copy_goes_once_the_calculator_has_its_contents() {
	let fake = Fake::new();
	fake.dir("/D");
	let dir = temp_folder("copies");
	for _ in 0..2 {
		let core = fake.core_saving_to(LONG, false, dir.clone());
		let d = ino(&core, "/D").unwrap();
		fake.fail("write /D/n.tns", Error::Transport(TransportError::Disconnected));
		assert_eq!(cp_in(&core, d, "n.tns", b"work"), Err(Errno::EIO));
	}
	let copy = dir.join("D/n.tns");
	assert_eq!(std::fs::read(&copy).unwrap(), b"work");
	assert!(!dir.join("D/n.tns (2)").exists());
	// A name of the user's own that only starts the same.
	std::fs::write(dir.join("D/n.tns (old)"), b"work").unwrap();
	std::fs::write(dir.join("D/n.tns (7)"), b"work").unwrap();

	let core = fake.core_saving_to(LONG, false, dir.clone());
	let d = ino(&core, "/D").unwrap();
	cp_in(&core, d, "n.tns", b"word").unwrap();
	cp_in(&core, ROOT, "n.tns", b"work").unwrap();
	assert!(copy.exists(), "other contents, or another path");
	cp_in(&core, d, "n.tns", b"work").unwrap();
	assert!(!copy.exists() && !dir.join("D/n.tns (7)").exists());
	std::fs::remove_file(dir.join("D/n.tns (old)")).unwrap();

	// The last copy takes its empty folders with it.
	std::fs::write(&copy, b"work").unwrap();
	cp_in(&core, d, "n.tns", b"work").unwrap();
	assert!(!dir.exists());
}

/// A copy that an earlier mount left serves for the same bytes, but what changes after that goes to a new file.
#[test]
fn a_recovery_copy_of_an_earlier_mount_is_never_written_over() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc");
	let dir = temp_folder("adopted");
	let unsaved = |data: &[u8]| {
		let core = fake.core_saving_to(LONG, false, dir.clone());
		let fh = core.open(ino(&core, "/a.tns").unwrap(), true).unwrap();
		core.write(fh, 0, data).unwrap();
		core.rescue();
		(core, fh)
	};
	// Detached with the file still open, as after a lazy unmount.
	drop(unsaved(b"one"));
	let (core, fh) = unsaved(b"one");
	assert!(!dir.join("a.tns (2)").exists(), "one copy of the same bytes");
	core.write(fh, 0, b"two").unwrap();
	core.rescue();
	assert_eq!(std::fs::read(dir.join("a.tns")).unwrap(), b"one");
	assert_eq!(std::fs::read(dir.join("a.tns (2)")).unwrap(), b"two");
	// Its own copy keeps its place.
	core.write(fh, 0, b"six").unwrap();
	core.rescue();
	assert_eq!(std::fs::read(dir.join("a.tns")).unwrap(), b"one");
	assert_eq!(std::fs::read(dir.join("a.tns (2)")).unwrap(), b"six");
	assert!(!dir.join("a.tns (3)").exists());

	// Once the calculator has it, the copy's name is free for another mount.
	core.flush(fh).unwrap();
	assert!(!dir.join("a.tns (2)").exists());
	std::fs::write(dir.join("a.tns (2)"), b"another mount's").unwrap();
	core.write(fh, 0, b"ten").unwrap();
	core.rescue();
	assert_eq!(std::fs::read(dir.join("a.tns (2)")).unwrap(), b"another mount's");
	assert_eq!(std::fs::read(dir.join("a.tns (3)")).unwrap(), b"ten");
	std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn truncate_with_only_readers_open_changes_the_calculator_at_once() {
	let fake = Fake::new();
	fake.put("/a.tns", &[7; 3000]);
	let core = fake.core(LONG, false);
	let a = ino(&core, "/a.tns").unwrap();
	let r = core.open(a, false).unwrap();
	assert_eq!(core.read(r, 0, 5).unwrap(), [7; 5]);
	core.setattr(a, Some(10)).unwrap();
	assert_eq!(fake.file("/a.tns").unwrap(), [7; 10]);
	assert_eq!(core.read(r, 0, 100).unwrap(), [7; 10], "readers see the truncation");
	core.release(r);
	assert_eq!(fake.file("/a.tns").unwrap(), [7; 10]);
	assert_eq!(core.getattr(a).unwrap().size, 10);

	// With a writer open, the writer's close uploads.
	let w = core.open(a, true).unwrap();
	let r = core.open(a, false).unwrap();
	fake.clear();
	core.setattr(a, Some(4)).unwrap();
	assert_eq!(fake.count("write"), 0);
	core.release(r);
	core.flush(w).unwrap();
	core.release(w);
	assert_eq!(fake.file("/a.tns").unwrap(), [7; 4]);

	// A failed truncate leaves readers with the calculator's copy.
	let r = core.open(a, false).unwrap();
	core.read(r, 0, 1).unwrap();
	fake.fail("write", Error::Busy("wine".into()));
	assert_eq!(core.setattr(a, Some(1)), Err(Errno::EBUSY));
	assert_eq!(core.read(r, 0, 100).unwrap(), [7; 4]);
	core.release(r);
	assert_eq!(fake.file("/a.tns").unwrap(), [7; 4]);
}

#[test]
fn temporary_files_share_a_memory_limit() {
	assert_eq!(SCRATCH_LIMIT, 256 << 20);
	let fake = Fake::new();
	let mut core = fake.core(LONG, false);
	core.scratch_limit = 1000;
	cp_in(&core, ROOT, ".a.tns.Ab12Cd", &[1; 600]).unwrap();
	let (attr, fh) = core.create(ROOT, os(".b.tns.Ab12Cd"), true, false).unwrap();
	core.write(fh, 0, &[2; 400]).unwrap();
	assert_eq!(core.write(fh, 400, &[2; 1]), Err(Errno::ENOSPC));
	assert_eq!(core.setattr(attr.ino.0, Some(401)), Err(Errno::ENOSPC));
	core.write(fh, 0, &[3; 400]).unwrap();
	core.setattr(attr.ino.0, Some(100)).unwrap();
	core.release(fh);
	// Documents do not count; deleting a temporary file frees its share.
	cp_in(&core, ROOT, "doc.tns", &[4; 5000]).unwrap();
	assert_eq!(cp_in(&core, ROOT, ".c.tns.Ab12Cd", &[5; 600]), Err(Errno::ENOSPC));
	core.unlink(ROOT, os(".a.tns.Ab12Cd")).unwrap();
	cp_in(&core, ROOT, ".d.tns.Ab12Cd", &[5; 600]).unwrap();
}

#[test]
fn a_busy_calculator_answers_from_the_last_listing() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc").dir("/D");
	let core = fake.core(Duration::ZERO, false);
	ino(&core, "/a.tns").unwrap();
	let d = ino(&core, "/D").unwrap();
	core.statfs().unwrap();
	let held = core.calc.lock().unwrap();
	let t = Instant::now();
	assert_eq!(core.lookup(ROOT, os("a.tns")).unwrap().size, 3);
	// Only the first request waits: the rest answer from the cache at once for a while.
	for _ in 0..5 {
		core.lookup(ROOT, os("a.tns")).unwrap();
		core.statfs().unwrap();
	}
	assert!(t.elapsed() < Duration::from_millis(350), "{:?}", t.elapsed());
	assert_eq!(core.lookup(d, os("f.tns")).unwrap_err(), Errno::EBUSY, "never listed");
	assert!(t.elapsed() < Duration::from_secs(2));
	drop(held);
	assert_eq!(core.lookup(d, os("f.tns")).unwrap_err(), Errno::ENOENT);
}

#[test]
fn a_silent_calculator_fails_only_the_listing() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc").dir("/D");
	let core = fake.core(Duration::ZERO, false);
	let a = ino(&core, "/a.tns").unwrap();
	let d = ino(&core, "/D").unwrap();
	fake.st().quiet = Duration::from_secs(10);
	assert_eq!(
		core.lookup(ROOT, os("a.tns")).unwrap().size,
		3,
		"the last listing answers"
	);
	assert_eq!(core.lookup(d, os("f.tns")).unwrap_err(), Errno::ETIMEDOUT);
	// A transfer keeps TI's long waits.
	let fh = core.open(a, false).unwrap();
	assert_eq!(core.read(fh, 0, 3).unwrap(), b"abc");
	core.release(fh);
	assert!(fake.st().cancel.is_none(), "the check ends with its request");
}

/// A wait of the link itself that ends a listing backs off as silence does: one wait, not one per lookup.
#[test]
fn a_link_timeout_answers_from_the_last_listing() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc");
	let core = fake.core(Duration::ZERO, false);
	ino(&core, "/a.tns").unwrap();
	fake.fail("list", Error::Transport(TransportError::Timeout));
	let lists = || fake.calls().iter().filter(|c| c.starts_with("list")).count();
	let before = lists();
	for _ in 0..3 {
		assert_eq!(core.lookup(ROOT, os("a.tns")).unwrap().size, 3);
	}
	assert_eq!(lists(), before + 1);
}

#[test]
fn a_request_ends_when_its_sender_is_told_to_stop() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc");
	let core = fake.core(LONG, false);
	let a = ino(&core, "/a.tns").unwrap();
	let fh = core.open(a, true).unwrap();
	core.write(fh, 0, b"xyz").unwrap();
	let p = caller::Stopped::new();
	p.kill("-TERM");
	caller::set(p.pid());
	let held = core.calc.lock().unwrap();
	let t = Instant::now();
	assert_eq!(
		core.flush(fh).unwrap_err(),
		Errno::EINTR,
		"while waiting for the calculator"
	);
	assert!(t.elapsed() < Duration::from_secs(1));
	drop(held);
	assert_eq!(core.flush(fh).unwrap_err(), Errno::EINTR, "while waiting on it");
	assert_eq!(fake.file("/a.tns").unwrap(), b"abc");
	// The release saves what the stopped writer left.
	caller::set(0);
	core.release(fh);
	assert_eq!(fake.file("/a.tns").unwrap(), b"xyz");
}

#[test]
fn a_stopped_read_leaves_the_listing_as_it_was() {
	let fake = Fake::new();
	fake.put("/a.tns", b"abc");
	let core = fake.core(LONG, false);
	let fh = core.open(ino(&core, "/a.tns").unwrap(), false).unwrap();
	let p = caller::Stopped::new();
	p.kill("-INT");
	caller::set(p.pid());
	assert_eq!(core.read(fh, 0, 3).unwrap_err(), Errno::EINTR);
	caller::set(0);
	// Other programs' lookups (a desktop's trash service) are still answered without the calculator.
	fake.clear();
	assert_eq!(core.lookup(ROOT, os(".Trash")).unwrap_err(), Errno::ENOENT);
	assert_eq!(fake.count("list"), 0);
}

#[test]
fn a_case_change_ends_under_one_name_when_its_sender_is_told_to_stop() {
	let fake = Fake::new();
	fake.put("/a.tns", b"a").put("/b.tns", b"b");
	let core = fake.core(LONG, false);
	let a = ino(&core, "/a.tns").unwrap();
	let p = Arc::new(caller::Stopped::new());
	caller::set(p.pid());
	// The signal comes while the first step is with the calculator: the entry still gets its new name.
	let q = Arc::clone(&p);
	fake.on_call("rename /a.tns", move || q.kill("-TERM"));
	assert_eq!(core.rename(ROOT, os("a.tns"), ROOT, os("A.tns"), false), Ok(()));
	assert_eq!(fake.file("/A.tns").unwrap(), b"a");
	assert!(fake.st().fs.keys().all(|k| !k.contains("recase")));
	assert_eq!(ino(&core, "/A.tns").unwrap(), a);
	// Told before the first step: nothing is sent.
	fake.clear();
	assert_eq!(
		core.rename(ROOT, os("b.tns"), ROOT, os("B.tns"), false),
		Err(Errno::EINTR)
	);
	assert_eq!(fake.count("rename"), 0);
	assert!(fake.exists("/b.tns"));
	caller::set(0);
}

#[test]
fn a_save_waits_out_a_busy_calculator() {
	let fake = Fake::new();
	let core = fake.core(LONG, false);
	let busy = |n| {
		for _ in 0..n {
			fake.fail("write /n.tns", Error::Busy("another client".into()));
		}
	};
	// A close waits a little while the calculator is busy.
	let (_, fh) = core.create(ROOT, os("n.tns"), true, false).unwrap();
	core.write(fh, 0, b"one").unwrap();
	busy(3);
	core.flush(fh).unwrap();
	core.release(fh);
	assert_eq!(fake.file("/n.tns").unwrap(), b"one");
	// Longer, and the close reports it; the release saves the document later.
	let fh = core.open(ino(&core, "/n.tns").unwrap(), true).unwrap();
	core.write(fh, 0, b"two").unwrap();
	busy(40);
	assert_eq!(core.flush(fh).unwrap_err(), Errno::EBUSY);
	core.release(fh);
	assert_eq!(fake.file("/n.tns").unwrap(), b"two");
}

/// While another program holds the calculator, one release waits minutes for it. The requests behind that release
/// still end after their own wait, and nothing is lost.
#[test]
fn a_busy_calculator_fails_each_close_in_its_own_time() {
	let fake = Fake::new();
	fake.put("/r.tns", b"r");
	let core = Arc::new(fake.core(LONG, false));
	let r = core.open(ino(&core, "/r.tns").unwrap(), false).unwrap();
	let [a, b] = ["a.tns", "b.tns"].map(|name| {
		let (_, fh) = core.create(ROOT, os(name), true, false).unwrap();
		core.write(fh, 0, name.as_bytes()).unwrap();
		fh
	});
	let held = core.calc.lock().unwrap();
	let release = |fh| {
		let core = Arc::clone(&core);
		thread::spawn(move || core.release(fh))
	};
	assert_eq!(core.flush(a).unwrap_err(), Errno::EBUSY);
	let first = release(a);
	while core.line().waiting.is_empty() {
		thread::sleep(Duration::from_millis(1));
	}
	let (tx, rx) = mpsc::channel();
	let behind = Arc::clone(&core);
	thread::spawn(move || {
		let _ = tx.send(behind.flush(b));
		let _ = tx.send(behind.read(r, 0, 1).map(|_| ()));
	});
	let close = rx.recv_timeout(Duration::from_secs(5));
	let read = rx.recv_timeout(Duration::from_secs(5));
	let second = release(b);
	drop(held);
	first.join().unwrap();
	second.join().unwrap();
	assert_eq!(close, Ok(Err(Errno::EBUSY)));
	assert_eq!(read, Ok(Err(Errno::EBUSY)));
	assert_eq!(fake.file("/a.tns").unwrap(), b"a.tns");
	assert_eq!(fake.file("/b.tns").unwrap(), b"b.tns");
}

/// Saves that try again while the daemon answers `Busy` move nothing: a close does not wait for a turn of each.
#[test]
fn a_close_does_not_wait_for_saves_that_find_the_calculator_busy() {
	const N: usize = 40;
	let fake = Fake::new();
	let core = Arc::new(fake.core(LONG, false));
	let mut handles: Vec<u64> = (0..=N)
		.map(|i| {
			let (_, fh) = core.create(ROOT, os(&format!("f{i}.tns")), true, false).unwrap();
			core.write(fh, 0, b"x").unwrap();
			fh
		})
		.collect();
	for _ in 0..10 * N {
		fake.fail("write", Error::Busy("another client".into()));
	}
	fake.st().write_delay = Duration::from_millis(50);
	let last = handles.pop().unwrap();
	let releases: Vec<_> = handles
		.into_iter()
		.map(|fh| {
			let core = Arc::clone(&core);
			thread::spawn(move || core.release(fh))
		})
		.collect();
	while core.line().waiting.len() < N {
		thread::sleep(Duration::from_millis(1));
	}
	let before = fake.count("write");
	assert_eq!(core.flush(last).unwrap_err(), Errno::EBUSY);
	let turns = fake.count("write") - before;
	assert!(turns < N, "the close waited for {turns} saves");
	// The program ends: every document reaches the calculator.
	fake.st().fail.clear();
	fake.st().write_delay = Duration::ZERO;
	for r in releases {
		r.join().unwrap();
	}
	core.release(last);
	assert_eq!(fake.st().fs.len(), N + 1);
}

/// The calculator's own busy status (`0E`) is a refusal like storage full: one try for the close, none at the
/// release, and the changes go to the recovery folder. Only the daemon's `Busy` is waited out.
#[test]
fn a_handheld_busy_status_is_not_sent_again_and_again() {
	let fake = Fake::new();
	let dir = temp_folder("handheld-busy");
	let core = fake.core_saving_to(LONG, false, dir.clone());
	let (_, fh) = core.create(ROOT, os("n.tns"), true, false).unwrap();
	core.write(fh, 0, b"one").unwrap();
	for _ in 0..1000 {
		// What `Device::write_file` returns for a PutFile answered `FF 0E`.
		fake.fail(
			"write /n.tns",
			Error::CalculatorBusy("write /n.tns: the calculator is busy".into()),
		);
	}
	fake.clear();
	assert_eq!(core.flush(fh).unwrap_err(), Errno::EBUSY);
	assert_eq!(
		fake.count("write"),
		1,
		"PutFile tries for one close: {}",
		fake.count("write")
	);
	core.release(fh);
	assert_eq!(
		fake.count("write"),
		1,
		"PutFile tries after the release: {}",
		fake.count("write")
	);
	assert_eq!(std::fs::read(dir.join("n.tns")).unwrap(), b"one");
	assert!(fake.file("/n.tns").is_none());
	std::fs::remove_dir_all(&dir).unwrap();
}
