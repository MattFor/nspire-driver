# Wine bridge: TI-Nspire CX CAS Student Software under Wine

Can the official Windows software, running under Wine, see a USB handheld that `nspired` owns on
Linux?

**Verdict: GO, built and proven on hardware.** You need one small native `winusb.dll` (9 functions), a
static fake device entry in the Wine prefix, and a loopback socket into `nspired`. You change no TI binary
and no Wine source. The bridge lives in `crates/nspire-wine` (section 4). On 2026-11-18 TI's own NavNet
stack, running under Wine, completed the NNSE handshake with the real CX II-T CAS through the shim and a
Linux forwarder, read its device information, listed its files, echoed 512- and 1024-byte frames, and
followed hotplug arrival and removal (section 5). The licensed GUI itself is not shown: a prefix copy
without licence data stops at sign-in before it loads the USB code.

Tested with Wine 11.22 and TI-Nspire CX CAS Student Software 6.3.0.119 (navnet build of Jul 11 2025).

## 1. How the app talks to a handheld

```
GUI process (Java)                         navnetcommproxy.jar  NavNetCommProxy
  -> navnet.jar com.ti.eps.navnet.NavNet (RMI client)
  -> RMI localhost:1099 (fallbacks 25003-25005)
appmux server process: jre\bin\java.exe -cp navnet.jar com.ti.eps.navnet.server.RemoteNavnetServer
  -> JNI: lib\navnet.dll        NavNet stack (TI_NN_*), loads every lib\connectors\*.dll via TI_CN_* API
  -> lib\connectors\nwb_nspire_connector.dll    CX / CX II over WinUSB (the one that matters)
       SETUPAPI  SetupDiGetClassDevsA({A532D1A2-13A7-4099-94BE-C74535E35EAF}, DIGCF_PRESENT|DIGCF_DEVICEINTERFACE)
                 SetupDiEnumDeviceInterfaces, SetupDiGetDeviceInterfaceDetailA, SetupDiDestroyDeviceInfoList
       KERNEL32  CreateFileA(<interface path>, GENERIC_READ|WRITE, SHARE_READ|WRITE, OPEN_EXISTING, FILE_FLAG_OVERLAPPED)
       WINUSB    WinUsb_Initialize, _QueryInterfaceSettings, _QueryPipe, _SetPipePolicy,
                 _ReadPipe, _WritePipe, _GetOverlappedResult, _AbortPipe, _Free
       USER32    RegisterDeviceNotificationA on a hidden window class "WinUSBNotifyClass",
                 title "WinUSBNotify" (WM_DEVICECHANGE arrival / removal)
```

Evidence: import tables (`x86_64-w64-mingw32-objdump -p`), JNI export names, the app's own logs
(`appmuxClient0.log` shows the client spawning the appmux server with
`-c 0 -d 3 -l <log> -r <jre\bin>`), and runtime traces (section 5).

- The USB side of NNSE lives inside `nwb_nspire_connector.dll`: its strings show a whole router
  ("WIN-NSC": AddressService, EchoService, TimeService, MsgRouter, Transmit with ACK and retransmit,
  `NS Hdr :: Mag=.. Src=.. Dst=.. CRC=.. Seq=..`). The USB layer underneath only moves raw bulk
  transfers. So a WinUSB-level bridge has to forward bytes and nothing more.
- The connector never checks VID/PID. It trusts whatever the interface-GUID enumeration returns.
  The GUID comes from `drivers/NspireCXII/x64/tinspirecxii.inf` (`DeviceInterfaceGUIDs`, binds
  `USB\VID_0451&PID_E022` to WinUSB). Device setup class: `{1FBBCFCD-B7E9-4F70-9B2A-9090E6C47911}`.
- The other connectors are for older hardware and do not matter here:
  `navnet-connectors-win_sc-embedded.dll` and `dcsled-navnet-connector.dll` use
  `DeviceIoControl` on TI kernel drivers (`drivers/legacy/*`: `tinwbusb.sys`, `tisled*.sys`).
  `bridgelink.dll` (imported by the nwb connector) is a named-pipe link to an external "bridge"
  process. Its "Unable to open link to bridge" message is harmless.
- `phoenix.dll` (the document engine) imports SETUPAPI too. It is loaded only in the GUI process,
  and the connectors run in the appmux server process, so it is not on the handheld path.

## 2. Why it shows "No handheld selected" under Wine

- Wine has no WinUSB function driver, so no device interface ever gets registered under TI's GUID.
  `wineusb.sys` (a libusb bus driver) does enumerate the handheld. The real prefix's registry has
  `Enum\USB\VID_0451&PID_E022\1&...` with `ClassGUID {00000000-...}`, no driver and no interface.
  The connector's `SetupDiGetClassDevsA` therefore returns an empty set.
  Trace: `SetupDiGetClassDevsExW {a532d1a2-...} ... 0x00000012` -> `SetupDiEnumDeviceInterfaces index 0` -> none.
- Even if it found a device, Wine's `winusb.dll` is a stub. Upstream `dlls/winusb/main.c`
  implements only `WinUsb_Free` (a 2022 stub, MR !827), and every other name in `winusb.spec` is
  `@ stub`, which raises an exception when called. The local 11.22 build exports the same 22 stub
  names. No WinUSB work is open upstream: an MR search for "winusb" finds only the 2022 stub MRs.
- Winsock has no AF_UNIX. AF_UNIX MRs !2786 and !7650 are still open and !8863 was closed without
  merging. `server/sock.c` only uses `socketpair` internally. So the DLL reaches the daemon over TCP
  127.0.0.1.

## 3. Options, smallest first

| Option                                     | What                                                                                                                                                                            | Verdict                                                                                                                                                                                                                                                    |
|--------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| **(a) native `winusb.dll` + fake devnode** | 9 WinUsb_* functions forwarding bulk I/O to `nspired`. Discovery comes from registry entries plus a `dosdevices` link.                                                          | **Chosen.** Proven by the PoC. About 350 lines of C (or the Rust equivalent).                                                                                                                                                                              |
| (b) replace `nwb_nspire_connector.dll`     | Implement the undocumented `TI_CN_*` ABI (Init, EnumerateStreams, Read, Write, Reset, Shutdown, logParams, plus a stream-change callback) and hand NavNet streams to `nspired`. | Larger. The ABI has to be reverse-engineered from `navnet.dll`, and the replacement file sits in TI's signed app dir. Its one advantage: `nspired` keeps the NNSE session, so it can share the handheld with its own clients. Keep this as a later option. |
| (c) Wine-side driver                       | A winusb.sys-like function driver on `wineusb.sys` PDOs, plus a real `winusb.dll` in Wine.                                                                                      | Largest. It also needs Wine (libusb in winedevice) to own the device, which conflicts with `nspired` owning it.                                                                                                                                            |

## 4. Design (option a)

### 4.1 Prefix setup (one-time, static)

1. Fake device node and device interface (registry). The interface stays `Linked=1` permanently;
   whether a handheld is present is decided when the device is opened (4.3).

   ```reg
   [HKEY_LOCAL_MACHINE\System\CurrentControlSet\Enum\USB\VID_0451&PID_E022\NSPIRED0]
   "ClassGUID"="{1FBBCFCD-B7E9-4F70-9B2A-9090E6C47911}"

   [HKEY_LOCAL_MACHINE\System\CurrentControlSet\Control\DeviceClasses\{A532D1A2-13A7-4099-94BE-C74535E35EAF}\##?#USB#VID_0451&PID_E022#NSPIRED0#{A532D1A2-13A7-4099-94BE-C74535E35EAF}]
   "DeviceInstance"="USB\\VID_0451&PID_E022\\NSPIRED0"

   [HKEY_LOCAL_MACHINE\System\CurrentControlSet\Control\DeviceClasses\{A532D1A2-13A7-4099-94BE-C74535E35EAF}\##?#USB#VID_0451&PID_E022#NSPIRED0#{A532D1A2-13A7-4099-94BE-C74535E35EAF}\#\Control]
   "Linked"=dword:00000001
   ```

   Wine's `cfgmgr32` (`enum_class_device_interfaces`) lists `DeviceClasses\{guid}\*` entries with
   `#\Control\Linked != 0` as present. `setupapi` (`SETUPDI_EnumerateMatchingInterfaces`) then needs
   `Enum\<instance>` with a valid `ClassGUID` and no `Phantom` value. The interface path becomes
   `\\?\USB#VID_0451&PID_E022#NSPIRED0#{a532d1a2-...}`.

2. A path that `CreateFileA` can open. `\??\<name>` with no backslash in the name falls back to
   `$WINEPREFIX/dosdevices/<lowercased name>`. This is ntdll's `get_dos_device`, the same mechanism
   that maps `com1` to `/dev/ttyS0`.

   ```sh
   ln -s /dev/null "$WINEPREFIX/dosdevices/usb#vid_0451&pid_e022#nspired0#{a532d1a2-13a7-4099-94be-c74535e35eaf}"
   ```

   The connector only passes the resulting handle to `WinUsb_Initialize`, and the shim ignores it.

3. Put the shim at `<app>\jre\bin\winusb.dll`, the directory of the appmux server's `java.exe`, and
   scope the override to that exe so nothing else in the prefix changes:

   ```reg
   [HKEY_CURRENT_USER\Software\Wine\AppDefaults\java.exe\DllOverrides]
   "winusb"="native,builtin"
   ```

   This leaves `system32` untouched. A TI update that replaces `jre\` removes the shim, so the setup
   step must be idempotent and the launcher should re-check it.

`nspire_wine::setup` does all three steps for `nspired wine-setup <prefix>`; `--undo` reverts them.

- **Install** refuses a directory without `system.reg` and `drive_c`, and a prefix with no
  `Program Files*\TI Education\*` product that has both `jre\bin\java.exe` and
  `lib\connectors\nwb_nspire_connector.dll`. It copies the shim to `jre\bin\winusb.dll` of every such
  product (as a new inode, so a running TI process keeps its mapping), links the `dosdevices` path to
  `/dev/null`, and imports the `.reg` above with `wine reg import` (`WINEDEBUG=-all`, Mono/Gecko
  disabled), through a temporary file in the prefix's own `C:\windows\temp`.
- **Idempotent.** An identical DLL and a correct link are left alone; the registry import rewrites the same
  values. Run it again after a TI update (which replaces `jre\`).
- **Never touches what is not ours.** A `winusb.dll` (any case) without the shim's marker string, or a
  non-symlink at the `dosdevices` path, stops the install with an error; undo leaves such a DLL and warns.
- **Checks TI's side.** It warns if the connector no longer contains the `WinUSBNotifyClass` string, TI's
  interface GUID, or one of the nine WinUSB import names.
- **Undo** removes the DLLs, the link, `NSPIRED0`, its interface key and the `winusb` value, then deletes
  the parent keys the install may have created (`Enum\USB\VID_0451&PID_E022`, `DeviceClasses\{A532...}`,
  `AppDefaults\java.exe\DllOverrides`, `AppDefaults\java.exe`) if, and only if, they are empty. Wine's
  `reg query` prints a key's own path only when it has values, and for a key with only subkeys it prints
  just their paths; the emptiness test accounts for that, because `reg delete /f` takes subkeys with it.
  (A first version miscounted and deleted `Enum\USB\VID_0451&PID_E022` with wineusb's device entry under
  it on a prefix copy; Wine re-created the entry, and the fixed check was verified on the copy.)
  `AppDefaults` itself stays: Wine creates it with every prefix.
- **`wineusb.sys` stays enabled.** It only `libusb_open()`s the handheld; it never claims the interface or
  selects a configuration (its `SELECT_CONFIGURATION` handler deliberately skips
  `libusb_set_configuration`). The hardware runs in section 5 had it running in the prefix copy, and the
  forwarder reset and claimed the handheld without conflict. Disabling it would change every other USB
  device in the prefix for nothing. The registry needs no `HardwareID` on the fake node; the PoC's
  extra value was not needed.

### 4.2 The shim: what each function must do

These are exactly the imports of `nwb_nspire_connector.dll`, with the call pattern seen at runtime. The
implementation is `crates/nspire-wine/src/shim.rs` (Windows types and exports) over `client.rs` (the
lease and its table of pending requests, platform-independent so it is tested on Linux).

| Function                                        | Semantics                                                                                                                                                                                                                                                                                                                                                                                                 |
|-------------------------------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `WinUsb_Initialize(file, &h)`                   | Ignore `file`. Read the token file, connect, send `HELLO`, wait at most 10 s. A refusal fails with the status mapped to Win32 (`ERROR_DEVICE_NOT_CONNECTED`, `ERROR_BUSY`, `ERROR_ACCESS_DENIED`); on success start one receive thread. The first call also starts the hotplug watcher (4.3).                                                                                                             |
| `WinUsb_QueryInterfaceSettings(h, alt, &desc)`  | The interface descriptor from the `HELLO` reply (class ff/02/00, 2 endpoints). `alt != 0` returns `ERROR_NO_MORE_ITEMS`.                                                                                                                                                                                                                                                                                  |
| `WinUsb_QueryPipe(h, 0, i, &info)`              | `{attributes & 3, address, wMaxPacketSize, 0}` in descriptor order, from `HELLO`; out of range `ERROR_NO_MORE_ITEMS`.                                                                                                                                                                                                                                                                                     |
| `WinUsb_SetPipePolicy`                          | Accept policy types 1-7 and 9 on an endpoint; type 8 (`MAXIMUM_TRANSFER_SIZE`) and invalid inputs fail with `ERROR_INVALID_PARAMETER`. Up to 4 value bytes are forwarded as `POLICY`; the daemon applies `PIPE_TRANSFER_TIMEOUT`, and the transport terminates packet-multiple OUT transfers even if `SHORT_PACKET_TERMINATE` is false. The only call observed is `(0x01, SHORT_PACKET_TERMINATE, TRUE)`. |
| `WinUsb_ReadPipe(h, 0x81, buf, 4096, NULL, ov)` | IN endpoint only. Overlapped: `Internal = STATUS_PENDING`, reset the event, send `READ`, return `FALSE`/`ERROR_IO_PENDING`, always (an immediate success makes the connector log "surprise!"). With `ov == NULL` it blocks and returns the length.                                                                                                                                                        |
| `WinUsb_WritePipe(h, 0x01, buf, n, NULL, ov)`   | OUT endpoint only; the data is copied into the `WRITE` message before the call returns. Otherwise as ReadPipe.                                                                                                                                                                                                                                                                                            |
| `WinUsb_GetOverlappedResult(h, ov, &n, wait)`   | Pending and `!wait`: `ERROR_IO_INCOMPLETE`. Pending and `wait`: wait on `ov->hEvent` (low bit masked; polls `Internal` if there is no event). Then `n = InternalHigh`; an error status sets the Win32 code: CANCELLED -> 995, DEVICE_NOT_CONNECTED -> 1167, IO_TIMEOUT -> 121.                                                                                                                            |
| `WinUsb_AbortPipe(h, pipe)`                     | Every pending request on that pipe completes with `STATUS_CANCELLED` before the call returns; then `ABORT` goes to the daemon. Late replies are dropped by tag.                                                                                                                                                                                                                                           |
| `WinUsb_Free(h)`                                | Close the socket, join the receive thread; anything still pending completes with `STATUS_CANCELLED`.                                                                                                                                                                                                                                                                                                      |

On completion the receive thread copies read data into the caller's buffer, writes `InternalHigh`, then
`Internal` (after a release fence, for callers that poll it), and sets the event (read before `Internal`
changes, since the caller may reuse the OVERLAPPED once it is complete). Completions run under the lease's
lock, so none can happen after `AbortPipe` or `Free` returned. If the socket drops, every pending request
completes with `STATUS_DEVICE_NOT_CONNECTED` (1167). Sending has its own lock, so a blocked `send` never
stalls completions.

Set `NSPIRED_WINE_LOG` to a file (a Unix path starting with `/`, or a Windows path) and the shim logs every
call, completion (with the first 32 data bytes) and hotplug step there.

### 4.3 Hotplug

At load, the connector scans once; after that it reacts to `WM_DEVICECHANGE`. Plug-and-play events in Wine
never reach the fake device, so the shim sends them itself, from a watcher thread with its own `WATCH`
connection to the daemon (reconnecting every 2 s while the daemon is absent).

- **Start.** The watcher starts on the first `WinUsb_Initialize`, not from `DllMain`: the devnode is static,
  so the connector's initial scan always opens it, and nothing runs under the loader lock.
- **Handheld attached** (the daemon's current state on connect, or a change): wait until no
  `WinUsb_Initialize` is running; if no handle is open, find the window `WinUSBNotifyClass` / `WinUSBNotify` of the
  own process (retrying up to 30 s; another TI program in the prefix has its own) and send it
  `WM_DEVICECHANGE` (`SendMessageTimeoutA`) with `DBT_DEVICEARRIVAL` and a `DEV_BROADCAST_DEVICEINTERFACE_A` of TI's
  GUID and the interface path. Never while a handle is open: the connector does not de-duplicate and would open the
  device twice (seen in the PoC); the daemon would refuse it anyway.
- **Handheld gone** (unplug, or the daemon restarts): the daemon closes the lease, pending I/O fails with
  1167, and the shim sends `DBT_DEVICEREMOVECOMPLETE` from a short-lived thread; the connector then calls
  `AbortPipe` twice and `Free`. Not from the receive thread: the connector's handler calls `Free`, which
  joins it. Not `PostMessage`: Wine refuses to post `WM_DEVICECHANGE` with a pointer.
- If no handheld or no daemon is there at startup, the initial open fails cleanly and a later
  `ATTACHED` opens it.

### 4.4 Shim <-> daemon protocol (version 2)

Implemented in `nspire_wine::proto` (both platforms). Every message is a 12-byte little-endian header and
`len` payload bytes (at most 64 KiB; more, or an unknown op, is a protocol error that closes the connection):

```
u8 op | u8 ep | u16 tag | i32 status | u32 len
```

| op                         | Direction                           | Payload                                          | Answer                                                                                             |
|----------------------------|-------------------------------------|--------------------------------------------------|----------------------------------------------------------------------------------------------------|
| 1 `HELLO`                  | shim -> daemon, first lease message | u16 version (2), then a 32-byte random nonce     | After authentication: `HELLO` with the interface descriptor, or an error status and close.         |
| 2 `WRITE`                  | shim -> daemon                      | one bulk OUT transfer's bytes on `ep`            | Same tag, status = bytes written or error.                                                         |
| 3 `READ`                   | shim -> daemon                      | u32 maximum length                               | Same tag, status = bytes read, payload = one bulk IN transfer's bytes, or an error and no payload. |
| 4 `ABORT`                  | shim -> daemon                      | none                                             | No reply of its own; pending requests on `ep` are answered with `CANCELLED`.                       |
| 5 `POLICY`                 | shim -> daemon                      | u32 policy type, u32 value                       | None.                                                                                              |
| 6 `ATTACHED`, 7 `DETACHED` | daemon -> watcher                   | none                                             | None.                                                                                              |
| 8 `WATCH`                  | shim -> daemon, first event message | u16 version (2), then a 32-byte random nonce     | After authentication: current state and each change, or an error status and close.                 |
| 9 `CHALLENGE`              | daemon -> shim                      | daemon nonce, then its 32-byte HMAC-SHA256 proof | Followed by `AUTH`.                                                                                |
| 10 `AUTH`                  | shim -> daemon                      | 32-byte HMAC-SHA256 proof                        | On success, `HELLO` returns the interface or `WATCH` returns current state.                        |

- Version 2 proves both peers know the token with HMAC-SHA256 over the operation and both nonces. The token is
  never sent on the connection; version 1 sent it in `HELLO` and `WATCH` and is rejected.
- `tag` is chosen by the shim per request (never 0, unique among its pending requests, incrementing so an
  aborted request's late reply is never mistaken for a new one); 0 for the other messages.
- `status` is 0 in requests. In answers, >= 0 is a byte count and < 0 an NTSTATUS:

| NTSTATUS                          | Meaning                                              | Win32 (`GetLastError`) |
|-----------------------------------|------------------------------------------------------|------------------------|
| `0xC000009D` DEVICE_NOT_CONNECTED | no handheld, or it was unplugged                     | 1167                   |
| `0x80000011` DEVICE_BUSY          | another bridge client holds the handheld             | 170                    |
| `0xC0000022` ACCESS_DENIED        | wrong token                                          | 5                      |
| `0xC0000059` REVISION_MISMATCH    | other protocol version                               | 1306                   |
| `0xC0000120` CANCELLED            | aborted (`ABORT`, `WinUsb_AbortPipe`, `WinUsb_Free`) | 995                    |
| `0xC00000B5` IO_TIMEOUT           | the pipe's `PIPE_TRANSFER_TIMEOUT` expired           | 121                    |
| `0xC000000D` INVALID_PARAMETER    | wrong endpoint or direction, malformed request       | 87                     |
| `0xC0000001` UNSUCCESSFUL         | any other transfer failure (stall, I/O error)        | 31                     |

**Transport.** TCP on 127.0.0.1, port chosen by the daemon (Winsock has no AF_UNIX, section 2). The daemon
writes `<port> <token>\n` (token: 32 random bytes as lowercase hex) to `$XDG_RUNTIME_DIR/nspired/wine-bridge`,
mode 0600 in a 0700 directory, atomically, with a new token at every start. The daemon checks the version and
then verifies the shim's HMAC proof before granting a lease or adding a watcher. Native Linux clients keep
their AF_UNIX socket; the TCP listener exists only while the bridge is enabled.

**Reading the token file from inside Wine** (tested with Wine 11.22):

- Wine hands every `XDG_*` variable to Windows programs renamed to `WINE_HOST_XDG_*`, so the shim reads
  `WINE_HOST_XDG_RUNTIME_DIR` (then `XDG_RUNTIME_DIR` for other Wine builds). Other variables pass unchanged.
- It opens `\\?\unix\run\user\1000\nspired\wine-bridge`: ntdll maps the `\??\unix` namespace to the Unix
  path and needs no drive letter. The separators must be backslashes: after a `\\?\` prefix Windows treats
  `/` as part of the name, so `std::fs` saw no parent directory. `Z:\run\user\...` is the fallback.

### 4.5 What `nspired` must provide

`nspire_wine::server` (feature `server`, default, Unix) has the pieces, generic over `nspire_link::Transport`:
`TokenFile::create`, `handshake` (reads `HELLO`/`WATCH`, checks token and version, answers errors itself),
`grant` / `refuse`, `run_lease` (serves one lease until the client leaves or the transport reports the
device gone, then closes the connection), and `Watchers` (current state plus change broadcast). The daemon
keeps device ownership:

- **A raw lease.** While a bridge client is open, the daemon hands the bulk pipes over raw: it ends its own
  NNSE session first, and does not touch the device until the lease ends. TI's connector runs the full NNSE
  stack itself (address assignment, ACKs, sequence numbers), so the two cannot share. The TI app holds the
  device for as long as it runs. Refuse a second client with `DEVICE_BUSY`, a missing handheld with
  `DEVICE_NOT_CONNECTED`.
- **Reset, then grant.** The forwarder opens with `UsbTransport::open` (configuration 1, port reset, claim
  interface 0) before `grant`; `UsbTransport` initially queues two 4096-byte IN transfers, and the handheld's
  ADDR request waits for TI's first `ReadPipe` to retrieve it.
  TI answers it, sends its "Force Release" (NNSE ADDR `01`), the handheld asks again, and the handshake
  completes in about 0.25 s. A lease without the reset (relying on Force Release alone) was not tried.
- **Reset, then reconnect.** When the lease ends the daemon resets the device and reconnects its own link.
  `UsbTransport` waits for its cancelled IN transfers before closing, since nusb releases interface 0 only
  when they are reaped, and the daemon retries a reset that still finds interface 0 busy for up to 1.5 s
  before it treats the calculator as gone (the same at lease start).
- **Bytes pass through.** `READ` = one bulk IN transfer; its data goes to TI unchanged, including the
  handheld's `00` pad after IN frames that are a multiple of 64 bytes (TI's connector expects it; seen:
  513- and 1025-byte transfers). `WRITE` = one bulk OUT transfer. `SHORT_PACKET_TERMINATE` is the one
  USB-level behaviour WinUSB adds, and `nspire_link::Transport::write` already terminates any OUT transfer
  that is a multiple of the packet size with a zero-length packet, even when the policy is false.
  In practice TI never needs it: its connector itself pads OUT frames of 512 and 1024 bytes to 513 and 1025.
  `PIPE_TRANSFER_TIMEOUT` is applied per request. An unset or zero timeout leaves reads unbounded and gives
  writes the daemon's 5 s default.
- **Key pace.** An OUT transfer that carries a key press (service 0x4042, `nspire_link::is_key_transfer`) goes
  out at least 250 ms (`KEY_PAUSE`) after the previous one, through `Transport::sleep`; the bytes stay
  unchanged. TI's software waits 250 ms after each key itself, so its keys are never delayed. Any other
  holder of the token file cannot burst keys, which restarted a CX II-T (protocol.md §11).
- **Read scheduling.** `run_lease` calls `Transport::read` only while TI has a `ReadPipe` queued, polling it
  every 5 ms so other requests can be handled. Without a TI read, the two USB IN transfers queued at open can
  complete but are not reaped or replenished by the bridge until a later read.
- **Other WinUSB policies.** `AUTO_CLEAR_STALL`, `IGNORE_SHORT_PACKETS`, `ALLOW_PARTIAL_READS`, `AUTO_FLUSH`,
  `RAW_IO` and `RESET_PIPE_ON_RESUME` are accepted by the shim but have no daemon behavior. `AUTO_SUSPEND` and
  `SUSPEND_DELAY` are power policies; `SetPowerPolicy`, control transfers, `ResetPipe` and `FlushPipe` are not
  exported by the shim. `AbortPipe` cancels queued bridge reads and sends `ABORT`; it does not cancel a USB
  transfer already in progress.
- **Configuration.** Report what Windows WinUSB would: interface 0 of configuration 1, from the real
  descriptors (the forwarder reads them with `nusb`).
- On unplug: the lease ends with `LeaseEnd::DeviceLost`; set `Watchers` to detached. On plug-in: attached.

`run_lease` polls the transport every 5 ms while a `READ` is pending, because `Transport::read` cannot be
interrupted by a new request; each OUT frame waits at most that long.

#### Transfer trace

Set `RUST_LOG=nspire_wine=trace` before starting `nspired`; it writes timestamped lease, pipe request and
completion records to stderr, with the first 32 transfer bytes, timeout results, aborts, policies and the reset
brackets around lease start and end. Set `NSPIRED_WINE_LOG` in the TI/Wine process to a file path to also log
each shim WinUSB call and completion. The daemon trace records calls at the `Transport` boundary: it cannot see
USB IN completions retained inside `UsbTransport` while TI has no `ReadPipe` pending.

The trace keeps only the first 32 bytes of each transfer. For a full capture, set `NSPIRED_WINE_CAPTURE` to a
file path before starting `nspired`. Each lease then appends every completed transfer, whole, one line each:
`t=+SECONDS OUT|IN LEN HEX`, with time counted from the lease start. The file is created with mode 0600: it holds
every document that passes. This records all frames TI's software and the handheld exchange, with no root and no
`usbmon` (`server::Capture`).

`examples/bridge-forwarder.rs` is the development stand-in for `nspired`: one handheld, leases and events
as above (`cargo run -p nspire-wine --example bridge-forwarder [token-file]`, `RUST_LOG=debug|trace`).

## 5. Results

### 5.1 Proof of concept (2026-11-17, mock daemon)

Everything below ran against a copy of the prefix, inside `unshare -rn` (no network; `lo` brought
up so RMI and the mock daemon work), with the prefix copy's `wineusb.sys` disabled, so the real
handheld was never touched.

- **Harness.** The licensed GUI cannot run in an offline copy (see Risks), so a small Java class
  drives `com.ti.eps.navnet.server.NavNet` directly with the app's own arguments, the same calls the
  appmux server makes (`init`, `registerNotifyCallback`, `nodeEnumInit/Next`, `shutdown`), on the
  bundled JRE (`jre\bin\java.exe -cp <probe>;lib\navnet.jar Probe "<args>"`). Passing `-c 3`
  instead of the app's `-c 0` turns on the connector log (`connector0.log`, "WIN-NSC" lines).
  NavNet calls return 1 on success (`nodeEnumNext` returned 2 for the one handheld).
- **Baseline**, before any change: all 3 connectors load, the nwb connector's `TI_CN_Init` runs,
  `SetupDiGetClassDevsA(TI GUID, 0x12)` finds nothing, "ZERO Nodes found".
- **With the fake devnode, the dosdevices link, the shim and a mock daemon**, the connector log and
  trace show:
  `Stream Event ADD <\\?\usb#vid_0451&pid_e022#nspired0#{a532d1a2-...}>` ->
  `CreateFileW ... creation 3 attributes 0x40000080` -> `get_dos_device -> .../dosdevices/usb#...` ->
  `WinUsb_Initialize` -> `QueryInterfaceSettings(0)` -> `QueryPipe(0)`, `QueryPipe(1)` ->
  `SetPipePolicy(0x01, 1, 1)` -> `ReadPipe(0x81, 4096, ov)` -> "Sending Force Release" ->
  `WritePipe(0x01, 13, ov)`. The mock received
  `WRITE ep=0x01 len=13 data=0001fe010000000d000000f001`.
  Shutdown: `AbortPipe(0x81)` (the read completes with error 995), `AbortPipe(0x01)`, `Free`.
- **Hotplug.** No handheld at startup -> open refused cleanly. `DBT_DEVICEARRIVAL` at +6 s -> opened.
  The mock "unplugs" -> the pending read fails with error 1167. `DBT_DEVICEREMOVECOMPLETE` ->
  `Stream Event REMOVE`, `AbortPipe` x2, `Free`.
- **Load path.** The shim loads from `jre\bin` with the `AppDefaults\java.exe` override
  (`Loaded ...\jre\bin\WINUSB.DLL ... native`).

### 5.2 Real handheld (2026-11-18)

A copy of the prefix with its licence data (`actdata`) deleted, **network on** (never a network namespace:
that once made the app wipe a copy's licence), `wineusb.sys` left enabled, private Xvfb, Wine audio drivers
disabled. Installed with `nspire_wine::setup`, then the Rust shim (release build of `crates/nspire-wine`),
`examples/bridge-forwarder` against the CX II-T CAS (OS 6.4.0.74), and the Java harness extended with
`getNodeInfo`, `connect` + `dirEnum*` on the file service and `connect` + `write`/`read` on the echo
service. Each run under the hardware lock, well under a minute.

- **Handshake.** Right after the forwarder's reset the handheld's ADDR request (77 bytes, `FF -> FF`)
  reached TI's first READ; TI sent Force Release (`0001fe01...f001`) and its ADDR reply, the handheld
  re-sent ADDR, then service 8 (TI replied `81 03` and ACKed) and TIME (TI's 29-byte reply): done
  0.25 s after the lease. navnet log: `TI_NN_NH_CreateNode: Added Node for addr=200.1`,
  `added node 200.1 <001:Nspire ...>`.
- **Device info.** `getNodeInfo = 1: name=TI-Nspire CX II CAS os=6.40.74 boot2=6.20.7
storage=92547072/96862208 hw=4`.
- **Listing.** `connect(0x4060) = 1` (max data 1440), `dirEnumInit(/) = 1`, 12 entries (folders such as
  `School`, `Games`, `MyLib`, files with sizes such as `Playground.tns (2085 bytes)`).
- **Frame-size edges.** Echo of 480, 992 and 100 bytes came back identical. TI wrote the 512- and
  1024-byte NNSE frames as 513 and 1025 bytes (its own pad byte), and the handheld's 513/1025-byte
  answers (with its `00` pad) went through the bridge unchanged.
- **Hotplug.** TI started with no daemon (open refused, watcher retrying). The forwarder started at +12 s:
  `ATTACHED` -> `DBT_DEVICEARRIVAL` -> open -> node present, `getNodeInfo = 1`. Forwarder killed at
  +27 s: lease dropped -> `DBT_DEVICEREMOVECOMPLETE` -> `AbortPipe` x2, `Free` -> node gone (notify event
  2). Forwarder back at +35 s: arrival again -> node present, `getNodeInfo = 1`. This is also the
  "daemon restarted while bridged" case.
- **Afterwards** the handheld was on its home screen without a dialog (screenshot over the CLI); nothing
  on it was changed.
- **GUI.** The real app in the same copy, network on, showed only "Please sign in to your account to
  continue" (no licence data); it does not start the appmux server, so the shim never loaded. Not signed
  in. "Connected Handhelds" with the GUI remains for the user's licensed install (test plan 5).

## 6. Risks

- **Not yet seen in the GUI.** Everything below the GUI is TI's own code and was exercised; the GUI's
  appmux server runs the same `navnet.jar` / `navnet.dll` path the harness uses, but that last step needs
  the licensed install.
- **The licence wipes itself if the machine fingerprint changes.** In the offline copy (a network
  namespace with no NIC), the app logged "Stored information invalid - 3", wanted edtech.ti.com,
  closed, and **deleted `actdata/`** from the copy (the sign-in is gone). The only thing that
  differed from the real install was the missing network interfaces, so they are probably part of
  the fingerprint. Never run the real prefix inside a network namespace. The bridge itself does not touch
  any of this.
- **TI internals the design relies on:** the class name `WinUSBNotifyClass`, the interface GUID,
  and the 9-function import set. A TI update could change them; `setup::install` warns if the connector
  no longer contains them.
- **Wine internals the design relies on:** the `DeviceClasses` / `Linked` / `Enum ClassGUID` layout that
  cfgmgr32 reads, the `dosdevices` fallback for `\??\` names, the `\??\unix` namespace,
  `WINE_HOST_XDG_*`, and the output format of `reg query` (for undo). All verified on 11.22.
- **Throughput is unmeasured.** Large transfers were not run (read-only rule: a GetFile leaves a dialog on
  the handheld). Expect the 5 ms read poll to add up to 5 ms per OUT frame on top of NNSE stop-and-wait.
- **One handheld for now.** For more, add `NSPIRED1..n` devnodes and links, and let `HELLO` name the
  instance so the daemon can route it (a protocol version 2).
- **No coexistence.** While the TI app runs, `nspired`'s own clients cannot use the handheld. If
  that matters, option (b) is the way out.
- **A stopped daemon blocks requests, not `WinUsb_Free`.** The daemon reads every lease request at once, so a request
  waits only while `nspired` is stopped or hung. Then `WinUsb_WritePipe` and `WinUsb_AbortPipe` can wait until
  `nspired` exits or another thread calls `WinUsb_Free`. Under Wine 11.23 neither `shutdown` from another thread nor
  `SO_SNDTIMEO` ends a blocked send, so `WinUsb_Free` cancels the socket's I/O with `CancelIoEx` after the shutdown.

## 7. Test plan

1. Unit (done, `cargo test -p nspire-wine`): `proto` round trips, malformed frames, token file and token
   checks; the lease state machine against scripted daemons (completion, abort with late replies dropped,
   abort per pipe, disconnect, Free, refusals, tag wrap-around); the server over `nspire-sim` (a full
   `nspire_link::Device` session through shim lease and server, unplug, pipe rules and
   `PIPE_TRANSFER_TIMEOUT`, handshake checks, watchers, token file mode); `setup` on fake prefixes with a
   fake `wine` (idempotency, upgrade, undo, case-insensitive DLL name, refusals, empty-key detection).
2. Under Wine (done): the exports with real events and OVERLAPPEDs against an in-process daemon, including
   the token file through `\\?\unix`. The tests write `$XDG_RUNTIME_DIR/nspired/wine-bridge`, so give them a
   scratch runtime folder, or they replace the token file of the running `nspired`. Use a scratch prefix too,
   never the one TI's software is installed in:

   ```sh
   mkdir -m 700 -p /tmp/wt/xdg /tmp/wt/prefix
   XDG_RUNTIME_DIR=/tmp/wt/xdg WINEPREFIX=/tmp/wt/prefix WINEDLLOVERRIDES='mscoree,mshtml=' \
     CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine cargo test -p nspire-wine --target x86_64-pc-windows-gnu
   ```
3. Harness with the real handheld (done, 5.2): handshake, `getNodeInfo`, `dirEnum`, echo at the frame-size
   edges, hotplug and daemon restart.
4. Still open: `putFile` / `getFile` on a test folder and a large file (throughput, retransmits), and unplugging
   the cable mid-transfer. The real `nspired` listener has been used with the handheld.
5. GUI, on the real install with network, done by the user: run setup, launch, open Content Explorer,
   confirm the handheld is listed and a document can be sent.

## 8. Size of the work

| Piece                                                                                      | State |
|--------------------------------------------------------------------------------------------|-------|
| Shim DLL (`crates/nspire-wine`, Rust, `x86_64-pc-windows-gnu`) with token file and watcher | done  |
| Bridge protocol (`proto`) and daemon-side building blocks (`server`)                       | done  |
| `wine-setup` logic (`setup`)                                                               | done  |
| `nspired` bridge listener: lease against its own device ownership, events from its hotplug | done  |
| Remaining hardware tests (test plan 4)                                                     | open  |
