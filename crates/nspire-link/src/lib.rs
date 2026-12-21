//! USB link protocol for TI-Nspire calculators: every model from the original Clickpad to the CX II family.
//!
//! [`Device`] implements [`Calculator`] over any [`Transport`]: real hardware through [`usb::UsbTransport`],
//! or a simulator. The wire format follows `docs/protocol.md` of the nspire-driver repository.
//!
//! ```no_run
//! use nspire_link::{Calculator, Device, keys, usb};
//!
//! # fn main() -> nspire_link::Result<()> {
//! let dev = usb::list()?.into_iter().next().expect("no calculator plugged in");
//! let mut calc = Device::open_usb(&dev, usb::Config::Nnse)?;
//! let info = calc.info()?;
//! println!("{} ({}), {} bytes free", info.name, info.id, info.free_storage);
//!
//! calc.create_dir("/Homework")?;
//! calc.write_file("/Homework/a.tns", &std::fs::read("a.tns").expect("a.tns"), &mut |p| {
//!     eprintln!("{} / {}", p.done, p.total)
//! })?;
//! calc.send_key(keys::HOME)?;
//! # #[cfg(feature = "png")]
//! std::fs::write("screen.png", calc.screenshot()?.to_png().expect("encodable"))
//!     .expect("writable");
//! # Ok(())
//! # }
//! ```
//!
//! The library logs through the [`log`] crate (frames at `trace`, recoveries at `debug`/`warn`) and prints
//! nothing itself. No device input can make it panic; every wait has a timeout.

pub mod calculator;
mod device;
pub mod error;
pub mod keys;
mod link;
pub mod model;
mod nnse;
mod packet;
pub mod path;
mod screen;
mod services;
pub mod transport;
pub mod types;
pub mod usb;

#[cfg(test)]
mod tests;

pub use calculator::{CANCEL_POLL, Calculator, Cancel};
pub use device::{Device, KEY_PAUSE, Options, ReceivedFile, is_key_transfer};
pub use error::{Error, Result};
pub use link::TimeSource;
pub use transport::{Family, Transport, TransportError};
pub use types::{Battery, DeviceInfo, DirEntry, EntryKind, Key, Progress, Screenshot, Version};
