# Nspire Driver

[![CI](https://github.com/MattFor/nspire-driver/actions/workflows/ci.yml/badge.svg)](https://github.com/MattFor/nspire-driver/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/nspire-cli.svg)](https://crates.io/crates/nspire-cli)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![|](https://img.shields.io/badge/-6e7681?style=flat)
[![Discord](https://img.shields.io/badge/Discord-5865F2?logo=discord&logoColor=white)](https://discord.gg/T2yNra8A9x)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-FF5E5B?logo=kofi&logoColor=white)](https://ko-fi.com/mattfor)

Plug-and-play Linux support for TI-Nspire calculators: automount as a drive, CLI, screenshots, OS updates and a Wine bridge for TI's software.

![A simulated TI-Nspire CX II CAS: programs and notes sent with nspire put, its folder in the file manager, a preview of a Python document, and the device information with a backup](docs/images/showcase.png)

## Features

- Plug a calculator in and it appears in the file manager as a drive, with a notification. Unplugging unmounts it.
- One daemon, `nspired`, owns the USB link, so the file manager, the `nspire` CLI and other programs share it.
- `nspire`: files, document previews, screenshots, key presses, backups, OS installs and updates, `--json` output.
- Python, Notes and Lua documents made from plain `.py`, `.txt` and `.lua` files.
- A bridge that lets TI's own Windows software, running under Wine, reach the calculator.
- Every TI-Nspire with a USB link, from the original Clickpad to the CX II family.

TI-Nspire is a trademark of [Texas Instruments](https://education.ti.com). This project is not affiliated with or endorsed by TI.

### What does not work yet

- Only the CX II-T CAS has been tested on hardware. The other models, and the waits for a slow calculator, have run
  against the simulator only.
- TI's software under Wine connects and shows the calculator, but transfers through its window are untested; one
  calculator only.
- KDE's Dolphin shows the calculator as a plain folder, not under Devices.
- Once TI's software is installed, Wine adds a second `.tns` type, and file managers without GIO (KDE's Dolphin) can
  then download every document of a calculator folder they show. [docs/install.md](docs/install.md) says how to
  remove it.

## Requirements

- Linux, `fuse3`, `shared-mime-info` and a notification daemon; Rust 1.88 or newer to build. On macOS and Windows,
  [Nspire Desktop](https://github.com/MattFor/nspire-desktop) reaches the calculator without this project.
- Access to the calculator's USB device: the [udev rule](docs/install.md#usb-access) that `./install` offers.
- For the Wine bridge: Wine and TI-Nspire Student or Teacher Software in a Wine prefix.

## Install

```sh
git clone https://github.com/MattFor/nspire-driver
cd nspire-driver
./install
```

It builds `nspire` and `nspired`, installs them into `~/.local/bin`, starts `nspired` at login and asks before
adding the udev rule that gives access to the calculator. Packages for Debian, Ubuntu, Fedora, openSUSE, Arch,
Void, Alpine and Nix, and the options: [docs/install.md](docs/install.md).

## Usage

Plug the calculator in: it is mounted at `$XDG_RUNTIME_DIR/nspire/<name>`, or `~/nspire/<name>` without gvfs.

```sh
nspire info                                # model, ID, OS, storage, battery
nspire put homework.tns notes.py /School   # notes.py becomes a Python document
nspire get -r /School ~/school-copy
nspire shot screen.png
nspire backup ~/nspire-backup              # run it again to resume or refresh
```

Every command and option is in the [CLI README](crates/nspire-cli/README.md). The daemon, TI's software under
Wine, supported models, exam mode and the libraries: [docs/usage.md](docs/usage.md).

## Building

```sh
cargo build --release --locked
cargo test --workspace --features nspire-cli/sim,nspired/sim
```

The tests use a simulator of every model; [CONTRIBUTING.md](CONTRIBUTING.md) has the lint commands and hardware tests.

## Removal

`./install --uninstall` stops `nspired` and removes what the installer put in place, asking before the udev rule.

## Contributing

Bug reports, hardware reports and pull requests are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT, see [LICENSE](LICENSE). By [MattFor](https://github.com/MattFor).
