//! Wine bridge for TI's TI-Nspire CX CAS Student Software (spec: `docs/wine-bridge.md`).
//!
//! Built for `x86_64-pc-windows-gnu`, this crate is a replacement `winusb.dll`: the nine WinUSB functions that
//! TI's `nwb_nspire_connector.dll` imports, forwarding raw bulk transfers over loopback TCP to `nspired`. On
//! Linux it is the library `nspired` uses for the same bridge:
//!
//! - [`proto`]: the wire protocol between the DLL and the daemon (both platforms);
//! - [`server`] (feature `server`, Unix): the daemon side over any [`nspire_link::Transport`];
//! - [`setup`] (Unix): `nspired wine-setup <prefix>` and its undo.
//!
//! This is the only crate of the workspace allowed `unsafe`, and only in the Windows `shim` module.

pub mod proto;

// The shim's core; on Linux only its tests (and the server's) use it.
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod client;

#[cfg(windows)]
mod shim;

#[cfg(all(unix, feature = "server"))]
pub mod server;

#[cfg(unix)]
pub mod setup;

/// Embedded in the DLL; [`setup`] only replaces or removes a `winusb.dll` that contains it.
pub const MARKER: &str = "nspire-wine bridge winusb.dll";
