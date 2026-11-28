//! Where calculators come from. `nspired` does the work: with the daemon running, calculators are listed and
//! reached through it, so the CLI shares each one with the file manager and other programs; otherwise they are
//! opened over USB directly. `--device` is an [`nspired::Selector`], applied by the same rules either way.
//!
//! With the cargo feature `sim` (tests only), `NSPIRE_SIM` replaces both with simulated calculators; see `sim.rs`.

#[cfg(feature = "sim")]
mod sim;

use nspire_link::{Calculator, DeviceInfo, model};
use nspired::{DeviceSummary, Selector};

use crate::error::Result;

/// A calculator as listed, not opened yet.
pub struct Found {
	/// Position in the listing (the index a selector names).
	pub index: usize,
	/// What the daemon or USB enumeration knows: port, name, ID, model, OS, state, mount.
	pub summary: DeviceSummary,
	#[cfg(feature = "sim")]
	sim: Option<sim::Spec>,
}

/// An opened calculator.
pub struct Conn {
	/// The calculator.
	pub calc: Box<dyn Calculator>,
	/// Runs after the calculator is dropped (the simulator writes its state back).
	on_close: Option<Box<dyn FnOnce() -> Result<()>>>,
}

impl Conn {
	fn plain(calc: Box<dyn Calculator>) -> Conn {
		Conn { calc, on_close: None }
	}

	/// End the session.
	pub fn close(self) -> Result<()> {
		drop(self.calc);
		self.on_close.map_or(Ok(()), |f| f())
	}
}

/// What a USB product ID belongs to.
pub fn usb_product(pid: u16) -> String {
	model::usb_product(pid)
		.map_or("unknown TI-Nspire-range device", |p| p.name)
		.to_owned()
}

/// Every connected calculator.
pub fn list() -> Result<Vec<Found>> {
	#[cfg(feature = "sim")]
	if let Some(spec) = std::env::var_os("NSPIRE_SIM") {
		return sim::list(spec);
	}
	Ok(nspired::list_devices()?
		.into_iter()
		.enumerate()
		.map(|(index, summary)| Found {
			index,
			summary,
			#[cfg(feature = "sim")]
			sim: None,
		})
		.collect())
}

/// Open the calculator `selector` names (see `--device`), or the only usable one.
pub fn connect(selector: Option<&str>) -> Result<Conn> {
	let selector = Selector::from_option(selector);
	#[cfg(feature = "sim")]
	if std::env::var_os("NSPIRE_SIM").is_some() {
		let found = list()?;
		let summaries: Vec<DeviceSummary> = found.iter().map(|f| f.summary.clone()).collect();
		let chosen = nspired::select(&summaries, &selector)?;
		if let Some(e) = nspired::state_error(chosen) {
			return Err(e.into());
		}
		let at = summaries.iter().position(|s| s.port == chosen.port).unwrap_or_default();
		return open(&found[at]);
	}
	Ok(Conn::plain(nspired::connect(&selector)?))
}

/// Open one listed calculator.
fn open(found: &Found) -> Result<Conn> {
	#[cfg(feature = "sim")]
	if let Some(spec) = &found.sim {
		return sim::open(spec, &found.summary.port);
	}
	Ok(Conn::plain(nspired::connect(&Selector::Port(
		found.summary.port.clone(),
	))?))
}

/// Device information without keeping the connection (for `nspire devices`).
pub fn peek(f: &Found) -> Result<DeviceInfo> {
	let mut c = open(f)?;
	// Reading device information changes nothing, so the simulator's state need not be written back.
	Ok(c.calc.info()?)
}
