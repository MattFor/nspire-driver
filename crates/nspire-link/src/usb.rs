//! USB access (pure Rust, `nusb`): find calculators and open one as a [`Transport`] (protocol.md §2).
//!
//! ```no_run
//! use nspire_link::{Calculator, Device, usb};
//!
//! # fn main() -> nspire_link::Result<()> {
//! for dev in usb::list()? {
//!     println!("bus {} address {}: {} ({:?})", dev.bus, dev.address, dev.product, dev.family(usb::Config::Nnse));
//! }
//! let dev = usb::list()?.into_iter().next().expect("no calculator plugged in");
//! let mut calc = Device::open_usb(&dev, usb::Config::Nnse)?;
//! println!("{}", calc.info()?.name);
//! # Ok(())
//! # }
//! ```

use std::time::{Duration, Instant};

use log::{debug, warn};
use nusb::MaybeFuture;
use nusb::descriptors::TransferType;
use nusb::transfer::{Buffer, Bulk, BulkOrInterrupt, Direction, EndpointDirection, In, Out, TransferError};

use crate::device::{Device, Options};
use crate::model;
use crate::transport::{Family, Transport, TransportError};

/// USB configuration to select on a CX II (protocol.md §2.5). Pre-CX II handhelds have one configuration and
/// always speak classic framing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Config {
	/// Configuration 1: NNSE framing, bus powered (the handheld charges). What TI's software uses.
	#[default]
	Nnse,
	/// Configuration 2: classic framing, self powered (no charging). Useful to test classic code on a CX II.
	Classic,
}

/// A calculator found on the bus.
#[derive(Clone, Debug)]
pub struct UsbDevice {
	/// Bus number.
	pub bus: u8,
	/// Device address on the bus.
	pub address: u8,
	/// Port numbers from the root hub; stable across a reset, unlike the address.
	pub port_chain: Vec<u8>,
	/// USB product ID (vendor 0x0451).
	pub product_id: u16,
	/// What the product ID belongs to, from [`model::USB_PRODUCTS`].
	pub product: &'static str,
	/// `false` for an unknown product ID in the Nspire range, which is tried anyway.
	pub known: bool,
	/// USB serial-number string, if the device has one (the CX II has none; protocol.md §2.3).
	pub serial: Option<String>,
	info: nusb::DeviceInfo,
}

impl UsbDevice {
	/// Framing this device speaks when opened with `config`.
	pub fn family(&self, config: Config) -> Family {
		match (model::native_family(self.product_id), config) {
			(Family::CxII, Config::Classic) => Family::Classic,
			(f, _) => f,
		}
	}

	/// Whether WinUSB is bound to the device, the only driver through which a program can open it.
	#[cfg(windows)]
	pub fn has_winusb(&self) -> bool {
		self.info.driver().is_some_and(|d| d.eq_ignore_ascii_case("winusb"))
	}
}

/// Every connected TI-Nspire handheld (and unknown devices from the Nspire product-ID range). Opens nothing.
pub fn list() -> Result<Vec<UsbDevice>, TransportError> {
	let devices = nusb::list_devices().wait().map_err(map_err)?;
	Ok(devices
		.filter(|d| model::is_candidate(d.vendor_id(), d.product_id()))
		.map(describe)
		.collect())
}

fn describe(info: nusb::DeviceInfo) -> UsbDevice {
	let pid = info.product_id();
	let known = model::usb_product(pid);
	if known.is_none() {
		warn!("unknown TI product ID {pid:04x} in the Nspire range; trying it as a handheld");
	}
	UsbDevice {
		bus: bus_of(&info),
		address: info.device_address(),
		port_chain: info.port_chain().to_vec(),
		product_id: pid,
		product: known.map_or("unknown TI-Nspire-range device", |p| p.name),
		known: known.is_some(),
		serial: info.serial_number().map(str::to_owned),
		info,
	}
}

#[cfg(target_os = "linux")]
fn bus_of(info: &nusb::DeviceInfo) -> u8 {
	info.busnum()
}

#[cfg(target_os = "macos")]
fn bus_of(info: &nusb::DeviceInfo) -> u8 {
	u8::from_str_radix(info.bus_id(), 16).unwrap_or(0)
}

/// Windows names a bus by the path of its controller: the number is its place among them.
#[cfg(windows)]
fn bus_of(info: &nusb::DeviceInfo) -> u8 {
	let mut buses: Vec<String> = nusb::list_buses()
		.wait()
		.map(|l| l.map(|b| b.bus_id().to_owned()).collect())
		.unwrap_or_default();
	buses.sort_unstable();
	let place = buses.iter().position(|b| b == info.bus_id());
	place.and_then(|i| u8::try_from(i + 1).ok()).unwrap_or(0)
}

fn map_err(e: nusb::Error) -> TransportError {
	match e.kind() {
		nusb::ErrorKind::Disconnected | nusb::ErrorKind::NotFound => TransportError::Disconnected,
		#[cfg(target_os = "linux")]
		nusb::ErrorKind::PermissionDenied => TransportError::PermissionDenied(format!(
			"{e}; install the udev rule that grants access to TI-Nspire calculators (vendor 0451)"
		)),
		#[cfg(not(target_os = "linux"))]
		nusb::ErrorKind::PermissionDenied => TransportError::PermissionDenied(e.to_string()),
		nusb::ErrorKind::Busy => TransportError::Busy(e.to_string()),
		// ERROR_ACCESS_DENIED: another program has opened the calculator through WinUSB.
		#[cfg(windows)]
		_ if e.os_error() == Some(5) => TransportError::Busy("another program uses the calculator".into()),
		_ => TransportError::Io(e.to_string()),
	}
}

/// Transfers kept queued on the IN endpoint so that nothing is lost between reads.
const IN_TRANSFERS: usize = 2;
/// IN transfer size: a multiple of every packet size, larger than any frame (1473 bytes with padding).
const IN_SIZE: usize = 4096;
/// The handheld re-enumerates within 0.4-5.4 s of a port reset (§2.4).
const REAPPEAR_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the kernel gets to hand back a cancelled transfer.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(1);
/// A CX II answers a release within 0.2 s, or ignores it while it is busy with the end of the last session.
const RELEASE_WAIT: Duration = Duration::from_secs(1);
const MAX_RELEASES: u32 = 5;

/// An opened calculator: interface 0 claimed, bulk endpoints found from the descriptors.
pub struct UsbTransport {
	device: UsbDevice,
	config: Config,
	family: Family,
	/// `None` after a failed reset.
	io: Option<Io>,
	/// Bytes of a completed IN transfer not yet returned (only if a caller's buffer was too small).
	pending: Vec<u8>,
}

struct Io {
	ep_in: nusb::Endpoint<Bulk, In>,
	ep_out: nusb::Endpoint<Bulk, Out>,
	_interface: nusb::Interface,
	_handle: nusb::Device,
}

impl Drop for Io {
	// nusb releases interface 0 only when the last queued transfer is reaped; until then a reopen gets EBUSY.
	fn drop(&mut self) {
		let drained_in = drain(&mut self.ep_in);
		if !(drain(&mut self.ep_out) && drained_in) {
			warn!("a cancelled USB transfer did not return; interface 0 is released when it does");
		}
	}
}

/// Cancel every queued transfer on `ep` and wait until the kernel has handed them back; `false` if one did not.
fn drain<T: BulkOrInterrupt, D: EndpointDirection>(ep: &mut nusb::Endpoint<T, D>) -> bool {
	ep.cancel_all();
	while ep.pending() > 0 {
		if ep.wait_next_complete(CANCEL_TIMEOUT).is_none() {
			return false;
		}
	}
	true
}

impl std::fmt::Debug for UsbTransport {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("UsbTransport")
			.field("bus", &self.device.bus)
			.field("address", &self.device.address)
			.field("family", &self.family)
			.finish()
	}
}

impl UsbTransport {
	/// Open, select the configuration, reset the port (without a reset a CX II keeps its old session and stays
	/// silent, §2.8), claim interface 0. The calculator starts its handshake right after; hand the transport to
	/// [`Device::connect`] promptly.
	pub fn open(device: &UsbDevice, config: Config) -> Result<UsbTransport, TransportError> {
		let (device, io) = Self::open_io(device, config)?;
		let mut t = UsbTransport {
			family: device.family(config),
			device,
			config,
			io: Some(io),
			pending: Vec::new(),
		};
		t.release_session()?;
		Ok(t)
	}

	/// Asks a CX II to drop its session and start the handshake again: the "Force Release" that TI's software sends when
	/// it opens a handheld (wine-bridge.md §5.1). Repeats it until the handshake begins. Linux has the port reset instead.
	fn release_session(&mut self) -> Result<(), TransportError> {
		use crate::nnse::{Frame, addr, svc};
		if cfg!(target_os = "linux") || self.family != Family::CxII {
			return Ok(());
		}
		let release = Frame {
			misc: 0,
			service: svc::ADDRESS,
			src: addr::HOST,
			dst: addr::CALC,
			unknown: 0,
			opt: 0,
			seq: 0,
			payload: vec![0x01],
		}
		.encode();
		for _ in 0..MAX_RELEASES {
			self.write(&release, CANCEL_TIMEOUT)?;
			match self.fill(RELEASE_WAIT) {
				Err(TransportError::Timeout) => debug!("calculator ignored the release; sending it again"),
				r => return r,
			}
		}
		// The handshake reports a calculator that stays silent.
		Ok(())
	}

	fn open_io(device: &UsbDevice, config: Config) -> Result<(UsbDevice, Io), TransportError> {
		let value = match (model::native_family(device.product_id), config) {
			(Family::CxII, Config::Classic) => 2,
			_ => 1,
		};
		let handle = device.info.open().wait().map_err(map_err)?;
		let active = handle.active_configuration().map(|c| c.configuration_value()).ok();
		// A port reset is not refused while another process has the interface claimed: check first.
		if active.is_some() {
			drop(handle.claim_interface(0).wait().map_err(map_err)?);
		}
		if active != Some(value) {
			debug!("selecting USB configuration {value} (was {active:?})");
			handle.set_configuration(value).wait().map_err(map_err)?;
		}
		// WinUSB has no port reset, and after the one of macOS the calculator stays silent: `release_session` does the
		// work of it.
		#[cfg(target_os = "linux")]
		handle.reset().wait().map_err(map_err)?;
		drop(handle);
		let fresh = Self::reappear(device)?;
		let handle = fresh.info.open().wait().map_err(map_err)?;
		if handle.active_configuration().map(|c| c.configuration_value()).ok() != Some(value) {
			handle.set_configuration(value).wait().map_err(map_err)?;
		}
		let interface = handle.claim_interface(0).wait().map_err(map_err)?;
		let (ep_in, ep_out) = Self::endpoints(&handle)?;
		let mut ep_in = interface.endpoint::<Bulk, In>(ep_in).map_err(map_err)?;
		let ep_out = interface.endpoint::<Bulk, Out>(ep_out).map_err(map_err)?;
		for _ in 0..IN_TRANSFERS {
			ep_in.submit(Buffer::new(IN_SIZE));
		}
		debug!(
			"opened {:04x} on bus {} address {} in configuration {value}; OUT packet size {}",
			fresh.product_id,
			fresh.bus,
			fresh.address,
			ep_out.max_packet_size()
		);
		let io = Io {
			ep_in,
			ep_out,
			_interface: interface,
			_handle: handle,
		};
		Ok((fresh, io))
	}

	fn io(&mut self) -> Result<&mut Io, TransportError> {
		self.io.as_mut().ok_or(TransportError::Disconnected)
	}

	/// Find the device again after a reset, on the same port.
	fn reappear(old: &UsbDevice) -> Result<UsbDevice, TransportError> {
		let deadline = Instant::now() + REAPPEAR_TIMEOUT;
		loop {
			let found = list()?
				.into_iter()
				.find(|d| d.bus == old.bus && d.port_chain == old.port_chain && d.product_id == old.product_id);
			match found {
				Some(d) => return Ok(d),
				None if Instant::now() >= deadline => return Err(TransportError::Disconnected),
				None => std::thread::sleep(Duration::from_millis(100)),
			}
		}
	}

	/// First bulk IN endpoint that is not 0x83 (broken on some OS 1.x) and first bulk OUT endpoint of
	/// interface 0 (§2.3).
	fn endpoints(handle: &nusb::Device) -> Result<(u8, u8), TransportError> {
		let config = handle
			.active_configuration()
			.map_err(|e| TransportError::Io(format!("no active USB configuration: {e}")))?;
		let alt = config
			.interface_alt_settings()
			.find(|i| i.interface_number() == 0 && i.alternate_setting() == 0)
			.ok_or_else(|| TransportError::Io("the device has no interface 0".into()))?;
		let bulk = |dir: Direction| {
			alt.endpoints()
				.filter(|e| e.transfer_type() == TransferType::Bulk && e.direction() == dir)
				.map(|e| e.address())
				.find(|&a| a != 0x83)
		};
		match (bulk(Direction::In), bulk(Direction::Out)) {
			(Some(i), Some(o)) => Ok((i, o)),
			_ => Err(TransportError::Io("interface 0 lacks bulk endpoints".into())),
		}
	}

	/// The device this transport talks to (address as of the last reset).
	pub fn device(&self) -> &UsbDevice {
		&self.device
	}

	/// Classify a failed transfer; a fault or unknown error from a device that left the bus is a disconnect.
	fn transfer_err(&self, e: TransferError) -> TransportError {
		match e {
			TransferError::Disconnected => TransportError::Disconnected,
			TransferError::Cancelled => TransportError::Timeout,
			other if !self.still_present() => {
				debug!("transfer failed with {other}; the device is gone");
				TransportError::Disconnected
			}
			other => TransportError::Io(format!("USB transfer failed: {other}")),
		}
	}

	#[cfg(target_os = "linux")]
	fn still_present(&self) -> bool {
		self.device.info.sysfs_path().exists()
	}

	#[cfg(not(target_os = "linux"))]
	fn still_present(&self) -> bool {
		true
	}

	/// Wait for one IN transfer and keep its bytes in `pending`, unless some are still there.
	fn fill(&mut self, timeout: Duration) -> Result<(), TransportError> {
		if !self.pending.is_empty() {
			return Ok(());
		}
		// A timed-out transfer stays queued, so no data is lost (nusb keeps it pending).
		let ep = &mut self.io()?.ep_in;
		let Some(c) = ep.wait_next_complete(timeout) else {
			return Err(TransportError::Timeout);
		};
		let mut next = c.buffer;
		let data = c.status.map(|()| next.to_vec());
		next.clear();
		next.set_requested_len(IN_SIZE);
		ep.submit(next);
		self.pending = data.map_err(|e| self.transfer_err(e))?;
		Ok(())
	}

	/// Wait for one OUT transfer, cancelling it on timeout.
	fn finish_out(&mut self, timeout: Duration) -> Result<(), TransportError> {
		let ep = &mut self.io()?.ep_out;
		let status = match ep.wait_next_complete(timeout) {
			Some(c) => c.status,
			None if drain(ep) => return Err(TransportError::Timeout),
			None => return Err(TransportError::Io("cancelled OUT transfer did not return".into())),
		};
		status.map_err(|e| self.transfer_err(e))
	}
}

impl Transport for UsbTransport {
	fn family(&self) -> Family {
		self.family
	}

	fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), TransportError> {
		let mut buf = Buffer::new(data.len());
		buf.extend_from_slice(data);
		let ep = &mut self.io()?.ep_out;
		ep.submit(buf);
		let mps = ep.max_packet_size();
		let deadline = crate::link::deadline(timeout);
		self.finish_out(timeout)?;
		// Without a terminating zero-length packet the CX II never sees the end of the transfer (§2.6).
		if !data.is_empty() && mps != 0 && data.len().is_multiple_of(mps) {
			self.io()?.ep_out.submit(Buffer::new(0));
			self.finish_out(
				deadline
					.saturating_duration_since(Instant::now())
					.max(Duration::from_millis(100)),
			)?;
		}
		Ok(())
	}

	fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, TransportError> {
		self.fill(timeout)?;
		let n = self.pending.len().min(buf.len());
		buf[..n].copy_from_slice(&self.pending[..n]);
		self.pending.drain(..n);
		Ok(n)
	}

	fn reset(&mut self) -> Result<(), TransportError> {
		// Release the interface and close the handle first; the port reset needs the device unclaimed.
		self.io = None;
		self.pending.clear();
		let (device, io) = Self::open_io(&self.device, self.config)?;
		self.device = device;
		self.io = Some(io);
		self.release_session()?;
		Ok(())
	}
}

impl Device<UsbTransport> {
	/// Open a calculator found by [`list`] and run the handshake, with default [`Options`].
	pub fn open_usb(device: &UsbDevice, config: Config) -> crate::Result<Self> {
		Device::connect_with(UsbTransport::open(device, config)?, Options::default())
	}
}
