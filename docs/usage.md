# Usage

Every `nspire` command, option, exit status and the JSON output are in the
[CLI README](../crates/nspire-cli/README.md). This page covers the rest.

## The daemon and automount

`nspired` watches USB hotplug. It opens each calculator once, mounts it, announces it with a notification and
serves it to other programs on `$XDG_RUNTIME_DIR/nspired/nspired.sock`. When the daemon is not running, `nspire`
opens the calculator directly. The calculator stores only `.tns` documents, and it moves whole files, so opening a
document from the mount downloads all of it. Where calculators are mounted (and why Dolphin shows a plain folder),
`--mount-dir`, the experimental `--receive` and `--time-zone`, notifications and the socket protocol are in the
[daemon README](../crates/nspired/README.md).

## Key presses

Keys go 250 ms apart, as TI's software sends them, from every program and every daemon client together: a burst of 50 keys in half a second restarted a CX II-T, and 200 characters now take 50 s.

## TI's software under Wine

Wine has no working WinUSB, so TI's software cannot see a calculator on its own. The bridge is a replacement
`winusb.dll` that forwards TI's USB calls to `nspired`. Set it up once per Wine prefix that has TI's software:

```sh
nspired wine-setup ~/.wine-ti              # --undo removes it
```

When `nspired` finds no `winusb.dll` (after `cargo install`, for example), it prints the commands that download and
check the one of its release. Then run it again with `--dll FILE`. To build the DLL from source (needs mingw-w64):

```sh
cargo build --release -p nspire-wine --target x86_64-pc-windows-gnu
nspired wine-setup ~/.wine-ti --dll target/x86_64-pc-windows-gnu/release/nspire_wine.dll
```

Then restart `nspired`: the bridge runs whenever a prefix is set up (`nspired --wine-bridge` forces it). While
TI's software uses a calculator, the mount and other programs get `Busy`. TI's connection stack under Wine has
completed the handshake with a real CX II-T CAS, read its information, listed its files and followed hotplug through
the bridge, and TI's licensed window lists the calculator under Connected Handhelds; transfers through that window
are untested. One calculator at a time. To record a session for a bug report, set `NSPIRED_WINE_CAPTURE` to a file
path before you start `nspired`: it writes every transfer whole, with no root needed.
Details: [wine-bridge.md](wine-bridge.md).

## Supported models

| Model                                         | Link framing | Screen    | OS image         | Tested on              |
|-----------------------------------------------|--------------|-----------|------------------|------------------------|
| TI-Nspire, TI-Nspire CAS (Clickpad, Touchpad) | classic      | greyscale | `.tno`, `.tnc`   | simulator              |
| TI-Nspire CX, CX CAS (and CX-C, CX CAS-C)     | classic      | colour    | `.tco`, `.tcc`   | simulator              |
| TI-Nspire CM-C, CM-C CAS                      | classic      | colour    | `.tmo`, `.tmc`   | simulator              |
| TI-Nspire CX II, CX II CAS, CX II-C CAS       | NNSE         | colour    | `.tco2`, `.tcc2` | simulator              |
| TI-Nspire CX II-T                             | NNSE         | colour    | `.tct2`          | simulator              |
| TI-Nspire CX II-T CAS                         | NNSE         | colour    | `.tcc2`          | hardware and simulator |

Both link framings are an independent pure-Rust implementation, tested against a simulator of every model. Unknown
product IDs in the Nspire range are tried with a warning, and identified by the device type they report, from TI's
own table. Reports from other models are welcome: open an issue with
the output of `nspire info --json`.

## Exam mode

These tools have no Press-to-Test features: they cannot put a calculator into Press-to-Test and have no command to
take it out. TI lets a computer end Press-to-Test by copying a document named `Exit Test Mode.tns` into the
Press-to-Test folder or by installing a new OS. nspire-link refuses to write, copy or rename a document to that name
in any spelling, so `nspire`, the mount, `nspired` and every program built on them never send it; the mount answers
"Operation not permitted". TI's software through the bridge can still send it, as it does on Windows.
`nspire os-install` and `nspire os-update` ask before installing. A calculator in an exam should never be plugged
into a computer, whatever the software.

## Libraries

| Crate                                    | What it is                                                                  |
|------------------------------------------|-----------------------------------------------------------------------------|
| [nspire-link](../crates/nspire-link)     | USB link protocol: the `Calculator` trait over USB or any `Transport`       |
| [nspire-tns](../crates/nspire-tns)       | read, preview and write `.tns` documents                                    |
| [nspire-fs](../crates/nspire-fs)         | FUSE filesystem over any `Calculator`                                       |
| [nspire-update](../crates/nspire-update) | find, download and check the newest OS from TI's update feed                |
| [nspired](../crates/nspired)             | the daemon, and the client library other programs use to reach a calculator |
| [nspire-sim](../crates/nspire-sim)       | device-side simulator of every model, for tests without hardware            |
| [nspire-cli](../crates/nspire-cli)       | the `nspire` binary                                                         |

The specifications they implement are in this folder: [protocol.md](protocol.md) (the USB protocol),
[tns-format.md](tns-format.md), [os-updates.md](os-updates.md), [design.md](design.md) and
[wine-bridge.md](wine-bridge.md).
