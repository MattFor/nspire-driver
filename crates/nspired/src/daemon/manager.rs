//! The device table and the thread that keeps it in step with the bus: opening arrivals, tearing down removals,
//! retrying inaccessible devices, recognising a calculator that comes back after a reboot, mounting and
//! notifying.
//!
//! Hotplug events only wake the manager; every decision comes from comparing a fresh bus listing with the
//! table, so a missed or duplicated event cannot leave it wrong, and a periodic tick catches anything a missing
//! event would. A device that briefly leaves the bus because the daemon itself reset it is recognised by its
//! transport's reset counter and kept.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use nspire_link::{Calculator, Device, DeviceInfo, Error, Options, ReceivedFile, Result, TransportError};

use super::bus::{Bus, BusDevice};
use super::handle::{DeviceHandle, HandleCalc, WatchedTransport, clean_info};
use super::mount::{self, MountDirs, Mounted, Mounter, SharedCalculator};
use super::notify::{Notification, Notifier, Urgency};
use crate::proto::{self, DeviceEvent, DeviceState, DeviceSummary, version_string};
use crate::select::{Selector, select, state_error};

/// How long a calculator that left is remembered, to recognise it coming back after a reboot (OS installs take
/// about 25 s, a crash restart less).
const REMEMBER: Duration = Duration::from_secs(120);
/// Retry interval for a device without permission or held by another program.
const RETRY: Duration = Duration::from_secs(3);
/// Longest wait between retries of a device that fails to open for other reasons.
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Open failures (other than permission/busy) before the user is told.
const NOTIFY_AFTER_FAILURES: u32 = 3;
/// Opens with a USB port reset after which nspired stops trying until the calculator is unplugged.
const OPEN_TRIES: u32 = 5;
/// Arrivals within [`FLAP_WINDOW`] that count as an unstable connection.
const FLAP_ARRIVALS: usize = 4;
const FLAP_WINDOW: Duration = Duration::from_secs(30);

pub(crate) enum Msg {
	/// Something may have changed on the bus.
	Changed,
	/// An open attempt finished.
	Opened {
		port: String,
		attempt: u64,
		result: Box<Result<(Device<WatchedTransport>, DeviceInfo)>>,
	},
	Shutdown,
}

struct MountSlot {
	name: String,
	dir: PathBuf,
	guard: Option<Box<dyn Mounted>>,
}

struct Entry {
	dev: BusDevice,
	state: DeviceState,
	message: Option<String>,
	info: Option<DeviceInfo>,
	handle: Option<Arc<DeviceHandle>>,
	mount: Option<MountSlot>,
	attempt: u64,
	opening: bool,
	retry_at: Option<Instant>,
	/// The current problem has been notified (once per arrival).
	notified: bool,
}

impl Entry {
	fn summary(&self) -> DeviceSummary {
		let leased = self.handle.as_ref().is_some_and(|h| h.is_leased());
		DeviceSummary {
			id: self.info.as_ref().map(|i| i.id.clone()),
			port: self.dev.port.clone(),
			name: self
				.info
				.as_ref()
				.map_or_else(|| self.dev.product.clone(), |i| i.name.clone()),
			model: self.info.as_ref().map(|i| i.model.clone()),
			os_version: self.info.as_ref().map(|i| version_string(i.os_version)),
			state: if leased && self.state == DeviceState::Ready {
				DeviceState::Leased
			} else {
				self.state
			},
			message: self.message.clone(),
			mount: self.mount.as_ref().filter(|m| m.guard.is_some()).map(|m| m.dir.clone()),
			product_id: self.dev.product_id,
		}
	}
}

/// A calculator that left recently.
struct Recent {
	id: String,
	folder: Option<String>,
	left: Instant,
	/// The request that was running when it left.
	during: Option<&'static str>,
	/// It left because an OS installation finished.
	reboot: bool,
}

/// Receives every device event; `None` once, when the daemon stops. Dropped when it returns `false`. Called with
/// the table locked: must not block.
pub(crate) type Watcher = Box<dyn FnMut(Option<&DeviceEvent>) -> bool + Send>;

#[derive(Default)]
pub(crate) struct Table {
	entries: BTreeMap<String, Entry>,
	recent: Vec<Recent>,
	watchers: Vec<(u64, Watcher)>,
	next_watcher: u64,
	arrivals: HashMap<String, VecDeque<Instant>>,
	quiet_until: HashMap<String, Instant>,
	/// Opens per port that reset its USB port since the last success. Kept when the calculator leaves during an
	/// open (the reset may make it re-enumerate), cleared when it leaves otherwise.
	resets: HashMap<String, u32>,
	next_attempt: u64,
	stopping: bool,
}

impl Table {
	fn summaries(&self) -> Vec<DeviceSummary> {
		self.entries.values().map(Entry::summary).collect()
	}

	fn emit(&mut self, ev: &DeviceEvent) {
		self.watchers.retain_mut(|(_, w)| w(Some(ev)));
	}
}

/// Everything the manager, the IPC server and the Wine bridge share.
pub(crate) struct Shared {
	table: Mutex<Table>,
	changed: Condvar,
	tx: Mutex<Sender<Msg>>,
	bus: Arc<dyn Bus>,
	mounter: Option<Arc<dyn Mounter>>,
	dirs: Mutex<Option<MountDirs>>,
	notifier: Arc<dyn Notifier>,
	receive_dir: Option<PathBuf>,
	options: Options,
	queue_wait: Duration,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
	m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `68.3 MB`.
pub(crate) fn human(bytes: u64) -> String {
	const UNITS: [&str; 4] = ["bytes", "kB", "MB", "GB"];
	let mut v = bytes as f64;
	let mut u = 0;
	while v >= 1000.0 && u + 1 < UNITS.len() {
		v /= 1000.0;
		u += 1;
	}
	if u == 0 {
		format!("{bytes} bytes")
	} else {
		format!("{v:.1} {}", UNITS[u])
	}
}

impl Shared {
	pub(crate) fn new(
		tx: Sender<Msg>,
		bus: Arc<dyn Bus>,
		mounter: Option<(MountDirs, Arc<dyn Mounter>)>,
		notifier: Arc<dyn Notifier>,
		receive_dir: Option<PathBuf>,
		options: Options,
		queue_wait: Duration,
	) -> Shared {
		let (dirs, mounter) = match mounter {
			Some((dirs, m)) => (Some(dirs), Some(m)),
			None => (None, None),
		};
		Shared {
			table: Mutex::default(),
			changed: Condvar::new(),
			tx: Mutex::new(tx),
			bus,
			mounter,
			dirs: Mutex::new(dirs),
			notifier,
			receive_dir,
			options,
			queue_wait,
		}
	}

	pub(crate) fn wake(&self) {
		let _ = lock(&self.tx).send(Msg::Changed);
	}

	pub(crate) fn stop(&self) {
		let _ = lock(&self.tx).send(Msg::Shutdown);
	}

	pub(crate) fn summaries(&self) -> Vec<DeviceSummary> {
		lock(&self.table).summaries()
	}

	/// Add a watcher; it first gets an `Added` event for every known calculator. It is dropped when it returns
	/// `false` or by [`Shared::unsubscribe`] with the returned key (`None`: dropped already).
	pub(crate) fn subscribe(&self, mut w: Watcher) -> Option<u64> {
		let mut t = lock(&self.table);
		if t.stopping {
			w(None);
			return None;
		}
		if !t.summaries().into_iter().all(|d| w(Some(&DeviceEvent::Added(d)))) {
			return None;
		}
		t.next_watcher += 1;
		let key = t.next_watcher;
		t.watchers.push((key, w));
		Some(key)
	}

	/// Remove a watcher (its connection ended).
	pub(crate) fn unsubscribe(&self, key: u64) {
		lock(&self.table).watchers.retain(|(k, _)| *k != key);
	}

	/// How many watchers are subscribed.
	pub(crate) fn watcher_count(&self) -> usize {
		lock(&self.table).watchers.len()
	}

	/// Tell watchers that a calculator's state changed outside the manager (a lease began or ended).
	pub(crate) fn touch(&self, port: &str) {
		let mut t = lock(&self.table);
		if let Some(s) = t.entries.get(port).map(Entry::summary) {
			t.emit(&DeviceEvent::Changed(s));
		}
		self.changed.notify_all();
	}

	/// Block until `done` holds for the device list or `timeout` passes; returns whether it held.
	pub(crate) fn wait_until(&self, timeout: Duration, done: impl Fn(&[DeviceSummary]) -> bool) -> bool {
		let deadline = Instant::now() + timeout;
		let mut t = lock(&self.table);
		loop {
			if done(&t.summaries()) {
				return true;
			}
			let left = deadline.saturating_duration_since(Instant::now());
			if left.is_zero() {
				return false;
			}
			t = self.changed.wait_timeout(t, left).unwrap_or_else(|e| e.into_inner()).0;
		}
	}

	/// The calculator a request means, waiting up to `wait` for one that is still being opened.
	pub(crate) fn resolve(&self, selector: &Selector, wait: Duration) -> Result<(DeviceSummary, Arc<DeviceHandle>)> {
		let deadline = Instant::now() + wait;
		let mut t = lock(&self.table);
		loop {
			let all = t.summaries();
			let d = select(&all, selector)?.clone();
			if let Some(e) = state_error(&d) {
				return Err(e.into());
			}
			if let Some(h) = t.entries.get(&d.port).and_then(|e| e.handle.clone()) {
				return Ok((d, h));
			}
			let left = deadline.saturating_duration_since(Instant::now());
			if left.is_zero() {
				return Err(Error::Transport(TransportError::Io(format!(
					"{} is still connecting; try again in a moment",
					proto::describe(&d)
				))));
			}
			t = self.changed.wait_timeout(t, left).unwrap_or_else(|e| e.into_inner()).0;
		}
	}

	/// The calculator to lend to the Wine bridge: the first ready one.
	pub(crate) fn bridge_candidate(&self) -> Option<(String, Arc<DeviceHandle>)> {
		let t = lock(&self.table);
		t.entries
			.values()
			.find(|e| e.state == DeviceState::Ready)
			.and_then(|e| Some((e.dev.port.clone(), e.handle.clone()?)))
	}

	fn notify(&self, t: &Table, port: &str, n: Notification) {
		let quiet = t.quiet_until.get(port).is_some_and(|&q| Instant::now() < q);
		if t.stopping || (quiet && n.urgency == Urgency::Normal) {
			debug!("not notifying ({port} is unstable or stopping): {}", n.summary);
			return;
		}
		self.notifier.notify(n);
	}
}

/// The manager thread.
pub(crate) fn run(shared: &Arc<Shared>, rx: &Receiver<Msg>, tick: Duration) {
	if let Some(d) = lock(&shared.dirs).as_ref() {
		d.clean_stale();
	}
	loop {
		match rx.recv_timeout(tick) {
			Ok(Msg::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
			Ok(Msg::Opened { port, attempt, result }) => opened(shared, &port, attempt, *result),
			Ok(Msg::Changed) | Err(RecvTimeoutError::Timeout) => {}
		}
		// Coalesce a burst of wake-ups into one reconcile, but never drop an open result.
		let mut stop = false;
		while let Ok(m) = rx.try_recv() {
			match m {
				Msg::Shutdown => stop = true,
				Msg::Opened { port, attempt, result } => opened(shared, &port, attempt, *result),
				Msg::Changed => {}
			}
		}
		if stop {
			break;
		}
		reconcile(shared);
	}
	shutdown(shared);
}

fn shutdown(shared: &Arc<Shared>) {
	let entries = {
		let mut t = lock(&shared.table);
		t.stopping = true;
		for (_, mut w) in std::mem::take(&mut t.watchers) {
			w(None);
		}
		std::mem::take(&mut t.entries)
	};
	for (_, e) in entries {
		teardown(shared, e);
	}
	shared.changed.notify_all();
	info!("all calculators released");
}

fn teardown(shared: &Shared, e: Entry) {
	if let Some(h) = &e.handle {
		h.close();
	}
	if let Some(m) = e.mount {
		unmount(shared, m);
	}
}

fn unmount(shared: &Shared, m: MountSlot) {
	if let Some(g) = m.guard {
		match g.unmount() {
			Ok(()) => info!("unmounted {}", m.dir.display()),
			Err(err) => warn!("unmounting {}: {err}", m.dir.display()),
		}
	}
	if let Some(d) = lock(&shared.dirs).as_mut() {
		d.release(&m.dir);
	}
}

fn reconcile(shared: &Arc<Shared>) {
	// Reset counters before listing: a device absent from the listing is ours mid-reset if a reset was running
	// when the listing was taken or happened since.
	let resets_before: HashMap<String, u64> = lock(&shared.table)
		.entries
		.iter()
		.filter_map(|(p, e)| Some((p.clone(), e.handle.as_ref()?.link().resets())))
		.collect();
	let listing: Vec<BusDevice> = match shared.bus.devices() {
		Ok(l) => l
			.into_iter()
			.map(|d| BusDevice {
				product: crate::clean_text(&d.product),
				..d
			})
			.collect(),
		Err(e) => return warn!("cannot list USB devices: {e}"),
	};
	let mut gone = Vec::new();
	let mut t = lock(&shared.table);
	if t.stopping {
		return;
	}
	let now = Instant::now();
	t.recent.retain(|r| now.duration_since(r.left) < REMEMBER);
	let ports: Vec<String> = t.entries.keys().cloned().collect();
	for port in ports {
		let Some(e) = t.entries.get_mut(&port) else { continue };
		let present = listing.iter().find(|d| d.port == port);
		let resetting = e.handle.as_ref().is_some_and(|h| {
			let r = h.link().resets();
			r % 2 == 1 || resets_before.get(&port) != Some(&r)
		});
		let stale = e.handle.as_ref().is_some_and(|h| {
			present.is_some_and(|d| d.address != h.link().address()) || (h.link().lost() && present.is_some())
		});
		match present {
			_ if resetting => {}
			None => gone.push((port.clone(), false)),
			Some(_) if stale => gone.push((port.clone(), true)),
			Some(d) => {
				if e.handle.is_none() {
					e.dev = d.clone();
				}
				if let Some(m) = e
					.mount
					.as_mut()
					.filter(|m| m.guard.as_ref().is_some_and(|g| !g.is_mounted()))
				{
					info!(
						"{} was unmounted from outside (eject); not remounting until replugged",
						m.dir.display()
					);
					m.guard = None;
					let dir = m.dir.clone();
					if let Some(d) = lock(&shared.dirs).as_mut() {
						d.release(&dir);
					}
					let s = e.summary();
					t.emit(&DeviceEvent::Changed(s));
				}
			}
		}
	}
	// Released before the entry goes, so "removed" means unmounted and closed.
	for (port, reenumerated) in gone {
		let Some(e) = t.entries.get_mut(&port) else { continue };
		let (handle, mount) = (e.handle.clone(), e.mount.take());
		let folder = mount.as_ref().map(|m| m.name.clone());
		drop(t);
		if let Some(h) = &handle {
			h.close();
		}
		if let Some(m) = mount {
			unmount(shared, m);
		}
		t = lock(&shared.table);
		let Some(e) = t.entries.remove(&port) else { continue };
		if !e.opening {
			t.resets.remove(&port);
		}
		t.emit(&DeviceEvent::Removed(e.summary()));
		left(shared, &mut t, &e, folder, reenumerated);
	}
	for d in &listing {
		if !t.entries.contains_key(&d.port) {
			arrive(shared, &mut t, d.clone());
		}
	}
	let due: Vec<String> = t
		.entries
		.iter()
		.filter(|(_, e)| !e.opening && e.handle.is_none() && e.retry_at.is_some_and(|r| r <= now))
		.map(|(p, _)| p.clone())
		.collect();
	for port in due {
		start_open(shared, &mut t, &port);
	}
	shared.changed.notify_all();
}

/// A calculator left: remember it and tell the user how.
fn left(shared: &Shared, t: &mut Table, e: &Entry, folder: Option<String>, reenumerated: bool) {
	let Some(info) = &e.info else {
		debug!("{} left before it was opened", e.dev.port);
		return;
	};
	let during = e.handle.as_ref().and_then(|h| h.interrupted());
	let reboot = e.handle.as_ref().is_some_and(|h| h.expects_reboot());
	info!(
		"{} ({}) left{}",
		info.name,
		e.dev.port,
		if reenumerated {
			" and came back with a new address"
		} else {
			""
		}
	);
	t.recent.retain(|r| r.id != info.id);
	t.recent.push(Recent {
		id: info.id.clone(),
		folder,
		left: Instant::now(),
		during,
		reboot,
	});
	let n = if reboot {
		Notification {
			key: info.id.clone(),
			summary: format!("{} is restarting", info.name),
			body: "The new operating system is being installed; the calculator reconnects by itself.".into(),
			urgency: Urgency::Normal,
			open: None,
			category: "device.removed",
		}
	} else if let Some(op) = during {
		Notification {
			key: info.id.clone(),
			summary: format!("{} disconnected during {}", info.name, op.replace('_', " ")),
			body: "The operation did not finish. If the cable was not pulled, the calculator may have crashed and \
			       restarted; it reconnects by itself."
				.into(),
			urgency: Urgency::Critical,
			open: None,
			category: "device.error",
		}
	} else {
		Notification {
			key: info.id.clone(),
			summary: format!("{} disconnected", info.name),
			body: String::new(),
			urgency: Urgency::Normal,
			open: None,
			category: "device.removed",
		}
	};
	shared.notify(t, &e.dev.port, n);
}

fn arrive(shared: &Arc<Shared>, t: &mut Table, dev: BusDevice) {
	info!("found {} at {} (address {})", dev.product, dev.port, dev.address);
	let now = Instant::now();
	let arrivals = t.arrivals.entry(dev.port.clone()).or_default();
	arrivals.retain(|a| now.duration_since(*a) < FLAP_WINDOW);
	arrivals.push_back(now);
	let flapping = arrivals.len() >= FLAP_ARRIVALS;
	if flapping && t.quiet_until.get(&dev.port).is_none_or(|&q| now >= q) {
		let n = Notification {
			key: dev.port.clone(),
			summary: "Unstable calculator connection".into(),
			body: format!(
				"The calculator at {} connected {} times in {} seconds. Check the cable and the USB port.",
				dev.port,
				arrivals.len(),
				FLAP_WINDOW.as_secs()
			),
			urgency: Urgency::Critical,
			open: None,
			category: "device.error",
		};
		t.quiet_until.insert(dev.port.clone(), now + FLAP_WINDOW);
		shared.notify(t, &dev.port, n);
	} else if flapping {
		t.quiet_until.insert(dev.port.clone(), now + FLAP_WINDOW);
	}
	let port = dev.port.clone();
	let e = Entry {
		dev,
		state: DeviceState::Opening,
		message: None,
		info: None,
		handle: None,
		mount: None,
		attempt: 0,
		opening: false,
		retry_at: None,
		notified: false,
	};
	t.emit(&DeviceEvent::Added(e.summary()));
	t.entries.insert(port.clone(), e);
	start_open(shared, t, &port);
}

fn start_open(shared: &Arc<Shared>, t: &mut Table, port: &str) {
	if !t.entries.contains_key(port) {
		return;
	}
	let tries = t.resets.entry(port.to_owned()).or_default();
	if *tries >= OPEN_TRIES {
		let message = given_up(*tries, "it left the bus during each try");
		return report(shared, t, port, (DeviceState::Failed, None, message, true));
	}
	*tries += 1;
	t.next_attempt += 1;
	let attempt = t.next_attempt;
	let Some(e) = t.entries.get_mut(port) else { return };
	e.attempt = attempt;
	e.opening = true;
	e.retry_at = None;
	let dev = e.dev.clone();
	let me = Arc::clone(shared);
	let port = port.to_owned();
	let spawned = thread::Builder::new().name(format!("open {port}")).spawn(move || {
		let on_lost: Arc<dyn Fn() + Send + Sync> = {
			let me = Arc::clone(&me);
			Arc::new(move || me.wake())
		};
		let result = me.bus.open(&dev).map_err(Error::from).and_then(|t| {
			let mut d = Device::connect_with(WatchedTransport::new(t, on_lost), me.options.clone())?;
			let info = clean_info(d.info()?);
			Ok((d, info))
		});
		let _ = lock(&me.tx).send(Msg::Opened {
			port,
			attempt,
			result: Box::new(result),
		});
	});
	if let Err(err) = spawned {
		warn!("cannot start opening {}: {err}", e.dev.port);
		e.opening = false;
		e.retry_at = Some(Instant::now() + RETRY);
	}
}

fn opened(shared: &Arc<Shared>, port: &str, attempt: u64, result: Result<(Device<WatchedTransport>, DeviceInfo)>) {
	let mut t = lock(&shared.table);
	let current = t.entries.get(port).is_some_and(|e| e.attempt == attempt) && !t.stopping;
	if !current {
		debug!("dropping a stale open result for {port}");
		return;
	}
	let (device, info) = match result {
		Ok(ok) => ok,
		Err(err) => return open_failed(shared, &mut t, port, &err),
	};
	let recent = t
		.recent
		.iter()
		.position(|r| r.id == info.id)
		.map(|i| t.recent.remove(i));
	let label = info.name.clone();
	let handle = DeviceHandle::new(device, shared.options.clone(), label, shared.queue_wait);
	t.resets.remove(port);
	let Some(e) = t.entries.get_mut(port) else { return };
	info!(
		"{} connected: {} OS {} ({} free) at {}",
		info.name,
		info.model,
		version_string(info.os_version),
		human(info.free_storage),
		port
	);
	e.opening = false;
	e.state = DeviceState::Ready;
	e.message = None;
	e.notified = false;
	e.handle = Some(Arc::clone(&handle));
	e.info = Some(info.clone());
	if let Some(dir) = shared.receive_dir.clone() {
		let (shared, handle, info, port) = (Arc::clone(shared), Arc::clone(&handle), info.clone(), port.to_owned());
		let spawned = thread::Builder::new()
			.name("receive".into())
			.spawn(move || receive(&shared, &handle, &info, &port, &dir));
		if let Err(err) = spawned {
			warn!("cannot receive documents: {err}");
		}
	}
	let s = e.summary();
	t.emit(&DeviceEvent::Changed(s));
	shared.changed.notify_all();
	// Mount outside the table lock: the kernel and file managers start calling into the filesystem at once.
	let reserved = recent.as_ref().and_then(|r| r.folder.clone());
	let mut mounted = None;
	if let Some(m) = shared.mounter.clone() {
		let taken: HashSet<String> = t
			.entries
			.values()
			.filter_map(|e| e.mount.as_ref().map(|m| m.name.clone()))
			.chain(t.recent.iter().filter_map(|r| r.folder.clone()))
			.collect();
		drop(t);
		mounted = Some(mount_one(
			shared,
			m.as_ref(),
			&handle,
			&info,
			port,
			reserved.as_deref(),
			&taken,
		));
		t = lock(&shared.table);
	}
	let Some(e) = t.entries.get_mut(port).filter(|e| e.attempt == attempt) else {
		drop(t);
		if let Some(Ok(slot)) = mounted {
			unmount(shared, slot);
		}
		return;
	};
	let mut mount_error = None;
	match mounted {
		Some(Ok(slot)) => e.mount = Some(slot),
		Some(Err(err)) => {
			warn!("could not mount {}: {err}", info.name);
			mount_error = Some(err);
		}
		None => {}
	}
	let s = e.summary();
	t.emit(&DeviceEvent::Changed(s.clone()));
	shared.changed.notify_all();
	let mut body = format!(
		"{}, OS {}\n{} free of {}",
		info.model,
		version_string(info.os_version),
		human(info.free_storage),
		human(info.total_storage)
	);
	if let Some(err) = &mount_error {
		body.push_str(&format!("\nNot mounted: {err}"));
	}
	let summary = match &recent {
		Some(r) if r.reboot => format!("{} is back", info.name),
		Some(r) if r.during.is_some() => {
			body.push_str("\nIt restarted after the interrupted operation.");
			format!("{} reconnected", info.name)
		}
		_ => format!("{} connected", info.name),
	};
	let n = Notification {
		key: info.id.clone(),
		summary,
		body,
		urgency: Urgency::Normal,
		open: s.mount.clone(),
		category: "device.added",
	};
	shared.notify(&t, port, n);
}

/// Save the documents that a handheld sends in `dir`, until its handle closes. A look each second is enough: a
/// handheld waits for the answer.
fn receive(shared: &Shared, handle: &DeviceHandle, info: &DeviceInfo, port: &str, dir: &Path) {
	const LOOK: Duration = Duration::from_millis(100);
	const PAUSE: Duration = Duration::from_secs(1);
	while !handle.is_closed() {
		let (summary, body, urgency, open, category) = match handle.receive(LOOK) {
			Ok(None) => {
				thread::sleep(PAUSE);
				continue;
			}
			Ok(Some(f)) => match store(dir, &f) {
				Ok(path) => (
					format!("{} sent {}", info.name, f.name),
					format!("Saved as {}", path.display()),
					Urgency::Normal,
					Some(dir.to_owned()),
					"transfer.complete",
				),
				Err(e) => (
					format!("{} from {} is not saved", f.name, info.name),
					format!("{}: {e}\nIt is still on the calculator.", dir.display()),
					Urgency::Critical,
					None,
					"transfer.error",
				),
			},
			Err(e) => {
				warn!("{}: could not receive a document: {e}", info.name);
				continue;
			}
		};
		let n = Notification {
			key: info.id.clone(),
			summary,
			body,
			urgency,
			open,
			category,
		};
		shared.notify(&lock(&shared.table), port, n);
	}
}

/// Write `f` to `dir` under its own name, or `name (2).tns`, `name (3).tns`, ... when that exists.
fn store(dir: &Path, f: &ReceivedFile) -> io::Result<PathBuf> {
	fs::create_dir_all(dir)?;
	let stem = f.name.strip_suffix(".tns").unwrap_or(&f.name);
	let mut n = 1;
	loop {
		let path = if n == 1 {
			dir.join(&f.name)
		} else {
			dir.join(format!("{stem} ({n}).tns"))
		};
		match File::create_new(&path) {
			Ok(mut file) => {
				let written = file.write_all(&f.data).and_then(|()| file.sync_all());
				if written.is_err() {
					let _ = fs::remove_file(&path);
				}
				return written.map(|()| path);
			}
			Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
			Err(e) => return Err(e),
		}
	}
}

fn mount_one(
	shared: &Shared,
	mounter: &dyn Mounter,
	handle: &Arc<DeviceHandle>,
	info: &DeviceInfo,
	port: &str,
	reserved: Option<&str>,
	taken: &HashSet<String>,
) -> std::io::Result<MountSlot> {
	let wanted = reserved.map_or_else(|| mount::folder_name(&info.name), str::to_owned);
	let mut taken = taken.clone();
	if let Some(r) = reserved {
		taken.remove(r);
	}
	loop {
		let (name, dir, fallback) = {
			let mut dirs = lock(&shared.dirs);
			let dirs = dirs
				.as_mut()
				.ok_or_else(|| std::io::Error::other("no mount folder configured"))?;
			let (name, dir) = dirs.prepare(&wanted, &taken)?;
			(name, dir, dirs.has_fallback())
		};
		let calc: SharedCalculator = Arc::new(Mutex::new(
			Box::new(HandleCalc::new(Arc::clone(handle))) as Box<dyn Calculator>
		));
		match mounter.mount(calc, &dir, &format!("nspire:{port}"), &info.name) {
			// File managers list a mount outside the home folder only when utab carries the mark.
			Ok(guard) if fallback && !mount::marked_for_file_managers(&dir) => {
				warn!(
					"{}: no x-gvfs-show in /run/mount/utab, so file managers would not list it",
					dir.display()
				);
				if let Err(e) = guard.unmount() {
					warn!("unmounting {}: {e}", dir.display());
				}
				let mut dirs = lock(&shared.dirs);
				if let Some(d) = dirs.as_mut() {
					d.release(&dir);
					d.fall_back();
				}
			}
			Ok(guard) => {
				info!("mounted {} at {}", info.name, dir.display());
				return Ok(MountSlot {
					name,
					dir,
					guard: Some(guard),
				});
			}
			Err(e) => {
				if let Some(d) = lock(&shared.dirs).as_mut() {
					d.release(&dir);
				}
				return Err(e);
			}
		}
	}
}

fn given_up(tries: u32, why: &str) -> String {
	format!(
		"could not connect after {tries} tries: {why}. nspired stopped trying, as each try resets the USB port. \
		 Unplug the calculator, make sure it is on and on its home screen, and plug it in again."
	)
}

fn open_failed(shared: &Shared, t: &mut Table, port: &str, err: &Error) {
	let Some(e) = t.entries.get_mut(port) else { return };
	e.opening = false;
	// Permission and busy fail before the port reset.
	if matches!(
		err,
		Error::Transport(TransportError::PermissionDenied(_) | TransportError::Busy(_))
	) && let Some(n) = t.resets.get_mut(port)
	{
		*n = n.saturating_sub(1);
	}
	let failures = t.resets.get(port).copied().unwrap_or(0);
	let problem = match err {
		Error::Transport(TransportError::PermissionDenied(m)) => {
			(DeviceState::PermissionDenied, Some(RETRY), m.clone(), true)
		}
		Error::Transport(TransportError::Busy(m)) => (
			DeviceState::Busy,
			Some(RETRY),
			format!("{m}. nspired will take over the calculator when that program releases it."),
			true,
		),
		_ if failures >= OPEN_TRIES => (DeviceState::Failed, None, given_up(failures, &err.to_string()), true),
		Error::Transport(TransportError::Disconnected) => (
			DeviceState::Failed,
			Some(Duration::from_secs(1)),
			"the calculator left while connecting".into(),
			false,
		),
		other => {
			let backoff = Duration::from_secs(1u64 << failures.min(5)).min(MAX_BACKOFF);
			let urgent = failures >= NOTIFY_AFTER_FAILURES;
			(
				DeviceState::Failed,
				Some(backoff),
				format!(
					"could not connect: {other}. If it keeps failing, unplug the calculator, make sure it is on and \
					 on its home screen, and plug it in again."
				),
				urgent,
			)
		}
	};
	debug!(
		"opening {port} failed: {err}; retrying in {:?} (None: not until unplugged)",
		problem.1
	);
	report(shared, t, port, problem);
}

/// Show why `port` is not open, retry after `retry` (never when `None`), and notify an `urgent` problem once (giving
/// up also after an earlier notice).
fn report(
	shared: &Shared,
	t: &mut Table,
	port: &str,
	(state, retry, message, urgent): (DeviceState, Option<Duration>, String, bool),
) {
	let Some(e) = t.entries.get_mut(port) else { return };
	let changed = e.state != state || e.message.as_deref() != Some(message.as_str());
	e.state = state;
	e.message = Some(message.clone());
	e.retry_at = retry.map(|r| Instant::now() + r);
	let notify = urgent && (!e.notified || retry.is_none());
	if notify {
		e.notified = true;
	}
	let product = e.dev.product.clone();
	let s = e.summary();
	if changed {
		t.emit(&DeviceEvent::Changed(s));
	}
	if notify {
		warn!("{product} at {port}: {message}");
		let summary = match state {
			DeviceState::PermissionDenied => format!("No permission to use the {product}"),
			DeviceState::Busy => format!("The {product} is in use by another program"),
			_ => format!("Cannot connect to the {product}"),
		};
		let n = Notification {
			key: port.to_owned(),
			summary,
			body: message,
			urgency: Urgency::Critical,
			open: None,
			category: "device.error",
		};
		shared.notify(t, port, n);
	}
	shared.changed.notify_all();
}

#[cfg(test)]
mod tests {
	use super::human;

	#[test]
	fn human_sizes() {
		assert_eq!(human(0), "0 bytes");
		assert_eq!(human(999), "999 bytes");
		assert_eq!(human(68_300_000), "68.3 MB");
		assert_eq!(human(2_000_000_000_000), "2000.0 GB");
	}
}
