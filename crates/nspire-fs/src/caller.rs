//! Who a FUSE request comes from, so that a wait on the calculator ends when that process is told to stop. The
//! mount answers the kernel's `FUSE_INTERRUPT` with `ENOSYS`, so the kernel asks once at most; once a request is
//! with us, the process cannot even be killed until we answer.

use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use fuser::Errno;
use nspire_link::Cancel;

/// SIGHUP, SIGINT, SIGQUIT, SIGKILL and SIGTERM: closing a terminal, Ctrl+C, `kill`.
const STOP_SIGNALS: u64 = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 8) | (1 << 14);

thread_local! {
	/// The thread that sent the request this FUSE thread serves.
	static PID: Cell<u32> = const { Cell::new(0) };
	/// Why the last cancel check on this thread said stop.
	static STOPPED: Cell<Option<Errno>> = const { Cell::new(None) };
}

/// Record the sender of the request this thread serves now.
pub(crate) fn set(pid: u32) {
	PID.with(|p| p.set(pid));
	STOPPED.with(|s| s.set(None));
}

/// Whether thread `pid` has a stop signal pending (it waits in our request, so nothing is delivered), or has ended:
/// a read-ahead carries the pid of the reader that started it, and that reader waits for the page killably, so
/// Ctrl+C ends it while its read goes on here, and the next reader of the page waits for that read.
pub(crate) fn told_to_stop(pid: u32) -> bool {
	if pid == 0 {
		return false;
	}
	let status = match std::fs::read_to_string(format!("/proc/{pid}/status")) {
		Ok(s) => s,
		Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
	};
	let field = |key: &str| status.lines().find_map(|l| l.strip_prefix(key)).map(str::trim);
	let mask = |key: &str| field(key).and_then(|v| u64::from_str_radix(v, 16).ok()).unwrap_or(0);
	field("State:").is_some_and(|s| s.starts_with(['Z', 'X']))
		|| (mask("SigPnd:") | mask("ShdPnd:")) & !mask("SigBlk:") & STOP_SIGNALS != 0
}

/// Whether the sender of this thread's request was told to stop.
pub(crate) fn stopping() -> bool {
	told_to_stop(PID.with(Cell::get))
}

/// The cancel check for a request of this thread: stop when the sender is told to stop (`EINTR`), and with
/// `silence`, when the calculator has said nothing that long (`ETIMEDOUT`).
pub(crate) fn check(silence: Option<Duration>) -> Cancel {
	checker(PID.with(Cell::get), silence)
}

/// [`check`] for steps that must not stop half way: no stop signal ends them, only `silence` (`ETIMEDOUT`).
pub(crate) fn silence_only(silence: Duration) -> Cancel {
	checker(0, Some(silence))
}

fn checker(pid: u32, silence: Option<Duration>) -> Cancel {
	Arc::new(move |quiet| {
		let why = if told_to_stop(pid) {
			Errno::EINTR
		} else if silence.is_some_and(|s| quiet >= s) {
			Errno::ETIMEDOUT
		} else {
			return false;
		};
		STOPPED.with(|s| s.set(Some(why)));
		true
	})
}

/// Why a check on this thread stopped the last request, once.
pub(crate) fn stopped() -> Option<Errno> {
	STOPPED.with(Cell::take)
}

/// A stopped process: a signal sent to it stays pending, as for one waiting in a FUSE request.
#[cfg(test)]
pub(crate) struct Stopped(std::process::Child);

#[cfg(test)]
impl Stopped {
	pub(crate) fn new() -> Stopped {
		let s = Stopped(std::process::Command::new("sleep").arg("30").spawn().expect("sleep"));
		s.kill("-STOP");
		// A signal that comes before it has stopped ends it.
		while !std::fs::read_to_string(format!("/proc/{}/status", s.pid())).is_ok_and(|t| t.contains("\nState:\tT")) {
			std::thread::sleep(std::time::Duration::from_millis(5));
		}
		s
	}

	pub(crate) fn pid(&self) -> u32 {
		self.0.id()
	}

	pub(crate) fn kill(&self, sig: &str) {
		let ok = std::process::Command::new("kill")
			.args([sig, &self.pid().to_string()])
			.status()
			.is_ok_and(|s| s.success());
		assert!(ok, "kill {sig}");
	}
}

#[cfg(test)]
impl Drop for Stopped {
	fn drop(&mut self) {
		let _ = self.0.kill();
		let _ = self.0.wait();
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_pending_stop_signal_is_seen() {
		let p = Stopped::new();
		assert!(!told_to_stop(p.pid()));
		p.kill("-WINCH");
		assert!(!told_to_stop(p.pid()), "only stop signals count");
		p.kill("-TERM");
		assert!(told_to_stop(p.pid()));
		assert!(!told_to_stop(0));
	}

	#[test]
	fn an_ended_sender_counts_as_stopped() {
		let mut c = std::process::Command::new("true").spawn().expect("true");
		let pid = c.id();
		while std::fs::read_to_string(format!("/proc/{pid}/status")).is_ok_and(|s| !s.contains("\nState:\tZ")) {
			std::thread::sleep(Duration::from_millis(5));
		}
		assert!(told_to_stop(pid), "a zombie");
		c.wait().expect("reaped");
		assert!(told_to_stop(pid), "gone");
		assert!(!told_to_stop(std::process::id()), "this process");
	}
}
