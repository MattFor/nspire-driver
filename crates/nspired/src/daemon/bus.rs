//! The USB side of the daemon behind a trait, so the simulator's bus can stand in for it in tests: [`Bus`] lists
//! and opens calculators and reports hotplug, [`BusTransport`] is an opened one. [`UsbBus`] is the real bus
//! (`nusb`).

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread;
use std::time::Duration;

use futures_core::Stream;
use log::{debug, warn};
use nspire_link::usb::{self, Config, UsbTransport};
use nspire_link::{Family, Transport, TransportError};
use nspire_wine::proto::{Endpoint, Interface};
use nusb::MaybeFuture;

use crate::{permission_fix, port_name};

/// A calculator as bus enumeration reports it (nothing opened).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusDevice {
	/// Physical location, stable across re-enumeration: `usb:<bus>-<ports>` (see [`crate::port_name`]).
	pub port: String,
	/// Current USB address; changes whenever the device re-enumerates.
	pub address: u8,
	/// USB product ID.
	pub product_id: u16,
	/// USB product string or model name.
	pub product: String,
}

/// An opened calculator: the raw pipe plus what the daemon needs to track it.
pub trait BusTransport: Transport {
	/// The USB address the transport currently talks to (it changes when a reset re-enumerates the device).
	fn address(&self) -> u8;

	/// The interface descriptor reported to TI's software through the Wine bridge.
	fn interface(&self) -> Interface;
}

/// A source of calculators.
pub trait Bus: Send + Sync {
	/// Every calculator on the bus now.
	fn devices(&self) -> Result<Vec<BusDevice>, TransportError>;

	/// Call `changed` (from any thread) whenever devices may have come or gone. `Err` when hotplug events are
	/// unavailable; the daemon then relies on polling [`Bus::devices`].
	fn watch(&self, changed: Box<dyn Fn() + Send + Sync>) -> Result<(), TransportError>;

	/// Open a calculator and reset it so its handshake starts. Must not disturb a device another program holds:
	/// that is [`TransportError::Busy`].
	fn open(&self, dev: &BusDevice) -> Result<Box<dyn BusTransport>, TransportError>;
}

/// The interface of a handheld in configuration 1 (bulk 0x81 / 0x01; 512-byte packets on the CX II, 64 on
/// classic models), for buses without real descriptors.
pub fn default_interface(family: Family) -> Interface {
	let mps = if family == Family::CxII { 512 } else { 64 };
	Interface {
		class: 0xFF,
		subclass: 0x02,
		protocol: 0x00,
		endpoints: [0x81, 0x01]
			.into_iter()
			.map(|address| Endpoint {
				address,
				attributes: 2,
				max_packet_size: mps,
			})
			.collect(),
	}
}

/// Real USB through `nusb`: enumeration from sysfs, hotplug from udev's netlink broadcast (events arrive after
/// udev applied its rules, so permissions are already set).
#[derive(Debug, Default)]
pub struct UsbBus;

impl UsbBus {
	/// The real bus.
	pub fn new() -> UsbBus {
		UsbBus
	}
}

struct ThreadWaker(thread::Thread);

impl Wake for ThreadWaker {
	fn wake(self: Arc<Self>) {
		self.0.unpark();
	}
}

/// Interface 0 of configuration 1 as its descriptors give it (what Windows' WinUSB reports to TI's software), and
/// whether another program holds the device: claiming interface 0 and letting it go again tells without the reset
/// that opening a [`UsbTransport`] does (a reset would knock that program off).
fn probe(bus: u8, address: u8, port: &str) -> Result<Interface, TransportError> {
	let info = nusb::list_devices()
		.wait()
		.map_err(|e| TransportError::Io(e.to_string()))?
		.find(|d| d.busnum() == bus && d.device_address() == address)
		.ok_or(TransportError::Disconnected)?;
	let classify = |e: nusb::Error| match e.kind() {
		nusb::ErrorKind::PermissionDenied => TransportError::PermissionDenied(permission_fix(port)),
		nusb::ErrorKind::Busy => TransportError::Busy(format!("another program is using the calculator at {port}")),
		nusb::ErrorKind::Disconnected | nusb::ErrorKind::NotFound => TransportError::Disconnected,
		_ => TransportError::Io(format!("{port}: {e}")),
	};
	let dev = info.open().wait().map_err(classify)?;
	let iface = dev
		.configurations()
		.find(|c| c.configuration_value() == 1)
		.and_then(|c| {
			let alt = c
				.interface_alt_settings()
				.find(|i| i.interface_number() == 0 && i.alternate_setting() == 0)?;
			Some(Interface {
				class: alt.class(),
				subclass: alt.subclass(),
				protocol: alt.protocol(),
				endpoints: alt
					.endpoints()
					.map(|e| Endpoint {
						address: e.address(),
						attributes: e.attributes(),
						max_packet_size: e.max_packet_size_raw(),
					})
					.collect(),
			})
		})
		.unwrap_or_else(|| {
			warn!("{port}: no interface 0 in configuration 1; assuming the CX II's");
			default_interface(Family::CxII)
		});
	dev.claim_interface(0).wait().map_err(classify)?;
	Ok(iface)
}

impl Bus for UsbBus {
	fn devices(&self) -> Result<Vec<BusDevice>, TransportError> {
		Ok(usb::list()?
			.into_iter()
			.map(|d| BusDevice {
				port: port_name(d.bus, &d.port_chain),
				address: d.address,
				product_id: d.product_id,
				product: d.product.to_owned(),
			})
			.collect())
	}

	fn watch(&self, changed: Box<dyn Fn() + Send + Sync>) -> Result<(), TransportError> {
		let mut watch = nusb::watch_devices().map_err(|e| TransportError::Io(format!("USB hotplug: {e}")))?;
		thread::Builder::new()
			.name("usb-hotplug".into())
			.spawn(move || {
				let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
				let mut cx = Context::from_waker(&waker);
				loop {
					match Pin::new(&mut watch).poll_next(&mut cx) {
						Poll::Ready(Some(e)) => {
							debug!("USB hotplug: {e:?}");
							changed();
						}
						Poll::Ready(None) => {
							warn!("USB hotplug stream ended; falling back to polling");
							return;
						}
						Poll::Pending => thread::park(),
					}
				}
			})
			.map(drop)
			.map_err(|e| TransportError::Io(format!("USB hotplug thread: {e}")))
	}

	fn open(&self, dev: &BusDevice) -> Result<Box<dyn BusTransport>, TransportError> {
		let found = usb::list()?
			.into_iter()
			.find(|d| port_name(d.bus, &d.port_chain) == dev.port && d.address == dev.address)
			.ok_or(TransportError::Disconnected)?;
		let iface = probe(found.bus, found.address, &dev.port)?;
		let inner = UsbTransport::open(&found, Config::Nnse).map_err(|e| match e {
			TransportError::PermissionDenied(_) => TransportError::PermissionDenied(permission_fix(&dev.port)),
			e => e,
		})?;
		Ok(Box::new(UsbBusTransport { inner, iface }))
	}
}

struct UsbBusTransport {
	inner: UsbTransport,
	iface: Interface,
}

impl Transport for UsbBusTransport {
	fn family(&self) -> Family {
		self.inner.family()
	}

	fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), TransportError> {
		self.inner.write(data, timeout)
	}

	fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, TransportError> {
		self.inner.read(buf, timeout)
	}

	fn sleep(&mut self, d: Duration) {
		self.inner.sleep(d);
	}

	fn reset(&mut self) -> Result<(), TransportError> {
		self.inner.reset()
	}
}

impl BusTransport for UsbBusTransport {
	fn address(&self) -> u8 {
		self.inner.device().address
	}

	fn interface(&self) -> Interface {
		self.iface.clone()
	}
}
