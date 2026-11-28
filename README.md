# Nspire Driver

[![CI](https://github.com/MattFor/nspire-driver/actions/workflows/ci.yml/badge.svg)](https://github.com/MattFor/nspire-driver/actions/workflows/ci.yml)
[![nspire-link](https://img.shields.io/crates/v/nspire-link?label=nspire-link)](https://crates.io/crates/nspire-link)
[![nspire-cli](https://img.shields.io/crates/v/nspire-cli?label=nspire-cli)](https://crates.io/crates/nspire-cli)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Plug-and-play Linux support for TI-Nspire calculators: automount as a drive, CLI, screenshots, OS updates and a Wine bridge for TI's software.

## Features

- Plug a calculator in and it appears in the file manager as a drive, with a desktop notification, like an MTP
  phone. Unplugging unmounts it.
- One daemon, `nspired`, owns each calculator's USB link, so the file manager, the `nspire` CLI and other programs
  use it at the same time.
- `nspire`: files and folders, document previews, Python, Notes and Lua documents from plain files, screenshots, key
  presses, whole-calculator backups and restores, OS installation, and OS updates downloaded from TI's update feed.
  `--json` output for scripts.
- A bridge that lets TI's own Windows software, running under Wine, reach a calculator the daemon owns.
- Every TI-Nspire handheld with a USB link, from the original Clickpad to the CX II family: an independent pure-Rust
  implementation of both link framings, tested against a simulator of every model and on real hardware.
- Rust libraries for the link protocol, `.tns` documents, the FUSE filesystem, OS updates and the simulator.

TI-Nspire is a trademark of Texas Instruments. This project is not affiliated with or endorsed by TI.

## Requirements

- Linux.
- Access to the calculator's USB device: the udev rule that [`./install`](#install) offers to set up.
- `fuse3` (for `fusermount3`) to mount calculators; `shared-mime-info` so file managers know `.tns` files by
  name; a notification daemon for the desktop notifications. Without gvfs, mounts go to `~/nspire`.
- To build: Rust 1.88 or newer.
- For the Wine bridge: Wine and TI-Nspire Student or Teacher Software installed in a Wine prefix.

## Install

From a checkout:

```sh
./install
```

It builds `nspire` and `nspired` with `cargo build --release --locked`, installs them into `~/.local/bin` (set
`PREFIX` for another prefix), registers the `.tns` MIME type, starts `nspired` at login (an XDG autostart entry,
plus a systemd user unit when systemd is the init) and asks before installing the udev rule with `sudo`. It refuses
to overwrite a file it did not install. `--no-udev` leaves the rule out; `--bin-dir DIR` installs prebuilt binaries
from `DIR` instead of building.

From a release, using the static binaries for `x86_64` or `aarch64` (checksums in `SHA256SUMS`):

<!-- TODO(user): nothing is released yet; check these commands against the first release's assets. -->

```sh
mkdir nspire-driver
tar -xzf nspire-cli-x86_64-unknown-linux-musl-v*.tgz -C nspire-driver --strip-components=1
tar -xzf nspired-x86_64-unknown-linux-musl-v*.tgz -C nspire-driver --strip-components=1
nspire-driver/install --bin-dir nspire-driver
```

### USB access

[`packaging/udev/70-ti-nspire.rules`](packaging/udev/70-ti-nspire.rules) matches TI's vendor ID `0451` with the
Nspire product IDs `e010`-`e03f`, sets `MODE="0660"` and tags the device `uaccess`. systemd-logind and elogind turn
that tag into an ACL for the user logged in at the local seat, updated when the active session changes, so the
person at the computer can open the calculator and other local accounts and system services cannot. The file name
sorts before `73-seat-late.rules`, where both apply the tag. Without the rule, `nspire` exits with status 4 and
`nspired` notifies; both print the fix.

Without a seat manager (no logind or elogind), `uaccess` does nothing. Add `GROUP="<group>"` to the rule, with a
group your account is in, so `0660` admits that group, then reload: `sudo udevadm control --reload && sudo udevadm
trigger --subsystem-match=usb --attr-match=idVendor=0451`.

## Usage

### The CLI

```sh
nspire info                                # model, ID, OS, storage, battery
nspire ls /School                          # nspire tree lists every folder
nspire put homework.tns notes.py /School   # notes.py becomes a Python document
nspire get -r /School ~/school-copy
nspire cat /School/notes.tns               # preview without opening it on the handheld
nspire shot screen.png
nspire backup ~/nspire-backup              # run it again to resume or refresh
nspire os-install TI-Nspire.tcc2           # asks you to type "install"
nspire os-update --check                   # is TI's newest OS installed?
```

With several calculators connected, pick one with `--device` (an index from `nspire devices`, a USB port, the
calculator's ID or name). `nspire completions <shell>` and `nspire man` generate completions and man pages. Every
command, option, the exit statuses and the JSON output are in the
[CLI README](crates/nspire-cli/README.md).

### The daemon and automount

`nspired` watches USB hotplug. It opens each calculator once, mounts it, announces it with a notification (with an
_Open_ action) and serves it to other programs on `$XDG_RUNTIME_DIR/nspired.sock`. When the daemon is not running,
`nspire` opens the calculator directly.

Calculators are mounted at `$XDG_RUNTIME_DIR/nspire/<calculator name>` when gvfs is installed, where Thunar,
Nautilus, Nemo, Caja and PCManFM list them under _Devices_, and at `~/nspire/<calculator name>` otherwise.
`nspired --mount-dir DIR` picks another base folder. KDE's Dolphin shows the mount as a plain folder. The
calculator stores only `.tns` documents, and it moves whole files, so opening a document downloads all of it. The
[daemon README](crates/nspired/README.md) covers mounting, notifications and the socket protocol.

### TI's software under Wine

Wine has no working WinUSB, so TI's software cannot see a calculator on its own. The bridge is a replacement
`winusb.dll` that forwards TI's USB calls to `nspired`. Set it up once per Wine prefix that has TI's software,
with the DLL from a release or built with `cargo build --release -p nspire-wine --target x86_64-pc-windows-gnu`
(needs mingw-w64):

```sh
nspired wine-setup ~/.wine-ti --dll nspire-wine-v*-winusb.dll   # --undo removes it again
```

Then restart `nspired`: the bridge runs whenever a prefix is set up (`nspired --wine-bridge` forces it). While
TI's software uses a calculator, the mount and other programs get `Busy`. TI's connection stack under Wine has
completed the handshake with a real CX II-T CAS, read its information, listed its files and followed hotplug through
the bridge; TI's licensed application window has not been tested end to end yet. One calculator at a time.
Details: [docs/wine-bridge.md](docs/wine-bridge.md).

### Libraries

| Crate                                 | What it is                                                                  |
| ------------------------------------- | --------------------------------------------------------------------------- |
| [nspire-link](crates/nspire-link)     | USB link protocol: the `Calculator` trait over USB or any `Transport`       |
| [nspire-tns](crates/nspire-tns)       | read, preview and write `.tns` documents                                    |
| [nspire-fs](crates/nspire-fs)         | FUSE filesystem over any `Calculator`                                       |
| [nspire-update](crates/nspire-update) | find, download and check the newest OS from TI's update feed                |
| [nspired](crates/nspired)             | the daemon, and the client library other programs use to reach a calculator |
| [nspire-sim](crates/nspire-sim)       | device-side simulator of every model, for tests without hardware            |
| [nspire-cli](crates/nspire-cli)       | the `nspire` binary                                                         |

The specifications they implement are in [docs/](docs): [protocol.md](docs/protocol.md) (the USB protocol),
[tns-format.md](docs/tns-format.md), [os-updates.md](docs/os-updates.md), [design.md](docs/design.md) and
[wine-bridge.md](docs/wine-bridge.md).

### Supported models

| Model                                         | Link framing | Screen    | OS image         | Tested on              |
| --------------------------------------------- | ------------ | --------- | ---------------- | ---------------------- |
| TI-Nspire, TI-Nspire CAS (Clickpad, Touchpad) | classic      | greyscale | `.tno`, `.tnc`   | simulator              |
| TI-Nspire CX, CX CAS (and CX-C, CX CAS-C)     | classic      | colour    | `.tco`, `.tcc`   | simulator              |
| TI-Nspire CM-C, CM-C CAS                      | classic      | colour    | `.tmo`, `.tmc`   | simulator              |
| TI-Nspire CX II, CX II CAS, CX II-C CAS       | NNSE         | colour    | `.tco2`, `.tcc2` | simulator              |
| TI-Nspire CX II-T                             | NNSE         | colour    | `.tct2`          | simulator              |
| TI-Nspire CX II-T CAS                         | NNSE         | colour    | `.tcc2`          | hardware and simulator |

Unknown product IDs in the Nspire range are tried with a warning. Reports from other models are welcome: open an
issue with the output of `nspire info --json`.

### Exam mode

These tools have no Press-to-Test features: they cannot put a calculator into Press-to-Test and have no command to
take it out. TI lets a computer end Press-to-Test by copying a document named `Exit Test Mode.tns` into the
Press-to-Test folder or by installing a new OS. `nspire put`, the mount and TI's software through the bridge copy
such a document only when you do, `nspire os-install` and `nspire os-update` ask before installing, and
`nspire restore` skips the exit document. A calculator in an exam should never be plugged into a computer, whatever
the software.

## Building

```sh
cargo build --release --locked
cargo test --workspace --features nspire-cli/sim,nspired/sim
```

[CONTRIBUTING.md](CONTRIBUTING.md) has the lint commands, the simulator and the hardware tests.

## Removal

```sh
./install --uninstall
```

It stops `nspired`, then removes the files listed in the manifest the installer kept
(`~/.local/share/nspire-driver/install-manifest`): the binaries, the MIME type, the autostart entry, the user unit
and, after asking, the udev rule. A file changed since it was installed is kept, and the installer says so.

## Contributing

Bug reports, hardware reports and pull requests are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md).

<!-- TODO(user): ## Disclosure, in your own words, if you choose to add one. -->

## License

MIT, see [LICENSE](LICENSE). By [MattFor](https://github.com/MattFor).
