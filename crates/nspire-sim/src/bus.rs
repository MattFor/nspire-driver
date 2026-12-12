//! A virtual USB bus for hotplug tests: attach and detach simulated handhelds and watch arrival/removal
//! events. Devices that leave the bus by themselves (reboot, power-off, [`SimCalculator::unplug`]) produce events
//! too, and come back with a new USB address, as real re-enumeration does.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};

use nspire_link::{Family, TransportError};

use crate::device::SimCalculator;
use crate::profile::TI_VENDOR_ID;

/// Handle of a device on a [`SimBus`], stable across re-enumerations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(pub u32);

/// What the host's USB enumeration would report about a device.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct UsbDevice {
	/// Bus handle.
	pub id: DeviceId,
	/// USB bus number (always 1).
	pub bus: u8,
	/// USB device address; changes on every re-enumeration.
	pub address: u8,
	/// Vendor ID (`0x0451`).
	pub vendor_id: u16,
	/// Product ID (`0xE012` or `0xE022`).
	pub product_id: u16,
	/// Product string descriptor.
	pub product: String,
	/// Framing the device speaks in its selected configuration.
	pub family: Family,
}

/// Hotplug event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BusEvent {
	/// A device appeared (attach, plug-in, power-on, return after a reboot).
	Arrived(UsbDevice),
	/// A device disappeared.
	Left(UsbDevice),
}

struct Slot {
	id: DeviceId,
	sim: SimCalculator,
	info: UsbDevice,
	address: Arc<AtomicU8>,
}

#[derive(Default)]
struct Inner {
	slots: Vec<Slot>,
	next_id: u32,
}

/// A virtual USB bus. Clones share the bus.
#[derive(Clone, Default)]
pub struct SimBus {
	inner: Arc<Mutex<Inner>>,
	subscribers: Arc<Mutex<Vec<Sender<BusEvent>>>>,
	next_address: Arc<AtomicU8>,
}

fn emit(subscribers: &Mutex<Vec<Sender<BusEvent>>>, event: &BusEvent) {
	let mut subs = subscribers.lock().unwrap_or_else(|e| e.into_inner());
	subs.retain(|s| s.send(event.clone()).is_ok());
}

impl SimBus {
	/// An empty bus.
	pub fn new() -> SimBus {
		SimBus::default()
	}

	fn lock(&self) -> MutexGuard<'_, Inner> {
		self.inner.lock().unwrap_or_else(|e| e.into_inner())
	}

	fn new_address(counter: &AtomicU8) -> u8 {
		// Addresses 1-127, wrapping like a long-running host.
		(counter.fetch_add(1, Ordering::Relaxed) % 127) + 1
	}

	/// Receive every event from now on.
	pub fn subscribe(&self) -> Receiver<BusEvent> {
		let (tx, rx) = channel();
		self.subscribers.lock().unwrap_or_else(|e| e.into_inner()).push(tx);
		rx
	}

	/// Attach a simulated handheld (plugging it in if it was unplugged). Emits [`BusEvent::Arrived`] when it
	/// is on the bus.
	pub fn attach(&self, sim: &SimCalculator) -> DeviceId {
		let profile = sim.profile();
		let mut inner = self.lock();
		inner.next_id += 1;
		let id = DeviceId(inner.next_id);
		let address = Arc::new(AtomicU8::new(SimBus::new_address(&self.next_address)));
		let info = UsbDevice {
			id,
			bus: 1,
			address: 0,
			vendor_id: TI_VENDOR_ID,
			product_id: profile.usb_product_id,
			product: profile.usb_product_string.clone(),
			family: profile.family(),
		};
		let hook = {
			let (subs, info, address, counter) = (
				Arc::clone(&self.subscribers),
				info.clone(),
				Arc::clone(&address),
				Arc::clone(&self.next_address),
			);
			Arc::new(move |present: bool| {
				if present {
					address.store(SimBus::new_address(&counter), Ordering::Relaxed);
				}
				let info = UsbDevice {
					address: address.load(Ordering::Relaxed),
					..info.clone()
				};
				emit(
					&subs,
					&if present {
						BusEvent::Arrived(info)
					} else {
						BusEvent::Left(info)
					},
				);
			})
		};
		sim.set_presence_hook(Some(hook));
		inner.slots.push(Slot {
			id,
			sim: sim.clone(),
			info: info.clone(),
			address: Arc::clone(&address),
		});
		drop(inner);
		if sim.is_present() {
			let info = UsbDevice {
				address: address.load(Ordering::Relaxed),
				..info
			};
			emit(&self.subscribers, &BusEvent::Arrived(info));
		} else {
			sim.plug();
		}
		id
	}

	/// Detach a device for good (cable pulled, never plugged back here). Emits [`BusEvent::Left`] if it was
	/// present. `false` for an unknown ID.
	pub fn detach(&self, id: DeviceId) -> bool {
		let slot = {
			let mut inner = self.lock();
			let Some(i) = inner.slots.iter().position(|s| s.id == id) else {
				return false;
			};
			inner.slots.remove(i)
		};
		slot.sim.unplug();
		slot.sim.set_presence_hook(None);
		true
	}

	/// Devices currently on the bus.
	pub fn devices(&self) -> Vec<UsbDevice> {
		let inner = self.lock();
		inner
			.slots
			.iter()
			.filter(|s| s.sim.is_present())
			.map(|s| UsbDevice {
				address: s.address.load(Ordering::Relaxed),
				..s.info.clone()
			})
			.collect()
	}

	/// The simulator behind `id`, for inspection and control.
	pub fn sim(&self, id: DeviceId) -> Option<SimCalculator> {
		self.lock().slots.iter().find(|s| s.id == id).map(|s| s.sim.clone())
	}

	/// Open a device as a host does (open, configure, port reset): the handshake starts.
	pub fn open(&self, id: DeviceId) -> Result<SimCalculator, TransportError> {
		self.sim(id).ok_or(TransportError::Disconnected)?.reopen()
	}

	/// Open without the port reset (a second host process; the handheld stays silent, §2.8).
	pub fn open_without_reset(&self, id: DeviceId) -> Result<SimCalculator, TransportError> {
		self.sim(id).ok_or(TransportError::Disconnected)?.open()
	}
}

impl std::fmt::Debug for SimBus {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("SimBus").field("devices", &self.devices()).finish()
	}
}
