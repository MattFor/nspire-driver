//! One owner per calculator: [`DeviceHandle`] holds the open link, serialises every request (FUSE, IPC clients)
//! and lends the raw pipe to the Wine bridge as an exclusive [`Lease`], during which everyone else gets
//! [`Error::Busy`].

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use log::{debug, info, warn};
use nspire_link::{
	Calculator, Device, DeviceInfo, DirEntry, Error, Family, Key, Options, Progress, Result, Screenshot, Transport,
	TransportError,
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
	slot: Mutex<Slot>,
	watch: Arc<LinkWatch>,
	closed: AtomicBool,
	/// A request is running (to tell an unplug during a transfer from one at rest).
	active: AtomicBool,
	/// The last operation started, for messages.
	last_op: Mutex<&'static str>,
	/// An operation that failed because the device went away.
	interrupted: Mutex<Option<&'static str>>,
	/// `install_os` succeeded: the calculator is about to reboot.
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

impl DeviceHandle {
	/// Own `device`; `label` names it in log lines and errors; `options` are used to reconnect after a lease.
	pub fn new(device: Device<WatchedTransport>, options: Options, label: String) -> Arc<DeviceHandle> {
		Arc::new(DeviceHandle {
			watch: device.transport().watch(),
			on_lost: Arc::clone(&device.transport().on_lost),
			slot: Mutex::new(Slot::Ready(Box::new(device))),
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

	/// Whether the Wine bridge holds the calculator.
	pub fn is_leased(&self) -> bool {
		matches!(*lock(&self.slot), Slot::Leased { .. })
	}

	/// Close for good: later requests fail with `Disconnected`, a lease is cut, and the USB handle is released as
	/// soon as a running request returns (without waiting for it here).
	pub fn close(self: &Arc<Self>) {
		if self.closed.swap(true, Ordering::SeqCst) {
			return;
		}
		let release = |slot: &mut Slot| {
			if let Slot::Leased { cancel } = std::mem::replace(slot, Slot::Closed) {
				cancel();
			}
		};
		match self.slot.try_lock() {
			Ok(mut g) => release(&mut g),
			Err(std::sync::TryLockError::Poisoned(p)) => release(&mut p.into_inner()),
			Err(std::sync::TryLockError::WouldBlock) => {
				let me = Arc::clone(self);
				let spawned = std::thread::Builder::new()
					.name("close-device".into())
					.spawn(move || release(&mut lock(&me.slot)));
				if let Err(e) = spawned {
					warn!("{}: cannot release the device in the background: {e}", self.label);
				}
			}
		}
	}

	/// Run one request with exclusive use of the link.
	pub fn with<R>(&self, op: &'static str, f: impl FnOnce(&mut Device<WatchedTransport>) -> Result<R>) -> Result<R> {
		if self.closed.load(Ordering::SeqCst) {
			return Err(Error::Transport(TransportError::Disconnected));
		}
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

	/// Take the raw pipe for the Wine bridge: waits for a running request, ends our session (USB reset, so the
	/// handheld starts a fresh handshake with TI's stack) and hands the transport over. `cancel` must make the
	/// bridge give it back (it is called when the device is closed). A second lease fails with `Busy`.
	pub fn lease(self: &Arc<Self>, cancel: Box<dyn Fn() + Send>) -> Result<Lease> {
		let mut g = lock(&self.slot);
		if self.closed.load(Ordering::SeqCst) {
			return Err(Error::Transport(TransportError::Disconnected));
		}
		match std::mem::replace(&mut *g, Slot::Leased { cancel }) {
			Slot::Ready(dev) => {
				let mut t = dev.into_transport();
				if let Err(e) = reset_own(&mut t, &self.label) {
					warn!("{}: could not hand the calculator to the Wine bridge: {e}", self.label);
					*g = Slot::Closed;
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
		let mut g = lock(&self.slot);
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
#[derive(Clone, Debug)]
pub struct HandleCalc(pub Arc<DeviceHandle>);

impl Calculator for HandleCalc {
	fn info(&mut self) -> Result<DeviceInfo> {
		self.0.with("info", |d| d.info()).map(clean_info)
	}

	fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>> {
		self.0.with("list_dir", |d| d.list_dir(path))
	}

	fn stat(&mut self, path: &str) -> Result<DirEntry> {
		self.0.with("stat", |d| d.stat(path))
	}

	fn read_file(&mut self, path: &str, progress: &mut dyn FnMut(Progress)) -> Result<Vec<u8>> {
		self.0.with("read_file", |d| d.read_file(path, progress))
	}

	fn write_file(&mut self, path: &str, data: &[u8], progress: &mut dyn FnMut(Progress)) -> Result<()> {
		self.0.with("write_file", |d| d.write_file(path, data, progress))
	}

	fn delete_file(&mut self, path: &str) -> Result<()> {
		self.0.with("delete_file", |d| d.delete_file(path))
	}

	fn create_dir(&mut self, path: &str) -> Result<()> {
		self.0.with("create_dir", |d| d.create_dir(path))
	}

	fn delete_dir(&mut self, path: &str) -> Result<()> {
		self.0.with("delete_dir", |d| d.delete_dir(path))
	}

	fn rename(&mut self, from: &str, to: &str) -> Result<()> {
		self.0.with("rename", |d| d.rename(from, to))
	}

	fn copy_file(&mut self, from: &str, to: &str, overwrite: bool) -> Result<()> {
		self.0.with("copy_file", |d| d.copy_file(from, to, overwrite))
	}

	fn screenshot(&mut self) -> Result<Screenshot> {
		self.0.with("screenshot", |d| d.screenshot())
	}

	fn send_key(&mut self, key: Key) -> Result<()> {
		self.0.with("send_key", |d| d.send_key(key))
	}

	fn install_os(&mut self, image: &[u8], progress: &mut dyn FnMut(Progress)) -> Result<()> {
		let r = self.0.with("install_os", |d| d.install_os(image, progress));
		if r.is_ok() {
			self.0.expect_reboot.store(true, Ordering::SeqCst);
		}
		r
	}
}
