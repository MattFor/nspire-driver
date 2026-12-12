//! Link state machines under faults, with exact scripts: lost and duplicated frames, stale ACKs, NACKs,
//! handheld-initiated packets between a request and its reply, wedged sessions, restarts, unplugging at every
//! step, and random input.

use std::collections::VecDeque;
use std::time::Duration;

use proptest::prelude::*;

use super::script::{Builder, Classic, Nnse, Script, Step, opts};
use crate::nnse::{self, Frame, OPT_ACK, OPT_RETRANSMIT, svc};
use crate::packet::{ACK_FLAG, Packet, addr, sid};
use crate::transport::{Family, Transport, TransportError};
use crate::{Calculator, Device, Error};

fn timeout(e: &Error) -> bool {
	matches!(e, Error::Transport(TransportError::Timeout))
}

fn disconnected(e: &Error) -> bool {
	matches!(e, Error::Transport(TransportError::Disconnected))
}

fn run<B: Builder>(b: B) -> Device<Script> {
	Device::connect_with(b.into_script(), opts()).expect("handshake")
}

/// An echo session on client `c`: request, reply, close.
fn echo<B: Builder>(b: &mut B, c: u16, data: &[u8]) {
	b.session(c, sid::ECHO, &[(data, &[data])]);
}

#[test]
fn nnse_retransmits_until_acknowledged() {
	let mut b = Nnse::with_handshake();
	let seq = b.host_noack(0x8000, sid::ECHO, b"hi", OPT_ACK);
	// No ACK: resent twice with opt 09, then the calculator acknowledges with opt 08.
	b.host_noack(0x8000, sid::ECHO, b"hi", OPT_ACK | OPT_RETRANSMIT);
	b.host_noack(0x8000, sid::ECHO, b"hi", OPT_ACK | OPT_RETRANSMIT);
	b.steps.push(Step::In(Nnse::calc_ack(seq, OPT_RETRANSMIT)));
	b.hseq += 1;
	b.reply(sid::ECHO, 0x8000, b"hi");
	b.close(0x8000, sid::ECHO);
	let mut dev = run(b);
	assert_eq!(dev.echo(b"hi").unwrap(), b"hi");
	dev.into_transport().done();
}

#[test]
fn nnse_gives_up_after_fifty_sends_then_resets() {
	let mut b = Nnse::with_handshake();
	b.host_noack(0x8000, sid::ECHO, b"x", OPT_ACK);
	// TI's limit: 50 sends, 1.2 s apart.
	for _ in 0..49 {
		b.host_noack(0x8000, sid::ECHO, b"x", OPT_ACK | OPT_RETRANSMIT);
	}
	// The next request resets the transport, runs the handshake again and starts over at client 8000.
	b.steps.push(Step::Reset(Ok(())));
	b.handshake();
	echo(&mut b, 0x8000, b"y");
	let mut dev = run(b);
	assert!(timeout(&dev.echo(b"x").unwrap_err()));
	assert_eq!(dev.echo(b"y").unwrap(), b"y");
	dev.into_transport().done();
}

#[test]
fn nnse_duplicate_device_frame_is_delivered_once() {
	let mut b = Nnse::with_handshake();
	b.request(0x8000, sid::ECHO, b"one");
	let dup = b.calc_noack(addr::CALC, sid::ECHO, 0x8000, b"one", OPT_ACK);
	b.steps.push(Step::Out(Nnse::host_ack(dup, 0)));
	// Our ACK was "lost": the calculator resends with opt 09 while we wait for the disconnect's ACK.
	let close = b.host_noack(sid::DISCONNECT, sid::ECHO, &0x8000u16.to_be_bytes(), OPT_ACK);
	b.steps.push(Step::In(Nnse::calc_frame(
		svc::NAVNET,
		OPT_ACK | OPT_RETRANSMIT,
		dup,
		&Packet {
			src_addr: addr::CALC,
			src_sid: sid::ECHO,
			dst_addr: addr::HOST,
			dst_sid: 0x8000,
			ack: 0,
			seq: 0,
			data: b"one".to_vec(),
		}
		.encode(),
	)));
	b.steps.push(Step::Out(Nnse::host_ack(dup, OPT_RETRANSMIT)));
	b.steps.push(Step::In(Nnse::calc_ack(close, 0)));
	b.hseq += 1;
	b.cseq += 1;
	echo(&mut b, 0x8001, b"two");
	let mut dev = run(b);
	assert_eq!(dev.echo(b"one").unwrap(), b"one");
	assert_eq!(dev.echo(b"two").unwrap(), b"two");
	dev.into_transport().done();
}

#[test]
fn nnse_stale_and_foreign_acks_are_ignored() {
	let mut b = Nnse::with_handshake();
	let seq = b.host_noack(0x8000, sid::ECHO, b"z", OPT_ACK);
	b.steps.push(Step::In(Nnse::calc_ack(seq - 1, 0)));
	b.steps
		.push(Step::In(Nnse::calc_frame(svc::CONTROL | svc::ACK, 0, seq, &[])));
	// An ACK for another node, and the right one.
	let mut other = Frame::decode(&Nnse::calc_ack(seq, 0)).unwrap().0;
	other.dst = 0x42;
	b.steps.push(Step::In(other.encode()));
	b.steps.push(Step::In(Nnse::calc_ack(seq, 0)));
	b.hseq += 1;
	b.reply(sid::ECHO, 0x8000, b"z");
	b.close(0x8000, sid::ECHO);
	let mut dev = run(b);
	assert_eq!(dev.echo(b"z").unwrap(), b"z");
	dev.into_transport().done();
}

#[test]
fn handheld_packets_between_request_and_reply() {
	// NNSE: notification sessions from C801 and a packet for another client never pair with our request.
	let mut b = Nnse::with_handshake();
	b.request(0x8000, sid::ECHO, b"mine");
	b.calc_unsolicited(0xC801, 0x8013, sid::FILE, &[0x02]);
	b.calc_unsolicited(0xC801, sid::DISCONNECT, sid::FILE, &[0x80, 0x13]);
	b.calc(addr::CALC, sid::ECHO, 0x8005, b"other client");
	b.calc(addr::CALC, sid::FILE, 0x8000, b"other service");
	b.reply(sid::ECHO, 0x8000, b"mine");
	b.close(0x8000, sid::ECHO);
	let mut dev = run(b);
	assert_eq!(dev.echo(b"mine").unwrap(), b"mine");
	dev.into_transport().done();

	// Classic: LOGIN is NACKed, the handheld's disconnect ACKed to the client it names, the notification NACKed.
	let mut b = Classic::with_handshake();
	b.request(0x8000, sid::ECHO, b"mine");
	b.calc_unsolicited(addr::CALC, 0x8013, 0x4050, &[0x02, 0, 0, 0, 0, 0]);
	b.calc_unsolicited(addr::CALC, sid::DISCONNECT, 0x4050, &[0x80, 0x00]);
	b.calc_unsolicited(addr::CALC, 0x8000, sid::FILE, &[0x02]);
	b.calc(addr::CALC, sid::ECHO, 0x8009, b"other client");
	b.reply(sid::ECHO, 0x8000, b"mine");
	b.close(0x8000, sid::ECHO);
	let mut dev = run(b);
	assert_eq!(dev.echo(b"mine").unwrap(), b"mine");
	dev.into_transport().done();
}

/// A request whose answer does not come in time is not closed (that would wait on the silent handheld again for
/// the disconnect's ACK): the next request resets the link, and the late answer dies with the reset.
#[test]
fn a_timed_out_session_is_reset_not_closed() {
	fn steps<B: Builder>(mut b: B) -> Script {
		b.request(0x8000, sid::ECHO, b"slow");
		b.reset();
		b.handshake();
		b.session(0x8000, sid::ECHO, &[(b"fast", &[b"fast"])]);
		b.into_script()
	}
	for script in [steps(Nnse::with_handshake()), steps(Classic::with_handshake())] {
		let family = script.family();
		let mut dev = Device::connect_with(script, opts()).unwrap();
		assert!(timeout(&dev.echo(b"slow").unwrap_err()), "{family:?}");
		assert_eq!(dev.echo(b"fast").unwrap(), b"fast", "{family:?}");
		dev.into_transport().done();
	}
}

#[test]
fn nnse_handshake_restart_mid_request() {
	let mut b = Nnse::with_handshake();
	b.request(0x8000, sid::ECHO, b"q");
	// The calculator starts over: ADDR request (its counter runs on), service 8, TIME.
	let addr_req = super::fixtures::section("15.1")[0].bytes.clone();
	b.steps.push(Step::In(addr_req));
	b.steps
		.push(Step::Out(Nnse::host_frame(svc::ADDRESS, 0, b.hseq, &[0x80])));
	b.hseq += 1;
	let c = 0x0600;
	b.steps
		.push(Step::In(Nnse::calc_frame(svc::CONTROL, OPT_ACK, c, &[0x01])));
	b.steps.push(Step::Out(
		Frame::decode(&Nnse::calc_frame(svc::CONTROL, OPT_ACK, c, &[0x01]))
			.unwrap()
			.0
			.ack()
			.encode(),
	));
	b.steps
		.push(Step::Out(Nnse::host_frame(svc::CONTROL, 0, b.hseq, &[0x81, 0x03])));
	b.hseq += 1;
	b.steps.push(Step::In(Nnse::calc_frame(svc::TIME, 0, c + 1, &[0x00])));
	let mut time = vec![0x80];
	time.extend_from_slice(&0x6AFC_D197u32.to_be_bytes());
	time.extend_from_slice(&[0; 12]);
	b.steps.push(Step::Out(Nnse::host_frame(svc::TIME, 0, b.hseq, &time)));
	b.hseq += 1;
	// The request fails; closing its session waits for the new handshake and re-assigns the address first.
	b.host(sid::ADDRESS, sid::ADDRESS, &[0x64, 0x01, 0xFF, 0x00]);
	let Some(Step::Out(assign)) = b.steps.get(b.steps.len() - 2) else {
		panic!()
	};
	let p = Packet::decode(&Frame::decode(assign).unwrap().0.payload).unwrap().0;
	assert_eq!(
		(p.src_sid, p.dst_sid, p.src_addr),
		(sid::ADDRESS, sid::ADDRESS, addr::HOST)
	);
	b.close(0x8000, sid::ECHO);
	b.cseq = c + 2;
	echo(&mut b, 0x8001, b"after");
	let mut dev = run(b);
	assert!(matches!(dev.echo(b"q"), Err(Error::Protocol(m)) if m.contains("restarted")));
	assert_eq!(dev.echo(b"after").unwrap(), b"after");
	dev.into_transport().done();
}

#[test]
fn nnse_ignored_address_reply_is_resent() {
	let f = super::fixtures::section("15.1");
	let mut steps = vec![Step::In(f[0].bytes.clone()), Step::Out(f[1].bytes.clone())];
	// No service 8 request follows: the reply is sent again (next seq) and then the handshake proceeds.
	steps.push(Step::Out(Nnse::host_frame(svc::ADDRESS, 0, 1, &[0x80])));
	let ctrl = Nnse::calc_frame(svc::CONTROL, OPT_ACK, 0x0543, &[0x01]);
	steps.push(Step::In(ctrl.clone()));
	steps.push(Step::Out(Frame::decode(&ctrl).unwrap().0.ack().encode()));
	steps.push(Step::Out(Nnse::host_frame(svc::CONTROL, 0, 2, &[0x81, 0x03])));
	steps.push(Step::In(Nnse::calc_frame(svc::TIME, 0, 0x0544, &[0])));
	steps.push(Step::OutAny);
	steps.push(Step::OutAny);
	steps.push(Step::In(Nnse::calc_ack(4, 0)));
	let dev = Device::connect_with(Script::new(Family::CxII, steps), opts()).unwrap();
	dev.into_transport().done();
}

#[test]
fn nnse_no_time_request_still_connects() {
	let f = super::fixtures::section("15.1");
	let mut steps: Vec<Step> = f[..5]
		.iter()
		.map(|x| {
			if x.inbound {
				Step::In(x.bytes.clone())
			} else {
				Step::Out(x.bytes.clone())
			}
		})
		.collect();
	// TIME never comes: the link is assumed up and the address assigned (seq 2 is the next host frame).
	steps.push(Step::OutAny);
	steps.push(Step::In(Nnse::calc_ack(2, 0)));
	let dev = Device::connect_with(Script::new(Family::CxII, steps), opts()).unwrap();
	dev.into_transport().done();
}

#[test]
fn no_handshake_times_out() {
	for family in [Family::CxII, Family::Classic] {
		let r = Device::connect_with(Script::new(family, vec![]), opts());
		assert!(r.as_ref().is_err_and(timeout), "{family:?}");
	}
}

#[test]
fn padding_bytes_and_split_transfers() {
	let mut b = Nnse::with_handshake();
	// 36 data bytes make a 64-byte NNSE frame: the calculator appends a 00 byte in the same transfer.
	let d36 = vec![0x5A; 36];
	b.request(0x8000, sid::ECHO, &d36);
	let s = b.calc_noack(addr::CALC, sid::ECHO, 0x8000, &d36, OPT_ACK);
	let Some(Step::In(f)) = b.steps.last_mut() else {
		panic!()
	};
	assert_eq!(f.len(), 64);
	f.push(0);
	b.steps.push(Step::Out(Nnse::host_ack(s, 0)));
	b.cseq += 1;
	b.close(0x8000, sid::ECHO);
	// 992 bytes make a 1024-byte frame, delivered in two pieces plus its padding byte.
	let d992: Vec<u8> = (0..992u32).map(|i| i as u8).collect();
	b.request(0x8001, sid::ECHO, &d992);
	let s = b.calc_noack(addr::CALC, sid::ECHO, 0x8001, &d992, OPT_ACK);
	let Some(Step::In(f)) = b.steps.pop() else { panic!() };
	assert_eq!(f.len(), 1024);
	b.steps.push(Step::In(f[..500].to_vec()));
	let mut rest = f[500..].to_vec();
	rest.push(0);
	b.steps.push(Step::In(rest));
	b.steps.push(Step::Out(Nnse::host_ack(s, 0)));
	b.cseq += 1;
	b.close(0x8001, sid::ECHO);
	let mut dev = run(b);
	assert_eq!(dev.echo(&d36).unwrap(), d36);
	assert_eq!(dev.echo(&d992).unwrap(), d992);
	dev.into_transport().done();
}

#[test]
fn garbage_and_damaged_frames_are_dropped() {
	let mut b = Nnse::with_handshake();
	b.request(0x8000, sid::ECHO, b"ok");
	b.steps.push(Step::In(vec![0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x11, 0x22]));
	// A damaged frame is not acknowledged.
	let mut bad = Nnse::calc_frame(svc::NAVNET, OPT_ACK, 0x7000, b"junk");
	bad[13] ^= 0xFF;
	b.steps.push(Step::In(bad));
	// A valid frame carrying a damaged NavNet packet is acknowledged, then dropped.
	let mut p = Packet {
		src_addr: addr::CALC,
		src_sid: sid::ECHO,
		dst_addr: addr::HOST,
		dst_sid: 0x8000,
		ack: 0,
		seq: 0,
		data: b"bad".to_vec(),
	}
	.encode();
	p[10] ^= 1;
	b.steps
		.push(Step::In(Nnse::calc_frame(svc::NAVNET, OPT_ACK, 0x7001, &p)));
	b.steps.push(Step::Out(Nnse::host_ack(0x7001, 0)));
	b.reply(sid::ECHO, 0x8000, b"ok");
	b.close(0x8000, sid::ECHO);
	let mut dev = run(b);
	assert_eq!(dev.echo(b"ok").unwrap(), b"ok");
	dev.into_transport().done();

	// Classic: bytes before a packet are skipped up to the next magic.
	let mut b = Classic::with_handshake();
	b.request(0x8000, sid::ECHO, b"ok");
	let seq = b.cseq;
	let mut pkt = vec![0x00, 0x13, 0x54];
	pkt.extend(Classic::packet(
		addr::CALC,
		sid::ECHO,
		addr::HOST,
		0x8000,
		0,
		seq,
		b"ok",
	));
	b.steps.push(Step::In(pkt));
	b.steps.push(Step::Out(Classic::host_ack(seq, sid::ECHO, 0x8000)));
	b.cseq += 1;
	b.close(0x8000, sid::ECHO);
	let mut dev = run(b);
	assert_eq!(dev.echo(b"ok").unwrap(), b"ok");
	dev.into_transport().done();
}

#[test]
fn classic_nack_means_unsupported() {
	let mut b = Classic::with_handshake();
	let seq = b.hseq;
	b.steps.push(Step::Out(Classic::packet(
		addr::HOST,
		0x8000,
		addr::CALC,
		sid::ECHO,
		0,
		seq,
		b"?",
	)));
	b.steps.push(Step::In(Classic::packet(
		addr::CALC,
		sid::NACK,
		addr::HOST,
		0x8000,
		ACK_FLAG,
		seq,
		&sid::ECHO.to_be_bytes(),
	)));
	b.hseq += 1;
	b.close(0x8000, sid::ECHO);
	echo(&mut b, 0x8001, b"next");
	let mut dev = run(b);
	assert!(matches!(dev.echo(b"?"), Err(Error::Unsupported(m)) if m.contains("4002")));
	assert_eq!(dev.echo(b"next").unwrap(), b"next");
	dev.into_transport().done();
}

#[test]
fn classic_duplicates_out_of_order_acks_and_wrap() {
	let mut b = Classic::with_handshake();
	// A stale ACK (wrong seq) first, then the right one.
	let seq = b.hseq;
	b.steps.push(Step::Out(Classic::packet(
		addr::HOST,
		0x8000,
		addr::CALC,
		sid::ECHO,
		0,
		seq,
		b"d",
	)));
	b.steps.push(Step::In(Classic::calc_ack(seq + 7, 0x8000, sid::ECHO)));
	b.steps.push(Step::In(Classic::calc_ack(seq, 0x8000, sid::ECHO)));
	b.hseq += 1;
	// The reply twice: acknowledged twice, delivered once.
	let s = b.cseq;
	let reply = Classic::packet(addr::CALC, sid::ECHO, addr::HOST, 0x8000, 0, s, b"d");
	b.steps.push(Step::In(reply.clone()));
	b.steps.push(Step::Out(Classic::host_ack(s, sid::ECHO, 0x8000)));
	b.cseq += 1;
	let close_seq = b.hseq;
	b.steps.push(Step::Out(Classic::packet(
		addr::HOST,
		sid::DISCONNECT,
		addr::CALC,
		sid::ECHO,
		0,
		close_seq,
		&[0x80, 0],
	)));
	b.steps.push(Step::In(reply));
	b.steps.push(Step::Out(Classic::host_ack(s, sid::ECHO, 0x8000)));
	b.steps.push(Step::In(Classic::calc_ack(close_seq, 0x8000, sid::ECHO)));
	b.hseq += 1;
	// Device seq 255 is followed by 1, never 0.
	b.cseq = 255;
	echo(&mut b, 0x8001, b"w");
	assert_eq!(b.cseq, 1);
	echo(&mut b, 0x8002, b"v");
	let mut dev = run(b);
	assert_eq!(dev.echo(b"d").unwrap(), b"d");
	assert_eq!(dev.echo(b"w").unwrap(), b"w");
	assert_eq!(dev.echo(b"v").unwrap(), b"v");
	dev.into_transport().done();
}

#[test]
fn classic_host_seq_wraps_to_one() {
	use crate::link::{Link, LinkConfig};
	// A bare link: no device, so no OS query after the handshake.
	let mut b = Classic::new();
	b.handshake();
	b.hseq = 255;
	b.request(0x8000, sid::ECHO, b"a");
	assert_eq!(b.hseq, 1);
	b.request(0x8000, sid::ECHO, b"b");
	let mut link = Link::new(b.into_script(), LinkConfig::default());
	link.connect().unwrap();
	link.set_classic_seq(255);
	let p = |d: &[u8]| Packet {
		src_addr: addr::HOST,
		src_sid: 0x8000,
		dst_addr: addr::CALC,
		dst_sid: sid::ECHO,
		ack: 0,
		seq: 0,
		data: d.to_vec(),
	};
	link.send(&p(b"a")).unwrap();
	link.send(&p(b"b")).unwrap();
	link.into_transport().done();
}

#[test]
fn classic_missing_ack_breaks_the_link_then_resets() {
	let mut b = Classic::with_handshake();
	let seq = b.hseq;
	b.steps.push(Step::Out(Classic::packet(
		addr::HOST,
		0x8000,
		addr::CALC,
		sid::ECHO,
		0,
		seq,
		b"lost",
	)));
	b.steps.push(Step::Reset(Ok(())));
	b.handshake();
	echo(&mut b, 0x8000, b"again");
	let mut dev = run(b);
	assert!(timeout(&dev.echo(b"lost").unwrap_err()));
	assert_eq!(dev.echo(b"again").unwrap(), b"again");
	dev.into_transport().done();
}

#[test]
fn classic_address_request_again_restarts() {
	let mut b = Classic::with_handshake();
	b.request(0x8000, sid::ECHO, b"q");
	b.handshake();
	b.close(0x8000, sid::ECHO);
	echo(&mut b, 0x8001, b"r");
	let mut dev = run(b);
	assert!(matches!(dev.echo(b"q"), Err(Error::Protocol(_))));
	assert_eq!(dev.echo(b"r").unwrap(), b"r");
	dev.into_transport().done();
}

/// A PutFile into a missing folder answers `FF 09` after the data and wedges that session (§12.4); the next
/// request uses a new client ID and works.
#[test]
fn wedged_upload_session_recovers() {
	for mut b in [
		Box::new(Nnse::with_handshake()) as Box<dyn BuilderBox>,
		Box::new(Classic::with_handshake()),
	] {
		let path = "/x.tns";
		let mut stat = vec![0x20, 0x01];
		crate::path::push_padded(&mut stat, path);
		b.session_box(0x8000, sid::FILE, &[(&stat, &[&[0xFF, 0x0A]])]);
		let mut put = vec![0x03, 0x01];
		crate::path::push_padded(&mut put, path);
		put.extend_from_slice(&3u32.to_be_bytes());
		b.session_box(
			0x8001,
			sid::FILE,
			&[(&put, &[&[0x04]]), (&[0x05, 1, 2, 3], &[&[0xFF, 0x09]])],
		);
		b.session_box(0x8002, sid::ECHO, &[(b"alive", &[b"alive"])]);
		let family = b.family_box();
		let mut dev = Device::connect_with(b.script_box(), opts()).unwrap();
		assert!(
			matches!(dev.write_file(path, &[1, 2, 3], &mut |_| {}), Err(Error::NotFound(m)) if m.contains("parent")),
			"{family:?}"
		);
		assert_eq!(dev.echo(b"alive").unwrap(), b"alive");
		dev.into_transport().done();
	}
}

trait BuilderBox {
	fn session_box(&mut self, client: u16, service: u16, exchange: &[(&[u8], &[&[u8]])]);
	fn family_box(&self) -> Family;
	fn script_box(self: Box<Self>) -> Script;
}

impl<B: Builder> BuilderBox for B {
	fn session_box(&mut self, client: u16, service: u16, exchange: &[(&[u8], &[&[u8]])]) {
		self.session(client, service, exchange);
	}
	fn family_box(&self) -> Family {
		self.family()
	}
	fn script_box(self: Box<Self>) -> Script {
		self.into_script()
	}
}

/// Steps of a full write of 3000 bytes followed by a read of the same file.
fn transfer_steps(b: &mut dyn BuilderBox) {
	let path = "/t.tns";
	let mut stat = vec![0x20, 0x01];
	crate::path::push_padded(&mut stat, path);
	b.session_box(0x8000, sid::FILE, &[(&stat, &[&[0xFF, 0x0A]])]);
	let mut put = vec![0x03, 0x01];
	crate::path::push_padded(&mut put, path);
	put.extend_from_slice(&3000u32.to_be_bytes());
	let family = b.family_box();
	let chunk = if family == Family::CxII { 1439 } else { 253 };
	let data: Vec<u8> = (0..3000u32).map(|i| i as u8).collect();
	let pieces: Vec<Vec<u8>> = data.chunks(chunk).map(|c| [&[0x05][..], c].concat()).collect();
	let mut exchange: Vec<(&[u8], &[&[u8]])> = vec![(&put, &[&[0x04]])];
	let last = pieces.len() - 1;
	for (i, p) in pieces.iter().enumerate() {
		exchange.push((p, if i == last { &[&[0xFF, 0x00]] } else { &[] }));
	}
	b.session_box(0x8001, sid::FILE, &exchange);
	let mut get = vec![0x07, 0x01];
	crate::path::push_padded(&mut get, path);
	let mut head = vec![0x03, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0];
	head.extend_from_slice(&3000u32.to_be_bytes());
	let replies: Vec<Vec<u8>> = data.chunks(chunk).map(|c| [&[0x05][..], c].concat()).collect();
	let replies: Vec<&[u8]> = replies.iter().map(Vec::as_slice).collect();
	b.session_box(
		0x8002,
		sid::FILE,
		&[(&get, &[&head]), (&[0x04], &replies), (&[0xFF, 0x00], &[])],
	);
}

/// Unplugging at any step fails the operation with `Disconnected`, promptly and without a panic; the next
/// operation tries a reset and reports the device gone.
#[test]
fn unplug_at_every_scripted_step() {
	for family in [Family::CxII, Family::Classic] {
		let full = || -> Vec<Step> {
			let mut b: Box<dyn BuilderBox> = if family == Family::CxII {
				Box::new(Nnse::with_handshake())
			} else {
				Box::new(Classic::with_handshake())
			};
			transfer_steps(b.as_mut());
			let mut s = b.script_box();
			std::iter::from_fn(move || if s.remaining() > 0 { Some(s.take_step()) } else { None }).collect()
		};
		let handshake = if family == Family::CxII { 9 } else { 2 };
		let total = full().len();
		// The complete script passes.
		let mut dev = Device::connect_with(Script::new(family, full()), opts()).unwrap();
		dev.write_file(
			"/t.tns",
			&(0..3000u32).map(|i| i as u8).collect::<Vec<_>>(),
			&mut |_| {},
		)
		.unwrap();
		assert_eq!(dev.read_file("/t.tns", &mut |_| {}).unwrap().len(), 3000);
		dev.into_transport().done();
		for k in handshake..total {
			let mut steps = full();
			steps.truncate(k + 1);
			let last = steps.pop().unwrap();
			steps.push(match last {
				Step::In(_) => Step::InErr(TransportError::Disconnected),
				_ => Step::OutErr(TransportError::Disconnected),
			});
			steps.push(Step::Reset(Err(TransportError::Disconnected)));
			steps.push(Step::Reset(Err(TransportError::Disconnected)));
			let mut dev = Device::connect_with(Script::new(family, steps), opts()).unwrap();
			let start = std::time::Instant::now();
			let w = dev.write_file(
				"/t.tns",
				&(0..3000u32).map(|i| i as u8).collect::<Vec<_>>(),
				&mut |_| {},
			);
			let r = if w.is_ok() {
				dev.read_file("/t.tns", &mut |_| {}).map(drop)
			} else {
				w
			};
			let then = dev.echo(b"x");
			assert!(start.elapsed() < Duration::from_secs(2), "{family:?} step {k}: slow");
			// A failure while closing a session that already succeeded is reported by the next request.
			let e = r
				.err()
				.or(then.err())
				.unwrap_or_else(|| panic!("{family:?} step {k}: nothing failed"));
			assert!(disconnected(&e), "{family:?} step {k}: {e}");
		}
	}
}

/// A transport that returns arbitrary transfers and accepts every write.
struct Chaos {
	family: Family,
	reads: VecDeque<Vec<u8>>,
	writes: usize,
}

impl Transport for Chaos {
	fn family(&self) -> Family {
		self.family
	}
	fn write(&mut self, _: &[u8], _: Duration) -> Result<(), TransportError> {
		self.writes += 1;
		if self.writes > 10_000 {
			Err(TransportError::Disconnected)
		} else {
			Ok(())
		}
	}
	fn read(&mut self, buf: &mut [u8], _: Duration) -> Result<usize, TransportError> {
		let Some(b) = self.reads.pop_front() else {
			return Err(TransportError::Timeout);
		};
		let n = b.len().min(buf.len());
		buf[..n].copy_from_slice(&b[..n]);
		Ok(n)
	}
	fn reset(&mut self) -> Result<(), TransportError> {
		Err(TransportError::Disconnected)
	}
}

/// Random NNSE frames, NavNet packets inside them, or raw bytes.
fn chaos_item(family: Family) -> impl Strategy<Value = Vec<u8>> {
	let packet = (
		any::<u16>(),
		any::<u16>(),
		any::<u16>(),
		any::<u16>(),
		any::<u8>(),
		any::<u8>(),
		proptest::collection::vec(any::<u8>(), 0..300),
	)
		.prop_map(|(sa, ss, da, ds, ack, seq, data)| Packet {
			src_addr: sa,
			src_sid: ss,
			dst_addr: da,
			dst_sid: ds,
			ack,
			seq,
			data,
		});
	let targeted = (
		prop_oneof![Just(sid::ECHO), Just(sid::FILE), Just(sid::SCREENSHOT), any::<u16>()],
		0x8000u16..0x8004,
		proptest::collection::vec(any::<u8>(), 0..64),
	)
		.prop_map(|(src_sid, dst_sid, data)| Packet {
			src_addr: addr::CALC,
			src_sid,
			dst_addr: addr::HOST,
			dst_sid,
			ack: 0,
			seq: 0,
			data,
		});
	let raw = proptest::collection::vec(any::<u8>(), 0..200);
	match family {
		Family::CxII => prop_oneof![
			(any::<u8>(), any::<u8>(), any::<u16>(), packet.clone()).prop_map(|(service, opt, seq, p)| Frame {
				misc: 0,
				service,
				src: nnse::addr::CALC,
				dst: nnse::addr::HOST,
				unknown: 0,
				opt,
				seq,
				payload: p.encode()
			}
			.encode()),
			(any::<u16>(), targeted.clone()).prop_map(|(seq, p)| Nnse::calc_frame(
				svc::NAVNET,
				OPT_ACK,
				seq,
				&p.encode()
			)),
			(any::<u16>()).prop_map(|seq| Nnse::calc_ack(seq, 0)),
			raw,
		]
		.boxed(),
		Family::Classic => prop_oneof![
			packet.prop_map(|p| p.encode()),
			targeted.prop_map(|p| Packet { seq: 1, ..p }.encode()),
			(any::<u8>()).prop_map(|seq| Classic::calc_ack(seq, 0x8000, sid::ECHO)),
			raw,
		]
		.boxed(),
	}
}

fn chaos_run(family: Family, items: Vec<Vec<u8>>) {
	let mut reads: VecDeque<Vec<u8>> = match family {
		Family::CxII => super::fixtures::section("15.1")
			.into_iter()
			.filter(|f| f.inbound)
			.map(|f| f.bytes)
			.collect(),
		Family::Classic => vec![super::fixtures::section("15.6")[0].bytes.clone()].into(),
	};
	reads.extend(items);
	let chaos = Chaos {
		family,
		reads,
		writes: 0,
	};
	let options = crate::Options {
		timeout: Duration::from_millis(50),
		..opts()
	};
	let Ok(mut dev) = Device::connect_with(chaos, options) else {
		return;
	};
	let start = std::time::Instant::now();
	let _ = dev.echo(b"x");
	let _ = dev.list_dir("/");
	let _ = dev.read_file("/a.tns", &mut |_| {});
	let _ = dev.screenshot();
	let _ = dev.info();
	let _ = dev.write_file("/b.tns", &[1; 3000], &mut |_| {});
	assert!(start.elapsed() < Duration::from_secs(30), "took {:?}", start.elapsed());
}

proptest! {
	#![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

	#[test]
	fn link_survives_random_input_nnse(items in proptest::collection::vec(chaos_item(Family::CxII), 0..40)) {
		chaos_run(Family::CxII, items);
	}

	#[test]
	fn link_survives_random_input_classic(items in proptest::collection::vec(chaos_item(Family::Classic), 0..40)) {
		chaos_run(Family::Classic, items);
	}
}

/// Hardware regression: back-to-back GetFiles where the last frame of the first file (576 bytes, a multiple of
/// 64) is followed by a non-zero padding byte (0x97 seen on the CX II), a stray byte arrives in a transfer of
/// its own in front of an ACK, and the calculator's notification frames come two in one transfer and split
/// across reads. Before the fix the byte after the frame misaligned the next one and the ACK behind it was
/// dropped, forcing a retransmission.
#[test]
fn back_to_back_gets_with_padding_and_notifications_at_awkward_boundaries() {
	fn get_request(path: &str) -> Vec<u8> {
		let mut r = vec![0x07, 0x01];
		crate::path::push_padded(&mut r, path);
		r
	}
	fn header(size: u32) -> Vec<u8> {
		let mut h = vec![0x03, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0];
		h.extend_from_slice(&size.to_be_bytes());
		h
	}
	let notification = |seq: u16, client: u16| {
		let p = |src_sid: u16, data: &[u8]| Packet {
			src_addr: 0xC801,
			src_sid,
			dst_addr: addr::HOST,
			dst_sid: sid::FILE,
			ack: 0,
			seq: 0,
			data: data.to_vec(),
		};
		(
			Nnse::calc_frame(svc::NAVNET, OPT_ACK, seq, &p(client, &[0x02]).encode()),
			Nnse::calc_frame(
				svc::NAVNET,
				OPT_ACK,
				seq + 1,
				&p(sid::DISCONNECT, &client.to_be_bytes()).encode(),
			),
		)
	};
	let one = vec![0x97u8; 543];
	let two: Vec<u8> = (0..191u32).map(|i| i as u8).collect();
	let mut b = Nnse::with_handshake();

	// First GetFile: one 576-byte data frame plus the padding byte 0x97 in the same transfer.
	b.request(0x8000, sid::FILE, &get_request("/Playground.tns"));
	b.reply(sid::FILE, 0x8000, &header(543));
	b.request(0x8000, sid::FILE, &[0x04]);
	let mut contents = vec![0x05];
	contents.extend_from_slice(&one);
	let seq = b.calc_noack(addr::CALC, sid::FILE, 0x8000, &contents, OPT_ACK);
	let Some(Step::In(frame)) = b.steps.last_mut() else {
		panic!()
	};
	assert_eq!(frame.len(), 576);
	frame.push(0x97);
	b.steps.push(Step::Out(Nnse::host_ack(seq, 0)));
	b.cseq += 1;
	b.request(0x8000, sid::FILE, &[0xFF, 0x00]);
	// The notification and its disconnect in one transfer, while the host waits for its disconnect's ACK.
	let close = b.host_noack(sid::DISCONNECT, sid::FILE, &[0x80, 0x00], OPT_ACK);
	let (n1, n2) = notification(b.cseq, 0x8013);
	b.steps.push(Step::In([n1, n2].concat()));
	b.steps.push(Step::Out(Nnse::host_ack(b.cseq, 0)));
	b.steps.push(Step::Out(Nnse::host_ack(b.cseq + 1, 0)));
	b.steps.push(Step::In(Nnse::calc_ack(close, 0)));
	b.hseq += 1;
	b.cseq += 2;

	// Second GetFile right after: a stray byte in its own transfer in front of the request's ACK.
	let req = b.host_noack(0x8001, sid::FILE, &get_request("/themes.csv"), OPT_ACK);
	b.steps.push(Step::In(vec![0x00]));
	b.steps.push(Step::In(Nnse::calc_ack(req, 0)));
	b.hseq += 1;
	b.reply(sid::FILE, 0x8001, &header(191));
	b.request(0x8001, sid::FILE, &[0x04]);
	let mut contents = vec![0x05];
	contents.extend_from_slice(&two);
	b.reply(sid::FILE, 0x8001, &contents);
	b.request(0x8001, sid::FILE, &[0xFF, 0x00]);
	// This time the notification is split across two reads, with its disconnect behind it.
	let close = b.host_noack(sid::DISCONNECT, sid::FILE, &[0x80, 0x01], OPT_ACK);
	let (n1, n2) = notification(b.cseq, 0x8014);
	b.steps.push(Step::In(n1[..10].to_vec()));
	b.steps.push(Step::In(n1[10..].to_vec()));
	b.steps.push(Step::Out(Nnse::host_ack(b.cseq, 0)));
	b.steps.push(Step::In(n2));
	b.steps.push(Step::Out(Nnse::host_ack(b.cseq + 1, 0)));
	b.steps.push(Step::In(Nnse::calc_ack(close, 0)));
	b.hseq += 1;
	b.cseq += 2;
	echo(&mut b, 0x8002, b"after");

	let mut dev = run(b);
	assert_eq!(dev.read_file("/Playground.tns", &mut |_| {}).unwrap(), one);
	assert_eq!(dev.read_file("/themes.csv", &mut |_| {}).unwrap(), two);
	assert_eq!(dev.echo(b"after").unwrap(), b"after");
	dev.into_transport().done();
}

/// The end of an OS installation: progress frames after 100 % (101 % occurs) are read and acknowledged, no
/// disconnect is sent to the rebooting handheld, and later requests fail with `Disconnected` without resetting
/// it while it installs.
#[test]
fn os_install_reads_the_frames_after_100_and_never_resets() {
	fn steps<B: Builder>(mut b: B) -> Script {
		let image = b"TI-Nspire.tcc2\0os";
		let mut announce = vec![0x03];
		announce.extend_from_slice(&(image.len() as u32).to_be_bytes());
		b.request(0x8000, sid::OS, &announce);
		b.reply(sid::OS, 0x8000, &[0x04]);
		let mut chunk = vec![0x05];
		chunk.extend_from_slice(image);
		b.request(0x8000, sid::OS, &chunk);
		b.reply(sid::OS, 0x8000, &[0xFF, 0x00]);
		for pct in [50u8, 100, 101] {
			b.reply(sid::OS, 0x8000, &[0x06, pct]);
		}
		b.into_script()
	}
	for script in [steps(Nnse::with_handshake()), steps(Classic::with_handshake())] {
		let family = script.family();
		let mut dev = Device::connect_with(script, opts()).unwrap();
		let mut seen = Vec::new();
		dev.install_os(b"TI-Nspire.tcc2\0os", &mut |p| seen.push((p.done, p.total)))
			.unwrap();
		assert_eq!(seen.last(), Some(&(34, 34)), "{family:?}");
		assert!(disconnected(&dev.echo(b"x").unwrap_err()), "{family:?}");
		assert!(disconnected(&dev.info().unwrap_err()), "{family:?}");
		// Every scripted frame was read and acknowledged; no reset or disconnect was attempted.
		dev.into_transport().done();
	}
}
