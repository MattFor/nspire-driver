//! Method 13 cipher layer: the 40-byte `TIEN` header and the 3DES counter keystream (spec section 3).

use des::TdesEde3;
use des::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};

use crate::Error;

/// Length of the encrypted header at the start of every method 13 payload.
pub(crate) const HEADER_LEN: usize = 40;

/// TI's fixed header key (3DES-EDE K1|K2|K3), public since TnsTools (spec section 3.2).
const HEADER_KEY: [u8; 24] = [
	0x79, 0xc4, 0xe0, 0xf4, 0x5e, 0xef, 0x7a, 0x5b, 0x70, 0x13, 0x7a, 0x57, 0xc2, 0xfd, 0x3d, 0x2c, 0xc2, 0x70, 0x7c,
	0xc1, 0xad, 0x2f, 0x15, 0x75,
];

const MAGIC: &[u8; 8] = b"TIEN0100";

/// Luna's published header (spec section 3.6); writers reuse it for every entry.
pub(crate) const LUNA_HEADER: [u8; HEADER_LEN] = [
	0x0f, 0xce, 0xd8, 0xd2, 0x81, 0x06, 0x86, 0x5b, 0x99, 0xdd, 0xa2, 0x3d, 0xd9, 0xe9, 0x4b, 0xd4, 0x31, 0xbb, 0x50,
	0xb6, 0x4d, 0xb3, 0x29, 0x24, 0x70, 0x60, 0x49, 0x38, 0x1c, 0x30, 0xf8, 0x99, 0x00, 0x4b, 0x92, 0x64, 0xe4, 0x58,
	0xe6, 0xbc,
];

/// What [`LUNA_HEADER`] decrypts to.
pub(crate) const LUNA_KEYS: EntryKeys = EntryKeys {
	key: [
		0x16, 0xa7, 0xa7, 0x32, 0x68, 0xa7, 0xba, 0x73, 0xd9, 0xa8, 0x86, 0xa4, 0x34, 0x45, 0x94, 0x10, 0x3d, 0x80,
		0x8c, 0xb5, 0xdf, 0xb3, 0x80, 0x6b,
	],
	seed: 0x6fe2_1307,
	period: 0x400,
};

/// The per-entry cipher parameters carried in a `TIEN` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EntryKeys {
	/// K1|K2|K3 of the body's 3DES-EDE key.
	pub key: [u8; 24],
	/// Counter start.
	pub seed: u32,
	/// Counter period in blocks.
	pub period: u32,
}

/// Opens a 40-byte `TIEN` header.
pub(crate) fn open_header(header: &[u8; HEADER_LEN], entry: &str) -> Result<EntryKeys, Error> {
	let cipher = tdes(&HEADER_KEY);
	let mut plain = [0u8; HEADER_LEN];
	for (out, block) in plain.as_chunks_mut::<8>().0.iter_mut().zip(header.as_chunks::<8>().0) {
		out.copy_from_slice(&decrypt_block(&cipher, to_block(block)));
	}
	if &plain[..8] != MAGIC {
		return Err(Error::entry(entry, "cipher header does not decrypt to TIEN0100"));
	}
	let period = u32::from_le_bytes(to_word(&plain[8..12]));
	if period == 0 {
		return Err(Error::entry(entry, "cipher header has a zero counter period"));
	}
	let seed = u32::from_le_bytes(to_word(&plain[12..16]));
	let mut key = [0u8; 24];
	for (out, packed) in key
		.as_chunks_mut::<8>()
		.0
		.iter_mut()
		.zip(plain[16..37].as_chunks::<7>().0)
	{
		out.copy_from_slice(&unpack_des_key(packed));
	}
	Ok(EntryKeys { key, seed, period })
}

/// Seals a header the way TI does (fresh keys per entry). Only tests need this: writers reuse Luna's header.
#[cfg(test)]
pub(crate) fn seal_header(keys: &EntryKeys) -> [u8; HEADER_LEN] {
	let mut plain = [0u8; HEADER_LEN];
	plain[..8].copy_from_slice(MAGIC);
	plain[8..12].copy_from_slice(&keys.period.to_le_bytes());
	plain[12..16].copy_from_slice(&keys.seed.to_le_bytes());
	for (i, k) in keys.key.as_chunks::<8>().0.iter().enumerate() {
		let bits = k.iter().fold(0u64, |acc, b| (acc << 7) | u64::from(b >> 1));
		plain[16 + 7 * i..23 + 7 * i].copy_from_slice(&bits.to_be_bytes()[1..]);
	}
	let cipher = tdes(&HEADER_KEY);
	let mut out = [0u8; HEADER_LEN];
	for (o, block) in out.as_chunks_mut::<8>().0.iter_mut().zip(plain.as_chunks::<8>().0) {
		o.copy_from_slice(&encrypt_block(&cipher, to_block(block)));
	}
	out
}

/// 56 packed key bits to an 8-byte DES key with odd parity in bit 0 (spec section 3.3).
pub(crate) fn unpack_des_key(packed: &[u8]) -> [u8; 8] {
	let bits = packed.iter().fold(0u64, |acc, &b| (acc << 8) | u64::from(b));
	let mut out = [0u8; 8];
	for (i, o) in out.iter_mut().enumerate() {
		let b = (((bits >> (49 - 7 * i)) & 0x7f) as u8) << 1;
		*o = b | u8::from(b.count_ones().is_multiple_of(2));
	}
	out
}

/// XORs `data` with the body keystream (spec section 3.4); encryption and decryption are the same.
pub(crate) fn apply_keystream(data: &mut [u8], keys: &EntryKeys) {
	let cipher = tdes(&keys.key);
	for (i, chunk) in data.chunks_mut(8).enumerate() {
		// Reduced by the period first, so the narrowing is exact.
		let step = (i as u64 % u64::from(keys.period)) as u32;
		let mut counter = [0u8; 8];
		counter[4..].copy_from_slice(&keys.seed.wrapping_add(step).to_le_bytes());
		let stream = encrypt_block(&cipher, counter);
		for (d, s) in chunk.iter_mut().zip(stream) {
			*d ^= s;
		}
	}
}

fn tdes(key: &[u8; 24]) -> TdesEde3 {
	TdesEde3::new(&(*key).into())
}

fn encrypt_block(cipher: &TdesEde3, block: [u8; 8]) -> [u8; 8] {
	let mut b = block.into();
	cipher.encrypt_block(&mut b);
	b.into()
}

fn decrypt_block(cipher: &TdesEde3, block: [u8; 8]) -> [u8; 8] {
	let mut b = block.into();
	cipher.decrypt_block(&mut b);
	b.into()
}

fn to_block(s: &[u8]) -> [u8; 8] {
	let mut b = [0u8; 8];
	b.copy_from_slice(s);
	b
}

fn to_word(s: &[u8]) -> [u8; 4] {
	let mut b = [0u8; 4];
	b.copy_from_slice(s);
	b
}

#[cfg(test)]
mod tests {
	use des::Des;

	use super::*;

	fn hex(s: &str) -> Vec<u8> {
		let s: String = s.split_whitespace().collect();
		(0..s.len())
			.step_by(2)
			.map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
			.collect()
	}

	fn des_encrypt(key: &str, plain: &[u8]) -> Vec<u8> {
		let key: [u8; 8] = hex(key).try_into().unwrap();
		let cipher = Des::new(&key.into());
		let mut b = to_block(plain).into();
		cipher.encrypt_block(&mut b);
		<[u8; 8]>::from(b).to_vec()
	}

	#[test]
	fn des_known_answers() {
		// Classic worked example (Stinson / Grabbe) and FIPS 81 appendix B.
		assert_eq!(
			des_encrypt("133457799BBCDFF1", &hex("0123456789ABCDEF")),
			hex("85E813540F0AB405")
		);
		assert_eq!(des_encrypt("0123456789abcdef", b"Now is t"), hex("3fa40e8a984d4815"));
	}

	#[test]
	fn tdes_known_answer_sp800_67() {
		// NIST SP 800-67 rev. 1 appendix B (the plaintext typo "qufck" is NIST's).
		let key: [u8; 24] = hex("0123456789ABCDEF 23456789ABCDEF01 456789ABCDEF0123")
			.try_into()
			.unwrap();
		let cipher = tdes(&key);
		let plain = b"The qufck brown fox jump";
		let out: Vec<u8> = plain
			.as_chunks::<8>()
			.0
			.iter()
			.flat_map(|b| encrypt_block(&cipher, to_block(b)))
			.collect();
		assert_eq!(out, hex("A826FD8CE53B855F CCE21C8112256FE6 68D5C05DD9B6B900"));
		let back: Vec<u8> = out
			.as_chunks::<8>()
			.0
			.iter()
			.flat_map(|b| decrypt_block(&cipher, to_block(b)))
			.collect();
		assert_eq!(back, plain);
	}

	#[test]
	fn tdes_with_equal_keys_is_des() {
		let k = hex("133457799BBCDFF1");
		let key: [u8; 24] = [k.clone(), k.clone(), k].concat().try_into().unwrap();
		assert_eq!(
			encrypt_block(&tdes(&key), to_block(&hex("0123456789ABCDEF"))).to_vec(),
			hex("85E813540F0AB405")
		);
	}

	#[test]
	fn unpack_matches_spec_example() {
		assert_eq!(
			unpack_des_key(&hex("30 79 58 c2 83 7e 9e")).to_vec(),
			hex("31 3d 57 19 29 1a fb 3d")
		);
	}

	#[test]
	fn header_key_yields_tien_magic_block() {
		// Spec section 3.2: the first ciphertext block of every method 13 payload.
		assert_eq!(
			encrypt_block(&tdes(&HEADER_KEY), *MAGIC).to_vec(),
			hex("0f ce d8 d2 81 06 86 5b")
		);
	}

	#[test]
	fn luna_header_decrypts_to_luna_keys() {
		assert_eq!(open_header(&LUNA_HEADER, "x").unwrap(), LUNA_KEYS);
		assert_eq!(seal_header(&LUNA_KEYS), LUNA_HEADER);
	}

	#[test]
	fn ti_style_header_round_trips() {
		let keys = EntryKeys {
			key: [0x5a; 24],
			seed: 0x1234_5678,
			period: 0x400,
		};
		let opened = open_header(&seal_header(&keys), "e").unwrap();
		assert_eq!(opened.seed, keys.seed);
		// Parity bits are recomputed, so compare the key bits only.
		let bits = |k: [u8; 24]| k.map(|b| b >> 1);
		assert_eq!(bits(opened.key), bits(keys.key));
	}

	#[test]
	fn bad_headers_are_rejected() {
		let mut h = LUNA_HEADER;
		h[0] ^= 1;
		assert!(matches!(open_header(&h, "e"), Err(Error::Entry { .. })));
		let zero = seal_header(&EntryKeys { period: 0, ..LUNA_KEYS });
		assert!(matches!(open_header(&zero, "e"), Err(Error::Entry { .. })));
	}

	#[test]
	fn keystream_known_answers() {
		// Values from an independent 3DES implementation (pycryptodome) with Luna's keys.
		let mut zero = vec![0u8; 8 * 0x401];
		apply_keystream(&mut zero, &LUNA_KEYS);
		assert_eq!(&zero[..8], &hex("5c8a8713eb07f05d")[..]);
		assert_eq!(&zero[8..16], &hex("745329c3ee6a1872")[..]);
		assert_eq!(&zero[8 * 0x3ff..8 * 0x400], &hex("e3eab990c74d777b")[..]);
		// The counter wraps after `period` blocks.
		assert_eq!(&zero[8 * 0x400..], &zero[..8]);
	}

	#[test]
	fn keystream_counter_wraps_mod_2_32() {
		let keys = EntryKeys {
			seed: u32::MAX,
			..LUNA_KEYS
		};
		let mut data = vec![0u8; 16];
		apply_keystream(&mut data, &keys);
		assert_eq!(&data[8..], &hex("889d3dbd619a87fa")[..]);
	}

	#[test]
	fn keystream_is_an_involution_with_partial_block() {
		let original: Vec<u8> = (0..1001u32).map(|i| (i * 7) as u8).collect();
		let mut data = original.clone();
		apply_keystream(&mut data, &LUNA_KEYS);
		assert_ne!(data, original);
		apply_keystream(&mut data, &LUNA_KEYS);
		assert_eq!(data, original);
	}
}
