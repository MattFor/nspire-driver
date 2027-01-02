//! Full-stack tests: every `Calculator` operation, for every simulated model and framing, through
//! `nspire-sim` (built independently from the same spec), plus fault injection.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use nspire_link::{Calculator, Device, EntryKind, Error, Family, Options, TimeSource, TransportError, keys};
use nspire_sim::{Dialog, Direction, Fault, Model, Phase, Profile, SimCalculator, Timestamps};

const T: &str = "/nspire-driver-test-core";

fn opts() -> Options {
	Options {
		dismiss_dialogs: false,
		time: TimeSource::Fixed(1_763_400_000),
		..Options::default()
	}
}

fn connect(p: Profile) -> (SimCalculator, Device<SimCalculator>) {
	let sim = SimCalculator::new(p);
	let dev = Device::connect_with(sim.clone(), opts()).expect("handshake");
	(sim, dev)
}

/// Every model, and every CX II model in USB configuration 2 (classic framing).
fn profiles() -> Vec<Profile> {
	let mut all = Profile::all();
	for p in Profile::all() {
		if p.model.is_cx2() {
			all.push(p.with_usb_config(2));
		}
	}
	all
}

fn data(n: usize) -> Vec<u8> {
	(0..n).map(|i| (i * 31 + 7) as u8).collect()
}

/// An OS image the simulator accepts: `TI-Nspire<ext>` and a NUL, then the payload.
fn os_image(p: &Profile, n: usize) -> Vec<u8> {
	let mut image = format!("TI-Nspire{}\0", p.os_extension).into_bytes();
	image.extend(data(n));
	image
}

fn is_disconnect(e: &Error) -> bool {
	matches!(e, Error::Transport(TransportError::Disconnected))
}

#[test]
fn info_matches_every_profile() {
	for p in profiles() {
		let (sim, mut dev) = connect(p.clone());
		let info = dev.info().unwrap_or_else(|e| panic!("{:?}: {e}", p.model));
		let label = format!("{:?} config {}", p.model, p.usb_config);
		assert_eq!(info.name, p.name, "{label}");
		assert_eq!(info.id, p.device_id, "{label}");
		assert_eq!(info.cas, p.cas, "{label}");
		assert_eq!(info.os_version, p.os_version, "{label}");
		assert_eq!(info.os_extension, p.os_extension, "{label}");
		assert_eq!(info.file_extension, ".tns", "{label}");
		assert_eq!(
			(info.lcd_width, info.lcd_height, info.lcd_bpp),
			(p.lcd_width, p.lcd_height, p.lcd_bpp),
			"{label}"
		);
		assert_eq!(info.hardware_type, p.hw_type, "{label}");
		assert_eq!(info.total_storage, p.storage_total, "{label}");
		assert_eq!(info.charging, p.charging, "{label}");
		let level = (p.model.is_cx2() && p.usb_config == 1).then_some(100);
		assert_eq!(info.battery_percent(), level, "{label}");
		let family = if p.model.is_cx2() && p.usb_config == 1 {
			Family::CxII
		} else {
			Family::Classic
		};
		assert_eq!(info.family, family, "{label}");
		assert_eq!(dev.family(), family, "{label}");
		assert_eq!(
			info.extended_records.len(),
			if family == Family::CxII { 5 } else { 0 },
			"{label}"
		);
		let model = nspire_link::model::identify(Some(p.product_id), p.hw_type, &p.name, family).map(|m| m.name);
		assert_eq!(Some(info.model.as_str()), model, "{label}");
		if family == Family::CxII {
			assert_eq!(sim.host_time(), Some(1_763_400_000), "{label}");
		}
	}
}

#[test]
fn file_operations_every_profile() {
	// Sizes around the chunk boundaries of both framings (253/254, 1439/1440) and the 512-byte ZLP rule.
	let sizes = [
		0usize, 1, 253, 254, 255, 479, 480, 481, 511, 512, 513, 991, 992, 1439, 1440, 1441, 2878, 5000,
	];
	for p in profiles() {
		let label = format!("{:?} config {}", p.model, p.usb_config);
		let (sim, mut dev) = connect(p);
		dev.create_dir(T).unwrap_or_else(|e| panic!("{label}: {e}"));
		assert!(matches!(dev.create_dir(T), Err(Error::AlreadyExists(_))), "{label}");
		for n in sizes {
			let path = format!("{T}/f{n}.tns");
			let mut seen = Vec::new();
			dev.write_file(&path, &data(n), &mut |pr| seen.push(pr))
				.unwrap_or_else(|e| panic!("{label} {n}: {e}"));
			assert_eq!(
				seen.last().map(|pr| (pr.done, pr.total)),
				Some((n as u64, n as u64)),
				"{label} {n}"
			);
			assert!(
				seen.windows(2).all(|w| w[0].done <= w[1].done),
				"{label}: progress goes back"
			);
			assert_eq!(sim.file(&path).as_deref(), Some(&data(n)[..]), "{label} {n}");
			let back = dev
				.read_file(&path, &mut |_| {})
				.unwrap_or_else(|e| panic!("{label} {n}: {e}"));
			assert_eq!(back, data(n), "{label} {n}");
			let st = dev.stat(&path).unwrap();
			assert_eq!(
				(st.kind, st.size, st.name.as_str()),
				(EntryKind::File, n as u64, path.rsplit('/').next().unwrap())
			);
		}
		let listed = dev.list_dir(T).unwrap();
		assert_eq!(listed.len(), sizes.len(), "{label}");
		assert!(listed.iter().all(|e| e.kind == EntryKind::File));
		let root = dev.list_dir("/").unwrap();
		assert!(
			root.iter().any(|e| e.name == T[1..] && e.kind == EntryKind::Directory),
			"{label}"
		);
		assert_eq!(dev.stat("/").unwrap().kind, EntryKind::Directory);

		// Rename and move.
		dev.create_dir(&format!("{T}/sub")).unwrap();
		dev.rename(&format!("{T}/f1.tns"), &format!("{T}/sub/moved.tns"))
			.unwrap();
		assert_eq!(sim.file(&format!("{T}/sub/moved.tns")), Some(data(1)), "{label}");
		assert!(matches!(dev.stat(&format!("{T}/f1.tns")), Err(Error::NotFound(_))));
		assert!(matches!(
			dev.rename(&format!("{T}/f0.tns"), &format!("{T}/f253.tns")),
			Err(Error::AlreadyExists(p)) if p.ends_with("f253.tns")
		));
		assert!(matches!(
			dev.rename(&format!("{T}/nope.tns"), &format!("{T}/x.tns")),
			Err(Error::NotFound(_))
		));
		assert!(matches!(
			dev.rename(&format!("{T}/f0.tns"), &format!("{T}/missing/x.tns")),
			Err(Error::NotFound(_))
		));
		assert!(matches!(
			dev.rename(T, &format!("{T}/sub/inside")),
			Err(Error::InvalidPath(_))
		));
		dev.rename(&format!("{T}/sub"), &format!("{T}/sub2")).unwrap();
		assert_eq!(dev.stat(&format!("{T}/sub2")).unwrap().kind, EntryKind::Directory);

		// Copy never overwrites unless asked.
		dev.copy_file(&format!("{T}/f254.tns"), &format!("{T}/copy.tns"), false)
			.unwrap();
		assert_eq!(sim.file(&format!("{T}/copy.tns")), Some(data(254)), "{label}");
		assert!(matches!(
			dev.copy_file(&format!("{T}/f255.tns"), &format!("{T}/copy.tns"), false),
			Err(Error::AlreadyExists(_))
		));
		assert_eq!(
			sim.file(&format!("{T}/copy.tns")),
			Some(data(254)),
			"{label}: copy destroyed data"
		);
		dev.copy_file(&format!("{T}/f255.tns"), &format!("{T}/copy.tns"), true)
			.unwrap();
		assert_eq!(sim.file(&format!("{T}/copy.tns")), Some(data(255)), "{label}");
		assert!(matches!(
			dev.copy_file(&format!("{T}/sub2"), &format!("{T}/c.tns"), false),
			Err(Error::IsDirectory(_))
		));
		assert!(matches!(
			dev.copy_file(&format!("{T}/copy.tns"), &format!("{T}/COPY.tns"), true),
			Err(Error::InvalidPath(_))
		));
		assert!(matches!(
			dev.copy_file(&format!("{T}/no.tns"), &format!("{T}/c.tns"), false),
			Err(Error::NotFound(_))
		));

		// Error paths.
		assert!(matches!(
			dev.read_file(&format!("{T}/none.tns"), &mut |_| {}),
			Err(Error::NotFound(_))
		));
		assert!(matches!(
			dev.write_file(&format!("{T}/no/dir.tns"), b"x", &mut |_| {}),
			Err(Error::NotFound(_))
		));
		assert!(matches!(
			dev.write_file(&format!("{T}/f0.tns/x.tns"), b"x", &mut |_| {}),
			Err(Error::NotDirectory(_))
		));
		assert!(matches!(
			dev.write_file(&format!("{T}/sub2"), b"x", &mut |_| {}),
			Err(Error::IsDirectory(_))
		));
		assert!(
			matches!(
				dev.write_file(&format!("{T}/notes.txt"), b"x", &mut |_| {}),
				Err(Error::InvalidPath(_))
			),
			"{label}"
		);
		assert!(matches!(
			dev.delete_file(&format!("{T}/none.tns")),
			Err(Error::NotFound(_))
		));
		assert!(
			matches!(dev.delete_file(&format!("{T}/sub2")), Err(Error::IsDirectory(_))),
			"{label}"
		);
		assert!(matches!(dev.list_dir(&format!("{T}/none")), Err(Error::NotFound(_))));
		assert!(matches!(dev.create_dir(&format!("{T}/a/b")), Err(Error::NotFound(_))));
		assert!(matches!(dev.delete_dir(&format!("{T}/none")), Err(Error::NotFound(_))));
		assert!(matches!(dev.delete_dir(T), Err(Error::NotEmpty(_))), "{label}");

		// Clean up everything; the folder is gone afterwards.
		for e in dev.list_dir(&format!("{T}/sub2")).unwrap() {
			dev.delete_file(&format!("{T}/sub2/{}", e.name)).unwrap();
		}
		dev.delete_dir(&format!("{T}/sub2")).unwrap();
		for e in dev.list_dir(T).unwrap() {
			dev.delete_file(&format!("{T}/{}", e.name)).unwrap();
		}
		dev.delete_dir(T).unwrap();
		assert!(matches!(dev.stat(T), Err(Error::NotFound(_))), "{label}");
		assert_eq!(sim.reboot_count(), 0, "{label}");
	}
}

#[test]
fn keys_are_paced_like_ti_on_every_profile() {
	for p in profiles() {
		let label = format!("{:?} config {}", p.model, p.usb_config);
		let (sim, mut dev) = connect(p);
		let (start, wall) = (sim.now(), std::time::Instant::now());
		// The burst that restarted a CX II-T: 50 keys in one call.
		dev.send_keys(&[keys::ONE; 50])
			.unwrap_or_else(|e| panic!("{label}: {e}"));
		// The next program to open the handheld presses a key at once.
		drop(dev);
		let mut dev = Device::connect_with(sim.reopen().unwrap(), opts()).unwrap();
		dev.send_key(keys::TWO).unwrap();
		assert_eq!((sim.key_bursts(), sim.keys().len()), (0, 51), "{label}");
		assert!(sim.now() - start >= nspire_link::KEY_PAUSE * 50, "{label}");
		assert!(
			wall.elapsed() < Duration::from_secs(5),
			"{label}: the pause must go through Transport::sleep"
		);
	}
}

/// What the Wine bridge paces: exactly the OUT transfers that carry a key, in both framings.
#[test]
fn key_transfers_are_recognised_in_both_framings() {
	for p in profiles() {
		let label = format!("{:?} config {}", p.model, p.usb_config);
		let (sim, mut dev) = connect(p);
		dev.echo(&[0x08; 26]).unwrap();
		dev.list_dir("/").unwrap();
		sim.clear_frames();
		dev.send_keys(&[keys::ONE, keys::TWO]).unwrap();
		dev.echo(&[0x08; 26]).unwrap();
		let keys: usize = sim
			.frames()
			.iter()
			.filter(|f| f.direction == Direction::Out && nspire_link::is_key_transfer(dev.family(), &f.data))
			.count();
		assert_eq!(keys, 2, "{label}");
	}
	assert!(!nspire_link::is_key_transfer(Family::CxII, &[]));
}

#[test]
fn screenshot_keys_echo_every_profile() {
	for p in profiles() {
		let label = format!("{:?} config {}", p.model, p.usb_config);
		let (w, h) = (p.lcd_width, p.lcd_height);
		let (sim, mut dev) = connect(p);
		let screen = sim.visible_screen();
		let shot = dev.screenshot().unwrap_or_else(|e| panic!("{label}: {e}"));
		assert_eq!((shot.width, shot.height), (w, h), "{label}");
		assert_eq!(shot.rgb, screen.to_rgb(), "{label}");
		#[cfg(feature = "png")]
		assert!(shot.to_png().unwrap().starts_with(b"\x89PNG"));
		dev.send_key(keys::ESC).unwrap();
		dev.send_keys(&[keys::HOME, keys::ENTER]).unwrap();
		assert_eq!(sim.keys(), [keys::ESC, keys::HOME, keys::ENTER], "{label}");
		let max = if dev.family() == Family::CxII { 1440 } else { 254 };
		for n in [1usize, 5, 254, max] {
			assert_eq!(dev.echo(&data(n)).unwrap(), data(n), "{label} echo {n}");
		}
		assert!(matches!(dev.echo(&data(max + 1)), Err(Error::Unsupported(_))));
		assert!(matches!(dev.echo(&[]), Err(Error::Unsupported(_))));
	}
}

#[test]
fn os_install_every_profile() {
	for p in profiles() {
		let label = format!("{:?} config {}", p.model, p.usb_config);
		let image = os_image(&p, 10_000);
		let total = 2 * image.len() as u64;
		let (sim, mut dev) = connect(p);
		let mut seen = Vec::new();
		dev.install_os(&image, &mut |pr| seen.push(pr))
			.unwrap_or_else(|e| panic!("{label}: {e}"));
		assert_eq!(sim.installed_os_images(), std::slice::from_ref(&image), "{label}");
		assert_eq!(
			seen.last().map(|pr| (pr.done, pr.total)),
			Some((total, total)),
			"{label}"
		);
		assert!(seen.windows(2).all(|w| w[0].done <= w[1].done), "{label}");
		// The handheld reboots and re-enumerates: until then the next request reconnects (reset + handshake),
		// afterwards this handle is gone and a new open works.
		let after = dev.info();
		assert!(
			after.as_ref().map_or_else(is_disconnect, |_| true),
			"{label}: {after:?}"
		);
		sim.advance(Duration::from_secs(60));
		assert!(sim.is_present(), "{label}: back after the reboot");
		assert_eq!(sim.reboot_count(), 1, "{label}: the handheld rebooted into the new OS");
		let mut dev = Device::connect_with(sim.reopen().unwrap(), opts()).unwrap();
		assert!(!dev.info().unwrap().name.is_empty());
		assert!(
			matches!(dev.install_os(&data(5000), &mut |_| {}), Err(Error::Refused(m)) if m.contains("failed")),
			"{label}"
		);
		for (code, check) in [(0x80u8, "anti-downgrade"), (0x20, "not recognised"), (0x04, "failed")] {
			sim.set_os_install_refusal(Some(code));
			match dev.install_os(&image, &mut |_| {}) {
				Err(Error::Refused(m)) => assert!(m.contains(check), "{label}: {m}"),
				other => panic!("{label} code {code:02x}: {other:?}"),
			}
		}
		sim.set_os_install_refusal(None);
	}
}

#[test]
fn names_are_checked_before_sending() {
	for model in [Model::NspireCx2TCas, Model::NspireCxCas] {
		let (sim, mut dev) = connect(model.profile());
		sim.clear_frames();
		let crash = format!("/{}", "x".repeat(231));
		for bad in [
			crash.as_str(),
			"relative.tns",
			"/a:b.tns",
			"/a?.tns",
			"/a//b",
			"/a/",
			"/../x",
			"",
		] {
			assert!(matches!(dev.create_dir(bad), Err(Error::InvalidPath(_))), "{bad}");
			assert!(
				matches!(dev.write_file(bad, b"x", &mut |_| {}), Err(Error::InvalidPath(_))),
				"{bad}"
			);
			assert!(matches!(dev.list_dir(bad), Err(Error::InvalidPath(_))), "{bad}");
		}
		// Two paths that are each valid but together exceed the safe request size.
		let long_a = format!("/{}.tns", "a".repeat(150));
		let long_b = format!("/{}.tns", "b".repeat(150));
		assert!(matches!(dev.rename(&long_a, &long_b), Err(Error::InvalidPath(_))));
		assert!(sim.frames().is_empty(), "nothing reached the calculator");
		assert_eq!(sim.reboot_count(), 0);
		assert!(matches!(dev.delete_dir("/"), Err(Error::InvalidPath(_))));
		assert!(matches!(dev.delete_file("/"), Err(Error::IsDirectory(_))));
	}
}

#[test]
fn node_reset_is_answered_with_83() {
	let (sim, mut dev) = connect(Model::NspireCx2.profile());
	sim.request_node_reset();
	// The request that meets the reset is abandoned; the link stays up for the next one.
	assert!(matches!(dev.info(), Err(Error::Protocol(m)) if m.contains("abandoned")));
	assert_eq!(sim.node_resets(), 1);
	dev.info().expect("info after the node reset");
	assert_eq!(sim.reboot_count(), 0);
}

#[test]
fn exit_test_mode_is_never_written() {
	let (sim, mut dev) = connect(Model::NspireCx2TCas.profile());
	dev.create_dir(T).unwrap();
	dev.write_file(&format!("{T}/a.tns"), b"a", &mut |_| {}).unwrap();
	sim.clear_frames();
	for name in [
		"Exit Test Mode.tns",
		"EXIT TEST MODE.tns",
		"exit_test_mode.tns",
		"Exit Test Mode",
	] {
		let to = format!("{T}/{name}");
		let refused =
			|r: nspire_link::Result<()>| matches!(r, Err(Error::NotAllowed(m)) if m.contains("Press-to-Test"));
		assert!(refused(dev.write_file(&to, b"x", &mut |_| {})), "{name}");
		assert!(refused(dev.copy_file(&format!("{T}/a.tns"), &to, true)), "{name}");
		assert!(refused(dev.rename(&format!("{T}/a.tns"), &to)), "{name}");
	}
	assert!(sim.frames().is_empty(), "nothing reached the calculator");
	// Other names, and a folder of that name, still work.
	dev.write_file(&format!("{T}/Exit Test Mode 2.tns"), b"x", &mut |_| {})
		.unwrap();
	dev.create_dir(&format!("{T}/Exit Test Mode")).unwrap();
	assert!(nspire_link::path::is_exit_test_mode("Exit-Test-Mode.Tns"));
	assert!(!nspire_link::path::is_exit_test_mode("exit.tns"));
	assert!(!nspire_link::path::is_exit_test_mode(""));
}

#[test]
fn names_ignore_case() {
	for p in both() {
		let label = format!("{:?} config {}", p.model, p.usb_config);
		let (sim, mut dev) = connect(p);
		dev.create_dir("/Case").unwrap();
		dev.write_file("/Case/a.tns", b"lower", &mut |_| {}).unwrap();
		// A.tns would silently replace a.tns on the calculator: refused.
		let e = dev.write_file("/Case/A.tns", b"upper", &mut |_| {}).unwrap_err();
		assert!(
			matches!(&e, Error::AlreadyExists(m) if m.contains("a.tns")),
			"{label}: {e}"
		);
		assert_eq!(sim.file("/Case/a.tns").as_deref(), Some(&b"lower"[..]), "{label}");
		// The same name replaces, as documented.
		dev.write_file("/Case/a.tns", b"again", &mut |_| {}).unwrap();
		assert_eq!(sim.file("/Case/a.tns").as_deref(), Some(&b"again"[..]), "{label}");
		// Case-variant folders and renames are refused by the calculator itself; .TNS is refused too.
		assert!(
			matches!(dev.create_dir("/CASE"), Err(Error::AlreadyExists(_))),
			"{label}"
		);
		assert!(
			matches!(
				dev.write_file("/Case/b.TNS", b"x", &mut |_| {}),
				Err(Error::InvalidPath(_))
			),
			"{label}"
		);
		assert!(
			matches!(
				dev.copy_file("/Case/a.tns", "/Case/A.TNS", true),
				Err(Error::InvalidPath(_))
			),
			"{label}"
		);
	}
}

#[test]
fn timestamps() {
	let (sim, mut dev) = connect(Model::NspireCx2TCas.profile());
	sim.add_file("/up.tns", b"x").unwrap();
	assert_eq!(
		dev.stat("/up.tns").unwrap().modified,
		None,
		"seconds since reboot are not a date"
	);
	sim.set_timestamps(Timestamps::Calendar(1_763_400_000));
	dev.create_dir("/dated").unwrap();
	let m = dev.stat("/dated").unwrap().modified.expect("calendar time");
	let secs = m.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
	assert!((1_763_400_000..1_763_400_100).contains(&secs), "{secs}");
}

#[test]
fn transfer_dialogs_are_dismissed() {
	let (sim, mut dev) = connect(Model::NspireCx2TCas.profile());
	sim.add_file("/a.tns", b"one").unwrap();
	// Dismissal off: the dialog stays and no key is sent.
	dev.delete_file("/a.tns").unwrap();
	sim.advance(Duration::from_secs(1));
	assert_eq!(
		sim.dialog(),
		Some(Dialog::DocumentDeleted {
			folder: "/".into(),
			document: "a.tns".into()
		})
	);
	assert!(sim.keys().is_empty());
	dev.send_key(keys::ESC).unwrap();
	assert_eq!(sim.dialog(), None);
	drop(dev);
	// Dismissal on: each transfer's dialog is closed with exactly one Esc.
	let transport = sim.reopen().unwrap();
	let mut dev = Device::connect_with(
		transport,
		Options {
			dismiss_dialogs: true,
			..opts()
		},
	)
	.unwrap();
	let start = std::time::Instant::now();
	dev.write_file("/b.tns", b"two", &mut |_| {}).unwrap();
	assert_eq!((sim.dialog(), sim.keys().len()), (None, 2), "after PutFile");
	assert_eq!(dev.read_file("/b.tns", &mut |_| {}).unwrap(), b"two");
	assert_eq!((sim.dialog(), sim.keys().len()), (None, 3), "after GetFile");
	dev.delete_file("/b.tns").unwrap();
	assert_eq!((sim.dialog(), sim.keys().len()), (None, 4), "after DeleteFile");
	// No dialog follows these: no key is sent.
	dev.create_dir("/d").unwrap();
	dev.read_file("/missing.tns", &mut |_| {}).unwrap_err();
	sim.advance(Duration::from_secs(1));
	assert_eq!(sim.keys().len(), 4);
	assert!(sim.keys().iter().all(|k| *k == keys::ESC));
	assert!(
		start.elapsed() < Duration::from_secs(1),
		"waits must go through Transport::sleep"
	);
}

/// A stop that comes after the transfer succeeded waits until its dialog is closed, then holds again.
#[test]
fn a_stop_after_a_transfer_still_closes_its_dialog() {
	let (sim, dev) = connect(Model::NspireCx2TCas.profile());
	drop(dev);
	let mut dev = Device::connect_with(
		sim.reopen().unwrap(),
		Options {
			dismiss_dialogs: true,
			..opts()
		},
	)
	.unwrap();
	let stop = Arc::new(AtomicBool::new(false));
	let check = Arc::clone(&stop);
	dev.set_cancel(Some(Arc::new(move |_| check.load(Ordering::Relaxed))));
	let at_end = Arc::clone(&stop);
	dev.write_file("/b.tns", b"two", &mut |p| {
		if p.done == p.total {
			at_end.store(true, Ordering::Relaxed);
		}
	})
	.unwrap();
	sim.advance(Duration::from_secs(1));
	assert_eq!(sim.dialog(), None);
	assert_eq!(sim.keys(), vec![keys::ESC]);
	assert!(dev.list_dir("/").is_err(), "the caller's check holds again");
}

/// A stop that comes while an upload's data flows: once every chunk is out the handheld keeps the whole file,
/// so the upload ends with its final status and its dialog is closed, not left open for the caller's next keys.
#[test]
fn a_stop_during_an_upload_lets_it_finish() {
	let (sim, dev) = connect(Model::NspireCx2TCas.profile());
	drop(dev);
	let mut dev = Device::connect_with(
		sim.reopen().unwrap(),
		Options {
			dismiss_dialogs: true,
			..opts()
		},
	)
	.unwrap();
	// The handheld answers the end of an upload later than one stop poll.
	sim.set_put_latency(Duration::from_secs(1));
	let stop = Arc::new(AtomicBool::new(false));
	let check = Arc::clone(&stop);
	dev.set_cancel(Some(Arc::new(move |_| check.load(Ordering::Relaxed))));
	let flowing = Arc::clone(&stop);
	dev.write_file("/b.tns", &data(4000), &mut |p| {
		if p.done == 0 {
			flowing.store(true, Ordering::Relaxed);
		}
	})
	.unwrap();
	sim.advance(Duration::from_secs(1));
	assert_eq!(sim.file("/b.tns"), Some(data(4000)));
	assert_eq!(sim.dialog(), None);
	assert_eq!(sim.keys(), vec![keys::ESC]);
	assert!(dev.list_dir("/").is_err(), "the caller's check holds again");
}

/// A pause in the middle of an upload does not let a stop cut it off, whether the document is new or replaces one:
/// no handheld has shown what is left of either.
#[test]
fn a_stop_at_a_pause_in_an_upload_lets_it_finish() {
	for p in both() {
		for old in [None, Some(b"old")] {
			let (sim, mut dev) = connect(p.clone());
			if let Some(old) = old {
				sim.add_file("/b.tns", old).unwrap();
			}
			let stop = Arc::new(AtomicBool::new(false));
			let check = Arc::clone(&stop);
			dev.set_cancel(Some(Arc::new(move |_| check.load(Ordering::Relaxed))));
			dev.write_file("/b.tns", &data(20_000), &mut |p| {
				if p.done > 5000 && !stop.swap(true, Ordering::Relaxed) {
					sim.inject(Fault::DelayAcks {
						delay: Duration::from_secs(1),
						count: 1,
					});
				}
			})
			.unwrap();
			assert_eq!(sim.file("/b.tns"), Some(data(20_000)), "{:?} {old:?}", p.family());
			assert_eq!(sim.node_resets(), 0);
			assert!(dev.list_dir("/").is_err(), "the caller's check holds again");
		}
	}
}

/// A calculator that takes long to store a document is waited for, also by a caller with a check that never stops.
#[test]
fn a_check_that_does_not_stop_leaves_a_slow_upload_alone() {
	let (sim, mut dev) = connect(Model::NspireCx2TCas.profile());
	sim.set_put_latency(Duration::from_secs(20));
	dev.set_cancel(Some(Arc::new(|_| false)));
	dev.write_file("/b.tns", &data(4000), &mut |_| {}).unwrap();
	assert_eq!(sim.file("/b.tns"), Some(data(4000)));
}

/// Upload `/b.tns` with [`Device::set_stop_uploads`] and stop once `at` bytes are out; `then` runs at that moment.
/// Returns the error's text.
fn stop_upload(dev: &mut Device<SimCalculator>, at: u64, then: &dyn Fn()) -> String {
	let stop = Arc::new(AtomicBool::new(false));
	let s = Arc::clone(&stop);
	dev.set_stop_uploads(true);
	dev.set_cancel(Some(Arc::new(move |_| s.load(Ordering::Relaxed))));
	let e = dev
		.write_file("/b.tns", &data(100_000), &mut |p| {
			assert!(!stop.load(Ordering::Relaxed), "a chunk after the stop");
			if p.done >= at {
				stop.store(true, Ordering::Relaxed);
				then();
			}
		})
		.expect_err("stopped");
	dev.set_cancel(None);
	match e {
		Error::Transport(TransportError::Io(m)) => m,
		e => panic!("{e}"),
	}
}

/// An upload that may stop sends no more chunks and no status, only the session's end, as TI's software does. The
/// simulator then has no new document and still the old one, and the link goes on without a reset.
#[test]
fn a_stopped_upload_ends_its_session_and_nothing_else() {
	const HAS: fn(&[u8], [u8; 2]) -> bool = |d, two| d.windows(2).any(|w| w == two);
	for p in both() {
		for old in [None, Some(b"old".to_vec())] {
			// Before the first chunk, in the middle, and with two chunks to come (the last one is always sent).
			for at in [0, 50_000, 100_000 - 2 * p.chunk_size() as u64] {
				let sim = SimCalculator::new(p.clone());
				let options = Options {
					dismiss_dialogs: true,
					..opts()
				};
				let mut dev = Device::connect_with(sim.clone(), options).expect("handshake");
				if let Some(old) = &old {
					sim.add_file("/b.tns", old).unwrap();
				}
				let e = stop_upload(&mut dev, at, &|| sim.clear_frames());
				assert_eq!(e, "cancelled while waiting for the calculator");
				let out: Vec<Vec<u8>> = sim
					.frames()
					.into_iter()
					.filter(|f| f.direction == Direction::Out)
					.map(|f| f.data)
					.collect();
				let end = out.iter().position(|d| HAS(d, [0x40, 0xDE])).expect("a disconnect");
				assert!(
					out[..=end].iter().all(|d| d.len() < 64 && !HAS(d, [0xFF, 0x0D])),
					"{:02x?}",
					&out[..=end]
				);
				assert_eq!(sim.file("/b.tns"), old);
				assert_eq!((sim.dialog(), sim.reboot_count(), sim.node_resets()), (None, 0, 0));
				dev.write_file("/b.tns", &data(5000), &mut |_| {}).unwrap();
				assert_eq!(sim.file("/b.tns"), Some(data(5000)));
				assert_eq!((sim.dialog(), sim.reboot_count(), sim.node_resets()), (None, 0, 0));
			}
		}
	}
}

/// A calculator that keeps the partial file, or has given up the old one, is found out: the error says so.
#[test]
fn a_stopped_upload_says_what_it_left() {
	for p in both() {
		let (sim, mut dev) = connect(p);
		let e = stop_upload(&mut dev, 50_000, &|| {
			sim.add_file("/b.tns", &data(50_000)).unwrap();
		});
		assert!(e.contains("an incomplete /b.tns is on the calculator"), "{e}");
		// It is there now, so the next one replaces it.
		let e = stop_upload(&mut dev, 50_000, &|| {
			sim.add_file("/b.tns", &data(40_000)).unwrap();
		});
		assert!(e.contains("no longer has the old /b.tns"), "{e}");
		let e = stop_upload(&mut dev, 50_000, &|| {
			sim.with_fs(|fs| *fs = nspire_sim::Fs::new());
		});
		assert!(e.contains("no longer has the old /b.tns"), "{e}");
		// Silent from the stop on: nothing to look at, and no long wait.
		sim.add_file("/b.tns", b"old").unwrap();
		let from = std::cell::Cell::new(Duration::ZERO);
		let e = stop_upload(&mut dev, 50_000, &|| {
			sim.inject(Fault::Stall);
			from.set(sim.now());
		});
		assert!(e.contains("did not confirm /b.tns"), "{e}");
		assert!(
			sim.now() - from.get() < Duration::from_secs(8),
			"{:?}",
			sim.now() - from.get()
		);
	}
}

/// A stopped upload whose final status never comes still ends on silence, not after TI's 62 s.
#[test]
fn a_stopped_upload_without_its_final_status_ends_on_silence() {
	let (sim, mut dev) = connect(Model::NspireCx2TCas.profile());
	sim.set_put_latency(Duration::from_secs(50));
	let stop = Arc::new(AtomicBool::new(false));
	let check = Arc::clone(&stop);
	dev.set_cancel(Some(Arc::new(move |_| check.load(Ordering::Relaxed))));
	let flowing = Arc::clone(&stop);
	let start = sim.now();
	let e = dev
		.write_file("/b.tns", &data(4000), &mut |p| {
			if p.done == 0 {
				flowing.store(true, Ordering::Relaxed);
			}
		})
		.unwrap_err();
	assert!(
		matches!(&e, Error::Transport(TransportError::Io(m)) if m.contains("cancelled")),
		"{e}"
	);
	let waited = sim.now() - start;
	assert!(
		(Duration::from_secs(2)..Duration::from_secs(4)).contains(&waited),
		"waited {waited:?}"
	);
}

/// The slow answer can also be the ACK of the last chunk; a stop there lets the upload finish as well.
#[test]
fn a_stop_while_the_last_chunk_waits_for_its_ack_lets_the_upload_finish() {
	let (sim, mut dev) = connect(Model::NspireCx2TCas.profile());
	let stop = Arc::new(AtomicBool::new(false));
	let check = Arc::clone(&stop);
	dev.set_cancel(Some(Arc::new(move |_| check.load(Ordering::Relaxed))));
	let (flowing, arm) = (Arc::clone(&stop), sim.clone());
	// One chunk, so the first ACK is the last.
	dev.write_file("/b.tns", &data(200), &mut |p| {
		if p.done == 0 {
			arm.inject(Fault::DelayAcks {
				delay: Duration::from_secs(1),
				count: 1,
			});
			flowing.store(true, Ordering::Relaxed);
		}
	})
	.unwrap();
	assert_eq!(sim.file("/b.tns"), Some(data(200)));
}

#[test]
fn reconnect_after_reopen_and_restart() {
	let (sim, mut dev) = connect(Model::NspireCx2TCas.profile());
	dev.info().unwrap();
	// Another process resets the handheld behind our back: it restarts the handshake.
	sim.usb_reset().unwrap();
	let first = dev.info();
	assert!(first.is_ok() || matches!(first, Err(Error::Protocol(_))), "{first:?}");
	dev.info().unwrap();
	// An explicit reconnect.
	dev.reconnect().unwrap();
	dev.info().unwrap();
	// Opening without a reset finds a stale session: no handshake.
	let stale = sim.open().unwrap();
	assert!(matches!(
		Device::connect_with(stale, opts()),
		Err(Error::Transport(TransportError::Timeout))
	));
}

// ----- faults -----

fn both() -> [Profile; 3] {
	[
		Model::NspireCx2TCas.profile(),
		Model::NspireCx.profile(),
		Model::NspireCx2TCas.profile().with_usb_config(2),
	]
}

#[test]
fn lost_host_frames() {
	for p in both() {
		let label = format!("{:?} config {}", p.model, p.usb_config);
		let (sim, mut dev) = connect(p);
		sim.inject(Fault::Drop {
			dir: Direction::Out,
			count: 1,
		});
		// NNSE retransmits; classic has no retransmission, so the link breaks and the next request resets it.
		match dev.info() {
			Ok(_) => assert_eq!(dev.family(), Family::CxII, "{label}"),
			Err(e) => {
				assert_eq!(dev.family(), Family::Classic, "{label}: {e}");
				dev.info().unwrap_or_else(|e| panic!("{label}: recovery: {e}"));
			}
		}
		dev.write_file("/x.tns", &data(3000), &mut |_| {}).unwrap();
		assert_eq!(sim.file("/x.tns"), Some(data(3000)), "{label}");
	}
}

#[test]
fn lost_corrupt_duplicate_device_frames() {
	for fault in [
		Fault::Drop {
			dir: Direction::In,
			count: 1,
		},
		Fault::CorruptChecksum {
			dir: Direction::In,
			count: 1,
		},
		Fault::Duplicate {
			dir: Direction::In,
			count: 3,
		},
		Fault::Duplicate {
			dir: Direction::Out,
			count: 3,
		},
		Fault::Garbage { count: 2 },
		Fault::DelayAcks {
			delay: Duration::from_millis(1500),
			count: 2,
		},
		Fault::WithholdAcks { count: 1 },
	] {
		for p in both() {
			let label = format!("{:?} config {} {fault:?}", p.model, p.usb_config);
			let (sim, mut dev) = connect(p);
			sim.add_file("/in.tns", &data(4000)).unwrap();
			sim.set_seed(7);
			sim.inject(fault.clone());
			// Classic framing cannot recover from a lost frame in place; one retry after the reset suffices.
			let got = dev
				.read_file("/in.tns", &mut |_| {})
				.or_else(|_| dev.read_file("/in.tns", &mut |_| {}));
			assert_eq!(got.unwrap_or_else(|e| panic!("{label}: {e}")), data(4000), "{label}");
			let list = dev.list_dir("/").unwrap_or_else(|e| panic!("{label}: {e}"));
			assert_eq!(
				list.iter().filter(|e| e.name == "in.tns").count(),
				1,
				"{label}: duplicate entry"
			);
		}
	}
}

#[test]
fn lossy_link_still_transfers() {
	let (sim, mut dev) = connect(Model::NspireCx2TCas.profile());
	sim.set_seed(42);
	sim.inject(Fault::Lossy {
		dir: Direction::In,
		percent: 10,
	});
	sim.inject(Fault::Lossy {
		dir: Direction::Out,
		percent: 10,
	});
	let mut ok = 0;
	for i in 0..10 {
		let path = format!("/lossy{i}.tns");
		if dev.write_file(&path, &data(6000), &mut |_| {}).is_ok()
			&& dev.read_file(&path, &mut |_| {}).ok() == Some(data(6000))
		{
			ok += 1;
		}
	}
	sim.clear_faults();
	assert!(ok >= 8, "only {ok}/10 transfers survived 10% loss");
	dev.info().unwrap();
}

#[test]
fn unplug_at_every_phase() {
	let phases = [
		Phase::Request(0x4060),
		Phase::FileUpload,
		Phase::FileDownload,
		Phase::Screenshot,
		Phase::OsInstall,
		Phase::Request(0x4020),
	];
	for p in both() {
		for phase in phases {
			let label = format!("{:?} config {} {phase:?}", p.model, p.usb_config);
			let (sim, mut dev) = connect(p.clone());
			sim.add_file("/in.tns", &data(5000)).unwrap();
			sim.inject(Fault::DisconnectAt(phase));
			let start = std::time::Instant::now();
			// The OS install comes last: when it succeeds the handheld reboots.
			let first = dev
				.info()
				.and_then(|_| dev.write_file("/out.tns", &data(5000), &mut |_| {}))
				.and_then(|()| dev.read_file("/in.tns", &mut |_| {}))
				.and_then(|_| dev.screenshot())
				.and_then(|_| dev.install_os(&os_image(&p, 3000), &mut |_| {}))
				.expect_err(&label);
			assert!(start.elapsed() < Duration::from_secs(5), "{label}: not prompt");
			assert!(is_disconnect(&first), "{label}: {first}");
			assert!(sim.faults().is_empty(), "{label}: the fault did not fire");
			assert!(
				sim.file("/out.tns").is_none() || sim.file("/out.tns") == Some(data(5000)),
				"{label}: partial file"
			);
			// Plugged back in: a fresh open works.
			sim.plug();
			let mut dev = Device::connect_with(sim.reopen().unwrap(), opts()).unwrap();
			dev.info().unwrap_or_else(|e| panic!("{label}: after replug: {e}"));
		}
	}
}

#[test]
fn unplug_after_every_byte_count() {
	for p in both() {
		for limit in (0..9000u64).step_by(397) {
			let label = format!("{:?} config {} after {limit} bytes", p.model, p.usb_config);
			let (sim, mut dev) = connect(p.clone());
			sim.add_file("/in.tns", &data(3000)).unwrap();
			sim.inject(Fault::DisconnectAfterBytes(limit));
			let r = dev
				.write_file("/out.tns", &data(3000), &mut |_| {})
				.and_then(|()| dev.read_file("/in.tns", &mut |_| {}).map(drop))
				.and_then(|()| dev.screenshot().map(drop));
			match r {
				Ok(()) => {}
				Err(e) => assert!(is_disconnect(&e), "{label}: {e}"),
			}
		}
	}
}

#[test]
fn stalled_calculator_times_out_then_recovers() {
	for p in both() {
		let label = format!("{:?} config {}", p.model, p.usb_config);
		let (sim, mut dev) = connect(p);
		sim.inject(Fault::Stall);
		let e = dev.info().unwrap_err();
		assert!(matches!(e, Error::Transport(TransportError::Timeout)), "{label}: {e}");
		sim.clear_faults();
		dev.info().unwrap_or_else(|e| panic!("{label}: {e}"));
	}
}

/// Device service of the file requests.
const FILES: u16 = 0x4060;

fn slow_files(secs: u64) -> Fault {
	Fault::SlowReplies {
		service: FILES,
		delay: Duration::from_secs(secs),
		count: 1,
	}
}

/// TI's waits (§2.7): 62 s for a file reply, 152 s for the first data of a read. In simulated time.
#[test]
fn slow_file_replies_wait_as_long_as_ti() {
	for p in both() {
		let label = format!("{:?} config {}", p.model, p.usb_config);
		let (sim, mut dev) = connect(p);
		sim.add_file("/a.tns", &data(4000)).unwrap();
		let wall = std::time::Instant::now();
		sim.inject(slow_files(55));
		dev.list_dir("/").unwrap_or_else(|e| panic!("{label}: {e}"));

		let (start, arm) = (sim.now(), sim.clone());
		let got = dev.read_file("/a.tns", &mut |pr| {
			// The size has arrived; the next file message is the first data.
			if pr.done == 0 {
				arm.inject(slow_files(140));
			}
		});
		assert_eq!(got.unwrap_or_else(|e| panic!("{label}: {e}")), data(4000), "{label}");
		assert!(sim.now() - start >= Duration::from_secs(140), "{label}");

		sim.inject(slow_files(70));
		let e = dev.list_dir("/").unwrap_err();
		assert!(matches!(e, Error::Transport(TransportError::Timeout)), "{label}: {e}");
		assert!(
			wall.elapsed() < Duration::from_secs(5),
			"{label}: waits must pass in the transport's time"
		);
	}
}

/// TI resends an unacknowledged NNSE frame every 1.2 s for 60 s before it gives up (§5.5).
#[test]
fn unacknowledged_frames_are_resent_for_60_s() {
	let (sim, mut dev) = connect(Model::NspireCx2TCas.profile());
	sim.inject(Fault::Stall);
	sim.clear_frames();
	let start = sim.now();
	let e = dev.info().unwrap_err();
	assert!(matches!(e, Error::Transport(TransportError::Timeout)), "{e}");
	let elapsed = sim.now() - start;
	assert!(
		elapsed >= Duration::from_secs(59) && elapsed < Duration::from_secs(61),
		"{elapsed:?}"
	);
	let sends = sim.frames().iter().filter(|f| f.direction == Direction::Out).count();
	assert_eq!(sends, 50);
}

/// A handheld that stops answering mid-request is waited on once (152 s for the first data of a read), not
/// again for the session's disconnect (60 s of resends): the next request resets the link instead.
#[test]
fn a_missing_answer_is_waited_for_once() {
	for p in both() {
		let label = format!("{:?} config {}", p.model, p.usb_config);
		let (sim, mut dev) = connect(p);
		sim.add_file("/a.tns", &data(4000)).unwrap();
		let (start, arm) = (sim.now(), sim.clone());
		let e = dev
			.read_file("/a.tns", &mut |pr| {
				if pr.done == 0 {
					arm.inject(Fault::Stall);
				}
			})
			.unwrap_err();
		assert!(matches!(e, Error::Transport(TransportError::Timeout)), "{label}: {e}");
		let waited = sim.now() - start;
		assert!(waited < Duration::from_secs(155), "{label}: {waited:?}");
		sim.clear_faults();
		assert_eq!(dev.read_file("/a.tns", &mut |_| {}).unwrap(), data(4000), "{label}");
	}
}

/// A caller's cancel check ends a wait within a poll, in the transport's time; the next request gets its own
/// answer, never the late one; an OS installation ignores the check.
#[test]
fn a_cancelled_wait_ends_at_once() {
	for p in both() {
		let label = format!("{:?} config {}", p.model, p.usb_config);
		let (sim, mut dev) = connect(p.clone());
		sim.add_file("/a.tns", &data(10)).unwrap();
		sim.inject(slow_files(50));
		let polls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
		let counted = polls.clone();
		dev.set_cancel(Some(std::sync::Arc::new(move |quiet| {
			counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
			quiet >= Duration::from_secs(5)
		})));
		let start = sim.now();
		let e = dev.list_dir("/").unwrap_err();
		assert!(
			matches!(&e, Error::Transport(TransportError::Io(m)) if m.contains("cancelled")),
			"{label}: {e}"
		);
		let waited = sim.now() - start;
		assert!(
			waited >= Duration::from_secs(5) && waited < Duration::from_secs(6),
			"{label}: {waited:?}"
		);
		assert!(polls.load(std::sync::atomic::Ordering::SeqCst) >= 20, "{label}");

		dev.set_cancel(None);
		sim.add_file("/b.tns", &data(20)).unwrap();
		let names: Vec<String> = dev.list_dir("/").unwrap().into_iter().map(|e| e.name).collect();
		assert_eq!(names, ["a.tns", "b.tns"], "{label}");
		sim.advance(Duration::from_secs(60));
		assert_eq!(dev.stat("/b.tns").unwrap().size, 20, "{label}");

		dev.set_cancel(Some(std::sync::Arc::new(|_| true)));
		assert!(dev.info().is_err(), "{label}");
		let image = os_image(&p, 3000);
		dev.install_os(&image, &mut |_| {})
			.unwrap_or_else(|e| panic!("{label}: {e}"));
		assert_eq!(sim.installed_os_images(), vec![image], "{label}");
	}
}

/// The long waits only hold while the calculator is on the bus: one that leaves fails the request at once.
#[test]
fn a_vanished_calculator_fails_at_once() {
	for p in both() {
		let label = format!("{:?} config {}", p.model, p.usb_config);
		// While a slow reply is due.
		let (sim, mut dev) = connect(p.clone());
		sim.inject(slow_files(50));
		sim.set_auto_power_off(Some(Duration::from_secs(3)));
		let start = sim.now();
		let e = dev.list_dir("/").unwrap_err();
		assert!(is_disconnect(&e), "{label}: {e}");
		assert!(sim.now() - start < Duration::from_secs(5), "{label}");
		// While a frame waits for its ACK.
		let (sim, mut dev) = connect(p);
		sim.inject(Fault::Stall);
		sim.set_auto_power_off(Some(Duration::from_secs(1)));
		let start = sim.now();
		let e = dev.info().unwrap_err();
		assert!(is_disconnect(&e), "{label}: {e}");
		assert!(sim.now() - start < Duration::from_secs(2), "{label}");
	}
}

#[test]
fn storage_full() {
	for p in both() {
		let (sim, mut dev) = connect(p);
		sim.add_file("/a.tns", b"abc").unwrap();
		sim.inject(Fault::StorageFull);
		assert!(matches!(
			dev.write_file("/b.tns", b"x", &mut |_| {}),
			Err(Error::StorageFull)
		));
		assert!(matches!(
			dev.copy_file("/a.tns", "/c.tns", false),
			Err(Error::StorageFull)
		));
		sim.clear_faults();
		dev.write_file("/b.tns", b"x", &mut |_| {}).unwrap();
	}
}

#[test]
fn open_refusals_surface_distinctly() {
	let sim = SimCalculator::new(Model::NspireCx2TCas.profile());
	sim.set_open_refusal(Some(nspire_sim::OpenRefusal::PermissionDenied));
	assert!(matches!(sim.reopen(), Err(TransportError::PermissionDenied(_))));
	sim.set_open_refusal(Some(nspire_sim::OpenRefusal::Busy));
	assert!(matches!(sim.reopen(), Err(TransportError::Busy(_))));
}

#[test]
fn bare_usb_needs_zero_length_packets() {
	// Without the transport's ZLP a 480-byte NavNet payload (512-byte NNSE frame) is lost; the library never
	// writes such frames unterminated through UsbTransport, and the simulator models the loss.
	let (sim, mut dev) = connect(Model::NspireCx2TCas.profile());
	sim.set_auto_zlp(false);
	let r = dev.echo(&data(480));
	assert!(r.is_err(), "an unterminated 512-byte frame must not get through: {r:?}");
}

// ----- regressions -----

/// Download `/big.tns` and stop once `at` bytes are here; `then` runs at that moment.
fn stop_download(dev: &mut Device<SimCalculator>, at: u64, then: &dyn Fn()) {
	let stop = Arc::new(AtomicBool::new(false));
	let s = Arc::clone(&stop);
	dev.set_cancel(Some(Arc::new(move |_| s.load(Ordering::Relaxed))));
	let e = dev
		.read_file("/big.tns", &mut |p| {
			assert!(!stop.load(Ordering::Relaxed), "a chunk after the stop");
			if p.done >= at {
				stop.store(true, Ordering::Relaxed);
				then();
			}
		})
		.expect_err("stopped");
	assert!(
		matches!(&e, Error::Transport(TransportError::Io(m)) if m.contains("cancelled")),
		"{e}"
	);
	dev.set_cancel(None);
}

/// A download that stops between two chunks leaves the calculator as a whole one does: the same requests afterwards
/// take the same frames (so no reset), no dialog stays open and nothing restarts.
#[test]
fn a_stopped_download_leaves_the_link_as_a_whole_one_does() {
	const SIZE: usize = 100_000;
	for p in both() {
		let frames_after = |stop_at: Option<usize>| {
			let sim = SimCalculator::new(p.clone());
			let options = Options {
				dismiss_dialogs: true,
				..opts()
			};
			let mut dev = Device::connect_with(sim.clone(), options).expect("handshake");
			sim.add_file("/big.tns", &data(SIZE)).unwrap();
			match stop_at {
				Some(at) => stop_download(&mut dev, at as u64, &|| {}),
				None => assert_eq!(dev.read_file("/big.tns", &mut |_| {}).unwrap().len(), SIZE),
			}
			assert_eq!(sim.dialog(), None);
			// The handheld reports a whole download to the host up to a second later.
			sim.advance(Duration::from_secs(2));
			dev.info().unwrap();
			sim.clear_frames();
			dev.info().unwrap();
			assert_eq!(dev.list_dir("/").unwrap().len(), 1);
			assert_eq!(dev.read_file("/big.tns", &mut |_| {}).unwrap(), data(SIZE));
			dev.write_file("/new.tns", &data(5000), &mut |_| {}).unwrap();
			assert_eq!(sim.file("/new.tns").unwrap(), data(5000));
			dev.screenshot().unwrap();
			assert_eq!((sim.dialog(), sim.reboot_count(), sim.node_resets()), (None, 0, 0));
			out_frames(&sim)
		};
		let whole = frames_after(None);
		// The first chunk, the middle, and with only the last chunk to come.
		for at in [1, SIZE / 2, SIZE - p.chunk_size()] {
			assert_eq!(frames_after(Some(at)), whole, "{:?} stopped at {at}", p.family());
		}
	}
}

/// A handheld that falls silent at the stop does not hold the caller; the next request resets the link and works.
#[test]
fn a_stopped_download_does_not_wait_for_a_silent_handheld() {
	for p in both() {
		let (sim, mut dev) = connect(p);
		sim.add_file("/big.tns", &data(100_000)).unwrap();
		let from = std::cell::Cell::new(Duration::ZERO);
		stop_download(&mut dev, 1, &|| {
			sim.inject(Fault::Stall);
			from.set(sim.now());
		});
		assert!(
			sim.now() - from.get() < Duration::from_secs(4),
			"{:?}",
			sim.now() - from.get()
		);
		sim.clear_faults();
		assert_eq!(dev.read_file("/big.tns", &mut |_| {}).unwrap(), data(100_000));
		assert_eq!(sim.reboot_count(), 0);
	}
}

fn out_frames(sim: &SimCalculator) -> usize {
	sim.frames().iter().filter(|f| f.direction == Direction::Out).count()
}

/// A longer folder path makes every path inside it longer: such a rename is refused before one passes the cap.
#[test]
fn a_folder_rename_that_pushes_a_path_inside_past_the_cap_is_refused() {
	for p in both() {
		let (sim, mut dev) = connect(p);
		let name = format!("{}.tns", "a".repeat(190));
		sim.add_file(&format!("/d/{name}"), b"x").unwrap();
		sim.add_file("/e/sub/f.tns", b"y").unwrap();
		// Not longer: no listing, as many transfers as a document's rename.
		sim.clear_frames();
		dev.rename("/e/sub/f.tns", "/e/sub/g.tns").unwrap();
		let document = out_frames(&sim);
		sim.clear_frames();
		dev.rename("/e/sub", "/e/suc").unwrap();
		assert_eq!(out_frames(&sim), document);
		// Longer, and the path inside stays within the cap (198 bytes).
		dev.rename("/d", "/dd").unwrap();
		assert!(sim.file(&format!("/dd/{name}")).is_some());
		// 202 bytes inside: refused, nothing renamed.
		let e = dev.rename("/dd", "/dddddd").unwrap_err();
		assert!(matches!(&e, Error::InvalidPath(m) if m.contains("202 bytes")), "{e}");
		assert!(sim.file(&format!("/dd/{name}")).is_some());
		assert!(matches!(dev.stat("/dddddd"), Err(Error::NotFound(_))));
	}
}

#[test]
fn rename_into_itself_through_a_case_variant_is_refused_locally() {
	for p in both() {
		let (sim, mut dev) = connect(p);
		dev.create_dir("/Docs").unwrap();
		sim.clear_frames();
		assert!(matches!(dev.rename("/Docs", "/docs/Sub"), Err(Error::InvalidPath(_))));
		assert!(sim.frames().is_empty(), "nothing reaches the handheld");
	}
}

#[test]
fn a_huge_timeout_does_not_overflow() {
	let sim = SimCalculator::new(Model::NspireCx2TCas.profile());
	let mut dev = Device::connect_with(
		sim,
		Options {
			timeout: Duration::MAX,
			..opts()
		},
	)
	.unwrap();
	dev.info().unwrap();
}

#[test]
fn a_failed_install_after_acceptance_never_resets_the_handheld() {
	let p = Model::NspireCx2TCas.profile();
	let image = os_image(&p, 20_000);
	let (sim, mut dev) = connect(p);
	let stall = sim.clone();
	let mut chunks = 0;
	let r = dev.install_os(&image, &mut |pr| {
		if pr.done > 0 && pr.done < pr.total / 2 {
			chunks += 1;
			// The header verdict (after the second chunk, §13) has been read by now: the image was accepted.
			if chunks == 6 {
				stall.inject(Fault::Stall);
			}
		}
	});
	assert!(r.is_err(), "{r:?}");
	let frames = sim.frames().len();
	assert!(is_disconnect(&dev.info().unwrap_err()));
	assert!(matches!(dev.reconnect(), Err(Error::Refused(_))));
	assert_eq!(sim.frames().len(), frames, "no handshake, no reset");
}

/// The user changes the screen while a document uploads.
fn upload_while_in_use(p: Profile) -> SimCalculator {
	let sim = SimCalculator::new(p);
	let mut dev = Device::connect_with(
		sim.clone(),
		Options {
			dismiss_dialogs: true,
			..opts()
		},
	)
	.expect("handshake");
	let user = sim.clone();
	let mut used = false;
	dev.write_file("/a.tns", &data(30_000), &mut |pr| {
		if !used && pr.done > 0 && pr.done < pr.total {
			used = true;
			let mut s = user.screen();
			s.data.iter_mut().for_each(|b| *b = !*b);
			user.set_screen(s);
		}
	})
	.expect("upload");
	sim.advance(Duration::from_secs(2));
	sim
}

#[test]
fn screen_changes_during_a_transfer_are_not_dismissed() {
	// Classic OS: no transfer dialogs, so no screenshots and no keys at all.
	assert!(upload_while_in_use(Model::NspireCx.profile()).keys().is_empty());
	// OS 6: only the dialog that follows the transfer gets its Esc.
	let sim = upload_while_in_use(Model::NspireCx2TCas.profile());
	assert_eq!((sim.dialog(), sim.keys()), (None, vec![keys::ESC]));
}

#[test]
fn a_folder_too_deep_is_reported_as_such() {
	// Classic OS 1.x allows one folder level; the handheld answers FF 14, TI's "folder depth" error.
	let os17 = nspire_link::Version {
		major: 1,
		minor: 7,
		patch: 0,
		build: 2741,
	};
	let (_sim, mut dev) = connect(Model::NspireCasClickpad.profile().with_os(os17));
	dev.create_dir("/A").expect("mkdir");
	let e = dev.create_dir("/A/B").expect_err("second level");
	assert!(matches!(&e, Error::InvalidPath(m) if m.contains("too deep")), "{e}");
}
