//! Raw bulk pipe to one calculator. The USB implementation and the simulator both implement [`Transport`].

use std::time::Duration;

/// Which link framing a device speaks, decided by its USB product ID (and, on the CX II, the USB configuration).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Family {
	/// Original Nspire, Touchpad, CM and CX (and a CX II in USB configuration 2): classic NavNet packets
	/// (254-byte payload, seq/ack).
	Classic,
	/// CX II, CX II CAS and CX II-T in USB configuration 1: NavNet wrapped in NNSE framing (1440-byte payload).
	CxII,
}

/// Errors below the protocol layer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TransportError {
	/// Nothing arrived before the timeout.
	#[error("timed out")]
	Timeout,
	/// The device was unplugged or reset.
	#[error("device disconnected")]
	Disconnected,
	/// The device node exists but this user may not open it (typically a missing udev rule).
	#[error("permission denied: {0}")]
	PermissionDenied(String),
	/// Another process or driver holds the device.
	#[error("device busy: {0}")]
	Busy(String),
	/// Any other I/O failure, with a human-readable reason.
	#[error("{0}")]
	Io(String),
}

/// A bidirectional bulk pipe. One `write` is one bulk OUT transfer; one `read` returns one bulk IN transfer.
///
/// A transfer normally carries exactly one frame (NNSE) or packet (classic), as on real hardware; the protocol
/// layer still reassembles frames split over several reads and ignores the calculator's padding byte after
/// frames whose length is a multiple of 64 (protocol.md §2.6), so an implementation may pass bytes through
/// unchanged.
pub trait Transport: Send {
	/// Framing this device uses.
	fn family(&self) -> Family;

	/// Send one bulk OUT transfer. The implementation terminates transfers whose length is a multiple of the
	/// endpoint's packet size (zero-length packet).
	fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), TransportError>;

	/// Receive one bulk IN transfer into `buf` (at least 4096 bytes), returning the number of bytes received.
	/// Returns [`TransportError::Timeout`] if nothing arrived in time; no data may be lost by a timeout.
	fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, TransportError>;

	/// Wait for `d`. The library pauses between screenshots while it looks for a transfer dialog, and for
	/// [`crate::KEY_PAUSE`] (250 ms) after every key, as TI's software does: a burst of keys restarted a CX II-T.
	/// A simulator implements it in simulated time; the default sleeps the thread. An implementation that returns
	/// at once turns the key pace off on real hardware: only a simulator may.
	fn sleep(&mut self, d: Duration) {
		std::thread::sleep(d);
	}

	/// Make the calculator drop its link state and start a fresh handshake (a USB port reset on real hardware,
	/// protocol.md §2.4 and §2.8). Called by [`crate::Device`] to recover a broken link. The default reports
	/// that the transport cannot do it.
	fn reset(&mut self) -> Result<(), TransportError> {
		Err(TransportError::Io("this transport cannot reset the calculator".into()))
	}
}
