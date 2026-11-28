//! Hostile input through the public API: random documents and random damage never panic.

use nspire_tns::{Document, lua_script, notes, python_program};
use proptest::prelude::*;

fn valid() -> Vec<Vec<u8>> {
	vec![
		python_program("p", "print('x')\n").expect("python"),
		notes("T", "a <b> & c\n\nd").expect("notes"),
		lua_script("function on.paint(gc) end").expect("lua"),
	]
}

proptest! {
	#![proptest_config(ProptestConfig::with_cases(1024))]

	#[test]
	fn random_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..2048)) {
		let _ = Document::read(&data);
	}

	#[test]
	fn random_bytes_with_tns_signatures_never_panic(body in proptest::collection::vec(any::<u8>(), 0..1024)) {
		let mut data = b"*TIMLP0500".to_vec();
		data.extend_from_slice(&body);
		data.extend_from_slice(b"TIPD");
		data.extend_from_slice(&body[..body.len().min(18)]);
		let _ = Document::read(&data);
	}

	#[test]
	fn byte_flips_never_panic(which in 0..3usize, flips in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..16)) {
		let mut data = valid().swap_remove(which);
		for (at, v) in flips {
			let i = at % data.len();
			data[i] = v;
		}
		let _ = Document::read(&data);
	}

	#[test]
	fn splices_never_panic(which in 0..3usize, cut in any::<usize>(), len in 0..64usize, junk in proptest::collection::vec(any::<u8>(), 0..64)) {
		let mut data = valid().swap_remove(which);
		let at = cut % data.len();
		let end = (at + len).min(data.len());
		data.splice(at..end, junk);
		let _ = Document::read(&data);
	}
}
