//! [`fuser::Filesystem`] over [`Core`]: unpacks requests, packs replies.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use fuser::{
	Errno, FileHandle, Filesystem, FopenFlags, Generation, INodeNo, LockOwner, OpenAccMode, OpenFlags, Owner,
	RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen, ReplyStatfs,
	ReplyStatx, ReplyWrite, ReplyXattr, Request, StatxMask, TimeOrNow, WriteFlags,
};

use crate::caller;
use crate::core::{BLOCK, Core};

/// Longest name the calculator takes: a top-level entry of `MAX_PATH` bytes with its `/`.
const NAME_LEN: u32 = nspire_link::path::MAX_PATH as u32 - 1;

pub(crate) struct NspireFs {
	pub(crate) core: Arc<Core>,
	/// The process that opened each file handle. A child started meanwhile closes its inherited copy at exec,
	/// and the kernel flushes then too: only the opener's own close may upload a half-written file.
	pub(crate) openers: Mutex<HashMap<u64, u32>>,
}

impl NspireFs {
	fn opened(&self, req: &Request, fh: u64) {
		if let Some(t) = tgid(req.pid()) {
			self.openers
				.lock()
				.unwrap_or_else(PoisonError::into_inner)
				.insert(fh, t);
		}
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
	fn destroy(&mut self) {
		self.core.rescue();
	}

	fn lookup(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
		caller::set(req.pid());
		match self.core.lookup(parent.0, name) {
			Ok(attr) => reply.entry(&self.core.ttl, &attr, Generation(0)),
			Err(e) => reply.error(e),
		}
	}

	fn getattr(&self, req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
		caller::set(req.pid());
		match self.core.getattr(ino.0) {
			Ok(attr) => reply.attr(&self.core.ttl, &attr),
			Err(e) => reply.error(e),
		}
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
		caller::set(req.pid());
		match self.core.setattr(ino.0, size) {
			Ok(attr) => reply.attr(&self.core.ttl, &attr),
			Err(e) => reply.error(e),
		}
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
		caller::set(req.pid());
		match self.core.mknod(parent.0, name, mode & libc::S_IFMT == libc::S_IFREG) {
			Ok(attr) => reply.entry(&self.core.ttl, &attr, Generation(0)),
			Err(e) => reply.error(e),
		}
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
		caller::set(req.pid());
		match self.core.mkdir(parent.0, name) {
			Ok(attr) => reply.entry(&self.core.ttl, &attr, Generation(0)),
			Err(e) => reply.error(e),
		}
	}

	fn unlink(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
		caller::set(req.pid());
		empty(reply, self.core.unlink(parent.0, name));
	}

	fn rmdir(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
		caller::set(req.pid());
		empty(reply, self.core.rmdir(parent.0, name));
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
		caller::set(req.pid());
		if !(flags - RenameFlags::RENAME_NOREPLACE).is_empty() {
			// RENAME_EXCHANGE and RENAME_WHITEOUT have no equivalent on the calculator.
			return reply.error(Errno::EINVAL);
		}
		let noreplace = flags.contains(RenameFlags::RENAME_NOREPLACE);
		empty(reply, self.core.rename(parent.0, name, newparent.0, newname, noreplace));
	}

	fn link(&self, _req: &Request, _ino: INodeNo, _newparent: INodeNo, _newname: &OsStr, reply: ReplyEntry) {
		reply.error(Errno::EPERM);
	}

	fn open(&self, req: &Request, ino: INodeNo, flags: OpenFlags, _kill_suid_gid: bool, reply: ReplyOpen) {
		match self.core.open(ino.0, flags.acc_mode() != OpenAccMode::O_RDONLY) {
			Ok(fh) => {
				self.opened(req, fh);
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
		caller::set(req.pid());
		match self.core.read(fh.0, offset, size) {
			Ok(data) => reply.data(&data),
			Err(e) => reply.error(e),
		}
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
		caller::set(req.pid());
		match self.core.write(fh.0, offset, data) {
			Ok(n) => reply.written(n),
			Err(e) => reply.error(e),
		}
	}

	fn flush(&self, req: &Request, _ino: INodeNo, fh: FileHandle, _lock_owner: LockOwner, reply: ReplyEmpty) {
		caller::set(req.pid());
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
		empty(reply, self.core.flush(fh.0));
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
		// A release saves changes nobody else will: never stopped for its sender.
		caller::set(0);
		self.openers
			.lock()
			.unwrap_or_else(PoisonError::into_inner)
			.remove(&fh.0);
		self.core.release(fh.0);
		reply.ok();
	}

	fn fsync(&self, req: &Request, _ino: INodeNo, fh: FileHandle, _datasync: bool, reply: ReplyEmpty) {
		caller::set(req.pid());
		empty(reply, self.core.fsync(fh.0));
	}

	fn opendir(&self, req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
		caller::set(req.pid());
		match self.core.opendir(ino.0) {
			Ok(fh) => reply.opened(FileHandle(fh), FopenFlags::empty()),
			Err(e) => reply.error(e),
		}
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
		caller::set(req.pid());
		match self.core.statfs() {
			Ok(s) => reply.statfs(s.blocks, s.free, s.free, 0, 0, BLOCK, NAME_LEN, BLOCK),
			Err(e) => reply.error(e),
		}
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
		caller::set(req.pid());
		let (excl, trunc) = (flags & libc::O_EXCL != 0, flags & libc::O_TRUNC != 0);
		match self.core.create(parent.0, name, excl, trunc) {
			Ok((attr, fh)) => {
				self.opened(req, fh);
				reply.created(
					&self.core.ttl,
					&attr,
					Generation(0),
					FileHandle(fh),
					FopenFlags::empty(),
				);
			}
			Err(e) => reply.error(e),
		}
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
