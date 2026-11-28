//! `nspire_wine::setup` from the command line, until `nspired wine-setup` exists.
//!
//! ```text
//! cargo run -p nspire-wine --example wine-setup -- <prefix> <nspire_wine.dll>
//! cargo run -p nspire-wine --example wine-setup -- --undo <prefix>
//! ```
//!
//! `$WINE` names the wine binary (default `wine`).

#[cfg(not(unix))]
fn main() {
	eprintln!("wine-setup runs on Linux");
}

#[cfg(unix)]
fn main() -> std::process::ExitCode {
	use std::ffi::OsString;
	use std::path::Path;
	use std::process::ExitCode;

	let wine = std::env::var_os("WINE").unwrap_or_else(|| OsString::from("wine"));
	let args: Vec<OsString> = std::env::args_os().skip(1).collect();
	let result = match args.as_slice() {
		[flag, prefix] if flag == "--undo" => nspire_wine::setup::undo(Path::new(prefix), &wine),
		[prefix, dll] => nspire_wine::setup::install(Path::new(prefix), Path::new(dll), &wine),
		_ => {
			eprintln!("usage: wine-setup <prefix> <nspire_wine.dll> | wine-setup --undo <prefix>");
			return ExitCode::from(2);
		}
	};
	match result {
		Ok(report) => {
			report.changes.iter().for_each(|c| println!("{c}"));
			report.warnings.iter().for_each(|w| eprintln!("warning: {w}"));
			ExitCode::SUCCESS
		}
		Err(e) => {
			eprintln!("wine-setup: {e}");
			ExitCode::FAILURE
		}
	}
}
