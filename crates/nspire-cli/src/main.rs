//! `nspire`: files, document previews, screenshots, key presses, backups and OS installation for TI-Nspire
//! calculators. See `nspire --help` and the crate README.

mod backend;
mod backup;
mod cli;
mod device;
mod doc;
mod error;
mod files;
mod output;
mod remote;

use std::process::ExitCode;

use clap::{CommandFactory, Parser};
use nspire_link::Calculator;

use crate::cli::{Cli, Command};
use crate::error::Result;
use crate::output::Out;

/// What a command runs with: output settings and the calculator, connected on first use.
pub struct Ctx {
	/// Output settings.
	pub out: Out,
	device: Option<String>,
	conn: Option<backend::Conn>,
}

impl Ctx {
	/// The calculator; connects on the first call.
	pub fn calc(&mut self) -> Result<&mut dyn Calculator> {
		let conn = match self.conn.take() {
			Some(c) => c,
			None => {
				let mut c = backend::connect(self.device.as_deref())?;
				c.calc.set_cancel(self.out.waiting());
				c
			}
		};
		Ok(self.conn.insert(conn).calc.as_mut())
	}

	/// End the session (the next [`Ctx::calc`] connects again).
	pub fn close(&mut self) -> Result<()> {
		self.conn.take().map_or(Ok(()), backend::Conn::close)
	}
}

fn main() -> ExitCode {
	let cli = Cli::parse();
	let g = &cli.global;
	init_logger(match (g.quiet, g.verbose) {
		(true, _) => log::LevelFilter::Error,
		(false, 0) => log::LevelFilter::Warn,
		(false, 1) => log::LevelFilter::Info,
		(false, 2) => log::LevelFilter::Debug,
		_ => log::LevelFilter::Trace,
	});
	let mut ctx = Ctx {
		out: Out {
			json: g.json,
			quiet: g.quiet,
		},
		device: g.device.clone(),
		conn: None,
	};
	let json = g.json;
	let result = run(&mut ctx, cli.command);
	// The session is closed even after a failure (the simulator keeps what was done).
	let closed = ctx.close();
	match result.and(closed) {
		Ok(()) => ExitCode::SUCCESS,
		Err(e) => {
			e.report(json);
			ExitCode::from(e.code)
		}
	}
}

fn run(ctx: &mut Ctx, command: Command) -> Result<()> {
	// A test that sets NSPIRE_SIM must never reach the real calculator, even with a binary built without `sim`.
	#[cfg(not(feature = "sim"))]
	if std::env::var_os("NSPIRE_SIM").is_some() {
		return Err(error::CliError::usage(
			"NSPIRE_SIM is set, but this nspire was built without the `sim` feature",
		));
	}
	match command {
		Command::Devices => device::devices(ctx),
		Command::Info => device::info(ctx),
		Command::Ls { path } => files::ls(ctx, &path),
		Command::Tree { path } => files::tree(ctx, &path),
		Command::Get(a) => files::get(ctx, &a),
		Command::Put(a) => files::put(ctx, &a),
		Command::Rm { recursive, paths } => files::rm(ctx, &paths, recursive),
		Command::Mkdir { parents, paths } => files::mkdir(ctx, &paths, parents),
		Command::Rmdir { paths } => files::rmdir(ctx, &paths),
		Command::Mv(a) => files::mv(ctx, &a, false),
		Command::Cp(a) => files::mv(ctx, &a, true),
		Command::Cat { remote, docs } => doc::cat(ctx, &docs, remote),
		Command::Shot { out } => device::shot(ctx, &out),
		Command::Key { list, names } => device::key(ctx, &names, list),
		Command::Type { text } => device::type_text(ctx, &text.join(" ")),
		Command::Backup { dir } => backup::backup(ctx, dir),
		Command::Restore { dir, force } => backup::restore(ctx, &dir, force),
		Command::OsInstall { file, yes, force } => device::os_install(ctx, &file, yes, force),
		Command::OsUpdate(a) => device::os_update(ctx, &a),
		Command::Completions { shell } => {
			let mut buf = Vec::new();
			clap_complete::generate(shell, &mut Cli::command(), "nspire", &mut buf);
			output::write_stdout(&buf)
		}
		Command::Man { dir } => man(ctx.out, dir),
	}
}

fn man(out: Out, dir: Option<std::path::PathBuf>) -> Result<()> {
	let cmd = Cli::command();
	match dir {
		Some(dir) => {
			clap_mangen::generate_to(cmd, &dir).map_err(|e| error::CliError::io(&dir, &e))?;
			out.status(format!("wrote man pages to {}", dir.display()));
			Ok(())
		}
		None => {
			let mut buf = Vec::new();
			clap_mangen::Man::new(cmd)
				.render(&mut buf)
				.map_err(|e| error::CliError::io(std::path::Path::new("man page"), &e))?;
			output::write_stdout(&buf)
		}
	}
}

/// Library log lines on standard error, `nspire: <level>: <message>`.
struct Logger(log::LevelFilter);

impl log::Log for Logger {
	fn enabled(&self, m: &log::Metadata<'_>) -> bool {
		// nusb logs every failure it returns at error level; the CLI reports those errors itself.
		let floor = if m.target().starts_with("nusb") {
			log::Level::Debug
		} else {
			m.level()
		};
		floor <= self.0
	}

	fn log(&self, r: &log::Record<'_>) {
		if self.enabled(r.metadata()) {
			eprintln!("nspire: {}: {}", r.level().as_str().to_ascii_lowercase(), r.args());
		}
	}

	fn flush(&self) {}
}

fn init_logger(level: log::LevelFilter) {
	if log::set_boxed_logger(Box::new(Logger(level))).is_ok() {
		log::set_max_level(level);
	}
}
