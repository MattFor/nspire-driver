//! End-to-end tests of the `nspire` binary against simulated calculators: every command and flag, for a
//! classic model (TI-Nspire CX) and a CX II (TI-Nspire CX II-T CAS). They use the binary's simulator backend, so
//! they need the `sim` feature: `cargo test -p nspire-cli --features sim`.
//!
//! JSON output is compared with `tests/snapshots/*.json`; `NSPIRE_CLI_BLESS=1 cargo test -p nspire-cli --features
//! sim` rewrites the snapshots after an intended change.

#![allow(dead_code)]

mod backup;
mod common;
mod device;
mod docs;
mod files;
mod general;
mod update;
