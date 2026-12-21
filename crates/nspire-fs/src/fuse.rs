//! [`fuser::Filesystem`] over [`Core`]: unpacks requests, packs replies.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use fuser::{
	Errno, FileHandle, Filesystem, FopenFlags, Generation, INodeNo, LockOwner, OpenAccMode, OpenFlags, Owner,
	RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen, ReplyStatfs,
	ReplyStatx, ReplyWrite, ReplyXattr, Request, RequestId, StatxMask, TimeOrNow, WriteFlags,
};

use log::warn;

use crate::caller;
use crate::core::{BLOCK, Core};

/// Longest name the calculator takes: a top-level entry of `MAX_PATH` bytes with its `/`.
const NAME_LEN: u32 = nspire_link::path::MAX_PATH as u32 - 1;

/// The process that opened each file handle. A child started meanwhile closes its inherited copy at exec, and
/// the kernel flushes then too: only the opener's own close may upload a half-written file.
type Openers = Arc<Mutex<HashMap<u64, u32>>>;

pub(crate) struct NspireFs {
	pub(crate) core: Arc<Core>,
	pub(crate) openers: Openers,
}

fn opened(openers: &Openers, opener: Option<u32>, fh: u64) {
	if let Some(t) = opener {
		openers.lock().unwrap_or_else(PoisonError::into_inner).insert(fh, t);
	}
}

/// Serve a request that may wait for the calculator on a thread of its own, as sent by thread `pid`. The few
/// FUSE threads then never wait for the calculator, so requests the cache answers never queue behind slow ones.
fn detached(pid: u32, job: impl FnOnce() + Send + 'static) {
	let slot = Arc::new(Mutex::new(Some(job)));
	let theirs = Arc::clone(&slot);
	let spawned = std::thread::Builder::new()
		.name("nspire-fs-wait".into())
		.spawn(move || run(pid, &theirs));
	if let Err(e) = spawned {
		// The request may hold the only copy of a document: serve it here rather than drop it.
		warn!("cannot start a thread for a request ({e}); serving it on a FUSE thread");
		run(pid, &slot);
	}
}

fn run(pid: u32, slot: &Mutex<Option<impl FnOnce()>>) {
	caller::set(pid);
	let job = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
	if let Some(job) = job {
		job();
	}
}

/// The process (thread group) of the thread that sent a request; `None` outside our PID namespace.
fn tgid(pid: u32) -> Option<u32> {
	if pid == 0 {
		return None;
	}
	let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
	status
		.lines()
		.find_map(|l| l.strip_prefix("Tgid:")?.trim().parse().ok())
}

impl Filesystem for NspireFs {
	/// The session ended (unmounted, also lazily): keep what only lived in memory.
	fn destroy(&self) {
		self.core.rescue();
	}

	/// A wait looks at its sender's signals itself ([`caller`]); fuser's default logs a warning for each mount.
	fn interrupt(&self, _req: &Request, _unique: RequestId) -> Result<(), Errno> {
		Err(Errno::ENOSYS)
	}

	fn lookup(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
		let (core, name) = (Arc::clone(&self.core), name.to_owned());
		detached(req.pid(), move || match core.lookup(parent.0, &name) {
			Ok(attr) => reply.entry(&core.ttl, &attr, Generation(0)),
			Err(e) => reply.error(e),
		});
	}

	fn getattr(&self, req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
		let core = Arc::clone(&self.core);
		detached(req.pid(), move || match core.getattr(ino.0) {
			Ok(attr) => reply.attr(&core.ttl, &attr),
			Err(e) => reply.error(e),
		});
	}

	/// fuser's default logs a warning for each mount; the kernel then uses `getattr` for good.
	fn statx(
		&self,
		_req: &Request,
		_ino: INodeNo,
		_fh: Option<FileHandle>,
		_flags: u32,
		_mask: StatxMask,
		reply: ReplyStatx,
	) {
		reply.error(Errno::ENOSYS);
	}

	fn setattr(
		&self,
		req: &Request,
		ino: INodeNo,
		_mode: Option<u32>,
		_uid: Option<u32>,
		_gid: Option<u32>,
		size: Option<u64>,
		_atime: Option<TimeOrNow>,
		_mtime: Option<TimeOrNow>,
		_ctime: Option<SystemTime>,
		_fh: Option<FileHandle>,
		_crtime: Option<SystemTime>,
		_chgtime: Option<SystemTime>,
		_bkuptime: Option<SystemTime>,
		_flags: Option<fuser::BsdFileFlags>,
		_kill_suid_gid: bool,
		reply: ReplyAttr,
	) {
		let core = Arc::clone(&self.core);
		detached(req.pid(), move || match core.setattr(ino.0, size) {
			Ok(attr) => reply.attr(&core.ttl, &attr),
			Err(e) => reply.error(e),
		});
	}

	fn mknod(
		&self,
		req: &Request,
		parent: INodeNo,
		name: &OsStr,
		mode: u32,
		_umask: u32,
		_rdev: u32,
		_owner: Owner,
		reply: ReplyEntry,
	) {
		let (core, name) = (Arc::clone(&self.core), name.to_owned());
		let regular = mode & libc::S_IFMT == libc::S_IFREG;
		detached(req.pid(), move || match core.mknod(parent.0, &name, regular) {
			Ok(attr) => reply.entry(&core.ttl, &attr, Generation(0)),
			Err(e) => reply.error(e),
		});
	}

	fn mkdir(
		&self,
		req: &Request,
		parent: INodeNo,
		name: &OsStr,
		_mode: u32,
		_umask: u32,
		_owner: Owner,
		reply: ReplyEntry,
	) {
		let (core, name) = (Arc::clone(&self.core), name.to_owned());
		detached(req.pid(), move || match core.mkdir(parent.0, &name) {
			Ok(attr) => reply.entry(&core.ttl, &attr, Generation(0)),
			Err(e) => reply.error(e),
		});
	}

	fn unlink(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
		let (core, name) = (Arc::clone(&self.core), name.to_owned());
		detached(req.pid(), move || empty(reply, core.unlink(parent.0, &name)));
	}

	fn rmdir(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
		let (core, name) = (Arc::clone(&self.core), name.to_owned());
		detached(req.pid(), move || empty(reply, core.rmdir(parent.0, &name)));
	}

	fn symlink(
		&self,
		_req: &Request,
		_parent: INodeNo,
		_name: &OsStr,
		_target: &Path,
		_owner: Owner,
		reply: ReplyEntry,
	) {
		reply.error(Errno::EPERM);
	}

	fn rename(
		&self,
		req: &Request,
		parent: INodeNo,
		name: &OsStr,
		newparent: INodeNo,
		newname: &OsStr,
		flags: RenameFlags,
		_owner: Option<Owner>,
		reply: ReplyEmpty,
	) {
		if !(flags - RenameFlags::RENAME_NOREPLACE).is_empty() {
			// RENAME_EXCHANGE and RENAME_WHITEOUT have no equivalent on the calculator.
			return reply.error(Errno::EINVAL);
		}
		let noreplace = flags.contains(RenameFlags::RENAME_NOREPLACE);
		let (core, name, newname) = (Arc::clone(&self.core), name.to_owned(), newname.to_owned());
		detached(req.pid(), move || {
			empty(reply, core.rename(parent.0, &name, newparent.0, &newname, noreplace));
		});
	}

	fn link(&self, _req: &Request, _ino: INodeNo, _newparent: INodeNo, _newname: &OsStr, reply: ReplyEntry) {
		reply.error(Errno::EPERM);
	}

	/// Never waits for the calculator, as `readdir`, `releasedir` and the callbacks below `statfs`.
	fn open(&self, req: &Request, ino: INodeNo, flags: OpenFlags, _kill_suid_gid: bool, reply: ReplyOpen) {
		// GIO (every GTK file manager) opens a file this way to guess its type from the first bytes, which would
		// download all of it and open a dialog on the handheld. EACCES makes GIO go by the name; backup programs that
		// use the flag open the file again without it.
		if flags.0 & libc::O_NOATIME != 0 && self.core.unread(ino.0) {
			return reply.error(Errno::EACCES);
		}
		match self.core.open(ino.0, flags.acc_mode() != OpenAccMode::O_RDONLY) {
			Ok(fh) => {
				opened(&self.openers, tgid(req.pid()), fh);
				reply.opened(FileHandle(fh), FopenFlags::empty());
			}
			Err(e) => reply.error(e),
		}
	}

	fn read(
		&self,
		req: &Request,
		_ino: INodeNo,
		fh: FileHandle,
		offset: u64,
		size: u32,
		_flags: OpenFlags,
		_lock_owner: Option<LockOwner>,
		reply: ReplyData,
	) {
		let core = Arc::clone(&self.core);
		detached(req.pid(), move || match core.read(fh.0, offset, size) {
			Ok(data) => reply.data(&data),
			Err(e) => reply.error(e),
		});
	}

	fn write(
		&self,
		req: &Request,
		_ino: INodeNo,
		fh: FileHandle,
		offset: u64,
		data: &[u8],
		_write_flags: WriteFlags,
		_flags: OpenFlags,
		_lock_owner: Option<LockOwner>,
		reply: ReplyWrite,
	) {
		let (core, data) = (Arc::clone(&self.core), data.to_vec());
		detached(req.pid(), move || match core.write(fh.0, offset, &data) {
			Ok(n) => reply.written(n),
			Err(e) => reply.error(e),
		});
	}

	fn flush(&self, req: &Request, _ino: INodeNo, fh: FileHandle, _lock_owner: LockOwner, reply: ReplyEmpty) {
		let opener = self
			.openers
			.lock()
			.unwrap_or_else(PoisonError::into_inner)
			.get(&fh.0)
			.copied();
		if opener.is_some_and(|o| tgid(req.pid()).is_some_and(|t| t != o)) {
			// Another process closing its copy: the opener's close (or the release) uploads.
			return reply.ok();
		}
		let core = Arc::clone(&self.core);
		detached(req.pid(), move || empty(reply, core.flush(fh.0)));
	}

	fn release(
		&self,
		_req: &Request,
		_ino: INodeNo,
		fh: FileHandle,
		_flags: OpenFlags,
		_lock_owner: Option<LockOwner>,
		_flush: bool,
		reply: ReplyEmpty,
	) {
		self.openers
			.lock()
			.unwrap_or_else(PoisonError::into_inner)
			.remove(&fh.0);
		let core = Arc::clone(&self.core);
		// A release saves changes nobody else will: never stopped for its sender (pid 0).
		detached(0, move || {
			core.release(fh.0);
			reply.ok();
		});
	}

	fn fsync(&self, req: &Request, _ino: INodeNo, fh: FileHandle, _datasync: bool, reply: ReplyEmpty) {
		let core = Arc::clone(&self.core);
		detached(req.pid(), move || empty(reply, core.fsync(fh.0)));
	}

	fn opendir(&self, req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
		let core = Arc::clone(&self.core);
		detached(req.pid(), move || match core.opendir(ino.0) {
			Ok(fh) => reply.opened(FileHandle(fh), FopenFlags::empty()),
			Err(e) => reply.error(e),
		});
	}

	fn readdir(&self, _req: &Request, _ino: INodeNo, fh: FileHandle, offset: u64, mut reply: ReplyDirectory) {
		match self.core.readdir(fh.0, offset, |ino, next, kind, name| {
			reply.add(INodeNo(ino), next, kind, name)
		}) {
			Ok(()) => reply.ok(),
			Err(e) => reply.error(e),
		}
	}

	fn releasedir(&self, _req: &Request, _ino: INodeNo, fh: FileHandle, _flags: OpenFlags, reply: ReplyEmpty) {
		self.core.releasedir(fh.0);
		reply.ok();
	}

	fn fsyncdir(&self, _req: &Request, _ino: INodeNo, _fh: FileHandle, _datasync: bool, reply: ReplyEmpty) {
		reply.ok();
	}

	fn statfs(&self, req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
		let core = Arc::clone(&self.core);
		detached(req.pid(), move || match core.statfs() {
			Ok(s) => reply.statfs(s.blocks, s.free, s.free, 0, 0, BLOCK, NAME_LEN, BLOCK),
			Err(e) => reply.error(e),
		});
	}

	fn create(
		&self,
		req: &Request,
		parent: INodeNo,
		name: &OsStr,
		_mode: u32,
		_umask: u32,
		flags: i32,
		_kill_suid_gid: bool,
		_owner: Owner,
		reply: ReplyCreate,
	) {
		let (excl, trunc) = (flags & libc::O_EXCL != 0, flags & libc::O_TRUNC != 0);
		let (core, name, openers, opener) = (
			Arc::clone(&self.core),
			name.to_owned(),
			Arc::clone(&self.openers),
			tgid(req.pid()),
		);
		detached(req.pid(), move || match core.create(parent.0, &name, excl, trunc) {
			Ok((attr, fh)) => {
				opened(&openers, opener, fh);
				reply.created(&core.ttl, &attr, Generation(0), FileHandle(fh), FopenFlags::empty());
			}
			Err(e) => reply.error(e),
		});
	}

	// Extended attributes do not exist on the calculator. ENOSYS makes the kernel stop asking (and report
	// EOPNOTSUPP), without fuser's "not implemented" warning per call.
	fn setxattr(
		&self,
		_req: &Request,
		_ino: INodeNo,
		_name: &OsStr,
		_value: &[u8],
		_flags: i32,
		_position: u32,
		reply: ReplyEmpty,
	) {
		reply.error(Errno::ENOSYS);
	}

	fn getxattr(&self, _req: &Request, _ino: INodeNo, _name: &OsStr, _size: u32, reply: ReplyXattr) {
		reply.error(Errno::ENOSYS);
	}

	fn listxattr(&self, _req: &Request, _ino: INodeNo, _size: u32, reply: ReplyXattr) {
		reply.error(Errno::ENOSYS);
	}

	fn removexattr(&self, _req: &Request, _ino: INodeNo, _name: &OsStr, reply: ReplyEmpty) {
		reply.error(Errno::ENOSYS);
	}
}

fn empty(reply: ReplyEmpty, result: Result<(), Errno>) {
	match result {
		Ok(()) => reply.ok(),
		Err(e) => reply.error(e),
	}
}
