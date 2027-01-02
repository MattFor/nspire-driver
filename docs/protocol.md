# TI-Nspire USB protocol

Wire specification of the link between a USB host (the computer) and a TI-Nspire handheld, precise enough to
write a host implementation and a device simulator from this file alone.

Every fact carries a marker:

| Marker         | Meaning                                                                                                                                                                                                                            |
|----------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| **[HW]**       | verified on hardware: TI-Nspire CX II-T CAS, USB `0451:e022`, OS 6.4.0.74, boot2 6.2.0.7, on 2026-11-17, USB configuration 1 (NNSE)                                                                                                |
| **[HW-c2]**    | verified on the same handheld in USB **configuration 2**, where it speaks the classic (pre-CX II) framing (§2.5). This is the classic protocol as implemented by OS 6.4; genuine classic hardware (PID `0xE012`) was not available |
| **[src: X]**   | taken from source X (§16); not re-checked on hardware                                                                                                                                                                              |
| **[inferred]** | our reading of the evidence; a hypothesis                                                                                                                                                                                          |
| **[TI]**       | read from TI's own link code by static analysis (TI-Nspire CX CAS Student Software 6.3.0.119 for Windows: `navnet.jar`, `navnet.dll`, `nwb_nspire_connector.dll`); not yet re-checked on hardware                                  |

Hex is written `0x1234` in prose and as space-separated bytes in dumps. Multi-byte integers on the wire are
**big-endian** unless a field says otherwise (the only little-endian data are screenshot pixels). The
handheld's device ID (serial) is replaced with zeros in every dump, and the affected checksums are recomputed.

## Contents

1. [Layering](#1-layering)
2. [USB layer](#2-usb-layer)
3. [NavNet packets (both families)](#3-navnet-packets-both-families)
4. [Classic transport](#4-classic-transport)
5. [CX II transport: NNSE](#5-cx-ii-transport-nnse)
6. [Services and messages](#6-services-and-messages)
7. [Status codes](#7-status-codes)
8. [Echo 0x4002](#8-echo-0x4002)
9. [Device information 0x4020](#9-device-information-0x4020)
10. [Screenshot 0x4024 (and 0x4021)](#10-screenshot-0x4024-and-0x4021)
11. [Key presses 0x4042](#11-key-presses-0x4042)
12. [File management 0x4060](#12-file-management-0x4060)
13. [OS installation 0x4080](#13-os-installation-0x4080)
14. [Differences and quirks](#14-differences-and-quirks)
15. [Worked examples (fixtures)](#15-worked-examples-fixtures)
16. [Sources](#16-sources)

## 1. Layering

```
 classic framing                          NNSE framing
 (PID 0xE012; CX II in USB config 2)      (PID 0xE022 in USB config 1)
 ┌──────────────────────────┐            ┌──────────────────────────┐
 │ service messages         │            │ service messages         │  §6-§13, identical
 ├──────────────────────────┤            ├──────────────────────────┤
 │ NavNet packet            │            │ NavNet packet            │  §3
 │ 16 B header, ≤254 B data │            │ 16 B header, ≤1440 B data│
 │ NavNet seq + ACK/NACK    │            │ seq 0, no NavNet ACKs    │
 ├──────────────────────────┤            ├──────────────────────────┤
 │                          │            │ NNSE frame, 12 B header  │  §5
 │                          │            │ own seq, ACK, retransmit │
 ├──────────────────────────┤            ├──────────────────────────┤
 │ USB bulk OUT 0x01/IN 0x81│            │ USB bulk OUT 0x01/IN 0x81│  §2
 └──────────────────────────┘            └──────────────────────────┘
```

- **NavNet** is TI's packet format for the handheld network (the TI-Navigator classroom system uses the same
  stack). A packet names a source and destination _address_ and _service ID_, like an IP address and a TCP
  port. [src: hackspire]
- **Classic framing**: one NavNet packet per USB bulk transfer; the NavNet layer does stop-and-wait
  acknowledgement. Used by every handheld before the CX II, and by the CX II in USB configuration 2.
  [src: hackspire, libnspire, tilibs] [HW-c2]
- **NNSE framing** ("NavNet SE"; TI's code prefix `TI_CN_`): each NavNet packet rides inside an NNSE frame of
  NNSE service 4. NNSE does acknowledgement, retransmission and the session handshake; NavNet ACKs are not
  used. Used by the CX II family in USB configuration 1. [src: libnspire cx2.cpp, Firebird] [HW]
- The service messages (device info, files, screenshot, ...) are the same bytes in both framings. Only the
  maximum NavNet data size differs (254 classic, 1440 NNSE). [HW] [HW-c2]

## 2. USB layer

### 2.1 Product IDs

Vendor ID `0x0451` (Texas Instruments) for all of them. [src: usb.ids, libnspire usb.h, tilibs]

| PID                | Device                                                                                        | Link protocol                                                      |
|--------------------|-----------------------------------------------------------------------------------------------|--------------------------------------------------------------------|
| `0xE012`           | every pre-CX II Nspire handheld (Clickpad, Touchpad, CX, CM, regional variants)               | classic (§4)                                                       |
| `0xE022`           | the CX II family                                                                              | NNSE (§5) in configuration 1, classic (§4) in configuration 2 [HW] |
| `0xE004`           | a Clickpad/Touchpad booted into the TI-84 Plus keypad emulator; impersonates a TI-89 Titanium | TI-84 DUSB, out of scope [src: hackspire]                          |
| `0xE011`           | "Nspire CAS+ prototype" (never sold)                                                          | unknown [src: usb.ids]                                             |
| `0xE013`           | TI-Navigator Network Bridge                                                                   | unknown [src: usb.ids]                                             |
| `0xE01C`           | TI-Nspire Lab Cradle / Datatracker Cradle                                                     | unknown [src: usb.ids]                                             |
| `0xE01E`           | TI-Nspire CX Navigator Access Point                                                           | unknown [src: usb.ids]                                             |
| `0xE01F`, `0xE020` | TI-Python adapter (firmware-install mode, normal mode); not an Nspire                         | not NavNet [src: usb.ids]                                          |

Other TI IDs a host must not mistake for an Nspire: `0xE001` SilverLink cable, `0xE003` TI-84 Plus, `0xE004`
TI-89 Titanium, `0xE008` TI-84 Plus Silver Edition and CE family. [src: usb.ids, tilibs ticables.h]

A host treats `0xE012` and `0xE022` as Nspire handhelds and chooses the framing from the PID (and, for
`0xE022`, the configuration it selects); the PID is the only family indicator available before a link
exists. Models within a family are told apart from device information (§9). [inferred]

### 2.2 Model table

"Product ID" is the model byte of the factory data; it is also the first two hex digits of the device ID
string that device info returns (§9.2). "HW type" is byte 64 of device-info record `01` (§9.2).

| Model                                                                    | Sold      | USB PID  | Framing      | Product ID      | HW type              | CAS      | LCD     | Screenshot pixels | OS image        | Evidence                                 |
|--------------------------------------------------------------------------|-----------|----------|--------------|-----------------|----------------------|----------|---------|-------------------|-----------------|------------------------------------------|
| TI-Nspire (Clickpad, from 2010 Touchpad keypad)                          | 2007-2011 | `0xE012` | classic      | `0x0E`          | `0x1E`               | no       | 320×240 | 4-bit grey        | `.tno`          | [src: hackspire, libnspire, TI KB 29430] |
| TI-Nspire CAS (Clickpad, later Touchpad)                                 | 2007-2011 | `0xE012` | classic      | `0x0C`          | `0x0E`               | yes      | 320×240 | 4-bit grey        | `.tnc`          | same                                     |
| TI-Nspire CX                                                             | 2011-2019 | `0xE012` | classic      | `0x10`          | `0x1F`               | no       | 320×240 | RGB565 LE         | `.tco`          | same                                     |
| TI-Nspire CX CAS                                                         | 2011-2019 | `0xE012` | classic      | `0x0F`          | `0x0F`               | yes      | 320×240 | RGB565 LE         | `.tcc`          | same                                     |
| TI-Nspire CX-C / CX CAS-C (China: CX hardware, Chinese default language) | 2012-     | `0xE012` | classic      | as CX / CX CAS  | as CX / CX CAS       | no / yes | 320×240 | RGB565 LE         | as CX / CX CAS  | [src: hackspire NAND layout] [inferred]  |
| TI-Nspire CM-C / CM-C CAS (China, reduced CX)                            | 2012-     | `0xE012` | classic      | `0x12` / `0x11` | `0x20` / `0x10` [TI] | no / yes | 320×240 | RGB565 LE         | `.tmo` / `.tmc` | [src: hackspire, Firebird]               |
| TI-Nspire CX II                                                          | 2019-     | `0xE022` | NNSE (cfg 1) | `0x1D`          | `0x1D` [TI]          | no       | 320×240 | RGB565 LE         | `.tco2`         | [src: hackspire, TI docs]                |
| TI-Nspire CX II CAS                                                      | 2019-     | `0xE022` | NNSE (cfg 1) | `0x1C`          | `0x1C` [TI]          | yes      | 320×240 | RGB565 LE         | `.tcc2`         | same                                     |
| TI-Nspire CX II-T (Europe, "exact arithmetic")                           | 2019-     | `0xE022` | NNSE (cfg 1) | `0x1E`          | `0x2E` [TI]          | no       | 320×240 | RGB565 LE         | `.tct2`         | same                                     |
| TI-Nspire CX II-T CAS (Europe)                                           | 2019-     | `0xE022` | NNSE (cfg 1) | `0x1C`          | `0x1C`               | yes      | 320×240 | RGB565 LE         | `.tcc2`         | [HW]                                     |
| TI-Nspire CX II-C CAS (China)                                            | 2019-     | `0xE022` | NNSE (cfg 1) | unknown         | unknown              | yes      | 320×240 | RGB565 LE         | `.tcc2`         | [src: TI docs]                           |
| TI-Nspire Lab Cradle / Datatracker Cradle                                | 2009-     | `0xE01C` | unknown      | `0x0D`          | –                    | –        | –       | –                 | –               | [src: usb.ids, hackspire]                |
| TI-Nspire CX Navigator Access Point                                      | 2011-     | `0xE01E` | unknown      | –               | –                    | –        | –       | –                 | –               | [src: usb.ids]                           |
| TI-Navigator Network Bridge                                              |           | `0xE013` | unknown      | –               | –                    | –        | –       | –                 | –               | [src: usb.ids]                           |

Notes:

- The CX II-T CAS reports product name "TI-Nspire CX II CAS", OS extension `.tcc2`, product ID and HW type
  `0x1C`: on the link it is indistinguishable from a CX II CAS. [HW]
- HW type: TI's device type table has `0x0D` data collection cradle, `0x0E` CAS, `0x1E` non-CAS, `0x0F` CX
  CAS, `0x1F` CX, `0x10` CM CAS, `0x20` CM, `0x1C` CX II CAS, `0x1D` CX II, `0x2E` CX II-T (TI's name
  "exact"). Student Software 6.3 accepts only the colour models and the cradle, not `0x0E`/`0x1E`. [TI] The
  CX II-T CAS reports `0x1C` [HW]: so `0x2E` is the non-CAS CX II-T. The driver decides from the product ID
  first and uses the HW type only when the product ID is unknown. Decide CAS from the product name (device
  info `02` contains "CAS"), colour from the LCD bits per pixel, CX II from the USB PID. [inferred]
- Every model stores documents as `.tns`; the handheld reports both extensions itself (device info `03`).
- The Touchpad keypad changed nothing on the link. [src: hackspire]
- The CX II's LCD panel is physically portrait; the screenshot service still delivers 320 pixels wide by 240
  high, row by row. [HW]

### 2.3 Descriptors

CX II-T CAS, complete [HW]:

```
Device:  12 01 00 02 00 00 00 40 51 04 22 e0 01 02 02 01 00 02
         bcdUSB 2.00, class 0, EP0 64 B, 0451:e022, bcdDevice 2.01, iManufacturer 2, iProduct 1,
         no serial string, 2 configurations; runs at high speed (480 Mbit/s)
Config 1: 09 02 23 00 01 01 00 80 fa         value 1, bus powered, 500 mA
          03 09 03                           OTG descriptor: SRP + HNP
          09 04 00 00 02 ff 02 00 00         interface 0, alt 0, 2 EPs, class FF/02/00
          07 05 81 02 00 02 00               EP 0x81 bulk IN, 512 B
          07 05 01 02 00 02 00               EP 0x01 bulk OUT, 512 B
Config 2: 09 02 23 00 01 02 00 c0 00         value 2, self powered, 0 mA
          (interface and endpoints identical to configuration 1)
String 1: "TI-Nspire(tm) CX II Handheld"     String 2: "Texas Instruments Incorporated"
          (string indices 3-7 stall; there is no serial-number string)
```

Classic (`0xE012`) [src: hackspire, tilibs]: `bcdDevice` 0x0100, product string "TI-Nspire(tm) Handheld",
bus powered, 100 mA, an OTG descriptor, one vendor-specific interface with one bulk IN and two bulk OUT
endpoints of 64 bytes (full speed). Some OS 1.x versions also list a bulk IN endpoint `0x83` that does not
work. Recovery mode may use other endpoint numbers. So: take interface 0 and its first bulk IN endpoint that
is not `0x83` and its first bulk OUT endpoint, from the descriptor, never hard-coded.

### 2.4 Opening the device

1. Open the device. No kernel driver binds to the interface on Linux, so nothing needs detaching. [HW]
2. `SET_CONFIGURATION(1)` (also on the CX II, for NNSE). [src: libnspire, tilibs, TI webconn] [HW]
3. USB port reset (`libusb_reset_device`). It makes the handheld drop the previous session; the classic
   family needs it to forget old client service IDs and sequence numbers, and the CX II restarts its NNSE
   handshake only after it (§5.6). The reset took 0.4 s to 5.4 s. [src: hackspire, libnspire] [HW]
4. Claim interface 0 and use its bulk endpoints (`0x01` OUT, `0x81` IN on every unit seen).
5. Start the handshake of the framing in use: §4.2 (classic) or §5.6 (NNSE).

TI's own WebUSB app does not reset; it selects configuration 1, claims interface 0 and logs "Sending Force
Release to device" when it opens one, i.e. it asks the CX II at the NNSE level to restart the handshake. The
bytes of that request are unknown. [src: TI webconn]

### 2.5 The CX II's two configurations

|                              | Configuration 1                                                                       | Configuration 2                                                           |
|------------------------------|---------------------------------------------------------------------------------------|---------------------------------------------------------------------------|
| Power                        | bus powered, 500 mA: the handheld charges (charging icon; device-info byte 33 = `01`) | self powered, 0 mA: no charging (byte 33 = `00`)                          |
| Interface                    | 0, vendor class FF/02, bulk `0x81`/`0x01`, 512 B                                      | identical                                                                 |
| Framing                      | **NNSE** (§5)                                                                         | **classic** NavNet (§4) with address request/assignment, seq and ACK/NACK |
| Big NavNet packets (> 254 B) | yes                                                                                   | also accepted and sent (a 300-byte echo came back as a big packet)        |
| Used by                      | libnspire, n-link, TI software                                                        | nothing known                                                             |

[HW] [HW-c2]

Configuration 2 is most likely meant for a link from another handheld acting as USB OTG host: older handhelds
speak only the classic protocol and cannot supply 500 mA. [inferred] A host should use configuration 1 on the
CX II; configuration 2 is useful to test classic-framing code against real hardware.

### 2.6 Bulk transfers and transfer boundaries

- One frame (NNSE) or packet (classic) per bulk transfer, in both directions. [HW] [HW-c2]
- **Device → host**: when a frame's length is a multiple of 64 the CX II appends **one byte `00`** instead of
  a zero-length packet (seen: 512 → 513, 1024 → 1025, 1472 → 1473 bytes). Use the NNSE `length` field and
  ignore the extra byte. Read with a buffer of at least 1473 bytes; TI reads 4096. [HW] [src: Firebird]
  [correction 2026-11-18, nspire core: the extra byte is usually `00` but not always: after 576-byte screenshot
  frames it was `97`, apparently a stale byte of the handheld's buffer. A host that checks for `00` leaves the
  byte in front of the next frame, misreads that frame's length and drops it (an ACK lost this way forces a
  retransmission). Drop the transfer's last byte after a frame whose length is a multiple of 64, whatever its
  value.] [HW]
- **Host → device**: a transfer whose length is a multiple of the endpoint's **512-byte** packet size must be
  terminated, either by a zero-length packet or by appending one padding byte (as the device does). Both work.
  Without it the CX II never sees the end of the frame: it sends no ACK, retransmissions of the same frame
  fail too, and the next frame is lost as well. Lengths 64, 128 and 1472 need nothing. NNSE frames of exactly
  512 or 1024 bytes occur for NavNet data of 480 or 992 bytes. [HW]
- Classic at full speed (64-byte packets): tilibs sends a zero-length packet after any transfer that is a
  multiple of 64 bytes and expects one after such reads. [src: tilibs link_usb1.cc] Classic packets are at most
  270 bytes, so at high speed (CX II config 2) no packet needs it.

### 2.7 Timeouts

| Where                                                             | Value                                                    | Source                   |
|-------------------------------------------------------------------|----------------------------------------------------------|--------------------------|
| CX II, ACK after a host frame                                     | 1-8 ms typical                                           | [HW]                     |
| CX II, response after a request                                   | 5-30 ms (device info, listing); ~110 ms for delete/rmdir | [HW]                     |
| CX II, its own retransmission interval when the host does not ACK | 1.23 s, repeated at least 10 times                       | [HW]                     |
| CX II, NNSE ADDR request repeat if the host's reply was ignored   | ~15 s                                                    | [HW]                     |
| Classic framing (config 2), address request repeat until assigned | ~5 s                                                     | [HW-c2]                  |
| libnspire classic, every bulk transfer                            | 10 s                                                     | [src: libnspire usb.c]   |
| libnspire CX II, first read of a frame / rest of a frame / writes | 60 s / 1 s / 1 s                                         | [src: libnspire cx2.cpp] |
| tilibs default; while waiting for the classic LOGIN request       | 1.5 s; 4 s                                               | [src: tilibs]            |
| TI, reply to any file-service request; OS image, each reply       | 62 s                                                     | [TI]                     |
| TI, first data of a GetFile                                       | 152 s                                                    | [TI]                     |
| TI, NNSE retransmission of an un-ACKed frame                      | every 1.2 s, for up to 60 s (50 tries)                   | [TI]                     |

Recommended, and what `nspire-link` does: TI's values. Wait 62 s for the reply to a file-service request,
152 s for the first data of a GetFile and 62 s for each reply during OS installation. Resend an un-ACKed NNSE
frame every 1.2 s, 50 times (60 s). TI's waits for other services and for classic NavNet ACKs were not read:
`nspire-link` waits 10 s for other replies and 5 s for a classic ACK. Treat `LIBUSB_ERROR_NO_DEVICE` as the
end of the session at once. When a reply does not come in time, `nspire-link` does not close the session: its
disconnect would wait on the silent handheld for another 60 s of resends. It resets the link (§2.4) before the
next request instead, and a late reply dies with the reset. A link that dies without leaving USB is then
reported after the reply wait (62 s, 152 s while a GetFile waits for its first data), or after 60 s of resends
when the request itself gets no ACK. A caller may stop a wait sooner (`Calculator::set_cancel`, checked every
250 ms); the link is then reset the same way. A download also stops between two chunks, without a reset (§12.5).
An upload that has begun is finished first (§12.4). An OS installation is never stopped. [inferred]

### 2.8 Sleep, unplug, reconnect

- When the handheld turns itself off (auto power-off after a few idle minutes) it disappears from USB
  entirely and returns only when switched on again: the CX II-T CAS was absent from the bus for over 30
  minutes. A new session then starts from enumeration. [HW]
- Re-opening without a USB reset: the CX II stays silent (no handshake within 20 s) and keeps its old
  session, so a second host process cannot attach without resetting. [HW] [addition 2026-11-18, nspire-sim,
  from the 2026-11-17 probe logs] In that state a stream frame with a sequence number below the previous
  process's was ignored, one far above it (`0x0300`) was NNSE-ACKed, but its NavNet request (device info `02`
  from a fresh client ID) was never answered within 3 s. [HW]
- Once, after one host process withheld ACKs for 12 s and the next sent frames with stale sequence numbers
  without a reset, the CX II detached from USB and re-attached about 2 s later (its clock kept running, so it
  did not reboot). A host must treat "device gone" as a normal event and restart at enumeration. [HW]
- Unplugging mid-transfer surfaces as `LIBUSB_ERROR_NO_DEVICE` (or `IO`/`PIPE`) from the pending transfer.
  PutFile stores a file only after its last chunk, so an interrupted upload leaves nothing. [inferred]

## 3. NavNet packets (both families)

### 3.1 Header

| Offset | Size | Field     | Notes                                                                            |
|--------|------|-----------|----------------------------------------------------------------------------------|
| 0      | 2    | magic     | `54 FD`                                                                          |
| 2      | 2    | src_addr  | §3.4                                                                             |
| 4      | 2    | src_sid   | source service ID, §3.5                                                          |
| 6      | 2    | dst_addr  |                                                                                  |
| 8      | 2    | dst_sid   |                                                                                  |
| 10     | 2    | data_sum  | checksum of the data part, §3.3                                                  |
| 12     | 1    | data_size | 0-254 = length of the data part; `0xFF` = big packet, §3.2                       |
| 13     | 1    | ack       | `0x0A` in classic ACK/NACK packets, `0x00` otherwise; TI's logger calls it "TTL" |
| 14     | 1    | seq       | classic: sequence number (§4.3); NNSE: `00` in both directions                   |
| 15     | 1    | hdr_sum   | (sum of bytes 0-14) & 0xFF                                                       |
| 16     | n    | data      |                                                                                  |

[src: hackspire, libnspire, tilibs; "TTL" from TI webconn] [HW] [HW-c2]

### 3.2 Big packets

With `data_size = 0xFF` the data part is a 4-byte big-endian length _L_ followed by _L_ bytes, 255 ≤ _L_ ≤ 1440:

```
54 FD SA SA SS SS DA DA DS DS DC DC FF AK SQ HS  L3 L2 L1 L0  data[L]
```

`data_sum` covers the 4 length bytes **and** the data. Data of 1-254 bytes always uses the plain form; data of
exactly 255 bytes already uses the big form. Largest packet: 16 + 4 + 1440 = 1460 bytes. Genuine classic
hardware is not known to accept big packets; never send one to PID `0xE012`. [src: libnspire, Firebird] [HW]

### 3.3 Checksums

**Header**: `hdr_sum = (byte[0] + ... + byte[14]) & 0xFF`.

**Data**: a CRC-like 16-bit value over the data part (big packets: length bytes + data), `0x0000` for an empty
data part. It matches none of the catalogued CRC-16 variants (XMODEM, KERMIT, CCITT-FALSE checked), so
implement exactly this:

```
c = 0
for each byte b:
    t = ((c << 12) ^ (c << 8)) & 0xFFFF
    c = ((b << 8) | (c >> 8)) ^ t ^ (t >> 5) ^ (t >> 12)
data_sum = c            # stored big-endian at offset 10
```

Test vectors [src: hackspire, checked against the pseudo-code]: empty → `0x0000`; `00 FF` → `0xFF00`;
`05 00 00` → `0x57AD`; `20 00 00 00 00 00 00 00 05 01 00` → `0xA095`; ASCII `123456789` → `0x507F`.
A one-byte data part `b` gives `b << 8`; two bytes `b0 b1` give `b1 b0`.

Worked example, `05 00 00`:

| Step  | b    | t                          | c                                            |
|-------|------|----------------------------|----------------------------------------------|
| start |      |                            | `0x0000`                                     |
| 1     | `05` | `0x0000`                   | `0x0500`                                     |
| 2     | `00` | `0x0000` (shifted out)     | `0x0005`                                     |
| 3     | `00` | `0x5000 ^ 0x0500 = 0x5500` | `0x0000 ^ 0x5500 ^ 0x02A8 ^ 0x0005 = 0x57AD` |

Complete packet (classic device-info request, client `0x8001`, seq 1) [HW-c2]:

```
54 FD 64 00 80 01 64 01 40 20 01 00 01 00 01 FE 01
magic  src   ssid  dst   dsid   crc   sz ak sq hs data
```

hdr_sum = 0x54+0xFD+0x64+0x00+0x80+0x01+0x64+0x01+0x40+0x20+0x01+0x00+0x01+0x00+0x01 = 0x2FE → `FE`.

A receiver drops packets with a wrong magic, header checksum or data checksum. A classic device may still ACK
a damaged packet: it acknowledges reception, not validity. [src: hackspire]

### 3.4 Addresses

| Address  | Meaning                                                                                       |
|----------|-----------------------------------------------------------------------------------------------|
| `0x6400` | the host (all known hosts use it)                                                             |
| `0x6401` | the handheld, once the host assigned it (§4.2)                                                |
| `0x0000` | unassigned; the classic address request uses it as source and destination                     |
| `0xC801` | source address of the handheld's unsolicited file-service notifications in NNSE mode (§12.10) |

TI's software prints addresses as `high.low` (`100.0`, `100.1`). [src: hackspire, tilibs; TI webconn] [HW]

### 3.5 Service IDs

IDs below `0x8000` are fixed services. Client (ephemeral) IDs are `0x8000` and up; the host allocates its own,
and the handheld allocates its own when it opens a session to a host service.

| ID       | Name                                                                             | Side                                              | Status                              |
|----------|----------------------------------------------------------------------------------|---------------------------------------------------|-------------------------------------|
| `0x00D3` | NACK ("no such service")                                                         | source of a classic NACK                          | §4.4 [HW-c2]                        |
| `0x00FE` | ACK of a packet whose seq is 0                                                   | classic                                           | §4.4                                |
| `0x00FF` | ACK                                                                              | classic                                           | §4.4 [HW-c2]                        |
| `0x4001` | null ("NULL")                                                                    | device                                            | not opened by Student Software [TI] |
| `0x4002` | echo                                                                             | device                                            | §8 [HW]                             |
| `0x4003` | address request / assignment                                                     | both                                              | §4.2 [HW] [HW-c2]                   |
| `0x4004` | "service tuning" ("TUNE")                                                        | device                                            | not opened by Student Software [TI] |
| `0x4020` | device information                                                               | device                                            | §9 [HW]                             |
| `0x4021` | screen capture (raw)                                                             | device                                            | no answer on the CX II [HW]         |
| `0x4022` | event                                                                            | device                                            | classroom only [TI]                 |
| `0x4023` | shutdown                                                                         | device                                            | not opened by Student Software [TI] |
| `0x4024` | screen capture, RLE                                                              | device                                            | §10 [HW]                            |
| `0x4041` | activity                                                                         | device                                            | classroom only [TI]                 |
| `0x4042` | key presses ("TE_MLPDEV")                                                        | device                                            | §11 [HW]                            |
| `0x4043` | RPC ("TE_RPC")                                                                   | device                                            | classroom only [TI]                 |
| `0x4050` | login                                                                            | **host** service the classic handheld connects to | §4.6                                |
| `0x4051` | messages: TI connects, writes one message, disconnects (`TI_NN_SyncForce`)       | device                                            | payload unknown [TI]                |
| `0x4054` | hub connection                                                                   | device                                            | not opened by Student Software [TI] |
| `0x4060` | file management ("sync"); the handheld also connects to a host `0x4060` (§12.10) | both                                              | §12 [HW]                            |
| `0x4070` | TI-Robot (`robotService.c`)                                                      | device                                            | not needed by a host                |
| `0x4080` | OS installation                                                                  | device                                            | §13                                 |
| `0x4090` | manage handheld ("MHH"): teacher-side commands, Press-to-Test control among them | device                                            | a host must never open it           |
| `0x40DE` | service disconnect                                                               | both                                              | §4.5 [HW] [HW-c2]                   |
| `0x5000` | extended echo                                                                    | device                                            | not opened by Student Software [TI] |

[src: hackspire, tilibs nsp_vpkt.h / nsp_cmd.h; TI webconn names TE_MLPDEV, TE_RPC, PRESENTATION, ACTIVITY,
HUB_CONNECTION, SHUTDOWN, EXTECHO, LOGIN, SYNC, INSTALLOS]

The service names are TI's constants in `navnet.jar`. Student Software 6.3 itself opens only 0x4020, 0x4024,
0x4042, 0x4051, 0x4060 and 0x4080 on a handheld. The host 0x4060 for transfers the handheld starts (§12.12) is in
its libraries, but only a test program and classroom sessions start it. [TI]

### 3.6 Messages longer than one packet

A _message_ is one request or response (§6). Its first data byte is the service's command byte. A message too
long for one packet is split, and **every packet repeats the command byte**, followed by the next chunk:

- chunk = maximum data − 1: **253** bytes classic, **1439** bytes NNSE; the last packet is shorter;
- the receiver concatenates `data[1..]`; the total length is always announced beforehand (file size,
  screenshot size, OS size); tilibs additionally treats a short packet as the last one.

[src: hackspire, tilibs, libnspire] [HW] [HW-c2]

## 4. Classic transport

Classic framing is spoken by PID `0xE012` handhelds and by the CX II in USB configuration 2. Everything here
marked [HW-c2] was observed on the CX II in configuration 2; the per-OS behaviour of genuine classic handhelds
(§4.8) comes from the sources only.

### 4.1 USB framing

One NavNet packet per bulk transfer, 16 + n bytes (≤ 270, or ≤ 1460 with big packets on the CX II). Read
with a buffer of at least 1473 bytes so that a mistaken big packet cannot overflow. ZLP rule: §2.6.

### 4.2 Connection setup

1. Open, `SET_CONFIGURATION` (1 on `0xE012`, 2 to get classic framing on a CX II), USB port reset, claim
   interface 0 (§2.4).
2. The handheld sends an **address request**, seq 1, ~0.5 s after the reset and again every ~5 s until it is
   assigned [HW-c2]:

   ```
   54 FD 00 00 40 03 00 00 40 03 EC 0F 02 00 01 D5 0F EC
   0000:4003 -> 0000:4003, data_size 2, ack 00, seq 01, data 0F EC
   ```

   The data was `0F EC` in all 5 sessions; its meaning is unknown and hosts ignore it (libnspire does not read
   it, tilibs checks only the service IDs). [HW-c2] [src: libnspire, tilibs]

3. The host answers with the **address assignment**, which the handheld does **not** ACK and does not answer:

   ```
   54 FD 64 00 40 03 64 01 40 03 13 43 04 00 01 FB 64 01 FF 00
   6400:4003 -> 6401:4003, seq 01, data 64 01 FF 00
   ```

   Data = the handheld's new address (`64 01`) + `FF 00` ("accepted"). tilibs' test suite has the same 20
   bytes as its "good address request" vector. [HW-c2] [src: hackspire, tilibs tests]

4. Both sides now number their packets from 1 (§4.3).
5. Classic OS ≥ 1.2 then opens a LOGIN session to the host (§4.6). The CX II in configuration 2 sent no LOGIN
   in 5 s of waiting. [src: tilibs, hackspire] [HW-c2]

tilibs then checks readiness by echoing `ready\0` through `0x4002` (§8); not required.

### 4.3 Sequence numbers

- Each side numbers its non-ACK packets 1, 2, ..., 255, 1, 2, ...: **0 is skipped** at the wrap. Observed:
  the device's numbers ran 1 ... 255, 1 ... 12 over 267 packets. [HW-c2]
- One counter per side, shared by all services, starting at 1 after the address assignment. [HW-c2]
- The host's counter advances when its packet has been ACKed; the device's numbers are echoed back in the
  host's ACKs. [HW-c2] tilibs also advances it after a NACK. [src: tilibs]
- An ACK or NACK carries the seq of the packet it answers and does not advance anything.
- libnspire found that a classic handheld ignores host packets with seq 0 (commit 68825f0); hackspire says a
  counter that does not restart at 1 after the assignment makes transfers fail. [src]

### 4.4 ACK and NACK

Every non-ACK packet is answered by exactly one ACK or NACK, except the address request and the address
assignment.

| Field               | ACK                                                                                                       | NACK                          |
|---------------------|-----------------------------------------------------------------------------------------------------------|-------------------------------|
| src_addr / dst_addr | own / peer                                                                                                | own / peer                    |
| src_sid             | `0x00FF`; `0x00FE` if the acknowledged seq is 0                                                           | `0x00D3`                      |
| dst_sid             | src_sid of the acknowledged packet; **for a disconnect packet: the client ID carried in its data** (§4.5) | src_sid of the refused packet |
| data_size           | 2                                                                                                         | 2                             |
| ack                 | `0x0A`                                                                                                    | `0x0A`                        |
| seq                 | seq of the acknowledged packet                                                                            | seq of the refused packet     |
| data                | dst_sid of the acknowledged packet (the local service that received it)                                   | the refused dst_sid           |

Examples [HW-c2]:

```
6401:00FF -> 6400:8001  ack 0A seq 01  data 40 20     device ACKs the host's request to 0x4020
6400:00FF -> 6401:4020  ack 0A seq 01  data 80 01     host ACKs the device's response
6401:00D3 -> 6400:8004  ack 0A seq 16  data 49 99     device NACKs a request to the unknown service 0x4999
```

- An ACK confirms reception only; the outcome follows in a response message.
- Stop-and-wait: send the next packet only after the previous one was ACKed. Every packet of a split message
  is ACKed individually (screenshot data: device sends packet, host ACKs, device sends next). [HW-c2]
- The device ACKed within 1-2 ms. [HW-c2] TI's NavNet stack resends a classic packet after a NACK and after a
  missing ACK; its counts and timers were not extracted. [TI] libnspire and tilibs never retransmit. A host
  that does not retransmit treats a missing ACK as a broken link and resets. [inferred]
- While waiting for an ACK or a response the host can receive unrelated packets (LOGIN, notifications,
  disconnects, §4.6). It answers them and keeps waiting.

### 4.5 Service sessions and disconnect

- There is no connect packet. The host picks a client ID and sends to the device service.
- Use a **fresh client ID per device service session** and never reuse a disconnected one until the next USB
  reset: the handheld ignores packets from disconnected client IDs. Computer Link uses `0x8001`, `0x8002`, ...;
  libnspire starts at `0x8000`. [src: hackspire, libnspire]
- To end a session (needed before talking to another service; Computer Link even does it between requests to
  the same service) [HW-c2]:

  ```
  OUT 6400:40DE -> 6401:4020  seq 04          data 80 01   (the client ID being closed)
  IN  6401:00FF -> 6400:8001  ack 0A seq 04   data 40 20   (ACK to the client ID, data = the service)
  ```

  Then increment the client ID.

### 4.6 Handheld-initiated packets

**LOGIN** (genuine classic handhelds, OS ≥ 1.2, about 3 s after the reset) [src: hackspire, tilibs]:

```
IN  6401:8013 -> 6400:4050  data 02 00 00 00 00 00
OUT 6400:00D3 -> 6401:8013  ack 0A seq <its seq>  data 40 50        NACK: no such host service
```

OS ≥ 1.4 then closes that session:

```
IN  6401:40DE -> 6400:4050  data 80 00
OUT 6400:00FF -> 6401:8000  ack 0A  data 40 50                      ACK, dst = client ID from the data
```

(hackspire's capture shows client `8013` for the request and `8000` in the disconnect; ACK the disconnect to
whatever client ID its data names. libnspire ACKs it to `0x40DE` instead; the handheld accepts both.)

**File-service notification** after a GetFile completes (§12.10) [HW-c2]:

```
IN  6401:8000 -> 6400:4060  seq 1A  data 02
OUT 6400:00D3 -> 6401:8000  ack 0A seq 1A  data 40 60               NACK (host has no file service)
IN  6401:40DE -> 6400:4060  seq 1B  data 80 00
OUT 6400:00FF -> 6401:8000  ack 0A seq 1B  data 40 60               ACK the disconnect
```

tilibs describes the same packet on OS 1.7 as a "martian" (unknown source service, 1-byte payload `02`,
`ack 00`) and ignores it. [src: tilibs]

[clarification 2026-11-18, nspire core: a disconnect is the packet whose **src_sid** is `0x40DE`; its dst_sid names
the service being closed and its data the client ID.]

Rule for a host: NACK any packet addressed to a service the host does not offer; ACK every `40DE`
disconnect to the client ID in its data.

### 4.7 Host state machine (classic)

```
CLOSED --open, config, reset--> WAIT_ADDR_REQ
WAIT_ADDR_REQ --rx 0000:4003->0000:4003--> tx assignment (seq 1, no ACK expected); seq := 1 --> IDLE
IDLE --request--> tx packet(seq) --> WAIT_ACK
WAIT_ACK --rx ack 0A, src 00FF/00FE, dst = our client ID--> seq := next(seq) --> WAIT_RESPONSE / IDLE
WAIT_ACK --rx src 00D3, dst = our client ID--> seq := next(seq); error "no such service" --> IDLE
WAIT_RESPONSE --rx data packet to our client ID--> tx ACK(its seq) --> deliver; more packets? stay
any --rx packet to a host service (4050, 4060, ...)--> tx NACK; stay
any --rx 40DE from the device--> tx ACK to the client ID in its data; stay
any --timeout or LIBUSB_ERROR_NO_DEVICE--> CLOSED (reset before the next attempt)
```

### 4.8 Per-OS behaviour of genuine classic handhelds

From the sources only (no classic hardware was available).

| OS                             | Behaviour                                                                                                                                                                                                  | Source                            |
|--------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|-----------------------------------|
| 1.1                            | no LOGIN after the address assignment                                                                                                                                                                      | [src: tilibs calc_nsp.cc]         |
| 1.2, 1.3                       | LOGIN about 3 s after the reset, no disconnect afterwards                                                                                                                                                  | [src: tilibs, hackspire]          |
| ≥ 1.4                          | LOGIN followed by a `40DE -> 4050` disconnect                                                                                                                                                              | [src: tilibs, hackspire]          |
| 1.x                            | some versions list a non-working bulk IN endpoint `0x83`                                                                                                                                                   | [src: tilibs link_usb1.cc]        |
| 1.x                            | only one folder level below `/`; later OSes allow nesting (tilibs recurses; the CX II nests)                                                                                                               | [src: hackspire, tilibs] [HW]     |
| 1.x                            | PutFile accepts only `.tns` names (`FF 15`); still true on OS 6.4                                                                                                                                          | [src: hackspire] [HW]             |
| 1.x                            | DeleteFolder removes a non-empty folder with its contents; OS 6.4 refuses with `FF 18` instead                                                                                                             | [src: hackspire] [HW]             |
| 1.7                            | the "martian" notification packet of §4.6 at the end of a file receive                                                                                                                                     | [src: tilibs]                     |
| 1.7                            | many Status/Dirlist requests in quick succession can corrupt the handheld's memory (hangs, reboots, black pixels); tilibs therefore runs port reset + address assignment + echo before **every** operation | [src: tilibs comments]            |
| 1.x-4.x (S-0907A non-CAS seen) | the link drops after a few operations unless that full reset sequence is repeated per operation                                                                                                            | [src: tilibs comments]            |
| all classic                    | data part at most 254 bytes; no big packets, also on the CX with OS 4.x                                                                                                                                    | [src: Firebird, libnspire]        |
| recovery mode (run level 1)    | endpoint numbers may differ; only device info and OS installation are expected to work                                                                                                                     | [src: libnspire usb.c] [inferred] |

A robust classic host: resets and re-assigns on open; handles LOGIN, notifications and disconnects at any
time; uses a new client ID per service session; on OS 1.7 and older re-runs the whole reset sequence after a
timeout instead of retrying in place. [inferred]

### 4.9 What a classic device simulator does

1. After USB reset or `SET_CONFIGURATION`: send the address request (`0000:4003 -> 0000:4003`, seq 1, data
   `0F EC`); repeat every 5 s until assigned. [HW-c2]
2. On the assignment: store the address, send nothing, set both counters to 1.
3. Optionally (emulating OS ≥ 1.2) about 3 s later: send LOGIN from a fresh device client ID to host `0x4050`
   (data `02 00 00 00 00 00`), expect a NACK; (OS ≥ 1.4) then `40DE -> 4050` with data = that client ID,
   expect an ACK.
4. For each host packet with valid checksums and seq ≠ 0: ACK it, or NACK it (`0x00D3`) if the destination
   service does not exist. Ignore packets from a disconnected client ID and packets with seq 0.
5. Process the message (§6-§13) and send the response packet(s), each with the next device seq, each only
   after the previous one was ACKed.
6. On `40DE -> <service>` with data = client ID: ACK it to that client ID (data = the service) and forget the
   session.
7. After a GetFile completes: send the `8000 -> 4060` notification `02` and its disconnect (§4.6).

## 5. CX II transport: NNSE

The CX II family in USB configuration 1. Sources: [src: libnspire cx2.cpp, Firebird usblink_cx2.cpp, TI
webconn strings]; every field below was seen on the wire [HW] unless marked otherwise.

### 5.1 Frame header

| Offset | Size | Field    | Notes                                                                                                                                           |
|--------|------|----------|-------------------------------------------------------------------------------------------------------------------------------------------------|
| 0      | 1    | reserved | `00` in every frame seen; an ACK copies it. TI's connector never sets nor reads it [TI]                                                         |
| 1      | 1    | service  | bits 0-6: NNSE service (§5.4); bit 7 (`0x80`) set = this frame is an ACK                                                                        |
| 2      | 1    | src      | source NNSE address (§5.3)                                                                                                                      |
| 3      | 1    | dst      | destination NNSE address                                                                                                                        |
| 4      | 1    | reserved | `00` in every frame seen; an ACK copies it. TI's connector never sets nor reads it [TI]                                                         |
| 5      | 1    | opt      | bit 0 (`0x01`): ACK requested; bit 3 (`0x08`): retransmission. Values seen: `00`, `01`, `08` (ACK of a retransmission), `09`. TI calls it "Opt" |
| 6      | 2    | length   | frame length including this header                                                                                                              |
| 8      | 2    | seq      | §5.5                                                                                                                                            |
| 10     | 2    | checksum | §5.2                                                                                                                                            |
| 12     | n    | payload  | n = length − 12 ≤ 1460                                                                                                                          |

Largest frame 1472 bytes (= 23 × 64, so the device always pads it to 1473, §2.6).

### 5.2 Checksum

The Internet checksum (RFC 1071) over the whole frame (`length` bytes, never a padding byte):

1. Set bytes 10-11 to zero.
2. Add the frame as big-endian 16-bit words in a 32-bit accumulator; an odd last byte counts as `byte << 8`.
3. Fold until no carry is left: `while acc >> 16: acc = (acc & 0xFFFF) + (acc >> 16)` (one fold is not
   enough; libnspire commit 94dea94).
4. checksum = `acc ^ 0xFFFF`, stored big-endian.

To verify, fold the sum over the received frame including the checksum; valid iff it is `0xFFFF`.

Worked example, the host's address reply `00 01 FE 01 00 00 00 0D 00 00 [81 EF] 80` [HW]: 0x0001 + 0xFE01 +
0x0000 + 0x000D + 0x0000 + 0x0000 + 0x8000 (odd byte) = 0x17E0F → fold → 0x7E10 → checksum 0x81EF.

### 5.3 Addresses

| Address | Meaning                                                          |
|---------|------------------------------------------------------------------|
| `0xFF`  | broadcast / unassigned: the ADDR request is sent `FF -> FF`      |
| `0xFE`  | the host                                                         |
| `0x01`  | the calculator, from its first frame after the host's ADDR reply |

TI logs NNSE addresses as `IP = .<n>` and keeps a node table, so the layer was designed for several handhelds
behind a hub. [src: TI webconn] A host drops frames whose dst is neither `0xFE` nor `0xFF`. TI's NNSE stack
gives the handheld NavNet address 200.1 (`C8 01`), the source of its notifications (§3.4, §12.10). [TI]

### 5.4 NNSE services

| ID     | TI name                 | Direction                              | Payload                                                                                                                                                                                                                                                                               |
|--------|-------------------------|----------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `0x01` | `TI_CN_SVC_ADDRESS`     | calc → host                            | request `00` + 64-byte client ID; host reply `80` (§5.6) [HW]. Host reply `82`: known node, address given again. Request `03`: node reset, host reply `83`. Host `01`: address release [TI]                                                                                           |
| `0x02` | `TI_CN_SVC_TIME`        | calc → host                            | request `00`; host reply `80` + time (§5.6) [HW]                                                                                                                                                                                                                                      |
| `0x03` | `TI_CN_SVC_ECHO`        | host → calc (TI pings devices with it) | request `00` + any bytes, opt 01; reply `80` only (the data is not echoed), opt 00, and it arrives **before** the ACK of the request [HW]. Opcodes: `00` EMPTY (reply is the opcode alone), `01` SAME (reply repeats the data), `02` LARGER (data plus one byte); others refused [TI] |
| `0x04` | `TI_CN_SVC_NAVNET`      | both                                   | one NavNet packet (§5.8) [HW]                                                                                                                                                                                                                                                         |
| `0x05` | `TI_CN_SVC_TRANSMIT`    | none                                   | TI's connector has no handler for it [TI]                                                                                                                                                                                                                                             |
| `0x06` | `TI_CN_SVC_LOOPBACK`    | either                                 | the receiver sends the frame back unchanged [TI]                                                                                                                                                                                                                                      |
| `0x07` | `TI_CN_SVC_STATS`       | either                                 | link statistics; not needed by a host [TI]                                                                                                                                                                                                                                            |
| `0x08` | `TI_CN_SVC_NAVNET_CTRL` | calc → host                            | request `01` (opt 01); host reply `81 03` [HW]. Opcodes `00` status query, `01` start stream, `02` stop stream; reply `opcode \| 0x80` + one status byte (14-byte frame); TI logs it as "Navnet Status" [TI]                                                                          |

Service numbers and TI names: 0 NULL, 1 ADDRESS, 2 TIME, 3 ECHO, 4 NAVNET, 5 TRANSMIT, 6 LOOPBACK, 7 STATS, 8
NAVNET_CTRL (TI's own number-to-name table). [TI] Payload convention: the first byte is an opcode, a reply
carries `opcode | 0x80`. [TI]

### 5.5 Sequence numbers, ACKs, retransmission

- Each side numbers the non-ACK frames it sends with one 16-bit counter shared by all NNSE services. The host
  may start anywhere (libnspire starts at 0). The calculator's counter does **not** restart per session or
  per USB reset: observed starting values `0x0542`, `0x0554`, `0x07xx`, and `0x0499` after a reboot. [HW]
- A frame with `opt & 0x01` must be ACKed with: service = `service | 0x80`, src and dst swapped, same `misc`,
  `unknown` and `seq`, `opt = opt & ~0x01` (so `09` becomes `08`), length 12, no payload. [HW]
- Frames with `opt 00` are not ACKed: the ADDR request, the TIME request, the ADDR/TIME/service-8/echo replies.
  [HW]
- Stop-and-wait: the sender waits for the ACK before its next frame. Without an ACK it resends the same frame
  with the same seq and `opt` bit 3 set. The calculator resends every 1.23 s and kept doing so for at least
  12 s; a late ACK stops it and the session continues normally. The calculator ACKs a host retransmission
  (`opt 09`) with `opt 08`. [HW]
- A frame occasionally gets no ACK: in at least 3 of about 15 sessions the first stream frame after the address
  assignment (sent 3 s later) was not ACKed, and its retransmission 1.5 s later was. Retransmission is
  therefore required, not optional. [HW]
- The receiver must process a retransmitted frame only once; track the last seq accepted per peer. (Firebird
  simply drops every frame with bit 3, which loses data if one of its own ACKs was lost.) [inferred]
- A frame whose seq the calculator considers stale (a new host process reusing low numbers without a reset)
  was neither ACKed nor answered. [HW]
- TI's router keeps the last accepted seq per peer. Same seq: a duplicate, ACKed again and dropped. More than
  10 ahead (16-bit difference): out of order, dropped without an ACK. ADDRESS and broadcast frames skip the
  check. TI resends an un-ACKed frame every 1.2 s for up to 60 s (50 tries). [TI]

### 5.6 Handshake

Driven by the calculator; the host only answers. Sequence observed after every USB reset [HW]:

| t      | Dir | Frame                                                                                     | Notes                                                                                                                                                                       |
|--------|-----|-------------------------------------------------------------------------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| +0     | IN  | ADDR `00` + client ID, `FF -> FF`, opt 00                                                 | arrives immediately after the reset completes                                                                                                                               |
|        | OUT | ADDR reply `80`, `FE -> 01`, opt 00                                                       | libnspire sends it twice: once the calculator ignored the first reply and repeated its request ~15 s later; a duplicate does no harm                                        |
| +5 ms  | IN  | service 8 `01`, `01 -> FE`, opt 01                                                        |                                                                                                                                                                             |
|        | OUT | ACK, then service 8 reply `81 03` (opt 00)                                                |                                                                                                                                                                             |
| +15 ms | IN  | TIME `00`, opt 00                                                                         |                                                                                                                                                                             |
|        | OUT | TIME reply: `80`, u32 seconds since 1970-01-01 UTC, 8 zero bytes, 4 zero bytes (17 bytes) | the link is up after this. TI fills bytes 9-12 with the time-zone offset in seconds west of UTC (i32) and 13-16 with a daylight-saving flag (u32); bytes 5-8 stay zero [TI] |

Client ID (64 bytes after the `00` opcode) [HW]:

| Offset | Size     | Content                                                                                                   |
|--------|----------|-----------------------------------------------------------------------------------------------------------|
| 0      | 10       | `00 00 00 02 00 00 00 00 00 00`; TI reads byte 0 as an address byte and bytes 7-9 as a 24-bit number [TI] |
| 10     | 27 + NUL | the device ID string, e.g. `1C40…` (product ID `1C` first); libnspire reads bytes 10-11 as the product ID |
| 38     | 25       | zeros                                                                                                     |
| 63     | 1        | `11` (meaning unknown)                                                                                    |

The handheld may also send ADDRESS `03` with its client ID, a request to reset its node; TI's host answers
`83` [TI]. The real handheld was never seen to send it. On `03`, `nspire-link` answers `83` and abandons the
request in flight. It drops undelivered NavNet packets and forgets the last frame number it accepted. The link
stays up; an ADDR `00` that may follow runs the handshake again. [inferred]

TI takes the time zone from Windows (`_ftime64_s`): the offset is the one of standard time, in summer too, and the
flag is 1 while daylight-saving time is on. Poland sends `FF FF F1 F0` and 0 in winter, `FF FF F1 F0` and 1 in summer.
[TI] `nspire-link` sends zeros there. A CX II-T CAS with OS 6.4 accepts `FF FF F1 F0` and 0, without a visible effect:
its clock and the times of new and old files stay the same. [HW 2026-12-22]

The time reply did not set the clock the handheld uses for file timestamps (§12.8). libnspire once also sent
an `01` reply before the `80` (its comment calls it "address release"); that made the time request go missing
or provoked another address request, and was removed (commit 7649e3c). [src: libnspire]

### 5.7 Connection setup (host side)

1. Open, `SET_CONFIGURATION(1)`, USB port reset, claim interface 0 (§2.4).
2. Answer the handshake (§5.6) within the first seconds; read with ~2 s timeouts until the time request has
   been answered (libnspire allows 10 reads of up to 60 s).
3. Send the NavNet address assignment inside a stream frame and wait for its NNSE ACK:
   `6400:4003 -> 6401:4003`, seq 0, data `64 01 FF 00`. No NavNet reply follows. libnspire does it; whether
   the CX II needs it was not tested. [HW]
4. Use services (§6-§13). No LOGIN request was ever seen on the CX II (≈30 sessions). [HW]

### 5.8 NavNet over NNSE

- Host → calc: NNSE service 4, `opt 01`, payload = one NavNet packet (§3); wait for the ACK (service `0x84`,
  same seq; typically 1-8 ms) before the next frame. [HW]
- Calc → host: service 4 frames with `opt 01`; ACK each. [HW]
- NavNet header: the same addresses and service IDs as on the classic; `seq` and `ack` are `00` in both
  directions; **no NavNet ACK or NACK packets** exist. [HW]
- A request to a service that does not exist (`0x4999`), and an unknown command byte to the file service, are
  NNSE-ACKed and then never answered: there is no NACK in NNSE mode. Use a timeout. [HW]
- Data up to 254 bytes uses the plain form, 255-1440 the big form; split messages use 1439-byte chunks.
  [HW]
- Client service IDs and `40DE` disconnects work as on the classic. The disconnect is NNSE-ACKed; the echo
  service additionally answered it with a NavNet packet `6401:4002 -> 6400:40DE`, data = the closed client ID
  (`80 00`); the other services sent nothing. Ignore anything addressed to `0x40DE`. [HW]
- The calculator also opens sessions of its own to the host's file service (§12.10); drop them (no reply is
  possible or needed in NNSE mode). [HW]

### 5.9 Keepalive

TI's host stack pings every node with NNSE ECHO and drops nodes that stop answering ("Stream[Idx] Dead"). [src:
TI webconn] The ping is one ECHO with ACK requested and the text `you there?` plus NUL; its period was not
found. TI's Java layer reports every node as responsive. [TI] The calculator itself never dropped an idle link in
our tests (gaps up to 20 s) [HW]; a host needs no keepalive but can use NNSE ECHO (§5.4) as a cheap liveness check.

### 5.10 Host state machine (NNSE)

```
CLOSED --open, config 1, reset--> HANDSHAKE
HANDSHAKE --rx ADDR 00--> tx ADDR 80 (twice) ; --rx svc8 01--> ACK, tx 81 03 ; --rx TIME 00--> tx time --> UP
UP --send--> tx frame(seq, opt 01) --> WAIT_ACK
WAIT_ACK --rx svc|0x80 with our seq--> seq++ --> UP
WAIT_ACK --1.2 s--> resend same seq with opt 09 (max 50 sends) / give up --> CLOSED
any --rx frame with opt&1--> tx ACK; if seq already processed: drop; else dispatch by service
any --rx ADDR 00 again--> calculator restarted the handshake: answer it, drop all NavNet sessions --> HANDSHAKE
UP --rx ADDR 03--> tx ADDR 83, drop all NavNet sessions, forget the last seq --> UP [inferred]
any --LIBUSB_ERROR_NO_DEVICE--> CLOSED
```

## 6. Services and messages

Conventions shared by every service [src: hackspire, libnspire, tilibs] [HW]:

- One exchange is **request → response(s)** between the host's current client ID and a device service.
- The first data byte of every message is a **command byte**. Responses either carry their own command byte
  (`10` directory entry, `20` attributes, `04` ready, ...) or are a status packet.
- **Status packet**: exactly 2 bytes `FF <code>`; `FF 00` = success (§7). A failure status does not end the
  session (exception: §12.4).
- **Strings** are UTF-8, `00`-terminated. In requests every path or name field **must** be padded with `00`
  bytes to at least 9 bytes including its terminator; OS 6.4 rejects an unpadded `/` (`2F 00`) with `FF 0F`.
  A longer string is sent as is plus one `00`. Directory entries returned by the handheld use the same
  padding. [HW]
- **Paths** are absolute, `/`-separated, rooted at the document folder ("My Documents"). Nested folders work
  on OS 6.4. [HW]
- One request at a time per session; there are no request IDs.

## 7. Status codes

Second byte of an `FF xx` status. Codes `00`-`18` come from one table in TI's NavNet stack, used for every
file-service reply; TI reports codes above `18` as "unmapped". OS installation (0x4080) has its own table
that reads `01`, `02`, `08`, `10` and `80`-`86` differently. [TI]

| Code            | Meaning                                                                                                                            | Seen for                                                                 | Evidence                                    |
|-----------------|------------------------------------------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------|---------------------------------------------|
| `00`            | success                                                                                                                            | everything                                                               | [HW]; TI: success [TI]                      |
| `01`            | storage full                                                                                                                       |                                                                          | [TI]                                        |
| `02`            | files: unknown error; OS install: storage full                                                                                     |                                                                          | [TI]; tilibs: "out of memory"               |
| `03`            | version error                                                                                                                      |                                                                          | [TI]                                        |
| `04`            | OS installation failed (file corrupted or unsuitable); TI file table: "not subscribed"                                             | OS install, after the progress phase                                     | [src: tilibs, hackspire] [TI]               |
| `05`            | invalid session                                                                                                                    |                                                                          | [TI]                                        |
| `06`            | out of memory                                                                                                                      |                                                                          | [TI]                                        |
| `07`            | request too large: a path of ≥ 260 bytes (PutFile, NewFolder); TI: "invalid destination"                                           |                                                                          | [HW] [TI]; tilibs: "packet too large"       |
| `08`            | files: invalid file; OS install: battery too low                                                                                   |                                                                          | [TI]                                        |
| `09`            | parent folder does not exist; the file was not stored                                                                              | PutFile (after the data!)                                                | [HW] [TI]                                   |
| `0A`            | file or folder does not exist                                                                                                      | GetFile, DeleteFile, DeleteFolder, Attributes, DirEnumInit, Rename, Copy | [HW] [TI]                                   |
| `0B`            | destination not accessible                                                                                                         |                                                                          | [TI]                                        |
| `0C`            | not a file: DeleteFile on a folder; TI: "file not accessible"                                                                      | DeleteFile                                                               | [HW] [TI]                                   |
| `0D`            | operation cancelled                                                                                                                |                                                                          | [TI]                                        |
| `0E`            | busy                                                                                                                               |                                                                          | [TI]                                        |
| `0F`            | invalid name: unpadded or empty path; TI: "protocol error"                                                                         | DirEnumInit, Attributes                                                  | [HW] [TI]                                   |
| `10`            | files: not currently listing (DirEnumNext/Done without a successful DirEnumInit), TI "invalid operation"; OS install: invalid file | DirEnumNext, DirEnumDone                                                 | [HW] [TI]                                   |
| `11`            | no more entries                                                                                                                    | DirEnumNext                                                              | [HW] [TI]                                   |
| `12`            | already exists: folder (NewFolder) or rename target                                                                                | NewFolder, Rename                                                        | [HW] [TI]                                   |
| `13`            | path too long (247-252 byte paths seen)                                                                                            | PutFile                                                                  | [HW] [TI]; tilibs: folder names ≥ 230 bytes |
| `14`            | folders nested too deep (OS 1.x allows one level); older sources: "invalid file name"                                              | NewFolder                                                                | [TI]; [src: hackspire, tilibs]              |
| `15`            | wrong or missing extension (not `.tns`); also Copy of a folder                                                                     | PutFile, Rename, Copy                                                    | [HW] [TI]                                   |
| `16`            | forbidden characters in the name (`:` `?` seen)                                                                                    | PutFile, NewFolder                                                       | [HW] [TI]                                   |
| `17`            | login error                                                                                                                        |                                                                          | [TI]                                        |
| `18`            | folder not empty                                                                                                                   | DeleteFolder                                                             | [HW] [TI] (not in older sources)            |
| `20`            | OS upgrade type not recognised (generic OS rejection on CX OS 3.0); TI: invalid file                                               | OS install, immediately                                                  | [src: tilibs] [TI]                          |
| `80`            | the handheld refuses this OS version                                                                                               | OS install                                                               | [src: tilibs] [TI]                          |
| `81`-`83`, `85` | OS install: protocol error                                                                                                         | OS install                                                               | [TI]                                        |
| `84`            | OS install: storage full                                                                                                           | OS install                                                               | [TI]                                        |
| `86`            | OS install: out of memory                                                                                                          | OS install                                                               | [TI]                                        |

Map unknown codes to "device error 0xNN".

## 8. Echo 0x4002

The response repeats the request's data part byte for byte, with no command-byte semantics. Tested with 5,
36, 100, 254, 255, 480, 992, 1000 and 1440 bytes (NNSE) and 5, 254, 300 bytes (classic framing); sizes ≥ 255
come back as big packets. [HW] [HW-c2] Useful as a liveness check. [addition 2026-11-18, nspire core: an empty
echo (data part of 0 bytes) is NNSE-ACKed and never answered; 1 and 2 bytes are echoed] [HW]

## 9. Device information 0x4020

One request byte selects a record; the reply repeats it. [src: hackspire, libnspire, tilibs] [HW]

| Request                                | Reply                                                  | Content                                           |
|----------------------------------------|--------------------------------------------------------|---------------------------------------------------|
| `01`                                   | `01` + 110 bytes (CX II; 109 on classic per hackspire) | storage, memory, power, versions, LCD, IDs (§9.2) |
| `02`                                   | `02` + string + `00`                                   | product name: `TI-Nspire CX II CAS` [HW]          |
| `03`                                   | `03` + string + `00` + string + `00`                   | document and OS extension: `.tns`, `.tcc2` [HW]   |
| `04`-`08`                              | see §9.3                                               | CX II extended records                            |
| anything else (`00`, `09`, `0A` tried) | the command byte alone                                 | unknown record [HW]                               |

### 9.2 Record `01`

Offsets count from the first byte after the `01`. Values from the CX II-T CAS [HW]; the ID strings are zeroed
here.

| Offset | Size | Field                | Encoding                                                                                                                 | CX II-T CAS                                                                                                                                                                                                                                                   |
|--------|------|----------------------|--------------------------------------------------------------------------------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| 0      | 8    | storage_free         | bytes                                                                                                                    | 92 579 840 (`00 00 00 00 05 84 A8 00`) [correction 2026-11-18, nspire-sim: the decimal value was given as 92 580 864, which is `05 84 AC 00`; the bytes of fixture §15.2 are authoritative]                                                                   |
| 8      | 8    | storage_total        | bytes                                                                                                                    | 96 862 208 (`05 C6 00 00`)                                                                                                                                                                                                                                    |
| 16     | 8    | ram_free             | bytes                                                                                                                    | 32 137 492                                                                                                                                                                                                                                                    |
| 24     | 8    | ram_total            | bytes                                                                                                                    | 35 650 680                                                                                                                                                                                                                                                    |
| 32     | 1    | battery              | classic: `00` external power, `01` low (hackspire) / `F1` low (libnspire), `7F` OK, `FF` unknown                         | `FF` in both configurations, charging or not; the level is in record `04` (§9.3)                                                                                                                                                                              |
| 33     | 1    | charging             | hackspire/libnspire: 16-bit flag at 33-34, libnspire reads byte 34 only                                                  | byte 33 = `01` in configuration 1 (bus powered, charging icon), `00` in configuration 2; byte 34 = `00`. [addition 2026-11-18, nspire core: byte 33 was also `00` in configuration 1 with a full battery, so it reports charging, not the configuration] [HW] |
| 34     | 1    | (charging, low byte) |                                                                                                                          | `00`                                                                                                                                                                                                                                                          |
| 35     | 1    | clock_mhz            | classic: CPU clock in MHz (tilibs)                                                                                       | `20` in configuration 1, `8C` in configuration 2: not a clock on the CX II (396 MHz CPU); meaning unknown                                                                                                                                                     |
| 36     | 4    | os_version           | `major, minor×10+patch, build_hi, build_lo`                                                                              | `06 28 00 4A` = 6.4.0.74                                                                                                                                                                                                                                      |
| 40     | 4    | boot1_version        | same                                                                                                                     | `05 00 00 2A` = 5.0.0.42                                                                                                                                                                                                                                      |
| 44     | 4    | boot2_version        | same                                                                                                                     | `06 14 00 07` = 6.2.0.7                                                                                                                                                                                                                                       |
| 48     | 4    | hw_version           | u32; hackspire: 1 = CAS, 0 = non-CAS (classic)                                                                           | 4                                                                                                                                                                                                                                                             |
| 52     | 2    | run_level            | u16; classic: 1 = boot code / maintenance, 2 = OS                                                                        | 4 (in the normal OS)                                                                                                                                                                                                                                          |
| 54     | 2    | lcd_x                |                                                                                                                          | 0                                                                                                                                                                                                                                                             |
| 56     | 2    | lcd_y                |                                                                                                                          | 0                                                                                                                                                                                                                                                             |
| 58     | 2    | lcd_width            | pixels                                                                                                                   | 320                                                                                                                                                                                                                                                           |
| 60     | 2    | lcd_height           | pixels                                                                                                                   | 240                                                                                                                                                                                                                                                           |
| 62     | 1    | lcd_bpp              | 4 (classic grey) or 16 (colour)                                                                                          | 16                                                                                                                                                                                                                                                            |
| 63     | 1    | lcd_sample_mode      | hackspire: always 0 (packed)                                                                                             | 1 (the screenshot header still says 0)                                                                                                                                                                                                                        |
| 64     | 1    | hw_type              | §2.2                                                                                                                     | `1C`                                                                                                                                                                                                                                                          |
| 65     | 17   | short_id             | NUL-terminated middle part of the device ID: the full ID without its first 3 (CX II) / 2 (classic) and last 8 characters | 16 characters + NUL                                                                                                                                                                                                                                           |
| 82     | 28   | device_id            | NUL-terminated device ID; 27 characters on the CX II, 26 on the classic                                                  | `1C` + 25 characters + NUL                                                                                                                                                                                                                                    |

Version byte 1: the CX II packs `minor*10 + patch` (`0x28` → 4.0, `0x14` → 2.0), as n-link decodes it [HW].
For classic OSes with three-part versions (1.x, 2.x) the byte is presumably the plain minor. [inferred]

### 9.3 CX II extended records

TI's software requests "node-info-extended", "-metrics", "-exception", "-pttID" and "-pttEntry" (PTT =
Press-to-Test) besides name, info and extensions [src: TI webconn strings]. Replies seen on the CX II-T CAS
[HW]; the mapping to TI's names is a guess (pttID/pttEntry are logged as 32-bit values) [inferred]:

| Request | Reply after the command byte                                | Possible TI name  |
|---------|-------------------------------------------------------------|-------------------|
| `04`    | `02 04 64 01 00 FF FF` + 20 × `00` (27 bytes; fields below) | extended          |
| `05`    | 6 × `00`                                                    | metrics           |
| `06`    | `00 00 00 00`                                               | pttID or pttEntry |
| `07`    | `06` + 24 × `00` (25 bytes)                                 | exception         |
| `08`    | `00 00 00 01`                                               | pttEntry or pttID |

Record `04` holds the battery level that record `01` leaves out. Offsets count from the first byte after the `04`. TI's
library fills the setters named here from these bytes [src: TI navnet]; the values are from the CX II-T CAS [HW]:

| Offset | Field                                                    | CX II-T CAS |
|--------|----------------------------------------------------------|-------------|
| 0      | version of the record; TI refuses one from `80` on       | `02`        |
| 1      | `KeypadType`                                             | `04`        |
| 2      | `RechargeableBatteryCapacity`, percent; `FF` is no level | `64` = 100  |
| 3      | `RechargeableBatteryCharging`                            | `01`        |
| 4      | `CradleAttached`                                         | `00`        |
| 5      | `CradleType`; `FF` is none                               | `FF`        |
| 6      | `CradleBatteryCapacity`; `FF` is none                    | `FF`        |
| 7      | `CradleBatteryCharging`                                  | `00`        |
| 8      | `CradleID`, 4 bytes, from version 1 on                   | `00000000`  |

TI's software shows a level above 100 as 100. For OS 2.0 it reads 0 to 4 as 0, 25, 50, 75 and 100 percent. Only one reply
is recorded, and its `64 01` is also the calculator's NavNet address. A reply at another charge was not seen yet.

## 10. Screenshot 0x4024 (and 0x4021)

### 10.1 Exchange

| Dir | Data                          | Notes                                                                                                                                                   |
|-----|-------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------|
| OUT | `00`                          | capture now                                                                                                                                             |
| IN  | `01` + 14-byte header (§10.2) | ~20 ms later                                                                                                                                            |
| IN  | `02` + RLE chunk              | repeated until the announced number of RLE bytes has arrived: 1439 bytes per packet (big packets) in NNSE mode, 253 bytes per packet in classic framing |

Observed: 22 221 RLE bytes in 15 × 1440-byte packets + one of 637 (NNSE); 22 255 bytes in 87 × 254 + one of 245
(classic framing, each packet ACKed). The whole transfer takes ~80 ms (NNSE) / ~120 ms (classic). [HW] [HW-c2]

### 10.2 Header

| Offset (after `01`) | Size | Field                                                    | CX II       |
|---------------------|------|----------------------------------------------------------|-------------|
| 0                   | 4    | rle_size: RLE bytes that follow (command bytes excluded) | e.g. 22 221 |
| 4                   | 2    | y                                                        | 0           |
| 6                   | 2    | x                                                        | 0           |
| 8                   | 2    | width                                                    | 320         |
| 10                  | 2    | height                                                   | 240         |
| 12                  | 1    | bits per pixel                                           | 16          |
| 13                  | 1    | sample mode, 0 = packed                                  | 0           |

### 10.3 RLE

The image is RLE-coded before it is split into packets, in **units of 2 pixels**: 1 byte at 4 bpp (classic
grey), 4 bytes at 16 bpp (CX, CM, CX II). Decode loop, reading a signed byte _c_:

- _c_ ≥ 0: the next unit is repeated _c_ + 1 times (1-128 units);
- _c_ < 0: the next −*c* + 1 units (2-129) are literal.

Stop after width × height × bpp / 8 output bytes. On the CX II the decoder produced exactly 153 600 bytes
and consumed exactly `rle_size` bytes (both framings). [HW] [HW-c2] [src: hackspire (4 bpp), libnspire
upstream, tilibs screen.cc]

[addition 2026-11-18, nspire-sim] The handheld's **encoder**, reproduced byte for byte from a decoded 22 247-byte
capture of the CX II-T CAS home screen [HW]: greedy from the first unit; a run of **3 or more** identical
units becomes a repeat (at most 128 units, longer runs continue with another code); anything else is
collected into a literal of up to 129 units that ends where a run of 3 begins, so runs of 2 stay inside
literals; a single unit left over between two runs is coded as a repeat of 1 (`00` + unit); runs and literals
cross row boundaries freely. Encoders that repeat runs of 2, or break at rows, decode fine but give other
byte counts (21 026 and 23 176 bytes for the same screen).

Pixel formats, rows top to bottom, no padding:

- **4 bpp grey** (Clickpad/Touchpad): two pixels per byte, **high nibble = left pixel**, 0 = black,
  15 = white. [src: tilibs screen.cc, hackspire]
- **16 bpp**: RGB565 **little-endian** (`lo, hi`), red in bits 11-15, green 5-10, blue 0-4. [HW]
- No model is known to use 8 bpp; if one reported it, the unit would be 2 bytes. [inferred]

### 10.4 0x4021

Listed as an uncompressed capture service. On the CX II it NNSE-ACKs the request `00` and never answers. [HW]
Use `0x4024`.

## 11. Key presses 0x4042

Works on the CX II with OS 6.4 in both configurations: an Esc press dismissed a dialog on the handheld. [HW]
[HW-c2] Layout from tilibs (the only implementation; matches tilibs' own test vector for Home byte for byte).
[src: tilibs nsp_cmd.cc, keysnsp.h, tests]

A key press is one session to `0x4042` (fresh client ID, disconnect afterwards) with two messages and no
reply message (only ACKs):

| # | Data part                                                                                        | Meaning                        |
|---|--------------------------------------------------------------------------------------------------|--------------------------------|
| 1 | `01 00 00 80`                                                                                    | unknown; tilibs sends it first |
| 2 | 26 bytes, zero except `[4] = 08`, `[5] = 02`, `[6] = ascii`, `[8] = scancode`, `[24] = modifier` | the key                        |

Pace: TI's software waits 250 ms after each key, before it disconnects the session. [TI] Without that pause, 50
keys sent in 0.55 s made a CX II-T CAS on OS 6.4 leave USB about 2 s later and restart; its documents stayed.
[HW] `nspire-link` waits 250 ms after every key (`KEY_PAUSE`), also after a failed send, and holds the link
meanwhile, so no two programs can interleave keys faster. The Wine bridge keeps the same pace for any program
that holds its lease (wine-bridge.md §4.5).

A key code is three bytes _ascii, scancode, modifier_. From tilibs `keysnsp.h` (≈200 entries): Esc
`1B 96 00`, Home `00 FD 00`, Menu `00 36 00`, Enter `0D 10 00`, Tab `09 95 00`, Del (backspace) `08 15 00`, up `00 17 00`,
down `00 37 00`, left `00 07 00`, right `00 27 00`, click (touchpad centre) `00 AD 00`, `0` `30 50 00` …
`9` `39 31 00`, `a` `61 66 00` … `z` `7A 40 00`; modifier `03` = shift held, `04` = ctrl held.

## 12. File management 0x4060

`<path>` below is a padded string (§6). [src: hackspire, libnspire, tilibs, Firebird] [HW] for everything
marked; the CX II-T CAS results are from OS 6.4.0.74.

### 12.1 Command bytes

| Byte | Name          | Direction                                         | Layout                                                                                              |
|------|---------------|---------------------------------------------------|-----------------------------------------------------------------------------------------------------|
| `02` | ProcessQueue  | both (§12.10)                                     | `02` alone; TI: PROCESS_QUEUE_CMD [TI]                                                              |
| `03` | PutFile       | host → dev; also dev → host as the GetFile header | `03 01 <path> [4 size]`                                                                             |
| `04` | OK / ready    | both                                              | `04`                                                                                                |
| `05` | FileContents  | both                                              | `05 <chunk>`                                                                                        |
| `06` | PutFileEOT    | host → dev                                        | `06 01`; defined by tilibs, never answered, not needed. TI sends `06` alone as EMPTY_QUEUE_CMD [TI] |
| `07` | GetFile       | host → dev                                        | `07 01 <path>`                                                                                      |
| `09` | DeleteFile    | host → dev                                        | `09 01 <path>`                                                                                      |
| `0A` | NewFolder     | host → dev                                        | `0A 03 <path>`                                                                                      |
| `0B` | DeleteFolder  | host → dev                                        | `0B 03 <path>`                                                                                      |
| `0C` | CopyFile      | host → dev                                        | `0C 01 <src> <dst>`                                                                                 |
| `0D` | DirEnumInit   | host → dev                                        | `0D <path>` (no type byte)                                                                          |
| `0E` | DirEnumNext   | host → dev                                        | `0E`                                                                                                |
| `0F` | DirEnumDone   | host → dev                                        | `0F`                                                                                                |
| `10` | DirEnumEntry  | dev → host                                        | §12.2                                                                                               |
| `20` | Attributes    | both                                              | request `20 01 <path>`, reply §12.3                                                                 |
| `21` | Rename / move | host → dev                                        | `21 01 <src> <dst>`                                                                                 |

The byte after the command is an object type: `01` documents, `03` folders [inferred]. An unknown command
byte gets no reply at all [HW]. TI's names: RQST_TO_SEND_VAR (`03`), RQST_FOR_VAR (`07`), DELETE_VAR, MKDIR,
RMDIR, COPY, DIR_ENUM_INIT/NEXT/DONE, FILE_ATTR (`20`), RENAME (`21`). [TI]

### 12.2 Directory listing

```
OUT 0D <path>    IN FF 00 | FF 0A (no such folder) | FF 0F (invalid name)
OUT 0E           IN 10 ...  (one entry per request)
...
OUT 0E           IN FF 11   (no more entries)
OUT 0F           IN FF 00   (FF 10 if the init had failed)
```

[addition 2026-11-18, nspire core] DirEnumInit on a path that is a file answers `FF 0A`, as for a missing path;
a host that wants to tell the two apart sends Attributes (§12.3). [HW]

Entry [HW]:

| Offset   | Size | Field                                                              |
|----------|------|--------------------------------------------------------------------|
| 0        | 1    | `10`                                                               |
| 1        | 1    | `00`                                                               |
| 2        | 1    | _n_ = number of bytes that follow (entry length − 3)               |
| 3        | var  | name, UTF-8, `00`-terminated, padded with `00` to at least 9 bytes |
| end − 10 | 4    | size in bytes (0 for folders)                                      |
| end − 6  | 4    | modification time (§12.8)                                          |
| end − 2  | 1    | `00` file, `01` folder                                             |
| end − 1  | 1    | `00`                                                               |

Parse the fixed fields from the end. Names come without a path; `.` and `..` are not listed; the order is the
handheld's own (not sorted). The root of the CX II-T CAS also holds non-`.tns` files (`themes.csv`,
`NspireLogs.zip`), although PutFile accepts only `.tns`. Always send `0F` before the next `0D`. [HW]

### 12.3 Attributes

```
OUT 20 01 <path>
IN  20 [4 size] [4 mtime] [1 is_dir] [1 00]     11 bytes, or FF 0A
```

Works for files and folders; `/` returns size 0, mtime 0, is_dir 1. [HW]

### 12.4 Send a file (PutFile)

```
OUT 03 01 <path> [4 size]
IN  04                       ready, or FF xx at once (FF 15 not .tns, FF 13/07 too long, FF 16 bad chars)
OUT 05 <chunk>  ...          1439 B per packet (NNSE) / 253 B (classic); last one shorter; no replies
IN  FF 00                    stored, or FF 09 (parent folder missing)
```

[HW] [HW-c2]

- An existing file is **overwritten** without warning. [HW]
- Zero-length file: no `05` packets; the handheld sends `FF 00` by itself 25-60 ms after its `04`. [HW]
- A missing parent folder is detected only **after** the data (`04` first, `FF 09` at the end), and then the
  file service stops answering that client session for good. Recover by disconnecting and using a new client
  ID (that worked); better, check the parent with Attributes first. [HW]

TI's software stops an upload between two chunks: it sends no more `05` packets and no status. The Content Explorer then
ends the session at once with a disconnect (`40DE`); no disconnect was found in the Transfer Tool. TI's own receiver writes to a temporary file, deletes it when the data ends early,
and replaces the old file only after the last chunk. It waits up to 62 s for each chunk. [TI] The handheld doing the same
is a guess: nobody has stopped an upload to one. [inferred]

So `nspire-link` finishes an upload that its caller stops, and only 2 s of silence end it early.
`Device::set_stop_uploads` switches TI's way on, tried on the simulator only. It then asks for the document's attributes,
and its error says when an incomplete document is there or the old one is gone. A test on a handheld must show the
following, with copies of all documents on the computer and a person beside it who can press reset. Use a new document
first, then one that replaces a document of another size, each stopped at half of 1 MB:

1. The listing right after the stop, and again after 70 s: no partial document, and the old one with its size and date.
2. The old document reads back with the same bytes, and opens on the handheld.
3. The free storage is as before.
4. Whether the handheld shows a dialog.
5. The next listing and the next upload work, without a reset and without a wait.

### 12.5 Receive a file (GetFile)

```
OUT 07 01 <path>
IN  03 01 [9 × 00] [4 size]   15 bytes: a PutFile header with an empty name; or FF 0A
OUT 04
IN  05 <chunk> ...            until size bytes (none for an empty file)
OUT FF 00                     no reply
```

Size at offset 11 of the `03` reply. Chunks: 1440-byte packets (NNSE), 254-byte packets (classic). After the
transfer the handheld sends the notification of §12.10. [HW] [HW-c2]

To stop a download, the receiver sends a status between two chunks and reads on until it is repeated:

```
IN  05 <chunk>
OUT FF 0D                     operation cancelled
IN  05 <chunk> ...            only what was already on its way
IN  FF 0D                     repeated: the sender has stopped
```

TI's sender looks for a waiting two-byte `FF xx` before each write, repeats it and ends the transfer with that
status. After its last chunk it takes the status as the final one and sends nothing. TI's receiver drops the chunks
that still come and waits up to 62 s for any two-byte `FF xx`. [TI] `nspire-link` waits 2 s, then resets the link.

A CX II-T CAS on OS 6.4 does the same: stopped at half of a 1 MB document, it sent one more chunk, then `FF 0D`
within the same second. The notification of §12.10 followed, but no dialog. The next request worked without a reset,
and the same document then came whole. [HW 2026-12-21]

### 12.6 Delete, create, rename, copy

| Request                         | Results seen on OS 6.4 [HW]                                                                                                                                                                                                                               |
|---------------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `09 01 <path>` DeleteFile       | `FF 00`; `FF 0A` missing; `FF 0C` on a folder. **Each successful delete pops a modal "Document Deleted — Folder: …, Document: …" dialog on the handheld**, which stays until dismissed (Esc via §11 works); PutFile and GetFile show dialogs too (§12.11) |
| `0A 03 <path>` NewFolder        | `FF 00`; `FF 12` exists; `FF 16` bad characters; `FF 07` 240-character name. Parent must exist; nesting works                                                                                                                                             |
| `0B 03 <path>` DeleteFolder     | `FF 00` if empty; **`FF 18` if not empty** (older OSes deleted recursively); `FF 0A` missing                                                                                                                                                              |
| `21 01 <src> <dst>` Rename/move | `FF 00` for files and folders; `FF 0A` src missing; `FF 12` dst exists; `FF 15` dst not `.tns`                                                                                                                                                            |
| `0C 01 <src> <dst>` CopyFile    | `FF 00`, also when dst exists (**overwrites**); `FF 0A` src missing; `FF 15` for a folder (copy folders file by file)                                                                                                                                     |

Deleting a whole tree: list it, delete files, delete folders bottom-up.

### 12.7 Progress

There are no progress messages for files. Progress = bytes sent or received / announced size, paced by the
NNSE ACK (or classic ACK) of each packet.

### 12.8 Timestamps

`mtime` is a u32 count of seconds from the handheld's own clock. On the CX II-T CAS it was **not** a calendar
time: files written at 23:23 local time read 4920-5240, and after the handheld rebooted a new folder read 69.
The clock counts on through auto power-off but restarts at 0 on a reboot (the unit's clock had never been set;
the NNSE time reply did not change it, with or without a time zone). It also ran slow against the computer: about
50 s in 35 min. Present it as seconds since 1970 UTC when it is plausible, otherwise as unknown. [HW] [inferred]

### 12.9 Names, paths and limits

- UTF-8 names with non-ASCII characters (`zażółć ü.tns`) are stored and listed back unchanged. [HW]
- `:` and `?` are rejected (`FF 16`). [HW]
- The `.tns` extension is case-sensitive: PutFile of `A.TNS` is refused with `FF 15`. [HW 2026-11-18, nspire-fs]
- Names are matched case-insensitively: PutFile `A.tns` silently replaces an existing `a.tns`; NewFolder and
  Rename to a case variant of an existing name answer `FF 12` (exists). [HW 2026-11-18, nspire-fs] Only ASCII
  letters were tried; whether `Ż`/`ż` match is unknown. The simulator keeps the stored entry's name on a
  replace. [inferred]
- PutFile: a 220-byte path worked; 247-252 bytes gave `FF 13`; 260 and more `FF 07`. NewFolder: a 220-byte
  path worked; 260 gave `FF 07`. [HW]
- **NewFolder with a 231-character folder name (251-byte path, request of exactly 254 bytes) made the CX II
  reboot** (OS 6.4.0.74; it was back on USB within about 25 s, its clock restarted at 0). A host must refuse folder names
  longer than about 200 bytes itself; tilibs notes `FF 13` for folder names ≥ 230 bytes on older OSes. [HW]
- A folder rename makes every path inside the folder longer. `nspire-link` lists the folder first and refuses
  a rename that takes any of those paths past its 200-byte cap. A shorter or equal new path sends no listing.
- Classic OS 1.x: at most one folder level, names must fit in one 254-byte packet (`FF 07`). [src: hackspire,
  tilibs]

TI's own client refuses a path over 243 bytes or one with a `..` component before it sends anything. [TI]

### 12.10 Handheld-initiated notification

After every GetFile the handheld opens a session of its own to the **host's** file service, sends one byte
`02`, and closes it again; with NNSE a second pair followed about 1 s later. Seen [HW] [HW-c2]:

```
NNSE:     C801:8013 -> 6400:4060  02        then  C801:40DE -> 6400:4060  80 13
classic:  6401:8000 -> 6400:4060  02        then  6401:40DE -> 6400:4060  80 00
```

The byte `02` is PROCESS_QUEUE_CMD: "process your queue", which asks the other side to send what it has queued for
the sender. TI's host file service hands it to the application and answers nothing; TI's `TI_NN_SyncProcessQueue`
sends the same single byte the other way. [TI] A computer without a queue has nothing to do.

[addition 2026-11-18, nspire-sim, from the 2026-11-17 probe logs] [HW] The device client ID increments per
notification (`8010`, `8011`, …). The first `02` came 8 ms after the host's closing `FF 00` of the GetFile, its
disconnect 6 ms later; the second pair 0.12 s or 1.0 s later (two sessions), queued behind any answer to a request
sent meanwhile. The NNSE counter is not reset by a USB reset (`8010`-`8012` in one session, `8013`, `8014` in the
next); in configuration 2 the first notification used `8000`.
NNSE host: drop both. Classic host: NACK the first, ACK the disconnect (§4.6). A host that pairs replies with
requests only by arrival order desynchronises here, so match on dst_sid = own client ID and src_addr = `6401`.

### 12.11 Transfer dialogs on the handheld

[addition 2026-11-18, nspire core] [HW] Every successful file transfer opens a modal dialog on the handheld (seen
on the home screen, OS 6.4.0.74, both configurations not yet compared):

| Request                                                 | Dialog                                       | Buttons                   | Appeared after the final status |
|---------------------------------------------------------|----------------------------------------------|---------------------------|---------------------------------|
| PutFile                                                 | "Document Received — Folder: …, Document: …" | Open (focused), Go To, OK | 250 ms                          |
| GetFile                                                 | "Document Sent — Folder: …, Document: …"     | OK                        | 260 ms                          |
| GetFile, stopped by the host (§12.5)                    | none                                         |                           |                                 |
| DeleteFile                                              | "Document Deleted — Folder: …, Document: …"  | OK                        | 180-250 ms                      |
| NewFolder, DirEnum, Attributes, device info, screenshot | none                                         |                           |                                 |

- A new dialog **replaces** an open one; they do not stack (two PutFiles in a row left one dialog, for the
  second file). Replacing shows one transition frame without any dialog before the new one is drawn.
- One Esc key press (§11) closes the dialog and returns to the screen below. Esc on the home screen without a
  dialog changed nothing. Enter would choose "Open" on the PutFile dialog.
- A host that wants to leave the screen as it found it compares screenshots: one before the request, then
  after it until the screen differs and holds still for one more capture, then one Esc.

### 12.12 Documents that the handheld sends

On the handheld: My Documents, select a document, menu, 6 Send. The item is offered with only a computer attached, and
the dialog "Sending Documents" names the document, its folder ("From") and an empty "To". The handheld then opens a
session from `C801`, as in §12.10, and asks first for the attributes (§12.3) of the folder that holds the document,
without a leading slash:

```
IN  C801:8076 -> 6400:4060  20 01 "Folder" 00
```

Without an answer it closed the session after 65 s (`80 76` from `C801:40DE`) and showed "Transfer failed. Check the
connection and try again." One Esc closed that, and the link went on working. Seen on a CX II-T CAS with OS 6.4.
[HW 2026-12-22] Not seen: what it sends after the answer, and whether it asks this for a document in the root folder.

TI's host file service takes the commands of §12.1 in such a session: [TI]

- `02` (PROCESS_QUEUE) and `06` (EMPTY_QUEUE) go to the application; no answer.
- `03` is the PutFile of §12.4 with the roles swapped:

```
IN  03 01 <path> [4 size]
OUT 04                       ready, or FF xx at once
IN  05 <chunk>  ...          no replies; the host waits up to 62 s for each
OUT FF 00                    stored, or FF xx
```

The application may refuse the path before the `04`; without a classroom session TI's answers `FF 17`. After a receive
error the host reads what is on its way, sends `FF xx` and waits for a two-byte `FF xx`. Paths are shorter than 244
bytes.

`nspire-link` does not serve this: a request gets no answer over NNSE, and a NACK in classic mode.

## 13. OS installation 0x4080

Not exercised on hardware (sending an OS is out of bounds for this project's tests). Combined from
[src: hackspire, libnspire os.c, tilibs, Firebird usblink.c].

| Dir | Data             | Meaning                                                                                                                                                    |
|-----|------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------|
| OUT | `03 [4 size]`    | announce an OS image of _size_ bytes (the upgrade file, unmodified)                                                                                        |
| IN  | `04`             | ready; or `FF xx` refused at once (`FF 20` type not recognised, `FF 80` anti-downgrade, ...)                                                               |
| OUT | `05 [chunk]`     | first chunk (253 B classic / 1439 B NNSE)                                                                                                                  |
| IN  | `FF 00` or `04`  | `FF 00`: header accepted, send the rest without further replies. `04`: send more; `FF 00` follows after a later chunk once the header is validated (CX II) |
| OUT | `05 [chunk]` ... | remaining chunks, no replies (classic: each packet ACKed)                                                                                                  |
| IN  | `06 pp` ...      | progress, _pp_ percent, until pp ≥ 100; values above 100 occur (`0x65` = 101)                                                                              |
| IN  | `FF xx`          | instead of further progress: failed (`FF 04` typical)                                                                                                      |

- Accept the header-validation reply after any of the first chunks (Firebird's `EXPECT_FF_00` state);
  libnspire accepts `FF 00` or `04` after the first chunk only.
- hackspire lists `02 00 00 00 00 00` as a rejection; that is the classic LOGIN request's payload (§4.6), so
  treat it as an unrelated packet. [inferred]
- At 100 % the handheld installs and reboots: the USB device disappears and re-enumerates. Do not wait for a
  final status after the last progress message. libnspire and tilibs stop reading at the first progress value
  ≥ 100. [addition 2026-11-18, nspire core: a host should still read and acknowledge progress frames that come
  after 100 % (`06 65`) for a moment, so the handheld is not left retransmitting, and must not USB-reset the
  handheld while it installs; it leaves the bus by itself. Not exercised on hardware.] [inferred]
- Before sending, compare the file extension with the one device info `03` reports (§2.2 lists them).
- The CX II will not take a pre-CX II OS, and CAS / exact-arithmetic images are refused by the other models.
  [src: TI docs]

## 14. Differences and quirks

### 14.1 At a glance

| Aspect                   | Classic framing (PID `0xE012`; CX II config 2)                                 | NNSE (CX II config 1)                                                                         |
|--------------------------|--------------------------------------------------------------------------------|-----------------------------------------------------------------------------------------------|
| Framing                  | NavNet packet per bulk transfer                                                | NNSE frame (12 B) carrying one NavNet packet                                                  |
| Max NavNet data          | 254 B (CX II config 2 also takes big packets)                                  | 1440 B                                                                                        |
| Chunk of a split message | 253 B                                                                          | 1439 B                                                                                        |
| Reliability              | NavNet ACK/NACK, 8-bit seq 1-255 (0 skipped), stop-and-wait, no retransmission | NNSE ACK, 16-bit seq, retransmission every 1.23 s with `opt 09`; NavNet seq 0, no NavNet ACKs |
| Session start            | reset → address request (`0F EC`) → assignment                                 | reset → NNSE ADDR → service 8 → TIME → (NavNet assignment)                                    |
| Unknown service          | NACK `00D3`                                                                    | silence                                                                                       |
| Device-initiated traffic | LOGIN (OS ≥ 1.2, not CX II), file notifications                                | file notifications from `C801`                                                                |
| Transfer ends            | ZLP after multiples of 64 (full speed)                                         | device pads multiples of 64 with `00`; host must end multiples of 512                         |
| Charging                 | genuine classic: bus powered; CX II config 2: no                               | yes                                                                                           |

### 14.2 OS versions

Classic per-OS behaviour: §4.8. CX II: only OS 6.4.0.74 tested. libnspire's NNSE code was written against
OS 5.0 (2019) and still works with 6.4, so the link layer has been stable. Differences of OS 6.4 from what
older sources describe: DeleteFolder refuses non-empty folders (`FF 18`), DeleteFile on a folder gives `FF 0C`,
every PutFile, GetFile and DeleteFile shows a dialog on the handheld (§12.11), no LOGIN request, padded strings
are mandatory. [HW]

### 14.3 Bugs and traps in existing implementations

- **libnspire fork (`libnspire-sys` 0.3.4; n-link and the `nspire` tool here): CX II screenshot hangs.** Its
  loop copies at most 253 bytes per received packet and counts down by 253, but each CX II packet carries up
  to 1439 bytes, so it waits for packets that never come. Its RLE decoder also works in 1-byte units, wrong at
  16 bpp. Upstream libnspire 7d7d962 reads whole packets and decodes in 2-pixel units (§10). [src: both
  libnspire versions] [HW for the packet sizes]
- **libnspire** never retransmits NNSE frames, so it stalls whenever the CX II drops one (§5.5); it sends the
  ADDR reply twice to work around the ignored first reply. [addition 2026-11-18, nspire-sim] Its error
  "Busy" (`NSPIRE_ERR_BUSY`) means exactly this: a stream frame got no NNSE ACK within its read attempts
  (`packet_send_cx2`). A "Busy" for one file from n-link or the `nspire` tool is a lost frame (for example a
  512-byte frame, §2.6), not a status from the handheld.
- **libnspire OS install** accepted only `FF 00` after the first chunk and stopped at exactly 100 %; the CX II
  answers `04` and can report 101 (fixed upstream in a6e4240).
- **libnspire CX II reader** verifies the NNSE checksum over the bytes of the _last_ USB read, not the whole
  frame; correct only when a frame arrives in one read (and the padding byte is 0). [src: libnspire cx2.cpp]
- **libnspire** ACKs a handheld disconnect to `0x40DE`; Computer Link and tilibs ACK it to the client ID in
  its data (§4.6).
- **tilibs** has no CX II support (no `0xE022`, no NNSE). [src: tilibs]
- **Firebird** limits CX II NavNet data to 991 bytes (its emulated USB controller handles ≤ 1023 bytes per
  transfer) and drops every frame with `opt & 0x08`. [src: Firebird]
- **Request/response pairing by arrival order** breaks on the file notifications (§12.10): filter on
  src_addr and dst_sid. [HW]
- **Host frames of 512 or 1024 bytes** without a terminator are silently lost (§2.6). [HW]
- **Folder names ≥ ~230 bytes can crash** OS 6.4 (§12.9). [HW]
- **PutFile into a missing folder** wedges the file-service session (§12.4). [HW]

## 15. Worked examples (fixtures)

Real transfers, one per line group, hex as sent on USB (padding bytes omitted). The device ID is replaced with
`1C` + zeros and the NavNet and NNSE checksums are recomputed accordingly; every frame below was re-validated
with the algorithms of §3.3 and §5.2.

### 15.1 NNSE handshake and NavNet address assignment [HW]

```
IN  NNSE ADDR request, client ID = device ID (zeroed) (77 bytes)
    00 01 ff ff 00 00 00 4d 05 42 61 cc 00 00 00 00
    02 00 00 00 00 00 00 31 43 30 30 30 30 30 30 30
    30 30 30 30 30 30 30 30 30 30 30 30 30 30 30 30
    30 30 00 00 00 00 00 00 00 00 00 00 00 00 00 00
    00 00 00 00 00 00 00 00 00 00 00 00 11
OUT NNSE ADDR reply 80 (13 bytes)
    00 01 fe 01 00 00 00 0d 00 00 81 ef 80
IN  NNSE service 8 request 01 (wants ACK) (13 bytes)
    00 08 01 fe 00 01 00 0d 05 43 f7 a8 01
OUT NNSE ACK for it (12 bytes)
    00 88 fe 01 00 00 00 0c 05 43 fc 26
OUT NNSE service 8 reply 81 03 (14 bytes)
    00 08 fe 01 00 00 00 0e 00 01 80 e3 81 03
IN  NNSE TIME request 00 (13 bytes)
    00 02 01 fe 00 00 00 0d 05 44 f8 ae 00
OUT NNSE TIME reply: 80, 0x6AFCD197 s, zeros (29 bytes)
    00 02 fe 01 00 00 00 1d 00 02 ed 9f 80 6a fc d1
    97 00 00 00 00 00 00 00 00 00 00 00 00
OUT stream: NavNet address assignment 6400:4003 -> 6401:4003 (32 bytes)
    00 04 fe 01 00 01 00 20 00 03 e9 90 54 fd 64 00
    40 03 64 01 40 03 13 43 04 00 00 fa 64 01 ff 00
IN  NNSE ACK (12 bytes)
    00 84 01 fe 00 00 00 0c 00 03 fd 6e
```

### 15.2 NNSE device information and disconnect [HW]

```
OUT stream: 6400:8000 -> 6401:4020 data 01 (29 bytes)
    00 04 fe 01 00 01 00 1d 00 04 20 bc 54 fd 64 00
    80 00 64 01 40 20 01 00 01 00 00 fc 01
IN  NNSE ACK (12 bytes)
    00 84 01 fe 00 00 00 0c 00 04 fd 6d
IN  stream: 6401:4020 -> 6400:8000 record 01 (IDs zeroed) (139 bytes)
    00 04 01 fe 00 01 00 8b 05 45 f4 17 54 fd 64 01
    40 20 64 00 80 00 bc 2b 6f 00 00 50 01 00 00 00
    00 05 84 a8 00 00 00 00 00 05 c6 00 00 00 00 00
    00 01 ea 61 14 00 00 00 00 02 1f fc 78 ff 01 00
    20 06 28 00 4a 05 00 00 2a 06 14 00 07 00 00 00
    04 00 04 00 00 00 00 01 40 00 f0 10 01 1c 30 30
    30 30 30 30 30 30 30 30 30 30 30 30 30 30 00 31
    43 30 30 30 30 30 30 30 30 30 30 30 30 30 30 30
    30 30 30 30 30 30 30 30 30 30 00
OUT NNSE ACK (12 bytes)
    00 84 fe 01 00 00 00 0c 05 45 fc 28
OUT stream: data 02 (29 bytes)
    00 04 fe 01 00 01 00 1d 00 05 1e ba 54 fd 64 00
    80 00 64 01 40 20 02 00 01 00 00 fd 02
IN  stream: 02 "TI-Nspire CX II CAS" (49 bytes)
    00 04 01 fe 00 01 00 31 05 46 ae 82 54 fd 64 01
    40 20 64 00 80 00 b7 0b 15 00 00 d1 02 54 49 2d
    4e 73 70 69 72 65 20 43 58 20 49 49 20 43 41 53
    00
IN  stream: 03 ".tns" ".tcc2" (40 bytes)
    00 04 01 fe 00 01 00 28 05 47 6e 81 54 fd 64 01
    40 20 64 00 80 00 f1 c0 0c 00 00 b7 03 2e 74 6e
    73 00 2e 74 63 63 32 00
OUT stream: disconnect 6400:40DE -> 6401:4020 data 80 00 (30 bytes)
    00 04 fe 01 00 01 00 1e 00 07 e1 3b 54 fd 64 00
    40 de 64 01 40 20 00 80 02 00 00 1a 80 00
IN  NNSE ACK (no NavNet reply follows for 0x4020) (12 bytes)
    00 84 01 fe 00 00 00 0c 00 07 fd 6a
```

### 15.3 NNSE retransmission, screenshot header, NNSE echo [HW]

```
OUT retransmission (opt 09) of a frame that got no ACK (29 bytes)
    00 04 fe 01 00 09 00 1d 00 04 22 ad 54 fd 64 00
    80 00 64 01 40 24 00 00 01 00 00 ff 00
IN  its ACK: opt 08 kept (12 bytes)
    00 84 01 fe 00 08 00 0c 00 04 fd 65
IN  screenshot header: 01, 22221 RLE bytes, 320x240, 16 bpp (43 bytes)
    00 04 01 fe 00 01 00 2b 05 80 61 47 54 fd 64 01
    40 24 64 00 80 00 ac 62 0f 00 00 1b 01 00 00 56
    cd 00 00 00 00 01 40 00 f0 10 00
OUT NNSE ECHO request 00 "hello" (18 bytes)
    00 03 fe 01 00 01 00 12 00 0c 2f 98 00 68 65 6c
    6c 6f
IN  NNSE ECHO reply 80 (arrives before the ACK) (13 bytes)
    00 03 01 fe 00 00 00 0d 06 25 77 cc 80
IN  NNSE ACK of the request (12 bytes)
    00 83 01 fe 00 00 00 0c 00 0c fd 66
```

### 15.4 NNSE file management [HW]

```
IN  DirEnumInit status FF 00 (30 bytes)
    00 04 01 fe 00 01 00 1e 05 5d 18 e7 54 fd 64 01
    40 60 64 00 80 00 00 ff 02 00 00 3b ff 00
IN  entry "School", folder, mtime 367 (50 bytes)
    00 04 01 fe 00 01 00 32 05 5e c4 b5 54 fd 64 01
    40 60 64 00 80 00 da c9 16 00 00 f3 10 00 13 53
    63 68 6f 6f 6c 00 00 00 00 00 00 00 00 00 01 6f
    01 00
IN  entry "themes.csv", 191 bytes, mtime 11 (52 bytes)
    00 04 01 fe 00 01 00 34 05 61 f6 15 54 fd 64 01
    40 60 64 00 80 00 c4 18 18 00 00 2e 10 00 15 74
    68 65 6d 65 73 2e 63 73 76 00 00 00 00 bf 00 00
    00 0b 00 00
IN  GetFile header: 03 01, 9 zero bytes, size 2085 (43 bytes)
    00 04 01 fe 00 01 00 2b 07 7c 32 a1 54 fd 64 01
    40 60 64 00 80 00 ae aa 0f 00 00 a1 03 01 00 00
    00 00 00 00 00 00 00 00 00 08 25
IN  status FF 0A (no such file) (30 bytes)
    00 04 01 fe 00 01 00 1e 07 72 0c be 54 fd 64 01
    40 60 64 00 80 00 0a ff 02 00 00 45 ff 0a
OUT DirEnumInit with an unpadded "/" (rejected) (31 bytes)
    00 04 fe 01 00 01 00 1f 00 05 37 99 54 fd 64 00
    80 00 64 01 40 60 db ca 03 00 00 e2 0d 2f 00
IN  status FF 0F (30 bytes)
    00 04 01 fe 00 01 00 1e 04 69 0a bd 54 fd 64 01
    40 60 64 00 80 00 0f ff 02 00 00 4a ff 0f
IN  unsolicited after GetFile: C801:8013 -> 6400:4060 data 02 (29 bytes)
    00 04 01 fe 00 01 00 1d 07 7f af 39 54 fd c8 01
    80 13 64 00 40 60 02 00 01 00 00 b4 02
IN  and its disconnect C801:40DE -> 6400:4060 data 80 13 (30 bytes)
    00 04 01 fe 00 01 00 1e 07 80 5d bc 54 fd c8 01
    40 de 64 00 40 60 13 80 02 00 00 d1 80 13
```

### 15.5 NNSE key press (Esc) [HW]

```
OUT key service 0x4042, first message 01 00 00 80 (32 bytes)
    00 04 fe 01 00 01 00 20 00 04 84 a9 54 fd 64 00
    80 00 64 01 40 42 99 d8 04 00 00 91 01 00 00 80
OUT key event Esc (1B 96 00) (54 bytes)
    00 04 fe 01 00 01 00 36 00 05 fb 27 54 fd 64 00
    80 00 64 01 40 42 55 63 1a 00 00 ee 00 00 00 00
    08 02 1b 00 96 00 00 00 00 00 00 00 00 00 00 00
    00 00 00 00 00 00
OUT disconnect from 0x4042 (30 bytes)
    00 04 fe 01 00 01 00 1e 00 06 e0 f8 54 fd 64 00
    40 de 64 01 40 42 00 80 02 00 00 3c 80 00
```

### 15.6 Classic framing (CX II in configuration 2) [HW-c2]

```
IN  address request 0000:4003 -> 0000:4003 seq 01, data 0F EC (18 bytes)
    54 fd 00 00 40 03 00 00 40 03 ec 0f 02 00 01 d5
    0f ec
OUT address assignment (not ACKed) (20 bytes)
    54 fd 64 00 40 03 64 01 40 03 13 43 04 00 01 fb
    64 01 ff 00
OUT device info 01, client 8001, seq 01 (17 bytes)
    54 fd 64 00 80 01 64 01 40 20 01 00 01 00 01 fe
    01
IN  ACK 00FF -> 8001 seq 01 data 40 20 (18 bytes)
    54 fd 64 01 00 ff 64 00 80 01 20 40 02 0a 01 07
    40 20
IN  (record 01 response, seq 01, not shown; host ACKs it and sends request 02, seq 02, not shown either)
IN  product name response 02 "TI-Nspire CX II CAS", seq 02 (37 bytes) [label corrected 2026-11-18, nspire-sim]
    54 fd 64 01 40 20 64 00 80 01 b7 0b 15 00 02 d4
    02 54 49 2d 4e 73 70 69 72 65 20 43 58 20 49 49
    20 43 41 53 00
OUT host ACK of a response: 00FF -> 4020, data 80 01 (18 bytes)
    54 fd 64 00 00 ff 64 01 40 20 01 80 02 0a 02 08
    80 01
OUT disconnect 40DE -> 4020 data 80 01, seq 04 (18 bytes)
    54 fd 64 00 40 de 64 01 40 20 01 80 02 00 04 1f
    80 01
IN  its ACK goes to the client ID: 00FF -> 8001 data 40 20 (18 bytes)
    54 fd 64 01 00 ff 64 00 80 01 20 40 02 0a 04 0a
    40 20
OUT request to a non-existent service 0x4999 (17 bytes)
    54 fd 64 00 80 04 64 01 49 99 00 00 01 00 16 97
    00
IN  NACK: 00D3 -> 8004 data 49 99 (18 bytes)
    54 fd 64 01 00 d3 64 00 80 04 99 49 02 0a 16 75
    49 99
IN  unsolicited after GetFile: 6401:8000 -> 6400:4060 data 02 (17 bytes)
    54 fd 64 01 80 00 64 00 40 60 02 00 01 00 1a 57
    02
OUT host NACK (no such host service) (18 bytes)
    54 fd 64 00 00 d3 64 01 80 00 60 40 02 0a 1a 33
    40 60
IN  device disconnect 40DE -> 4060 data 80 00 (18 bytes)
    54 fd 64 01 40 de 64 00 40 60 00 80 02 00 1b 75
    80 00
OUT host ACK, addressed to client 8000 (18 bytes)
    54 fd 64 00 00 ff 64 01 80 00 60 40 02 0a 1b 60
    40 60
```

## 16. Sources

Facts were taken from these sources and re-described; no code was copied (libnspire, tilibs and Firebird are
GPL, this project is MIT).

| Tag            | Source                                                                                                                                                                                                                                                         |
|----------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| hackspire      | Hackspire wiki, "USB Protocol", "Connectivity", "NAND Memory Layout", "Developer Unit": <https://hackspire.org/USB_Protocol/>, source <https://github.com/beyond-ndless/hackspire.org> (`wiki/os/*.md`)                                                        |
| libnspire      | Fabian Vogt's libnspire, <https://github.com/Vogtinator/libnspire> at 7d7d962 (2022-11-26): `src/packet.c`, `cx2.cpp`, `data.c`, `init.c`, `usb.c`, `services/*.c`; commits 2a5b5f3, 94dea94, 6752e98, 68825f0, a6e4240, 8df6f37, 7649e3c                      |
| libnspire fork | lights0123's fork vendored in the `libnspire-sys` 0.3.4 crate (n-link, the `nspire` tool on this machine)                                                                                                                                                      |
| tilibs         | libticalcs2 / libticables2, <https://github.com/debrouxl/tilibs>: `libticalcs/trunk/src/nsp_rpkt.cc`, `nsp_vpkt.cc`, `nsp_cmd.cc`, `calc_nsp.cc`, `keysnsp.h`, `screen.cc`, `error.cc`, `tests/torture_ticalcs.cc`; `libticables/trunk/src/linux/link_usb1.cc` |
| Firebird       | <https://github.com/nspire-emus/firebird>: `core/usblink.c` (classic host side), `core/usblink_cx2.cpp` (NNSE host side)                                                                                                                                       |
| n-link         | <https://github.com/lights0123/n-link> (front end over libnspire; last commit 2021-11-13)                                                                                                                                                                      |
| usb.ids        | Linux USB ID database (`/usr/share/hwdata/usb.ids`), vendor 0451                                                                                                                                                                                               |
| TI webconn     | TI-Nspire CX II Connect, <https://nspireconnect.ti.com/nsc/> (6.3.0.7): `assets/library/webconnapi.min.js` (WebUSB calls) and printable strings of `assets/library/webconn.wasm` (names and log formats only; not disassembled)                                |
| TI docs        | TI knowledge base 29430 (OS extensions per model); TI-Nspire guidebook "Performing the OS update" (CX II extensions)                                                                                                                                           |
| HW             | probes against the CX II-T CAS on 2026-11-17 (configurations 1 and 2); raw logs kept outside the repository                                                                                                                                                    |
