//! Printing: results on standard output, status and warnings on standard error, progress bars on a terminal.

use std::fmt::Display;
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle, WeakProgressBar};
use nspire_link::{Cancel, DirEntry, EntryKind, Version};
use serde_json::{Value, json};

use crate::error::{CliError, Result};

/// A wait this long on the calculator is reported, once per wait.
const SLOW: Duration = Duration::from_secs(5);

/// The progress bar on the terminal, so that a notice goes above it.
static BAR: Mutex<Option<WeakProgressBar>> = Mutex::new(None);

/// How to print, from the global options. Copied into every command.
#[derive(Clone, Copy, Debug)]
pub struct Out {
	/// `--json`.
	pub json: bool,
	/// `--quiet`.
	pub quiet: bool,
}

impl Out {
	/// A status line ("sent a.py -> /a.tns") on standard error; not with `--quiet` or `--json`.
	pub fn status(&self, msg: impl Display) {
		if !self.quiet && !self.json {
			eprintln!("{msg}");
		}
	}

	/// A warning on standard error; not with `--quiet`.
	pub fn warn(&self, msg: impl Display) {
		if !self.quiet {
			eprintln!("nspire: warning: {msg}");
		}
	}

	/// A check for [`nspire_link::Calculator::set_cancel`] that stops nothing (Ctrl+C ends the program) but says
	/// so on standard error when the calculator keeps the command waiting; not with `--quiet`.
	pub fn waiting(&self) -> Option<Cancel> {
		if self.quiet {
			return None;
		}
		let shown = AtomicBool::new(false);
		Some(Arc::new(move |quiet| {
			if quiet < SLOW {
				shown.store(false, Ordering::Relaxed);
			} else if !shown.swap(true, Ordering::Relaxed) {
				let msg = "nspire: still waiting for the calculator (Ctrl+C stops)";
				let bar = BAR
					.lock()
					.unwrap_or_else(PoisonError::into_inner)
					.as_ref()
					.and_then(WeakProgressBar::upgrade);
				match bar {
					Some(b) => b.println(msg),
					None => eprintln!("{msg}"),
				}
			}
			false
		}))
	}

	/// Print text on standard output.
	pub fn print(&self, text: &str) -> Result<()> {
		write_stdout(text.as_bytes())
	}

	/// Print a JSON value on standard output.
	pub fn json(&self, v: &Value) -> Result<()> {
		let mut s = serde_json::to_string_pretty(v).map_err(|e| CliError::failure("json", e.to_string()))?;
		s.push('\n');
		write_stdout(s.as_bytes())
	}

	/// A progress bar of `total` bytes, drawn only on a terminal and not with `--quiet` or `--json`.
	pub fn bar(&self, total: u64, label: &str) -> Bar {
		if self.quiet || self.json || !io::stderr().is_terminal() {
			return Bar(None);
		}
		let bar = ProgressBar::with_draw_target(Some(total), ProgressDrawTarget::stderr());
		let style = ProgressStyle::with_template("{msg:20!} [{wide_bar}] {bytes:>9}/{total_bytes:<9} {eta:>3}")
			.map(|s| s.progress_chars("=> "))
			.unwrap_or_else(|_| ProgressStyle::default_bar());
		bar.set_style(style);
		bar.set_message(label.to_owned());
		*BAR.lock().unwrap_or_else(PoisonError::into_inner) = Some(bar.downgrade());
		Bar(Some(bar))
	}
}

/// Raw bytes on standard output; a closed pipe ends the command quietly.
pub fn write_stdout(bytes: &[u8]) -> Result<()> {
	let mut out = io::stdout().lock();
	out.write_all(bytes).and_then(|()| out.flush()).map_err(|e| {
		if e.kind() == io::ErrorKind::BrokenPipe {
			CliError::broken_pipe()
		} else {
			CliError::io(Path::new("standard output"), &e)
		}
	})
}

/// A progress bar that may be absent.
pub struct Bar(Option<ProgressBar>);

impl Bar {
	/// Report progress from the library.
	pub fn update(&self, p: nspire_link::Progress) {
		if let Some(b) = &self.0 {
			b.set_length(p.total);
			b.set_position(p.done);
		}
	}

	/// Remove the bar from the terminal (dropping it does the same).
	pub fn finish(self) {}
}

impl Drop for Bar {
	fn drop(&mut self) {
		if let Some(b) = &self.0 {
			b.finish_and_clear();
		}
	}
}

/// `6.4.0.74`.
pub fn version(v: Version) -> String {
	format!("{}.{}.{}.{}", v.major, v.minor, v.patch, v.build)
}

/// Seconds since 1970, if the time is after it.
pub fn unix(t: SystemTime) -> Option<u64> {
	t.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

/// `2025-11-17 12:30` in UTC (calculators keep no time zone).
pub fn date(t: SystemTime) -> String {
	let secs = unix(t).unwrap_or(0);
	let (y, m, d) = civil(secs / 86_400);
	format!(
		"{y:04}-{m:02}-{d:02} {:02}:{:02}",
		secs % 86_400 / 3600,
		secs % 3600 / 60
	)
}

/// `20251117-123000` in UTC, for folder names.
pub fn stamp(t: SystemTime) -> String {
	let secs = unix(t).unwrap_or(0);
	let (y, m, d) = civil(secs / 86_400);
	format!(
		"{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
		secs % 86_400 / 3600,
		secs % 3600 / 60,
		secs % 60
	)
}

/// Days since 1970-01-01 to (year, month, day); Howard Hinnant's `civil_from_days`.
fn civil(days: u64) -> (u64, u64, u64) {
	let z = days + 719_468;
	let era = z / 146_097;
	let doe = z - era * 146_097;
	let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
	let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
	let mp = (5 * doy + 2) / 153;
	let d = doy - (153 * mp + 2) / 5 + 1;
	let m = if mp < 10 { mp + 3 } else { mp - 9 };
	let y = yoe + era * 400 + u64::from(m <= 2);
	(y, m, d)
}

/// `12.3 MiB`.
pub fn size(bytes: u64) -> String {
	const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
	if bytes < 1024 {
		return format!("{bytes} B");
	}
	let mut v = bytes as f64 / 1024.0;
	let mut unit = 0;
	while v >= 1024.0 && unit < UNITS.len() - 1 {
		v /= 1024.0;
		unit += 1;
	}
	format!("{v:.1} {}", UNITS[unit])
}

/// `file` or `folder`.
pub fn kind(k: EntryKind) -> &'static str {
	match k {
		EntryKind::File => "file",
		EntryKind::Directory => "folder",
	}
}

/// One entry as JSON: name, path, kind, size, modified (Unix seconds or null).
pub fn entry_json(path: &str, e: &DirEntry) -> Value {
	json!({
		"name": e.name,
		"path": path,
		"kind": kind(e.kind),
		"size": e.size,
		"modified": e.modified.and_then(unix),
	})
}

/// One `ls` line: size, date, name (folders end in `/`).
pub fn entry_line(e: &DirEntry) -> String {
	let size = match e.kind {
		EntryKind::File => e.size.to_string(),
		EntryKind::Directory => "-".into(),
	};
	let date = e.modified.map_or_else(|| "-".into(), date);
	let slash = if e.kind == EntryKind::Directory { "/" } else { "" };
	format!("{size:>10}  {date:<16}  {}{slash}\n", e.name)
}

/// Rows as left-aligned columns two spaces apart (widths in characters), trailing spaces trimmed.
pub fn table(rows: &[Vec<String>]) -> String {
	let mut widths: Vec<usize> = Vec::new();
	for row in rows {
		for (i, cell) in row.iter().enumerate() {
			let w = cell.chars().count();
			match widths.get_mut(i) {
				Some(x) => *x = (*x).max(w),
				None => widths.push(w),
			}
		}
	}
	let mut text = String::new();
	for row in rows {
		let mut line = String::new();
		for (i, cell) in row.iter().enumerate() {
			line.push_str(cell);
			if i + 1 < row.len() {
				let pad = widths[i] - cell.chars().count() + 2;
				line.extend(std::iter::repeat_n(' ', pad));
			}
		}
		text.push_str(line.trim_end());
		text.push('\n');
	}
	text
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use super::*;

	#[test]
	fn dates() {
		assert_eq!(date(UNIX_EPOCH), "1970-01-01 00:00");
		assert_eq!(
			date(UNIX_EPOCH + Duration::from_secs(1_763_400_000)),
			"2025-11-17 17:20"
		);
		assert_eq!(date(UNIX_EPOCH + Duration::from_secs(951_782_400)), "2000-02-29 00:00");
		assert_eq!(
			stamp(UNIX_EPOCH + Duration::from_secs(4_107_542_399)),
			"21000228-235959"
		);
	}

	#[test]
	fn sizes() {
		assert_eq!(size(0), "0 B");
		assert_eq!(size(1023), "1023 B");
		assert_eq!(size(1024), "1.0 KiB");
		assert_eq!(size(96_862_208), "92.4 MiB");
	}
}
