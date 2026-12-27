//! The filesystem behind the FUSE callbacks: inode table, listing cache, open files, and the mapping of file
//! operations onto the calculator's whole-file service. Kernel-independent, so it is tested against a fake
//! calculator.
//!
//! Locking: the device mutex (the shared [`Calculator`]) is taken before the state mutex, never the other way
//! round. Every operation that may talk to the calculator or changes the tree holds the device for its whole
//! duration, so those operations are serialised as on the wire; the state mutex is only held for short
//! bookkeeping, so cached lookups, attribute requests and reads/writes of buffered files never wait for a
//! transfer.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::ops::{Deref, DerefMut};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};
use std::time::{Duration, Instant, SystemTime};

use fuser::{Errno, FileAttr, FileType, INodeNo, Notifier};
use log::{debug, error, info, warn};
use nspire_link::{Calculator, DirEntry, EntryKind, Error, TransportError};

use crate::SharedCalculator;
use crate::caller;
use crate::names::{self, Class};

/// Inode of the mount's root, the calculator's `/`.
pub(crate) const ROOT: u64 = 1;
/// Largest file accepted: more than any calculator stores, little enough to hold in memory.
pub(crate) const MAX_FILE: u64 = 128 << 20;
/// Most memory all temporary files of a mount may take together (`ENOSPC` beyond).
pub(crate) const SCRATCH_LIMIT: u64 = 256 << 20;
/// Block size reported by `stat` and `statfs`.
pub(crate) const BLOCK: u32 = 4096;
/// Deepest folder nesting walked when building a path; only a corrupted tree reaches it.
const MAX_DEPTH: usize = 256;

/// How long a listing or `statfs` waits for another request on the calculator; then the last listing answers,
/// or `EBUSY`. File managers ask these all the time.
const META_WAIT: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 2000 });
/// How long other requests wait for a calculator that another program holds, before `EBUSY`. The transfers of the
/// requests before them do not count.
const WAIT: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 30_000 });
/// How long a listing or `statfs` waits on a silent calculator (`ETIMEDOUT`); TI's long waits are for transfers.
const META_SILENCE: Duration = Duration::from_secs(10);
/// How long a listing or `statfs` answers from the cache without asking, after the calculator was busy or silent.
const BACK_OFF: Duration = Duration::from_secs(30);
/// How long a closing writer (flush, fsync) waits while the calculator is busy; the release then tries again.
const SAVE_WAIT: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 30_000 });
/// How long a release waits while the calculator is busy: it may hold the only copy of the changes.
const RELEASE_WAIT: Duration = Duration::from_secs(600);
/// How often a save tries again while the calculator is busy.
const BUSY_RETRY: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 1000 });
/// How often the first request in line looks at the calculator's lock, which other users of it may hold.
const WAIT_POLL: Duration = Duration::from_millis(10);
/// How often a waiting request checks whether its sender was told to stop: each check reads `/proc`.
const STOP_POLL: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 250 });

/// The mount's requests that wait for the calculator, in arrival order: tickets, the first one is served.
#[derive(Default)]
struct Line {
	next: u64,
	waiting: VecDeque<u64>,
	/// The first one has the calculator, and does not only wait for it.
	served: bool,
	/// The last one that had it was a save that got `Busy`: saves that try again and again move nothing.
	busy: bool,
}

/// A request's place in [`Line`]; dropping it lets the next one in.
struct Place<'a>(&'a Core, u64);

impl Drop for Place<'_> {
	fn drop(&mut self) {
		self.0.line().waiting.retain(|&t| t != self.1);
		self.0.turn.notify_all();
	}
}

/// The calculator, held for one request, with that request's cancel check (see [`caller`]). The calculator is
/// unlocked before the place in line is given up.
struct Dev<'a> {
	calc: MutexGuard<'a, Box<dyn Calculator>>,
	place: Place<'a>,
	/// Its save got `Busy`.
	busy: bool,
}

impl Deref for Dev<'_> {
	type Target = Box<dyn Calculator>;

	fn deref(&self) -> &Self::Target {
		&self.calc
	}
}

impl DerefMut for Dev<'_> {
	fn deref_mut(&mut self) -> &mut Self::Target {
		&mut self.calc
	}
}

impl Drop for Dev<'_> {
	fn drop(&mut self) {
		self.calc.set_cancel(None);
		let mut line = self.place.0.line();
		(line.served, line.busy) = (false, self.busy);
	}
}

/// Where a file's contents live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backing {
	/// On the calculator: listed by it, or uploaded by us.
	Device,
	/// A new document not uploaded yet. Exists while open; uploaded on flush.
	Pending,
	/// A tool's temporary file (see [`names`]): in memory, saved to the recovery folder if the mount ends
	/// while it exists.
	Local,
}

/// A copy in the recovery folder (see [`State::keep`]).
struct Rescued {
	/// The version of the contents saved there.
	version: u64,
	file: PathBuf,
	/// Written by this mount, which may write a later version over it. `false`: found there.
	own: bool,
}

struct Node {
	parent: u64,
	name: String,
	kind: EntryKind,
	backing: Backing,
	/// Size on the calculator; an in-memory copy, when there is one, wins.
	size: u64,
	/// Modification time from the calculator, when plausible.
	mtime: Option<SystemTime>,
	/// When this mount first saw or last changed the entry: shown when `mtime` is unknown.
	seen: SystemTime,
	/// In its parent's listing. Unlinked nodes live on while open.
	linked: bool,
	children: Vec<u64>,
	/// When the children were last listed from the calculator.
	listed: Option<Instant>,
	/// The children were listed at least once: a stale listing can answer while the calculator is busy.
	known: bool,
	/// Open handles.
	open: u32,
	/// Open handles that may write.
	writers: u32,
	/// Contents in memory: while open (fetched on first access), or always for scratch files.
	data: Option<Vec<u8>>,
	/// `data` differs from the calculator's copy.
	dirty: bool,
	/// Bumped by every change of `data`, so that an upload knows whether it saved the latest state.
	version: u64,
	/// The last upload failed and nothing changed since: release does not try again.
	failed: bool,
	/// Its copy in the recovery folder.
	rescued: Option<Rescued>,
}

impl Node {
	fn new(parent: u64, name: String, kind: EntryKind, backing: Backing) -> Node {
		Node {
			parent,
			name,
			kind,
			backing,
			size: 0,
			mtime: None,
			seen: SystemTime::now(),
			linked: true,
			children: Vec::new(),
			listed: None,
			known: false,
			open: 0,
			writers: 0,
			data: None,
			dirty: false,
			version: 0,
			failed: false,
			rescued: None,
		}
	}

	fn size(&self) -> u64 {
		self.data.as_ref().map_or(self.size, |d| d.len() as u64)
	}

	/// Record a change of `data`.
	fn changed(&mut self) {
		self.version += 1;
		self.failed = false;
		self.seen = SystemTime::now();
		self.dirty = self.backing != Backing::Local;
	}

	/// Whether the calculator accepts this file's contents back (it lists files it refuses to store, e.g.
	/// `themes.csv`).
	fn writable(&self) -> bool {
		self.backing != Backing::Device || names::storable(&self.name)
	}
}

struct Handle {
	ino: u64,
	write: bool,
}

/// Free and total space, in [`BLOCK`]s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Statfs {
	pub(crate) blocks: u64,
	pub(crate) free: u64,
}

/// One entry of a directory snapshot taken at `opendir`.
pub(crate) struct DirItem {
	ino: u64,
	kind: FileType,
	name: String,
}

#[derive(Default)]
struct State {
	nodes: HashMap<u64, Node>,
	handles: HashMap<u64, Handle>,
	dirs: HashMap<u64, Vec<DirItem>>,
	next_ino: u64,
	next_fh: u64,
	statfs: Option<(Instant, Statfs)>,
	/// Until then listings and `statfs` answer from the cache without asking: the calculator was busy or silent.
	back_off: Option<Instant>,
}

impl State {
	fn node(&self, ino: u64) -> Result<&Node, Errno> {
		self.nodes.get(&ino).ok_or(Errno::ENOENT)
	}

	fn node_mut(&mut self, ino: u64) -> Result<&mut Node, Errno> {
		self.nodes.get_mut(&ino).ok_or(Errno::ENOENT)
	}

	fn handle(&self, fh: u64) -> Result<&Handle, Errno> {
		self.handles.get(&fh).ok_or(Errno::EBADF)
	}

	fn fresh(&self, dir: u64, ttl: Duration) -> bool {
		self.nodes
			.get(&dir)
			.and_then(|n| n.listed)
			.is_some_and(|t| t.elapsed() < ttl)
	}

	fn backing_off(&self) -> bool {
		self.back_off.is_some_and(|t| Instant::now() < t)
	}

	fn stale(&mut self, dir: u64) {
		if let Some(n) = self.nodes.get_mut(&dir) {
			n.listed = None;
		}
	}

	fn parent(&self, ino: u64) -> u64 {
		self.nodes.get(&ino).map_or(ROOT, |n| n.parent)
	}

	/// Calculator path of a linked node.
	fn path(&self, ino: u64) -> Result<String, Errno> {
		let mut parts = Vec::new();
		let mut cur = ino;
		while cur != ROOT {
			let n = self.nodes.get(&cur).filter(|n| n.linked).ok_or(Errno::ENOENT)?;
			if parts.len() == MAX_DEPTH {
				return Err(Errno::EIO);
			}
			parts.push(n.name.as_str());
			cur = n.parent;
		}
		parts.reverse();
		Ok(format!("/{}", parts.join("/")))
	}

	/// Whether `ino` is `ancestor` or lies below it.
	fn is_within(&self, ino: u64, ancestor: u64) -> bool {
		let mut cur = ino;
		for _ in 0..MAX_DEPTH {
			if cur == ancestor {
				return true;
			}
			if cur == ROOT {
				return false;
			}
			cur = self.parent(cur);
		}
		false
	}

	fn child(&self, dir: u64, name: &str) -> Option<u64> {
		let n = self.nodes.get(&dir)?;
		n.children
			.iter()
			.copied()
			.find(|c| self.nodes.get(c).is_some_and(|n| n.name == name))
	}

	/// Whether an entry of `dir` other than `except` is `name` in another letter case. The calculator matches
	/// names without regard to case: PutFile would replace that entry, NewFolder and Rename refuse.
	fn twin(&self, dir: u64, name: &str, except: u64) -> bool {
		let folded = name.to_lowercase();
		self.nodes.get(&dir).is_some_and(|d| {
			d.children.iter().any(|&c| {
				c != except
					&& self.nodes.get(&c).is_some_and(|n| {
						n.backing != Backing::Local && n.name != name && n.name.to_lowercase() == folded
					})
			})
		})
	}

	fn insert(&mut self, node: Node) -> u64 {
		let ino = self.next_ino;
		self.next_ino += 1;
		self.nodes.insert(ino, node);
		ino
	}

	/// Add a node to its parent's listing.
	fn add(&mut self, node: Node) -> u64 {
		let parent = node.parent;
		let ino = self.insert(node);
		if let Some(p) = self.nodes.get_mut(&parent) {
			p.children.push(ino);
		}
		ino
	}

	fn open(&mut self, ino: u64, write: bool) -> Result<u64, Errno> {
		let n = self.node_mut(ino)?;
		n.open += 1;
		n.writers += u32::from(write);
		let fh = self.next_fh;
		self.next_fh += 1;
		self.handles.insert(fh, Handle { ino, write });
		Ok(fh)
	}

	/// Remove a node from its parent's listing; it is forgotten once no handle holds it.
	fn unlink(&mut self, ino: u64) {
		let parent = self.parent(ino);
		if let Some(p) = self.nodes.get_mut(&parent) {
			p.children.retain(|&c| c != ino);
		}
		self.detach(ino);
	}

	/// Mark a node (and everything below it) unlinked, dropping what no handle holds.
	fn detach(&mut self, ino: u64) {
		let Some(n) = self.nodes.get_mut(&ino) else {
			return;
		};
		n.linked = false;
		let children = std::mem::take(&mut n.children);
		if n.open == 0 {
			self.nodes.remove(&ino);
		}
		for c in children {
			self.detach(c);
		}
	}

	fn move_node(&mut self, ino: u64, parent: u64, name: &str) {
		let old = self.parent(ino);
		if let Some(p) = self.nodes.get_mut(&old) {
			p.children.retain(|&c| c != ino);
		}
		if let Some(n) = self.nodes.get_mut(&ino) {
			n.parent = parent;
			n.name = name.to_owned();
		}
		if let Some(p) = self.nodes.get_mut(&parent) {
			p.children.push(ino);
		}
	}

	/// Replace the children of `dir` by a fresh listing, keeping inode numbers of entries already known.
	fn merge(&mut self, dir: u64, entries: Vec<DirEntry>) {
		let Some(d) = self.nodes.get_mut(&dir) else {
			return;
		};
		let old = std::mem::take(&mut d.children);
		let mut children = Vec::with_capacity(entries.len());
		let mut kept = HashSet::new();
		for e in entries {
			let known = old.iter().copied().find(|c| {
				self.nodes
					.get(c)
					.is_some_and(|n| n.name == e.name && (n.kind == e.kind || n.backing == Backing::Local))
			});
			let ino = match known {
				// A scratch file shadows a calculator entry that appeared under its name meanwhile.
				Some(ino) if self.nodes.get(&ino).is_some_and(|n| n.backing == Backing::Local) => ino,
				Some(ino) => {
					if let Some(n) = self.nodes.get_mut(&ino) {
						n.backing = Backing::Device;
						n.size = e.size;
						n.mtime = e.modified;
					}
					ino
				}
				None => {
					let mut n = Node::new(dir, e.name, e.kind, Backing::Device);
					n.size = e.size;
					n.mtime = e.modified;
					self.insert(n)
				}
			};
			if kept.insert(ino) {
				children.push(ino);
			}
		}
		for c in old {
			if kept.contains(&c) {
				continue;
			}
			let Some(n) = self.nodes.get_mut(&c) else {
				continue;
			};
			match n.backing {
				Backing::Local | Backing::Pending => children.push(c),
				// Deleted on the calculator while we write it: the upload recreates it.
				Backing::Device if n.dirty => {
					n.backing = Backing::Pending;
					children.push(c);
				}
				Backing::Device => self.detach(c),
			}
		}
		if let Some(d) = self.nodes.get_mut(&dir) {
			d.children = children;
			d.listed = Some(Instant::now());
			d.known = true;
		}
	}

	/// `ENOSPC` when growing the temporary file `ino` to `len` bytes would take temporary files past `limit`.
	fn scratch_room(&self, ino: u64, len: usize, limit: u64) -> Result<(), Errno> {
		let Some(n) = self.nodes.get(&ino).filter(|n| n.backing == Backing::Local) else {
			return Ok(());
		};
		let old = n.data.as_ref().map_or(0, Vec::len);
		if len <= old {
			return Ok(());
		}
		let total: u64 = self
			.nodes
			.values()
			.filter(|n| n.backing == Backing::Local)
			.map(|n| n.data.as_ref().map_or(0, |d| d.len() as u64))
			.sum();
		if total - old as u64 + len as u64 > limit {
			warn!("temporary files would take more than {limit} bytes of memory");
			return Err(Errno::ENOSPC);
		}
		Ok(())
	}

	fn needs_upload(&self, ino: u64) -> bool {
		self.nodes
			.get(&ino)
			.is_some_and(|n| n.dirty && n.linked && n.backing != Backing::Local)
	}

	/// A handle closed: free the contents of a closed calculator file, drop a document that never reached the
	/// calculator, forget an unlinked node. Changes the calculator did not get go to the recovery folder first.
	fn close(&mut self, ino: u64, write: bool, recovery: &Path) {
		let Some(n) = self.nodes.get_mut(&ino) else {
			return;
		};
		n.open = n.open.saturating_sub(1);
		n.writers = n.writers.saturating_sub(u32::from(write));
		if n.open > 0 {
			return;
		}
		if !n.linked {
			self.nodes.remove(&ino);
			return;
		}
		if n.dirty {
			self.keep(ino, recovery);
		}
		let Some(n) = self.nodes.get_mut(&ino) else {
			return;
		};
		match n.backing {
			Backing::Device => {
				n.data = None;
				// The next edit starts from the calculator's copy: its own recovery file, if any.
				n.rescued = None;
				if n.dirty {
					n.dirty = false;
					let parent = n.parent;
					self.stale(parent);
				}
			}
			Backing::Pending => {
				let parent = n.parent;
				self.unlink(ino);
				self.stale(parent);
			}
			Backing::Local => {}
		}
	}

	/// Write the contents of `ino`, which exist only in memory, to `<recovery>/<path on the calculator>` and log
	/// it. A version saved before is not saved again; a later one goes to the same place, unless an earlier mount
	/// made the file there: that one is never overwritten.
	fn keep(&mut self, ino: u64, recovery: &Path) {
		let Ok(path) = self.path(ino) else {
			return;
		};
		let Some(n) = self.nodes.get_mut(&ino) else {
			return;
		};
		let first = recovery.join(path.trim_start_matches('/'));
		let data = n.data.as_deref().unwrap_or_default();
		let _one = COPIES.lock().unwrap_or_else(PoisonError::into_inner);
		let (target, own) = match &n.rescued {
			Some(r) if r.version == n.version => return,
			Some(r) if r.own => (r.file.clone(), true),
			// The same bytes saved before (a save tried again): one copy is enough.
			_ => match copies(&first).find(|c| holds(c, data)) {
				Some(copy) => (copy, false),
				None => (free_name(&first), true),
			},
		};
		let what = if n.backing == Backing::Local {
			"only existed in memory (the calculator stores .tns documents)"
		} else {
			"has changes that were not saved to the calculator"
		};
		match if own { save(&target, data) } else { Ok(()) } {
			Ok(()) => {
				let saved = format!("{path} {what}: saved to {}", target.display());
				if n.backing == Backing::Local {
					warn!("{saved}");
				} else {
					error!("{saved}");
				}
				n.rescued = Some(Rescued {
					version: n.version,
					file: target,
					own,
				});
			}
			Err(e) => error!("{path} {what} and could not be saved to {}: {e}", target.display()),
		}
	}
}

/// The errno for a calculator error (design.md, Filesystem).
pub(crate) fn errno(e: &Error) -> Errno {
	match e {
		Error::NotFound(_) => Errno::ENOENT,
		Error::AlreadyExists(_) => Errno::EEXIST,
		Error::NotEmpty(_) => Errno::ENOTEMPTY,
		Error::IsDirectory(_) => Errno::EISDIR,
		Error::NotDirectory(_) => Errno::ENOTDIR,
		Error::InvalidPath(_) => Errno::EINVAL,
		Error::StorageFull => Errno::ENOSPC,
		Error::Refused(_) | Error::NotAllowed(_) => Errno::EPERM,
		Error::Unsupported(_) => Errno::ENOTSUP,
		Error::Busy(_) | Error::CalculatorBusy(_) | Error::Transport(TransportError::Busy(_)) => Errno::EBUSY,
		// As a stop for silence: the link's own wait (a reset's handshake) can end first.
		Error::Transport(TransportError::Timeout) => Errno::ETIMEDOUT,
		Error::Protocol(_) | Error::Transport(_) => Errno::EIO,
		// Error is non_exhaustive: a variant added later is an I/O error until it gets its own errno.
		_ => Errno::EIO,
	}
}

/// Log a failed calculator request and return its errno (`EINTR` or `ETIMEDOUT` when its cancel check stopped it).
fn failed(op: &str, path: &str, e: Error) -> Errno {
	let n = caller::stopped().unwrap_or_else(|| errno(&e));
	// Expected answers, busy included (TI's software holds the calculator; the daemon logs the lease once).
	if matches!(n, Errno::ENOENT | Errno::EEXIST | Errno::ENOTEMPTY | Errno::EBUSY) {
		debug!("{op} {path}: {e}");
	} else {
		warn!("{op} {path}: {e}");
	}
	n
}

fn utf8(name: &OsStr, otherwise: Errno) -> Result<&str, Errno> {
	name.to_str().ok_or(otherwise)
}

/// The filesystem state and the calculator it mirrors.
pub(crate) struct Core {
	calc: SharedCalculator,
	/// Requests waiting for `calc`, and the signal that the first one left.
	line: Mutex<Line>,
	turn: Condvar,
	state: Mutex<State>,
	/// How long listings, attributes and device information stay cached.
	pub(crate) ttl: Duration,
	read_only: bool,
	uid: u32,
	gid: u32,
	/// Where temporary files still in memory go when the mount ends.
	recovery: PathBuf,
	scratch_limit: u64,
	/// The running session's channel to the kernel.
	pub(crate) kernel: OnceLock<Notifier>,
}

impl Core {
	pub(crate) fn new(
		calc: SharedCalculator,
		ttl: Duration,
		read_only: bool,
		(uid, gid): (u32, u32),
		recovery: PathBuf,
	) -> Core {
		let mut st = State {
			next_ino: ROOT + 1,
			next_fh: 1,
			..State::default()
		};
		st.nodes.insert(
			ROOT,
			Node::new(ROOT, String::new(), EntryKind::Directory, Backing::Device),
		);
		Core {
			calc,
			line: Mutex::default(),
			turn: Condvar::new(),
			state: Mutex::new(st),
			ttl,
			read_only,
			uid,
			gid,
			recovery,
			scratch_limit: SCRATCH_LIMIT,
			kernel: OnceLock::new(),
		}
	}

	fn state(&self) -> MutexGuard<'_, State> {
		self.state.lock().unwrap_or_else(PoisonError::into_inner)
	}

	/// The calculator for a listing or `statfs`: waits [`META_WAIT`], gives up on a silent calculator after
	/// [`META_SILENCE`].
	fn dev_meta(&self) -> Result<Dev<'_>, Errno> {
		self.dev_within(META_WAIT, Some(META_SILENCE), true)
	}

	fn line(&self) -> MutexGuard<'_, Line> {
		self.line.lock().unwrap_or_else(PoisonError::into_inner)
	}

	/// The calculator for any other request: waits [`WAIT`], then TI's long waits for the transfer.
	fn dev(&self) -> Result<Dev<'_>, Errno> {
		self.dev_within(WAIT, None, false)
	}

	/// Wait for the calculator in arrival order, up to `wait` in line and for the calculator together; then `EBUSY`.
	/// The wait starts again after each transfer of this mount, unless `from_arrival`: many long ones in a row are
	/// not a busy calculator. A sender told to stop gets `EINTR`, also while it waits.
	fn dev_within(&self, wait: Duration, silence: Option<Duration>, from_arrival: bool) -> Result<Dev<'_>, Errno> {
		let arrived = Instant::now();
		let place = {
			let mut line = self.line();
			let ticket = line.next;
			line.next += 1;
			line.waiting.push_back(ticket);
			Place(self, ticket)
		};
		let mut until = arrived + wait;
		let mut checked = arrived;
		let mut stopping = || {
			let due = checked.elapsed() >= STOP_POLL;
			if due {
				checked = Instant::now();
			}
			due && caller::stopping()
		};
		loop {
			let line = self.line();
			if line.waiting.front() == Some(&place.1) {
				break;
			}
			if line.served && !line.busy && !from_arrival {
				until = Instant::now() + wait;
			} else if Instant::now() >= until {
				debug!("the calculator is busy with other requests");
				return Err(Errno::EBUSY);
			}
			drop(self.turn.wait_timeout(line, STOP_POLL));
			if stopping() {
				return Err(Errno::EINTR);
			}
		}
		let mut calc = loop {
			match self.calc.try_lock() {
				Ok(g) => break g,
				Err(TryLockError::Poisoned(p)) => break p.into_inner(),
				Err(TryLockError::WouldBlock) => {}
			}
			if stopping() {
				return Err(Errno::EINTR);
			}
			if Instant::now() >= until {
				debug!("the calculator is busy with another request");
				return Err(Errno::EBUSY);
			}
			std::thread::sleep(WAIT_POLL);
		};
		self.line().served = true;
		calc.set_cancel(Some(caller::check(silence)));
		Ok(Dev {
			calc,
			place,
			busy: false,
		})
	}

	fn writable(&self) -> Result<(), Errno> {
		if self.read_only { Err(Errno::EROFS) } else { Ok(()) }
	}

	fn attr(&self, st: &State, ino: u64) -> Result<FileAttr, Errno> {
		let n = st.node(ino)?;
		let time = n.mtime.unwrap_or(n.seen);
		let (kind, perm) = match n.kind {
			EntryKind::Directory => (FileType::Directory, if self.read_only { 0o555 } else { 0o755 }),
			EntryKind::File if self.read_only || !n.writable() => (FileType::RegularFile, 0o444),
			EntryKind::File => (FileType::RegularFile, 0o644),
		};
		let size = n.size();
		Ok(FileAttr {
			ino: INodeNo(ino),
			size,
			blocks: size.div_ceil(512),
			atime: time,
			mtime: time,
			ctime: time,
			crtime: time,
			kind,
			perm,
			nlink: 1,
			uid: self.uid,
			gid: self.gid,
			rdev: 0,
			blksize: BLOCK,
			flags: 0,
		})
	}

	/// Make the listing of folder `dir` fresh. The caller holds the device.
	fn listed(&self, dev: &mut Dev<'_>, dir: u64) -> Result<(), Errno> {
		let path = {
			let st = self.state();
			if st.node(dir)?.kind != EntryKind::Directory {
				return Err(Errno::ENOTDIR);
			}
			if st.fresh(dir, self.ttl) {
				return Ok(());
			}
			st.path(dir)?
		};
		match dev.list_dir(&path) {
			Ok(entries) => {
				self.state().merge(dir, entries);
				Ok(())
			}
			Err(e) => {
				if matches!(e, Error::NotFound(_) | Error::NotDirectory(_)) {
					let mut st = self.state();
					let parent = st.parent(dir);
					st.stale(parent);
				}
				Err(failed("list", &path, e))
			}
		}
	}

	/// Run `f` once folder `dir` is listed; without the device when the listing is fresh, and on the last listing
	/// when the calculator is busy or silent.
	fn with_listed<R>(&self, dir: u64, f: impl FnOnce(&mut State) -> Result<R, Errno>) -> Result<R, Errno> {
		{
			let mut st = self.state();
			let known = st.node(dir).is_ok_and(|n| n.known);
			if st.fresh(dir, self.ttl) || (known && st.backing_off()) {
				return f(&mut st);
			}
		}
		match self.dev_meta().and_then(|mut dev| self.listed(&mut dev, dir)) {
			Err(e @ (Errno::EBUSY | Errno::ETIMEDOUT)) => {
				let mut st = self.state();
				st.back_off = Some(Instant::now() + BACK_OFF);
				if !st.node(dir).is_ok_and(|n| n.known) {
					return Err(e);
				}
				debug!("the calculator is busy; answering from the last listing");
			}
			// It answers again.
			Ok(()) => self.state().back_off = None,
			Err(e) => return Err(e),
		}
		f(&mut self.state())
	}

	/// Fetch a whole file into memory unless it is there already. The caller holds the device.
	fn load(&self, dev: &mut Dev<'_>, ino: u64) -> Result<(), Errno> {
		let path = {
			let st = self.state();
			if st.node(ino)?.data.is_some() {
				return Ok(());
			}
			st.path(ino)?
		};
		let data = dev.read_file(&path, &mut |_| {}).map_err(|e| {
			let e = failed("read", &path, e);
			// A reader told to stop says nothing about the folder: a listing marked old would send the next lookup
			// of any program to a calculator that may be silent.
			if e != Errno::EINTR {
				let mut st = self.state();
				let parent = st.parent(ino);
				st.stale(parent);
			}
			e
		})?;
		debug!("read {path} ({} bytes)", data.len());
		let mut st = self.state();
		let node = st.node_mut(ino)?;
		if node.data.is_none() {
			let resized = node.size != data.len() as u64;
			node.size = data.len() as u64;
			node.data = Some(data);
			// Changed by another program: the kernel ends reads at the size it cached, until that expires.
			if resized && let Some(kernel) = self.kernel.get() {
				let _ = kernel.inval_inode(INodeNo(ino), -1, 0);
			}
		}
		Ok(())
	}

	/// Upload a dirty file. The caller holds the device.
	fn upload(&self, dev: &mut Dev<'_>, ino: u64) -> Result<(), Errno> {
		let (path, data, version) = {
			let st = self.state();
			if !st.needs_upload(ino) {
				return Ok(());
			}
			let n = st.node(ino)?;
			(st.path(ino)?, n.data.clone().unwrap_or_default(), n.version)
		};
		let result = dev.write_file(&path, &data, &mut |_| {});
		dev.busy = matches!(result, Err(Error::Busy(_)));
		let mut st = self.state();
		st.statfs = None;
		let parent = st.parent(ino);
		match result {
			Ok(()) => {
				info!("saved {path} ({} bytes)", data.len());
				forget_copies(&self.recovery, &path, &data);
				if let Ok(n) = st.node_mut(ino) {
					n.backing = Backing::Device;
					n.size = data.len() as u64;
					n.mtime = None;
					n.seen = SystemTime::now();
					n.failed = false;
					// Its copy may be deleted, and the name then taken by another mount's.
					n.rescued = None;
					if n.version == version {
						n.dirty = false;
					}
				}
				Ok(())
			}
			Err(e) => {
				// The calculator's own busy answer is a refusal, as storage full is: `save` does not send it again.
				let refused = matches!(e, Error::CalculatorBusy(_));
				let e = failed("write", &path, e);
				// A writer told to stop, or kept waiting too long, leaves the upload to the release.
				if let Ok(n) = st.node_mut(ino) {
					n.failed = n.version == version && (refused || !matches!(e, Errno::EINTR | Errno::EBUSY));
				}
				st.stale(parent);
				Err(e)
			}
		}
	}

	pub(crate) fn lookup(&self, parent: u64, name: &OsStr) -> Result<FileAttr, Errno> {
		let name = utf8(name, Errno::ENOENT)?;
		self.with_listed(parent, |st| {
			let ino = st.child(parent, name).ok_or(Errno::ENOENT)?;
			self.attr(st, ino)
		})
	}

	pub(crate) fn getattr(&self, ino: u64) -> Result<FileAttr, Errno> {
		let parent = {
			let st = self.state();
			let n = st.node(ino)?;
			if ino == ROOT
				|| n.backing != Backing::Device
				|| n.data.is_some()
				|| !n.linked
				|| st.fresh(n.parent, self.ttl)
			{
				return self.attr(&st, ino);
			}
			n.parent
		};
		self.with_listed(parent, |st| self.attr(st, ino))
	}

	/// Change the size (`truncate`, `O_TRUNC`); mode, owner and time changes are accepted and ignored, since
	/// the calculator stores none of them.
	pub(crate) fn setattr(&self, ino: u64, size: Option<u64>) -> Result<FileAttr, Errno> {
		if let Some(size) = size {
			self.writable()?;
			self.truncate(ino, size)?;
		}
		self.getattr(ino)
	}

	fn truncate(&self, ino: u64, size: u64) -> Result<(), Errno> {
		if size > MAX_FILE {
			return Err(Errno::EFBIG);
		}
		let len = usize::try_from(size).map_err(|_| Errno::EFBIG)?;
		// Resize the copy in memory; `false` when the file has to be fetched first.
		let resize = |st: &mut State| -> Result<bool, Errno> {
			let n = st.node(ino)?;
			if n.kind == EntryKind::Directory {
				return Err(Errno::EISDIR);
			}
			if !n.writable() {
				return Err(Errno::EACCES);
			}
			st.scratch_room(ino, len, self.scratch_limit)?;
			let n = st.node_mut(ino)?;
			if len == 0 && n.data.is_none() {
				n.data = Some(Vec::new());
			}
			let Some(d) = n.data.as_mut() else {
				return Ok(false);
			};
			d.resize(len, 0);
			n.changed();
			Ok(true)
		};
		let mut dev = None;
		if !resize(&mut self.state())? {
			let mut d = self.dev()?;
			self.load(&mut d, ino)?;
			resize(&mut self.state())?;
			dev = Some(d);
		}
		// A writer uploads when it closes the file; otherwise truncate(2) changes the calculator now, also while
		// readers have the file open.
		if self
			.state()
			.node(ino)
			.is_ok_and(|n| n.writers > 0 || n.backing == Backing::Local)
		{
			return Ok(());
		}
		let mut dev = match dev {
			Some(d) => d,
			None => self.dev()?,
		};
		let result = self.upload(&mut dev, ino);
		let mut st = self.state();
		if let Ok(n) = st.node_mut(ino)
			&& (n.open == 0 || result.is_err())
		{
			// Closed, or the change failed: readers fetch the calculator's copy again.
			n.data = None;
			n.dirty = false;
		}
		result
	}

	/// Whether a read of this file would download it.
	pub(crate) fn unread(&self, ino: u64) -> bool {
		self.state()
			.node(ino)
			.is_ok_and(|n| n.kind == EntryKind::File && n.data.is_none())
	}

	pub(crate) fn open(&self, ino: u64, write: bool) -> Result<u64, Errno> {
		let mut st = self.state();
		let n = st.node(ino)?;
		if n.kind == EntryKind::Directory {
			return Err(Errno::EISDIR);
		}
		if write {
			self.writable()?;
			if !n.writable() {
				return Err(Errno::EACCES);
			}
		}
		st.open(ino, write)
	}

	/// Create and open a regular file. Documents are uploaded on flush; tools' temporary files stay in memory;
	/// any other name is refused with `EINVAL` before anything is sent.
	pub(crate) fn create(&self, parent: u64, name: &OsStr, excl: bool, trunc: bool) -> Result<(FileAttr, u64), Errno> {
		self.writable()?;
		let name = utf8(name, Errno::EINVAL)?;
		let class = names::file_class(name)?;
		let mut dev = self.dev()?;
		self.listed(&mut dev, parent)?;
		let mut st = self.state();
		match class {
			Class::Document if st.twin(parent, name, 0) => return Err(Errno::EEXIST),
			Class::Document => names::fits(&names::join(&st.path(parent)?, name))?,
			Class::Scratch if name.len() > names::NAME_MAX => return Err(Errno::ENAMETOOLONG),
			Class::Scratch => {}
		}
		if let Some(ino) = st.child(parent, name) {
			let n = st.node_mut(ino)?;
			if excl {
				return Err(Errno::EEXIST);
			}
			if n.kind == EntryKind::Directory {
				return Err(Errno::EISDIR);
			}
			if !n.writable() {
				return Err(Errno::EACCES);
			}
			if trunc {
				n.data = Some(Vec::new());
				n.changed();
			}
			let fh = st.open(ino, true)?;
			return Ok((self.attr(&st, ino)?, fh));
		}
		let backing = match class {
			Class::Document => Backing::Pending,
			Class::Scratch => Backing::Local,
		};
		let mut node = Node::new(parent, name.to_owned(), EntryKind::File, backing);
		node.data = Some(Vec::new());
		node.dirty = backing == Backing::Pending;
		let ino = st.add(node);
		let fh = st.open(ino, true)?;
		Ok((self.attr(&st, ino)?, fh))
	}

	/// `mknod` of a regular file: created on the calculator at once. Other node types do not exist there.
	pub(crate) fn mknod(&self, parent: u64, name: &OsStr, regular: bool) -> Result<FileAttr, Errno> {
		if !regular {
			return Err(Errno::EPERM);
		}
		let (attr, fh) = self.create(parent, name, true, false)?;
		let result = self.flush(fh);
		self.release(fh);
		result.map(|()| attr)
	}

	pub(crate) fn read(&self, fh: u64, offset: u64, size: u32) -> Result<Vec<u8>, Errno> {
		let slice = |d: &[u8]| {
			let start = usize::try_from(offset).unwrap_or(usize::MAX).min(d.len());
			let end = start.saturating_add(size as usize).min(d.len());
			d[start..end].to_vec()
		};
		let ino = {
			let st = self.state();
			let ino = st.handle(fh)?.ino;
			if let Some(d) = &st.node(ino)?.data {
				return Ok(slice(d));
			}
			ino
		};
		let mut dev = self.dev()?;
		self.load(&mut dev, ino)?;
		let st = self.state();
		st.node(ino)?.data.as_deref().map(slice).ok_or(Errno::EIO)
	}

	pub(crate) fn write(&self, fh: u64, offset: u64, bytes: &[u8]) -> Result<u32, Errno> {
		let written = u32::try_from(bytes.len()).map_err(|_| Errno::EINVAL)?;
		let end = offset
			.checked_add(bytes.len() as u64)
			.filter(|&end| end <= MAX_FILE)
			.ok_or(Errno::EFBIG)?;
		let (start, end) = (offset as usize, end as usize);
		let splice = |st: &mut State, ino: u64| -> Result<bool, Errno> {
			if st.node(ino)?.data.is_none() {
				return Ok(false);
			}
			st.scratch_room(ino, end, self.scratch_limit)?;
			let n = st.node_mut(ino)?;
			let Some(d) = n.data.as_mut() else {
				return Ok(false);
			};
			if d.len() < end {
				d.resize(end, 0);
			}
			d[start..end].copy_from_slice(bytes);
			n.changed();
			Ok(true)
		};
		let ino = {
			let mut st = self.state();
			let h = st.handle(fh)?;
			if !h.write {
				return Err(Errno::EBADF);
			}
			let ino = h.ino;
			if splice(&mut st, ino)? {
				return Ok(written);
			}
			ino
		};
		// The rest of the file must survive a partial overwrite.
		let mut dev = self.dev()?;
		self.load(&mut dev, ino)?;
		splice(&mut self.state(), ino)?;
		Ok(written)
	}

	/// `close()` of a writer: upload if changed, and report the result to the writer.
	pub(crate) fn flush(&self, fh: u64) -> Result<(), Errno> {
		let ino = {
			let st = self.state();
			let h = st.handle(fh)?;
			if !h.write || !st.needs_upload(h.ino) {
				return Ok(());
			}
			h.ino
		};
		self.save(ino, SAVE_WAIT)
	}

	/// Upload `ino`, trying again for up to `wait` while the calculator is busy (another program, or another
	/// client of the daemon, which answers Busy after a few seconds), unless the sender is told to stop. The
	/// calculator's own busy answer marks the upload failed (`upload`) and is not tried again.
	fn save(&self, ino: u64, wait: Duration) -> Result<(), Errno> {
		let until = Instant::now() + wait;
		loop {
			let left = until.saturating_duration_since(Instant::now());
			let r = self
				.dev_within(left, None, false)
				.and_then(|mut dev| self.upload(&mut dev, ino));
			let refused = || self.state().nodes.get(&ino).is_some_and(|n| n.failed);
			match r {
				Err(Errno::EBUSY) if !left.is_zero() && !caller::stopping() && !refused() => {
					std::thread::sleep(BUSY_RETRY)
				}
				r => return r,
			}
		}
	}

	pub(crate) fn fsync(&self, fh: u64) -> Result<(), Errno> {
		let ino = self.state().handle(fh)?.ino;
		self.save(ino, SAVE_WAIT)
	}

	/// The last close of a handle. Changes not uploaded by a flush (writes through `mmap`) are uploaded here;
	/// a failure can no longer reach the writer and is logged.
	pub(crate) fn release(&self, fh: u64) {
		let ino = {
			let mut st = self.state();
			let Some(h) = st.handles.remove(&fh) else {
				return;
			};
			let retry = h.write && st.needs_upload(h.ino) && st.nodes.get(&h.ino).is_some_and(|n| !n.failed);
			if !retry {
				st.close(h.ino, h.write, &self.recovery);
				return;
			}
			h.ino
		};
		// Nobody waits for a release, and it may hold the only copy of the changes: wait long while it is busy.
		match self.save(ino, RELEASE_WAIT) {
			Err(Errno::EBUSY) => error!("changes not saved: the calculator stayed busy"),
			Err(e) => debug!("upload at release failed: {e:?}"),
			Ok(()) => {}
		}
		self.state().close(ino, true, &self.recovery);
	}

	pub(crate) fn opendir(&self, ino: u64) -> Result<u64, Errno> {
		self.with_listed(ino, |st| {
			let n = st.node(ino)?;
			let mut items = vec![
				DirItem {
					ino,
					kind: FileType::Directory,
					name: ".".into(),
				},
				DirItem {
					ino: n.parent,
					kind: FileType::Directory,
					name: "..".into(),
				},
			];
			items.extend(n.children.iter().filter_map(|&c| {
				let c_node = st.nodes.get(&c)?;
				Some(DirItem {
					ino: c,
					kind: match c_node.kind {
						EntryKind::Directory => FileType::Directory,
						EntryKind::File => FileType::RegularFile,
					},
					name: c_node.name.clone(),
				})
			}));
			let fh = st.next_fh;
			st.next_fh += 1;
			st.dirs.insert(fh, items);
			Ok(fh)
		})
	}

	/// Entries of an open directory from `offset` on; `add` returns `true` when the reply buffer is full.
	pub(crate) fn readdir(
		&self,
		fh: u64,
		offset: u64,
		mut add: impl FnMut(u64, u64, FileType, &str) -> bool,
	) -> Result<(), Errno> {
		let st = self.state();
		let items = st.dirs.get(&fh).ok_or(Errno::EBADF)?;
		let skip = usize::try_from(offset).unwrap_or(usize::MAX);
		for (i, it) in items.iter().enumerate().skip(skip) {
			if add(it.ino, i as u64 + 1, it.kind, &it.name) {
				break;
			}
		}
		Ok(())
	}

	pub(crate) fn releasedir(&self, fh: u64) {
		self.state().dirs.remove(&fh);
	}

	pub(crate) fn mkdir(&self, parent: u64, name: &OsStr) -> Result<FileAttr, Errno> {
		self.writable()?;
		let name = utf8(name, Errno::EINVAL)?;
		names::dir_name(name)?;
		let mut dev = self.dev()?;
		self.listed(&mut dev, parent)?;
		let path = {
			let st = self.state();
			if st.child(parent, name).is_some() || st.twin(parent, name, 0) {
				return Err(Errno::EEXIST);
			}
			names::join(&st.path(parent)?, name)
		};
		names::fits(&path)?;
		dev.create_dir(&path).map_err(|e| {
			self.state().stale(parent);
			failed("create folder", &path, e)
		})?;
		let mut st = self.state();
		let mut node = Node::new(parent, name.to_owned(), EntryKind::Directory, Backing::Device);
		node.listed = Some(Instant::now());
		node.known = true;
		let ino = st.add(node);
		self.attr(&st, ino)
	}

	pub(crate) fn unlink(&self, parent: u64, name: &OsStr) -> Result<(), Errno> {
		self.writable()?;
		let name = utf8(name, Errno::ENOENT)?;
		let mut dev = self.dev()?;
		self.listed(&mut dev, parent)?;
		let (ino, path) = {
			let mut st = self.state();
			let ino = st.child(parent, name).ok_or(Errno::ENOENT)?;
			let n = st.node(ino)?;
			if n.kind == EntryKind::Directory {
				return Err(Errno::EISDIR);
			}
			if n.backing != Backing::Device {
				st.unlink(ino);
				return Ok(());
			}
			(ino, st.path(ino)?)
		};
		let result = dev.delete_file(&path);
		let mut st = self.state();
		st.statfs = None;
		match result {
			Ok(()) => {
				st.unlink(ino);
				Ok(())
			}
			Err(e) => {
				st.stale(parent);
				Err(failed("delete", &path, e))
			}
		}
	}

	pub(crate) fn rmdir(&self, parent: u64, name: &OsStr) -> Result<(), Errno> {
		self.writable()?;
		let name = utf8(name, Errno::ENOENT)?;
		let mut dev = self.dev()?;
		self.listed(&mut dev, parent)?;
		let ino = {
			let st = self.state();
			let ino = st.child(parent, name).ok_or(Errno::ENOENT)?;
			if st.node(ino)?.kind != EntryKind::Directory {
				return Err(Errno::ENOTDIR);
			}
			ino
		};
		// Scratch files count: they are listed in the folder.
		self.listed(&mut dev, ino)?;
		let path = {
			let st = self.state();
			if !st.node(ino)?.children.is_empty() {
				return Err(Errno::ENOTEMPTY);
			}
			st.path(ino)?
		};
		let result = dev.delete_dir(&path);
		let mut st = self.state();
		match result {
			Ok(()) => {
				st.unlink(ino);
				Ok(())
			}
			Err(e) => {
				st.stale(parent);
				st.stale(ino);
				Err(failed("delete folder", &path, e))
			}
		}
	}

	pub(crate) fn rename(
		&self,
		parent: u64,
		name: &OsStr,
		newparent: u64,
		newname: &OsStr,
		noreplace: bool,
	) -> Result<(), Errno> {
		self.writable()?;
		let name = utf8(name, Errno::ENOENT)?;
		let newname = utf8(newname, Errno::EINVAL)?;
		if !names::valid(newname) {
			return Err(Errno::EINVAL);
		}
		let mut dev = self.dev()?;
		self.listed(&mut dev, parent)?;
		self.listed(&mut dev, newparent)?;
		let (src, dst, kind) = {
			let st = self.state();
			let src = st.child(parent, name).ok_or(Errno::ENOENT)?;
			(src, st.child(newparent, newname), st.node(src)?.kind)
		};
		if dst == Some(src) {
			return Ok(());
		}
		if noreplace && dst.is_some() {
			return Err(Errno::EEXIST);
		}
		if self.state().twin(newparent, newname, src) {
			return Err(Errno::EEXIST);
		}
		if parent == newparent && name != newname && name.to_lowercase() == newname.to_lowercase() {
			return self.recase(&mut dev, src, parent, newname);
		}
		let result = match kind {
			EntryKind::Directory => self.rename_dir(&mut dev, src, dst, newparent, newname),
			EntryKind::File => self.rename_file(&mut dev, src, dst, newparent, newname),
		};
		if result.is_err() {
			let mut st = self.state();
			st.stale(parent);
			st.stale(newparent);
		}
		result
	}

	/// Change only the letter case of a name. The calculator sees the old and the new name as one and refuses
	/// the rename, so it goes through a temporary name; if the second step fails the entry keeps its old name.
	/// A stop counts only before the first step.
	fn recase(&self, dev: &mut Dev<'_>, src: u64, parent: u64, newname: &str) -> Result<(), Errno> {
		let (backing, kind, from, to) = {
			let st = self.state();
			let n = st.node(src)?;
			(
				n.backing,
				n.kind,
				st.path(src)?,
				names::join(&st.path(parent)?, newname),
			)
		};
		match kind {
			EntryKind::Directory => names::dir_name(newname)?,
			EntryKind::File if backing == Backing::Local => {}
			EntryKind::File if names::storable(newname) => {}
			EntryKind::File => return Err(Errno::EINVAL),
		}
		if backing == Backing::Device {
			let suffix = if kind == EntryKind::File { ".tns" } else { "" };
			let tmp = names::join(&self.state().path(parent)?, &format!(".nspire-recase-{src}{suffix}"));
			names::fits(&to)?;
			names::pair_fits(&from, &tmp)?;
			names::pair_fits(&tmp, &to)?;
			if caller::stopping() {
				return Err(Errno::EINTR);
			}
			// Once the first step is sent, a stop would leave the entry under the hidden name.
			dev.set_cancel(Some(caller::silence_only(META_SILENCE)));
			let renamed = dev.rename(&from, &tmp).and_then(|()| {
				dev.rename(&tmp, &to).inspect_err(|_| {
					let _ = dev.rename(&tmp, &from);
				})
			});
			if let Err(e) = renamed {
				self.state().stale(parent);
				return Err(failed("rename", &from, e));
			}
		}
		self.state().move_node(src, parent, newname);
		Ok(())
	}

	fn rename_dir(
		&self,
		dev: &mut Dev<'_>,
		src: u64,
		dst: Option<u64>,
		newparent: u64,
		newname: &str,
	) -> Result<(), Errno> {
		names::dir_name(newname)?;
		if let Some(d) = dst {
			if self.state().node(d)?.kind != EntryKind::Directory {
				return Err(Errno::ENOTDIR);
			}
			self.listed(dev, d)?;
		}
		let (from, to) = {
			let st = self.state();
			if st.is_within(newparent, src) {
				return Err(Errno::EINVAL);
			}
			if let Some(d) = dst
				&& !st.node(d)?.children.is_empty()
			{
				return Err(Errno::ENOTEMPTY);
			}
			(st.path(src)?, names::join(&st.path(newparent)?, newname))
		};
		names::fits(&to)?;
		names::pair_fits(&from, &to)?;
		// POSIX lets a folder replace an empty folder; the calculator's rename needs the target gone.
		if let Some(d) = dst {
			dev.delete_dir(&to).map_err(|e| failed("delete folder", &to, e))?;
			self.state().unlink(d);
		}
		dev.rename(&from, &to).map_err(|e| failed("rename", &from, e))?;
		self.state().move_node(src, newparent, newname);
		Ok(())
	}

	fn rename_file(
		&self,
		dev: &mut Dev<'_>,
		src: u64,
		dst: Option<u64>,
		newparent: u64,
		newname: &str,
	) -> Result<(), Errno> {
		let (backing, from, to, dst_backing) = {
			let st = self.state();
			let d = dst.map(|d| st.node(d)).transpose()?;
			if d.is_some_and(|d| d.kind == EntryKind::Directory) {
				return Err(Errno::EISDIR);
			}
			(
				st.node(src)?.backing,
				st.path(src)?,
				names::join(&st.path(newparent)?, newname),
				d.map(|d| d.backing),
			)
		};
		let class = names::file_class(newname)?;
		let finish = |st: &mut State| {
			if let Some(d) = dst {
				st.unlink(d);
			}
			st.move_node(src, newparent, newname);
		};
		match (backing, class) {
			(Backing::Local, Class::Scratch) => {
				if newname.len() > names::NAME_MAX {
					return Err(Errno::ENAMETOOLONG);
				}
				// A calculator file never gives way to one held only in memory.
				if dst_backing.is_some_and(|b| b != Backing::Local) {
					return Err(Errno::EPERM);
				}
				finish(&mut self.state());
			}
			// Calculator data never moves into memory-only scratch files.
			(_, Class::Scratch) => return Err(Errno::EPERM),
			// The usual end of a save or a sync: upload the scratch file under its real name.
			(Backing::Local, Class::Document) => {
				names::fits(&to)?;
				let data = self.state().node(src)?.data.clone().unwrap_or_default();
				dev.write_file(&to, &data, &mut |_| {})
					.map_err(|e| failed("write", &to, e))?;
				info!("saved {to} ({} bytes)", data.len());
				let mut st = self.state();
				st.statfs = None;
				finish(&mut st);
				let n = st.node_mut(src)?;
				n.backing = Backing::Device;
				n.size = data.len() as u64;
				n.mtime = None;
				n.seen = SystemTime::now();
				n.dirty = false;
				n.failed = false;
				if n.open == 0 {
					n.data = None;
				}
			}
			// Not uploaded yet: the upload goes to the new name.
			(Backing::Pending, Class::Document) => {
				names::fits(&to)?;
				finish(&mut self.state());
			}
			(Backing::Device, Class::Document) => {
				names::fits(&to)?;
				names::pair_fits(&from, &to)?;
				if dst_backing == Some(Backing::Device) {
					self.replace(dev, &from, &to)?;
				} else {
					dev.rename(&from, &to).map_err(|e| failed("rename", &from, e))?;
				}
				finish(&mut self.state());
			}
		}
		Ok(())
	}

	/// Rename `from` over the existing file `to`; the calculator refuses to rename onto an existing name.
	/// Copying first keeps a complete file at `to` throughout. Without room for the copy, the target is deleted
	/// first: if the link fails between the two steps, the new contents survive under the old name.
	fn replace(&self, dev: &mut Dev<'_>, from: &str, to: &str) -> Result<(), Errno> {
		self.state().statfs = None;
		match dev.copy_file(from, to, true) {
			Ok(()) => dev.delete_file(from).map_err(|e| failed("delete", from, e)),
			Err(Error::StorageFull | Error::Unsupported(_) | Error::Refused(_)) => {
				info!("no room to copy {from} over {to}: deleting the target first");
				dev.delete_file(to).map_err(|e| failed("delete", to, e))?;
				dev.rename(from, to).map_err(|e| failed("rename", from, e))
			}
			Err(e) => Err(failed("copy", from, e)),
		}
	}

	/// Save what only lives in memory to the recovery folder (see [`State::keep`]): temporary files, and changes
	/// the calculator did not get yet, such as a save that a release still retries. Called when the mount ends.
	pub(crate) fn rescue(&self) {
		let mut st = self.state();
		let mut inos: Vec<u64> = st
			.nodes
			.iter()
			.filter(|(_, n)| n.linked && (n.backing == Backing::Local || n.dirty))
			.map(|(&ino, _)| ino)
			.collect();
		inos.sort_unstable();
		for ino in inos {
			st.keep(ino, &self.recovery);
		}
	}

	/// Free space, at most a cache period old; older while the calculator is busy or silent.
	pub(crate) fn statfs(&self) -> Result<Statfs, Errno> {
		let (last, backing_off) = {
			let st = self.state();
			(st.statfs, st.backing_off())
		};
		if let Some((at, s)) = last
			&& (at.elapsed() < self.ttl || backing_off)
		{
			return Ok(s);
		}
		let info = self
			.dev_meta()
			.and_then(|mut dev| dev.info().map_err(|e| failed("device info", "", e)));
		let info = match (info, last) {
			(Err(e @ (Errno::EBUSY | Errno::ETIMEDOUT)), last) => {
				self.state().back_off = Some(Instant::now() + BACK_OFF);
				return last.map(|(_, s)| s).ok_or(e);
			}
			(r, _) => r?,
		};
		let s = Statfs {
			blocks: info.total_storage / u64::from(BLOCK),
			free: info.free_storage / u64::from(BLOCK),
		};
		self.state().statfs = Some((Instant::now(), s));
		Ok(s)
	}
}

/// `path`, or `path (2)`, `path (3)`, ... when it exists.
fn free_name(path: &Path) -> PathBuf {
	let name = path
		.file_name()
		.map(|n| n.to_string_lossy().into_owned())
		.unwrap_or_default();
	(1..)
		.map(|i| {
			if i == 1 {
				path.to_owned()
			} else {
				path.with_file_name(format!("{name} ({i})"))
			}
		})
		.find(|p| !p.exists())
		.unwrap_or_else(|| path.to_owned())
}

/// Held while recovery copies are compared, written or deleted: a mount that ends and the next one share a folder.
static COPIES: Mutex<()> = Mutex::new(());

/// The recovery copies at `path`: the file itself and those [`free_name`] numbered.
fn copies(path: &Path) -> impl Iterator<Item = PathBuf> {
	let name = path
		.file_name()
		.map(|n| n.to_string_lossy().into_owned())
		.unwrap_or_default();
	let entries = path.parent().and_then(|d| std::fs::read_dir(d).ok());
	entries
		.into_iter()
		.flatten()
		.flatten()
		.map(|e| e.path())
		.filter(move |p| {
			p.file_name().and_then(OsStr::to_str).is_some_and(|n| {
				n.strip_prefix(&name).is_some_and(|rest| {
					let number = rest.strip_prefix(" (").and_then(|r| r.strip_suffix(')'));
					rest.is_empty() || number.is_some_and(|i| i.parse::<u32>().is_ok())
				})
			})
		})
}

/// Whether the file at `path` holds exactly `data`.
fn holds(path: &Path, data: &[u8]) -> bool {
	std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == data.len() as u64)
		&& std::fs::read(path).is_ok_and(|d| d == data)
}

/// The calculator has just taken `data` as `path`: delete the recovery copies of that path that hold the same bytes,
/// and the folders this leaves empty. Nothing else is proof that a copy is not the only one, so others stay.
fn forget_copies(recovery: &Path, path: &str, data: &[u8]) {
	let target = recovery.join(path.trim_start_matches('/'));
	let _one = COPIES.lock().unwrap_or_else(PoisonError::into_inner);
	for copy in copies(&target).filter(|c| holds(c, data)) {
		match std::fs::remove_file(&copy) {
			Ok(()) => info!("{path} is on the calculator now: deleted its copy {}", copy.display()),
			Err(e) => warn!("{}: {e}", copy.display()),
		}
		for dir in copy.ancestors().skip(1).take_while(|d| d.starts_with(recovery)) {
			if std::fs::remove_dir(dir).is_err() {
				break;
			}
		}
	}
}

/// Write `data` to `path`, readable by the user only. A disk that is full leaves an older copy there as it is.
fn save(path: &Path, data: &[u8]) -> io::Result<()> {
	if let Some(dir) = path.parent() {
		DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
	}
	// One name for all: `COPIES` lets one copy at a time through.
	let part = path.with_file_name(".nspire-partial");
	let _ = std::fs::remove_file(&part);
	let written = OpenOptions::new()
		.write(true)
		.create_new(true)
		.mode(0o600)
		.open(&part)
		.and_then(|mut f| {
			f.write_all(data)?;
			f.sync_all()
		})
		.and_then(|()| std::fs::rename(&part, path));
	if written.is_err() {
		let _ = std::fs::remove_file(&part);
	}
	written
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
