//! The daemon: [`Daemon::start`] runs the device manager, the IPC server and (optionally) the Wine bridge until
//! [`Daemon::shutdown`].
//!
//! Its outside world comes in through three traits so that tests can replace it: [`Bus`] (USB; [`UsbBus`] is
//! the real one), [`Mounter`] (FUSE through `nspire-fs`) and [`Notifier`] (desktop notifications;
//! [`DesktopNotifier`] is the real one).
//!
//! ```no_run
//! use std::sync::Arc;
//! use nspired::daemon::{Config, Daemon, DesktopNotifier, UsbBus};
//!
//! let config = Config::new(nspired::runtime_dir().expect("XDG_RUNTIME_DIR"));
//! let daemon = Daemon::start(config, Arc::new(UsbBus::new()), None, Arc::new(DesktopNotifier::new()))?;
//! // ... until SIGTERM:
//! daemon.shutdown();
//! # Ok::<(), std::io::Error>(())
//! ```

mod bus;
mod handle;
mod manager;
mod mount;
mod notify;
mod peer;
mod server;
#[cfg(feature = "sim")]
mod sim;
mod wine;

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub use bus::{Bus, BusDevice, BusTransport, UsbBus, default_interface};
pub use handle::{DeviceHandle, HandleCalc, Lease, LinkWatch, WatchedTransport, clean_info};
use log::{info, warn};
pub use mount::{
	FuseMounter, MountDirs, MountEntry, Mounted, Mounter, SharedCalculator, folder_name, gvfs_lists_marked_mounts,
	is_mounted, lazy_unmount, marked_for_file_managers, mounts,
};
pub use notify::{DesktopNotifier, LogNotifier, Notification, Notifier, Urgency, markup_escape, open_folder};
use nspire_link::Options;
pub use server::{MAX_CLIENTS, peer_allowed};
#[cfg(feature = "sim")]
pub use sim::{SIM_EPOCH, SimUsb};

use crate::proto::DeviceSummary;

/// Pause after a failed `accept` (out of file descriptors, say): doubling from 10 ms to 1 s, so a persistent
/// failure neither spins a CPU nor floods the log.
#[derive(Debug, Default)]
pub(crate) struct Backoff {
	delay: Option<Duration>,
}

impl Backoff {
	pub(crate) fn ok(&mut self) {
		self.delay = None;
	}

	pub(crate) fn failed(&mut self, what: &str, e: &io::Error) {
		let next = self
			.delay
			.map_or(Duration::from_millis(10), |d| (d * 2).min(Duration::from_secs(1)));
		if self.delay.is_none() {
			warn!("{what}: {e}; backing off");
		} else {
			log::debug!("{what}: {e}");
		}
		self.delay = Some(next);
		thread::sleep(next);
	}
}

/// File name of the single-instance lock in the runtime directory.
pub const LOCK_NAME: &str = "nspired.lock";

/// Daemon settings.
#[derive(Clone, Debug)]
pub struct Config {
	/// Holds the socket, the instance lock and the Wine bridge's token file (`$XDG_RUNTIME_DIR`).
	pub runtime_dir: PathBuf,
	/// Mount calculators in folders below this (with a [`Mounter`]); `None` disables automount.
	pub mount_dir: Option<PathBuf>,
	/// Where to mount instead, for good, once a mount in `mount_dir` turns out invisible to file managers (not
	/// marked `x-gvfs-show` in `/run/mount/utab`). `None`: never move.
	pub mount_fallback: Option<PathBuf>,
	/// Run the Wine bridge listener.
	pub wine_bridge: bool,
	/// Save documents that a handheld sends here; `None` refuses them. Not confirmed on a real handheld.
	pub receive_dir: Option<PathBuf>,
	/// Link options for every calculator (dialog dismissal is on by default: a stray "Document Received" dialog
	/// on the handheld is worse than half a second per transfer).
	pub options: Options,
	/// How often the bus is listed even without hotplug events.
	pub poll_interval: Duration,
	/// How long an IPC connection may sit idle between requests before the daemon closes it (`watch` connections
	/// are exempt; [`crate::Client`] reconnects by itself).
	pub ipc_idle_timeout: Duration,
	/// How long a request to a calculator waits for the request running on it (another client's, the mount's)
	/// before it is answered [`nspire_link::Error::Busy`].
	pub queue_wait: Duration,
}

impl Config {
	/// Defaults: no automount, no Wine bridge, no documents from the handheld, default link options, a 2-second
	/// poll, a 60-second IPC idle timeout, a 3-second queue wait.
	pub fn new(runtime_dir: PathBuf) -> Config {
		Config {
			runtime_dir,
			mount_dir: None,
			mount_fallback: None,
			wine_bridge: false,
			receive_dir: None,
			options: Options::default(),
			poll_interval: Duration::from_secs(2),
			ipc_idle_timeout: Duration::from_secs(60),
			queue_wait: Duration::from_secs(3),
		}
	}

	/// The socket path: [`crate::SOCKET_FILE`] in the runtime directory.
	pub fn socket(&self) -> PathBuf {
		self.runtime_dir.join(crate::SOCKET_FILE)
	}

	/// The Wine bridge's token file.
	pub fn token_file(&self) -> PathBuf {
		self.runtime_dir.join(nspire_wine::proto::TOKEN_FILE)
	}
}

/// Where calculators are mounted by default, and where to go instead if file managers would not list them there
/// (see the README): `$XDG_RUNTIME_DIR/nspire` with `~/nspire` as the fallback when gvfs's udisks2 monitor is
/// installed, else `~/nspire`.
pub fn default_mount_dirs(runtime_dir: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
	let home = std::env::var_os("HOME")
		.map(PathBuf::from)
		.filter(|h| h.is_absolute())
		.map(|h| h.join("nspire"));
	if mount::gvfs_lists_marked_mounts() {
		(Some(runtime_dir.join("nspire")), home)
	} else {
		(home, None)
	}
}

/// Hold `<runtime_dir>/nspired.lock` for the life of the daemon; fails if another daemon holds it.
fn instance_lock(runtime_dir: &Path) -> io::Result<File> {
	let path = runtime_dir.join(LOCK_NAME);
	let mut f = OpenOptions::new()
		.read(true)
		.write(true)
		.create(true)
		.truncate(false)
		.mode(0o600)
		.open(&path)?;
	match rustix::fs::flock(&f, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
		Ok(()) => {}
		Err(e) if e == rustix::io::Errno::WOULDBLOCK => {
			let mut pid = String::new();
			let _ = f.read_to_string(&mut pid);
			return Err(io::Error::new(
				io::ErrorKind::AddrInUse,
				format!("nspired is already running (pid {})", pid.trim()),
			));
		}
		Err(e) => return Err(io::Error::from(e)),
	}
	f.set_len(0)?;
	f.rewind()?;
	writeln!(f, "{}", std::process::id())?;
	Ok(f)
}

/// A running daemon.
pub struct Daemon {
	shared: Arc<manager::Shared>,
	manager: Option<JoinHandle<()>>,
	server: Option<server::Server>,
	bridge: Option<wine::Bridge>,
	socket: PathBuf,
	_lock: File,
}

impl std::fmt::Debug for Daemon {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Daemon").field("socket", &self.socket).finish()
	}
}

impl Daemon {
	/// Take the instance lock, listen on the socket, start watching `bus`. With a `mounter` and
	/// [`Config::mount_dir`], calculators are mounted as they arrive.
	pub fn start(
		config: Config,
		bus: Arc<dyn Bus>,
		mounter: Option<Arc<dyn Mounter>>,
		notifier: Arc<dyn Notifier>,
	) -> io::Result<Daemon> {
		// The lock lives here and the socket and the Wine token one folder down: nobody else may be able to plant
		// or read files in either. The lock stays put, so a daemon from before the socket moved still excludes us.
		let socket = config.socket();
		let state = socket
			.parent()
			.map(Path::to_owned)
			.unwrap_or_else(|| config.runtime_dir.clone());
		debug_assert_eq!(config.token_file().parent(), Some(state.as_path()));
		for dir in [&config.runtime_dir, &state] {
			fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
			// Our own subfolder, left 0755 by an older build, is tightened; the runtime folder itself never is.
			if *dir != config.runtime_dir {
				crate::tighten_own_dir(dir)?;
			}
			crate::check_private_dir(dir).map_err(|e| io::Error::new(e.kind(), format!("refusing to run: {e}")))?;
		}
		let lock = instance_lock(&config.runtime_dir)?;
		// A token from an earlier run must never stay valid, bridge or not.
		match fs::remove_file(config.token_file()) {
			Err(e) if e.kind() != io::ErrorKind::NotFound => warn!("cannot remove the old Wine bridge token: {e}"),
			_ => {}
		}
		let (tx, rx) = mpsc::channel();
		let dirs = config
			.mount_dir
			.clone()
			.map(|base| match config.mount_fallback.clone() {
				Some(f) => MountDirs::with_fallback(base, f),
				None => MountDirs::new(base),
			});
		let automount = dirs.zip(mounter);
		let shared = Arc::new(manager::Shared::new(
			tx,
			Arc::clone(&bus),
			automount,
			notifier,
			config.receive_dir.clone(),
			config.options.clone(),
			config.queue_wait,
		));
		let server = server::Server::start(&socket, Arc::clone(&shared), config.ipc_idle_timeout)?;
		let bridge = if config.wine_bridge {
			match wine::Bridge::start(&shared, &config.token_file()) {
				Ok(b) => Some(b),
				Err(e) => {
					warn!("Wine bridge disabled: {e}");
					None
				}
			}
		} else {
			None
		};
		let waker = Arc::clone(&shared);
		if let Err(e) = bus.watch(Box::new(move || waker.wake())) {
			warn!("no hotplug events ({e}); listing USB every {:?}", config.poll_interval);
		}
		let manager = {
			let shared = Arc::clone(&shared);
			let tick = config.poll_interval;
			thread::Builder::new()
				.name("manager".into())
				.spawn(move || manager::run(&shared, &rx, tick))?
		};
		shared.wake();
		Ok(Daemon {
			shared,
			manager: Some(manager),
			server: Some(server),
			bridge,
			socket,
			_lock: lock,
		})
	}

	/// The IPC socket.
	pub fn socket(&self) -> &Path {
		&self.socket
	}

	/// Every calculator, as `devices` reports them.
	pub fn devices(&self) -> Vec<DeviceSummary> {
		self.shared.summaries()
	}

	/// How many `watch` subscriptions are open (diagnostics and tests).
	pub fn watcher_count(&self) -> usize {
		self.shared.watcher_count()
	}

	/// Wait until `done` holds for the device list (re-checked on every change) or `timeout` passes.
	pub fn wait_until(&self, timeout: Duration, done: impl Fn(&[DeviceSummary]) -> bool) -> bool {
		self.shared.wait_until(timeout, done)
	}

	/// Stop: close client connections, end a Wine lease, unmount and release every calculator, remove the
	/// socket and the token file.
	pub fn shutdown(self) {
		// `Drop` stops it, once.
		drop(self);
	}

	fn stop(&mut self) {
		if let Some(mut b) = self.bridge.take() {
			b.stop();
		}
		self.shared.stop();
		if let Some(m) = self.manager.take() {
			let _ = m.join();
		}
		if let Some(mut s) = self.server.take() {
			s.stop();
		}
		info!("nspired stopped");
	}
}

impl Drop for Daemon {
	fn drop(&mut self) {
		self.stop();
	}
}
