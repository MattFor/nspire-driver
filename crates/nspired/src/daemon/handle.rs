//! One owner per calculator: [`DeviceHandle`] holds the open link, serialises every request (FUSE, IPC clients)
//! and lends the raw pipe to the Wine bridge as an exclusive [`Lease`], during which everyone else gets
//! [`Error::Busy`]. A request waits for the one running at most a few seconds (`queue_wait`), then gets
//! [`Error::Busy`]: a slow or hung handheld never holds up a second client for minutes.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use nspire_link::{
	Calculator, Cancel, Device, DeviceInfo, DirEntry, Error, Family, Key, Options, Progress, ReceivedFile, Result,
	Screenshot, Transport, TransportError,
};
use nspire_wine::proto::Interface;

use super::bus::BusTransport;

/// Waits before retrying a reset of our own transport that found interface 0 busy (1.5 s in all).
const BUSY_RETRY: [Duration; 4] = [
	Duration::from_millis(100),
	Duration::from_millis(200),
	Duration::from_millis(400),
	Duration::from_millis(800),
];

/// Shared between a handle's transport and the device manager, readable without the handle's lock.
#[derive(Debug, Default)]
pub struct LinkWatch {
	/// Bumped when a reset starts and again when it ends: odd while one is in progress. The manager ignores
	/// a device briefly missing from the bus while (or because) we reset it.
	resets: AtomicU64,
	/// USB address of the transport.
	address: AtomicU8,
	/// The transport reported the device gone.
	lost: AtomicBool,
}

impl LinkWatch {
	/// The reset counter (odd = a reset is in progress).
	pub fn resets(&self) -> u64 {
		self.resets.load(Ordering::SeqCst)
	}

	/// The transport's current USB address.
	pub fn address(&self) -> u8 {
		self.address.load(Ordering::SeqCst)
	}

	/// Whether the transport has seen the device disappear.
	pub fn lost(&self) -> bool {
		self.lost.load(Ordering::SeqCst)
	}
}

/// The transport inside a handle: a [`BusTransport`] that reports resets and losses to the [`LinkWatch`].
pub struct WatchedTransport {
	inner: Box<dyn BusTransport>,
	watch: Arc<LinkWatch>,
	on_lost: Arc<dyn Fn() + Send + Sync>,
}

impl WatchedTransport {
	/// Wrap an opened transport; `on_lost` runs when it reports the device gone.
	pub fn new(inner: Box<dyn BusTransport>, on_lost: Arc<dyn Fn() + Send + Sync>) -> WatchedTransport {
		let watch = Arc::new(LinkWatch::default());
		watch.address.store(inner.address(), Ordering::SeqCst);
		WatchedTransport { inner, watch, on_lost }
	}

	/// What the manager reads.
	pub fn watch(&self) -> Arc<LinkWatch> {
		Arc::clone(&self.watch)
	}

	/// The interface descriptor for the Wine bridge.
	pub fn interface(&self) -> Interface {
		self.inner.interface()
	}

	fn check<T>(&self, r: std::result::Result<T, TransportError>) -> std::result::Result<T, TransportError> {
		if matches!(r, Err(TransportError::Disconnected)) && !self.watch.lost.swap(true, Ordering::SeqCst) {
			(self.on_lost)();
		}
		r
	}
}

impl Transport for WatchedTransport {
	fn family(&self) -> Family {
		self.inner.family()
	}

	fn write(&mut self, data: &[u8], timeout: Duration) -> std::result::Result<(), TransportError> {
		let r = self.inner.write(data, timeout);
		self.check(r)
	}

	fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::result::Result<usize, TransportError> {
		let r = self.inner.read(buf, timeout);
		self.check(r)
	}

	fn sleep(&mut self, d: Duration) {
		self.inner.sleep(d);
	}

	fn reset(&mut self) -> std::result::Result<(), TransportError> {
		self.watch.resets.fetch_add(1, Ordering::SeqCst);
		let r = self.inner.reset();
		self.watch.address.store(self.inner.address(), Ordering::SeqCst);
		if r.is_ok() {
			self.watch.lost.store(false, Ordering::SeqCst);
		}
		self.watch.resets.fetch_add(1, Ordering::SeqCst);
		self.check(r)
	}
}

/// Reset a transport the handle owns. The reset reopens the device, and the kernel can still hold interface 0 for
/// the handle just closed, so `Busy` is retried for a moment; a program that keeps it still ends in `Busy`.
fn reset_own(t: &mut WatchedTransport, label: &str) -> std::result::Result<(), TransportError> {
	let mut r = t.reset();
	for wait in BUSY_RETRY {
		let Err(TransportError::Busy(e)) = &r else { break };
		debug!("{label}: {e}; retrying the reset in {wait:?}");
		std::thread::sleep(wait);
		r = t.reset();
	}
	r
}

enum Slot {
	Ready(Box<Device<WatchedTransport>>),
	/// The Wine bridge holds the transport; `cancel` cuts its connection.
	Leased {
		cancel: Box<dyn Fn() + Send>,
	},
	Closed,
}

/// Shared ownership of one opened calculator.
pub struct DeviceHandle {
	/// Taken before `slot` by every request, the lease and its end: the running request and its start.
	turns: Turns,
	/// How long a request waits for the turn before it gets `Busy`.
	queue_wait: Duration,
	slot: Mutex<Slot>,
	/// The Wine bridge holds the calculator; readable while a request holds `slot`.
	leased: AtomicBool,
	watch: Arc<LinkWatch>,
	closed: AtomicBool,
	/// A request is running (to tell an unplug during a transfer from one at rest).
	active: AtomicBool,
	/// The last operation started, for messages.
	last_op: Mutex<&'static str>,
	/// An operation that failed because the device went away.
	interrupted: Mutex<Option<&'static str>>,
	/// `install_os` reached 100 %: the calculator is about to reboot.
	expect_reboot: AtomicBool,
	/// Wakes the device manager.
	on_lost: Arc<dyn Fn() + Send + Sync>,
	options: Options,
	label: String,
}

impl std::fmt::Debug for DeviceHandle {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("DeviceHandle").field("label", &self.label).finish()
	}
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
	m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Who uses the link and who waits for it, first come, first served: a program that asks again and again (the
/// mount) never keeps another one out.
#[derive(Default)]
struct Turns {
	queue: Mutex<Queue>,
	moved: Condvar,
}

#[derive(Default)]
struct Queue {
	/// The running request and its start.
	running: Option<(&'static str, Instant)>,
	/// Tickets of the waiting requests, the next one first.
	waiting: VecDeque<u64>,
	tickets: u64,
}

impl Turns {
	/// Wait for the requests that came before: at most `wait`, then the running one and its start (`None` between
	/// two requests). Without `wait`, as long as it takes.
	fn take(
		&self,
		op: &'static str,
		wait: Option<Duration>,
	) -> std::result::Result<Turn<'_>, Option<(&'static str, Instant)>> {
		let deadline = wait.map(|w| Instant::now() + w);
		let mut q = lock(&self.queue);
		let ticket = q.tickets;
		q.tickets += 1;
		q.waiting.push_back(ticket);
		while q.running.is_some() || q.waiting.front() != Some(&ticket) {
			let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
			q = match left {
				Some(l) if l.is_zero() => {
					q.waiting.retain(|&t| t != ticket);
					self.moved.notify_all();
					return Err(q.running);
				}
				Some(l) => self.moved.wait_timeout(q, l).unwrap_or_else(|e| e.into_inner()).0,
				None => self.moved.wait(q).unwrap_or_else(|e| e.into_inner()),
			};
		}
		q.waiting.pop_front();
		q.running = Some((op, Instant::now()));
		Ok(Turn(self))
	}
}

/// The right to use the link, held for one request; frees it on drop.
struct Turn<'a>(&'a Turns);

impl Drop for Turn<'_> {
	fn drop(&mut self) {
		lock(&self.0.queue).running = None;
		self.0.moved.notify_all();
	}
}

impl DeviceHandle {
	/// Own `device`; `label` names it in log lines and errors; `options` are used to reconnect after a lease; a
	/// request waits at most `queue_wait` for the one running before it gets [`Error::Busy`].
	pub fn new(
		device: Device<WatchedTransport>,
		options: Options,
		label: String,
		queue_wait: Duration,
	) -> Arc<DeviceHandle> {
		Arc::new(DeviceHandle {
			turns: Turns::default(),
			queue_wait,
			watch: device.transport().watch(),
			on_lost: Arc::clone(&device.transport().on_lost),
			slot: Mutex::new(Slot::Ready(Box::new(device))),
			leased: AtomicBool::new(false),
			closed: AtomicBool::new(false),
			active: AtomicBool::new(false),
			last_op: Mutex::new(""),
			interrupted: Mutex::new(None),
			expect_reboot: AtomicBool::new(false),
			options,
			label,
		})
	}

	/// Reset and address tracking.
	pub fn link(&self) -> &LinkWatch {
		&self.watch
	}

	/// Whether a request is running right now, and the last one started.
	pub fn activity(&self) -> (bool, &'static str) {
		(self.active.load(Ordering::SeqCst), *lock(&self.last_op))
	}

	/// The request that was running when the device went away (failed with `Disconnected`, or is still running).
	pub fn interrupted(&self) -> Option<&'static str> {
		let (active, op) = self.activity();
		(*lock(&self.interrupted)).or(active.then_some(op))
	}

	/// Whether an OS installation finished and the calculator is rebooting.
	pub fn expects_reboot(&self) -> bool {
		self.expect_reboot.load(Ordering::SeqCst)
	}

	/// Whether the Wine bridge holds the calculator. Answers at once, also while a request runs.
	pub fn is_leased(&self) -> bool {
		self.leased.load(Ordering::SeqCst)
	}

	/// Wait for the requests that came before to end: at most `wait`, then [`Error::Busy`] naming the running one;
	/// `None` waits as long as it takes (only for the end of a lease, which must not fail).
	fn turn(&self, op: &'static str, wait: Option<Duration>) -> Result<Turn<'_>> {
		self.turns.take(op, wait).map_err(|running| {
			let which = running.map_or(String::new(), |(op, since)| {
				format!(" ({op}, {} s so far)", since.elapsed().as_secs())
			});
			Error::Busy(format!(
				"{} is handling another request{which}; try again when it ends",
				self.label
			))
		})
	}

	/// Close for good: later requests fail with `Disconnected`, a lease is cut, and the USB handle is released as
	/// soon as a running request returns (without waiting for it here).
	pub fn close(self: &Arc<Self>) {
		if self.closed.swap(true, Ordering::SeqCst) {
			return;
		}
		let release = |slot: &mut Slot| {
			if let Slot::Leased { cancel } = std::mem::replace(slot, Slot::Closed) {
				self.leased.store(false, Ordering::SeqCst);
				cancel();
			}
		};
		match self.slot.try_lock() {
			Ok(mut g) => release(&mut g),
			Err(std::sync::TryLockError::Poisoned(p)) => release(&mut p.into_inner()),
			Err(std::sync::TryLockError::WouldBlock) => {
				let me = Arc::clone(self);
				let spawned = std::thread::Builder::new().name("close-device".into()).spawn(move || {
					if let Slot::Leased { cancel } = std::mem::replace(&mut *lock(&me.slot), Slot::Closed) {
						me.leased.store(false, Ordering::SeqCst);
						cancel();
					}
				});
				if let Err(e) = spawned {
					warn!("{}: cannot release the device in the background: {e}", self.label);
				}
			}
		}
	}

	/// Run one request with exclusive use of the link, after the running one: [`Error::Busy`] when that does not
	/// end within the queue wait.
	pub fn with<R>(&self, op: &'static str, f: impl FnOnce(&mut Device<WatchedTransport>) -> Result<R>) -> Result<R> {
		if self.closed.load(Ordering::SeqCst) {
			return Err(Error::Transport(TransportError::Disconnected));
		}
		let _turn = self.turn(op, Some(self.queue_wait))?;
		let mut g = lock(&self.slot);
		match &mut *g {
			_ if self.closed.load(Ordering::SeqCst) => Err(Error::Transport(TransportError::Disconnected)),
			Slot::Ready(dev) => {
				*lock(&self.last_op) = op;
				self.active.store(true, Ordering::SeqCst);
				let r = f(dev);
				self.active.store(false, Ordering::SeqCst);
				if matches!(r, Err(Error::Transport(TransportError::Disconnected))) {
					*lock(&self.interrupted) = Some(op);
				}
				r
			}
			Slot::Leased { .. } => Err(Error::Busy(format!(
				"{} is in use by TI's software through the Wine bridge",
				self.label
			))),
			Slot::Closed => Err(Error::Transport(TransportError::Disconnected)),
		}
	}

	/// Whether the handle was closed for good.
	pub fn is_closed(&self) -> bool {
		self.closed.load(Ordering::SeqCst)
	}

	/// The document that the handheld sends, if it starts one within `wait`; `None` also while a request or the Wine
	/// bridge has the link. No client asked for this, so it never counts as an interrupted request.
	pub fn receive(&self, wait: Duration) -> Result<Option<ReceivedFile>> {
		let Ok(_turn) = self.turn("receive a document", Some(Duration::ZERO)) else {
			return Ok(None);
		};
		match &mut *lock(&self.slot) {
			Slot::Ready(dev) if !self.is_closed() => {
				// A device opened again after a lease starts with the service off.
				dev.accept_files(true);
				dev.receive_file(wait)
			}
			_ => Ok(None),
		}
	}

	/// Take the raw pipe for the Wine bridge: waits for a running request (as long as [`DeviceHandle::with`]
	/// does), ends our session (USB reset, so the handheld starts a fresh handshake with TI's stack) and hands the
	/// transport over. `cancel` must make the bridge give it back (it is called when the device is closed). A
	/// second lease fails with `Busy`.
	pub fn lease(self: &Arc<Self>, cancel: Box<dyn Fn() + Send>) -> Result<Lease> {
		let _turn = self.turn("lease", Some(self.queue_wait))?;
		let mut g = lock(&self.slot);
		if self.closed.load(Ordering::SeqCst) {
			return Err(Error::Transport(TransportError::Disconnected));
		}
		match std::mem::replace(&mut *g, Slot::Leased { cancel }) {
			Slot::Ready(dev) => {
				self.leased.store(true, Ordering::SeqCst);
				let mut t = dev.into_transport();
				if let Err(e) = reset_own(&mut t, &self.label) {
					warn!("{}: could not hand the calculator to the Wine bridge: {e}", self.label);
					*g = Slot::Closed;
					self.leased.store(false, Ordering::SeqCst);
					self.lost();
					return Err(e.into());
				}
				info!("{}: leased to the Wine bridge", self.label);
				Ok(Lease {
					handle: Arc::clone(self),
					transport: Some(t),
				})
			}
			old @ Slot::Leased { .. } => {
				*g = old;
				Err(Error::Busy(format!(
					"{} is already in use by the Wine bridge",
					self.label
				)))
			}
			Slot::Closed => {
				*g = Slot::Closed;
				Err(Error::Transport(TransportError::Disconnected))
			}
		}
	}

	fn end_lease(&self, mut t: WatchedTransport) {
		// Requests meanwhile get `Busy` at once from the leased slot, so this wait is short.
		let _turn = self.turn("end_lease", None);
		let mut g = lock(&self.slot);
		self.leased.store(false, Ordering::SeqCst);
		if self.closed.load(Ordering::SeqCst) || t.watch.lost() {
			*g = Slot::Closed;
			return;
		}
		let back = reset_own(&mut t, &self.label)
			.map_err(Error::from)
			.and_then(|()| Device::connect_with(t, self.options.clone()));
		match back {
			Ok(dev) => {
				info!("{}: lease ended; link restored", self.label);
				*g = Slot::Ready(Box::new(dev));
			}
			Err(e) => {
				warn!("{}: could not reconnect after the lease: {e}", self.label);
				*g = Slot::Closed;
				self.lost();
			}
		}
	}

	/// The link is unusable: have the manager tear the device down and open it again.
	fn lost(&self) {
		self.watch.lost.store(true, Ordering::SeqCst);
		(self.on_lost)();
	}
}

/// The Wine bridge's exclusive hold on a calculator's raw pipe; gives it back (and reconnects) on drop.
pub struct Lease {
	handle: Arc<DeviceHandle>,
	transport: Option<WatchedTransport>,
}

impl Lease {
	/// The raw pipe.
	pub fn transport(&mut self) -> Option<&mut WatchedTransport> {
		self.transport.as_mut()
	}
}

impl Drop for Lease {
	fn drop(&mut self) {
		if let Some(t) = self.transport.take() {
			debug!("{}: returning the lease", self.handle.label);
			self.handle.end_lease(t);
		}
	}
}

/// Device information with the calculator-controlled strings made safe to show ([`crate::clean_text`]).
pub fn clean_info(mut i: DeviceInfo) -> DeviceInfo {
	for s in [
		&mut i.name,
		&mut i.id,
		&mut i.model,
		&mut i.os_extension,
		&mut i.file_extension,
	] {
		*s = crate::clean_text(s);
	}
	i
}

/// [`Calculator`] over a [`DeviceHandle`]: what the FUSE filesystem and the IPC server use.
#[derive(Clone)]
pub struct HandleCalc(pub Arc<DeviceHandle>, Option<Cancel>);

impl std::fmt::Debug for HandleCalc {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_tuple("HandleCalc").field(&self.0).finish()
	}
}

impl HandleCalc {
	/// Requests on `handle`, without a cancel check.
	pub fn new(handle: Arc<DeviceHandle>) -> HandleCalc {
		HandleCalc(handle, None)
	}

	/// One request with this caller's cancel check on the link.
	fn run<R>(&self, op: &'static str, f: impl FnOnce(&mut Device<WatchedTransport>) -> Result<R>) -> Result<R> {
		self.0.with(op, |d| {
			d.set_cancel(self.1.clone());
			let r = f(d);
			d.set_cancel(None);
			r
		})
	}
}

impl Calculator for HandleCalc {
	fn info(&mut self) -> Result<DeviceInfo> {
		self.run("info", |d| d.info()).map(clean_info)
	}

	fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>> {
		self.run("list_dir", |d| d.list_dir(path))
	}

	fn stat(&mut self, path: &str) -> Result<DirEntry> {
		self.run("stat", |d| d.stat(path))
	}

	fn read_file(&mut self, path: &str, progress: &mut dyn FnMut(Progress)) -> Result<Vec<u8>> {
		self.run("read_file", |d| d.read_file(path, progress))
	}

	fn write_file(&mut self, path: &str, data: &[u8], progress: &mut dyn FnMut(Progress)) -> Result<()> {
		self.run("write_file", |d| d.write_file(path, data, progress))
	}

	fn delete_file(&mut self, path: &str) -> Result<()> {
		self.run("delete_file", |d| d.delete_file(path))
	}

	fn create_dir(&mut self, path: &str) -> Result<()> {
		self.run("create_dir", |d| d.create_dir(path))
	}

	fn delete_dir(&mut self, path: &str) -> Result<()> {
		self.run("delete_dir", |d| d.delete_dir(path))
	}

	fn rename(&mut self, from: &str, to: &str) -> Result<()> {
		self.run("rename", |d| d.rename(from, to))
	}

	fn copy_file(&mut self, from: &str, to: &str, overwrite: bool) -> Result<()> {
		self.run("copy_file", |d| d.copy_file(from, to, overwrite))
	}

	fn screenshot(&mut self) -> Result<Screenshot> {
		self.run("screenshot", |d| d.screenshot())
	}

	fn send_key(&mut self, key: Key) -> Result<()> {
		self.run("send_key", |d| d.send_key(key))
	}

	fn install_os(&mut self, image: &[u8], progress: &mut dyn FnMut(Progress)) -> Result<()> {
		self.run("install_os", |d| {
			d.install_os(image, &mut |p| {
				// From 100 % on the calculator may leave the bus, while the link still reads its last frames.
				if p.done == p.total {
					self.0.expect_reboot.store(true, Ordering::SeqCst);
				}
				progress(p);
			})
		})
	}

	fn set_cancel(&mut self, cancel: Option<Cancel>) {
		self.1 = cancel;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn requests_get_the_link_in_the_order_they_came() {
		let turns = Turns::default();
		let served = Mutex::new(Vec::new());
		let first = turns.take("first", None);
		std::thread::scope(|s| {
			for n in 0..8 {
				let (turns, served) = (&turns, &served);
				s.spawn(move || {
					// The third one gives up; those behind it keep their order.
					let wait = (n == 2).then_some(Duration::from_millis(1));
					if let Ok(_turn) = turns.take("next", wait) {
						lock(served).push(n);
					}
				});
				while lock(&turns.queue).tickets < n + 2 {
					std::thread::yield_now();
				}
			}
			while lock(&turns.queue).waiting.len() > 7 {
				std::thread::yield_now();
			}
			drop(first);
		});
		assert_eq!(*lock(&served), [0, 1, 3, 4, 5, 6, 7]);
		assert!(turns.take("last", Some(Duration::ZERO)).is_ok());
	}
}
