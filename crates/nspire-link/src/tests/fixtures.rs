//! The worked examples of protocol.md §15, parsed from the document itself so code and spec cannot drift.

use crate::nnse::{self, Frame};
use crate::packet::{self, Packet};

const SPEC: &str = include_str!("../../../../docs/protocol.md");

#[derive(Clone, Debug)]
pub(crate) struct Fixture {
	pub section: String,
	pub inbound: bool,
	pub label: String,
	pub bytes: Vec<u8>,
}

/// Every fixture of §15, in document order.
pub(crate) fn all() -> Vec<Fixture> {
	let start = SPEC.find("## 15. Worked examples").expect("§15 present");
	let end = SPEC[start..].find("## 16.").map_or(SPEC.len(), |e| start + e);
	let mut out: Vec<Fixture> = Vec::new();
	let mut section = String::new();
	for line in SPEC[start..end].lines() {
		if let Some(h) = line.strip_prefix("### ") {
			section = h.split_whitespace().next().unwrap_or_default().to_owned();
		} else if let Some(label) = line.strip_prefix("IN  ").or_else(|| line.strip_prefix("OUT ")) {
			out.push(Fixture {
				section: section.clone(),
				inbound: line.starts_with("IN"),
				label: label.trim().to_owned(),
				bytes: Vec::new(),
			});
		} else if line.starts_with("    ")
			&& !line.trim().is_empty()
			&& let Some(f) = out.last_mut()
		{
			for h in line.split_whitespace() {
				f.bytes
					.push(u8::from_str_radix(h, 16).unwrap_or_else(|_| panic!("bad hex {h:?} in {}", f.label)));
			}
		}
	}
	// Lines like "IN  (… not shown)" are commentary, not frames.
	out.retain(|f| !f.bytes.is_empty() || announced_len(&f.label).is_some());
	out
}

pub(crate) fn section(s: &str) -> Vec<Fixture> {
	all().into_iter().filter(|f| f.section == s).collect()
}

/// The `(N bytes)` a label announces.
fn announced_len(label: &str) -> Option<usize> {
	let end = label.rfind(" bytes)")?;
	let open = label[..end].rfind('(')?;
	label[open + 1..end].parse().ok()
}

#[test]
fn count_and_lengths() {
	let all = all();
	assert_eq!(all.len(), 50, "frames in §15");
	for f in &all {
		assert_eq!(
			Some(f.bytes.len()),
			announced_len(&f.label),
			"{} {}",
			f.section,
			f.label
		);
	}
}

/// Every NNSE fixture decodes with a valid checksum, every NavNet packet inside it too, and re-encoding
/// gives the same bytes.
#[test]
fn nnse_fixtures_round_trip() {
	for f in all().iter().filter(|f| f.section != "15.6") {
		let (frame, n) = Frame::decode(&f.bytes).unwrap_or_else(|e| panic!("{}: {e:?}", f.label));
		assert_eq!(n, f.bytes.len(), "{}", f.label);
		assert_eq!(frame.encode(), f.bytes, "{}", f.label);
		if frame.service == nnse::svc::NAVNET {
			let (p, m) = Packet::decode(&frame.payload).unwrap_or_else(|e| panic!("{}: {e:?}", f.label));
			assert_eq!(m, frame.payload.len());
			assert_eq!(p.encode(), frame.payload, "{}", f.label);
			assert_eq!((p.ack, p.seq), (0, 0), "NNSE NavNet seq/ack are 0: {}", f.label);
		}
	}
}

#[test]
fn classic_fixtures_round_trip() {
	for f in section("15.6") {
		let (p, n) = Packet::decode(&f.bytes).unwrap_or_else(|e| panic!("{}: {e:?}", f.label));
		assert_eq!(n, f.bytes.len());
		assert_eq!(p.encode(), f.bytes, "{}", f.label);
		assert!(p.data.len() <= packet::MAX_PLAIN);
	}
}

/// The host-side frames our code generates match the fixtures: ACKs of calculator frames and replies.
#[test]
fn generated_acks_match() {
	let f = all();
	let get = |label: &str| {
		f.iter()
			.find(|x| x.label.starts_with(label))
			.unwrap_or_else(|| panic!("{label}"))
	};
	let ack_of = |inbound: &Fixture| Frame::decode(&inbound.bytes).unwrap().0.ack().encode();
	// §15.1 service 8 request and our ACK.
	assert_eq!(ack_of(get("NNSE service 8 request")), get("NNSE ACK for it").bytes);
	// §15.2 record 01 and our ACK.
	let rec = f
		.iter()
		.find(|x| x.label.starts_with("stream: 6401:4020 -> 6400:8000 record 01"))
		.unwrap();
	let ack = f.iter().skip_while(|x| x.label != rec.label).nth(1).unwrap();
	assert_eq!(ack_of(rec), ack.bytes);
	// §15.3 the calculator's ACK of our retransmission keeps opt 08.
	let re = get("retransmission (opt 09)");
	let mut expected = Frame::decode(&re.bytes).unwrap().0.ack();
	expected.src = nnse::addr::CALC;
	expected.dst = nnse::addr::HOST;
	assert_eq!(expected.encode(), get("its ACK: opt 08 kept").bytes);
}
