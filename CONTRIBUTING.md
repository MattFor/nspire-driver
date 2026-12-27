# Contributing

Bug reports and reports from models other than the CX II-T CAS help as much as code: the issue forms ask for what is
needed.

## Building

Rust 1.88 or newer. `./install` builds and installs for the current user; for development:

```sh
cargo build
cargo test --workspace --features nspire-cli/sim,nspired/sim
```

The tests run against `nspire-sim`, a device-side simulator of every model, so they need no calculator. The
`sim` features compile a simulator backend into the `nspire` and `nspired` binaries for their end-to-end tests
(`NSPIRE_SIM=<model>` replaces USB); release builds leave it out. Without the features, the CLI's end-to-end
tests and the daemon's binary tests do not run. The FUSE tests mount for real when `/dev/fuse` and `fusermount3`
(package `fuse3`) are usable and are skipped otherwise. A change to the protocol code needs a matching change in
the simulator, and both follow [docs/protocol.md](docs/protocol.md).

## Before a pull request

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --features nspire-cli/sim,nspired/sim -- -D warnings
cargo clippy -p nspire-wine --target x86_64-pc-windows-gnu --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --lib
shellcheck install .github/bump-version packaging/stage packaging/package packaging/licenses
shfmt -d -i 4 -ci -bn install .github/bump-version packaging/stage packaging/package packaging/licenses
npx prettier@3.9.6 --check .
cargo deny check
```

`nspire-wine` is the Wine shim (`winusb.dll`): `rustup target add x86_64-pc-windows-gnu` for its clippy run, plus
mingw-w64 to link it. It is the only crate allowed `unsafe`, and only in its `shim` module.

Commit messages: imperative, sentence case, no full stop, under 72 characters (`Retry NNSE frames after a stall`).
Put formatting-only changes in their own commit and user-visible changes under `## [Unreleased]` in `CHANGELOG.md`.

## Releasing

The library crates follow SemVer from 1.0.0: a change to a public item that breaks a caller needs a major version.

- Mark a new public enum, and a struct that may get fields, `#[non_exhaustive]`.
- Keep internals `pub(crate)`. A module public only for this workspace's binaries and tests is `#[doc(hidden)]`.
- Before `release`, compare the API with crates.io (`cargo install --locked cargo-semver-checks` once). Pass the
  bump that `release` gets: the version in `Cargo.toml` is still the old one.

```sh
cargo semver-checks --workspace --exclude nspire-cli --release-type minor
```

`release.yml` runs the same check and stops the release when it fails.

To rehearse a release, run `release.yml` by hand (Actions ▸ Release ▸ Run workflow): it builds every leg and
publishes nothing.

## Hardware tests

Each crate that talks to a calculator has a `tests/hardware.rs`, ignored by default:

```sh
NSPIRE_HW=1 cargo test -p nspire-cli --test hardware -- --ignored --test-threads=1
```

They write to a real calculator, so take care:

- Only one process may use the calculator. Stop `nspired` first, run one test binary at a time with
  `--test-threads=1`, and wrap the command in `flock <lock file>` (or set `NSPIRE_HW_LOCK=<lock file>` for the
  `nspired` tests).
- They only touch folders named `/nspire-driver-test*`, which they create and remove; the CLI test leaves one
  Python document in `/nspire-driver-test-cli-keep`. Back up the calculator first anyway (`nspire backup`).
- They never install an OS. Do not add tests that probe limits on hardware: a folder name of about 230 characters
  crashed and rebooted OS 6.4. Put such cases in the simulator.
- Every transfer shows a dialog on the handheld; the tests dismiss it and check that the screen ends as it started.
  Leave the calculator on its home screen before running them.
