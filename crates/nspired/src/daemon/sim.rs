//! Test hook (feature `sim`, not for users): the simulator's bus behind [`Bus`], so the daemon, and through the
//! `nspired` binary the CLI's and MCP server's tests, run against simulated calculators.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use nspire_link::{Family, Transport, TransportError};
use nspire_sim::{DeviceId, Model, SimBus, SimCalculator, Timestamps};
use nspire_wine::proto::Interface;

use super::bus::{Bus, BusDevice, BusTransport, default_interface};
use crate::permission_fix;

/// File timestamps of calculators made by [`SimUsb::from_spec`] (2025-11-17 17:20 UTC), the CLI simulator's.
pub const SIM_EPOCH: u32 = 1_763_400_000;

type Hook = Arc<dyn Fn() + Send + Sync>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
	m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A [`SimBus`] as the daemon's [`Bus`]. Devices sit at `usb:1-<n>` (`n` = the bus's device ID, from 1). With
/// [`SimUsb::reenumerate_on_reset`], a reset makes the device leave the bus for a moment and come back with a
/// new address, as a real CX II sometimes does.
#[derive(Clone, Default)]
pub struct SimUsb {
	/// The simulated bus: attach and detach calculators here.
	pub bus: SimBus,
	/// Resets re-enumerate the device.
	pub reenumerate_on_reset: Arc<AtomicBool>,
	/// How long opening a device takes.
	pub open_delay: Arc<Mutex<Duration>>,
	/// This many coming port resets fail (as when the device cannot be re-found after a reset).
	pub fail_resets: Arc<AtomicU32>,
	hidden: Arc<Mutex<Vec<u32>>>,
	/// Added to a device's bus address; bumped by each simulated re-enumeration.
	offsets: Arc<Mutex<HashMap<u32, u8>>>,
	changed: Arc<Mutex<Option<Hook>>>,
	opens: Arc<AtomicU32>,
}

impl std::fmt::Debug for SimUsb {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("SimUsb").field("bus", &self.bus).finish()
	}
}

impl SimUsb {
	/// An empty bus.
	pub fn new() -> SimUsb {
		SimUsb::default()
	}

	/// The `NSPIRE_SIM` value: models separated by commas, named like [`Model`] without `Nspire`, ignoring case
	/// (`cx2tcas,cx`). Same models get distinct IDs (the last character is the position), files have calendar
	/// timestamps from [`SIM_EPOCH`], as in the CLI's simulator.
	pub fn from_spec(spec: &str) -> Result<SimUsb, String> {
		let usb = SimUsb::new();
		for (i, name) in spec.split(',').map(str::trim).filter(|n| !n.is_empty()).enumerate() {
			let model = Model::ALL
				.into_iter()
				.find(|m| {
					format!("{m:?}")
						.strip_prefix("Nspire")
						.is_some_and(|n| n.eq_ignore_ascii_case(name))
				})
				.ok_or_else(|| format!("NSPIRE_SIM: unknown simulated model {name:?}"))?;
			let mut profile = model.profile();
			if i > 0 {
				let mut id = profile.device_id.clone();
				id.pop();
				id.push_str(&format!("{:X}", i % 16));
				profile = profile.with_device_id(&id);
			}
			let sim = SimCalculator::new(profile);
			sim.set_timestamps(Timestamps::Calendar(SIM_EPOCH));
			usb.bus.attach(&sim);
		}
		Ok(usb)
	}

	/// The port of a device on the bus.
	pub fn port(id: DeviceId) -> String {
		format!("usb:1-{}", id.0)
	}

	/// How many times the daemon opened a device.
	pub fn opens(&self) -> u32 {
		self.opens.load(Ordering::SeqCst)
	}

	fn offset(&self, id: u32) -> u8 {
		lock(&self.offsets).get(&id).copied().unwrap_or(0)
	}

	fn poke(&self) {
		if let Some(f) = lock(&self.changed).clone() {
			f();
		}
	}
}

impl Bus for SimUsb {
	fn devices(&self) -> Result<Vec<BusDevice>, TransportError> {
		let hidden = lock(&self.hidden).clone();
		Ok(self
			.bus
			.devices()
			.into_iter()
			.filter(|d| !hidden.contains(&d.id.0))
			.map(|d| BusDevice {
				port: SimUsb::port(d.id),
				address: d.address.wrapping_add(self.offset(d.id.0)),
				product_id: d.product_id,
				product: d.product,
			})
			.collect())
	}

	fn watch(&self, changed: Box<dyn Fn() + Send + Sync>) -> Result<(), TransportError> {
		let changed: Hook = Arc::from(changed);
		*lock(&self.changed) = Some(Arc::clone(&changed));
		let rx = self.bus.subscribe();
		thread::Builder::new()
			.name("sim-hotplug".into())
			.spawn(move || {
				for _ in rx {
					changed();
				}
			})
			.map(drop)
			.map_err(|e| TransportError::Io(e.to_string()))
	}

	fn open(&self, dev: &BusDevice) -> Result<Box<dyn BusTransport>, TransportError> {
		thread::sleep(*lock(&self.open_delay));
		let id: u32 = dev
			.port
			.strip_prefix("usb:1-")
			.and_then(|s| s.parse().ok())
			.ok_or(TransportError::Disconnected)?;
		let sim = self.bus.open(DeviceId(id)).map_err(|e| match e {
			TransportError::PermissionDenied(_) => TransportError::PermissionDenied(permission_fix(&dev.port)),
			e => e,
		})?;
		self.opens.fetch_add(1, Ordering::SeqCst);
		Ok(Box::new(SimTransport {
			sim,
			id,
			base: dev.address.wrapping_sub(self.offset(id)),
			usb: self.clone(),
		}))
	}
}

struct SimTransport {
	sim: SimCalculator,
	id: u32,
	/// The bus address of the enumeration this handle was opened on.
	base: u8,
	usb: SimUsb,
}

impl Transport for SimTransport {
	fn family(&self) -> Family {
		self.sim.family()
	}

	fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), TransportError> {
		self.sim.write(data, timeout)
	}

	fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, TransportError> {
		self.sim.read(buf, timeout)
	}

	fn sleep(&mut self, d: Duration) {
		self.sim.sleep(d);
	}

	fn reset(&mut self) -> Result<(), TransportError> {
		if self.usb.fail_resets.load(Ordering::SeqCst) > 0 {
			self.usb.fail_resets.fetch_sub(1, Ordering::SeqCst);
			return Err(TransportError::Io("simulated reset failure".into()));
		}
		// The real transport reopens the device and claims interface 0 before the port reset.
		self.sim.open()?;
		if self.usb.reenumerate_on_reset.load(Ordering::SeqCst) {
			lock(&self.usb.hidden).push(self.id);
			self.usb.poke();
			thread::sleep(Duration::from_millis(300));
			*lock(&self.usb.offsets).entry(self.id).or_default() += 1;
			lock(&self.usb.hidden).retain(|&i| i != self.id);
			self.usb.poke();
		}
		self.sim.reset()
	}
}

impl BusTransport for SimTransport {
	fn address(&self) -> u8 {
		self.base.wrapping_add(self.usb.offset(self.id))
	}

	fn interface(&self) -> Interface {
		default_interface(self.sim.family())
	}
}
