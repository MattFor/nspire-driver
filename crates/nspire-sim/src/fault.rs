//! Fault injection. Faults are armed with [`crate::SimCalculator::inject`] and fire on the matching traffic;
//! counted faults disarm themselves, the others last until [`crate::SimCalculator::clear_faults`].

use std::time::Duration;

/// Direction of a bulk transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
	/// Host to device (bulk OUT).
	Out,
	/// Device to host (bulk IN).
	In,
}

/// Points in a session where [`Fault::DisconnectAt`] unplugs the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Phase {
	/// When the host answers the handshake (NNSE ADDR reply, classic address assignment).
	Handshake,
	/// When a request to this device service arrives, before it is processed.
	Request(u16),
	/// When the first file-contents packet of a PutFile arrives.
	FileUpload,
	/// Right after the host has read the first file-contents packet of a GetFile.
	FileDownload,
	/// Right after the host has read the screenshot header.
	Screenshot,
	/// When the first chunk of an OS image arrives.
	OsInstall,
}

/// One injectable fault.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Fault {
	/// Lose the next `count` transfers in `dir`. Lost OUT transfers are never seen by the device; lost IN
	/// transfers count as sent (the NNSE device then retransmits).
	Drop {
		/// Which direction.
		dir: Direction,
		/// How many transfers.
		count: u32,
	},
	/// Lose each transfer in `dir` with probability `percent`/100, from the seeded generator.
	Lossy {
		/// Which direction.
		dir: Direction,
		/// Loss probability in percent.
		percent: u8,
	},
	/// Damage the checksum of the next `count` transfers in `dir` (the receiver must drop them).
	CorruptChecksum {
		/// Which direction.
		dir: Direction,
		/// How many transfers.
		count: u32,
	},
	/// Deliver the next `count` transfers in `dir` twice.
	Duplicate {
		/// Which direction.
		dir: Direction,
		/// How many transfers.
		count: u32,
	},
	/// Hold back the device's next `count` ACK/NACK packets by `delay` (later output queues behind them).
	DelayAcks {
		/// Extra latency.
		delay: Duration,
		/// How many ACKs.
		count: u32,
	},
	/// Hold back the next `count` NavNet messages from device service `service` by `delay`, as a slow handheld
	/// does (later output queues behind them).
	SlowReplies {
		/// Device service ID, such as 0x4060 (files).
		service: u16,
		/// Extra latency.
		delay: Duration,
		/// How many messages.
		count: u32,
	},
	/// Process the next `count` host frames but send no ACK for them. libnspire reports a missing NNSE ACK
	/// as "Busy", which is what the real CX II-T CAS once answered for one file.
	WithholdAcks {
		/// How many frames.
		count: u32,
	},
	/// Unplug after this many more bytes have crossed the pipe (both directions); the transfer that crosses
	/// the limit fails with `Disconnected`.
	DisconnectAfterBytes(u64),
	/// Unplug at a protocol phase.
	DisconnectAt(Phase),
	/// Stop answering: host frames are swallowed and nothing is sent until the fault is cleared.
	Stall,
	/// Report no free storage: uploads and copies fail with `FF 02`.
	StorageFull,
	/// Send `count` IN transfers of random bytes (seeded) before the next real one.
	Garbage {
		/// How many transfers.
		count: u32,
	},
}

/// SplitMix64: small, seedable, deterministic.
#[derive(Clone, Debug)]
pub(crate) struct Rng(u64);

impl Rng {
	pub(crate) fn new(seed: u64) -> Rng {
		Rng(seed)
	}

	pub(crate) fn next(&mut self) -> u64 {
		self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
		z ^ (z >> 31)
	}

	/// Uniform in `0..n` (`n > 0`).
	pub(crate) fn below(&mut self, n: u64) -> u64 {
		self.next() % n.max(1)
	}
}

/// Armed faults.
#[derive(Clone, Debug, Default)]
pub(crate) struct Faults {
	pub(crate) armed: Vec<Fault>,
}

impl Faults {
	/// Consume one use of the first counted fault matching `pick`; `true` if one fired.
	pub(crate) fn take(&mut self, pick: impl Fn(&Fault) -> bool) -> bool {
		let Some(i) = self.armed.iter().position(pick) else {
			return false;
		};
		let spent = match &mut self.armed[i] {
			Fault::Drop { count, .. }
			| Fault::CorruptChecksum { count, .. }
			| Fault::Duplicate { count, .. }
			| Fault::DelayAcks { count, .. }
			| Fault::SlowReplies { count, .. }
			| Fault::WithholdAcks { count }
			| Fault::Garbage { count } => {
				*count = count.saturating_sub(1);
				*count == 0
			}
			Fault::DisconnectAt(_) => true,
			_ => false,
		};
		if spent {
			self.armed.remove(i);
		}
		true
	}

	pub(crate) fn has(&self, pick: impl Fn(&Fault) -> bool) -> bool {
		self.armed.iter().any(pick)
	}
}
