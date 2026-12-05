# Changelog

## [Unreleased]

### Added

- A Void Linux template in `packaging/void/` for building a package yourself.

### Fixed

- Closing TI's software no longer makes the calculator disconnect and reconnect now and then.
- Programs that watch `nspired` for hotplug events now get its shutdown notice when it stops.
- The OS install checks stop unpacking a damaged image at 64 MiB, where a bad header could ask for 4 GiB.
