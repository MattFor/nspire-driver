//! `nspired`: the TI-Nspire daemon. Runs in the foreground and logs to stderr (`RUST_LOG` sets the level,
//! default `info`); `nspired wine-setup <prefix>` prepares a Wine prefix for TI's software.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use log::{error, info};
use nspired::daemon::{self, Bus, Config, Daemon, DesktopNotifier, FuseMounter, Mounter, Notifier, UsbBus};

const USAGE: &str = "\
Usage: nspired [--mount-dir DIR] [--wine-bridge] [--receive DIR] [--time-zone ZONE]
       nspired wine-setup PREFIX [--undo] [--dll FILE] [--wine PROGRAM]
       nspired --version | --help

Runs the TI-Nspire daemon in the foreground: calculators plugged in over USB are opened, mounted in
DIR/<calculator name> where file managers list them as devices (default $XDG_RUNTIME_DIR/nspire with
gvfs installed, else ~/nspire), announced with a desktop notification and served to other programs on
$XDG_RUNTIME_DIR/nspired/nspired.sock.

  --mount-dir DIR   mount calculators below DIR
  --wine-bridge     let TI's software under Wine use a calculator (on by default once wine-setup ran)
  --receive DIR     experimental: save documents that a handheld sends to this computer in DIR
  --time-zone ZONE  experimental: tell a CX II this time zone too, as TI's software does. ZONE is the
                    offset of standard time, with ,dst while daylight-saving time is on: +01:00,dst

wine-setup installs the bridge (winusb.dll, registry entries, dosdevices link) into a Wine prefix that
has TI-Nspire software; --undo removes it again. --dll names the bridge DLL (default: the installed
one), --wine the wine program (default: $WINE or wine).

Logging goes to stderr; RUST_LOG=debug shows more. Exit status 3: another nspired is running.";

fn main() -> ExitCode {
	env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
	let args: Vec<OsString> = std::env::args_os().skip(1).collect();
	let result = match args.first().and_then(|a| a.to_str()) {
		Some("--version" | "-V") => {
			println!("nspired {}", env!("CARGO_PKG_VERSION"));
			return ExitCode::SUCCESS;
		}
		Some("--help" | "-h") => {
			println!("{USAGE}");
			return ExitCode::SUCCESS;
		}
		Some("wine-setup") => wine_setup(&args[1..]),
		_ => run(&args),
	};
	match result {
		Ok(()) => ExitCode::SUCCESS,
		Err(Failure::Usage(msg)) => {
			eprintln!("nspired: {msg}\n\n{USAGE}");
			ExitCode::from(2)
		}
		Err(Failure::Running(msg)) => {
			error!("{msg}");
			ExitCode::from(3)
		}
		Err(Failure::Other(msg)) => {
			error!("{msg}");
			ExitCode::FAILURE
		}
	}
}

enum Failure {
	Usage(String),
	/// Another nspired holds the instance lock (exit status 3, so a service manager does not restart).
	Running(String),
	Other(String),
}

fn value(args: &mut std::slice::Iter<'_, OsString>, flag: &str) -> Result<PathBuf, Failure> {
	args.next()
		.map(PathBuf::from)
		.ok_or_else(|| Failure::Usage(format!("{flag} needs a value")))
}

/// `$XDG_CONFIG_HOME/nspired/wine-prefixes`: prefixes set up by wine-setup, one per line. The bridge runs while
/// it lists any.
fn prefixes_file() -> Option<PathBuf> {
	let config = std::env::var_os("XDG_CONFIG_HOME")
		.map(PathBuf::from)
		.filter(|p| p.is_absolute())
		.or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
	Some(config.join("nspired").join("wine-prefixes"))
}

fn read_prefixes(file: &Path) -> Vec<String> {
	fs::read_to_string(file)
		.map(|s| s.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect())
		.unwrap_or_default()
}

fn run(args: &[OsString]) -> Result<(), Failure> {
	let mut mount_dir = None;
	let mut receive_dir = None;
	let mut time = None;
	let mut wine_bridge = prefixes_file().is_some_and(|f| !read_prefixes(&f).is_empty());
	let mut it = args.iter();
	while let Some(a) = it.next() {
		match a.to_str() {
			Some("--mount-dir") => mount_dir = Some(value(&mut it, "--mount-dir")?),
			Some("--wine-bridge") => wine_bridge = true,
			Some("--receive") => receive_dir = Some(value(&mut it, "--receive")?),
			Some("--time-zone") => {
				let zone = value(&mut it, "--time-zone")?;
				let zone = zone.to_string_lossy();
				time = Some(time_zone(&zone).ok_or_else(|| {
					Failure::Usage(format!(
						"--time-zone {zone} is not an offset such as +01:00 or +01:00,dst"
					))
				})?);
			}
			_ => return Err(Failure::Usage(format!("unknown argument {}", a.to_string_lossy()))),
		}
	}
	let runtime = nspired::runtime_dir()
		.ok_or_else(|| Failure::Other("XDG_RUNTIME_DIR is not set and /run/user/<uid> does not exist".into()))?;
	let (default_dir, fallback) = daemon::default_mount_dirs(&runtime);
	let mut config = Config::new(runtime);
	match mount_dir {
		Some(d) if d.is_absolute() => config.mount_dir = Some(d),
		Some(d) => {
			return Err(Failure::Usage(format!(
				"--mount-dir {} is not an absolute path",
				d.display()
			)));
		}
		None => (config.mount_dir, config.mount_fallback) = (default_dir, fallback),
	}
	config.wine_bridge = wine_bridge;
	config.receive_dir = receive_dir;
	if let Some(time) = time {
		config.options.time = time;
	}
	info!("nspired {} starting", env!("CARGO_PKG_VERSION"));
	let signals = signal_hook::iterator::Signals::new([
		signal_hook::consts::SIGTERM,
		signal_hook::consts::SIGINT,
		signal_hook::consts::SIGHUP,
	])
	.map_err(|e| Failure::Other(format!("cannot handle signals: {e}")))?;
	let mounter: Arc<dyn Mounter> = Arc::new(FuseMounter);
	let (bus, notifier) = backend(&mut config)?;
	let daemon = Daemon::start(config, bus, Some(mounter), notifier).map_err(|e| match e.kind() {
		std::io::ErrorKind::AddrInUse => Failure::Running(e.to_string()),
		_ => Failure::Other(e.to_string()),
	})?;
	let mut signals = signals;
	if let Some(sig) = signals.forever().next() {
		info!("signal {sig}: shutting down");
	}
	daemon.shutdown();
	Ok(())
}

/// `+HH:MM` or `-HH:MM`, at most 14 hours, with `,dst` behind it during daylight-saving time.
fn time_zone(s: &str) -> Option<nspire_link::TimeSource> {
	let (offset, daylight_saving) = s.strip_suffix(",dst").map_or((s, false), |o| (o, true));
	let (east, clock) = match offset.split_at_checked(1)? {
		("+", c) => (true, c),
		("-", c) => (false, c),
		_ => return None,
	};
	let (h, m) = clock.split_once(':')?;
	let number = |s: &str| {
		let digits = s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit());
		digits.then(|| s.parse::<i16>().ok()).flatten()
	};
	let minutes = number(h)? * 60 + number(m).filter(|&m| m < 60)?;
	(minutes <= 14 * 60).then_some(nspire_link::TimeSource::Zoned {
		minutes_west: if east { -minutes } else { minutes },
		daylight_saving,
	})
}

type Backend = (Arc<dyn Bus>, Arc<dyn Notifier>);

/// USB and desktop notifications; with the `sim` feature and `NSPIRE_SIM` set, simulated calculators, log-only
/// notifications and no automount unless `--mount-dir` was given (tests must not touch the user's desktop).
#[cfg_attr(not(feature = "sim"), allow(unused_variables))]
fn backend(config: &mut Config) -> Result<Backend, Failure> {
	#[cfg(feature = "sim")]
	if let Some(spec) = std::env::var_os("NSPIRE_SIM") {
		let spec = spec
			.into_string()
			.map_err(|_| Failure::Usage("NSPIRE_SIM is not valid UTF-8".into()))?;
		let usb = daemon::SimUsb::from_spec(&spec).map_err(Failure::Usage)?;
		log::warn!("NSPIRE_SIM is set: serving simulated calculators ({spec}), not USB");
		config.options.time = nspire_link::TimeSource::Fixed(daemon::SIM_EPOCH);
		if !std::env::args().any(|a| a == "--mount-dir") {
			config.mount_dir = None;
		}
		config.mount_fallback = None;
		return Ok((Arc::new(usb), Arc::new(daemon::LogNotifier)));
	}
	// A test that sets NSPIRE_SIM must never reach the real calculator, even with a binary built without `sim`.
	#[cfg(not(feature = "sim"))]
	if std::env::var_os("NSPIRE_SIM").is_some() {
		return Err(Failure::Usage(
			"NSPIRE_SIM is set, but this nspired was built without the `sim` feature".into(),
		));
	}
	Ok((Arc::new(UsbBus::new()), Arc::new(DesktopNotifier::new())))
}

/// What to do without a bridge DLL. The release's own checksum file holds its checksum: the DLL is built with the
/// release, after this text.
fn no_dll() -> String {
	let version = env!("CARGO_PKG_VERSION");
	let release = concat!(
		env!("CARGO_PKG_REPOSITORY"),
		"/releases/download/v",
		env!("CARGO_PKG_VERSION")
	);
	let asset = format!("nspire-wine-v{version}-winusb.dll");
	format!(
		"cannot find the bridge DLL (winusb.dll). Download the one of nspired {version}, check it, and run \
		 wine-setup again with --dll {asset}:\n  \
		 curl -fLO {release}/{asset}\n  \
		 curl -fL {release}/SHA256SUMS | sha256sum --check --ignore-missing"
	)
}

/// The bridge DLL: `<prefix>/lib/nspire-driver/winusb.dll` next to an installed `nspired`, or the cross build
/// in a cargo target directory (`target/x86_64-pc-windows-gnu/<profile>/nspire_wine.dll`).
fn find_dll() -> Option<PathBuf> {
	let exe = std::env::current_exe().ok()?;
	let dir = exe.parent()?;
	let installed = dir.parent()?.join("lib/nspire-driver/winusb.dll");
	let profile = dir.file_name()?;
	let cross = dir
		.parent()?
		.join("x86_64-pc-windows-gnu")
		.join(profile)
		.join("nspire_wine.dll");
	[installed, cross].into_iter().find(|p| p.is_file())
}

fn wine_setup(args: &[OsString]) -> Result<(), Failure> {
	let (mut prefix, mut undo, mut dll, mut wine) = (None, false, None, None);
	let mut it = args.iter();
	while let Some(a) = it.next() {
		match a.to_str() {
			Some("--undo") => undo = true,
			Some("--dll") => dll = Some(value(&mut it, "--dll")?),
			Some("--wine") => wine = Some(value(&mut it, "--wine")?.into_os_string()),
			Some(s) if s.starts_with("--") => return Err(Failure::Usage(format!("unknown option {s}"))),
			_ if prefix.is_none() => prefix = Some(PathBuf::from(a)),
			_ => return Err(Failure::Usage("wine-setup takes one prefix".into())),
		}
	}
	let prefix = prefix.ok_or_else(|| Failure::Usage("wine-setup needs the Wine prefix".into()))?;
	let prefix = fs::canonicalize(&prefix).map_err(|e| Failure::Other(format!("{}: {e}", prefix.display())))?;
	let wine = wine
		.or_else(|| std::env::var_os("WINE"))
		.unwrap_or_else(|| "wine".into());
	let report = if undo {
		nspire_wine::setup::undo(&prefix, &wine)
	} else {
		let dll = dll.or_else(find_dll).ok_or_else(|| Failure::Other(no_dll()))?;
		nspire_wine::setup::install(&prefix, &dll, &wine)
	}
	.map_err(|e| Failure::Other(e.to_string()))?;
	for c in &report.changes {
		println!("{c}");
	}
	for w in &report.warnings {
		eprintln!("warning: {w}");
	}
	if report.changes.is_empty() {
		println!("nothing to change");
	}
	if let Some(file) = prefixes_file() {
		let mut list = read_prefixes(&file);
		let me = prefix.to_string_lossy().into_owned();
		list.retain(|p| *p != me);
		if !undo {
			list.push(me);
		}
		let written = match (list.is_empty(), file.parent()) {
			(true, _) => fs::remove_file(&file).or_else(|e| {
				if e.kind() == std::io::ErrorKind::NotFound {
					Ok(())
				} else {
					Err(e)
				}
			}),
			(false, Some(dir)) => fs::create_dir_all(dir).and_then(|()| fs::write(&file, list.join("\n") + "\n")),
			(false, None) => Ok(()),
		};
		if let Err(e) = written {
			eprintln!("warning: cannot update {}: {e}", file.display());
		}
	}
	if !undo {
		println!("Restart nspired so it starts the bridge, then start TI's software in this prefix.");
	}
	Ok(())
}
