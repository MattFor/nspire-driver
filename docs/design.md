# Design

## Why this exists

Linux has no plug-and-play support for TI-Nspire calculators. What exists (surveyed 2026-11-17):

| Project                                                                                                                    | What it is                             | Gap                                                                                                        |
|----------------------------------------------------------------------------------------------------------------------------|----------------------------------------|------------------------------------------------------------------------------------------------------------|
| libnspire (C) and wrappers: n-link (GUI+CLI, last release 2021), nsptool, nspire-tools, nspire-util, nspire-fileupload-cli | one-shot CLI/GUI transfers             | each process grabs the device exclusively; libnspire's CX II screenshot hangs (254-byte packet assumption) |
| nspirefs-fuse (TypeScript, 2022, "unstable and incomplete"), nfuspire (C, one commit, 2025)                                | manual FUSE mounts on top of libnspire | no hotplug, no daemon, inherits libnspire bugs                                                             |
| TiLP / libticalcs2                                                                                                         | classic linking suite                  | no CX II (NNSE) support at all                                                                             |
| TI-Nspire CX II Connect, WebTILP, calcplex nspirelink                                                                      | WebUSB in Chromium                     | browser only, not scriptable, no mount                                                                     |
| TI-Nspire Student/Teacher Software                                                                                         | official                               | Windows/macOS only; under Wine it cannot see the handheld (Wine's WinUSB is a stub)                        |

nspire-driver fills those gaps: plug the calculator in and it appears as a drive in the file manager with a
notification, like an MTP phone; one daemon owns the USB link so the file manager, the CLI and other tools can
use it at the same time; an independent pure-Rust protocol implementation for CX II and the classic models,
tested against a device simulator and real hardware; and, if feasible, a bridge that lets TI's own software
under Wine reach the handheld (see `wine-bridge.md`).

## Layout

| Path                   | Crate                                                                  | Role                                                                                                                                                                                                                                |
|------------------------|------------------------------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `crates/nspire-link`   | `nspire-link` (lib, imported as `nspire_link`)                         | protocol: USB transport, packet framing (classic + NNSE), link state machine, services, the `Calculator` trait and shared types                                                                                                     |
| `crates/nspire-sim`    | `nspire-sim` (lib)                                                     | device-side simulator implementing `Transport`: in-memory filesystem, both families, fault injection; the test oracle for every other crate                                                                                         |
| `crates/nspire-fs`     | `nspire-fs` (lib)                                                      | FUSE filesystem over any `Calculator`                                                                                                                                                                                               |
| `crates/nspired`       | `nspired` (lib + bin)                                                  | daemon: hotplug, one owner per device, automount, notifications, IPC server; the lib part is the IPC client                                                                                                                         |
| `crates/nspire-cli`    | bin `nspire`                                                           | CLI; talks to the daemon when it runs, otherwise to USB directly                                                                                                                                                                    |
| `crates/nspire-tns`    | `nspire-tns` (lib)                                                     | `.tns` document format: read/preview, and write Python/Notes/Lua documents (spec: `tns-format.md`)                                                                                                                                  |
| `crates/nspire-update` | `nspire-update` (lib)                                                  | OS updates from Texas Instruments: the newest OS per model from TI's update feed, resumable verified downloads, image checks against a calculator (research: `os-updates.md`)                                                       |
| `crates/nspire-wine`   | `nspire-wine` (cdylib `winusb.dll` for `x86_64-pc-windows-gnu` + rlib) | Wine bridge: the shim (the 9 WinUSB calls TI's connector uses), the wire protocol (`proto`), the daemon-side `server` and the prefix `setup` used by `nspired wine-setup` (spec: `wine-bridge.md`); the only crate allowed `unsafe` |
| `packaging/`           |                                                                        | udev rules, autostart entry, systemd user unit, install/uninstall script                                                                                                                                                            |
| `docs/`                |                                                                        | `protocol.md` (wire spec), `tns-format.md` (document format), `design.md`, `wine-bridge.md`, `os-updates.md` (OS updates)                                                                                                           |

The contract between crates is `nspire_link::{Calculator, Transport}` and the types in `nspire_link::types`. Changing them
is the `nspire-link` owner's call and must keep every crate compiling.

The desktop app, Nspire Desktop, is a separate repo (`../nspire-desktop`) built on these crates.

## Supported devices

Every TI-Nspire handheld with a USB link: the original TI-Nspire and TI-Nspire CAS (Clickpad and Touchpad),
TI-Nspire CM / CM CAS, TI-Nspire CX / CX CAS (including CX-C/CM-C and other regional variants), and the
TI-Nspire CX II / CX II CAS / CX II-T / CX II-T CAS (and any regional CX II variant). Classic framing for the
first group, NNSE for the CX II group; every known USB product ID and hardware-type value is in a table in
`nspire_link::model`, with the model name, CAS flag, screen format and OS-image extension. Unknown IDs from the
Nspire range are attempted with a warning rather than refused.

Only a CX II-T CAS is available as hardware, so the simulator carries the coverage for everything else: it
emulates each model's USB identity, framing, device-info record, screen format (classic 4-bit/8-bit greyscale
and 16-bit colour), OS extension and quirks, and every crate's test suite runs against every simulated model.

## Library (`nspire-link`)

- Blocking API; `Device<T: Transport>` implements `Calculator`. `nspire_link::usb` enumerates devices
  (`list()` with bus/address, family, serial when readable) and opens one as a `UsbTransport`.
- Every USB product ID of the Nspire family is recognised; framing chosen by `Family`.
- No `unsafe`, no panics on device input: every length and offset from the wire is checked. Timeouts on every
  read; a lost device surfaces as `TransportError::Disconnected` promptly, never as a hang.
- Screenshots decode to RGB8; `Screenshot::to_png` behind the default `png` feature.
- Transfers report `Progress`; large files stream in protocol-sized chunks.

## Daemon (`nspired`)

- Watches USB hotplug. On arrival: open, handshake, read info, mount, notify. On removal: unmount (lazy if
  busy), notify. Multiple calculators at once; mount directory named after the calculator, de-duplicated.
- When another program takes the calculator, it unmounts, tries again every few seconds and opens the calculator once
  it is free. Seen with a CX II-T CAS that a virtual machine held for 100 s by USB passthrough: no replug was needed.
- Mount location: must show in file managers' device lists (Thunar, Nautilus, Dolphin) without root. Pick the
  mechanism by testing (e.g. `x-gvfs-show`, mount path rules of GIO's unix-mount monitor) and document it.
- If a device is present but not accessible (no udev rule), say so in a notification and in `nspire devices`,
  with the exact fix.
- IPC: Unix socket `$XDG_RUNTIME_DIR/nspired/nspired.sock`, mode 0600 in a 0700 folder (one Flatpak grant,
  `--filesystem=xdg-run/nspired`, reaches it), refuses peers with another UID (`SO_PEERCRED`). Frame = 4-byte big-endian length + UTF-8 JSON object; a frame may declare
  `"payload": <n>` and is then followed by n raw bytes (file contents, OS images, PNGs).
  - Request: `{"id": 1, "op": "<op>", "device": "<id or name, optional>", ...args}`.
    Ops: `devices`, `info`, `list_dir {path}`, `stat {path}`, `read_file {path}`, `write_file {path}` + payload,
    `delete_file {path}`, `create_dir {path}`, `delete_dir {path}`, `rename {from,to}`, `copy_file {from,to}`,
    `screenshot`, `install_os` + payload, `watch` (stream of hotplug events).
  - Replies: `{"id": 1, "progress": {"done": n, "total": n}}` (zero or more), then exactly one
    `{"id": 1, "ok": <result>}` (with payload for `read_file`/`screenshot`) or
    `{"id": 1, "error": {"kind": "<nspire_link::Error variant>", "message": "..."}}`.
  - `nspired::Client` implements `nspire_link::Calculator` over this socket.
- Requests to one device are serialised; the FUSE layer and IPC clients share the same device handle. A request
  waits at most 3 s (`Config::queue_wait`) for the ones that came before it, first come, first served, then gets
  `Busy` naming the running one (see "Waits").
- Wine bridge (see `wine-bridge.md`): a loopback TCP listener on 127.0.0.1 guarded by a random token in a 0600
  file under `$XDG_RUNTIME_DIR` (Wine's Winsock has no AF_UNIX). It grants the TI software an exclusive raw lease
  on a device's bulk pipes (read/write/abort, zero-length packet on short-packet-terminate, arrival/removal
  events); the device's mount and IPC clients get `Busy` until the lease ends. `nspired wine-setup <prefix>`
  installs the shim, registry entries and `dosdevices` link into a prefix and can undo it.
- Started by the desktop session (XDG autostart file; systemd user unit for systemd distros). Logs to stderr.

## Filesystem (`nspire-fs`)

- `fuser`-based, works over `Arc<Mutex<dyn Calculator>>` so it runs on the simulator in tests.
- Interface used by the daemon (both sides code against it):
  `nspire_fs::mount(calc: SharedCalculator, mountpoint: &Path, opts: MountOptions) -> io::Result<Mount>` where
  `type SharedCalculator = Arc<Mutex<Box<dyn Calculator>>>` (defined in `nspire-fs`), `MountOptions { read_only,
fs_name, cache_ttl, show_in_file_managers }`, and `Mount` unmounts on drop or with `Mount::unmount(self)`
  (lazy unmount if busy). A calculator held by the Wine bridge answers `Busy`, surfaced as EBUSY.
- Dialog auto-dismissal (`Options::dismiss_dialogs` in `nspire-link`) costs ~0.5 s per transfer; the daemon decides
  whether the mounted device uses it (default on: a stray "Document Received" dialog on the handheld is worse).
- Directory listings cached briefly and invalidated by our own writes; attributes from listings.
- Writes buffer in memory per open handle and go to the calculator on `flush`/`release` (the protocol only has
  whole-file writes); only a `flush` from the process that opened the handle uploads, never one from a child
  closing an inherited copy at exec; `truncate`, `rename`, `mkdir`, `rmdir`, `unlink` map directly; errors map to errno
  (`NotFound`→ENOENT, `AlreadyExists`→EEXIST, `NotEmpty`→ENOTEMPTY, `InvalidPath`→EINVAL, `StorageFull`→ENOSPC,
  `Refused` and `NotAllowed`→EPERM, `Unsupported`→ENOTSUP, `Busy` and `CalculatorBusy`→EBUSY, a transport
  timeout→ETIMEDOUT, transport loss→EIO). `Busy` is the daemon or another program; `CalculatorBusy` is the
  handheld's own status `0E`.
- `statfs` from device info. Read-only operations never modify the calculator.

## CLI (`nspire`)

Compatible with the earlier tool (`info`, `ls`, `get`, `put`, `rm`, `mkdir`, `rmdir`, `mv`, `shot`) plus `cp`,
`tree`, `devices`, `backup` (whole calculator to a folder), `os-install` (with model/extension checks, a downgrade
refusal unless `--force` and a confirmation prompt unless `--yes`), `os-update` (the newest OS from TI's update
feed: licence acceptance, resumable verified download into `~/.cache/nspire/os`, then the `os-install` flow;
`--check` for scripts, `--os-file` offline; see `os-updates.md`), `--json` output for scripting, `--device` when several are connected,
progress bars on a TTY only, shell completions and man pages generated at run time from the clap definitions
(`nspire completions <shell>`, `nspire man [--dir DIR]`), so they cannot go stale. Its end-to-end tests drive the
binary's simulator backend, which only the cargo feature `sim` compiles in (off by default, so release builds
leave the simulator out): `cargo test -p nspire-cli --features sim`, or `--features nspire-cli/sim` on a
workspace run.

## Waits

TI's software waits long for a slow handheld (protocol.md §2.7), and so does `nspire-link`. These waits must
never hold up other work. What can wait how long:

| Wait                                                    | Longest                         | Ends early when                                    |
|---------------------------------------------------------|---------------------------------|----------------------------------------------------|
| A file-service reply (list, stat, put, copy, rename...) | 62 s                            | the caller's cancel check says stop (put: below)   |
| The first data of a GetFile                             | 152 s                           | the same                                           |
| Other replies (device info, screenshot, key)            | 10 s                            | the same                                           |
| Resends of a frame without an ACK (CX II)               | 60 s                            | the same                                           |
| Each reply during an OS installation                    | 62 s                            | never: a handheld that takes an image is never cut |
| A daemon request behind another one on the same device  | 3 s (`queue_wait`), then `Busy` |                                                    |

- A reply that does not come in time is waited for once. The session is not closed (its disconnect would wait on
  the silent handheld again); the next request resets the link, so no late reply is read as its own.
- `Calculator::set_cancel` takes a check that runs before each request, every 250 ms while one waits and after
  each chunk of a download, with how long the calculator has been silent. `true` stops the request with a
  `TransportError::Io` error. Between two chunks a download stops as TI's software stops one (protocol.md §12.5):
  the handheld confirms, its dialog is closed, and the link goes on as after a whole download. A stop in any other
  wait, or one that the handheld does not confirm within 2 s, resets the link before the next request. `Device`, the daemon's handle and `nspired::Client` honour it; OS installation
  ignores it, and so does the Esc that closes a transfer dialog after a successful transfer (about 3 s at most,
  or 2 s of silence): a stop there would leave the dialog open for the caller's next keys.
- An upload that has begun is finished, and a stop takes effect after it. Nobody has seen what a handheld keeps of a
  document that is cut off, or of the one it replaces (protocol.md §12.4). When the caller asks to stop and the calculator
  is silent for 2 s, the upload ends, and the error says to look at the document. `nspired::Client` waits in the same
  way. `Device::set_stop_uploads` stops between two chunks, as TI's software does. It is off, and `nspired` does not
  use it: a client that stops closes its connection, so the news of a lost document could not reach it.
- The daemon cancels a request whose client closed its connection (Ctrl+C in the CLI, a cancelled MCP call, a
  closed desktop window): it checks the socket at each of those polls. `nspired::Client` with a cancel check
  closes its connection when the check says stop; the next call reconnects. A download through the daemon also
  asks the check at each progress frame, so a cancelled download returns at once while its data flows. The
  daemon sees the closed connection at the next chunk and stops the download there.
- What never blocks on a device: `nspire devices` and every status call, `watch`, the manager's table, and
  requests to other calculators. The Wine bridge lease waits like a request (then TI's software gets "busy").
- The mount: a lookup, `getattr`, `opendir` or `statfs` waits at most 3 s for the calculator (2 s behind another
  mount request, 3 s behind another program through the daemon) and 10 s for its silence. Then it answers from
  the last listing, or fails alone with EBUSY or ETIMEDOUT, and for the next 30 s these requests answer from the
  last listing without asking. Reads and writes keep the long waits: they move the data. A close waits up to
  30 s while the calculator is busy; after that, or when its process is stopped, the release saves the file. A
  release is never stopped and tries again for up to 10 minutes while the calculator is busy. These waits are for
  `Busy` only: the handheld's own busy status (`0E`) fails the close at once, like storage full, and the release
  does not send it again. Changes that a
  release could not save, or that are still unsaved when the mount ends, go to the recovery folder. `nspired` names it
  by the calculator's ID, and by the port when there is none. The mount deletes a
  file there only after an upload of the same bytes to the same path succeeded, never by age, and never writes over one
  of an earlier mount. The mount answers the
  kernel's `FUSE_INTERRUPT` with ENOSYS, so the mount checks itself whether the waiting process has SIGINT,
  SIGTERM, SIGHUP, SIGQUIT or SIGKILL pending and then answers EINTR (otherwise not even SIGKILL ends it). It
  also answers EINTR once that process has ended: a read-ahead carries the pid of the reader that started it,
  and that reader waits for the page killably, so Ctrl+C ends it while its read would hold the calculator and
  the page for TI's 62 s. A stopped read leaves the folder's listing as it was, so another program's lookup does
  not wait for a silent calculator after it.
- The mount's four FUSE threads never wait for the calculator: each request that may wait runs on a thread of
  its own. Four slow reads or saves (a file manager reads the start of each file to guess its type) thus never
  hold up a listing, lookup, `getattr` or `statfs` that the cache answers.
- The mount's requests that wait for the calculator get it in the order they joined its line. A request joins
  when its own thread starts, so two requests that reach the mount within one thread start can swap places.
  The 30 s wait, and a save's waits, cover the line and the calculator together, and start again after each transfer
  of the mount. So a request that waited behind long transfers does not fail, and one behind a save that itself
  waits for a busy calculator does not wait longer than its own limit. Listings and `statfs` still give up 2 s
  after they arrive.
- FUSE gives the id of the thread that sent a request, and a thread that has ended counts as told to stop. A live
  process still never gets this EINTR. A thread that sends a lookup, read, write, close or any other request
  waits in the kernel until the mount answers, so it cannot end first. The kernel sends a release or a
  write-back with pid 0, and the mount never stops a release. Only a read-ahead can outlive its thread (a
  `readahead(2)` or `posix_fadvise` call, or a reader's read-ahead window). Then another thread that waits for
  the page still gets it: the kernel reads the page again for that thread, with its own id (test
  `a_read_ahead_whose_thread_ended_never_fails_a_live_reader`).
- The CLI says `still waiting for the calculator (Ctrl+C stops)` once a wait passes 5 s. Ctrl+C ends the
  program; `get` writes no local file before the whole document has arrived.

## Quality bar

- `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` all
  clean. Tests run against `nspire-sim`; hardware tests are `#[ignore]` and run with
  `NSPIRE_HW=1 cargo test -- --ignored` under the hardware lock.
- Extensive tests: unit tests for every codec (packets, checksums, RLE, device-info parsing) including fuzz/
  property tests on malformed input; full-stack tests of every `Calculator` operation for every simulated model;
  fault tests (unplug mid-transfer, timeouts, garbage, storage full, missing paths); end-to-end tests of the FUSE
  mount and the daemon (hotplug arrival/removal against the simulator) and the CLI; and a hardware suite run on
  the real CX II.
- GUI or desktop tests never use the user's screen: run them on a private `Xvfb` display.
- No `unwrap`/`expect` on device input or I/O outside tests. Errors carry the path or operation.
- Public items documented. README per `~/programming/REPO-STANDARD.md`.

## Hardware rules (development)

The real calculator (CX II-T CAS, OS 6.4.0.74) is plugged into the development PC. Only one process may use it:
wrap every hardware command in
`flock -o "$XDG_RUNTIME_DIR/nspire-hw.lock" <cmd>` (`-o`, or a daemon started inside keeps the lock).
Never send an OS image to it, never touch anything outside a test folder of the run (`/nspire-driver-test*`,
removed afterwards), never change its settings.
