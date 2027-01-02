//! Realistic sessions against every model profile, in the framing each one speaks, plus the CX II in USB
//! configuration 2 (classic framing).

mod common;

use std::time::Duration;

use common::{Host, HostError, T};
use nspire_link::{Family, Version, keys};
use nspire_sim::screen::rle_decode;
use nspire_sim::{Dialog, Direction, Fault, Model, Profile, os_image};

fn full_session(profile: Profile) {
	let label = format!("{:?} cfg {}", profile.model, profile.usb_config);
	let mut h = Host::connect(profile.clone());
	let cx2 = profile.model.is_cx2();

	// Device information.
	let rec = h.info(0x01).expect("info 01");
	assert_eq!(rec.len(), if cx2 { 111 } else { 110 }, "{label}");
	let r = &rec[1..];
	assert_eq!(u16::from_be_bytes([r[58], r[59]]), 320, "{label}");
	assert_eq!(u16::from_be_bytes([r[60], r[61]]), 240, "{label}");
	assert_eq!(r[62], profile.lcd_bpp, "{label}");
	assert_eq!(r[64], profile.hw_type, "{label}");
	assert_eq!(r[33], u8::from(profile.charging), "{label}");
	let id = &r[82..r.len() - 1];
	assert_eq!(id, profile.device_id.as_bytes(), "{label}");
	assert_eq!(&r[82..84], format!("{:02X}", profile.product_id).as_bytes(), "{label}");
	let name = h.info(0x02).expect("info 02");
	assert_eq!(&name[1..name.len() - 1], profile.name.as_bytes(), "{label}");
	let ext = h.info(0x03).expect("info 03");
	assert_eq!(
		ext[1..],
		*format!(".tns\0{}\0", profile.os_extension).as_bytes(),
		"{label}"
	);
	assert_eq!(h.info(0x09).expect("unknown record"), [0x09], "{label}");
	if cx2 {
		assert_eq!(
			h.info(0x04).expect("info 04")[1..5],
			[0x02, 0x04, 100, u8::from(profile.charging)],
			"{label}"
		);
		assert_eq!(h.info(0x08).expect("info 08"), [0x08, 0, 0, 0, 1], "{label}");
	} else {
		assert_eq!(h.info(0x04).expect("info 04"), [0x04], "{label}");
	}

	// Echo, up to the largest packet the framing allows.
	for len in [5usize, 36, 253, 254] {
		let data: Vec<u8> = (0..len).map(|i| i as u8).collect();
		assert_eq!(h.request(0x4002, &data).expect("echo"), data, "{label} echo {len}");
	}
	if cx2 {
		let big: Vec<u8> = (0..if h.family == Family::CxII { 1440 } else { 300 })
			.map(|i| i as u8)
			.collect();
		assert_eq!(h.request(0x4002, &big).expect("big echo"), big, "{label}");
	}
	h.disconnect(0x4002).expect("disconnect");

	// Files.
	let doc: Vec<u8> = (0..3000u32).map(|i| (i * 31 % 251) as u8).collect();
	h.simple(0x0A, 0x03, &["/Work"]).expect("mkdir");
	h.put("/Work/doc.tns", &doc).expect("put");
	h.put("/empty.tns", &[]).expect("put empty");
	assert_eq!(h.get("/Work/doc.tns").expect("get"), doc, "{label}");
	assert_eq!(h.get("/empty.tns").expect("get empty"), Vec::<u8>::new(), "{label}");
	h.drain(Duration::from_secs(3));
	let (size, _, dir) = h.stat("/Work/doc.tns").expect("stat");
	assert_eq!((size, dir), (3000, false), "{label}");
	assert_eq!(h.stat("/").expect("stat /"), (0, 0, true), "{label}");
	let listing = h.list("/").expect("list");
	assert!(listing.iter().any(|e| e.0 == "Work" && e.1), "{label} {listing:?}");
	h.simple(0x0C, 0x01, &["/Work/doc.tns", "/copy.tns"]).expect("copy");
	h.simple(0x21, 0x01, &["/copy.tns", "/Work/moved.tns"]).expect("rename");
	assert_eq!(h.sim.file("/Work/moved.tns"), Some(doc.clone()), "{label}");
	let quirks = profile.quirks;
	let rmdir = h.simple(0x0B, 0x03, &["/Work"]);
	if quirks.recursive_delete_folder {
		assert_eq!(rmdir, Ok(()), "{label}");
		assert!(!h.sim.with_fs(|fs| fs.exists("/Work/doc.tns")), "{label}");
	} else {
		assert_eq!(rmdir, Err(HostError::Status(0x18)), "{label}");
		assert_eq!(
			h.simple(0x09, 0x01, &["/Work"]),
			Err(HostError::Status(0x0C)),
			"{label}"
		);
		h.simple(0x09, 0x01, &["/Work/doc.tns"]).expect("delete");
		h.simple(0x09, 0x01, &["/Work/moved.tns"]).expect("delete");
		h.simple(0x0B, 0x03, &["/Work"]).expect("rmdir");
	}
	h.sim.advance(Duration::from_millis(400));
	if quirks.transfer_dialogs {
		// The last transfer's dialog replaced the earlier ones.
		assert_eq!(
			h.sim.dialog(),
			Some(Dialog::DocumentDeleted {
				folder: "/Work".into(),
				document: "moved.tns".into(),
			}),
			"{label}"
		);
	} else {
		assert_eq!(h.sim.dialog(), None, "{label}");
	}

	// Screenshot: the RLE decodes to exactly what the screen shows.
	let (header, rle) = h.screenshot().expect("screenshot");
	let shown = h.sim.visible_screen();
	assert_eq!(
		u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize,
		rle.len()
	);
	assert_eq!(
		header[4..14],
		[0, 0, 0, 0, 0x01, 0x40, 0x00, 0xF0, profile.lcd_bpp, 0],
		"{label}"
	);
	assert_eq!(
		rle_decode(&rle, shown.unit(), shown.data.len()),
		Some(shown.data),
		"{label}"
	);

	// Esc closes the dialog.
	h.key(keys::ESC).expect("key");
	assert_eq!(h.sim.dialog(), None, "{label}");
	assert_eq!(h.sim.keys(), [keys::ESC], "{label}");

	// OS installation of the model's own image; the handheld reboots and leaves the bus.
	let v = Version {
		major: 9,
		minor: 1,
		patch: 0,
		build: 7,
	};
	let progress = h
		.install_os(&os_image(&profile.os_extension, v, 4000))
		.expect("install");
	assert_eq!(progress.last().copied(), Some(if cx2 { 101 } else { 100 }), "{label}");
	h.drain(Duration::from_secs(2));
	assert_eq!(h.sim.reboot_count(), 1, "{label}");
	assert!(!h.sim.is_present(), "{label}");
	h.sim.advance(Duration::from_secs(30));
	assert_eq!(h.sim.os_version(), v, "{label}");
	let mut h2 = Host::new(h.sim.reopen().expect("reopen"));
	h2.handshake().expect("handshake after reboot");
	assert_eq!(&h2.info(0x01).expect("info")[37..41], [9, 10, 0, 7], "{label}");
}

macro_rules! every_model {
	($($name:ident => $model:expr),* $(,)?) => {
		$(#[test] fn $name() { full_session($model.profile()); })*
	};
}

every_model! {
	nspire_clickpad => Model::NspireClickpad,
	nspire_cas_clickpad => Model::NspireCasClickpad,
	nspire_touchpad => Model::NspireTouchpad,
	nspire_cas_touchpad => Model::NspireCasTouchpad,
	nspire_cx => Model::NspireCx,
	nspire_cx_cas => Model::NspireCxCas,
	nspire_cx_c => Model::NspireCxC,
	nspire_cx_cas_c => Model::NspireCxCasC,
	nspire_cm_c => Model::NspireCmC,
	nspire_cm_cas_c => Model::NspireCmCasC,
	nspire_cx2 => Model::NspireCx2,
	nspire_cx2_cas => Model::NspireCx2Cas,
	nspire_cx2_t => Model::NspireCx2T,
	nspire_cx2_t_cas => Model::NspireCx2TCas,
	nspire_cx2_c_cas => Model::NspireCx2CCas,
}

#[test]
fn every_cx2_model_in_configuration_two() {
	for m in Model::ALL.into_iter().filter(|m| m.is_cx2()) {
		full_session(m.profile().with_usb_config(2));
	}
}

#[test]
fn classic_os_1x_quirks() {
	let os17 = Version {
		major: 1,
		minor: 7,
		patch: 0,
		build: 2741,
	};
	let mut h = Host::connect(Model::NspireCasClickpad.profile().with_os(os17));
	h.simple(0x0A, 0x03, &["/A"]).expect("mkdir");
	// One folder level only.
	assert_eq!(h.simple(0x0A, 0x03, &["/A/B"]), Err(HostError::Status(0x14)));
	h.put("/A/f.tns", b"x").expect("put");
	// DeleteFolder is recursive.
	h.simple(0x0B, 0x03, &["/A"]).expect("rmdir");
	assert!(h.sim.with_fs(|fs| fs.walk().is_empty()));
	// No dialogs on old OSes.
	h.put("/g.tns", b"x").expect("put");
	h.simple(0x09, 0x01, &["/g.tns"]).expect("delete");
	h.sim.advance(Duration::from_secs(1));
	assert_eq!(h.sim.dialog(), None);
}

#[test]
fn classic_login_per_os_version() {
	let os = |minor| Version {
		major: 1,
		minor,
		patch: 0,
		build: 0,
	};
	for (minor, expect_login, expect_disconnect) in [(1, false, false), (2, true, false), (4, true, true)] {
		let mut h = Host::connect(Model::NspireClickpad.profile().with_os(os(minor)));
		h.drain(Duration::from_secs(5));
		let login = h
			.seen
			.iter()
			.find(|p| p.dst_sid == 0x4050 && p.data == [2, 0, 0, 0, 0, 0]);
		assert_eq!(login.is_some(), expect_login, "OS 1.{minor}");
		let close = h.seen.iter().find(|p| p.src_sid == 0x40DE && p.dst_sid == 0x4050);
		assert_eq!(close.is_some(), expect_disconnect, "OS 1.{minor}");
		if let (Some(l), Some(c)) = (login, close) {
			assert_eq!(c.data, l.src_sid.to_be_bytes());
		}
		// The link still works after the host NACKed/ACKed them.
		assert_eq!(h.request(0x4002, b"ping").expect("echo"), b"ping");
	}
}

#[test]
fn cx2_never_sends_login() {
	let mut h = Host::connect(Profile::cx2_t_cas().with_usb_config(2));
	h.drain(Duration::from_secs(6));
	assert!(h.seen.is_empty());
}

#[test]
fn timestamps_are_seconds_since_reboot_or_calendar() {
	let mut h = Host::connect(Profile::cx2_t_cas());
	h.sim.advance(Duration::from_secs(100));
	h.put("/a.tns", b"1").expect("put");
	let (_, mtime, _) = h.stat("/a.tns").expect("stat");
	assert!((3700..3710).contains(&mtime), "{mtime}");
	h.sim.set_timestamps(nspire_sim::Timestamps::Calendar(1_700_000_000));
	h.put("/b.tns", b"1").expect("put");
	let (_, mtime, _) = h.stat("/b.tns").expect("stat");
	assert!(mtime > 1_700_000_000);
}

#[test]
fn listing_protocol_errors() {
	let mut h = Host::connect(Profile::cx2_t_cas());
	assert_eq!(h.request(0x4060, &[0x0E]).expect("next"), [0xFF, 0x10]);
	assert_eq!(h.request(0x4060, &[0x0F]).expect("done"), [0xFF, 0x10]);
	assert_eq!(h.list("/nope"), Err(HostError::Status(0x0A)));
	h.sim.add_file("/f.tns", b"x").expect("setup");
	assert_eq!(h.list("/f.tns"), Err(HostError::Status(0x0A)));
	assert_eq!(h.list("/").expect("list").len(), 1);
	// Unpadded and empty paths.
	assert_eq!(h.request(0x4060, &[0x0D, b'/', 0]).expect("init"), [0xFF, 0x0F]);
	assert_eq!(
		h.request(0x4060, &[0x20, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0])
			.expect("attr"),
		[0xFF, 0x0F]
	);
	// Unknown command: no reply at all.
	h.send(0x4060, &[0x42, 0x01]).expect("send");
	assert_eq!(h.recv(Duration::from_secs(1)), Err(HostError::Timeout));
}

#[test]
fn file_name_rules() {
	let mut h = Host::connect(Profile::cx2_t_cas());
	assert_eq!(h.put("/a.txt", b"x"), Err(HostError::Status(0x15)));
	assert_eq!(h.put("/a:b.tns", b"x"), Err(HostError::Status(0x16)));
	assert_eq!(h.put("/a?.tns", b"x"), Err(HostError::Status(0x16)));
	assert_eq!(h.simple(0x0A, 0x03, &["/x:y"]), Err(HostError::Status(0x16)));
	h.put("/zażółć ü.tns", b"x").expect("utf-8 name");
	assert!(h.list("/").expect("list").iter().any(|e| e.0 == "zażółć ü.tns"));
	let long = |n: usize| format!("/{}.tns", "a".repeat(n - 5));
	h.put(&long(220), b"x").expect("220-byte path");
	assert_eq!(h.put(&long(247), b"x"), Err(HostError::Status(0x13)));
	assert_eq!(h.put(&long(252), b"x"), Err(HostError::Status(0x13)));
	assert_eq!(h.put(&long(260), b"x"), Err(HostError::Status(0x07)));
	h.simple(0x0A, 0x03, &[&format!("/{}", "d".repeat(219))])
		.expect("220-byte folder path");
	assert_eq!(
		h.simple(0x0A, 0x03, &[&format!("/{}", "d".repeat(259))]),
		Err(HostError::Status(0x07))
	);
	assert_eq!(h.simple(0x0A, 0x03, &["/zażółć ü.tns"]), Err(HostError::Status(0x12)));
	assert_eq!(h.simple(0x0A, 0x03, &["/no/sub"]), Err(HostError::Status(0x0A)));
	assert_eq!(h.simple(0x0B, 0x03, &["/missing"]), Err(HostError::Status(0x0A)));
	assert_eq!(h.simple(0x09, 0x01, &["/missing.tns"]), Err(HostError::Status(0x0A)));
	assert_eq!(h.get("/missing.tns"), Err(HostError::Status(0x0A)));
	assert_eq!(h.stat("/missing.tns"), Err(HostError::Status(0x0A)));
	assert_eq!(
		h.simple(0x21, 0x01, &["/missing.tns", "/b.tns"]),
		Err(HostError::Status(0x0A))
	);
	assert_eq!(
		h.simple(0x21, 0x01, &["/a.txt", "/b.tns"]),
		Err(HostError::Status(0x0A))
	);
	h.put("/c.tns", b"c").expect("put");
	h.put("/d.tns", b"d").expect("put");
	assert_eq!(
		h.simple(0x21, 0x01, &["/c.tns", "/d.tns"]),
		Err(HostError::Status(0x12))
	);
	assert_eq!(
		h.simple(0x21, 0x01, &["/c.tns", "/c.doc"]),
		Err(HostError::Status(0x15))
	);
	// Copy overwrites silently.
	h.simple(0x0C, 0x01, &["/c.tns", "/d.tns"]).expect("copy");
	assert_eq!(h.sim.file("/d.tns"), Some(b"c".to_vec()));
	h.simple(0x0A, 0x03, &["/F"]).expect("mkdir");
	assert_eq!(h.simple(0x0C, 0x01, &["/F", "/e.tns"]), Err(HostError::Status(0x15)));
	assert_eq!(
		h.simple(0x0C, 0x01, &["/missing.tns", "/e.tns"]),
		Err(HostError::Status(0x0A))
	);
	// Folders rename without an extension.
	h.simple(0x21, 0x01, &["/F", "/G"]).expect("rename folder");
	// Overwrite on put.
	h.put("/c.tns", b"new").expect("overwrite");
	assert_eq!(h.sim.file("/c.tns"), Some(b"new".to_vec()));
}

#[test]
fn put_into_missing_folder_wedges_the_session() {
	let mut h = Host::connect(Profile::cx2_t_cas());
	assert_eq!(h.put_keep("/nofolder/a.tns", b"data"), Err(HostError::Status(0x09)));
	// The file service ignores this client from now on.
	h.send(0x4060, &[0x0D, b'/', 0, 0, 0, 0, 0, 0, 0, 0]).expect("send");
	assert_eq!(h.recv(Duration::from_secs(2)), Err(HostError::Timeout));
	// A disconnect and a new client ID recover.
	h.disconnect(0x4060).expect("disconnect");
	assert_eq!(h.list("/").expect("list"), vec![]);
	// Zero-length upload into a missing folder: FF 09 straight after the 04.
	assert_eq!(h.put_keep("/nofolder/b.tns", b""), Err(HostError::Status(0x09)));
}

#[test]
fn new_folder_crash_reboots_the_handheld() {
	let mut h = Host::connect(Profile::cx2_t_cas());
	h.sim.add_file("/keep.tns", b"k").expect("setup");
	h.sim.advance(Duration::from_secs(500));
	let name = format!("/nspire-driver-test/{}", "x".repeat(231));
	assert_eq!(name.len(), 251);
	h.sim.add_dir("/nspire-driver-test").expect("setup");
	let r = h.simple(0x0A, 0x03, &[&name]);
	assert!(
		matches!(r, Err(HostError::Disconnected) | Err(HostError::Timeout)),
		"{r:?}"
	);
	assert_eq!(h.sim.reboot_count(), 1);
	assert!(!h.sim.is_present());
	h.sim.advance(Duration::from_secs(20));
	assert!(!h.sim.is_present(), "back only after ~25 s");
	h.sim.advance(Duration::from_secs(6));
	assert!(h.sim.is_present());
	// The clock restarted at the reboot: about 26 s now, not the ~4100 s it had before.
	assert!(h.sim.device_clock() < 60, "clock restarted: {}", h.sim.device_clock());
	let mut h2 = Host::new(h.sim.reopen().expect("reopen"));
	h2.handshake().expect("handshake");
	assert_eq!(h2.get("/keep.tns").expect("files survive"), b"k");
}

#[test]
fn a_key_burst_restarts_the_handheld() {
	for profile in [Profile::cx2_t_cas(), Model::NspireCx.profile()] {
		let label = format!("{:?}", profile.model);
		let mut h = Host::connect(profile);
		// Paced like TI's software: no burst.
		h.key(keys::ONE).expect("key");
		h.key(keys::TWO).expect("key");
		assert_eq!((h.sim.key_bursts(), h.sim.keys().len()), (0, 2), "{label}");
		// A key 100 ms after the previous one, in the same session: the handheld restarts and loses it.
		h.key_event(keys::THREE).expect("key");
		h.drain(Duration::from_millis(100));
		let r = h.key_event(keys::FOUR);
		assert!(
			matches!(r, Err(HostError::Disconnected | HostError::Timeout)),
			"{label}: {r:?}"
		);
		assert_eq!(h.sim.key_bursts(), 1, "{label}");
		assert_eq!(h.sim.keys(), [keys::ONE, keys::TWO, keys::THREE], "{label}");
		assert_eq!(h.sim.reboot_count(), 1, "{label}");
		assert!(!h.sim.is_present(), "{label}");
		// Back after the reboot, the next key is not a burst.
		h.sim.advance(Duration::from_secs(26));
		let mut h2 = Host::new(h.sim.reopen().expect("reopen"));
		h2.handshake().expect("handshake");
		h2.key(keys::FIVE).expect("key");
		assert_eq!(h.sim.key_bursts(), 1, "{label}");
	}
}

#[test]
fn os_install_refusals_and_bad_images() {
	let mut h = Host::connect(Profile::cx2_t_cas());
	let v = Version::default();
	// Another model's image: FF 04 once the header is checked.
	assert_eq!(h.install_os(&os_image(".tco2", v, 5000)), Err(HostError::Status(0x04)));
	h.disconnect(0x4080).expect("disconnect");
	h.sim.set_os_install_refusal(Some(0x80));
	assert_eq!(h.install_os(&os_image(".tcc2", v, 10)), Err(HostError::Status(0x80)));
	assert!(h.sim.installed_os_images().is_empty());
	assert_eq!(h.sim.reboot_count(), 0);
	// Classic: header accepted (FF 00) right after the first chunk.
	let mut c = Host::connect(Model::NspireCx.profile());
	assert_eq!(c.install_os(&os_image(".tcc", v, 600)), Err(HostError::Status(0x04)));
}

#[test]
fn transfer_dialogs_appear_late_and_replace_each_other() {
	let mut h = Host::connect(Profile::cx2_t_cas());
	let plain = h.sim.visible_screen();
	h.put("/a.tns", b"x").expect("put");
	// Not yet: the dialog appears about 250 ms after the final status.
	assert_eq!(h.sim.dialog(), None);
	h.sim.advance(Duration::from_millis(300));
	let received = Dialog::DocumentReceived {
		folder: "/".into(),
		document: "a.tns".into(),
	};
	assert_eq!(h.sim.dialog(), Some(received.clone()));
	let with_received = h.sim.visible_screen();
	assert_ne!(with_received, plain);
	// A GetFile dialog replaces it, after one frame without any dialog.
	assert_eq!(h.get("/a.tns").expect("get"), b"x");
	let mut states = vec![h.sim.dialog()];
	for _ in 0..40 {
		h.sim.advance(Duration::from_millis(10));
		if states.last() != Some(&h.sim.dialog()) {
			states.push(h.sim.dialog());
		}
	}
	let sent = Dialog::DocumentSent {
		folder: "/".into(),
		document: "a.tns".into(),
	};
	assert_eq!(states, [Some(received), None, Some(sent)]);
	h.drain(Duration::from_secs(2));
	assert_ne!(
		h.sim.visible_screen(),
		with_received,
		"different dialogs look different"
	);
	// Esc closes it; Esc without a dialog changes nothing.
	h.key(keys::ESC).expect("esc");
	assert_eq!(h.sim.visible_screen(), plain);
	h.key(keys::ESC).expect("esc");
	h.key(keys::HOME).expect("home");
	assert_eq!(h.sim.keys(), [keys::ESC, keys::ESC, keys::HOME]);
	// No dialog for folder, listing, attribute, info and screenshot requests.
	h.simple(0x0A, 0x03, &["/F"]).expect("mkdir");
	h.list("/").expect("list");
	h.stat("/a.tns").expect("stat");
	h.info(1).expect("info");
	h.screenshot().expect("shot");
	h.sim.advance(Duration::from_secs(1));
	assert_eq!(h.sim.dialog(), None);
	// The screenshot shows the dialog once it is up.
	h.simple(0x09, 0x01, &["/a.tns"]).expect("delete");
	h.sim.advance(Duration::from_millis(400));
	let (_, rle) = h.screenshot().expect("shot");
	let shown = h.sim.visible_screen();
	assert_ne!(shown, plain);
	assert_eq!(rle_decode(&rle, shown.unit(), shown.data.len()), Some(shown.data));
}

#[test]
fn screenshot_while_classic_uses_253_byte_chunks() {
	let mut h = Host::connect(Model::NspireTouchpad.profile());
	let (header, rle) = h.screenshot().expect("shot");
	assert_eq!(header[12], 4);
	let chunks: Vec<usize> = h
		.seen
		.iter()
		.filter(|p| p.src_sid == 0x4024 && p.data[0] == 0x02)
		.map(|p| p.data.len())
		.collect();
	assert!(chunks[..chunks.len() - 1].iter().all(|&n| n == 254));
	assert_eq!(chunks.iter().map(|n| n - 1).sum::<usize>(), rle.len());
	let _ = T;
}

#[test]
fn names_are_case_insensitive_but_the_extension_is_not() {
	let mut h = Host::connect(Profile::cx2_t_cas());
	assert_eq!(h.put("/B.TNS", b"x"), Err(HostError::Status(0x15)));
	assert_eq!(h.put("/b.Tns", b"x"), Err(HostError::Status(0x15)));
	h.put("/a.tns", b"old").expect("put");
	// A case variant silently replaces the stored file, which keeps its name.
	h.put("/A.tns", b"new").expect("put case variant");
	let names: Vec<String> = h.list("/").expect("list").into_iter().map(|e| e.0).collect();
	assert_eq!(names, ["a.tns"]);
	assert_eq!(h.get("/A.TNS").expect("get"), b"new");
	h.drain(Duration::from_secs(2));
	h.simple(0x0A, 0x03, &["/Folder"]).expect("mkdir");
	assert_eq!(h.simple(0x0A, 0x03, &["/folder"]), Err(HostError::Status(0x12)));
	assert_eq!(
		h.simple(0x21, 0x01, &["/a.tns", "/A.tns"]),
		Err(HostError::Status(0x12))
	);
	assert_eq!(
		h.simple(0x21, 0x01, &["/FOLDER", "/fOLDER"]),
		Err(HostError::Status(0x12))
	);
	h.simple(0x21, 0x01, &["/A.TNS", "/FOLDER/b.tns"])
		.expect("move through case variants");
	assert_eq!(h.sim.file("/Folder/b.tns"), Some(b"new".to_vec()));
	assert_eq!(h.sim.file("/folder/b.tns"), None, "inspection is case-sensitive");
	assert_eq!(h.stat("/folder/B.tns").expect("stat").0, 3);
}

/// Send an OS image and read progress until 100 %, then call `at_100` (the host stops acknowledging, resets...).
fn install_until_100(h: &mut Host, at_100: impl FnOnce(&mut Host)) {
	let image = os_image(&h.sim.profile().os_extension, Version::default(), 3000);
	let mut cmd = vec![0x03];
	cmd.extend_from_slice(&(image.len() as u32).to_be_bytes());
	assert_eq!(h.request(0x4080, &cmd).expect("announce"), [0x04]);
	for part in image.chunks(h.chunk()) {
		let mut pkt = vec![0x05];
		pkt.extend_from_slice(part);
		h.send(0x4080, &pkt).expect("chunk");
	}
	loop {
		let p = h.recv(Duration::from_secs(5)).expect("progress");
		if p.data == [0x06, 100] {
			break;
		}
	}
	at_100(h);
}

#[test]
fn os_install_reboots_at_100_percent_without_further_acks() {
	for profile in [Profile::cx2_t_cas(), Model::NspireCx.profile()] {
		let mut h = Host::connect(profile);
		install_until_100(&mut h, |h| {
			// From here on nothing the host sends reaches the handheld: the 101 % frame is never ACKed.
			h.sim.inject(Fault::Drop {
				dir: Direction::Out,
				count: 1000,
			});
		});
		h.drain(Duration::from_secs(2));
		assert_eq!(h.sim.reboot_count(), 1);
		assert!(!h.sim.is_present());
		h.sim.advance(Duration::from_secs(30));
		assert!(h.sim.is_present());
	}
}

#[test]
fn os_install_reboot_survives_a_port_reset() {
	let mut h = Host::connect(Profile::cx2_t_cas());
	install_until_100(&mut h, |h| h.sim.usb_reset().expect("reset"));
	h.sim.advance(Duration::from_secs(1));
	assert_eq!(h.sim.reboot_count(), 1);
	assert!(!h.sim.is_present());
}
