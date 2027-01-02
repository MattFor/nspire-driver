# Changelog

## [Unreleased]

### Added

- For developers: `nspire-link`, `nspire-tns`, `nspire-update`, and `nspired` without its default features build on
  macOS and Windows. Tested with a CX II CAS on Windows 11 and macOS 15.

## [1.1.0] - 11:55 CET 02-01-2027

### Added

- `nspire info` shows the battery level of a CX II in percent, also as `battery_percent` in its JSON. Before, it said "not
  reported". `nspire_link::DeviceInfo` has it as `battery_percent()`.
- The udev rule also opens Vernier's Go!Temp, Go!Link and Go!Motion sensors to the user at the computer, for Nspire
  Desktop. Experimental: tested with simulated sensors only.
- Every package and archive holds the licences of the Rust crates in its programs. The list for `winusb.dll` is a
  download of its own.

### Changed

- With `nspired` running, a cancelled download stops at once, and the calculator is ready for the next request. Before,
  it sent the whole file first.
- A copy in `~/.cache/nspire/unsaved` goes away once the calculator has taken the same contents under the same name. The
  same failed save no longer makes a second copy.
- With `nspired` running, a cancelled upload finishes the document that it is sending. Before, a cancel during a pause
  cut it off, and what the calculator then kept of the old document is not known.
- Unsaved copies go to `~/.cache/nspire/unsaved/ID`, named by the calculator's ID and no longer by the USB port. Copies
  in the older folders stay there.
- `nspired wine-setup` names the download of `winusb.dll` when it finds none, as after `cargo install`.

### Fixed

- Documents with many large photos or very full spreadsheets can be read. The limit is 1 GiB of contents in all, up from
  128 MiB. The XML of the pages keeps its limit of 128 MiB.
- `nspire get`, `shot` and `backup` replace a link left at their temporary file name. Before, they wrote through it. A
  file that they replace keeps its permissions.
- GTK file managers no longer download every document of a calculator folder that they show when TI's software is
  installed under Wine. Others, such as KDE's Dolphin, still can.
- An upload no longer fails when the calculator takes more than 2 s to store the document.
- An OS installation no longer ends with "disconnected" when the calculator restarts quickly after it.
- A command that waits for the calculator gets its turn in order. Before, a busy mounted folder could push it back until
  it ended with "Busy".
- A document with a huge number of attributes in its elements, or with more than 256 elements inside each other, is
  refused. A crafted one could keep a processor busy for a long time, fill the memory or end the program.
- A disk that is full no longer damages an older copy in `~/.cache/nspire/unsaved` when a newer one is written.
- Ctrl+C on a program that reads from the mounted calculator no longer makes other programs wait 10 s for its folder.
- While another program uses the calculator, closing a changed file of the mounted folder gives the error after 30 s.
  Before, each close also waited for the files closed before it, up to 10 minutes. The mount goes on trying to save
  them all.
- The runit service finds `nspired` after `./install`, which puts it into `~/.local/bin`.
- TI's software under Wine no longer hangs when it closes a connection that is still busy.
- Each TI program in a Wine prefix is told once that a calculator is there. Before, one program could be told twice.
- The format notes (`docs/tns-format.md`) give the right `statIndex` of two drawn distributions: F Pdf is 44 and F Cdf
  45, not 49 and 50.
- The documentation gives the right exit status of `nspire os-update --check` for a newer OS: 12, not 1.
- Removing the .rpm package also removes its own folders.
- `nix profile install github:MattFor/nspire-driver` works: the flake has a lock file and the package finds its
  build.
- zbus 5.19.3 in place of 5.19.0. A program on the session bus could cut `nspired` off from D-Bus or stop its answers
  (RUSTSEC-2026-0724, -0740, -0741 and -0752).

## [1.0.0] - 18:09 CET 19-12-2026

### Added

- Packages with each release: `.deb` for Debian and Ubuntu, `.rpm` for Fedora and openSUSE, and a static tarball
  with the installer for any other distribution. The packages install the udev rule, the `.tns` type, autostart,
  a systemd user unit and a runit service. Recipes for Arch, Void, Alpine and Nix are in `packaging/` and
  `flake.nix`.
- `nspire`, the calculator mount and `nspired` refuse to write, copy or rename a document to `Exit Test Mode.tns`,
  in any case or spacing. That document ends Press-to-Test on the handheld.
- `NSPIRED_WINE_CAPTURE=FILE` records every transfer between TI's software under Wine and the calculator, whole,
  without root or `usbmon`.

### Changed

- Keys go 250 ms apart, as TI's software sends them, from every program and daemon client together. A transfer
  that ends in a dialog takes 250 ms longer, because the key that closes the dialog is paced too.
- `nspired` listens on `$XDG_RUNTIME_DIR/nspired/nspired.sock`, in a folder of its own that a Flatpak app can be
  given access to.
- A slow calculator gets as long as TI's software gives it: 62 s for a file reply, 152 s for the first data of a
  download and 60 s of resends. A calculator that stops answering is waited for once, not twice.
- A program that asks for a calculator busy with another request gets a clear answer within 3 s. `nspire devices`
  and device lists answer at once while a transfer runs.
- Closing a program (Ctrl+C, a closed window, a cancelled call) ends its request in `nspired` at once. The
  calculator is ready for the next request then, except after a download: it finishes that transfer first.
- A calculator that keeps failing to connect no longer gets its USB port reset without end: after five tries,
  about 30 s, `nspired` asks to plug it in again.
- `nspire` says `still waiting for the calculator (Ctrl+C stops)` when a command waits more than 5 s.
- Writing a document named `Exit Test Mode.tns` fails as not allowed (CLI kind `not_allowed`), not as refused by
  the calculator.
- `nspire key` suggests only close key names for a typo, and the busy message names every program that can hold
  the calculator.
- Programs that use TI's software's bridge under Wine can no longer send keys faster than 250 ms apart.

### Fixed

- Closing TI's software no longer makes the calculator disconnect and reconnect now and then.
- Programs that watch `nspired` for hotplug events now get its shutdown notice when it stops.
- The OS install checks stop unpacking a damaged image at 64 MiB, where a bad header could ask for 4 GiB.
- A program that starts another process while it writes a document into the mount no longer leaves a half-written
  or empty copy on the calculator.
- Calculator errors are read from TI's own table: storage full, out of memory, busy, cancelled on the calculator
  and folders nested too deep now show as such. A failed OS install says if the calculator is busy, its battery is
  too low or the image does not suit it.
- A CM, CX II or CX II-T whose product ID is unknown is identified by its device type, as TI's software does.
- A screenshot of a mostly white screen no longer loses a frame after a stray padding byte on the link.
- A quick burst of keys no longer makes a CX II-T leave USB and restart.
- The mounted calculator no longer freezes the file manager. While the calculator is busy or silent, folders and
  free space come from the last listing, and slow reads or saves never hold up a folder listing.
- Ctrl+C or kill ends a program that waits on the mount, so the calculator is free for the next program.
- Changes that could not be saved to the calculator (busy for 10 minutes, unplugged, or `nspired` stopped first)
  are kept in `~/.cache/nspire/unsaved/` instead of being lost.
- The mount no longer sends a document again every second for up to 10 minutes when the calculator itself answers
  busy. The save fails once and the changes go to `~/.cache/nspire/unsaved/`.
- Many programs that read from the mount at once are served in the order they asked, and none fails because the
  others took long.
- Copying a file out of the mount right after another program changed it no longer gives a short copy.
- The transfer dialog on the handheld is closed even when the transfer's program stops right after it.
- A program that stops while it sends a document no longer leaves the "Document Received" dialog open. The
  calculator keeps the whole document then, so the send now ends normally.
- TI's software under Wine: the bridge never signals an event the program already closed and never passes a stale
  pointer, and it refuses a request when all its tags are in use.
- A rename in the mount that changes only the case of a document's name always finishes, so a stop never leaves
  the document under a hidden name.
- A folder rename that would make a path inside it longer than 200 bytes is refused before anything changes.
- `nspired` logs its stop once, and no `statx` warning for each mounted calculator.
- serde_json 1.0.157, for RUSTSEC-2026-0649 and two more advisories.

[1.1.0]: https://github.com/MattFor/nspire-driver/releases/tag/v1.1.0
[1.0.0]: https://github.com/MattFor/nspire-driver/releases/tag/v1.0.0
