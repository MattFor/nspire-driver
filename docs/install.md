# Installing

## Requirements

- Linux.
- Access to the calculator's USB device: the udev rule that `./install` offers to set up (see [USB access](#usb-access)).
- `fuse3` (for `fusermount3`) to mount calculators; `shared-mime-info` so file managers know `.tns` files by
  name; a notification daemon for the desktop notifications. Without gvfs, mounts go to `~/nspire`.
- To build: Rust 1.88 or newer.
- For the Wine bridge: Wine and TI-Nspire Student or Teacher Software installed in a Wine prefix.

## Packages

Every release carries static programs for x86_64 and aarch64, packed for each distribution, and `SHA256SUMS`. Take
them from the [releases page](https://github.com/MattFor/nspire-driver/releases). Each package installs `nspire`,
`nspired`, the udev rule, the `.tns` MIME type, the XDG autostart entry, the systemd user unit, a runit service,
shell completions and man pages.

| Distribution                       | Command                                                                     |
|------------------------------------|-----------------------------------------------------------------------------|
| Debian, Ubuntu and their relatives | `sudo apt install ./nspire-driver_*_amd64.deb`                              |
| Fedora                             | `sudo dnf install ./nspire-driver-*.x86_64.rpm`                             |
| openSUSE                           | `sudo zypper install --allow-unsigned-rpm ./nspire-driver-*.x86_64.rpm`     |
| Arch Linux                         | `makepkg -si` in `packaging/arch/nspire-driver-bin`; not in the AUR yet     |
| Alpine Linux                       | `packaging/alpine/APKBUILD`, built with `abuild -r`                         |
| Void Linux                         | `packaging/void/template`, built with `xbps-src` (comments in the template) |
| NixOS and Nix                      | `nix profile install github:MattFor/nspire-driver`                          |
| Rust users                         | `cargo binstall nspire-cli nspired`, or `cargo install` to build            |

On NixOS, add the rule with `services.udev.packages = [ nspire-driver ];`.

After a package install, log out and in again, or start the daemon now: `systemctl --user enable --now
nspired.service` with systemd, `nspired &` without. On a system without systemd, the XDG autostart entry starts it at
every login. With a per-user runit service directory, such as Void's `runsvdir` over `~/service`, copy the service
instead: `cp -R /usr/share/nspire-driver/runit/nspired ~/service/`. After `./install`, copy it from the checkout:
`cp -R packaging/runit/nspired ~/service/`.

For any other distribution, the release tarball `nspire-driver-x86_64-unknown-linux-musl-v*.tar.gz` holds both
programs and the installer below: unpack it, then run `./install --bin-dir .` in it.

Every archive and package holds the licences of the Rust crates in its programs: `LICENSE-THIRD-PARTY`, or the
`copyright` file of the `.deb`. The list for `winusb.dll` is `nspire-wine-v*-licenses.txt` on the releases page.

Packagers stage the files with `packaging/stage DESTDIR PREFIX BINDIR`; `packaging/package BINDIR OUT` makes the
`.deb` and `.rpm` from built programs. Without a `LICENSE-THIRD-PARTY` in the folder, `packaging/stage` makes the list
with `cargo` from the crates of the build.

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
(`~/.local/share/mime/packages/x-wine-extension-tns.xml`). A file manager is then unsure of the type and reads every
`.tns` file to guess it. A mounted calculator refuses that read to file managers that use GIO (Thunar, Nautilus,
Nemo, Caja, PCManFM), and they go by the name. Another one (KDE's Dolphin) can download each document of a folder it
shows. To prevent that, remove Wine's type, then run `update-mime-database ~/.local/share/mime`. Wine can write it
again when TI's software runs.

## USB access

[`packaging/udev/70-ti-nspire.rules`](../packaging/udev/70-ti-nspire.rules) matches TI's vendor ID `0451` with the
Nspire product IDs `e010`-`e03f`, sets `MODE="0660"` and tags the device `uaccess`. systemd-logind and elogind turn
that tag into an ACL for the user logged in at the local seat, updated when the active session changes, so the
person at the computer can open the calculator and other local accounts and system services cannot. The file name
sorts before `73-seat-late.rules`, where both apply the tag. Without the rule, `nspire` exits with status 4 and
`nspired` notifies; both print the fix.

A second line does the same for Vernier's Go!Temp, Go!Link and Go!Motion sensors (vendor ID `08F7`), which Nspire
Desktop reads for live data. It covers their `hidraw` nodes only. After the file is installed or changed for a
sensor, reload the rules and plug the sensor in again.

Without a seat manager (no logind or elogind), `uaccess` does nothing. Add `GROUP="<group>"` to the rule, with a
group of the user account, so `0660` admits that group, then reload: `sudo udevadm control --reload && sudo udevadm
trigger --subsystem-match=usb --attr-match=idVendor=0451`.

## Removal

```sh
./install --uninstall
```

It stops `nspired`, then removes the files listed in the manifest the installer kept
(`~/.local/share/nspire-driver/install-manifest`): the binaries, the MIME type, the autostart entry, the user unit
and, after asking, the udev rule. A file changed since it was installed is kept, and the installer says so. A runit
service copied by hand stays. Before the removal, stop it with `sv down ~/service/nspired` and delete that folder.
