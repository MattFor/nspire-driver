# Changelog

## [Unreleased]

### Added

- A Void Linux template in `packaging/void/` for building a package yourself.
- `nspire`, the calculator mount and `nspired` refuse to write, copy or rename a document to `Exit Test Mode.tns`,
  in any case or spacing. That document ends Press-to-Test on the handheld.

### Changed

- `nspired` listens on `$XDG_RUNTIME_DIR/nspired/nspired.sock`, in a folder of its own that a Flatpak app can be
  given access to.

### Fixed

- Closing TI's software no longer makes the calculator disconnect and reconnect now and then.
- Programs that watch `nspired` for hotplug events now get its shutdown notice when it stops.
- The OS install checks stop unpacking a damaged image at 64 MiB, where a bad header could ask for 4 GiB.
