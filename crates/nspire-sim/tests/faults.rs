//! Every fault-injection knob.

mod common;

use std::time::Duration;

use common::{Host, HostError, T, nnse, stream};
use nspire_link::{Transport, TransportError};
use nspire_sim::{Direction, Fault, Model, Phase, Profile, SimCalculator};

fn cx2() -> Host {
	Host::connect(Profile::cx2_t_cas())
}

fn read(sim: &mut SimCalculator, timeout: Duration) -> Result<Vec<u8>, TransportError> {
	let mut buf = vec![0u8; 4096];
	let n = sim.read(&mut buf, timeout)?;
	buf.truncate(n);
	Ok(buf)
}

fn out_frames(sim: &SimCalculator) -> Vec<nspire_sim::codec::NnseFrame> {
	sim.frames()
		.into_iter()
		.filter(|f| f.direction == Direction::Out && !f.data.is_empty())
		.filter_map(|f| nspire_sim::codec::NnseFrame::decode(&f.data).ok())
		.collect()
}

#[test]
fn dropped_host_frame_is_recovered_by_host_retransmission() {
	let mut h = cx2();
	h.sim.inject(Fault::Drop {
		dir: Direction::Out,
		count: 1,
	});
	assert_eq!(h.request(0x4002, b"x").expect("echo"), b"x");
	let retx = out_frames(&h.sim).into_iter().filter(|f| f.opt == 0x09).count();
	assert_eq!(retx, 1);
	assert!(h.sim.faults().is_empty(), "counted fault disarmed");
}

#[test]
fn dropped_device_frame_is_retransmitted_by_the_device() {
	let mut h = cx2();
	h.send(0x4002, b"y").expect("send");
	h.sim.inject(Fault::Drop {
		dir: Direction::In,
		count: 1,
	});
	let t0 = h.sim.now();
	assert_eq!(h.recv(Duration::from_secs(3)).expect("echo").data, b"y");
	assert!(h.sim.now() - t0 >= Duration::from_millis(1230));
	let lost: Vec<_> = h.sim.frames().into_iter().filter(|f| f.lost).collect();
	assert_eq!(lost.len(), 1);
	let delivered = h
		.sim
		.frames()
		.into_iter()
		.rev()
		.find(|f| f.direction == Direction::In && f.data.len() > 12);
	assert_eq!(nnse(&delivered.expect("retransmission").data).opt, 0x09);
}

#[test]
fn lossy_link_with_a_seed_still_completes_a_session() {
	for seed in [1u64, 2, 3] {
		let mut h = cx2();
		h.sim.set_seed(seed);
		h.sim.inject(Fault::Lossy {
			dir: Direction::Out,
			percent: 20,
		});
		h.sim.inject(Fault::Lossy {
			dir: Direction::In,
			percent: 20,
		});
		let data: Vec<u8> = (0..5000u32).map(|i| i as u8).collect();
		h.put("/l.tns", &data).expect("put over a lossy link");
		assert_eq!(h.sim.file("/l.tns"), Some(data), "seed {seed}");
		assert!(h.sim.frames().iter().any(|f| f.lost), "seed {seed}");
	}
}

#[test]
fn lossy_is_deterministic_for_a_seed() {
	let run = || {
		let mut h = cx2();
		h.sim.set_seed(42);
		h.sim.inject(Fault::Lossy {
			dir: Direction::In,
			percent: 30,
		});
		for i in 0..10u8 {
			h.send(0x4002, &[i]).expect("send");
			assert_eq!(h.recv(Duration::from_secs(20)).expect("echo").data, [i]);
		}
		h.sim.frames().iter().map(|f| f.lost).collect::<Vec<_>>()
	};
	assert_eq!(run(), run());
}

#[test]
fn corrupted_checksums_are_dropped_by_the_receiver() {
	let mut h = cx2();
	h.sim.inject(Fault::CorruptChecksum {
		dir: Direction::Out,
		count: 1,
	});
	assert_eq!(h.request(0x4002, b"c").expect("echo after host retransmission"), b"c");
	h.sim.inject(Fault::CorruptChecksum {
		dir: Direction::In,
		count: 1,
	});
	assert_eq!(h.request(0x4002, b"d").expect("echo after device retransmission"), b"d");
	let bad = h
		.sim
		.frames()
		.into_iter()
		.filter(|f| f.direction == Direction::In && nspire_sim::codec::NnseFrame::decode(&f.data).is_err())
		.count();
	assert_eq!(bad, 1);
}

#[test]
fn duplicated_frames_are_processed_once() {
	let mut h = cx2();
	h.sim.inject(Fault::Duplicate {
		dir: Direction::Out,
		count: 1,
	});
	h.put("/d.tns", b"dup").expect("put");
	assert_eq!(h.sim.file("/d.tns"), Some(b"dup".to_vec()));
	h.sim.inject(Fault::Duplicate {
		dir: Direction::In,
		count: 2,
	});
	assert_eq!(h.request(0x4002, b"e").expect("echo"), b"e");
	assert_eq!(
		h.recv(Duration::from_millis(300)),
		Err(HostError::Timeout),
		"host dropped the copy"
	);
}

#[test]
fn delayed_acks_arrive_late() {
	let mut h = cx2();
	let mut sim = h.sim.clone();
	h.sim.inject(Fault::DelayAcks {
		delay: Duration::from_millis(900),
		count: 1,
	});
	let t0 = sim.now();
	sim.write(&stream(h.nnse_seq, 0x01, 0x8000, 0x4002, b"z"), T)
		.expect("write");
	let ack = nnse(&read(&mut sim, T).expect("ack"));
	assert_eq!(ack.service, 0x84);
	assert!(sim.now() - t0 >= Duration::from_millis(900));
	// The response queues behind it.
	assert_eq!(nnse(&read(&mut sim, T).expect("echo")).service, 0x04);
	h.nnse_seq += 1;
}

#[test]
fn withheld_ack_looks_like_libnspire_busy() {
	// NNSE: the host must retransmit; the device ACKs the copy with opt 08 and processes once.
	let mut h = cx2();
	h.sim.inject(Fault::WithholdAcks { count: 1 });
	h.put("/w.tns", b"w").expect("put");
	assert_eq!(out_frames(&h.sim).iter().filter(|f| f.opt == 0x09).count(), 1);
	let acks: Vec<_> = h
		.sim
		.frames()
		.into_iter()
		.filter(|f| f.direction == Direction::In)
		.filter_map(|f| nspire_sim::codec::NnseFrame::decode(&f.data).ok())
		.filter(|f| f.opt == 0x08)
		.collect();
	assert_eq!(acks.len(), 1);
	// Classic: no retransmission, the host times out.
	let mut c = Host::connect(Model::NspireCx.profile());
	c.sim.inject(Fault::WithholdAcks { count: 1 });
	assert_eq!(c.send(0x4002, b"x"), Err(HostError::Timeout));
}

#[test]
fn disconnect_after_bytes_mid_upload() {
	let mut h = cx2();
	h.sim.inject(Fault::DisconnectAfterBytes(3000));
	let data = vec![1u8; 20_000];
	assert_eq!(h.put("/big.tns", &data), Err(HostError::Disconnected));
	assert!(!h.sim.is_present());
	h.sim.plug();
	assert!(h.sim.file("/big.tns").is_none(), "an interrupted upload leaves nothing");
}

#[test]
fn disconnect_at_every_phase() {
	let shot = |h: &mut Host| h.screenshot().map(|_| ());
	let get = |h: &mut Host| h.get("/f.tns").map(|_| ());
	let put = |h: &mut Host| h.put("/g.tns", &[0; 4000]);
	let info = |h: &mut Host| h.info(1).map(|_| ());
	let os = |h: &mut Host| {
		h.install_os(&nspire_sim::os_image(".tcc2", nspire_link::Version::default(), 3000))
			.map(|_| ())
	};
	type Op = dyn Fn(&mut Host) -> Result<(), HostError>;
	let cases: [(Phase, &Op); 5] = [
		(Phase::Screenshot, &shot),
		(Phase::FileDownload, &get),
		(Phase::FileUpload, &put),
		(Phase::Request(0x4020), &info),
		(Phase::OsInstall, &os),
	];
	for (phase, op) in cases {
		let mut h = cx2();
		h.sim.add_file("/f.tns", &[7; 5000]).expect("setup");
		h.sim.inject(Fault::DisconnectAt(phase));
		let r = op(&mut h);
		assert_eq!(r, Err(HostError::Disconnected), "{phase:?}");
		assert!(!h.sim.is_present(), "{phase:?}");
	}
	// Handshake: the device vanishes when the host answers.
	let sim = SimCalculator::new(Profile::cx2_t_cas());
	sim.inject(Fault::DisconnectAt(Phase::Handshake));
	let mut h = Host::new(sim);
	assert_eq!(h.handshake(), Err(HostError::Disconnected));
}

#[test]
fn stall_swallows_everything_until_cleared() {
	let mut h = cx2();
	h.sim.inject(Fault::Stall);
	assert_eq!(h.request(0x4002, b"s"), Err(HostError::Timeout));
	h.sim.clear_faults();
	assert_eq!(h.request(0x4002, b"t").expect("echo after the stall"), b"t");
}

#[test]
fn storage_full() {
	let mut h = cx2();
	h.sim.add_file("/a.tns", b"abc").expect("setup");
	h.sim.inject(Fault::StorageFull);
	assert_eq!(h.put("/b.tns", b"x"), Err(HostError::Status(0x02)));
	assert_eq!(
		h.simple(0x0C, 0x01, &["/a.tns", "/c.tns"]),
		Err(HostError::Status(0x02))
	);
	let rec = h.info(1).expect("info");
	assert_eq!(rec[1..9], [0; 8], "free storage 0");
	// Empty files still fit.
	h.put("/e.tns", b"").expect("empty file");
	h.sim.clear_faults();
	h.put("/b.tns", b"x").expect("space again");
	// A real capacity limit works the same way.
	let mut small = Model::NspireClickpad.profile();
	small.storage_total = small.storage_reserved + 1000;
	let mut s = Host::connect(small);
	s.put("/a.tns", &[0; 900]).expect("fits");
	assert_eq!(s.put("/b.tns", &[0; 200]), Err(HostError::Status(0x02)));
	s.put("/a.tns", &[0; 1000]).expect("replacing frees the old size");
}

#[test]
fn garbage_before_the_answer() {
	let mut h = cx2();
	h.sim.set_seed(7);
	h.sim.inject(Fault::Garbage { count: 3 });
	assert_eq!(h.request(0x4002, b"g").expect("echo"), b"g");
	let junk = h
		.sim
		.frames()
		.into_iter()
		.filter(|f| f.direction == Direction::In)
		.count();
	assert!(junk >= 5);
}

#[test]
fn zero_counts_are_ignored_and_faults_listed() {
	let h = cx2();
	h.sim.inject(Fault::Drop {
		dir: Direction::In,
		count: 0,
	});
	assert!(h.sim.faults().is_empty());
	h.sim.inject(Fault::Stall);
	h.sim.inject(Fault::DisconnectAt(Phase::Handshake));
	assert_eq!(h.sim.faults().len(), 2);
	h.sim.clear_faults();
	assert!(h.sim.faults().is_empty());
}

#[test]
fn first_stream_frame_lost_like_the_real_unit() {
	// In 3 of ~15 real sessions the first stream frame after the handshake got no ACK (§5.5).
	let mut h = Host::new(SimCalculator::new(Profile::cx2_t_cas()));
	while !h.up {
		h.pump(T).expect("handshake");
	}
	h.sim.inject(Fault::Drop {
		dir: Direction::Out,
		count: 1,
	});
	h.send_from(0x4003, 0x4003, &[0x64, 0x01, 0xFF, 0x00])
		.expect("assignment after a retransmission");
	assert_eq!(out_frames(&h.sim).iter().filter(|f| f.opt == 0x09).count(), 1);
	assert_eq!(h.request(0x4002, b"ok").expect("echo"), b"ok");
}
