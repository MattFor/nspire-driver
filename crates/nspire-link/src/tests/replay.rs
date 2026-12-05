//! The §15 fixtures replayed through the link and the services, byte for byte where the capture is complete.

use super::fixtures::{self, Fixture};
use super::script::{Builder, Classic, Nnse, Script, Step, opts};
use crate::link::{Link, LinkConfig, TimeSource};
use crate::nnse::{Frame, OPT_ACK, svc};
use crate::packet::{Packet, addr, sid};
use crate::{Calculator, Device, keys};

fn find<'a>(f: &'a [Fixture], label: &str) -> &'a Fixture {
	f.iter()
		.find(|x| x.label.starts_with(label))
		.unwrap_or_else(|| panic!("no fixture {label:?}"))
}

fn input(f: &Fixture) -> Step {
	Step::In(f.bytes.clone())
}

fn output(f: &Fixture) -> Step {
	Step::Out(f.bytes.clone())
}

/// NNSE seq of a fixture frame.
fn nseq(f: &Fixture) -> u16 {
	Frame::decode(&f.bytes).expect("frame").0.seq
}

/// The NavNet packet inside an NNSE fixture.
fn navnet(f: &Fixture) -> Vec<u8> {
	Frame::decode(&f.bytes).expect("frame").0.payload
}

#[test]
fn nnse_handshake_15_1() {
	let script = Nnse::with_handshake().into_script();
	let dev = Device::connect_with(script, opts()).expect("handshake");
	dev.into_transport().done();
}

#[test]
fn nnse_device_info_15_2() {
	let f = fixtures::section("15.2");
	let mut b = Nnse::with_handshake();
	b.steps.push(output(find(&f, "stream: 6400:8000 -> 6401:4020 data 01")));
	b.steps.push(input(find(&f, "NNSE ACK (12 bytes)")));
	let rec = find(&f, "stream: 6401:4020 -> 6400:8000 record 01");
	b.steps.push(input(rec));
	b.steps.push(Step::Out(Nnse::host_ack(nseq(rec), 0)));
	b.steps.push(output(find(&f, "stream: data 02")));
	b.steps.push(Step::In(Nnse::calc_ack(5, 0)));
	let name = find(&f, "stream: 02 \"TI-Nspire CX II CAS\"");
	b.steps.push(input(name));
	b.steps.push(Step::Out(Nnse::host_ack(nseq(name), 0)));
	b.hseq = 6;
	b.request(0x8000, sid::DEVICE_INFO, &[3]);
	let ext = find(&f, "stream: 03 \".tns\" \".tcc2\"");
	b.steps.push(input(ext));
	b.steps.push(Step::Out(Nnse::host_ack(nseq(ext), 0)));
	b.cseq = nseq(ext) + 1;
	// The CX II extended records of §9.3.
	let extended: [&[u8]; 5] = [
		&[4, 2, 4, 0x64, 1, 0, 0xFF, 0xFF],
		&[5, 0, 0, 0, 0, 0, 0],
		&[6, 0, 0, 0, 0],
		&[7, 6, 0, 0],
		&[8, 0, 0, 0, 1],
	];
	for e in extended {
		b.request(0x8000, sid::DEVICE_INFO, &[e[0]]);
		b.reply(sid::DEVICE_INFO, 0x8000, e);
	}
	let disconnect = find(&f, "stream: disconnect 6400:40DE -> 6401:4020");
	let seq = b.hseq;
	b.close(0x8000, sid::DEVICE_INFO);
	// Same NavNet disconnect as the capture; only the NNSE seq differs (the capture had no extended records).
	let Step::Out(ours) = &b.steps[b.steps.len() - 2] else {
		panic!()
	};
	assert_eq!(Frame::decode(ours).unwrap().0.payload, navnet(disconnect));
	assert_eq!(seq, 12);
	let mut dev = Device::connect_with(b.into_script(), opts()).unwrap();
	let info = dev.info().unwrap();
	assert_eq!(info.name, "TI-Nspire CX II CAS");
	assert_eq!(info.os_extension, ".tcc2");
	assert_eq!(info.free_storage, 92_579_840);
	assert_eq!(info.extended_records.len(), 5);
	assert_eq!(info.extended_records[4], (8, vec![0, 0, 0, 1]));
	dev.into_transport().done();
}

/// RLE data of exactly 22 221 bytes decoding to 320x240 at 16 bpp, like the capture's.
fn rle_22221() -> Vec<u8> {
	let mut rle = vec![0xFC];
	rle.extend((0..20u8).map(|i| i.wrapping_mul(37)));
	for _ in 0..267 {
		rle.extend_from_slice(&[0x7F, 0x1F, 0x00, 0xE0, 0x07]);
	}
	rle.extend_from_slice(&[0x2E, 0xFF, 0xFF, 0x00, 0xF8]);
	for _ in 0..4172 {
		rle.extend_from_slice(&[0x00, 0x00, 0x00, 0xFF, 0xFF]);
	}
	assert_eq!(rle.len(), 22_221);
	rle
}

#[test]
fn nnse_retransmission_and_screenshot_15_3() {
	let f = fixtures::section("15.3");
	let re = find(&f, "retransmission (opt 09)");
	let mut first = Frame::decode(&re.bytes).unwrap().0;
	first.opt = OPT_ACK;
	let mut b = Nnse::with_handshake();
	// The first send gets no ACK; the retransmission (byte-identical to the capture) does.
	b.steps.push(Step::Out(first.encode()));
	b.steps.push(output(re));
	b.steps.push(input(find(&f, "its ACK: opt 08 kept")));
	let head = find(&f, "screenshot header");
	b.steps.push(input(head));
	b.steps.push(Step::Out(Nnse::host_ack(nseq(head), 0)));
	b.cseq = nseq(head) + 1;
	// An NNSE echo reply and ACK from another host's ping arrive in the middle; both are ignored.
	b.steps.push(input(find(&f, "NNSE ECHO reply 80")));
	b.steps.push(input(find(&f, "NNSE ACK of the request")));
	b.hseq = 5;
	let rle = rle_22221();
	let chunks: Vec<&[u8]> = rle.chunks(1439).collect();
	assert_eq!(
		(chunks.len(), chunks[15].len()),
		(16, 636),
		"15 x 1440 + one of 637 bytes"
	);
	for c in chunks {
		let mut d = vec![0x02];
		d.extend_from_slice(c);
		b.reply(sid::SCREENSHOT, 0x8000, &d);
	}
	b.close(0x8000, sid::SCREENSHOT);
	let mut dev = Device::connect_with(b.into_script(), opts()).unwrap();
	let shot = dev.screenshot().unwrap();
	assert_eq!((shot.width, shot.height, shot.rgb.len()), (320, 240, 320 * 240 * 3));
	// The first literal pixel is 0x2500 little-endian (00 25); the last is white.
	assert_eq!(&shot.rgb[..3], &[33, 162, 0]);
	assert_eq!(&shot.rgb[shot.rgb.len() - 3..], &[255, 255, 255]);
	dev.into_transport().done();
}

#[test]
fn nnse_listing_15_4() {
	let f = fixtures::section("15.4");
	let mut b = Nnse::with_handshake();
	let mut root = vec![0x0D];
	crate::path::push_padded(&mut root, "/");
	b.request(0x8000, sid::FILE, &root);
	// The capture's unpadded request is what OS 6.4 rejects (FF 0F); ours is padded to 9 bytes.
	let unpadded = Packet::decode(&navnet(find(&f, "DirEnumInit with an unpadded")))
		.unwrap()
		.0;
	assert_eq!(unpadded.data, [0x0D, 0x2F, 0x00]);
	assert_eq!(root, [0x0D, 0x2F, 0, 0, 0, 0, 0, 0, 0, 0]);
	for label in ["DirEnumInit status FF 00", "entry \"School\"", "entry \"themes.csv\""] {
		if label != "DirEnumInit status FF 00" {
			b.request(0x8000, sid::FILE, &[0x0E]);
		}
		let fx = find(&f, label);
		b.steps.push(input(fx));
		b.steps.push(Step::Out(Nnse::host_ack(nseq(fx), 0)));
		b.cseq = nseq(fx) + 1;
	}
	b.request(0x8000, sid::FILE, &[0x0E]);
	b.reply(sid::FILE, 0x8000, &[0xFF, 0x11]);
	b.request(0x8000, sid::FILE, &[0x0F]);
	b.reply(sid::FILE, 0x8000, &[0xFF, 0x00]);
	b.close(0x8000, sid::FILE);
	let mut dev = Device::connect_with(b.into_script(), opts()).unwrap();
	let list = dev.list_dir("/").unwrap();
	let names: Vec<_> = list.iter().map(|e| (e.name.as_str(), e.kind, e.size)).collect();
	assert_eq!(
		names,
		[
			("School", crate::EntryKind::Directory, 0),
			("themes.csv", crate::EntryKind::File, 191)
		]
	);
	dev.into_transport().done();
}

#[test]
fn nnse_get_file_with_martian_15_4() {
	let f = fixtures::section("15.4");
	let mut b = Nnse::with_handshake();
	let mut req = vec![0x07, 0x01];
	crate::path::push_padded(&mut req, "/a.tns");
	b.request(0x8000, sid::FILE, &req);
	let head = find(&f, "GetFile header");
	b.steps.push(input(head));
	b.steps.push(Step::Out(Nnse::host_ack(nseq(head), 0)));
	b.cseq = nseq(head) + 1;
	b.request(0x8000, sid::FILE, &[0x04]);
	let data: Vec<u8> = (0..2085u32).map(|i| (i % 251) as u8).collect();
	for c in data.chunks(1439) {
		let mut d = vec![0x05];
		d.extend_from_slice(c);
		b.reply(sid::FILE, 0x8000, &d);
	}
	b.request(0x8000, sid::FILE, &[0xFF, 0x00]);
	// While the host waits for the ACK of its disconnect, the calculator opens its own session to the host
	// file service and closes it: both are ACKed and dropped.
	let close = b.host_noack(sid::DISCONNECT, sid::FILE, &[0x80, 0x00], OPT_ACK);
	for label in ["unsolicited after GetFile", "and its disconnect"] {
		let fx = find(&f, label);
		b.steps.push(input(fx));
		b.steps.push(Step::Out(Nnse::host_ack(nseq(fx), 0)));
	}
	b.steps.push(Step::In(Nnse::calc_ack(close, 0)));
	b.hseq += 1;
	// A second GetFile of a missing file gets FF 0A (the capture's status frame).
	let mut req2 = vec![0x07, 0x01];
	crate::path::push_padded(&mut req2, "/missing.tns");
	b.request(0x8001, sid::FILE, &req2);
	let missing = find(&f, "status FF 0A");
	// The capture's frame is addressed to client 8000; rebuild it for 8001 with the same seq.
	let mut p = Packet::decode(&navnet(missing)).unwrap().0;
	p.dst_sid = 0x8001;
	b.steps.push(Step::In(Nnse::calc_frame(
		svc::NAVNET,
		OPT_ACK,
		nseq(missing),
		&p.encode(),
	)));
	b.steps.push(Step::Out(Nnse::host_ack(nseq(missing), 0)));
	b.close(0x8001, sid::FILE);
	let mut dev = Device::connect_with(b.into_script(), opts()).unwrap();
	let mut progress = Vec::new();
	let got = dev.read_file("/a.tns", &mut |p| progress.push(p.done)).unwrap();
	assert_eq!(got, data);
	assert_eq!(progress, [0, 1439, 2085]);
	assert!(
		matches!(dev.read_file("/missing.tns", &mut |_| {}), Err(crate::Error::NotFound(p)) if p == "/missing.tns")
	);
	dev.into_transport().done();
}

#[test]
fn nnse_key_press_15_5() {
	let f = fixtures::section("15.5");
	let mut b = Nnse::with_handshake();
	for (i, fx) in f.iter().enumerate() {
		b.steps.push(output(fx));
		b.steps.push(Step::In(Nnse::calc_ack(4 + i as u16, 0)));
	}
	let mut dev = Device::connect_with(b.into_script(), opts()).unwrap();
	let before = dev.transport().writes.len();
	dev.send_key(keys::ESC).unwrap();
	let t = dev.into_transport();
	t.done();
	// TI's pause comes after the key event (second write) and before the disconnect.
	assert_eq!(t.sleeps, [(before + 2, crate::KEY_PAUSE)]);
}

#[test]
fn classic_link_15_6() {
	let f = fixtures::section("15.6");
	let steps = vec![
		input(&f[0]),
		output(&f[1]),
		output(find(&f, "device info 01, client 8001")),
		input(find(&f, "ACK 00FF -> 8001 seq 01")),
		input(find(&f, "product name response 02")),
		output(find(&f, "host ACK of a response")),
		output(find(&f, "disconnect 40DE -> 4020")),
		input(find(&f, "its ACK goes to the client ID")),
		output(find(&f, "request to a non-existent service")),
		input(find(&f, "NACK: 00D3 -> 8004")),
		input(find(&f, "unsolicited after GetFile")),
		output(find(&f, "host NACK (no such host service)")),
		input(find(&f, "device disconnect 40DE -> 4060")),
		output(find(&f, "host ACK, addressed to client 8000")),
	];
	let cfg = LinkConfig {
		time: TimeSource::Fixed(0),
		..LinkConfig::default()
	};
	let mut link = Link::new(Script::new(crate::Family::Classic, steps), cfg);
	link.connect().unwrap();
	let pkt = |src_sid, dst_sid, data: &[u8]| Packet {
		src_addr: addr::HOST,
		src_sid,
		dst_addr: addr::CALC,
		dst_sid,
		ack: 0,
		seq: 0,
		data: data.to_vec(),
	};
	link.send(&pkt(0x8001, sid::DEVICE_INFO, &[1])).unwrap();
	// The captured response carries seq 02; the host's ACK echoes it.
	let r = link
		.recv(sid::DEVICE_INFO, 0x8001, std::time::Duration::from_secs(1))
		.unwrap();
	assert_eq!(&r.data[..3], &[0x02, b'T', b'I']);
	link.set_classic_seq(4);
	link.send(&pkt(sid::DISCONNECT, sid::DEVICE_INFO, &[0x80, 0x01]))
		.unwrap();
	link.set_classic_seq(0x16);
	let nack = link.send(&pkt(0x8004, 0x4999, &[0])).unwrap_err();
	assert!(matches!(nack, crate::Error::Unsupported(m) if m.contains("4999")));
	// The notification and its disconnect are answered while waiting; nothing reaches a client.
	assert!(
		link.recv(sid::FILE, 0x8000, std::time::Duration::from_millis(10))
			.is_err()
	);
	link.into_transport().done();
}

#[test]
fn classic_device_info_through_device() {
	let r1 = crate::services::tests::record01_fixture();
	let mut b = Classic::with_handshake();
	let mut rec1 = vec![1];
	rec1.extend_from_slice(&r1[..109]);
	b.session(
		0x8000,
		sid::DEVICE_INFO,
		&[
			(&[1], &[&rec1]),
			(&[2], &[b"\x02TI-Nspire CX CAS\0"]),
			(&[3], &[b"\x03.tns\0.tcc\0"]),
		],
	);
	let mut dev = Device::connect_with(b.into_script(), opts()).unwrap();
	let info = dev.info().unwrap();
	assert_eq!(info.name, "TI-Nspire CX CAS");
	assert_eq!(info.family, crate::Family::Classic);
	assert!(info.extended_records.is_empty());
	dev.into_transport().done();
}
