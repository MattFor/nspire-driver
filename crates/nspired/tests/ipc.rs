//! The IPC server and client end to end against simulated calculators: every op, progress, large payloads,
//! concurrency, malformed and hostile clients, restarts and the `connect()` fallback.

#![allow(clippy::unwrap_used)]

mod common;

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

use common::{Harness, SimUsb, TestDir, WAIT};
use nspire_link::{Calculator, EntryKind, Error, Key, TransportError, keys};
use nspire_sim::{Model, os_image};
use nspired::proto::{self, MAX_JSON};
use nspired::{Client, ConnectError, DeviceEvent, DeviceState, Selector};
use serde_json::{Map, Value, json};

fn client(h: &Harness) -> Client {
	Client::open(&h.socket(), &Selector::Any).unwrap()
}

#[test]
fn every_op_end_to_end() {
	let h = Harness::start();
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	sim.add_file("/School/notes.tns", b"hello").unwrap();
	let mut c = client(&h);
	assert_eq!(c.device(), Some(sim.profile().device_id.as_str()));

	let info = c.info().unwrap();
	assert_eq!(
		(info.name.as_str(), info.lcd_width, info.lcd_height),
		(sim.profile().name.as_str(), 320, 240)
	);
	let root = c.list_dir("/").unwrap();
	assert!(
		root.iter()
			.any(|e| e.name == "School" && e.kind == EntryKind::Directory)
	);
	let st = c.stat("/School/notes.tns").unwrap();
	assert_eq!((st.kind, st.size), (EntryKind::File, 5));
	assert_eq!(c.read_file("/School/notes.tns", &mut |_| {}).unwrap(), b"hello");

	c.create_dir("/T").unwrap();
	c.write_file("/T/a.tns", b"abc", &mut |_| {}).unwrap();
	assert_eq!(sim.file("/T/a.tns").unwrap(), b"abc");
	c.copy_file("/T/a.tns", "/T/b.tns", false).unwrap();
	assert!(matches!(
		c.copy_file("/T/a.tns", "/T/b.tns", false),
		Err(Error::AlreadyExists(_))
	));
	c.write_file("/T/a.tns", b"new", &mut |_| {}).unwrap();
	c.copy_file("/T/a.tns", "/T/b.tns", true).unwrap();
	assert_eq!(sim.file("/T/b.tns").unwrap(), b"new");
	c.rename("/T/b.tns", "/T/c.tns").unwrap();
	assert!(sim.file("/T/b.tns").is_none());
	c.delete_file("/T/a.tns").unwrap();
	c.delete_file("/T/c.tns").unwrap();
	c.delete_dir("/T").unwrap();
	assert!(matches!(c.stat("/T"), Err(Error::NotFound(_))));

	let shot = c.screenshot().unwrap();
	assert_eq!((shot.width, shot.height, shot.rgb.len()), (320, 240, 320 * 240 * 3));
	c.send_key(keys::HOME).unwrap();
	assert_eq!(sim.keys().last(), Some(&keys::HOME));
	c.send_key(Key {
		ascii: b'7',
		scancode: 0x55,
		modifier: 0,
	})
	.unwrap();

	let mut progress = Vec::new();
	let image = os_image(&sim.profile().os_extension, nspire_link::Version::default(), 9000);
	c.install_os(&image, &mut |p| progress.push(p)).unwrap();
	assert_eq!(sim.installed_os_images(), vec![image.clone()]);
	assert_eq!(
		progress.last().map(|p| (p.done, p.total)),
		Some((2 * image.len() as u64, 2 * image.len() as u64))
	);
	// The handheld now reboots: listed, opening or gone depending on timing, so its state is not checked.
}

#[test]
fn errors_keep_their_kind() {
	let h = Harness::start();
	let (sim, id) = h.attach(Model::NspireCx);
	h.ready(id);
	sim.add_dir("/D").unwrap();
	sim.add_file("/D/x.tns", b"x").unwrap();
	let mut c = client(&h);
	assert!(matches!(c.read_file("/none.tns", &mut |_| {}), Err(Error::NotFound(p)) if p.contains("none")));
	assert!(matches!(c.create_dir("/D"), Err(Error::AlreadyExists(_))));
	assert!(matches!(c.delete_dir("/D"), Err(Error::NotEmpty(_))));
	assert!(matches!(
		c.write_file("relative.tns", b"", &mut |_| {}),
		Err(Error::InvalidPath(_))
	));
	assert!(matches!(
		c.write_file("/a.txt", b"", &mut |_| {}),
		Err(Error::InvalidPath(_))
	));
	assert!(matches!(
		c.write_file("/D/Exit Test Mode.tns", b"x", &mut |_| {}),
		Err(Error::NotAllowed(m)) if m.contains("Press-to-Test")
	));
	assert!(matches!(
		c.copy_file("/D/x.tns", "/exit test mode.tns", true),
		Err(Error::NotAllowed(_))
	));
	assert!(matches!(
		c.rename("/D/x.tns", "/D/EXIT TEST MODE.tns"),
		Err(Error::NotAllowed(_))
	));
	assert!(sim.file("/D/x.tns").is_some() && sim.file("/D/Exit Test Mode.tns").is_none());
	sim.inject(nspire_sim::Fault::StorageFull);
	assert!(matches!(
		c.write_file("/D/big.tns", &[0; 5000], &mut |_| {}),
		Err(Error::StorageFull)
	));
}

#[test]
fn large_payloads_with_progress() {
	let h = Harness::start();
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let data: Vec<u8> = (0..10 * 1024 * 1024).map(|i: u32| (i * 31 % 251) as u8).collect();
	let mut c = client(&h);
	let mut seen = Vec::new();
	c.write_file("/big.tns", &data, &mut |p| seen.push(p)).unwrap();
	assert!(seen.len() >= 3, "{} progress frames", seen.len());
	assert!(seen.windows(2).all(|w| w[0].done <= w[1].done));
	assert_eq!(seen.last().map(|p| p.done), Some(data.len() as u64));
	assert!(sim.file("/big.tns").unwrap() == data);
	let mut seen = Vec::new();
	let back = c.read_file("/big.tns", &mut |p| seen.push(p)).unwrap();
	assert!(back == data);
	assert!(seen.len() >= 3);
}

#[test]
fn concurrent_clients_are_serialised() {
	let h = Harness::start_with(|c| c.queue_wait = WAIT);
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let socket = h.socket();
	let workers: Vec<_> = (0..6)
		.map(|n| {
			let socket = socket.clone();
			thread::spawn(move || {
				let mut c = Client::open(&socket, &Selector::Any).unwrap();
				for round in 0..5 {
					let path = format!("/w{n}-{round}.tns");
					let body = vec![n as u8; 20_000 + round * 1000];
					c.write_file(&path, &body, &mut |_| {}).unwrap();
					assert_eq!(c.read_file(&path, &mut |_| {}).unwrap(), body);
					assert!(c.list_dir("/").unwrap().iter().any(|e| format!("/{}", e.name) == path));
				}
			})
		})
		.collect();
	for w in workers {
		w.join().unwrap();
	}
	assert_eq!(sim.with_fs(|f| f.walk().len()), 30);
}

/// Wait until `sim` has taken a host transfer since its frames were cleared.
fn wait_for_request(sim: &nspire_sim::SimCalculator) {
	let deadline = Instant::now() + Duration::from_secs(5);
	while sim.frames().is_empty() {
		assert!(Instant::now() < deadline, "the request never reached the calculator");
		thread::sleep(Duration::from_millis(5));
	}
}

/// A handheld slow to answer holds up nobody: `devices` answers at once, a second client of the same calculator
/// gets Busy within the queue wait, and another calculator is served meanwhile.
#[test]
fn a_slow_calculator_holds_up_nobody() {
	let h = Harness::start_with(|c| c.queue_wait = Duration::from_millis(300));
	let (slow, ia) = h.attach(Model::NspireCx2TCas);
	let other = nspire_sim::SimCalculator::new(Model::NspireCx.profile());
	let ib = h.attach_sim(&other);
	h.ready(ia);
	h.ready(ib);
	let socket = h.socket();
	let port = SimUsb::port(ia);
	let mut first = Client::open(&socket, &Selector::from(port.as_str())).unwrap();
	slow.clear_frames();
	slow.hold();
	let waiting = thread::spawn(move || first.list_dir("/").map(|l| l.len()));
	wait_for_request(&slow);

	let t = Instant::now();
	assert_eq!(nspired::list_devices_via(Some(&socket)).unwrap().len(), 2);
	assert!(t.elapsed() < Duration::from_secs(1), "devices took {:?}", t.elapsed());

	let t = Instant::now();
	let mut second = Client::open(&socket, &Selector::from(port.as_str())).unwrap();
	match second.info() {
		Err(Error::Busy(m)) => assert!(m.contains("list_dir"), "{m}"),
		other => panic!("{other:?}"),
	}
	assert!(t.elapsed() < Duration::from_secs(2), "busy after {:?}", t.elapsed());

	let t = Instant::now();
	let mut third = Client::open(&socket, &Selector::from(SimUsb::port(ib).as_str())).unwrap();
	third.list_dir("/").unwrap();
	assert!(
		t.elapsed() < Duration::from_secs(2),
		"the other calculator took {:?}",
		t.elapsed()
	);

	slow.release();
	waiting.join().unwrap().unwrap();
	second.info().unwrap();
}

/// A client that goes away (a closed socket, or its own cancel check) ends its request in the daemon at once; the
/// next request gets its own answer. The next request would get Busy after the 1 s queue wait if the first still
/// ran: the calculator answers nothing until 1.5 s.
#[test]
fn a_client_that_leaves_ends_its_request() {
	let h = Harness::start_with(|c| c.queue_wait = Duration::from_secs(1));
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	sim.add_file("/x/b.tns", b"B").unwrap();
	let socket = h.socket();

	let mut leaving = UnixStream::connect(&socket).unwrap();
	sim.clear_frames();
	sim.hold();
	let mut m = Map::new();
	m.insert("id".into(), json!(1));
	m.insert("op".into(), json!("list_dir"));
	m.insert("path".into(), json!("/"));
	proto::write_frame(&mut leaving, &m, None).unwrap();
	wait_for_request(&sim);
	drop(leaving);
	let t = Instant::now();
	let next = {
		let socket = socket.clone();
		thread::spawn(move || Client::open(&socket, &Selector::Any).unwrap().list_dir("/x"))
	};
	thread::sleep(Duration::from_millis(1500));
	sim.release();
	let names: Vec<String> = next.join().unwrap().unwrap().into_iter().map(|e| e.name).collect();
	assert_eq!(names, ["b.tns"]);
	assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());

	let mut c = client(&h);
	c.set_cancel(Some(std::sync::Arc::new(|quiet| quiet >= Duration::from_millis(300))));
	sim.hold();
	let t = Instant::now();
	match c.list_dir("/") {
		Err(Error::Transport(TransportError::Io(m))) => assert!(m.contains("cancelled"), "{m}"),
		other => panic!("{other:?}"),
	}
	assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
	let t = Instant::now();
	let next = {
		let socket = socket.clone();
		thread::spawn(move || Client::open(&socket, &Selector::Any).unwrap().stat("/x/b.tns"))
	};
	thread::sleep(Duration::from_millis(1500));
	sim.release();
	assert_eq!(next.join().unwrap().unwrap().size, 1);
	assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
	c.set_cancel(None);
	assert_eq!(c.list_dir("/x").unwrap().len(), 1);
}

/// Progress frames keep a download's reply waits short, so the client asks its cancel check at each one: a
/// cancelled download returns at once, the daemon stops reading it from the calculator at its next chunk, and
/// serves the next request.
#[test]
fn a_cancelled_download_returns_at_its_next_progress() {
	use std::sync::Arc;
	use std::sync::atomic::{AtomicBool, Ordering};
	const SIZE: usize = 2_000_000;
	let h = Harness::start();
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	sim.add_file("/x/big.tns", &vec![7; SIZE]).unwrap();
	sim.clear_frames();
	let mut c = client(&h);
	let moving = Arc::new(AtomicBool::new(false));
	let m = Arc::clone(&moving);
	c.set_cancel(Some(Arc::new(move |_| m.load(Ordering::Relaxed))));
	match c.read_file("/x/big.tns", &mut |_| moving.store(true, Ordering::Relaxed)) {
		Err(Error::Transport(TransportError::Io(m))) => assert!(m.contains("cancelled"), "{m}"),
		other => panic!("{:?}", other.map(|d| d.len())),
	}
	c.set_cancel(None);
	assert_eq!(c.read_file("/x/big.tns", &mut |_| {}).unwrap().len(), SIZE);
	// The second download came whole, so the first one stopped early.
	let from_calc: usize = sim
		.frames()
		.iter()
		.filter(|f| f.direction == nspire_sim::Direction::In)
		.map(|f| f.data.len())
		.sum();
	assert!(from_calc < 2 * SIZE, "{from_calc} bytes came from the calculator");
}

/// A cancelled upload is finished, and reported so, also when the calculator pauses in it. Only a calculator that
/// stays silent ends the call, with a word on the document.
#[test]
fn a_cancelled_upload_is_finished() {
	use std::sync::Arc;
	use std::sync::atomic::{AtomicBool, Ordering};
	const SIZE: usize = 200_000;
	let h = Harness::start();
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	sim.add_file("/b.tns", b"old").unwrap();
	let mut c = client(&h);
	let upload = |c: &mut Client, pause: Duration| {
		let stop = Arc::new(AtomicBool::new(false));
		let check = Arc::clone(&stop);
		c.set_cancel(Some(Arc::new(move |_| check.load(Ordering::Relaxed))));
		let r = c.write_file("/b.tns", &vec![7; SIZE], &mut |_| {
			if !stop.swap(true, Ordering::Relaxed) {
				sim.hold();
				let sim = sim.clone();
				thread::spawn(move || {
					thread::sleep(pause);
					sim.release();
				});
			}
		});
		c.set_cancel(None);
		r
	};
	upload(&mut c, Duration::from_millis(900)).unwrap();
	assert_eq!(sim.file("/b.tns").unwrap(), vec![7; SIZE]);
	// Slow to store it and then to close its dialog: no news for longer than a pause may last.
	sim.set_real_time(true);
	sim.set_put_latency(Duration::from_millis(1800));
	upload(&mut c, Duration::from_millis(100)).unwrap();
	sim.set_real_time(false);
	sim.set_put_latency(Duration::ZERO);

	let e = upload(&mut c, Duration::from_secs(4)).unwrap_err();
	assert!(e.to_string().contains("did not confirm the document"), "{e}");

	// Cancelled before the daemon says that it has begun: the document arrives, so the call must not deny it.
	let mut c = client(&h);
	c.stat("/b.tns").unwrap();
	let asked = std::sync::atomic::AtomicU32::new(0);
	// The first question comes before the request is sent.
	c.set_cancel(Some(Arc::new(move |_| asked.fetch_add(1, Ordering::Relaxed) > 0)));
	sim.hold();
	let release = {
		let sim = sim.clone();
		thread::spawn(move || {
			thread::sleep(Duration::from_millis(900));
			sim.release();
		})
	};
	c.write_file("/c.tns", b"new", &mut |_| {}).unwrap();
	release.join().unwrap();
	assert_eq!(sim.file("/c.tns").unwrap(), b"new");
}

#[test]
fn keys_from_two_clients_are_paced_together() {
	let h = Harness::start();
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let start = sim.now();
	let socket = h.socket();
	let workers: Vec<_> = [keys::ONE, keys::TWO]
		.into_iter()
		.map(|k| {
			let socket = socket.clone();
			thread::spawn(move || {
				let mut c = Client::open(&socket, &Selector::Any).unwrap();
				for _ in 0..15 {
					c.send_key(k).unwrap();
				}
			})
		})
		.collect();
	for w in workers {
		w.join().unwrap();
	}
	assert_eq!((sim.key_bursts(), sim.keys().len()), (0, 30));
	assert!(sim.now() - start >= nspire_link::KEY_PAUSE * 29);
}

#[test]
fn several_calculators_by_selector() {
	let h = Harness::start();
	let (a, ia) = h.attach(Model::NspireCx2TCas);
	let b = nspire_sim::SimCalculator::new(Model::NspireCx.profile());
	let ib = h.attach_sim(&b);
	h.ready(ia);
	h.ready(ib);
	a.add_file("/a.tns", b"A").unwrap();
	b.add_file("/b.tns", b"B").unwrap();
	let devs = nspired::list_devices_via(Some(&h.socket())).unwrap();
	assert_eq!(devs.len(), 2);
	let by = |sel: &str| Client::open(&h.socket(), &Selector::from(sel)).unwrap();
	assert_eq!(by(&SimUsb::port(ia)).read_file("/a.tns", &mut |_| {}).unwrap(), b"A");
	assert_eq!(
		by(&b.profile().device_id).read_file("/b.tns", &mut |_| {}).unwrap(),
		b"B"
	);
	assert_eq!(
		by(&b.profile().device_id[..6].to_lowercase()).info().unwrap().name,
		b.profile().name
	);
	assert_eq!(
		by(&b.profile().name.to_uppercase()).info().unwrap().name,
		b.profile().name
	);
	let mount_name = devs[1]
		.mount
		.as_ref()
		.unwrap()
		.file_name()
		.unwrap()
		.to_str()
		.unwrap()
		.to_owned();
	assert_eq!(by(&mount_name).info().unwrap().name, devs[1].name);
	assert_eq!(
		by("1").info().unwrap().name,
		devs[1].name,
		"index 1 is the second device"
	);
	assert!(matches!(
		Client::open(&h.socket(), &"7".into()),
		Err(ConnectError::NotFound { .. })
	));
	assert!(matches!(
		Client::open(&h.socket(), &Selector::Any),
		Err(ConnectError::Ambiguous { .. })
	));
	// A request naming a calculator that is gone fails cleanly.
	let mut gone = by(&SimUsb::port(ib));
	h.usb.bus.detach(ib);
	h.gone(ib);
	let err = gone.info().unwrap_err();
	assert!(err.to_string().contains("no calculator matches"), "{err}");
}

/// A raw protocol client.
struct Raw(UnixStream);

impl Raw {
	fn new(h: &Harness) -> Raw {
		let s = UnixStream::connect(h.socket()).unwrap();
		s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
		Raw(s)
	}

	fn send(&mut self, json: Value, payload: Option<&[u8]>) {
		let Value::Object(m) = json else { panic!() };
		proto::write_frame(&mut self.0, &m, payload).unwrap();
	}

	fn recv(&mut self) -> Option<proto::Frame> {
		let s = &self.0;
		proto::read_frame(&mut &*s, |_| Ok(()), None, Duration::from_secs(10))
			.ok()
			.flatten()
	}

	fn error(&mut self) -> (Value, String) {
		let f = self.recv().expect("a reply");
		let e = f
			.json
			.get("error")
			.unwrap_or_else(|| panic!("not an error: {:?}", f.json));
		(f.json["id"].clone(), e["kind"].as_str().unwrap().to_owned())
	}
}

#[test]
fn malformed_requests_get_errors() {
	let h = Harness::start();
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let mut r = Raw::new(&h);
	// Recoverable: the connection stays usable.
	r.send(json!({"id": 1, "op": "format_calculator"}), None);
	assert_eq!(r.error(), (json!(1), "Unsupported".into()));
	r.send(json!({"id": 2, "op": "write_file", "path": "/a.tns"}), None);
	assert_eq!(r.error(), (json!(2), "Protocol".into()));
	r.send(json!({"id": 3, "op": "info"}), Some(b"junk"));
	assert_eq!(r.error(), (json!(3), "Protocol".into()));
	r.send(json!({"id": 4, "op": "stat"}), None);
	assert_eq!(r.error(), (json!(4), "Protocol".into()));
	r.send(json!({"id": 5, "op": "send_key", "key": "home"}), None);
	assert_eq!(r.error(), (json!(5), "Protocol".into()));
	r.send(json!({"op": "devices"}), None);
	assert_eq!(r.recv().unwrap().json["id"], Value::Null);
	r.send(json!({"id": "text ids work", "op": "devices"}), None);
	assert_eq!(r.recv().unwrap().json["id"], "text ids work");
	// Unrecoverable framing errors: an error reply, then the daemon hangs up.
	let frame = |text: &str| [&(text.len() as u32).to_be_bytes()[..], text.as_bytes()].concat();
	for bad in [
		(MAX_JSON + 1).to_be_bytes().to_vec(),
		frame("not json"),
		frame("[1]"),
		frame(r#"{"payload":"lots"}"#),
		frame(r#"{"payload":99999999999999}"#),
	] {
		let mut r = Raw::new(&h);
		r.0.write_all(&bad).unwrap();
		assert_eq!(r.error(), (Value::Null, "Protocol".into()));
		assert!(r.recv().is_none(), "connection closed after {bad:?}");
	}
	// The daemon is unharmed.
	assert!(client(&h).info().is_ok());
}

#[test]
fn stuck_and_vanishing_clients_do_not_block_others() {
	let h = Harness::start_with(|c| c.queue_wait = WAIT);
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	sim.add_file("/big.tns", &vec![9u8; 2_000_000]).unwrap();
	// Half a frame, then silence.
	let mut stuck = Raw::new(&h);
	stuck.0.write_all(&[0, 0]).unwrap();
	// A payload announced but cut off: nothing reaches the calculator.
	let mut cut = Raw::new(&h);
	let head = proto::encode_header(
		json!({"id": 1, "op": "write_file", "path": "/cut.tns"})
			.as_object()
			.unwrap(),
		Some(1_000_000),
	)
	.unwrap();
	cut.0.write_all(&head).unwrap();
	cut.0.write_all(&[1u8; 100_000]).unwrap();
	drop(cut);
	// Asks for a big file and never reads the reply.
	let mut greedy = Raw::new(&h);
	greedy.send(json!({"id": 1, "op": "read_file", "path": "/big.tns"}), None);
	// Many idle connections.
	let idle: Vec<_> = (0..20).map(|_| Raw::new(&h)).collect();
	let started = Instant::now();
	let mut c = client(&h);
	for _ in 0..5 {
		assert!(c.info().is_ok());
	}
	assert!(started.elapsed() < Duration::from_secs(10));
	assert!(sim.file("/cut.tns").is_none());
	drop((stuck, greedy, idle));
	assert!(c.list_dir("/").is_ok());
}

#[test]
fn client_disconnect_mid_transfer_leaves_the_daemon_working() {
	let h = Harness::start();
	let (sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let socket = h.socket();
	let t = thread::spawn(move || {
		let mut r = UnixStream::connect(&socket).unwrap();
		let mut m = Map::new();
		m.insert("id".into(), json!(1));
		m.insert("op".into(), json!("write_file"));
		m.insert("path".into(), json!("/w.tns"));
		proto::write_frame(&mut r, &m, Some(&vec![5u8; 3_000_000])).unwrap();
		// Leave as soon as the first progress frame arrives.
		let mut b = [0u8; 4];
		r.read_exact(&mut b).unwrap();
	});
	t.join().unwrap();
	// The transfer finishes (the calculator cannot be interrupted mid-file) and others are served.
	let mut c = client(&h);
	assert!(c.info().is_ok());
	thread::sleep(Duration::from_millis(500));
	assert_eq!(sim.file("/w.tns").map(|f| f.len()), Some(3_000_000));
}

#[test]
fn watch_streams_hotplug_events() {
	let h = Harness::start();
	let (_a, ia) = h.attach(Model::NspireCx2TCas);
	h.ready(ia);
	let mut watch = nspired::watch_via(&h.socket()).unwrap();
	let first = watch.next().unwrap().unwrap();
	assert!(matches!(&first, DeviceEvent::Added(d) if d.state == DeviceState::Ready && d.port == SimUsb::port(ia)));
	let (_b, ib) = h.attach(Model::NspireCxCas);
	let mut states = Vec::new();
	loop {
		let ev = watch.next().unwrap().unwrap();
		assert_eq!(ev.device().port, SimUsb::port(ib));
		states.push((
			matches!(ev, DeviceEvent::Added(_)),
			ev.device().state,
			ev.device().mount.is_some(),
		));
		if ev.device().mount.is_some() {
			break;
		}
	}
	assert_eq!(states.first(), Some(&(true, DeviceState::Opening, false)));
	assert!(states.contains(&(false, DeviceState::Ready, true)));
	h.usb.bus.detach(ib);
	let ev = watch.next().unwrap().unwrap();
	assert!(matches!(ev, DeviceEvent::Removed(d) if d.port == SimUsb::port(ib)));
}

#[test]
fn socket_is_private() {
	use std::os::unix::fs::PermissionsExt;
	let h = Harness::start();
	assert_eq!(
		std::fs::metadata(h.socket()).unwrap().permissions().mode() & 0o777,
		0o600
	);
	let me = rustix::process::getuid().as_raw();
	assert!(nspired::daemon::peer_allowed(me));
	assert!(!nspired::daemon::peer_allowed(me + 1));
	assert!(!nspired::daemon::peer_allowed(0) || me == 0);
}

#[test]
fn daemon_restart() {
	let mut h = Harness::start();
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let mut c = client(&h);
	assert!(c.info().is_ok());
	h.daemon.take().unwrap().shutdown();
	let err = c.info().unwrap_err();
	assert!(
		matches!(&err, Error::Transport(TransportError::Io(m)) if m.contains("nspired")),
		"{err:?}"
	);
	// A new daemon on the same runtime directory takes over the calculators.
	let d = nspired::daemon::Daemon::start(
		h.config.clone(),
		std::sync::Arc::new(h.usb.clone()),
		None,
		std::sync::Arc::new(nspired::daemon::LogNotifier),
	)
	.unwrap();
	assert!(d.wait_until(common::WAIT, |l| l.iter().any(|d| d.state == DeviceState::Ready)));
	let mut c = client(&h);
	assert!(c.info().is_ok());
	d.shutdown();
}

#[test]
fn connect_through_the_daemon_and_without_one() {
	let h = Harness::start();
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let mut calc = nspired::connect_via(Some(&h.socket()), &Selector::Any).unwrap();
	assert_eq!(
		calc.info().unwrap().name,
		nspire_sim::Model::NspireCx2TCas.profile().name
	);
	assert_eq!(nspired::list_devices_via(Some(&h.socket())).unwrap().len(), 1);
	// Without a daemon there is nothing to watch. (The USB fallback of connect() and list_devices() touches real
	// hardware; tests/hardware.rs covers it under the hardware lock.)
	let dir = TestDir::new();
	let nowhere = dir.path().join("none.sock");
	assert!(matches!(nspired::watch_via(&nowhere), Err(ConnectError::NoDaemon)));
	drop(std::os::unix::net::UnixListener::bind(&nowhere).unwrap());
	assert!(
		matches!(nspired::watch_via(&nowhere), Err(ConnectError::NoDaemon)),
		"a stale socket is no daemon"
	);
}

#[test]
fn one_watch_per_connection_and_it_ends_with_the_connection() {
	let h = Harness::start();
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let base = h.daemon().watcher_count();
	let mut r = Raw::new(&h);
	r.send(json!({"id": 1, "op": "watch"}), None);
	assert!(r.recv().unwrap().json.contains_key("event"));
	r.send(json!({"id": 2, "op": "watch"}), None);
	assert_eq!(r.error(), (json!(2), "Protocol".into()));
	assert_eq!(h.daemon().watcher_count(), base + 1);
	// Closing the connection removes the subscription at once, without waiting for a device event.
	let many: Vec<Raw> = (0..10)
		.map(|i| {
			let mut c = Raw::new(&h);
			c.send(json!({"id": i, "op": "watch"}), None);
			c.recv().unwrap();
			c
		})
		.collect();
	assert_eq!(h.daemon().watcher_count(), base + 11);
	drop((r, many));
	let deadline = Instant::now() + Duration::from_secs(2);
	while h.daemon().watcher_count() != base && Instant::now() < deadline {
		thread::sleep(Duration::from_millis(10));
	}
	assert_eq!(h.daemon().watcher_count(), base);
}

#[test]
fn long_request_ids_are_refused() {
	let h = Harness::start();
	let mut r = Raw::new(&h);
	let id = "x".repeat(300);
	r.send(json!({"id": id, "op": "watch"}), None);
	assert_eq!(r.error(), (Value::Null, "Protocol".into()));
	r.send(json!({"id": "x".repeat(200), "op": "devices"}), None);
	assert_eq!(r.recv().unwrap().json["id"], json!("x".repeat(200)));
	assert_eq!(h.daemon().watcher_count(), 0);
}

#[test]
fn requests_are_refused_before_their_payload_is_read() {
	let h = Harness::start();
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let mut r = Raw::new(&h);
	let big = 50 * 1024 * 1024;
	for (json, kind) in [
		(
			json!({"id": 1, "op": "write_file", "path": "/a.tns", "device": "no-such-calculator"}),
			"Transport",
		),
		(json!({"id": 2, "op": "info"}), "Protocol"),
		(json!({"id": 3, "op": "frobnicate"}), "Unsupported"),
	] {
		// Only the JSON part is sent: the answer comes before any of the 50 MB.
		let head = proto::encode_header(json.as_object().unwrap(), Some(big)).unwrap();
		r.0.write_all(&head).unwrap();
		let t0 = Instant::now();
		let (_, k) = r.error();
		assert_eq!(k, kind);
		assert!(t0.elapsed() < Duration::from_secs(5));
		// The payload is then skipped, without being stored, and the connection stays in step.
		let chunk = vec![0u8; 1 << 20];
		for _ in 0..big / chunk.len() {
			r.0.write_all(&chunk).unwrap();
		}
	}
	r.send(json!({"id": 9, "op": "devices"}), None);
	assert_eq!(r.recv().unwrap().json["id"], json!(9));
}

#[test]
fn idle_connections_are_closed_and_the_client_reconnects() {
	let h = Harness::start_with(|c| c.ipc_idle_timeout = Duration::from_millis(300));
	let (_sim, id) = h.attach(Model::NspireCx2TCas);
	h.ready(id);
	let mut idle = Raw::new(&h);
	let mut watcher = Raw::new(&h);
	watcher.send(json!({"id": 1, "op": "watch"}), None);
	assert!(watcher.recv().is_some());
	let mut c = client(&h);
	thread::sleep(Duration::from_millis(800));
	assert!(idle.recv().is_none(), "an idle connection is closed");
	assert!(c.info().is_ok(), "the client notices and reconnects");
	// A watch is not idle: it still gets events.
	let (_b, ib) = h.attach(Model::NspireCx);
	assert!(matches!(
		watcher.recv().map(|f| f.json.contains_key("event")),
		Some(true)
	));
	h.ready(ib);
}
