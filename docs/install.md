# Installing

## Requirements

- Linux.
- Access to the calculator's USB device: the udev rule that `./install` offers to set up (see [USB access](#usb-access)).
- `fuse3` (for `fusermount3`) to mount calculators; `shared-mime-info` so file managers know `.tns` files by
  name; a notification daemon for the desktop notifications. Without gvfs, mounts go to `~/nspire`.
- To build: Rust 1.88 or newer.
- For the Wine bridge: Wine and TI-Nspire Student or Teacher Software installed in a Wine prefix.

## The installer

From a checkout:

```sh
./install
```

It builds `nspire` and `nspired` with `cargo build --release --locked`, installs them into `~/.local/bin` (set
`PREFIX` for another prefix), registers the `.tns` MIME type, starts `nspired` at login (an XDG autostart entry,
plus a systemd user unit when systemd is the init) and asks before installing the udev rule with `sudo`. It refuses
to overwrite a file it did not install. `--no-udev` leaves the rule out; `--bin-dir DIR` installs prebuilt binaries
from `DIR` instead of building.

The MIME type works only while it is the one `*.tns` type. Wine writes a second one when TI's software is installed
(`~/.local/share/mime/packages/x-wine-extension-tns.xml`). GIO is then unsure of the type and reads every `.tns` file
to guess it: on a mounted calculator, a file manager downloads each document of a folder it shows. Remove Wine's
type, then run `update-mime-database ~/.local/share/mime`. Wine can write it again when TI's software runs.

## USB access

[`packaging/udev/70-ti-nspire.rules`](../packaging/udev/70-ti-nspire.rules) matches TI's vendor ID `0451` with the
Nspire product IDs `e010`-`e03f`, sets `MODE="0660"` and tags the device `uaccess`. systemd-logind and elogind turn
that tag into an ACL for the user logged in at the local seat, updated when the active session changes, so the
person at the computer can open the calculator and other local accounts and system services cannot. The file name
sorts before `73-seat-late.rules`, where both apply the tag. Without the rule, `nspire` exits with status 4 and
`nspired` notifies; both print the fix.

Without a seat manager (no logind or elogind), `uaccess` does nothing. Add `GROUP="<group>"` to the rule, with a
group your account is in, so `0660` admits that group, then reload: `sudo udevadm control --reload && sudo udevadm
trigger --subsystem-match=usb --attr-match=idVendor=0451`.

## Removal

```sh
./install --uninstall
```

It stops `nspired`, then removes the files listed in the manifest the installer kept
(`~/.local/share/nspire-driver/install-manifest`): the binaries, the MIME type, the autostart entry, the user unit
and, after asking, the udev rule. A file changed since it was installed is kept, and the installer says so.
