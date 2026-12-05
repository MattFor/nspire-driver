//! The simulator test backend (cargo feature `sim`, off by default; only this crate's tests enable it).
//!
//! - `NSPIRE_SIM=<model>[=<state dir>][,<model>[=<state dir>]...]`: one simulated calculator per item, models
//!   named like `nspire_sim::Model` without the `Nspire` prefix (`cx2tcas`, `cx`, `casclickpad` ...). An empty
//!   value means no calculator. With a state dir the simulated filesystem is loaded from that folder (one
//!   local file per calculator file) and written back when the command ends, so state survives between runs.
//! - `NSPIRE_SIM_FAULTS=<fault>,...`: `storage-full`, `stall`, `unplug-upload`, `unplug-download`,
//!   `unplug-screenshot`, `unplug-os`, `unplug-after=<bytes>`, `permission-denied`, `busy`,
//!   `refuse-os=<status byte>`, `swap` (every open after the first finds another calculator ID at the port).
//! - `NSPIRE_SIM_LOG=<file>`: when the command ends, append what the handheld saw (`key <ascii> <scancode>
//!   <modifier>`, `dialog <open dialog or none>`, `os-installs <n>`, `key-bursts <n>` for keys that came too
//!   fast, `sim-ms <n>` for the simulated time that passed).

use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use nspire_link::{Device, Error as LinkError, Options, TimeSource, TransportError};
use nspire_sim::{Fault, Model, OpenRefusal, Phase, SimCalculator, Timestamps};
use nspired::{ConnectError, DeviceState, DeviceSummary};

use super::{Conn, Found, usb_product};
use crate::error::{CliError, Result};

/// One simulated calculator of a listing.
#[derive(Clone)]
pub(super) struct Spec {
	model: Model,
	state: Option<PathBuf>,
	id: String,
}

/// A failed open, as `nspired` reports it for a real calculator.
fn open_error(port: &str, e: LinkError) -> CliError {
	match e {
		LinkError::Transport(TransportError::PermissionDenied(_)) => {
			ConnectError::PermissionDenied(nspired::permission_fix(port)).into()
		}
		e => e.into(),
	}
}

/// File and folder timestamps of the simulated calculators (2025-11-17 17:20 UTC).
const SIM_EPOCH: u32 = 1_763_400_000;

fn has_fault(name: &str) -> bool {
	std::env::var("NSPIRE_SIM_FAULTS").is_ok_and(|f| f.split(',').any(|x| x.trim() == name))
}

/// The calculators, listed as the daemon would list them: ID and name known, model and OS left to device
/// information; an armed open refusal shows as the device's state.
pub(super) fn list(spec: OsString) -> Result<Vec<Found>> {
	let spec = spec
		.into_string()
		.map_err(|_| CliError::usage("NSPIRE_SIM is not valid UTF-8"))?;
	spec.split(',')
		.filter(|item| !item.trim().is_empty())
		.enumerate()
		.map(|(index, item)| {
			let (name, state) = match item.split_once('=') {
				Some((m, dir)) => (m.trim(), Some(PathBuf::from(dir))),
				None => (item.trim(), None),
			};
			let model = Model::ALL
				.into_iter()
				.find(|m| {
					format!("{m:?}")
						.strip_prefix("Nspire")
						.is_some_and(|n| n.eq_ignore_ascii_case(name))
				})
				.ok_or_else(|| CliError::usage(format!("NSPIRE_SIM: unknown simulated model {name:?}")))?;
			let profile = model.profile();
			let mut id = profile.device_id.clone();
			if index > 0 {
				id.pop();
				id.push_str(&format!("{:X}", index % 16));
			}
			let port = format!("usb:1-{}", index + 1);
			let (device_state, message) = if has_fault("permission-denied") {
				(DeviceState::PermissionDenied, Some(nspired::permission_fix(&port)))
			} else if has_fault("busy") {
				(
					DeviceState::Busy,
					Some(format!("the calculator at {port} is held by another program")),
				)
			} else {
				(DeviceState::Ready, None)
			};
			let name = if device_state == DeviceState::Ready {
				profile.name.clone()
			} else {
				usb_product(profile.usb_product_id)
			};
			Ok(Found {
				index,
				summary: DeviceSummary {
					id: (device_state == DeviceState::Ready).then(|| id.clone()),
					port,
					name,
					model: None,
					os_version: None,
					state: device_state,
					message,
					mount: None,
					product_id: profile.usb_product_id,
				},
				sim: Some(Spec { model, state, id }),
			})
		})
		.collect()
}

pub(super) fn open(spec: &Spec, port: &str) -> Result<Conn> {
	static OPENS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
	let mut id = spec.id.clone();
	if OPENS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) > 0 && has_fault("swap") {
		let last = id.pop();
		id.push(if last == Some('F') { 'E' } else { 'F' });
	}
	let sim = SimCalculator::new(spec.model.profile().with_device_id(&id));
	sim.set_timestamps(Timestamps::Calendar(SIM_EPOCH));
	if let Some(dir) = &spec.state {
		load(&sim, dir)?;
	}
	let mut faults = Vec::new();
	let names = std::env::var("NSPIRE_SIM_FAULTS").unwrap_or_default();
	for name in names.split(',').map(str::trim).filter(|n| !n.is_empty()) {
		let (name, arg) = name.split_once('=').unwrap_or((name, ""));
		let number = || {
			arg.parse::<u64>()
				.map_err(|_| CliError::usage(format!("NSPIRE_SIM_FAULTS: {name} needs a number")))
		};
		match name {
			"storage-full" => faults.push(Fault::StorageFull),
			"stall" => faults.push(Fault::Stall),
			"unplug-upload" => faults.push(Fault::DisconnectAt(Phase::FileUpload)),
			"unplug-download" => faults.push(Fault::DisconnectAt(Phase::FileDownload)),
			"unplug-screenshot" => faults.push(Fault::DisconnectAt(Phase::Screenshot)),
			"unplug-os" => faults.push(Fault::DisconnectAt(Phase::OsInstall)),
			"unplug-after" => faults.push(Fault::DisconnectAfterBytes(number()?)),
			"permission-denied" => sim.set_open_refusal(Some(OpenRefusal::PermissionDenied)),
			"busy" => sim.set_open_refusal(Some(OpenRefusal::Busy)),
			"refuse-os" => sim.set_os_install_refusal(Some((number()? % 256) as u8)),
			"swap" => {}
			_ => return Err(CliError::usage(format!("NSPIRE_SIM_FAULTS: unknown fault {name:?}"))),
		}
	}
	// Opening fails here if a refusal is armed, as `Device::open_usb` would.
	sim.reopen().map_err(|e| open_error(port, e.into()))?;
	let opts = Options {
		time: TimeSource::Fixed(SIM_EPOCH),
		..Options::default()
	};
	let dev = Device::connect_with(sim.clone(), opts).map_err(|e| open_error(port, e))?;
	for f in faults {
		sim.inject(f);
	}
	let state = spec.state.clone();
	Ok(Conn {
		calc: Box::new(dev),
		on_close: Some(Box::new(move || {
			if let Some(dir) = state {
				save(&sim, &dir)?;
			}
			match std::env::var_os("NSPIRE_SIM_LOG") {
				Some(log) => write_log(&sim, Path::new(&log)),
				None => Ok(()),
			}
		})),
	})
}

fn load(sim: &SimCalculator, dir: &Path) -> Result<()> {
	fn walk(sim: &SimCalculator, dir: &Path, prefix: &str) -> Result<()> {
		let mut entries: Vec<_> = fs::read_dir(dir)
			.map_err(|e| CliError::io(dir, &e))?
			.collect::<std::io::Result<_>>()
			.map_err(|e| CliError::io(dir, &e))?;
		entries.sort_by_key(fs::DirEntry::file_name);
		for e in entries {
			let name = e.file_name().to_string_lossy().into_owned();
			let path = format!("{prefix}/{name}");
			let local = e.path();
			let added = if local.is_dir() {
				sim.with_fs(|f| f.add_dir(&path, SIM_EPOCH))
					.map(|()| walk(sim, &local, &path))
			} else {
				let data = fs::read(&local).map_err(|e| CliError::io(&local, &e))?;
				sim.with_fs(|f| f.add_file(&path, &data, SIM_EPOCH)).map(|()| Ok(()))
			};
			added.map_err(|status| CliError::usage(format!("simulator refused {path}: status {status:#04x}")))??;
		}
		Ok(())
	}
	if dir.exists() { walk(sim, dir, "") } else { Ok(()) }
}

fn save(sim: &SimCalculator, dir: &Path) -> Result<()> {
	let io = |p: &Path, e: std::io::Error| CliError::io(p, &e);
	if dir.exists() {
		for e in fs::read_dir(dir).map_err(|e| io(dir, e))? {
			let p = e.map_err(|e| io(dir, e))?.path();
			if p.is_dir() {
				fs::remove_dir_all(&p)
			} else {
				fs::remove_file(&p)
			}
			.map_err(|e| io(&p, e))?;
		}
	}
	fs::create_dir_all(dir).map_err(|e| io(dir, e))?;
	let tree = sim.with_fs(|f| {
		f.walk()
			.into_iter()
			.map(|(path, e)| {
				let data = if e.is_dir {
					None
				} else {
					f.read(&path).ok().map(<[u8]>::to_vec)
				};
				(path, data)
			})
			.collect::<Vec<_>>()
	});
	for (path, data) in tree {
		let local = dir.join(path.trim_start_matches('/'));
		match data {
			None => fs::create_dir_all(&local),
			Some(d) => fs::write(&local, d),
		}
		.map_err(|e| io(&local, e))?;
	}
	Ok(())
}

fn write_log(sim: &SimCalculator, path: &Path) -> Result<()> {
	let mut log = String::new();
	for k in sim.keys() {
		log.push_str(&format!("key {} {} {}\n", k.ascii, k.scancode, k.modifier));
	}
	match sim.dialog() {
		Some(d) => log.push_str(&format!("dialog {d:?}\n")),
		None => log.push_str("dialog none\n"),
	}
	log.push_str(&format!("os-installs {}\n", sim.installed_os_images().len()));
	log.push_str(&format!("key-bursts {}\n", sim.key_bursts()));
	log.push_str(&format!("sim-ms {}\n", sim.now().as_millis()));
	fs::OpenOptions::new()
		.create(true)
		.append(true)
		.open(path)
		.and_then(|mut f| f.write_all(log.as_bytes()))
		.map_err(|e| CliError::io(path, &e))
}
