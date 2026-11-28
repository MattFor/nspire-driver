//! Byte-exact replay of every hardware fixture in docs/protocol.md §15: the host side is fed to the
//! simulator and the device side must come back identical (device ID zeroed, as in the spec).

mod common;

use std::time::Duration;

use common::{Host, hex, hex_dump, path};
use nspire_link::Transport;
use nspire_sim::codec::{NavPacket, NnseFrame};
use nspire_sim::{Profile, Screen, SimCalculator};

const T: Duration = Duration::from_secs(10);

fn read(sim: &mut SimCalculator) -> Vec<u8> {
	let mut buf = vec![0u8; 4096];
	let n = sim.read(&mut buf, T).expect("transfer");
	buf.truncate(n);
	buf
}

fn expect(sim: &mut SimCalculator, fixture: &str) {
	assert_eq!(hex_dump(&read(sim)), hex_dump(&hex(fixture)));
}

fn send(sim: &mut SimCalculator, fixture: &str) {
	sim.write(&hex(fixture), T).expect("write");
}

fn host_ack(seq: u16) -> Vec<u8> {
	NnseFrame {
		misc: 0,
		service: 0x84,
		src: 0xFE,
		dst: 0x01,
		unknown: 0,
		opt: 0,
		seq,
		payload: vec![],
	}
	.encode()
}

fn stream(seq: u16, src_sid: u16, dst_sid: u16, data: &[u8]) -> Vec<u8> {
	let p = NavPacket {
		src_addr: 0x6400,
		src_sid,
		dst_addr: 0x6401,
		dst_sid,
		ack: 0,
		seq: 0,
		data: data.to_vec(),
	};
	NnseFrame {
		misc: 0,
		service: 0x04,
		src: 0xFE,
		dst: 0x01,
		unknown: 0,
		opt: 0x01,
		seq,
		payload: p.encode(),
	}
	.encode()
}

fn is_ack(raw: &[u8], seq: u16) -> bool {
	NnseFrame::decode(raw).is_ok_and(|f| f.service == 0x84 && f.seq == seq && f.payload.is_empty())
}

const ADDR_REQUEST: &str = "00 01 ff ff 00 00 00 4d 05 42 61 cc 00 00 00 00
	02 00 00 00 00 00 00 31 43 30 30 30 30 30 30 30
	30 30 30 30 30 30 30 30 30 30 30 30 30 30 30 30
	30 30 00 00 00 00 00 00 00 00 00 00 00 00 00 00
	00 00 00 00 00 00 00 00 00 00 00 00 11";

/// §15.1 and §15.2 as one session, exactly as captured (the frames of 15.2 continue 15.1's numbering).
#[test]
fn nnse_handshake_device_info_and_disconnect() {
	let mut sim = SimCalculator::new(Profile::cx2_t_cas());
	// 15.1
	expect(&mut sim, ADDR_REQUEST);
	send(&mut sim, "00 01 fe 01 00 00 00 0d 00 00 81 ef 80");
	expect(&mut sim, "00 08 01 fe 00 01 00 0d 05 43 f7 a8 01");
	send(&mut sim, "00 88 fe 01 00 00 00 0c 05 43 fc 26");
	send(&mut sim, "00 08 fe 01 00 00 00 0e 00 01 80 e3 81 03");
	expect(&mut sim, "00 02 01 fe 00 00 00 0d 05 44 f8 ae 00");
	send(
		&mut sim,
		"00 02 fe 01 00 00 00 1d 00 02 ed 9f 80 6a fc d1 97 00 00 00 00 00 00 00 00 00 00 00 00",
	);
	assert_eq!(sim.host_time(), Some(0x6AFC_D197));
	send(
		&mut sim,
		"00 04 fe 01 00 01 00 20 00 03 e9 90 54 fd 64 00 40 03 64 01 40 03 13 43 04 00 00 fa 64 01 ff 00",
	);
	expect(&mut sim, "00 84 01 fe 00 00 00 0c 00 03 fd 6e");
	assert_eq!(sim.link_state(), nspire_sim::LinkState::Up);
	// 15.2
	send(
		&mut sim,
		"00 04 fe 01 00 01 00 1d 00 04 20 bc 54 fd 64 00 80 00 64 01 40 20 01 00 01 00 00 fc 01",
	);
	expect(&mut sim, "00 84 01 fe 00 00 00 0c 00 04 fd 6d");
	expect(
		&mut sim,
		"00 04 01 fe 00 01 00 8b 05 45 f4 17 54 fd 64 01
		40 20 64 00 80 00 bc 2b 6f 00 00 50 01 00 00 00
		00 05 84 a8 00 00 00 00 00 05 c6 00 00 00 00 00
		00 01 ea 61 14 00 00 00 00 02 1f fc 78 ff 01 00
		20 06 28 00 4a 05 00 00 2a 06 14 00 07 00 00 00
		04 00 04 00 00 00 00 01 40 00 f0 10 01 1c 30 30
		30 30 30 30 30 30 30 30 30 30 30 30 30 30 00 31
		43 30 30 30 30 30 30 30 30 30 30 30 30 30 30 30
		30 30 30 30 30 30 30 30 30 30 00",
	);
	send(&mut sim, "00 84 fe 01 00 00 00 0c 05 45 fc 28");
	send(
		&mut sim,
		"00 04 fe 01 00 01 00 1d 00 05 1e ba 54 fd 64 00 80 00 64 01 40 20 02 00 01 00 00 fd 02",
	);
	assert!(is_ack(&read(&mut sim), 5));
	expect(
		&mut sim,
		"00 04 01 fe 00 01 00 31 05 46 ae 82 54 fd 64 01
		40 20 64 00 80 00 b7 0b 15 00 00 d1 02 54 49 2d
		4e 73 70 69 72 65 20 43 58 20 49 49 20 43 41 53
		00",
	);
	sim.write(&host_ack(0x0546), T).expect("ack");
	sim.write(&stream(6, 0x8000, 0x4020, &[0x03]), T).expect("request 03");
	assert!(is_ack(&read(&mut sim), 6));
	expect(
		&mut sim,
		"00 04 01 fe 00 01 00 28 05 47 6e 81 54 fd 64 01
		40 20 64 00 80 00 f1 c0 0c 00 00 b7 03 2e 74 6e
		73 00 2e 74 63 63 32 00",
	);
	sim.write(&host_ack(0x0547), T).expect("ack");
	send(
		&mut sim,
		"00 04 fe 01 00 01 00 1e 00 07 e1 3b 54 fd 64 00 40 de 64 01 40 20 00 80 02 00 00 1a 80 00",
	);
	expect(&mut sim, "00 84 01 fe 00 00 00 0c 00 07 fd 6a");
	let mut buf = [0u8; 2048];
	assert!(matches!(
		sim.read(&mut buf, Duration::from_millis(500)),
		Err(nspire_link::TransportError::Timeout)
	));
}

/// A framebuffer whose RLE is exactly `len` bytes: distinct units, then one colour.
fn screen_with_rle_len(len: usize) -> Screen {
	let make = |literal: usize| {
		let mut s = Screen::new(320, 240, 16);
		for i in 0..literal {
			s.data[4 * i..4 * i + 4].copy_from_slice(&(i as u32 + 1).to_le_bytes());
		}
		s
	};
	// The RLE grows with the literal part; bisect, then step to the exact length.
	let (mut lo, mut hi) = (0usize, 76_800usize);
	while lo < hi {
		let mid = (lo + hi) / 2;
		if make(mid).rle().len() < len {
			lo = mid + 1
		} else {
			hi = mid
		}
	}
	for literal in lo.saturating_sub(64)..lo + 64 {
		let s = make(literal);
		if s.rle().len() == len {
			return s;
		}
	}
	panic!("no screen with an RLE of {len} bytes");
}

/// §15.3: a host retransmission, the screenshot header of a 22 221-byte RLE, and NNSE echo.
#[test]
fn nnse_retransmission_screenshot_header_and_echo() {
	let mut h = Host::connect(Profile::cx2_t_cas());
	h.sim.set_screen(screen_with_rle_len(22_221));
	h.sim.set_next_seq(0x0580);
	h.write(&hex(
		"00 04 fe 01 00 09 00 1d 00 04 22 ad 54 fd 64 00 80 00 64 01 40 24 00 00 01 00 00 ff 00",
	))
	.expect("write");
	h.expect_raw(&hex("00 84 01 fe 00 08 00 0c 00 04 fd 65"));
	h.expect_raw(&hex("00 04 01 fe 00 01 00 2b 05 80 61 47 54 fd 64 01
		40 24 64 00 80 00 ac 62 0f 00 00 1b 01 00 00 56
		cd 00 00 00 00 01 40 00 f0 10 00"));
	h.drain(Duration::from_millis(300));
	h.sim.set_next_seq(0x0625);
	h.write(&hex("00 03 fe 01 00 01 00 12 00 0c 2f 98 00 68 65 6c 6c 6f"))
		.expect("echo");
	h.expect_raw(&hex("00 03 01 fe 00 00 00 0d 06 25 77 cc 80"));
	h.expect_raw(&hex("00 83 01 fe 00 00 00 0c 00 0c fd 66"));
}

fn files_session() -> Host {
	let h = Host::connect(Profile::cx2_t_cas());
	h.sim.with_fs(|fs| {
		fs.add_dir("/School", 367).expect("setup");
		fs.add_file("/themes.csv", &[b'x'; 191], 11).expect("setup");
		fs.add_file("/sample.tns", &[0x5A; 2085], 4920).expect("setup");
	});
	h
}

/// §15.4: listing, entries, GetFile header, `FF 0A`, the unpadded-path rejection and the notifications.
#[test]
fn nnse_file_management() {
	let mut h = files_session();
	let mut dir = vec![0x0D];
	dir.extend_from_slice(&path("/"));
	h.sim.set_next_seq(0x055d);
	h.send(0x4060, &dir).expect("send");
	h.expect_raw(&hex(
		"00 04 01 fe 00 01 00 1e 05 5d 18 e7 54 fd 64 01 40 60 64 00 80 00 00 ff 02 00 00 3b ff 00",
	));
	h.sim.set_next_seq(0x055e);
	h.send(0x4060, &[0x0E]).expect("send");
	h.expect_raw(&hex("00 04 01 fe 00 01 00 32 05 5e c4 b5 54 fd 64 01
		40 60 64 00 80 00 da c9 16 00 00 f3 10 00 13 53
		63 68 6f 6f 6c 00 00 00 00 00 00 00 00 00 01 6f
		01 00"));
	h.sim.set_next_seq(0x0561);
	h.send(0x4060, &[0x0E]).expect("send");
	h.expect_raw(&hex("00 04 01 fe 00 01 00 34 05 61 f6 15 54 fd 64 01
		40 60 64 00 80 00 c4 18 18 00 00 2e 10 00 15 74
		68 65 6d 65 73 2e 63 73 76 00 00 00 00 bf 00 00
		00 0b 00 00"));
	assert_eq!(h.request(0x4060, &[0x0F]).expect("done"), [0xFF, 0x00]);

	// GetFile: header, data, host FF 00, then the handheld's two-packet notification from C801.
	let mut get = vec![0x07, 0x01];
	get.extend_from_slice(&path("/sample.tns"));
	h.sim.set_next_seq(0x077c);
	h.send(0x4060, &get).expect("send");
	h.expect_raw(&hex("00 04 01 fe 00 01 00 2b 07 7c 32 a1 54 fd 64 01
		40 60 64 00 80 00 ae aa 0f 00 00 a1 03 01 00 00
		00 00 00 00 00 00 00 00 00 08 25"));
	h.send(0x4060, &[0x04]).expect("start");
	let first = h.recv(T).expect("chunk 1").data;
	let second = h.recv(T).expect("chunk 2").data;
	assert_eq!((first.len(), second.len()), (1440, 2085 - 1439 + 1));
	h.sim.set_next_seq(0x077f);
	h.sim.set_device_client(0x8013);
	h.send(0x4060, &[0xFF, 0x00]).expect("done");
	h.expect_raw(&hex(
		"00 04 01 fe 00 01 00 1d 07 7f af 39 54 fd c8 01 80 13 64 00 40 60 02 00 01 00 00 b4 02",
	));
	h.expect_raw(&hex(
		"00 04 01 fe 00 01 00 1e 07 80 5d bc 54 fd c8 01 40 de 64 00 40 60 13 80 02 00 00 d1 80 13",
	));

	// The second notification pair follows about 1 s later.
	h.drain(Duration::from_secs(2));
	assert_eq!(
		h.seen
			.iter()
			.filter(|p| p.src_addr == 0xC801 && p.data == [0x02])
			.count(),
		2
	);

	// FF 0A for a missing file.
	let mut get = vec![0x07, 0x01];
	get.extend_from_slice(&path("/missing.tns"));
	h.sim.set_next_seq(0x0772);
	h.send(0x4060, &get).expect("send");
	h.expect_raw(&hex(
		"00 04 01 fe 00 01 00 1e 07 72 0c be 54 fd 64 01 40 60 64 00 80 00 0a ff 02 00 00 45 ff 0a",
	));
}

#[test]
fn nnse_unpadded_root_is_rejected() {
	// A fresh session: the host's next sequence number is 4, the fixture uses 5.
	let mut h = files_session();
	h.sim.set_next_seq(0x0469);
	h.write(&hex(
		"00 04 fe 01 00 01 00 1f 00 05 37 99 54 fd 64 00 80 00 64 01 40 60 db ca 03 00 00 e2 0d 2f 00",
	))
	.expect("write");
	assert!(is_ack(&h.read_raw(T).expect("ack"), 5));
	h.expect_raw(&hex(
		"00 04 01 fe 00 01 00 1e 04 69 0a bd 54 fd 64 01 40 60 64 00 80 00 0f ff 02 00 00 4a ff 0f",
	));
}

/// §15.5: the Esc key press, frame by frame.
#[test]
fn nnse_key_press() {
	let mut h = Host::connect(Profile::cx2_t_cas());
	for (seq, frame) in [
		(
			4,
			"00 04 fe 01 00 01 00 20 00 04 84 a9 54 fd 64 00 80 00 64 01 40 42 99 d8 04 00 00 91 01 00 00 80",
		),
		(
			5,
			"00 04 fe 01 00 01 00 36 00 05 fb 27 54 fd 64 00
			80 00 64 01 40 42 55 63 1a 00 00 ee 00 00 00 00
			08 02 1b 00 96 00 00 00 00 00 00 00 00 00 00 00
			00 00 00 00 00 00",
		),
		(
			6,
			"00 04 fe 01 00 01 00 1e 00 06 e0 f8 54 fd 64 00 40 de 64 01 40 42 00 80 02 00 00 3c 80 00",
		),
	] {
		h.write(&hex(frame)).expect("write");
		assert!(is_ack(&h.read_raw(T).expect("ack"), seq));
	}
	assert_eq!(h.sim.keys(), [nspire_link::keys::ESC]);
	// The key service sends nothing besides ACKs.
	assert_eq!(h.read_raw(Duration::from_millis(500)), Err(common::HostError::Timeout));
}

fn classic_ack_of(seq: u8, device_sid: u16, client: u16) -> Vec<u8> {
	NavPacket {
		src_addr: 0x6400,
		src_sid: 0x00FF,
		dst_addr: 0x6401,
		dst_sid: device_sid,
		ack: 0x0A,
		seq,
		data: client.to_be_bytes().to_vec(),
	}
	.encode()
}

fn classic_req(seq: u8, client: u16, sid: u16, data: &[u8]) -> Vec<u8> {
	NavPacket {
		src_addr: 0x6400,
		src_sid: client,
		dst_addr: 0x6401,
		dst_sid: sid,
		ack: 0,
		seq,
		data: data.to_vec(),
	}
	.encode()
}

/// §15.6: classic framing (CX II in configuration 2), including the 0x4999 NACK and the notification.
#[test]
fn classic_framing_configuration_two() {
	let mut sim = SimCalculator::new(Profile::cx2_t_cas().with_usb_config(2));
	sim.add_file("/a.tns", b"abc").expect("setup");
	expect(&mut sim, "54 fd 00 00 40 03 00 00 40 03 ec 0f 02 00 01 d5 0f ec");
	send(&mut sim, "54 fd 64 00 40 03 64 01 40 03 13 43 04 00 01 fb 64 01 ff 00");
	send(&mut sim, "54 fd 64 00 80 01 64 01 40 20 01 00 01 00 01 fe 01");
	expect(&mut sim, "54 fd 64 01 00 ff 64 00 80 01 20 40 02 0a 01 07 40 20");
	let (record, _, _) = NavPacket::decode(&read(&mut sim)).expect("record");
	assert_eq!((record.seq, record.data.len(), record.data[0]), (1, 111, 0x01));
	// Configuration 2: not charging, byte 35 = 8C.
	assert_eq!((record.data[1 + 33], record.data[1 + 35]), (0x00, 0x8C));
	sim.write(&classic_ack_of(1, 0x4020, 0x8001), T).expect("ack");
	sim.write(&classic_req(2, 0x8001, 0x4020, &[0x02]), T).expect("req");
	let _ack = read(&mut sim);
	expect(
		&mut sim,
		"54 fd 64 01 40 20 64 00 80 01 b7 0b 15 00 02 d4 02 54 49 2d 4e 73 70 69 72 65 20 43 58 20 49 49 20 43 41 53 00",
	);
	send(&mut sim, "54 fd 64 00 00 ff 64 01 40 20 01 80 02 0a 02 08 80 01");
	sim.write(&classic_req(3, 0x8001, 0x4020, &[0x03]), T).expect("req");
	let _ack = read(&mut sim);
	let (ext, _, _) = NavPacket::decode(&read(&mut sim)).expect("extensions");
	assert_eq!((ext.seq, &ext.data[..]), (3, &b"\x03.tns\0.tcc2\0"[..]));
	sim.write(&classic_ack_of(3, 0x4020, 0x8001), T).expect("ack");
	send(&mut sim, "54 fd 64 00 40 de 64 01 40 20 01 80 02 00 04 1f 80 01");
	expect(&mut sim, "54 fd 64 01 00 ff 64 00 80 01 20 40 02 0a 04 0a 40 20");
	send(&mut sim, "54 fd 64 00 80 04 64 01 49 99 00 00 01 00 16 97 00");
	expect(&mut sim, "54 fd 64 01 00 d3 64 00 80 04 99 49 02 0a 16 75 49 99");

	// GetFile, then the notification with device seq 1A.
	let mut get = vec![0x07, 0x01];
	get.extend_from_slice(&path("/a.tns"));
	sim.write(&classic_req(0x17, 0x8005, 0x4060, &get), T).expect("get");
	let _ack = read(&mut sim);
	let (header, _, _) = NavPacket::decode(&read(&mut sim)).expect("header");
	assert_eq!(header.data, hex("03 01 00 00 00 00 00 00 00 00 00 00 00 00 03"));
	sim.write(&classic_ack_of(header.seq, 0x4060, 0x8005), T).expect("ack");
	sim.write(&classic_req(0x18, 0x8005, 0x4060, &[0x04]), T)
		.expect("start");
	let _ack = read(&mut sim);
	let (data, _, _) = NavPacket::decode(&read(&mut sim)).expect("data");
	assert_eq!(data.data, b"\x05abc");
	sim.write(&classic_ack_of(data.seq, 0x4060, 0x8005), T).expect("ack");
	sim.set_next_seq(0x1A);
	sim.write(&classic_req(0x19, 0x8005, 0x4060, &[0xFF, 0x00]), T)
		.expect("done");
	let _ack = read(&mut sim);
	expect(&mut sim, "54 fd 64 01 80 00 64 00 40 60 02 00 01 00 1a 57 02");
	send(&mut sim, "54 fd 64 00 00 d3 64 01 80 00 60 40 02 0a 1a 33 40 60");
	expect(&mut sim, "54 fd 64 01 40 de 64 00 40 60 00 80 02 00 1b 75 80 00");
	send(&mut sim, "54 fd 64 00 00 ff 64 01 80 00 60 40 02 0a 1b 60 40 60");
	let mut buf = [0u8; 2048];
	assert!(
		sim.read(&mut buf, Duration::from_secs(3)).is_err(),
		"classic sends one notification pair"
	);
}
