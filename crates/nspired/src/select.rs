//! Which calculator a program means: [`Selector`], the rules that apply it to a device list ([`select`]), and
//! the typed [`ConnectError`] that [`crate::connect`], [`crate::list_devices`] and [`crate::Client::open`] return.
//! The daemon applies the same rules to the `device` field of every request, so a selector means the same
//! calculator with or without the daemon.

use std::fmt;
use std::str::FromStr;

use nspire_link::{Error, TransportError};

use crate::proto::{DeviceState, DeviceSummary};

/// A calculator, as a user names it (`nspire --device`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Selector {
	/// The only calculator, or else the only usable one (ready, opening or leased).
	#[default]
	Any,
	/// Position in the device list ([`crate::list_devices`]), counting from 0; stable while nothing is plugged in
	/// or out.
	Index(usize),
	/// USB port, `usb:<bus>-<ports>` (also written without `usb:`).
	Port(String),
	/// Calculator ID, a unique start of it (4 characters or more), name or mount folder name; ID and name ignore
	/// case.
	Name(String),
}

impl Selector {
	/// `None` and `""` are [`Selector::Any`]; otherwise [`str::parse`].
	pub fn from_option(s: Option<&str>) -> Selector {
		s.map_or(Selector::Any, |s| s.parse().unwrap_or_default())
	}
}

fn is_port_chain(s: &str) -> bool {
	let Some((bus, ports)) = s.split_once('-') else {
		return false;
	};
	let num = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
	num(bus) && ports.split('.').all(num)
}

impl FromStr for Selector {
	type Err = std::convert::Infallible;

	/// Up to three digits are an index, `usb:1-9` or `1-9` a port, anything else an ID (longer digit strings
	/// are ID starts), name or mount folder.
	fn from_str(s: &str) -> Result<Selector, Self::Err> {
		let s = s.trim();
		Ok(if s.is_empty() {
			Selector::Any
		} else if let (true, Ok(i)) = (s.len() <= 3, s.parse::<usize>()) {
			Selector::Index(i)
		} else if is_port_chain(s.strip_prefix("usb:").unwrap_or(s)) {
			Selector::Port(format!("usb:{}", s.strip_prefix("usb:").unwrap_or(s)))
		} else {
			Selector::Name(s.to_owned())
		})
	}
}

impl fmt::Display for Selector {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Selector::Any => f.write_str("any calculator"),
			Selector::Index(i) => write!(f, "{i}"),
			Selector::Port(p) | Selector::Name(p) => f.write_str(p),
		}
	}
}

impl From<&str> for Selector {
	fn from(s: &str) -> Selector {
		Selector::from_option(Some(s))
	}
}

/// Why no single usable calculator could be had.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ConnectError {
	/// Nothing is plugged in.
	#[error("no TI-Nspire calculator is connected")]
	NoDevice,
	/// The selector fits several calculators.
	#[error("{} calculators match {selector}: {}; choose one by ID or USB port", candidates.len(), names(candidates))]
	Ambiguous {
		/// What was asked for.
		selector: Selector,
		/// The calculators it fits.
		candidates: Vec<DeviceSummary>,
	},
	/// The selector fits none of the connected calculators.
	#[error("no calculator matches {selector}; connected: {}", names(connected))]
	NotFound {
		/// What was asked for.
		selector: Selector,
		/// What is connected.
		connected: Vec<DeviceSummary>,
	},
	/// The calculator cannot be opened by this user; the text is the fix (a udev rule).
	#[error("{0}")]
	PermissionDenied(String),
	/// Another program holds the calculator.
	#[error("{0}")]
	Busy(String),
	/// The calculator is present but could not be opened.
	#[error("{0}")]
	Unavailable(String),
	/// [`crate::watch`] needs the daemon.
	#[error("nspired is not running")]
	NoDaemon,
	/// The daemon's socket exists but talking to it failed.
	#[error("nspired: {0}")]
	Daemon(String),
	/// Opening or talking to the calculator failed.
	#[error(transparent)]
	Link(#[from] Error),
}

fn names(list: &[DeviceSummary]) -> String {
	list.iter().map(crate::proto::describe).collect::<Vec<_>>().join(", ")
}

impl From<ConnectError> for Error {
	/// For callers that keep one error type: selection problems become [`TransportError::Io`] with the message,
	/// permissions and busy devices their transport errors.
	fn from(e: ConnectError) -> Error {
		match e {
			ConnectError::Link(e) => e,
			ConnectError::PermissionDenied(m) => Error::Transport(TransportError::PermissionDenied(m)),
			ConnectError::Busy(m) => Error::Transport(TransportError::Busy(m)),
			e => Error::Transport(TransportError::Io(e.to_string())),
		}
	}
}

/// Apply `sel` to `devices` (in list order). A [`Selector::Name`] is tried as, in this order: exact calculator ID,
/// USB port, exact name, mount folder name, name ignoring case, ID ignoring case, unique ID start of 4+
/// characters; the first rule that fits anything decides, and must fit exactly one calculator.
pub fn select<'a>(devices: &'a [DeviceSummary], sel: &Selector) -> Result<&'a DeviceSummary, ConnectError> {
	if devices.is_empty() {
		return Err(ConnectError::NoDevice);
	}
	let pick = |hits: Vec<&'a DeviceSummary>| match hits.as_slice() {
		[] => Err(ConnectError::NotFound {
			selector: sel.clone(),
			connected: devices.to_vec(),
		}),
		[one] => Ok(*one),
		_ => Err(ConnectError::Ambiguous {
			selector: sel.clone(),
			candidates: hits.into_iter().cloned().collect(),
		}),
	};
	match sel {
		Selector::Any => {
			if let [only] = devices {
				return Ok(only);
			}
			let usable: Vec<&DeviceSummary> = devices
				.iter()
				.filter(|d| matches!(d.state, DeviceState::Ready | DeviceState::Opening | DeviceState::Leased))
				.collect();
			match usable.as_slice() {
				[only] => Ok(only),
				_ => Err(ConnectError::Ambiguous {
					selector: Selector::Any,
					candidates: devices.to_vec(),
				}),
			}
		}
		Selector::Index(i) => pick(devices.get(*i).into_iter().collect()),
		Selector::Port(p) => pick(devices.iter().filter(|d| d.port == *p).collect()),
		Selector::Name(s) => {
			let lower = s.to_ascii_lowercase();
			let id = |d: &DeviceSummary| d.id.as_deref().map(str::to_ascii_lowercase);
			let rules: [&dyn Fn(&DeviceSummary) -> bool; 7] = [
				&|d| d.id.as_deref() == Some(s),
				&|d| d.port == *s,
				&|d| d.name == *s,
				&|d| {
					d.mount
						.as_ref()
						.and_then(|m| m.file_name())
						.is_some_and(|n| n == s.as_str())
				},
				&|d| d.name.eq_ignore_ascii_case(s),
				&|d| id(d).is_some_and(|i| i == lower),
				&|d| s.len() >= 4 && id(d).is_some_and(|i| i.starts_with(&lower)),
			];
			for rule in rules {
				let hits: Vec<&DeviceSummary> = devices.iter().filter(|d| rule(d)).collect();
				if !hits.is_empty() {
					return pick(hits);
				}
			}
			pick(Vec::new())
		}
	}
}

/// The error a request to a calculator in `d`'s state fails with, or `None` if it can be served.
pub fn state_error(d: &DeviceSummary) -> Option<ConnectError> {
	let msg = || d.message.clone().unwrap_or_else(|| crate::proto::describe(d));
	match d.state {
		DeviceState::Ready | DeviceState::Opening | DeviceState::Leased | DeviceState::Available => None,
		DeviceState::PermissionDenied => Some(ConnectError::PermissionDenied(msg())),
		DeviceState::Busy => Some(ConnectError::Busy(msg())),
		DeviceState::Failed => Some(ConnectError::Unavailable(msg())),
	}
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use super::*;

	#[test]
	fn parsing() {
		assert_eq!(Selector::from_option(None), Selector::Any);
		assert_eq!("".parse::<Selector>().unwrap(), Selector::Any);
		assert_eq!(Selector::from("0"), Selector::Index(0));
		assert_eq!(Selector::from(" 12 "), Selector::Index(12));
		assert_eq!(Selector::from("usb:1-9"), Selector::Port("usb:1-9".into()));
		assert_eq!(Selector::from("3-1.4"), Selector::Port("usb:3-1.4".into()));
		assert_eq!(Selector::from("1-"), Selector::Name("1-".into()));
		assert_eq!(Selector::from("usb:1-x"), Selector::Name("usb:1-x".into()));
		assert_eq!(Selector::from("TI-Nspire CX"), Selector::Name("TI-Nspire CX".into()));
		assert_eq!(Selector::from("1004b3"), Selector::Name("1004b3".into()));
		assert_eq!(Selector::from("1004"), Selector::Name("1004".into()));
		assert_eq!(Selector::from("usb:1-9").to_string(), "usb:1-9");
	}

	fn dev(id: Option<&str>, port: &str, name: &str, state: DeviceState) -> DeviceSummary {
		DeviceSummary {
			id: id.map(Into::into),
			port: port.into(),
			name: name.into(),
			model: None,
			os_version: None,
			state,
			message: Some(format!("why {port}")),
			mount: Some(PathBuf::from(format!("/m/{name} {port}"))),
			product_id: 0xE022,
		}
	}

	fn port(r: Result<&DeviceSummary, ConnectError>) -> String {
		r.map(|d| d.port.clone()).unwrap_or_else(|e| format!("error: {e:?}"))
	}

	#[test]
	fn rules() {
		use DeviceState::*;
		assert!(matches!(select(&[], &Selector::Any), Err(ConnectError::NoDevice)));
		assert!(matches!(select(&[], &"x".into()), Err(ConnectError::NoDevice)));
		let one = [dev(None, "usb:1-1", "A", PermissionDenied)];
		assert_eq!(port(select(&one, &Selector::Any)), "usb:1-1");
		let two = [
			dev(Some("1004AB0000"), "usb:1-1", "Calc", Ready),
			dev(Some("1004CD0000"), "usb:1-2", "calc", Ready),
		];
		assert!(
			matches!(select(&two, &Selector::Any), Err(ConnectError::Ambiguous { candidates, .. }) if candidates.len() == 2)
		);
		assert_eq!(port(select(&two, &"1".into())), "usb:1-2");
		assert!(matches!(select(&two, &"2".into()), Err(ConnectError::NotFound { .. })));
		assert_eq!(port(select(&two, &"1-1".into())), "usb:1-1");
		assert_eq!(port(select(&two, &"1004CD0000".into())), "usb:1-2");
		assert_eq!(port(select(&two, &"1004cd0000".into())), "usb:1-2");
		assert_eq!(port(select(&two, &"1004cd".into())), "usb:1-2");
		assert!(matches!(
			select(&two, &"1004".into()),
			Err(ConnectError::Ambiguous { .. })
		));
		assert!(matches!(
			select(&two, &"100".into()),
			Err(ConnectError::NotFound { .. })
		));
		assert_eq!(port(select(&two, &"calc".into())), "usb:1-2");
		assert_eq!(port(select(&two, &"Calc".into())), "usb:1-1");
		assert_eq!(port(select(&two, &"calc usb:1-2".into())), "usb:1-2");
		assert!(matches!(
			select(&two, &"CALC".into()),
			Err(ConnectError::Ambiguous { .. })
		));
		let e = select(&two, &"nope".into()).unwrap_err();
		assert!(
			e.to_string()
				.contains("no calculator matches nope; connected: Calc (1004AB0000)"),
			"{e}"
		);
		let mixed = [
			dev(None, "usb:1-1", "A", PermissionDenied),
			dev(Some("9999"), "usb:1-2", "B", Opening),
		];
		assert_eq!(port(select(&mixed, &Selector::Any)), "usb:1-2");
		assert!(matches!(state_error(&mixed[0]), Some(ConnectError::PermissionDenied(m)) if m == "why usb:1-1"));
		assert!(state_error(&mixed[1]).is_none());
	}

	#[test]
	fn into_link_errors() {
		let e: Error = ConnectError::PermissionDenied("fix".into()).into();
		assert!(matches!(e, Error::Transport(TransportError::PermissionDenied(m)) if m == "fix"));
		let e: Error = ConnectError::NoDevice.into();
		assert!(matches!(e, Error::Transport(TransportError::Io(m)) if m.contains("no TI-Nspire")));
		let e: Error = ConnectError::Link(Error::StorageFull).into();
		assert!(matches!(e, Error::StorageFull));
	}
}
