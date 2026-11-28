//! Link-layer behaviour of both framings: transfer boundaries, padding, sequence numbers, ACK/NACK,
//! retransmission timing, handshake repeats, re-open without reset, presence.

mod common;

use std::time::Duration;

use common::{Host, HostError, T, classic, nav, nnse, nnse_ack, stream};
use nspire_link::{Transport, TransportError};
use nspire_sim::{LinkState, Model, Profile, SimCalculator};

fn cx2() -> Host {
	Host::connect(Profile::cx2_t_cas())
}

fn read(sim: &mut SimCalculator, timeout: Duration) -> Result<Vec<u8>, TransportError> {
	let mut buf = vec![0u8; 4096];
	let n = sim.read(&mut buf, timeout)?;
	buf.truncate(n);
	Ok(buf)
}

#[test]
fn host_frames_of_512_bytes_are_lost_without_a_terminator() {
	let h = cx2();
	h.sim.set_auto_zlp(false);
	let mut sim = h.sim.clone();
	// 480 bytes of NavNet data make an NNSE frame of exactly 512 bytes (§2.6).
	let frame = stream(4, 0x01, 0x8000, 0x4002, &[0xAB; 480]);
	assert_eq!(frame.len(), 512);
	sim.write(&frame, T).expect("write");
	assert!(matches!(
		read(&mut sim, Duration::from_secs(2)),
		Err(TransportError::Timeout)
	));
	// Its retransmission fails too, and so does the next, unrelated frame.
	let mut again = stream(4, 0x09, 0x8000, 0x4002, &[0xAB; 480]);
	sim.write(&again, T).expect("write");
	sim.write(&stream(5, 0x01, 0x8000, 0x4002, b"hi"), T).expect("write");
	assert!(matches!(
		read(&mut sim, Duration::from_secs(2)),
		Err(TransportError::Timeout)
	));
	// One padding byte terminates it.
	again.push(0);
	sim.write(&again, T).expect("write");
	assert_eq!(nnse(&read(&mut sim, T).expect("ack")).service, 0x84);
	let echo = read(&mut sim, T).expect("echo");
	// The device's own 512-byte frame carries its padding byte.
	assert_eq!(echo.len(), 12 + 20 + 480 + 1);
	sim.write(&nnse_ack(4, nnse(&echo).seq), T).expect("ack");
	// So does a zero-length write.
	sim.write(&stream(6, 0x01, 0x8000, 0x4002, &[0xCD; 992]), T)
		.expect("write 1024");
	assert!(matches!(
		read(&mut sim, Duration::from_millis(500)),
		Err(TransportError::Timeout)
	));
	sim.write(&[], T).expect("zlp");
	assert_eq!(nnse(&read(&mut sim, T).expect("ack")).seq, 6);
	// With the Transport contract's auto-ZLP (the default) a 512-byte write is complete by itself.
	h.sim.set_auto_zlp(true);
	let echo2 = read(&mut sim, T).expect("echo 992");
	sim.write(&nnse_ack(4, nnse(&echo2).seq), T).expect("ack");
	sim.write(&stream(7, 0x01, 0x8000, 0x4002, &[0xEF; 480]), T)
		.expect("write");
	assert_eq!(nnse(&read(&mut sim, T).expect("ack")).seq, 7);
}

#[test]
fn device_pads_in_frames_that_are_a_multiple_of_64() {
	let mut h = cx2();
	h.send(0x4002, &[7; 36]).expect("send");
	let raw = h.read_raw(T).expect("echo");
	assert_eq!(raw.len(), 65);
	assert_eq!(nnse(&raw).len(), 64);
	// 1440 bytes: 1472-byte frame, 1473-byte transfer.
	h.on_nnse(&raw).expect("ack");
	h.send(0x4002, &[1; 1440]).expect("send");
	assert_eq!(h.read_raw(T).expect("echo").len(), 1473);
}

#[test]
fn genuine_classic_sends_a_zlp_after_multiples_of_64() {
	let mut h = Host::connect(Model::NspireCx.profile());
	h.send(0x4002, &[9; 48]).expect("send");
	// A 64-byte buffer sees the zero-length packet as its own read.
	let mut buf = [0u8; 64];
	assert_eq!(h.sim.read(&mut buf, T).expect("echo"), 64);
	assert_eq!(h.sim.read(&mut buf, T).expect("zlp"), 0);
	h.on_classic(&buf).expect("ack it");
	// A larger buffer absorbs it.
	h.send(0x4002, &[9; 48]).expect("send");
	assert_eq!(h.read_raw(T).expect("echo").len(), 64);
	assert!(matches!(
		h.read_raw(Duration::from_millis(200)),
		Err(HostError::Timeout)
	));
}

#[test]
fn genuine_classic_host_writes_of_64_bytes_need_a_zlp() {
	let h = Host::connect(Model::NspireCx.profile());
	h.sim.set_auto_zlp(false);
	let mut sim = h.sim.clone();
	let p = classic(h.classic_seq, 0x8000, 0x4002, 0, &[3; 48]);
	assert_eq!(p.len(), 64);
	sim.write(&p, T).expect("write");
	assert!(matches!(
		read(&mut sim, Duration::from_millis(500)),
		Err(TransportError::Timeout)
	));
	sim.write(&[], T).expect("zlp");
	let ack = nav(&read(&mut sim, T).expect("ack"));
	assert_eq!((ack.src_sid, ack.ack), (0x00FF, 0x0A));
}

#[test]
fn classic_sequence_numbers_wrap_from_255_to_1() {
	let mut h = Host::connect(Profile::cx2_t_cas().with_usb_config(2));
	for i in 0..260u32 {
		assert_eq!(h.request(0x4002, &i.to_be_bytes()).expect("echo"), i.to_be_bytes());
	}
	let seqs: Vec<u8> = h.seen.iter().filter(|p| p.src_sid == 0x4002).map(|p| p.seq).collect();
	assert_eq!(&seqs[..3], [1, 2, 3]);
	assert_eq!(&seqs[253..258], [254, 255, 1, 2, 3]);
	assert!(!seqs.contains(&0));
}

#[test]
fn classic_ack_nack_rules() {
	let mut h = Host::connect(Profile::cx2_t_cas().with_usb_config(2));
	let mut sim = h.sim.clone();
	// Unknown device service and a host-side service are NACKed with the refused service as data.
	for sid in [0x4999u16, 0x4050] {
		sim.write(&classic(9, 0x8004, sid, 0, &[0]), T).expect("write");
		let nack = nav(&read(&mut sim, T).expect("nack"));
		assert_eq!(
			(nack.src_sid, nack.dst_sid, nack.seq, nack.data),
			(0x00D3, 0x8004, 9, sid.to_be_bytes().to_vec())
		);
	}
	// Seq 0 is ignored.
	sim.write(&classic(0, 0x8004, 0x4002, 0, b"x"), T).expect("write");
	assert!(matches!(
		read(&mut sim, Duration::from_millis(500)),
		Err(TransportError::Timeout)
	));
	// A disconnected client is ignored until the next reset.
	h.disconnect(0x4002).expect("disconnect");
	sim.write(&classic(20, 0x8000, 0x4002, 0, b"x"), T).expect("write");
	assert!(matches!(
		read(&mut sim, Duration::from_millis(500)),
		Err(TransportError::Timeout)
	));
	// Address assignments after the first are neither ACKed nor answered.
	sim.write(&classic(1, 0x4003, 0x4003, 0, &[0x64, 0x01, 0xFF, 0]), T)
		.expect("write");
	assert!(matches!(
		read(&mut sim, Duration::from_millis(500)),
		Err(TransportError::Timeout)
	));
	// Big packets are accepted by the CX II in configuration 2 but not by genuine classic handhelds.
	assert_eq!(h.request(0x4002, &[5; 300]).expect("big echo"), [5; 300]);
	let mut g = Host::connect(Model::NspireCx.profile());
	let big = classic(g.classic_seq, 0x8000, 0x4002, 0, &[5; 300]);
	g.sim.write(&big, T).expect("write");
	assert!(matches!(
		g.read_raw(Duration::from_millis(500)),
		Err(HostError::Timeout)
	));
}

#[test]
fn classic_damaged_packets_are_acked_but_dropped_by_genuine_classic() {
	let mut h = Host::connect(Model::NspireCx.profile());
	let mut p = classic(h.classic_seq, 0x8000, 0x4002, 0, b"hello");
	let last = p.len() - 1;
	p[last] ^= 0xFF;
	h.sim.write(&p, T).expect("write");
	let ack = nav(&h.read_raw(T).expect("ack"));
	assert_eq!(ack.src_sid, 0x00FF);
	assert!(matches!(
		h.read_raw(Duration::from_millis(500)),
		Err(HostError::Timeout)
	));
}

#[test]
fn classic_address_request_repeats_every_5_s() {
	let mut sim = SimCalculator::new(Model::NspireClickpad.profile());
	let first = read(&mut sim, Duration::from_secs(1)).expect("request");
	let t0 = sim.now();
	assert_eq!(t0, Duration::from_millis(500));
	assert_eq!(nav(&first).data, [0x0F, 0xEC]);
	let second = read(&mut sim, Duration::from_secs(6)).expect("repeat");
	assert_eq!(second, first);
	assert_eq!(sim.now() - t0, Duration::from_secs(5));
	assert_eq!(sim.link_state(), LinkState::WaitingForAddress);
}

#[test]
fn nnse_addr_request_repeats_after_15_s_with_a_new_seq() {
	let mut sim = SimCalculator::new(Profile::cx2_t_cas());
	let a = nnse(&read(&mut sim, T).expect("addr"));
	let b = nnse(&read(&mut sim, Duration::from_secs(16)).expect("addr again"));
	assert_eq!(sim.now(), Duration::from_secs(15));
	assert_eq!((b.service, b.seq), (0x01, a.seq + 1));
	assert_eq!(a.payload, b.payload);
}

#[test]
fn nnse_device_retransmits_every_1_23_s_until_acked() {
	let mut h = cx2();
	let mut sim = h.sim.clone();
	sim.write(&stream(4, 0x01, 0x8000, 0x4020, &[0x02]), T).expect("write");
	assert_eq!(nnse(&read(&mut sim, T).expect("ack")).service, 0x84);
	let first = read(&mut sim, T).expect("name");
	let f = nnse(&first);
	let t0 = sim.now();
	for i in 1..=11u32 {
		let r = nnse(&read(&mut sim, Duration::from_secs(2)).expect("retransmission"));
		assert_eq!((r.seq, r.opt, &r.payload), (f.seq, 0x09, &f.payload));
		assert_eq!(sim.now() - t0, Duration::from_millis(1230) * i);
	}
	// A late ACK stops it and the session continues.
	sim.write(&nnse_ack(4, f.seq), T).expect("ack");
	assert!(matches!(
		read(&mut sim, Duration::from_secs(3)),
		Err(TransportError::Timeout)
	));
	h.nnse_seq = 5;
	assert_eq!(h.request(0x4002, b"go").expect("echo"), b"go");
}

#[test]
fn nnse_duplicates_are_reacked_and_stale_frames_ignored() {
	let mut h = cx2();
	let mut sim = h.sim.clone();
	let f = stream(4, 0x01, 0x8000, 0x4002, b"once");
	sim.write(&f, T).expect("write");
	sim.write(&f, T).expect("write again");
	let mut seen = Vec::new();
	while let Ok(raw) = read(&mut sim, Duration::from_millis(300)) {
		let f = nnse(&raw);
		if f.service == 0x04 {
			sim.write(&nnse_ack(4, f.seq), T).expect("ack");
		}
		seen.push(f);
	}
	assert_eq!(seen.iter().filter(|x| x.service == 0x84 && x.seq == 4).count(), 2);
	assert_eq!(seen.iter().filter(|x| x.service == 0x04).count(), 1);
	// A host retransmission (opt 09) of the same frame is ACKed with opt 08 and not processed again.
	sim.write(&stream(4, 0x09, 0x8000, 0x4002, b"once"), T).expect("write");
	let ack = nnse(&read(&mut sim, T).expect("ack"));
	assert_eq!((ack.seq, ack.opt), (4, 0x08));
	// Behind the last accepted number: neither ACKed nor answered.
	sim.write(&stream(2, 0x01, 0x8000, 0x4002, b"old"), T).expect("write");
	assert!(matches!(
		read(&mut sim, Duration::from_secs(2)),
		Err(TransportError::Timeout)
	));
	h.nnse_seq = 5;
	let _ = h;
}

#[test]
fn nnse_unknown_services_get_only_an_ack() {
	let mut h = cx2();
	for (sid, data) in [(0x4999u16, vec![0u8]), (0x4021, vec![0]), (0x4060, vec![0x42])] {
		h.send(sid, &data).expect("acked");
		assert_eq!(h.recv(Duration::from_secs(2)), Err(HostError::Timeout), "{sid:04X}");
	}
	// Unknown NNSE services are ACKed and ignored.
	let mut sim = h.sim.clone();
	let mut f = nnse(&stream(h.nnse_seq, 0x01, 0, 0, &[]));
	f.service = 0x06;
	sim.write(&f.encode(), T).expect("write");
	assert_eq!(nnse(&read(&mut sim, T).expect("ack")).service, 0x86);
}

#[test]
fn nnse_echo_disconnect_is_answered_by_the_echo_service_only() {
	let mut h = cx2();
	h.request(0x4002, b"x").expect("echo");
	h.disconnect(0x4002).expect("disconnect");
	h.drain(Duration::from_millis(200));
	let reply = h.seen.iter().find(|p| p.dst_sid == 0x40DE).expect("reply");
	assert_eq!((reply.src_sid, &reply.data[..]), (0x4002, &[0x80, 0x00][..]));
	let before = h.seen.len();
	h.info(0x02).expect("info");
	h.drain(Duration::from_millis(200));
	assert!(h.seen[before..].iter().all(|p| p.dst_sid != 0x40DE));
}

#[test]
fn reopen_without_reset_leaves_the_device_silent() {
	let h = cx2();
	let mut b = h.sim.open().expect("open");
	assert_eq!(b.family(), nspire_link::Family::CxII);
	assert!(matches!(
		read(&mut b, Duration::from_secs(20)),
		Err(TransportError::Timeout)
	));
	assert_eq!(h.sim.link_state(), LinkState::Stale);
	// Low sequence numbers: nothing; higher ones: ACKed but never answered.
	b.write(&stream(0, 0x01, 0x8100, 0x4020, &[2]), T).expect("write");
	assert!(matches!(
		read(&mut b, Duration::from_secs(2)),
		Err(TransportError::Timeout)
	));
	b.write(&stream(0x300, 0x01, 0x8100, 0x4020, &[2]), T).expect("write");
	assert_eq!(nnse(&read(&mut b, T).expect("ack")).seq, 0x300);
	assert!(matches!(
		read(&mut b, Duration::from_secs(3)),
		Err(TransportError::Timeout)
	));
	// A reset recovers; the device's sequence counter does not restart.
	b.reset().expect("reset");
	let addr = nnse(&read(&mut b, T).expect("addr"));
	assert_eq!(addr.service, 0x01);
	assert_eq!(addr.seq, 0x0545);
	let mut h2 = Host::new(b);
	h2.handshake().expect("handshake");
	assert_eq!(h2.info(0x02).expect("name")[1..4], *b"TI-");
}

#[test]
fn classic_reopen_without_reset_sends_no_address_request() {
	let mut h = Host::connect(Model::NspireCx.profile());
	// Let the LOGIN request and its disconnect (OS 4.5) go by first.
	h.drain(Duration::from_secs(5));
	let mut b = h.sim.open().expect("open");
	assert!(matches!(
		read(&mut b, Duration::from_secs(20)),
		Err(TransportError::Timeout)
	));
	b.reset().expect("reset");
	assert_eq!(nav(&read(&mut b, T).expect("request")).src_sid, 0x4003);
}

#[test]
fn handles_die_when_the_device_leaves_the_bus() {
	let h = cx2();
	let mut old = h.sim.clone();
	h.sim.unplug();
	assert!(matches!(read(&mut old, T), Err(TransportError::Disconnected)));
	assert!(matches!(old.write(b"x", T), Err(TransportError::Disconnected)));
	assert!(matches!(h.sim.open(), Err(TransportError::Disconnected)));
	assert_eq!(h.sim.link_state(), LinkState::Absent);
	h.sim.plug();
	assert!(
		matches!(read(&mut old, T), Err(TransportError::Disconnected)),
		"old handle stays dead"
	);
	let mut fresh = h.sim.reopen().expect("reopen");
	assert_eq!(nnse(&read(&mut fresh, T).expect("addr")).service, 0x01);
	// Power off and on behave the same.
	h.sim.power_off();
	assert!(!h.sim.is_present());
	h.sim.power_on();
	assert!(h.sim.is_present());
}

#[test]
fn auto_power_off_after_idle_time() {
	let mut h = cx2();
	h.sim.set_auto_power_off(Some(Duration::from_secs(180)));
	h.sim.advance(Duration::from_secs(100));
	assert_eq!(h.request(0x4002, b"x").expect("echo"), b"x");
	h.sim.advance(Duration::from_secs(150));
	assert!(h.sim.is_present(), "traffic restarted the idle timer");
	h.sim.advance(Duration::from_secs(40));
	assert!(!h.sim.is_present());
	assert_eq!(h.request(0x4002, b"x"), Err(HostError::Disconnected));
}

#[test]
fn merged_and_garbage_transfers_are_ignored() {
	let mut h = cx2();
	let mut sim = h.sim.clone();
	let mut two = stream(4, 0x01, 0x8000, 0x4002, b"a");
	two.extend(stream(5, 0x01, 0x8000, 0x4002, b"b"));
	sim.write(&two, T).expect("write");
	sim.write(b"\x00\x01garbage", T).expect("write");
	sim.write(&[0xFF; 100], T).expect("write");
	assert!(matches!(
		read(&mut sim, Duration::from_secs(1)),
		Err(TransportError::Timeout)
	));
	h.nnse_seq = 4;
	assert_eq!(h.request(0x4002, b"ok").expect("echo"), b"ok");
}

#[test]
fn small_read_buffers() {
	let mut h = cx2();
	h.send(0x4002, &[4; 1440]).expect("send");
	let _ack = h.read_raw(T).expect("ack");
	let mut sim = h.sim.clone();
	// Not a multiple of the packet size: overflow, as libusb reports it.
	let mut small = [0u8; 100];
	assert!(matches!(sim.read(&mut small, T), Err(TransportError::Io(_))));
	// Whole packets: the rest comes with the next reads.
	let mut half = [0u8; 512];
	let mut total = 0;
	// The overflowed transfer was lost; wait for the device's retransmission.
	total += sim.read(&mut half, Duration::from_secs(2)).expect("part 1");
	total += sim.read(&mut half, T).expect("part 2");
	total += sim.read(&mut half, T).expect("part 3");
	assert_eq!(total, 1473);
}

#[test]
fn real_time_mode_waits_on_the_wall_clock() {
	let mut sim = SimCalculator::new(Model::NspireCx.profile());
	sim.set_real_time(true);
	let start = std::time::Instant::now();
	let mut buf = [0u8; 4096];
	assert!(matches!(
		sim.read(&mut buf, Duration::from_millis(40)),
		Err(TransportError::Timeout)
	));
	assert!(start.elapsed() >= Duration::from_millis(40));
	// The address request comes 0.5 s after the reset, on time.
	let n = sim.read(&mut buf, Duration::from_secs(2)).expect("address request");
	assert_eq!(n, 18);
	assert!(start.elapsed() >= Duration::from_millis(450));
}

#[test]
fn transport_sleep_runs_in_simulated_time() {
	let mut h = cx2();
	h.put("/a.tns", b"x").expect("put");
	let wall = std::time::Instant::now();
	let t0 = h.sim.now();
	// Called through the trait, as the core library does while it waits for a transfer dialog.
	Transport::sleep(&mut h.sim, Duration::from_secs(1));
	assert_eq!(h.sim.now() - t0, Duration::from_secs(1));
	assert!(wall.elapsed() < Duration::from_millis(500));
	assert!(h.sim.dialog().is_some(), "timers fired while sleeping");
	// A device rebooting in the background comes back while the host sleeps.
	h.sim.power_off();
	Transport::sleep(&mut h.sim, Duration::from_secs(30));
	assert!(!h.sim.is_present(), "power-off needs power_on, not time");
	h.sim.power_on();
	assert!(h.sim.is_present());
	// Real-time mode really sleeps.
	h.sim.set_real_time(true);
	let wall = std::time::Instant::now();
	Transport::sleep(&mut h.sim, Duration::from_millis(30));
	assert!(wall.elapsed() >= Duration::from_millis(30));
}

#[test]
fn padding_byte_is_sometimes_stale() {
	let mut h = cx2();
	h.sim.set_seed(3);
	let mut pads = Vec::new();
	for _ in 0..40 {
		h.send(0x4002, &[7; 36]).expect("send");
		let raw = h.read_raw(T).expect("echo");
		assert_eq!((raw.len(), nnse(&raw).len()), (65, 64));
		pads.push(raw[64]);
		h.on_nnse(&raw).expect("ack");
	}
	let zeros = pads.iter().filter(|&&b| b == 0).count();
	assert!(zeros > 20 && zeros < 40, "{pads:02X?}");
	assert!(
		pads.iter()
			.all(|b| [0x00, 0x97, 0x1C, 0x79, 0xCE, 0xDC, 0xF7].contains(b))
	);
}

#[test]
fn stream_frames_before_the_time_reply_are_ignored() {
	let mut h = Host::new(SimCalculator::new(Profile::cx2_t_cas()));
	h.answer_handshake = false;
	let mut sim = h.sim.clone();
	let addr = read(&mut sim, T).expect("addr");
	assert_eq!(nnse(&addr).service, 0x01);
	sim.write(
		&nspire_sim::codec::NnseFrame {
			misc: 0,
			service: 0x01,
			src: 0xFE,
			dst: 0x01,
			unknown: 0,
			opt: 0,
			seq: 0,
			payload: vec![0x80],
		}
		.encode(),
		T,
	)
	.expect("addr reply");
	let svc8 = nnse(&read(&mut sim, T).expect("service 8"));
	sim.write(&nnse_ack(0x08, svc8.seq), T).expect("ack");
	// Service 8 not answered yet: a device-info request is dropped without an ACK.
	sim.write(&stream(1, 0x01, 0x8000, 0x4020, &[2]), T)
		.expect("early request");
	assert!(matches!(
		read(&mut sim, Duration::from_secs(1)),
		Err(TransportError::Timeout)
	));
	assert_eq!(h.sim.link_state(), LinkState::Handshake);
	// After service 8 and TIME the same frame works.
	h.answer_handshake = true;
	let mut svc8_reply = nnse(&stream(2, 0, 0, 0, &[]));
	svc8_reply.service = 0x08;
	svc8_reply.payload = vec![0x81, 0x03];
	sim.write(&svc8_reply.encode(), T).expect("svc8 reply");
	h.nnse_seq = 3;
	while !h.up {
		h.pump(T).expect("time");
	}
	assert_eq!(h.sim.link_state(), LinkState::Up);
	sim.write(&stream(10, 0x01, 0x8000, 0x4020, &[2]), T).expect("request");
	assert_eq!(nnse(&read(&mut sim, T).expect("ack")).service, 0x84);
}
