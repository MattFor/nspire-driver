//! Test harness: the simulator's bus behind `nspired::daemon::Bus`, a recording notifier, a fake mounter, and a
//! daemon in a scratch runtime directory.

#![allow(dead_code, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use nspire_sim::{DeviceId, Model, SimCalculator};
pub use nspired::daemon::SimUsb;
use nspired::daemon::{
	Config, Daemon, Mounted, Mounter, Notification, Notifier, SharedCalculator, lazy_unmount, mounts,
};
use nspired::{DeviceState, DeviceSummary};

pub const WAIT: Duration = Duration::from_secs(20);

/// A unique scratch directory below `$TMPDIR` (short: Unix socket paths are limited to 108 bytes), removed on
/// drop after any mount left inside it is detached.
pub struct TestDir(pub PathBuf);

impl TestDir {
	pub fn new() -> TestDir {
		static N: AtomicU32 = AtomicU32::new(0);
		let mut base = std::env::temp_dir();
		// Room for "/<pid>-<n>/nspired/nspired.sock" within the 108-byte socket path limit.
		if base.as_os_str().len() > 70 {
			base = PathBuf::from("/tmp");
		}
		let p = base.join(format!("{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
		let _ = fs::remove_dir_all(&p);
		fs::create_dir_all(&p).unwrap();
		// It doubles as $XDG_RUNTIME_DIR, which the daemon requires to be private.
		fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
		TestDir(p)
	}

	pub fn path(&self) -> &Path {
		&self.0
	}
}

impl Drop for TestDir {
	fn drop(&mut self) {
		for m in mounts().unwrap_or_default() {
			if m.point.starts_with(&self.0) {
				let _ = lazy_unmount(&m.point);
			}
		}
		// Never recurse into a mount that could not be detached: it would delete calculator files.
		if mounts()
			.unwrap_or_default()
			.iter()
			.all(|m| !m.point.starts_with(&self.0))
		{
			let _ = fs::remove_dir_all(&self.0);
		}
	}
}

/// Notifications, kept for inspection.
#[derive(Default)]
pub struct Recorder(pub Mutex<Vec<Notification>>);

impl Notifier for Recorder {
	fn notify(&self, n: Notification) {
		self.0.lock().unwrap().push(n);
	}
}

impl Recorder {
	pub fn all(&self) -> Vec<Notification> {
		self.0.lock().unwrap().clone()
	}

	pub fn summaries(&self) -> Vec<String> {
		self.all().into_iter().map(|n| n.summary).collect()
	}

	/// Wait for a notification whose summary contains `text`.
	pub fn wait_for(&self, text: &str) -> Notification {
		let deadline = Instant::now() + WAIT;
		loop {
			if let Some(n) = self.all().into_iter().find(|n| n.summary.contains(text)) {
				return n;
			}
			assert!(
				Instant::now() < deadline,
				"no notification containing {text:?}; got {:?}",
				self.summaries()
			);
			thread::sleep(Duration::from_millis(10));
		}
	}

	pub fn count(&self, text: &str) -> usize {
		self.all().iter().filter(|n| n.summary.contains(text)).count()
	}
}

/// A mounter that only records, and hands out the shared calculator so tests can use it like the filesystem.
#[derive(Default)]
pub struct FakeMounter {
	pub log: Arc<Mutex<Vec<String>>>,
	pub calcs: Mutex<Vec<(PathBuf, SharedCalculator)>>,
	/// The calculator IDs the mounts were made for.
	pub ids: Mutex<Vec<String>>,
	pub fail: AtomicBool,
}

struct FakeMount {
	dir: PathBuf,
	log: Arc<Mutex<Vec<String>>>,
	ejected: Arc<AtomicBool>,
}

impl Mounter for FakeMounter {
	fn mount_with_id(
		&self,
		calc: SharedCalculator,
		dir: &Path,
		fs_name: &str,
		label: &str,
		id: &str,
	) -> std::io::Result<Box<dyn Mounted>> {
		self.ids.lock().unwrap().push(id.to_owned());
		self.mount(calc, dir, fs_name, label)
	}

	fn mount(
		&self,
		calc: SharedCalculator,
		dir: &Path,
		fs_name: &str,
		_label: &str,
	) -> std::io::Result<Box<dyn Mounted>> {
		if self.fail.load(Ordering::SeqCst) {
			return Err(std::io::Error::other("fusermount3: mount failed"));
		}
		assert!(dir.is_dir(), "mount folder must exist");
		assert!(fs_name.starts_with("nspire:"));
		self.log.lock().unwrap().push(format!("mount {}", dir.display()));
		self.calcs.lock().unwrap().push((dir.to_owned(), calc));
		Ok(Box::new(FakeMount {
			dir: dir.to_owned(),
			log: Arc::clone(&self.log),
			ejected: Arc::default(),
		}))
	}
}

impl Mounted for FakeMount {
	fn is_mounted(&self) -> bool {
		!self.ejected.load(Ordering::SeqCst)
	}

	fn unmount(self: Box<Self>) -> std::io::Result<()> {
		self.log.lock().unwrap().push(format!("unmount {}", self.dir.display()));
		Ok(())
	}
}

impl FakeMounter {
	pub fn log(&self) -> Vec<String> {
		self.log.lock().unwrap().clone()
	}

	pub fn calc(&self, dir: &Path) -> SharedCalculator {
		let calcs = self.calcs.lock().unwrap();
		Arc::clone(&calcs.iter().rev().find(|(d, _)| d == dir).expect("mounted").1)
	}
}

/// A daemon over a simulated bus.
pub struct Harness {
	pub daemon: Option<Daemon>,
	pub usb: SimUsb,
	pub notes: Arc<Recorder>,
	pub mounter: Arc<FakeMounter>,
	pub dir: TestDir,
	pub config: Config,
}

pub fn config(dir: &TestDir) -> Config {
	let mut c = Config::new(dir.path().to_owned());
	c.mount_dir = Some(dir.path().join("mnt"));
	c.poll_interval = Duration::from_millis(200);
	c
}

impl Harness {
	pub fn start() -> Harness {
		Harness::start_with(|_| {})
	}

	pub fn start_with(tweak: impl FnOnce(&mut Config)) -> Harness {
		let dir = TestDir::new();
		let mut config = config(&dir);
		tweak(&mut config);
		let usb = SimUsb::new();
		let notes = Arc::new(Recorder::default());
		let mounter = Arc::new(FakeMounter::default());
		let daemon = Daemon::start(
			config.clone(),
			Arc::new(usb.clone()),
			Some(mounter.clone() as Arc<dyn Mounter>),
			notes.clone(),
		)
		.unwrap();
		Harness {
			daemon: Some(daemon),
			usb,
			notes,
			mounter,
			dir,
			config,
		}
	}

	pub fn daemon(&self) -> &Daemon {
		self.daemon.as_ref().unwrap()
	}

	pub fn socket(&self) -> PathBuf {
		self.config.socket()
	}

	pub fn mount_dir(&self) -> PathBuf {
		self.config.mount_dir.clone().unwrap()
	}

	/// Plug in a simulated calculator.
	pub fn attach(&self, model: Model) -> (SimCalculator, DeviceId) {
		let sim = SimCalculator::new(model.profile());
		let id = self.usb.bus.attach(&sim);
		(sim, id)
	}

	pub fn attach_sim(&self, sim: &SimCalculator) -> DeviceId {
		self.usb.bus.attach(sim)
	}

	pub fn wait(&self, what: &str, done: impl Fn(&[DeviceSummary]) -> bool) -> Vec<DeviceSummary> {
		assert!(
			self.daemon().wait_until(WAIT, &done),
			"timed out waiting for {what}: {:#?}",
			self.daemon().devices()
		);
		self.daemon().devices()
	}

	/// Wait until the device at `id` is ready and return it.
	pub fn ready(&self, id: DeviceId) -> DeviceSummary {
		let port = SimUsb::port(id);
		let devs = self.wait(&format!("{port} ready"), |d| {
			d.iter()
				.any(|d| d.port == port && d.state == DeviceState::Ready && d.mount.is_some())
		});
		devs.into_iter().find(|d| d.port == port).unwrap()
	}

	pub fn gone(&self, id: DeviceId) {
		let port = SimUsb::port(id);
		self.wait(&format!("{port} gone"), |d| d.iter().all(|d| d.port != port));
	}
}

impl Drop for Harness {
	fn drop(&mut self) {
		if let Some(d) = self.daemon.take() {
			d.shutdown();
		}
	}
}
