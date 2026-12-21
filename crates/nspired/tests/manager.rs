//! The device manager against the simulator's bus: hotplug, several calculators, reboots, inaccessible devices,
//! flapping, removal during transfers, instance lock and shutdown.

#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use common::{Harness, SimUsb, TestDir, WAIT};
use nspire_link::{Calculator, Error, TransportError};
use nspire_sim::{Fault, Model, OpenRefusal, Phase, SimCalculator, os_image};
use nspired::daemon::{Daemon, LogNotifier, Mounter, Urgency};
use nspired::{ConnectError, DeviceState, Selector};

#[test]
fn arrival_opens_mounts_and_notifies() {
	let h = Harness::start();
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	let d = h.ready(id);
	let profile = sim.profile();
	assert_eq!(d.name, profile.name);
	assert_eq!(d.id.as_deref(), Some(profile.device_id.as_str()));
	assert_eq!(d.os_version.as_deref(), Some("6.4.0.74"));
	assert!(d.model.as_deref().is_some_and(|m| m.contains("CX II")));
	assert_eq!(d.message, None);
	let mount = d.mount.clone().unwrap();
	assert_eq!(mount, h.mount_dir().join(&profile.name));
	assert!(mount.is_dir());
	assert_eq!(h.mounter.log(), vec![format!("mount {}", mount.display())]);
	let n = h.notes.wait_for("connected");
	assert_eq!(n.summary, format!("{} connected", profile.name));
	assert_eq!(n.open.as_deref(), Some(mount.as_path()));
	assert!(n.body.contains("free of"), "{}", n.body);
	assert_eq!(n.urgency, Urgency::Normal);
	assert_eq!(h.usb.opens(), 1);
}

#[test]
fn a_document_that_the_handheld_sends_is_saved() {
	let h = Harness::start_with(|c| c.receive_dir = Some(c.runtime_dir.join("received")));
	let dir = h.dir.path().join("received");
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	let port = h.ready(id).port;
	for (data, saved) in [(&b"one"[..], "notes.tns"), (b"two", "notes (2).tns")] {
		sim.send_to_host("/School/notes.tns", data, None);
		let n = h.notes.wait_for("sent notes.tns");
		assert_eq!((n.open.as_deref(), n.urgency), (Some(dir.as_path()), Urgency::Normal));
		assert!(n.body.ends_with(saved), "{}", n.body);
		assert_eq!(fs::read(dir.join(saved)).unwrap(), data);
		h.notes.0.lock().unwrap().clear();
	}
	// The service does not get in the way of requests, and the mount stays.
	let mut c = nspired::Client::open(&h.socket(), &Selector::from(port.as_str())).unwrap();
	c.list_dir("/").unwrap();
	// A folder that cannot be made: the user is told that the document is not here.
	fs::remove_dir_all(&dir).unwrap();
	fs::write(&dir, b"a file").unwrap();
	sim.send_to_host("/notes.tns", b"three", None);
	let n = h.notes.wait_for("is not saved");
	assert_eq!(n.urgency, Urgency::Critical);
}

#[test]
fn removal_unmounts_removes_the_folder_and_notifies() {
	let h = Harness::start();
	let (_sim, id) = h.attach(Model::NspireCx2);
	let mount = h.ready(id).mount.unwrap();
	h.usb.bus.detach(id);
	h.gone(id);
	assert_eq!(h.mounter.log().last().unwrap(), &format!("unmount {}", mount.display()));
	assert!(!mount.exists());
	assert!(
		!h.mount_dir().exists(),
		"the base folder the daemon made is removed once empty"
	);
	let n = h.notes.wait_for("disconnected");
	assert_eq!(n.urgency, Urgency::Normal);
}

#[test]
fn every_model_connects() {
	let h = Harness::start();
	let ids: Vec<_> = Model::ALL
		.iter()
		.enumerate()
		.map(|(i, m)| {
			let sim = SimCalculator::new(m.profile().with_device_id(&format!("{:02X}{:0>23}", i + 1, i)));
			(sim.clone(), h.attach_sim(&sim))
		})
		.collect();
	for (_, id) in &ids {
		h.ready(*id);
	}
	let devs = h.daemon().devices();
	assert_eq!(devs.len(), Model::ALL.len());
	let mut folders: Vec<_> = devs.iter().map(|d| d.mount.clone().unwrap()).collect();
	folders.sort();
	folders.dedup();
	assert_eq!(
		folders.len(),
		Model::ALL.len(),
		"every calculator gets its own folder: {folders:?}"
	);
	for (_, id) in &ids {
		h.usb.bus.detach(*id);
	}
	h.wait("all gone", |d| d.is_empty());
	let log = h.mounter.log();
	assert_eq!(
		log.iter().filter(|l| l.starts_with("mount")).count(),
		log.iter().filter(|l| l.starts_with("unmount")).count()
	);
}

#[test]
fn identical_calculators_are_told_apart() {
	let h = Harness::start();
	let (a, ia) = h.attach(Model::NspireCx2TCas);
	let (_b, ib) = h.attach(Model::NspireCx2TCas);
	let (da, db) = (h.ready(ia), h.ready(ib));
	let name = a.profile().name;
	let mut mounts = vec![da.mount.unwrap(), db.mount.unwrap()];
	mounts.sort();
	assert_eq!(
		mounts,
		vec![h.mount_dir().join(&name), h.mount_dir().join(format!("{name} (2)"))]
	);
	// Same ID and name: a request without a selector is ambiguous; the port picks one.
	let err = nspired::Client::open(&h.socket(), &Selector::Any).unwrap_err();
	assert!(
		matches!(&err, ConnectError::Ambiguous { candidates, .. } if candidates.len() == 2),
		"{err}"
	);
	let err = nspired::Client::open(&h.socket(), &Selector::from(name.as_str())).unwrap_err();
	assert!(
		matches!(&err, ConnectError::Ambiguous { selector: Selector::Name(n), .. } if *n == name),
		"{err}"
	);
	// Pinned by port, since the ID is not unique.
	let mut c = nspired::Client::open(&h.socket(), &Selector::from(SimUsb::port(ib).as_str())).unwrap();
	assert_eq!(c.device(), Some(SimUsb::port(ib).as_str()));
	assert_eq!(c.info().unwrap().name, name);
	// A user folder with the calculator's name is never mounted over.
	h.usb.bus.detach(ia);
	h.usb.bus.detach(ib);
	h.wait("both gone", |d| d.is_empty());
	fs::create_dir_all(h.mount_dir().join(&name)).unwrap();
	fs::write(h.mount_dir().join(&name).join("mine.txt"), b"keep").unwrap();
	let (_c, ic) = h.attach(Model::NspireCx2TCas);
	assert_eq!(h.ready(ic).mount.unwrap(), h.mount_dir().join(format!("{name} (2)")));
	assert_eq!(fs::read(h.mount_dir().join(&name).join("mine.txt")).unwrap(), b"keep");
}

#[test]
fn reboot_after_os_install_is_recognised() {
	let h = Harness::start();
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	let mount = h.ready(id).mount.unwrap();
	let mut c = nspired::Client::open(&h.socket(), &Selector::Any).unwrap();
	let ext = sim.profile().os_extension;
	let version = nspire_link::Version {
		major: 6,
		minor: 5,
		patch: 0,
		build: 1,
	};
	let mut steps = 0;
	c.install_os(&os_image(&ext, version, 4000), &mut |_| steps += 1)
		.unwrap();
	assert!(steps > 0);
	assert_eq!(sim.installed_os_images().len(), 1);
	// The real handheld now reboots by itself. The simulator does not always, so the reboot is a power cycle here.
	sim.power_off();
	let n = h.notes.wait_for("is restarting");
	assert_eq!(n.urgency, Urgency::Normal);
	h.gone(id);
	sim.power_on();
	let d = h.ready(id);
	assert_eq!(
		d.mount.unwrap(),
		mount,
		"the folder name is kept for the returning calculator"
	);
	assert_eq!(d.os_version.as_deref(), Some("6.5.0.1"));
	h.notes.wait_for("is back");
	// The pinned client finds the calculator again by its ID.
	assert_eq!(c.info().unwrap().os_version, version);
}

/// The real handheld may leave the bus while the daemon still reads what follows its 100 % frame.
#[test]
fn a_reboot_before_the_os_install_returns_is_recognised() {
	let h = Harness::start();
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	let calc = h.mounter.calc(&h.ready(id).mount.unwrap());
	let version = nspire_link::Version {
		major: 6,
		minor: 5,
		patch: 0,
		build: 1,
	};
	let image = os_image(&sim.profile().os_extension, version, 4000);
	let installed = calc.lock().unwrap().install_os(&image, &mut |p| {
		if p.done == p.total {
			sim.power_off();
			h.notes.wait_for("is restarting");
		}
	});
	assert!(installed.is_ok(), "{installed:?}");
	h.gone(id);
}

#[test]
fn unplug_during_a_transfer_is_reported_and_recovered() {
	let h = Harness::start();
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	sim.add_file("/big.tns", &vec![7u8; 200_000]).unwrap();
	let mut c = nspired::Client::open(&h.socket(), &Selector::Any).unwrap();
	sim.inject(Fault::DisconnectAt(Phase::FileDownload));
	let err = c.read_file("/big.tns", &mut |_| {}).unwrap_err();
	assert!(matches!(err, Error::Transport(TransportError::Disconnected)), "{err:?}");
	h.gone(id);
	let n = h.notes.wait_for("disconnected during read file");
	assert_eq!(n.urgency, Urgency::Critical);
	assert!(c.info().is_err());
	// Plugged back in (or restarted): connected again, the client's pin still works.
	sim.clear_faults();
	sim.plug();
	h.ready(id);
	h.notes.wait_for("reconnected");
	assert_eq!(c.read_file("/big.tns", &mut |_| {}).unwrap().len(), 200_000);
}

#[test]
fn removal_while_a_request_waits_for_the_device() {
	let h = Harness::start();
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	sim.add_file("/a.tns", &vec![1u8; 300_000]).unwrap();
	let socket = h.socket();
	let readers: Vec<_> = (0..4)
		.map(|_| {
			let socket = socket.clone();
			thread::spawn(move || {
				let mut c = nspired::Client::open(&socket, &Selector::Any)?;
				c.read_file("/a.tns", &mut |_| {})
			})
		})
		.collect();
	sim.inject(Fault::DisconnectAfterBytes(150_000));
	let results: Vec<_> = readers.into_iter().map(|t| t.join().unwrap()).collect();
	assert!(
		results.iter().any(Result::is_err),
		"the unplug must fail somebody's transfer"
	);
	for r in results.iter().filter_map(|r| r.as_ref().ok()) {
		assert_eq!(r.len(), 300_000);
	}
	h.gone(id);
	assert!(!h.mount_dir().join(sim.profile().name).exists());
}

#[test]
fn permission_denied_is_reported_with_the_fix_then_recovers() {
	let h = Harness::start();
	let sim = SimCalculator::new(Model::NspireCx2TCas.profile());
	sim.set_open_refusal(Some(OpenRefusal::PermissionDenied));
	let id = h.attach_sim(&sim);
	let port = SimUsb::port(id);
	let devs = h.wait("permission denied", |d| {
		d.iter().any(|d| d.state == DeviceState::PermissionDenied)
	});
	let msg = devs[0].message.clone().unwrap();
	assert!(
		msg.contains("udev") && msg.contains(&port) && msg.contains("0451"),
		"{msg}"
	);
	let n = h.notes.wait_for("No permission");
	assert_eq!(n.urgency, Urgency::Critical);
	assert!(n.body.contains("udevadm"));
	// Requests explain the problem instead of failing vaguely.
	let err = nspired::connect_via(Some(&h.socket()), &Selector::Any).err().unwrap();
	assert!(
		matches!(&err, ConnectError::PermissionDenied(m) if m.contains("udev")),
		"{err:?}"
	);
	// The user installs the rule: the daemon picks the device up by itself, notifying only once.
	thread::sleep(Duration::from_millis(3500));
	assert_eq!(h.notes.count("No permission"), 1);
	sim.set_open_refusal(None);
	h.ready(id);
	h.notes.wait_for("connected");
}

#[test]
fn busy_device_is_taken_over_when_released() {
	let h = Harness::start();
	let sim = SimCalculator::new(Model::NspireCx.profile());
	sim.set_open_refusal(Some(OpenRefusal::Busy));
	let id = h.attach_sim(&sim);
	let devs = h.wait("busy", |d| d.iter().any(|d| d.state == DeviceState::Busy));
	assert!(devs[0].message.as_deref().unwrap().contains("take over"));
	h.notes.wait_for("in use by another program");
	let err = nspired::connect_via(Some(&h.socket()), &Selector::Any).err().unwrap();
	assert!(matches!(err, ConnectError::Busy(_)), "{err:?}");
	sim.set_open_refusal(None);
	h.ready(id);
}

/// A calculator on the bus that fails every open gets five tries (each resets its USB port), then nspired leaves
/// it alone and asks for a replug; plugging it in again tries afresh.
#[test]
fn a_calculator_that_never_opens_gets_five_tries_until_replugged() {
	let h = Harness::start();
	let sim = SimCalculator::new(Model::NspireCx2TCas.profile());
	sim.set_open_refusal(Some(OpenRefusal::Lost));
	let id = h.attach_sim(&sim);
	let devs = h.wait("giving up", |d| {
		d.iter()
			.any(|d| d.message.as_deref().is_some_and(|m| m.contains("after 5 tries")))
	});
	assert_eq!(devs[0].state, DeviceState::Failed);
	let n = h.notes.wait_for("Cannot connect");
	assert!(n.body.contains("plug it in again"), "{}", n.body);
	// No sixth try, even though it would open now (the last retry was 1 s apart).
	sim.set_open_refusal(None);
	thread::sleep(Duration::from_millis(2500));
	assert_eq!(h.usb.opens(), 0);
	assert_eq!(h.daemon().devices()[0].state, DeviceState::Failed);
	sim.unplug();
	h.gone(id);
	sim.plug();
	h.ready(id);
}

/// A calculator that leaves the bus during each open, as one may after the open's port reset, keeps its count of
/// tries when it comes back: the sixth arrival gets no open. Unplugged while nobody opens it, it starts afresh.
#[test]
fn a_calculator_that_leaves_during_each_open_gets_five_tries() {
	let h = Harness::start();
	*h.usb.open_delay.lock().unwrap() = Duration::from_millis(1500);
	let sim = SimCalculator::new(Model::NspireCx2TCas.profile());
	let id = h.attach_sim(&sim);
	for _ in 0..5 {
		h.wait("opening", |d| d.iter().any(|d| d.state == DeviceState::Opening));
		sim.unplug();
		h.gone(id);
		sim.plug();
	}
	let devs = h.wait("giving up", |d| {
		d.iter()
			.any(|d| d.message.as_deref().is_some_and(|m| m.contains("after 5 tries")))
	});
	assert_eq!(devs[0].state, DeviceState::Failed);
	// No sixth try, even though it would open now.
	*h.usb.open_delay.lock().unwrap() = Duration::ZERO;
	thread::sleep(Duration::from_millis(2500));
	assert_eq!(h.daemon().devices()[0].state, DeviceState::Failed);
	sim.unplug();
	h.gone(id);
	sim.plug();
	h.ready(id);
}

#[test]
fn flapping_connection_stays_consistent_and_warns_once() {
	let h = Harness::start();
	let sim = SimCalculator::new(Model::NspireCx2TCas.profile());
	let id = h.attach_sim(&sim);
	for _ in 0..6 {
		sim.unplug();
		thread::sleep(Duration::from_millis(30));
		sim.plug();
		thread::sleep(Duration::from_millis(30));
	}
	h.ready(id);
	thread::sleep(Duration::from_millis(500));
	let devs = h.daemon().devices();
	assert_eq!(devs.len(), 1);
	assert_eq!(devs[0].state, DeviceState::Ready);
	assert!(h.notes.count("Unstable") <= 1);
	// Every mount was undone except the current one.
	let log = h.mounter.log();
	let mounts = log.iter().filter(|l| l.starts_with("mount")).count();
	let unmounts = log.iter().filter(|l| l.starts_with("unmount")).count();
	assert_eq!(mounts, unmounts + 1, "{log:?}");
	sim.unplug();
	h.gone(id);
}

#[test]
fn rapid_flapping_raises_the_unstable_warning() {
	let h = Harness::start();
	let sim = SimCalculator::new(Model::NspireCx2TCas.profile());
	let id = h.attach_sim(&sim);
	for _ in 0..5 {
		h.ready(id);
		sim.unplug();
		h.gone(id);
		sim.plug();
	}
	h.ready(id);
	assert_eq!(h.notes.count("Unstable"), 1);
	let n = h.notes.wait_for("Unstable");
	assert!(n.body.contains("cable"));
}

#[test]
fn own_reset_with_reenumeration_is_not_a_removal() {
	let h = Harness::start();
	h.usb.reenumerate_on_reset.store(true, Ordering::SeqCst);
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let (opens, notes) = (h.usb.opens(), h.notes.all().len());
	let mut c = nspired::Client::open(&h.socket(), &Selector::Any).unwrap();
	// Unacknowledged frames break the link (50 sends, nspire-link's limit); nspire-link resets the device (which
	// re-enumerates) and reconnects.
	sim.inject(Fault::WithholdAcks { count: 50 });
	assert!(c.info().is_err(), "the withheld ACKs must break the link");
	sim.clear_faults();
	let mut ok = false;
	for _ in 0..5 {
		ok |= c.info().is_ok();
	}
	assert!(ok, "the link recovers");
	thread::sleep(Duration::from_millis(800));
	assert_eq!(h.usb.opens(), opens, "the daemon must not reopen the device");
	assert_eq!(h.notes.all().len(), notes, "{:?}", h.notes.summaries());
	assert_eq!(h.daemon().devices()[0].state, DeviceState::Ready);
	assert!(h.usb.bus.devices()[0].address > 0);
}

#[test]
fn mount_failure_still_serves_requests() {
	let h = Harness::start();
	h.mounter.fail.store(true, Ordering::SeqCst);
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	let port = SimUsb::port(id);
	let devs = h.wait("ready", |d| {
		d.iter().any(|d| d.port == port && d.state == DeviceState::Ready)
	});
	assert_eq!(devs[0].mount, None);
	let n = h.notes.wait_for("connected");
	assert!(n.body.contains("Not mounted"), "{}", n.body);
	assert_eq!(n.open, None);
	assert!(
		fs::read_dir(h.mount_dir()).map_or(true, |mut d| d.next().is_none()),
		"no empty folder is left"
	);
	let mut c = nspired::Client::open(&h.socket(), &Selector::Any).unwrap();
	assert!(c.list_dir("/").is_ok());
}

#[test]
fn without_automount_nothing_is_mounted() {
	let h = Harness::start_with(|c| c.mount_dir = None);
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	let port = SimUsb::port(id);
	let devs = h.wait("ready", |d| {
		d.iter().any(|d| d.port == port && d.state == DeviceState::Ready)
	});
	assert_eq!(devs[0].mount, None);
	assert!(h.mounter.log().is_empty());
	assert_eq!(h.notes.wait_for("connected").open, None);
}

#[test]
fn second_daemon_is_refused_and_stale_socket_is_replaced() {
	let dir = TestDir::new();
	let config = common::config(&dir);
	let start = || {
		Daemon::start(
			config.clone(),
			Arc::new(SimUsb::new()),
			None::<Arc<dyn Mounter>>,
			Arc::new(LogNotifier),
		)
	};
	let first = start().unwrap();
	let err = start().unwrap_err();
	assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
	assert!(err.to_string().contains(&std::process::id().to_string()), "{err}");
	let socket = first.socket().to_owned();
	assert_eq!(fs::metadata(&socket).unwrap().permissions().mode() & 0o777, 0o600);
	first.shutdown();
	assert!(!socket.exists(), "shutdown removes the socket");
	// A daemon that died left its socket behind: the next one replaces it.
	drop(UnixListener::bind(&socket).unwrap());
	assert!(socket.exists());
	let second = start().unwrap();
	assert!(nspired::list_devices_via(Some(&socket)).unwrap().is_empty());
	second.shutdown();
	// Something that is not a socket is never deleted.
	fs::write(&socket, b"precious").unwrap();
	assert!(start().is_err());
	assert_eq!(fs::read(&socket).unwrap(), b"precious");
}

#[test]
fn shutdown_releases_every_calculator() {
	let mut h = Harness::start();
	let (_a, ia) = h.attach(Model::NspireCx2TCas);
	let (_b, ib) = h.attach(Model::NspireCxCas);
	let (ma, mb) = (h.ready(ia).mount.unwrap(), h.ready(ib).mount.unwrap());
	let mut watch = nspired::watch_via(&h.socket()).unwrap();
	let present: Vec<_> = watch.by_ref().take(2).map(Result::unwrap).collect();
	assert!(
		present
			.iter()
			.all(|e| matches!(e, nspired::DeviceEvent::Added(d) if d.state == DeviceState::Ready))
	);
	let before = h.notes.all().len();
	h.daemon.take().unwrap().shutdown();
	let log = h.mounter.log();
	assert!(log.contains(&format!("unmount {}", ma.display())) && log.contains(&format!("unmount {}", mb.display())));
	assert!(!ma.exists() && !mb.exists());
	assert_eq!(h.notes.all().len(), before, "no disconnect notifications on shutdown");
	// The watch ends with the shutdown.
	let events: Vec<_> = watch.collect();
	let last = events.last().expect("a shutdown notice").as_ref().unwrap_err();
	assert!(last.to_string().contains("shutting down"), "{last}");
	// The lock is free again.
	let again = Daemon::start(h.config.clone(), Arc::new(SimUsb::new()), None, Arc::new(LogNotifier)).unwrap();
	again.shutdown();
}

#[test]
fn requests_wait_for_a_calculator_being_opened() {
	let h = Harness::start();
	*h.usb.open_delay.lock().unwrap() = Duration::from_millis(1500);
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	h.wait("opening", |d| d.iter().any(|d| d.state == DeviceState::Opening));
	let started = std::time::Instant::now();
	let mut calc = nspired::connect_via(Some(&h.socket()), &Selector::Any).unwrap();
	assert!(calc.info().is_ok());
	assert!(
		started.elapsed() >= Duration::from_millis(500),
		"the request waited for the open"
	);
	h.ready(id);
	assert!(WAIT > Duration::ZERO);
}

#[test]
fn mounts_move_to_the_fallback_when_file_managers_would_not_list_them() {
	// Fake mounts are not in /run/mount/utab, so the x-gvfs-show check fails like with a strict fusermount.
	let h =
		Harness::start_with(|c| c.mount_fallback = Some(c.mount_dir.clone().unwrap().with_file_name("home-nspire")));
	let fallback = h.config.mount_fallback.clone().unwrap();
	let (_a, ia) = h.attach(Model::NspireCx2TCas);
	let mount = h.ready(ia).mount.unwrap();
	assert_eq!(mount.parent().unwrap(), fallback);
	assert!(!h.mount_dir().exists(), "the first location is cleaned up");
	let log = h.mounter.log();
	assert_eq!(log.len(), 3, "mounted, unmounted, mounted again: {log:?}");
	// Later calculators go straight to the fallback.
	let (_b, ib) = h.attach(Model::NspireCx);
	assert_eq!(h.ready(ib).mount.unwrap().parent().unwrap(), fallback);
	assert_eq!(h.mounter.log().len(), 4);
}

#[test]
fn device_strings_are_made_safe() {
	let h = Harness::start();
	let mut profile = Model::NspireCx2TCas.profile();
	profile.name = "<a href=\"https://example.invalid/\">Click</a>\u{202e}gpj.exe\u{1b}]52;c;AAAA\u{7}".into();
	let sim = SimCalculator::new(profile);
	let id = h.attach_sim(&sim);
	let d = h.ready(id);
	let clean = "<a href=\"https://example.invalid/\">Click</a>gpj.exe]52;c;AAAA";
	assert_eq!(d.name, clean);
	assert_eq!(
		d.mount.unwrap().file_name().unwrap().to_str().unwrap(),
		clean.replace('/', "_")
	);
	let n = h.notes.wait_for("connected");
	assert!(n.summary.chars().all(|c| !c.is_control() && c != '\u{202e}'));
	// What reaches the notification server shows the markup as text.
	let shown = nspired::daemon::markup_escape(&n.summary);
	assert!(shown.starts_with("&lt;a href=") && !shown.contains('<'));
	let mut c = nspired::Client::open(&h.socket(), &Selector::Any).unwrap();
	assert_eq!(c.info().unwrap().name, clean, "IPC clients get the cleaned name too");
}

#[test]
fn a_stale_wine_token_is_removed_at_start() {
	let dir = TestDir::new();
	let config = common::config(&dir);
	fs::create_dir_all(config.token_file().parent().unwrap()).unwrap();
	fs::set_permissions(config.token_file().parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
	fs::write(
		config.token_file(),
		"4242 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n",
	)
	.unwrap();
	let d = Daemon::start(config.clone(), Arc::new(SimUsb::new()), None, Arc::new(LogNotifier)).unwrap();
	assert!(!config.token_file().exists(), "bridge off, but the old token is gone");
	d.shutdown();
}

#[test]
fn the_runtime_directory_must_be_private() {
	let dir = TestDir::new();
	let config = common::config(&dir);
	let start = || Daemon::start(config.clone(), Arc::new(SimUsb::new()), None, Arc::new(LogNotifier));
	fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
	let e = start().unwrap_err();
	assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
	assert!(e.to_string().contains("chmod 700"), "{e}");
	fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
	let state = config.token_file().parent().unwrap().to_owned();
	fs::create_dir_all(&state).unwrap();
	// The daemon's own subfolder, left open by an older build, is tightened instead of refused.
	fs::set_permissions(&state, fs::Permissions::from_mode(0o777)).unwrap();
	start().unwrap().shutdown();
	assert_eq!(fs::metadata(&state).unwrap().permissions().mode() & 0o777, 0o700);
}
