# nspired

The TI-Nspire daemon of nspire-driver, and the client library every other program uses to reach a calculator.

## What it does

- **Hotplug.** Watches USB (udev's netlink broadcast through `nusb`, plus a listing every 2 s in case an event is
  missed). Each arriving handheld is opened once (USB reset, handshake, device info), mounted, announced, and
  served to other programs. Several calculators at once are fine.
- **One owner per calculator.** The file manager (through the mount), IPC clients and the Wine bridge share one
  link; requests are serialised. A calculator the daemon itself resets (link recovery, a Wine lease) may leave the
  bus for a moment: that is recognised and not treated as an unplug.
- **Removal.** Unmounted (lazily if files are open), folder removed, notification. A calculator that comes back
  within two minutes (reboot after an OS install, a crash during a transfer) keeps its folder name and is
  announced as "back" or "reconnected"; an unplug in the middle of an operation is reported as such. More than
  three arrivals within 30 s raise one "unstable connection" warning instead of a stream of notifications.
- **Inaccessible devices.** No permission (missing udev rule): state `permission_denied` with the exact fix, in a
  notification, in `devices` and in every error; the daemon retries every 3 s, so installing the rule is enough.
  Held by another program: state `busy`, checked without disturbing that program, taken over once released.
  A calculator that fails to open for any other reason gets five tries, each with a USB port reset; then the
  daemon stops and asks for a replug.
- **Eject.** Unmounting from the file manager is respected: the calculator stays available to other programs
  and is mounted again when plugged in again.
- **Notifications** over the freedesktop D-Bus interface: connected (name, model, OS, free space, an _Open_
  action that opens the folder), disconnected, errors. Without a session bus or notification daemon they go to
  the log.
- **Wine bridge** (`--wine-bridge`, on by default once `nspired wine-setup` has set up a prefix): loopback TCP
  plus a token file `$XDG_RUNTIME_DIR/nspired/wine-bridge` (`<port> <token>`, 0600, new token every start).
  A lease ends the daemon's own session (USB reset) and hands TI's connector the raw bulk pipes; the mount and
  IPC clients get `Busy` until it ends, then the daemon resets and reconnects. See `docs/wine-bridge.md`.

## Running

```text
nspired [--mount-dir DIR] [--wine-bridge]      run in the foreground, log to stderr (RUST_LOG=debug for more)
nspired --receive DIR                          experimental: save documents that a handheld sends in DIR
nspired --time-zone +01:00[,dst]               experimental: also tell a CX II this time zone
nspired wine-setup PREFIX [--undo] [--dll FILE] [--wine PROGRAM]
nspired --version | --help
```

Started at login by `packaging/autostart/nspired.desktop` or, on systemd distros, the user unit
`packaging/systemd/nspired.service` (the installer fills in `@BINDIR@`). A second instance exits with status 3.
SIGTERM, SIGINT and SIGHUP stop it cleanly (watchers are told, mounts released, socket removed). Install
`packaging/mime/nspire-driver.xml` too: without a `*.tns` glob, file managers read the first bytes of every
document to guess its type. On a mounted calculator such a read would download the whole file and show a transfer
dialog on the handheld. The mount refuses it to GIO file managers, which mark it (`O_NOATIME`), but not to others.

## Where calculators are mounted

GIO file managers (Thunar, Nautilus, Nemo, Caja, PCManFM) list a mount under _Devices_ if its path is in
`/media`, `/run/media/$USER` or the home folder (not inside a dot-folder). The first two need root. When gvfs is
installed, GIO uses gvfs's udisks2 monitor, which also lists a mount marked `x-gvfs-show` anywhere; nspire-fs adds
that option and `fusermount3` records it in `/run/mount/utab`. Tested with GLib 2.88, gvfs 1.62, fuse 3.18 and
Thunar 4.20 on a real FUSE mount, with `gio mount -l`, a GIO volume-monitor query and Thunar on Xvfb:

| Mount point                                            | gvfs monitor (Thunar, Nautilus with gvfs) | GLib's own monitor (no gvfs) |
|--------------------------------------------------------|-------------------------------------------|------------------------------|
| `$XDG_RUNTIME_DIR/nspire/<name>`, marked `x-gvfs-show` | listed                                    | not listed                   |
| `~/nspire/<name>`                                      | listed                                    | listed                       |
| a dot-folder, or elsewhere unmarked                    | not listed                                | not listed                   |

So the default is `$XDG_RUNTIME_DIR/nspire/<calculator name>` when gvfs's udisks2 monitor is installed (nothing
appears in the home folder, as with an MTP phone), checked after every mount: if utab lacks the mark (an older or
stricter `fusermount`), the daemon remounts in `~/nspire` and stays there. Without gvfs it uses `~/nspire`.
`--mount-dir` overrides both. The folder is named after the calculator (no `/`, no leading dots), numbered
`(2)`, `(3)` for duplicates, never mounted over a non-empty folder, and removed after unmounting; the base folder
is removed once empty if the daemon created it. Mounts a killed daemon left behind are cleaned up at start.
KDE's Dolphin lists devices through Solid, which shows neither kind, so there the calculator is a plain folder.

## Socket protocol

`$XDG_RUNTIME_DIR/nspired/nspired.sock`, mode 0600, in a folder of mode 0700; peers with another UID are refused
(`SO_PEERCRED`). A Flatpak app reaches a host daemon with `--filesystem=xdg-run/nspired`. A frame is a
4-byte big-endian length and a UTF-8 JSON object (at most 1 MiB); an object with `"payload": n` is followed by n
raw bytes (at most 256 MiB).

- Request: `{"id": 1, "op": "<op>", "device": "<selector>", ...args}`; `device` is optional.
- Replies: zero or more `{"id": 1, "progress": {"done": n, "total": n}}`, then one `{"id": 1, "ok": result}` or
  `{"id": 1, "error": {"kind", "transport"?, "message", "detail"?}}`, where `kind` is the `nspire_link::Error`
  variant and `transport` the `TransportError` variant.

| Op                                        | Arguments                                 | Result                                                                                                                                                                   |
|-------------------------------------------|-------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `devices`                                 |                                           | list of device summaries (below)                                                                                                                                         |
| `info`                                    |                                           | device info; versions as `"6.4.0.74"`                                                                                                                                    |
| `list_dir`, `stat`                        | `path`                                    | entries `{name, kind: "file"/"directory", size, modified: unix seconds or null}`                                                                                         |
| `read_file`                               | `path`                                    | `{size}` + the file as payload                                                                                                                                           |
| `write_file`                              | `path` + payload                          | `null`                                                                                                                                                                   |
| `delete_file`, `create_dir`, `delete_dir` | `path`                                    | `null`                                                                                                                                                                   |
| `rename`                                  | `from`, `to`                              | `null`                                                                                                                                                                   |
| `copy_file`                               | `from`, `to`, `overwrite` (default false) | `null`                                                                                                                                                                   |
| `screenshot`                              |                                           | `{width, height, format: "png"}` + PNG payload                                                                                                                           |
| `send_key`                                | `key: {ascii, scancode, modifier}`        | `null`                                                                                                                                                                   |
| `install_os`                              | OS image as payload                       | `null`                                                                                                                                                                   |
| `watch`                                   |                                           | `{"id", "event": {"type": "added"/"changed"/"removed", "device": summary}}` per change, starting with one `added` per known calculator; an `error` when the daemon stops |

A device summary is `{id, port, name, model, os_version, state, message, mount, product_id}`; `state` is
`opening`, `ready`, `leased`, `permission_denied`, `busy`, `failed` (or `available` in listings made without the
daemon). Requests to a calculator still opening wait for it (up to 20 s). Malformed frames get a `Protocol` error
and the connection is closed; unknown ops get `Unsupported`. Each client has its own reader and writer threads,
progress is dropped rather than queued for a client that does not read, a watcher that falls behind is cut off,
and at most 64 clients are served at once.

## Library

```rust
let mut calc = nspired::connect(&nspired::Selector::Any)?;   // daemon if it runs, else USB directly
let devices = nspired::list_devices()?;                      // same fallback
let events = nspired::watch()?;                              // daemon only
```

A `Selector` is parsed from what a user types: up to three digits are an index into `list_devices()`,
`usb:1-9` or `1-9` a port, anything else a calculator ID, a unique ID start of 4+ characters, a name or a mount
folder name (ID and name ignore case). Failures are a typed `ConnectError` (`NoDevice`, `Ambiguous`, `NotFound`,
`PermissionDenied` with the fix, `Busy`, `Unavailable`, `NoDaemon`, `Daemon`, `Link`). Without the daemon a port
or index never opens another calculator; a name opens the candidates one by one, since only the calculator knows
it. `nspired::Client` implements `nspire_link::Calculator` over the socket. Clients that do not need the daemon
itself use `default-features = false`.

## Tests

`cargo test -p nspired` runs everything against `nspire-sim` (the `sim` feature's `SimUsb`), real FUSE mounts in
`$TMPDIR` when `/dev/fuse` is usable, and the real binary with `NSPIRE_SIM=<model>[,<model>...]`, a test hook
that only binaries built with `--features sim` honour (others refuse to start when it is set, so a test can never
reach real hardware by accident). Simulated calculators sit at `usb:1-1`, `usb:1-2`, ...; without `--mount-dir`
they are not mounted and notifications only go to the log. Hardware tests are ignored by default:
`NSPIRE_HW=1 flock <lock> cargo test -p nspired --test hardware -- --ignored --test-threads=1`, or set
`NSPIRE_HW_LOCK=<lock>` instead of the `flock` wrapper.
