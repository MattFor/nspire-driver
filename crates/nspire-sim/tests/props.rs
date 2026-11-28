//! Property tests: the simulator never panics on arbitrary host input, and the codecs round-trip.

mod common;

use std::time::Duration;

use common::{Host, stream};
use nspire_link::Transport;
use nspire_sim::codec::{NavPacket, NnseFrame};
use nspire_sim::screen::{rle_decode, rle_encode};
use nspire_sim::{Model, Profile, SimCalculator};
use proptest::prelude::*;

const MODELS: [Model; 3] = [Model::NspireCx2TCas, Model::NspireCx, Model::NspireClickpad];

fn drain(sim: &mut SimCalculator) {
	let mut buf = vec![0u8; 4096];
	for _ in 0..8 {
		if sim.read(&mut buf, Duration::from_millis(50)).is_err() {
			break;
		}
	}
}

proptest! {
	#![proptest_config(ProptestConfig::with_cases(96))]

	#[test]
	fn raw_bytes_never_panic(model in 0usize..3, cfg2 in any::<bool>(), writes in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..1600), 0..12)) {
		let mut sim = SimCalculator::new(MODELS[model].profile().with_usb_config(if cfg2 { 2 } else { 1 }));
		sim.set_auto_zlp(cfg2);
		for w in &writes {
			let _ = sim.write(w, Duration::from_secs(1));
			drain(&mut sim);
		}
	}

	#[test]
	fn valid_frames_with_arbitrary_navnet_never_panic(
		model in 0usize..3,
		packets in prop::collection::vec((prop::sample::select(vec![0x4002u16, 0x4020, 0x4024, 0x4042, 0x4060, 0x4080, 0x40DE, 0x4003, 0x1234]), any::<u16>(), prop::collection::vec(any::<u8>(), 0..300)), 1..16),
	) {
		let mut h = Host::connect(MODELS[model].profile());
		let classic = h.family == nspire_link::Family::Classic;
		for (i, (sid, client, data)) in packets.into_iter().enumerate() {
			let data = if classic { data[..data.len().min(254)].to_vec() } else { data };
			if classic {
				let p = NavPacket { src_addr: 0x6400, src_sid: client, dst_addr: 0x6401, dst_sid: sid, ack: 0, seq: (i % 255 + 1) as u8, data };
				let _ = h.sim.write(&p.encode(), Duration::from_secs(1));
			} else {
				let _ = h.sim.write(&stream(4 + i as u16, 0x01, client, sid, &data), Duration::from_secs(1));
			}
			drain(&mut h.sim);
		}
	}

	#[test]
	fn file_service_commands_never_panic(cmds in prop::collection::vec((prop::sample::select(vec![0x03u8, 0x04, 0x05, 0x06, 0x07, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x20, 0x21, 0xFF]), prop::collection::vec(any::<u8>(), 0..40)), 1..24)) {
		let mut h = Host::connect(Profile::cx2_t_cas());
		h.sim.add_file("/a.tns", b"abc").expect("setup");
		for (cmd, rest) in cmds {
			let mut data = vec![cmd];
			data.extend_from_slice(&rest);
			let _ = h.send(0x4060, &data);
			h.drain(Duration::from_millis(30));
		}
	}

	#[test]
	fn rle_round_trips(data in prop::collection::vec(prop::sample::select(vec![0u8, 1, 2, 0xFF]), 0..2000), unit in prop::sample::select(vec![1usize, 2, 4])) {
		let data = &data[..data.len() / unit * unit];
		let enc = rle_encode(data, unit);
		let dec = rle_decode(&enc, unit, data.len());
		prop_assert_eq!(dec.as_deref(), Some(data));
	}

	#[test]
	fn decoders_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..1600)) {
		let _ = NavPacket::decode(&bytes);
		let _ = NnseFrame::decode(&bytes);
		let _ = rle_decode(&bytes, 4, 1000);
	}

	#[test]
	fn navnet_round_trips(src in any::<u16>(), sid in any::<u16>(), seq in any::<u8>(), data in prop::collection::vec(any::<u8>(), 0..1441)) {
		let p = NavPacket { src_addr: src, src_sid: sid, dst_addr: 0x6401, dst_sid: 0x4060, ack: 0, seq, data };
		let bytes = p.encode();
		let (q, used, _) = NavPacket::decode(&bytes).expect("valid");
		prop_assert_eq!(used, bytes.len());
		prop_assert_eq!(q, p);
	}
}
