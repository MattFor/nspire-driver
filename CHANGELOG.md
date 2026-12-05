# Changelog

## [Unreleased]

### Added

- A Void Linux template in `packaging/void/` for building a package yourself.
- `nspire`, the calculator mount and `nspired` refuse to write, copy or rename a document to `Exit Test Mode.tns`,
  in any case or spacing. That document ends Press-to-Test on the handheld.
- `NSPIRED_WINE_CAPTURE=FILE` records every transfer between TI's software under Wine and the calculator, whole,
  without root or `usbmon`.

### Changed

- Keys go 250 ms apart, as TI's software sends them, from every program and daemon client together. A transfer
  that ends in a dialog takes 250 ms longer, because the key that closes the dialog is paced too.
- `nspired` listens on `$XDG_RUNTIME_DIR/nspired/nspired.sock`, in a folder of its own that a Flatpak app can be
  given access to.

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
