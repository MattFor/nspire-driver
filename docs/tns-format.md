# TI-Nspire document format (`.tns`)

Specification of the TI-Nspire document container, detailed enough to write a read-only previewer and a
writer (Python program, Notes, Lua) from this file alone. The container, encryption and TIXC layers are the
same in every sample, from an OS 1.x document to CX II documents saved by OS 6.0.3; only the XML vocabulary
grew.

Every fact carries a marker:

| Marker           | Meaning                                                                                                                                                          |
|------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| **[files]**      | verified on the 20 sample documents described below with an independent probe decoder/encoder (byte-exact or CRC-exact, see [§8.6](#86-round-trip-verification)) |
| **[src: X]**     | taken from source X ([§13](#13-sources-and-licences)); not re-checked here                                                                                       |
| **[inferred]**   | our reading of the evidence; treat it as a hypothesis                                                                                                            |
| **[HW-pending]** | must still be checked on a handheld                                                                                                                              |
| **[HW]**         | verified on a CX II-T CAS with OS 6.4.0.74 ([§8.7](#87-hardware-results))                                                                                        |
| **[TI]**         | seen in documents saved by TI-Nspire CX CAS Student Software 6.3.0.119 on 2026-11-28, built one change at a time and compared (the observed corpus, below)       |

Sample corpus (2026-11-17), 20 distinct documents: 10 from the documents folder of TI's desktop software (TI's PyLib modules,
MyLib libraries, the Stopwatch widget, _Getting Started_ and _Getting Started Python_; the folder holds 8 more
byte-identical copies) and 10 read from a TI-Nspire CX II CAS on OS 6.4.0.74 (`Playground.tns` and documents
in `/Tools`, `/Guides`). They were written by TI desktop software 3.6 to 6.0.3 and by handhelds on OS 3.2 to
5.3.2, plus older files without a version stamp; Luna 2.1 output built locally was used for comparison. All
80 entries decode, and every one (53 of them method 13 XML) matches the CRC-32 in the container.

Observed corpus (2026-11-28, **[TI]**): documents built in TI-Nspire CX CAS Student Software 6.3.0.119 under
Wine, one feature or option per document or page, saved by TI and decoded (Nspire Desktop's
`_study/corpus-observed/`, not in any repository). Facts from it are in §6.2 (Finance Solver), §6.3 (page
layouts), §7.1 (Notes) and §7.3 (Python).

Hex is `0x1234` in prose and space-separated bytes in dumps. All multi-byte integers are **little-endian**
(ZIP convention), including the counter in the cipher.

## Contents

1. [Layering](#1-layering)
2. [Outer container](#2-outer-container)
3. [Method 13: encrypted XML entries](#3-method-13-encrypted-xml-entries)
4. [TIXC0100: XML token stream](#4-tixc0100-xml-token-stream)
5. [Document.xml](#5-documentxml)
6. [ProblemN.xml: problems, variables, pages](#6-problemnxml-problems-variables-pages)
7. [Page types](#7-page-types)
8. [Writing documents](#8-writing-documents)
9. [Previewer: what can be shown](#9-previewer-what-can-be-shown)
10. [Worked examples](#10-worked-examples)
11. [Related containers](#11-related-containers)
12. [Open questions](#12-open-questions)
13. [Sources and licences](#13-sources-and-licences)

## 1. Layering

```
 .tns file                       ZIP with 2 signatures replaced                         §2
 ├─ Document.xml   method 13 ─┐
 ├─ Problem1.xml   method 13 ─┼─ 40-byte TIEN header (3DES-ECB, fixed key)             §3.2
 ├─ ProblemN.xml   method 13 ─┘   body: 3DES counter-mode XOR (per-entry key)          §3.4
 │                                  raw DEFLATE                                         §3.5
 │                                    TIXC0100 token stream                             §4
 │                                      UTF-8 XML (doc / prob)                          §5, §6, §7
 ├─ hello.py, *.pyt, *.mpy  method 8 (raw DEFLATE, plain bytes)                        §7.3
 └─ <32 hex>.BMP            method 8                                                    §7.12
```

Only entries whose name ends in `.xml` use method 13. Everything else is an ordinary deflated ZIP member
**[files]** **[src: Luna]**.

## 2. Outer container

### 2.1 Layout

A `.tns` file is a ZIP archive with two signatures replaced **[files]** **[src: hackspire TNS_File_Format]**:

| ZIP record                      | ZIP signature          | `.tns` signature                                            |
|---------------------------------|------------------------|-------------------------------------------------------------|
| first local file header         | `PK\x03\x04` (4 bytes) | `*TIMLP` + 4 ASCII hex digits, e.g. `*TIMLP0500` (10 bytes) |
| further local file headers      | `PK\x03\x04`           | unchanged                                                   |
| central directory headers       | `PK\x01\x02`           | unchanged                                                   |
| end of central directory (EOCD) | `PK\x05\x06`           | `TIPD`                                                      |

Everything after a signature has the standard ZIP layout. All offsets (central directory offset in the EOCD,
local header offsets in the central directory) are **absolute file offsets that include the 10-byte first
signature** **[files]** (TI and Luna alike). Converting to a normal ZIP therefore means: replace the first 10
bytes with `PK\x03\x04`, subtract 6 from every non-zero local header offset and from the central directory
offset, and replace `TIPD` with `PK\x05\x06` **[src: hackspire]** **[files]**. A tolerant reader may also
accept a plain `PK\x03\x04` first header (pre-OS-1.2 documents were plain ZIPs **[src: hackspire]**) and may
retry an offset with ±6 when the record at the stated offset has the wrong signature **[src: rust-tns]**.

### 2.2 Local file header

```
off  size  field                 TI value                      notes
0    10    "*TIMLP" + version    first entry only              else "PK\x03\x04" (4 bytes; later offsets shift by -6)
10   2     version needed        20 (0x0014)
12   2     flags                 0                             no data descriptor, no ZIP encryption, no UTF-8 flag
14   2     method                13 (XML) or 8 (others)        0 (stored) is valid ZIP; OS support unknown
16   2     DOS time              save time                     Luna writes 0
18   2     DOS date              save date                     Luna writes 0x0020
20   4     CRC-32                see §2.5
24   4     compressed size       bytes of payload              method 13: 40 + deflated length
28   4     uncompressed size     see §2.5
32   2     name length
34   2     extra length          0
36   n     name                  ASCII
36+n       payload
```

All values in the TI column are constant across the corpus (80 entries) **[files]**.

### 2.3 Central directory and `TIPD`

Central directory header (`PK\x01\x02`, 46 bytes + name): version made by `0x0014`, version needed 20,
flags 0, method, time, date, CRC, sizes and name length copied from the local header, extra length 0, comment
length 0, disk 0, **internal attributes 1, external attributes 0x20**, local header offset **[files]**. Luna
writes made-by 0, internal 0 (1 for non-XML) and external 0, and its documents open, so the calculator does
not check these **[src: Luna, issue #34 hardware report]**.

`TIPD` record: the standard 22-byte EOCD body with signature `TIPD`: disk 0, CD disk 0, entries on disk,
total entries, CD size, CD offset, comment length 0. Nothing follows it **[files]**.

### 2.4 Document version (`*TIMLPxxyy`)

The 4 characters after `*TIMLP` are a 16-bit document format version written as 4 uppercase hex digits,
major byte then minor byte (`0500` = 5.0) **[src: Vogtinator in Luna issue #11, from OS code]**. An OS that
does not know a version refuses the document with "You must update your software to the latest version to
view this document" (OS 3.1.0 refused 0700, accepted 0500) **[src: Luna issue #10]**.

Versions in the corpus **[files]**:

| Version | Written by (swver in Document.xml)                            | Content                                  |
|---------|---------------------------------------------------------------|------------------------------------------|
| `0120`  | OS 1.x era (no `properties`, numeric `lang`)                  | Notes ver 1.0, Graphs, Calculator        |
| `0400`  | unknown (no `properties`)                                     | TI-Basic library                         |
| `0500`  | unknown (no `properties`); **Luna** for `.lua`, `.py`, `.xml` | Notes                                    |
| `0501`  | handheld 3.2.0 CAS                                            | Program Editor, Lists & Spreadsheet      |
| `0600`  | desktop 5.0.0 CE CAS                                          | Lua widget                               |
| `0601`  | desktop 3.6, 4.0, 4.5, 5.0, 6.0.3; handheld 5.3.2             | mixed, incl. Question, Data & Statistics |
| `0700`  | desktop 4.2 TE; **Luna** when a `.bmp` is added               | Lua + BMP images                         |
| `0900`  | handheld 5.3.2 CAS                                            | Python editor + shell                    |
| `0901`  | desktop 5.3 and 6.0.3                                         | Python editor, PyLib modules             |
| `0905`  | desktop 5.3.2 (debug build)                                   | PyLib `ti_hub`                           |

The version tracks the features the content needs, not the saving OS (a 5.3.2 handheld wrote both `0601`
and `0900`) **[inferred]**. Luna's Python documents carry `0500` and open on CX II handhelds
**[src: Luna PR #22 and issue #15; TI-Planet's Project Builder uses Luna]**. A writer should use `0500` for Python, Notes and
Lua, and `0700` only when it adds BMP images **[src: Luna]**.

### 2.5 Checksums and sizes

| Method              | CRC-32 field                                                                                                                            | uncompressed size field            |
|---------------------|-----------------------------------------------------------------------------------------------------------------------------------------|------------------------------------|
| 8, 0                | CRC-32 (ZIP polynomial) of the expanded bytes                                                                                           | expanded length                    |
| 13, TI convention   | CRC-32 of the **final XML** (the output of [§4](#4-tixc0100-xml-token-stream), starting with `<?xml version="1.0" encoding="UTF-8" ?>`) | final XML length                   |
| 13, Luna convention | CRC-32 of the stored payload (40-byte header + ciphertext)                                                                              | payload length (= compressed size) |

Every TI-written entry follows the TI convention **[files]**. Luna's convention also opens on the handheld
(CX II OS 6.2.0.333) **[src: Luna issues #34/#35, hardware-tested]**, so the OS does not verify method 13
CRCs or sizes against the expanded XML. A reader therefore must not trust the uncompressed size of a method
13 entry for allocation, and should report rather than reject a mismatch. A writer should use the TI
convention. There is no signature, MAC or hash over the document anywhere in the file **[files]** (the
`TIPD` name notwithstanding).

### 2.6 Entries

- Order: `Document.xml` first (it carries the `*TIMLP` header), then `Problem1.xml` … `ProblemN.xml` in
  order, then attachments **[files]**. Luna also requires Document.xml first **[src: Luna]**.
- `N` equals `<nps>` in Document.xml; documents with 1, 2, 5 and 8 problems are in the corpus **[files]**.
- Attachments seen: `name.py` (Python source), `name.pyt` (Python working copy), `name.mpy` (compiled
  MicroPython), `<32 uppercase hex>.BMP` (images) **[files]**. All method 8.
- Names are flat (no directories) and ASCII in the corpus. A reader must still reject absolute names, `..`,
  `\`, `:` and control characters if it ever writes entries to disk **[src: rust-tns]**.
- Adding, removing or renaming entries of an existing document makes old OSes report an error
  **[src: hackspire Document_management]**: entries referenced by the XML must exist **[inferred]**.

## 3. Method 13: encrypted XML entries

### 3.1 Pipeline

```
payload  = header[40] || body
header   --3DES-ECB decrypt with the fixed header key-->  "TIEN0100" | period | seed | key material | 000000
body     --XOR with 3DES-CTR keystream (per-entry key)-->  raw DEFLATE stream
DEFLATE  --inflate (wbits -15, no zlib header)-->           TIXC0100 stream (§4)
```

**[files]** (all 53 method 13 entries in the corpus) **[src: TnsTools REVERSE_NOTES, Luna doccrypt()]**

### 3.2 The 40-byte `TIEN` header

The first 40 bytes of the payload are five 8-byte blocks encrypted independently with 3DES-ECB (EDE, three
independent keys K1|K2|K3, standard DES key order) under a **fixed 24-byte header key**. Decrypted:

```
off  size  field          observed
0    8     magic          "TIEN0100"
8    4     period         0x00000400 (u32 LE; the counter wraps every 0x400 blocks = 8 KiB)
12   4     seed           u32 LE, random per entry in TI files
16   21    key material   three 7-byte packed DES keys (§3.3)
37   3     padding        00 00 00
```

Because the first plaintext block is always `TIEN0100`, the first ciphertext block of every method 13
payload is the constant `0f ce d8 d2 81 06 86 5b`; this is the "magic number" noted on hackspire's TNS page
**[files]**.

The header key is public knowledge (published in TnsTools, MIT, 2026-05, and copied into rust-tns and
tns-tool-wasm) **[src: TnsTools]**:

```
79 c4 e0 f4 5e ef 7a 5b  70 13 7a 57 c2 fd 3d 2c  c2 70 7c c1 ad 2f 15 75
```

It is independently confirmed here: decrypting Luna's fixed header (MPL-1.1, 2011, [§3.6](#36-writing-without-the-header-key))
with it yields exactly Luna's three DES keys and its counter base, and it decrypts every TI document in the
corpus **[files]**. See [§3.7](#37-legal-notes) before shipping it.

### 3.3 Key material to DES keys

Each 7-byte group is 56 key bits, big-endian. Split it into eight 7-bit groups, most significant first;
each output byte is `group << 1` with bit 0 set to odd parity (DES ignores the parity bit, so any value
there works) **[files]** **[src: TnsTools]**. The three resulting 8-byte keys are K1, K2, K3 of a 3DES-EDE
key. Example: `30 79 58 c2 83 7e 9e` → `31 3d 57 19 29 1a fb 3d` (with parity bits).

### 3.4 Body keystream

For the body (the payload after the 40 header bytes), block `i` (0-based, 8 bytes each):

```
counter_i   = 00 00 00 00 || u32le(seed + (i mod period))      (addition mod 2^32)
keystream_i = 3DES-ECB-encrypt(K1|K2|K3, counter_i)
plain[8i .. 8i+8] = body[8i .. 8i+8] XOR keystream_i                  last block may be partial
```

Encryption and decryption are the same operation. The `mod period` wrap is real: bodies longer than 8 KiB
(up to 35 KB in the corpus, expanding to 633 KB of XML) only decode with it **[files]**
**[src: Luna doccrypt(), wraps at 1024]**.

### 3.5 DEFLATE

The plaintext body is a raw DEFLATE stream (RFC 1951, no zlib/gzip wrapper). TI's desktop software and
handhelds since OS 3.2 produce exactly zlib's output for level 6 (default), memLevel 8, windowBits −15,
default strategy: the corpus rebuilds byte-identically with those parameters except two old documents
(`0400`, `0500`) made by another deflater **[files]**. Readers must accept any valid raw DEFLATE stream;
writers may use any level **[src: Luna uses level −1, TnsTools level 9]**.

### 3.6 Writing without the header key

A writer never needs the header key: any valid (header, keys, seed) triple can be reused for every entry of
every document, because the OS decrypts each header to learn its keys. Luna does exactly this with one
fixed triple **[src: Luna luna.c]**, verified here by decryption **[files]**:

```
header (40 bytes, constant)
  0f ce d8 d2 81 06 86 5b  99 dd a2 3d d9 e9 4b d4  31 bb 50 b6 4d b3 29 24
  70 60 49 38 1c 30 f8 99  00 4b 92 64 e4 58 e6 bc
decrypts to: "TIEN0100", period 0x400, seed 0x6fe21307,
  K1 = 16 a7 a7 32 68 a7 ba 73
  K2 = d9 a8 86 a4 34 45 94 10
  K3 = 3d 80 8c b5 df b3 80 6b
```

Payload for a method 13 entry = these 40 bytes || (raw-deflated TIXC XOR keystream(K1..K3, seed 0x6fe21307)).
Reusing one keystream for several entries is harmless here: the encryption protects nothing.

### 3.7 Legal notes

- The TIXC encoding was described by TI in US patent application **US 2009/0055395 A1** ("Method and
  Apparatus for XML Data Processing", filed 2008-08-25, inventors Jenks and Zhang, assignee Texas
  Instruments). It was **abandoned on 2011-08-04** for failure to respond to an office action and no patent
  was granted **[src: Google Patents record]**. Older forum warnings about a "TI patent on XML compression"
  (Omnimaga, TI-Planet) predate the abandonment.
- Writing documents needs only the Luna triple ([§3.6](#36-writing-without-the-header-key)), published under
  MPL-1.1 since 2011. Constants are facts and Luna's code is not needed to use them.
- Reading TI-made documents needs the header key ([§3.2](#32-the-40-byte-tien-header)). Luna's maintainers
  keep it out of Luna on purpose: they consider shipping it in public code "a very grey area" because the
  same key also strips the password protection of commercial documents (the password is stored base64 in
  plaintext inside the decrypted document), which may count as circumvention under anti-circumvention laws
  **[src: Vogtinator and adriweb in Luna issues #31, #32]**. TnsTools (MIT) and rust-tns (MPL) publish it
  anyway. The project owner decided (2026-11-17) that `nspire-tns` embeds it, so reading works out of the
  box; the previewer still refuses password-protected documents ([§9](#9-previewer-what-can-be-shown)).

## 4. TIXC0100: XML token stream

TIXC replaces the XML declaration with a short header, encodes repeated element names as dictionary
references and packs text with nibble tables. A document written with no compression at all (literal tags,
literal text, only the header and Unicode escapes) is valid TIXC and opens on the handheld
**[src: Vogtinator and Legimet in Luna issue #29]**. TI's own streams use every feature below except
attribute references and the `<name` + `0x0E` form **[files]**.

### 4.1 Header

```
"TIXC0100-" <xml version> "?>"          in every file: "TIXC0100-1.0?>"
```

The decoder outputs the declaration `<?xml version="1.0" encoding="UTF-8" ?>` (with the space before `?>`)
followed by the expanded root element. `TIXC0100` is the scheme version 1.00 **[files]**
**[src: US 2009/0055395]**.

### 4.2 Grammar

Two dictionaries of up to 256 names each: tags `T` and attribute names `A`, both empty at the start.

**Content state** (after the header, and after the `>` of a start tag or a close tag):

| Bytes               | Meaning                                                                                                                                                      |
|---------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `<` name            | literal start tag; `name` is appended to `T` if `len(T) < 256`, also when it is already in `T` **[src: Luna, TnsTools, Luna PR #35]**; continue in tag state |
| `0x0C` idx          | start tag `<T[idx]`; continue in tag state, with the implicit-`>` rule below                                                                                 |
| `0x0E` idx          | close tag `</T[idx]>`                                                                                                                                        |
| `</` name `>`       | literal close tag (used by TI when `T` is full)                                                                                                              |
| `<![CDATA[` … `]]>` | CDATA section, every byte copied verbatim up to the first `]]>`; contents are raw UTF-8, **not** TIXC text                                                   |
| anything else       | text (§4.3), up to the next `<`, `0x0C` or `0x0E` that is not inside a multi-byte text code                                                                  |

A name runs until one of `0x0E 0x0F 0x20 / >`. Names in the corpus are ASCII, at most 34 bytes.

**Tag state** (after a start-tag name):

| Bytes                                 | Meaning                                                                                                                                                                                  |
|---------------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `0x20` attr `="` value `"`            | literal attribute; `attr` is appended to `A` (if `len(A) < 256`); exactly one space, no spaces in `attr`; `value` is TIXC text ending at a `"` that is not inside a multi-byte text code |
| `0x0F` idx value `"`                  | attribute `A[idx]="value"` (the opening quote is implicit); never emitted by TI **[src: TnsTools decoder]**                                                                              |
| `>`                                   | end of start tag, back to content state                                                                                                                                                  |
| `/>`                                  | empty element `<name …/>`; the name still occupies a `T` slot                                                                                                                            |
| `0x0E` idx right after a literal name | `<name></T[idx]>`; never emitted by TI **[src: TnsTools decoder]**                                                                                                                       |

**Implicit `>`**: after `0x0C idx`, if the next byte is not `0x20`, `0x0F` or `/>`, the decoder emits `>`
itself and that byte is the first byte of the content. So a referenced start tag without attributes must not
be followed by an explicit `>` (it would become text), and its content must not start with a space or `/`
**[src: TnsTools REVERSE_NOTES, tns-tool-wasm decoder]**. A referenced start tag _with_ attributes ends with
an explicit `>` as usual **[files]**.

Token counts in the corpus **[files]**: literal start tags 3161, referenced start tags 9384 (1171 with
attributes), referenced close tags 12122, literal close tags 356, literal attributes 3612, **attribute
references 0**, empty elements `/>` 67, CDATA 4. Whitespace between elements never occurs **[files]**: a
writer must emit compact XML, because whitespace there would become text content.

Do not emit `0x0F`: TI's desktop expander (phoenix.dll) was observed to truncate the output at a repeated
attribute reference **[src: TnsTools, rust-tns]**, and TI's own encoder never uses it **[files]**.

### 4.3 Text

Text appears in element content and attribute values. It is the XML text **as escaped in the XML**: `&lt;`,
`&amp;`, `&quot;`, `&#13;` and so on stay literal ASCII; the XML layer is not touched **[files]**.

| Lead byte                                                    | Length | Meaning                                                                          |
|--------------------------------------------------------------|--------|----------------------------------------------------------------------------------|
| `0x09 0x0A 0x0D`, `0x20`–`0x7E`                              | 1      | literal ASCII                                                                    |
| `0x00`–`0x07`                                                | 2      | `U+0080`–`U+07FF`: code point = `((lead & 7) << 8) + next`                       |
| `0x08`                                                       | 4      | `U+10000`–`U+FFFFFF`: code point = next 3 bytes, big-endian                      |
| `0x0B`                                                       | 5      | code point = next 4 bytes; beyond Unicode, reject [src: US 2009/0055395]         |
| `0x80`–`0x8F`                                                | 1 + 2n | `n = (lead & 0x0F) + 1` characters in `U+0800`–`U+FFFF`, each 2 bytes big-endian |
| `0xA0`–`0xAF`                                                | run    | packed run, letter table                                                         |
| `0xF0`–`0xFF`                                                | run    | packed run, math table                                                           |
| `0x0C 0x0E 0x0F`                                             |        | structural, never text                                                           |
| `0x10`–`0x1F` (others), `0x7F`, `0x90`–`0x9F`, `0xB0`–`0xEF` |        | reserved (tables B–E in the patent); not seen; reject                            |

**Packed runs.** A run is a sequence of 4-bit codes: the low nibble of the lead byte, then the high and low
nibble of each following byte. Each table has 32 entries: codes 0–15 index the first half, two codes are
control codes, and a SHIFT makes the next code index the second half (16 + code).

```
shifted = false
for each code c:
    if shifted:        emit table[16 + c]; shifted = false        (all 16 values are characters here)
    elif c == END:     stop; if c was a high nibble, the low nibble of that byte is ignored
    elif c == SHIFT:   shifted = true
    else:              emit table[c]
the byte after the one holding END is ordinary text again
```

Letter table (lead `0xA_`, END = `0xA`, SHIFT = `0xF`):

```
code   0 1 2 3 4 5 6 7 8 9 A   B C D E F
first  ␠ e t a i o n s r h END l c d u SHIFT
second m f p g y b w v k x q   j z , . '
```

Math table (lead `0xF_`, END = `0xF`, SHIFT = `0xA`):

```
code   0 1 2 3 4 5 6 7 8 9 A     B       C D E       F
first  0 1 2 3 4 5 6 7 8 9 SHIFT U+2212  , . U+F000  END
second x ; ␠ ( ) { } [ ] ^ +     -       / * "))"    "]["
```

`U+2212` is the minus sign TI uses for negation; `U+F000` is TI's EE (×10^) character; second-half codes
`E` and `F` emit two characters each **[files]** **[src: TnsTools, US 2009/0055395]**.

### 4.4 Test vectors

All taken from or checked against real streams **[files]**:

| Bytes                        | Text                                            |
|------------------------------|-------------------------------------------------|
| `a8 5f 5b 1f 0a`             | `roblem` (`urn:TI.P` + this = `urn:TI.Problem`) |
| `a9 47 0a`                   | `his `                                          |
| `a0 d1 f5 ef 30 aa`          | `debug`                                         |
| `a0 aa`                      | ` ` (END in a high nibble; low nibble ignored)  |
| `f1 00 00 ff`                | `10000`                                         |
| `f5 d3 d0 d0 a2 ff`          | `5.3.0.0 `                                      |
| `fa 51 c2 c3 d4 56 c7 a6 ff` | `{1,2,3.456,7}`                                 |
| `f1 25 d0 00 00 0f`          | `125.000000` (END in a low nibble)              |
| `fb ff`                      | `−` (U+2212)                                    |
| `fa 0e ff`                   | `x` U+F000                                      |
| `00 e9`                      | `é`                                             |
| `81 22 11 22 2b`             | `∑∫`                                            |
| `08 01 f6 00`                | U+1F600                                         |

### 4.5 Encoding rules for writers

The safe subset, sufficient for any document **[src: Luna, issues #29/#34]** **[files: decoder round trip]**:

1. Header `TIXC0100-1.0?>`; drop the XML declaration and any BOM from the input.
2. Every start tag literal: `<name`, then ` attr="value"` per attribute, then `>` or `/>`. Keep a list of
   the literal names in order, capped at 256 entries, duplicates included.
3. Close tag: `0x0E` + the index of the **first** occurrence of that name in the list, if present; else the
   literal `</name>`. With no repeated element names (true for the minimal documents in §8) this is
   unambiguous. For documents with repeated names prefer TI's form: `0x0C idx` for every repeat, so the
   dictionary never holds duplicates (watch the implicit-`>` rule).
4. Text and attribute values: ASCII 0x20–0x7E, tab, LF, CR literal; U+0080–U+07FF as `0x00..0x07` 2-byte
   form; U+0800–U+FFFF as `0x80 hi lo`; above U+FFFF as `0x08 b2 b1 b0`. No packed runs needed.
5. CDATA verbatim, raw UTF-8 inside (escaping inside CDATA breaks the document: "An error was found in the
   format of this document" on OS 6.2.0.333 **[src: Luna issue #34]**).
6. No comments, DOCTYPE, processing instructions or whitespace between elements.
7. Check the output by decoding it and comparing with the input XML.

### 4.6 Reader robustness

The input is untrusted. Bound every index (`idx < len(T)`, `idx < len(A)`), every multi-byte text code and every
packed run against the end of the stream; cap the inflated size (method 13 sizes are unreliable, §2.5); cap
dictionary growth at 256; reject reserved text bytes; then parse the expanded XML with a non-validating
parser that refuses DTDs and entity declarations.

## 5. Document.xml

Root `<doc ver="1.0">`. Element order as TI writes it **[files]** (20 documents):

| Element               | Content                                                                                                  | Notes                                                                                                                                                                                     |
|-----------------------|----------------------------------------------------------------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `properties`          | `product`, `platform`, `swver`, `date`                                                                   | absent in `0120`–`0500` and Luna documents                                                                                                                                                |
| `properties/product`  | 15, 16, 28, 0                                                                                            | [inferred] 15 = CAS, 16 = numeric, 28 = CX II era, 0 = TI debug build                                                                                                                     |
| `properties/platform` | 1, 2, 4                                                                                                  | [inferred] 1 = handheld, 2 = desktop Windows, 4 = TI debug build                                                                                                                          |
| `properties/swver`    | e.g. `6.0.3.374 CE CAS Win `, `5.3.2.129 CAS `                                                           | saving software, trailing space; the only OS version recorded                                                                                                                             |
| `properties/date`     | `2021-6-28`, `2017-6-0`, `0-0-0`                                                                         | `Y-M-D`, no zero padding, day may be 0                                                                                                                                                    |
| `settings`            | document settings (below)                                                                                |                                                                                                                                                                                           |
| `cardIntendedData`    | `cardIntendedWidth` 320/640, `cardIntendedHeight` 217/434, `cardIntendedDensity` 125.000000 / 131.958755 | page size in pixels the content was laid out for; 320×217 is the handheld page area. **Required**: without it, Run in the Python editor hangs the handheld ([§8.7](#87-hardware-results)) |
| `rights`              | empty, or `copyright` (author, year, owner, comments) / `publicdomain` (author, comments) entries        |                                                                                                                                                                                           |
| `nps`                 | number of problems                                                                                       | must match the ProblemN.xml entries                                                                                                                                                       |
| `imgsize`             | 0 without images                                                                                         | not equal to the BMP sizes; meaning unknown                                                                                                                                               |

`settings` children (TI names; values seen): `assessmentMode` 0/1, `lastview` 0/1, `readOnlyMode` 0/1,
`lang` (`en`, `en_GB`, `fr`; `1` in OS 1.x), `dfmt`, `tfmt`, `curr`, `expf`, `ddig` (display digits: 1, 7,
13), `angf` (angle: 1, 2), `exapp` (auto/exact: 1–3), `cplxf` (complex format: 1, 2, 4), `unit`, `casAndExactMode`
(1, 2), `vectf`, `base`, `gg_ddig`, `gg_graphang`, `gg_geomang`, `gg_axisendv`, `gg_tooltipfunman`,
`gg_autopoi`, `gg_calcmenu`, `gg_integerangles`, `gg_grid`, `gg_autolabeling`, `ds_dispdig`, `ds_diagnostics`,
`gg_hideplotlabels`, `boldnessFactor` (0–200), `examCode`, and `devfontsize` in OS 1.x **[files]**. They mirror
the File > Settings dialog **[src: hackspire Document_management]**; exact enumerations are **[inferred]** from
the names.

There is no title element: the document name is the file name. There is no CAS flag in the format beyond
`product` and the `casAndExactMode` setting **[inferred]**.

## 6. ProblemN.xml: problems, variables, pages

### 6.1 Problem

```xml
<prob xmlns="urn:TI.Problem" ver="1.0" pbname="">
  <sym> … variables … </sym>
  <card …> … page 1 … </card>
  <card …> … page 2 … </card>
</prob>
```

A problem is a variable scope: pages of one problem share variables, pages of different problems do not
**[src: Luna PR #35 hardware test]**. The handheld numbers pages _problem.page_ (1.1, 1.2, 2.1, …) in card
order **[inferred]**. `pbname` is the problem name (empty in the corpus).

### 6.2 Variables (`sym`)

Each variable is `<e t="T" f="F" c="0"><n>name</n><p>params</p><v>value</v></e>` (`c` and `p` optional)
**[files]**. Values are linear TI math text ([§7.13](#713-math-expressions)).

| `t` | Type     | Example `v`                                         |
|-----|----------|-----------------------------------------------------|
| 1   | list     | `{1,2,3.456,7}`                                     |
| 2   | matrix   | `[["Title","Quadratic Regression"]["RegEqn",…]]`    |
| 3   | number   | `72.`                                               |
| 5   | string   | `"0.927791"` (quotes included, escaped as `&quot;`) |
| 6   | function | `Func&#13;:…&#13;:EndFunc`, parameters in `p`       |
| 7   | program  | `Prgm&#13;:…&#13;:EndPrgm`, parameters in `p`       |

`f` flags seen: 0 (plain), 65536 = 0x10000 (`LibPub`, library public), 196608 = 0x30000 (`LibPriv`),
256 (internal hidden variables), 2, 262144 = 0x40000 (DataQuest run lists) **[files]**; the bit meanings are
**[inferred]**. Type numbers 1, 3, 5, 6 match hackspire **[src: hackspire Document_management]**. Program
lines are separated by CR + `:` (`&#13;:` in XML) **[files]**.

Finance Solver (Calculator, `Finance ▸ Finance Solver...`) **[TI]**: every calculation stores eight numbers in
the problem's `sym`, in name order, all `t="3" f="0" c="0"`: `tvm.cpy`, `tvm.fv`, `tvm.i`, `tvm.n`, `tvm.pmt`,
`tvm.pmtat`, `tvm.ppy`, `tvm.pv`. Values keep the form they had in the dialog: typed numbers as typed (`60`,
`5`, `20000`), untouched defaults `0.`, spin fields `1`, the solved value at full precision with U+2212
(`−1056.5636905448`); `tvm.pmtat` is `0` for `END` (`BEGIN` was not saved). Example: N 60, I(%) 5, PV 20000,
solved for Pmt:

```xml
<sym><e t="3" f="0" c="0"><n>tvm.cpy</n><v>1</v></e><e t="3" f="0" c="0"><n>tvm.fv</n><v>0.</v></e>
<e t="3" f="0" c="0"><n>tvm.i</n><v>5</v></e><e t="3" f="0" c="0"><n>tvm.n</n><v>60</v></e>
<e t="3" f="0" c="0"><n>tvm.pmt</n><v>−1056.5636905448</v></e><e t="3" f="0" c="0"><n>tvm.pmtat</n><v>0</v></e>
<e t="3" f="0" c="0"><n>tvm.ppy</n><v>1</v></e><e t="3" f="0" c="0"><n>tvm.pv</n><v>20000</v></e></sym>
```

(line breaks added; TI writes the elements without whitespace).

### 6.3 Pages (`card`)

```xml
<card clay="0" h1="10000" h2="10000" w1="10000" w2="10000">
  <isDummyCard>0</isDummyCard>      absent in some older documents
  <flag>0</flag>
  <wdgt xmlns:pfx="urn:TI.App" type="TI.App" ver="1.0"> … </wdgt>     one per pane
</card>
```

`clay` is the page layout: 0 = one pane (one `wdgt`), 2 = split page with two `wdgt` children **[files]**.
`h1 h2 w1 w2` are pane proportions in 1/10000 (`10000` = full; a split page had `h1=5921 w1=9500`)
**[inferred]**.

All eight layouts of the desktop's Edit ▸ Page Layout ▸ Select Layout, saved by TI 6.3 with default sizes
**[TI]** (picture N of that menu is `clay` N − 1; the page's existing application stayed in the top or left
pane and its `wdgt` came first; TI places the children clockwise from the top left pane, seen 2026-12-05):

| `clay` | Panes                                   | `h1`  | `h2`  | `w1`  | `w2`  |
|--------|-----------------------------------------|-------|-------|-------|-------|
| 0      | one                                     | 10000 | 10000 | 10000 | 10000 |
| 1      | two side by side                        | 10000 | 10000 | 5000  | 5000  |
| 2      | two one above the other                 | 5000  | 5000  | 10000 | 10000 |
| 3      | wide pane on top, two below             | 5000  | 5000  | 10000 | 5000  |
| 4      | two on top, wide pane below             | 5000  | 5000  | 5000  | 10000 |
| 5      | tall pane on the right, two on the left | 5000  | 10000 | 5000  | 5000  |
| 6      | tall pane on the left, two on the right | 10000 | 5000  | 5000  | 5000  |
| 7      | four                                    | 5000  | 5000  | 5000  | 5000  |

Reading **[inferred]**: for the row layouts (2, 3, 4) `h1`/`h2` are the row heights and `w1`/`w2` the width of
the first pane in each row; for the column layouts (1, 5, 6) `w1`/`w2` are the column widths and `h1`/`h2` the
height of the first pane in each column. The `clay` sets the number of panes, not the `wdgt` count **[TI]**. A
card with fewer children keeps its other panes empty. A card with more children loses the extra ones: a `clay="0"`
card holding a Notes and a Calculator came back from TI 6.3 with only the Calculator (2026-12-05). Swap Application exchanges two `wdgt` elements and keeps the attributes;
Group (Ctrl+4) moves the next page's application into the current page as the second pane with `clay="1"`;
Ungroup (Ctrl+6) and Delete Application leave one-pane pages with `clay="0"` and full sizes **[TI]**. A
two-pane page whose divider was dragged to about a third was saved as `clay="1" h1="9500" h2="9500" w1="3531"
w2="3531"` **[TI]**. It mirrors the corpus page with `h1=5921 w1=9500`: the dragged dimension holds the
divider's position, the other one 9500 **[inferred]**; how `h1 h2 w1 w2` encode moved dividers in general is
open.

### 6.4 Widget envelope

Every pane is `<wdgt xmlns:P="urn:…" type="…" ver="…">` with app-specific children in namespace `P`
**[files]**. Common children: `P:mFlags` (0 or 1024; meaning **[inferred]** UI state), `P:value` (a constant
per app type, the app's state version **[inferred]**), and in newer apps `P:cry` (0; non-zero presumably
marks protected content), `P:legal` (`none`), `P:schk` (`false`), `P:guid` (32 hex digits).

| `type`                             | Namespace                                  | Prefix | `ver`               | `value`      | App                         |
|------------------------------------|--------------------------------------------|--------|---------------------|--------------|-----------------------------|
| `TI.Notepad`                       | `urn:TI.Notepad`                           | `np`   | 2.0 (1.0 in OS 1.x) | 3            | Notes                       |
| `TI.Scratchpad`                    | `urn:TI.Scratchpad`                        | `sp`   | 1.0                 | 0            | Calculator                  |
| `TI.PythonEditor`                  | `urn:TI.PythonEditor`                      | `py`   | 1.0                 | 10           | Python editor               |
| `TI.PythonShell`                   | `urn:TI.PythonShell`                       | `pysh` | 1.0                 | 11           | Python shell                |
| `TI.ProgramEditor`                 | `urn:TI.ProgramEditor`                     | `pe`   | 1.0                 | 6            | TI-Basic Program Editor     |
| `TI.ScriptApp`                     | `urn:TI.ScriptApp`                         | `sc`   | 1.0                 | 0 (Luna: −1) | Lua script (widgets, tools) |
| `tabulator`                        | `urn:tabulator`                            | `tb`   | 1.0                 | 2            | Lists & Spreadsheet         |
| `TI.GeoGrapher`                    | `urn:TI.GeoGrapher`                        | `gg`   | 1.0                 |              | Graphs, Geometry            |
| `TI.DataGrapher`                   | `urn:TI.DataGrapher`                       | `dg`   | 1.0                 |              | Data & Statistics           |
| `TI.QuestionApp`                   | `urn:TI.QuestionApp`                       | `qn`   | 1.0                 | 7            | Question                    |
| `TI.vstAppC1W`, `TI.vstConsoleC1W` | `urn:TI.vstAppC1W`, `urn:TI.vstConsoleC1W` | `vst`  |                     |              | Vernier DataQuest           |

**[files]**; the prefix is whatever the `xmlns:` declaration says, so readers must resolve namespaces, not
match prefixes.

## 7. Page types

### 7.1 Notes (`TI.Notepad`)

```xml
<wdgt xmlns:np="urn:TI.Notepad" type="TI.Notepad" ver="2.0">
  <np:mFlags>1024</np:mFlags><np:value>3</np:value>
  <np:fmtxt>…r2dtotree, XML-escaped…</np:fmtxt>
</wdgt>
```

`np:fmtxt` holds a second XML document, the **r2dtotree** rich-text tree, stored as escaped text (so a `<`
typed in a note is `&amp;lt;` in Problem1.xml). Question pages add `np:fmqatq`/`np:fmqata` **[files]**.

r2dtotree structure **[files]**:

```xml
<r2dtotree version="1">                              version attribute optional
  <formatManager tableSize="1" capacity="10">         optional
    <formatEntry entryIndex="0" entryID="0" entryRefCnt="11" tc="0" fc="268435199" fs="11" fst="0"
                 cc="0" fest="0" feun="0" fesub="0" fesup="0" fn0="TI-Nspire Sans"></formatEntry>
  </formatManager>
  <node name="1doc">
    <node name="1para">                               one per paragraph
      <node name="1rtline">                           one per line as laid out when saved
        <leaf name="1word" np="1" id0="0" pp0="5">This </leaf>
        <leaf name="1word" np="1" id0="0" pp0="3">is <cursor index="0"/></leaf>
      </node>
    </node>
    <node name="1para"><node name="1rtline"><leaf name="1word"/></node></node>     empty paragraph
  </node>
</r2dtotree>
```

- A `1word` leaf holds one word with its trailing spaces. `np` = number of format runs, `idK` = formatEntry
  of run K, `ppK` = run length in characters **[inferred]** (`pp0` equals the leaf length in every simple case).
- `formatEntry` fields **[inferred]** from names: `fn0` font, `fs` size, `fst` style bits, `fc`/`tc`
  colours, `fest`/`feun`/`fesub`/`fesup` strike/underline/sub/superscript.
- Other node names: `1title`, `1subhead`, `1keyword` leaves (styled text), `0el` (math box: an expression
  with `0text`, `0paren`, `0power`, `0fraction`, `0sqrt`, `0matrix`, `0list`, `0system`, `0mline` children),
  `mbox` with `attr`/`out`/`err` (live math box with its result), `1widgetNode` (embedded image, §7.12),
  `1lineseg`, `cursor` (saved caret) **[files]**.
- The minimal form, with no `version` attribute, no `formatManager` and no run attributes, is used by a
  `0500` document on the test calculator **[files]**.

**Math boxes [TI].** A math box is a `0el` node with `flags="8"` inside a `1rtline`, between two `1word` leaves
(empty ones when the box stands alone). It holds the `mbox` element, then the input and the shown result as two
`0el` children:

```xml
<node name="0el" flags="8" id0="1">
  <mbox>
    <attr iomode="1" digits="0" angle="0" symbol="1" wrap="true" warn="true" comp="2" active="true" id0="3"/>
    <out><full>5</full><warn>{}</warn><err>0</err></out>
  </mbox>
  <node name="0el" id0="2"><leaf name="0text" np="1" id0="2" pp0="3">2+3</leaf></node>
  <node name="0el" id0="3"><leaf name="0text" readonly="1" np="1" id0="3" pp0="1">5</leaf></node>
</node>
```

- `out/full` is the result at full precision (`0.33333333333333` for `1/3`), the `readonly="1"` leaf the result as
  displayed with the document's digits (`0.333333`). `out/warn` is `{}` and `out/err` `0` when all went well;
  `1/0` gives `undef` in both, not an error.
- `comp`: `1` for a box never evaluated (then `out` is only `<err>0</err>`, there is no result node, and
  `attr id0` is `2147483647`), `2` after Enter, `3` after Ctrl+Enter (approximate). In an evaluated box `attr id0`
  is the `formatEntry` of the result run.
- Enter in a box evaluates it and then starts a new paragraph holding a new, empty math box with the caret in it.
- Actions ▸ Deactivate All sets `active="false"` on every box and keeps `out` and the result node; such boxes are
  drawn on a grey background.
- TI 6.3, saving a document that has a deactivated evaluated box, wrote `<updatevars>_</updatevars>` after its
  `out` (seen 2026-12-05, on a box Nspire Desktop had written without it). Its meaning is not known.
- An active box is evaluated again when TI opens the document: a box saved with the result `a+1` before `a`
  was defined (and `a:=5` stored on another page) was saved back by TI with `6` in `out/full` and the result
  node, and without `readonly` on that node.
- Runs inside boxes use their own `formatEntry`s: font `TI-Nspire` (text uses `TI-Nspire Sans`), input
  `tc="254"`, result `tc="32769"`, variable names `fst="2"` (italic).

`attr` holds the Math Box Attributes dialog, one box per setting changed from the default **[TI]**:

| Attribute | Dialog control                    | Values                                                                                                                         |
|-----------|-----------------------------------|--------------------------------------------------------------------------------------------------------------------------------|
| `iomode`  | Input & Output                    | `1` Show Input & Output (default), `2` Hide Input, `3` Hide Output, `4` No Calculation (box left at `comp="1"`)                |
| `symbol`  | Insert Symbol                     | `1` ▸ (default), `2` =, `3` ≠, `4` ≈, `5` ≅, `6` ⇒; `None`, first in the list, was not saved                                   |
| `digits`  | Display Digits                    | the list position: `0` Auto (default), `1` Float, `2` Float 1 … `13` Float 12, `14` Fix 0 … `26` Fix 12 (seen 0, 1, 2, 14, 16) |
| `angle`   | Angle                             | `0` Auto (default), `1` Radian, `2` Degree, `3` Gradian                                                                        |
| `wrap`    | Wrap expressions                  | `true` (default), `false`                                                                                                      |
| `warn`    | Show warning indicator            | `true` (default), `false`                                                                                                      |
| `comp`    | (evaluation state, see above)     | `1`, `2`, `3`                                                                                                                  |
| `active`  | (Actions ▸ Deactivate / Activate) | `true`, `false`                                                                                                                |

**Images [TI]** (Insert ▸ Image..., file dialog `Insert image`): an inline leaf in the paragraph,

```xml
<leaf name="1widgetNode" widgetType="1" id0="0" isSelected="0" baseWidth="64" baseHeight="48">
  <wdgt type="Image"><path>C:\users\…\TI-Nspire CX CAS Student Software\</path>
    <name>6E6C63FFB1B50C743B44B704AB866D85.BMP</name><width>64</width><height>48</height>
    <crop x="0" y="0" w="64" h="48"/><scfactorw>1.000000</scfactorw><scfactorh>1.000000</scfactorh>
    <ratiox>0.170492</ratiox><ratioy>0.018868</ratioy><ratiow>0.209836</ratiow><ratioh>0.226415</ratioh>
    <transp>0</transp><appstate>-1</appstate><ispinned>0</ispinned><bg>0</bg><alias></alias></wdgt></leaf>
```

for a 64 × 48 PNG placed after the text `image: `: the attachment is a 6210-byte RGB565 BMP (§7.12) at the
image's own size; `baseWidth`/`baseHeight` and `width`/`height` are that size. `ratiow` and `ratioh` equal
64/305 and 48/212 and `ratiox`/`ratioy` 52/305 and 4/212: size and position against a 305 × 212 area
**[inferred]**. A selected image is saved with `isSelected="1"` and an empty `<cursorWidget/>` after its
`wdgt` **[TI]**. A resized image was not obtained (open question).

**Chem box [TI]** (Insert ▸ Chem Box, Ctrl+E): a `0el` with `flags="32"` and no `mbox`, holding one `0el` with
the text. Typing `H2O+O2` stores `H₂O + O₂`: digits as Unicode subscripts, spaces around `+`:

```xml
<node name="0el" flags="32" id0="1"><node name="0el" id0="1"><leaf name="0text" np="1" id0="1" pp0="8">H₂O + O₂</leaf></node></node>
```

**Q&A page [TI]** (Templates ▸ Q&A): the widget holds `np:fmqatq` (the question) and `np:fmqata qah="0"` (the
answer), each an escaped r2dtotree, and no `np:fmtxt`. Templates ▸ Hide Answer (Q&A) sets `qah="1"` and keeps the
answer text.

**Proof page [TI]** (Templates ▸ Proof): `np:fmprfs` (the Statements column) and `np:fmprfr` (the Reasons
column), each an escaped r2dtotree, and no `np:fmtxt`.

**Comment [TI]** (Insert ▸ Comment ▸ Teacher): plain text runs in the paragraph, `[Teacher: ` and `] ` in a
formatEntry with `fst="1"` (bold) around the typed text in the default entry:

```xml
<leaf name="1word" np="1" id0="0" pp0="7">before </leaf><leaf name="1word" np="1" id0="1" pp0="10">[Teacher: </leaf>
<leaf name="1word" np="1" id0="0" pp0="8">teacher </leaf><leaf name="1word" np="1" id0="0" pp0="5">note </leaf>
<leaf name="1word" np="1" id0="1" pp0="2">] </leaf>
```

**Shape [TI]** (Insert ▸ Shape ▸ Angle): a leaf of its own between empty `1word` leaves,
`<leaf name="1angle" np="1" id0="0" pp0="0" ef="0"/>`, drawn as an angle sign; the other shapes were not saved.

**Text formats [TI].** One formatEntry per distinct combination, referenced by `idK`; entry 0 is the default
(`tc="1"`, `fc="268435199"`, `fs="11"`, `fn0="TI-Nspire Sans"`).

- `tc` of entry 0 is `1` in all 42 documents TI 6.3 saved in the observed corpus; older documents (a `0500`
  document from the handheld) write `0`. Both show black text **[files]**.
- `fst`: bold 1, italic 2, both 3. `feun`, `fest`, `fesub`, `fesup` are `1` when set; setting subscript clears
  superscript.
- `fs` is the point size from the size list (`7`, `9`, `10`, `11`, `12`, `16`, `24`); A+ and A− step through that
  list (`9` → `10` → `9`).
- `fc` (fill colour, chosen in the format bar's palette) for the 15 palette cells in reading order, with the names
  of Edit ▸ Color ▸ Text Color (same order), `None` being `268435199`:

| Cell | Name        | `fc`       | hex        | Cell | Name        | `fc`       | hex        |
|------|-------------|------------|------------|------|-------------|------------|------------|
| 1    | Navy        | `384`      | `0x000180` | 9    | Yellow      | `16776704` | `0xFFFF00` |
| 2    | Blue        | `511`      | `0x0001FF` | 10   | White       | `16776959` | `0xFFFEFF` |
| 3    | Brown       | `10040320` | `0x993300` | 11   | Light Gray  | `14737888` | `0xE0E0E0` |
| 4    | Red         | `16711936` | `0xFF0100` | 12   | Medium Gray | `12632512` | `0xC0C1C0` |
| 5    | Magenta     | `16712191` | `0xFF01FF` | 13   | Gray        | `8948104`  | `0x888988` |
| 6    | Green       | `33024`    | `0x008100` | 14   | Dark Gray   | `5592661`  | `0x555655` |
| 7    | Dodger Blue | `2003455`  | `0x1E91FF` | 15   | Black       | `256`      | `0x000100` |
| 8    | Orange      | `16751155` | `0xFF9933` |      |             |            |            |

- `tc` (text colour, chosen in the format bar's palette) for the same cells; Black (`1`) is entry 0's value,
  so text set to Black uses entry 0:

| Cell | Name        | `tc`       | hex        | Cell | Name        | `tc`       | hex        |
|------|-------------|------------|------------|------|-------------|------------|------------|
| 1    | Navy        | `129`      | `0x000081` | 9    | Yellow      | `16776961` | `0xFFFF01` |
| 2    | Blue        | `254`      | `0x0000FE` | 10   | White       | `16777214` | `0xFFFFFE` |
| 3    | Brown       | `10040065` | `0x993201` | 11   | Light Gray  | `14737633` | `0xE0E0E1` |
| 4    | Red         | `16711681` | `0xFF0001` | 12   | Medium Gray | `12632257` | `0xC0C0C1` |
| 5    | Magenta     | `16711934` | `0xFF00FE` | 13   | Gray        | `8947849`  | `0x888889` |
| 6    | Green       | `32769`    | `0x008001` | 14   | Dark Gray   | `5592406`  | `0x555556` |
| 7    | Dodger Blue | `2003198`  | `0x1E90FE` | 15   | Black       | `1`        | `0x000001` |
| 8    | Orange      | `16750900` | `0xFF9934` |      |             |            |            |

Both tables are close to the colours' 0xRRGGBB values with the lowest bit of green (`fc`) or of blue (`tc`)
flipped, but Brown, Orange and Yellow do not follow one rule **[inferred]**; use the tables. Math boxes use
`tc` `254` (Blue) for the input and `32769` (Green) for the result.

### 7.2 Calculator (`TI.Scratchpad`)

Children **[files]**: `sp:mFlags`, `sp:value`, `sp:auth` (current entry line, r2dtotree), then one `sp:erow`
per history entry:

| Element   | Content                                                                                                                                               |
|-----------|-------------------------------------------------------------------------------------------------------------------------------------------------------|
| `sp:entr` | entry as linear text, e.g. `linalgcas\gausstep([[1,2,3][4,5,6][7,8,9]])`                                                                              |
| `sp:exct` | the entry as executed (same text in the corpus)                                                                                                       |
| `sp:intr` | entry as typed, 2D r2dtotree (optional)                                                                                                               |
| `sp:left` | 0 (optional)                                                                                                                                          |
| `sp:rslt` | result: `sp:disp` (displayed result, linear text, e.g. `Done`, `"numtheory"`), `sp:full` (full precision), `sp:warn`, `sp:warn2` (`{}` = no warnings) |
| `sp:ctxt` | empty element, attributes `ang` `cplx` `comp`: modes the entry was evaluated in                                                                       |

### 7.3 Python (`TI.PythonEditor`, `TI.PythonShell`) and attachments

Editor page **[files]**:

```xml
<wdgt xmlns:py="urn:TI.PythonEditor" type="TI.PythonEditor" ver="1.0">
  <py:data><py:name>hello.py</py:name><py:dirf>0</py:dirf></py:data>
  <py:mFlags>1024</py:mFlags><py:value>10</py:value>
</wdgt>
```

- `py:name` names a ZIP entry holding the program source: plain UTF-8 text with LF line ends, method 8, not
  encrypted, not TIXC **[files]**. One document may hold several programs, one editor page each
  (_Getting Started Python_ has seven) **[files]**.
- `name.pyt` is an editor working copy. In a handheld-saved document, a program with unsaved edits had a
  `.pyt` (and in one case no `.py` at all) and `py:dirf` = −10000000 or −9999972; clean programs had only
  `.py` and `py:dirf` 0 **[files]**. Reading: `dirf < 0` means "dirty, open the `.pyt`", and
  `dirf + 10000000` may be a caret position **[inferred]**. TI desktop documents use `dirf` 0, sometimes with
  an identical `.pyt` beside the `.py` **[files]**. Luna writes `dirf` −10000000 with only a `.py`, and that
  opens **[src: Luna]**. A previewer should show the `.pyt` when `dirf < 0` and it exists, else the `.py`.
- TI 6.3 **[TI]**: a program never edited (a new Blank Program) is saved as `py:dirf` 0 with no entry at all; a
  program with unsaved edits as `py:dirf` `-10000000` and only `name.pyt` (the editor text); after Check Syntax &
  Save (Ctrl+B) as `py:dirf` 0 and only `name.py`. The text of each New-dialog type is in Nspire Desktop's
  `docs/ui-reference.md` §12.11.
- Snippet fields (the grey placeholders the editor's menus insert) are stored in the source as Private Use Area
  characters, one per empty field, e.g. the Plotting type's `plt.window(U+E046,U+E047,U+E044,U+E045)` for
  `xmin, xmax, ymin, ymax` **[TI]**; readers and writers must keep them.
- Python file names: the part before `.py` must be a valid Python identifier, at most 237 characters
  **[src: Legimet in Luna PR #22]**.
- Shell page: `<pysh:data><pysh:name>Python Shell</pysh:name></pysh:data><pysh:mFlags>0</pysh:mFlags><pysh:value>11</pysh:value>`;
  no shell history is saved in any sample **[files]**.

**Modules (PyLib).** Documents in the handheld's `/PyLib` folder are importable from every document
**[src: TI Python modules page]**. TI's own modules (`ti_system`, `ti_plotlib`, `ti_hub`, `ti_rover`,
`ti_image`) contain a Notes page (description), a Python Shell page and **no editor page**; the code is a
compiled `name.mpy` (MicroPython bytecode, magic `4d 04`, format version 4 **[inferred]**), `ti_rover` adds a
`ti_rover.pyt` with the source **[files]**. The document name equals the module name in every case
(`ti_system.tns` holds `ti_system.mpy`). The editor's _Actions > Install as Python Module_ runs a syntax
check, moves the document to `/PyLib` and adds the module to the _More Modules_ menu
**[src: TI education pages]**. A user module is therefore an ordinary program document saved in `/PyLib`
([§8.3](#83-python-module-for-pylib)).

### 7.4 Program Editor (`TI.ProgramEditor`)

```xml
<pe:data>
  <pe:dirty>0</pe:dirty><pe:visibility>LibPub </pe:visibility>       "LibPub ", "LibPriv " or empty
  <pe:name>multistore</pe:name><pe:type>Prgm</pe:type>                 Prgm or Func
  <pe:laststoredexpr>Define LibPub multistore(a,b)=&#10;Prgm&#13;:…&#13;:EndPrgm</pe:laststoredexpr>
  <pe:editor>…r2dtotree of the editor contents…</pe:editor>
</pe:data><pe:mFlags>1024</pe:mFlags><pe:value>6</pe:value>
```

**[files]**. The compiled definition lives in `sym` as `t="7"` or `t="6"` (§6.2); a document in `/MyLib`
whose `sym` entries have `f="65536"` is a public library (`lib\func()` from any document) **[files]**
**[inferred]**. A library document does not need an editor page: TI's `linalgcas`/`numtheory` libraries
have only Notes and Calculator pages plus the `sym` table **[files]**.

### 7.5 Lua (`TI.ScriptApp`)

TI form **[files]**:

```xml
<wdgt xmlns:sc="urn:TI.ScriptApp" type="TI.ScriptApp" ver="1.0">
  <sc:mFlags>0</sc:mFlags><sc:value>0</sc:value><sc:cry>0</sc:cry><sc:legal>none</sc:legal>
  <sc:schk>false</sc:schk><sc:guid>11CBD4041D344E9486CE74D68E1E848D</sc:guid>
  <sc:img_info><sc:tpath>…</sc:tpath><sc:iname>D6F8….BMP</sc:iname></sc:img_info>     per image, optional
  <sc:md>
    <sc:mde name="_VER" prop="134217728">1:1</sc:mde>
    <sc:mde name="TITLE" prop="2147549184">Stopwatch</sc:mde>            optional
    <sc:mde name="TARAL" prop="134217728">2:7</sc:mde>                   target API level major:minor
    <sc:mde name="_RES" prop="67108864">AAK…</sc:mde>                    image resource names, optional
  </sc:md>
  <sc:script version="34013703" id="0">…Lua source…</sc:script>
</wdgt>
```

Luna's minimal form, which opens on CX II OS 6.2.0.333 **[src: Luna issues #34/#35]**:

```xml
<wdgt xmlns:sc="urn:TI.ScriptApp" type="TI.ScriptApp" ver="1.0">
  <sc:mFlags>0</sc:mFlags><sc:value>-1</sc:value>
  <sc:script version="512" id="0"><![CDATA[…Lua source…]]></sc:script>
</wdgt>
```

- The source is either escaped text (older Luna, TI) or one or more CDATA sections; a `]]>` in the source
  is split as `]]]]><![CDATA[>` **[src: Luna PR #27]**.
- `_RES` is a string list: a count, then length + string pairs, each number written as three letters `A`–`P`
  standing for hex digits 0–F. `AAK` = 10 strings, `ACE` = 36 characters, `FC07…EABF.BMP`, `ABB` = 17,
  `hh_close_button16`, …: pairs of (BMP entry name, resource name) **[src: Vogtinator in Luna issue #14]**
  **[files]**.
- `sc:cry` non-zero marks a protected (encrypted) script **[inferred]**; none in the corpus.

### 7.6 Lists & Spreadsheet (`tabulator`)

`tb:showingLnS`, then `tb:table` → `tb:rowHeights`, `tb:columns` → `tb:column type="cell-column"|"formula-column"`
with `tb:globalName` (the list variable the column is bound to, optional), `tb:columnWidthNative`,
`tb:columnWidth`, `tb:columnCharWidth`, `tb:columnFlags`, `tb:formula` (column formula, formula columns),
`tb:cells` → `tb:cell` (`tb:rowId` 1-based, `tb:formula` e.g. `=0.5377358490566`, `tb:data` the value).
Also `tb:color` (cell colours) **[files]**. A bound column may have no cells: its data is the list in `sym`
**[files]**.

### 7.7 Graphs & Geometry (`TI.GeoGrapher`)

`gg:fig` with `gg:objs` (the construction: functions, points, constraints), `gg:geos`, `gg:geou`, view
fields (`gg:w`, `gg:h`, `gg:vpx`, `gg:vpy`, `gg:scle`, …), animation and trace settings, embedded
`gg:wdgt` children of types `EditingLine`, `NewEditingLine`, `TextEdit`, `Ambiguity`, `Container`, `Image`
**[files]**. Graphed functions also exist as `sym` functions (`f1`, `f2`, … with `p="x"`) **[files]**.

The rest of this section was read from documents TI 6.3.0.119 saved with one feature each (Handheld page size,
default settings): a new Graphs page, f1 to f12, a hidden function, every Zoom item.

**Widget [TI].**

- `wdgt type="TI.GeoGrapher" ver="1.0"`, namespace `urn:TI.GeoGrapher`, prefix `gg`. Children in order:
  `mFlags` (3072 on a new page), `value` 1, `cry` 0, `legal` none, `schk` false, `guid` (32 hex), `anim_x` 10,
  `anim_y` 35, `fig`, then eleven empty `gg:wdgt` elements (`Container`, four `NewEditingLine`, four
  `EditingLine`, `TextEdit`, `Ambiguity`) **[TI]**.
- `fig` holds `ver` 10, `objs` (the construction), `tool` (one element per tool, see below), then page fields:
  `anim`, `w` 100, `h` 100, `vpx`, `vpy`, `geos` 1, `geou` cm, `mode` (1 Graphs, 2 Geometry), `trst`, `trmd`,
  `trpi`, `trcm`, `bkgp`, `gcid`, `scle`, `rscl`, `dpik`, `qmax`, `prek`, `aspa`, `aspp`, `aspo`, `afsh`, `acod`.
- `gcid` is the colour index (0 to 6) of the last function added, `-1` on a new page. It is the only number in the
  widget written with ASCII `-`; every other negative number uses U+2212 **[TI]**.
- Numbers in the construction have at most 13 decimals, trailing zeros dropped (`6.6666666666667`,
  `33.9622641509434`, `0.7692307692308`) **[TI]**.
- Every object ends with `lbl`, `stat`, `gpid` 0, `pin` 0 and empty `lhf`, `dlc`, `dfc`, `dbc` **[TI]**.

**A new page [TI].**

Objects 1 to 21, always present **[TI]**:

| Id    | Object                            | Holds                                                                                                                                                                                              |
|-------|-----------------------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| 1     | `axes_system`                     | the window `umin` `umax` `vmin` `vmax`, the axes rectangle `srfx` `srfy` `srfw` `srfh` (page units, y up), tick modes `timu` `timv` (0) and values `tivu` `tivv` (−1 = Auto), `aazm` the last Zoom |
| 2, 4  | `axis`                            | `xaxis` / `yaxis`; `sm1` `sm2` = window ends × page units per window unit; `lbl` x / y                                                                                                             |
| 3, 5  | `label`                           | the axis names x and y                                                                                                                                                                             |
| 6     | `grid`                            | `asho` 0 (No Grid), colour 14342874 (`0xDADADA`)                                                                                                                                                   |
| 7-14  | `number`+`text`                   | end values: `axisval/ty` 0 xmax, 1 xmin, 2 ymax, 3 ymin; `num` the value; the `text` child shows it                                                                                                |
| 15-18 | `number`+`text`                   | tick steps: `axistic/ty` 0 x, 1 y; `num` the step (the label next to the origin)                                                                                                                   |
| 19-21 | `axes_3d`, `camera3d`, `ztrace3d` | the 3D view                                                                                                                                                                                        |

- Handheld page: window −10 to 10 and −6.6666666666667 to 6.6666666666667; `srfx` 33.9622641509434, `srfy`
  38.6918238993711, `srfw` 32, `srfh` 21.3333333333333 **[TI]**.
- Page point of a window point: x = `srfx` + (u − `umin`) / (`umax` − `umin`) × `srfw`; y likewise with `srfy`,
  `srfh` (y grows upwards). Checked against the stored label positions **[TI]**.
- `tool/ToolGrapher`: `vis` 1 while the entry line shows, 0 when hidden; `dhs` the function history, each name
  between stars (`*f1**f2*`) **[TI]**.

**A function `f1(x)=…` [TI].**

Three objects appended to `objs` with the next ids, and a `sym` entry **[TI]**:

- `expression`: `r_expr` (empty), `expr`, `prms` x, `xtpe` 1, `acol` colour, `relv` (same as `expr`), `lbl` f1,
  `stat` 8208. An unnamed `y=` relation (TI 3 document) has `xtpe` 3 and an empty `lbl`.
- `graph`: `par` = `1 <expression id> ` (trailing space), `graph_e` with `step` = (xmax − xmin) / 26 and `nmpt` 25,
  `expr`, `pref` `f1(x)`, `type` 0, `alco` colour, `afco` 0, `apst` 0, `apth` 0, `asho` (1 shown, 0 hidden),
  `alas` 2, `adsc` 0, `alps` 0.
- `label`: `par` = graph id, `lbl_g` (`t` = the x where it sits on the graph, `dx` 0, `dy` −0.5 below or a positive
  value above, `pset` 0, `eqnm` 0), `chrs` = `1 1 3 0 0 0 f1(x)=x^2` and a line break, `deta` 1, `atta` 1,
  `x` `y` `w` `h` (page units; `h` 2.2138364779874 for one line, 4.7295597484277 for a fraction), `atco` colour,
  then `afon` 0, `asho` 1, `ldis`, `tgtr`, `tgtb`, `tgfr`, `tgfb` 0. TI moves `t` when the window changes.
- `gg:expr` spells every 2D template out: `x^(2)`, `((1)/(x-2))`, `((x)/(2))+1`, `((x^(2))/(4))-5`, `2^(x)`,
  `√(x)`, `abs(x)-3`. The `sym` value and the label use TI's linear form: `x^2`, `1/(x-2)`, `x/2+1`, `2^x`.
- `sym`: `<e t="6" f="0" c="COLOUR"><n>f1</n><p>x</p><v>x^2</v></e>`. TI sorts `sym` by name (f1, f10, f11, f2).
- Hiding a function (its box in the entry line) changes only the graph's `asho` to 0; the label keeps `asho` 1.

**Colours [TI].**

New functions take seven colours in turn, then start again (f8 is blue). The construction writes each colour
one step off in red; `sym` `c` has the plain value **[TI]**:

| Index | Colour  | `sym` `c` | `acol`, `alco`, `atco` |
|-------|---------|-----------|------------------------|
| 0     | blue    | 255       | 65791 (`0x0100FF`)     |
| 1     | red     | 16711680  | 16646144 (`0xFE0000`)  |
| 2     | black   | 0         | 65536 (`0x010000`)     |
| 3     | magenta | 16711935  | 16646399 (`0xFE00FF`)  |
| 4     | green   | 32768     | 98304 (`0x018000`)     |
| 5     | orange  | 16750899  | 16685363 (`0xFE9933`)  |
| 6     | brown   | 10040064  | 10105600 (`0x9A3300`)  |

**Zoom (handheld page) [TI].**

`aazm` after each item: Standard 4, Trig 2, Quadrant 1 1, Decimal 5, Square 13, Fit 9, In, Out and User 0
**[TI]**.

| Item       | Window after it (from Standard)                                    | Tick step x, y |
|------------|--------------------------------------------------------------------|----------------|
| Standard   | −10…10, −6.6666666666667…6.6666666666667                           | 1, 1           |
| Trig       | −6.2831853071796…6.2831853071796, −4.1887902047864…4.1887902047864 | 0.5, 0.5       |
| Quadrant 1 | −4…20, −2.6666666666667…13.3333333333333                           | 1, 1           |
| Decimal    | −31.95…31.95, −21.3…21.3                                           | 2, 2           |
| Square     | unchanged (Standard is square)                                     | 1, 1           |
| Fit        | x kept; y −13.0012137898067…107.0197745302515 for x²−3             | 1, 5           |
| In         | half the width and height, centred on the click                    | 0.2, 0.2       |
| Out        | twice the width and height, centred on the click                   | 1, 1           |
| User       | unchanged after Out                                                | 1, 1           |

- Fit: the y range of the graph over the x window, with about 10 % added above and below.
- End values show two decimals at most (`6.67`, `13.33`, `107.02`, `−13`); whole multiples of π show as `2*π`
  (drawn `2·π`) **[TI]**.

### 7.8 Data & Statistics (`TI.DataGrapher`)

`dg:DG_WIDGET` with `DG_DATASRC`, `DG_GRAPH`, `WIDGET_DATA`, `Width`, `Height`, `DC_Listen`, and
`dg:wdgt type="D2EditorVtbl"` children **[files]**. Data comes from `sym` lists. Not decoded here.

### 7.9 Question (`TI.QuestionApp`)

`qn:ques tmpl="…" vers="2.0"` with `qn:mltc type="1|2"` (multiple choice: `qn:mtxt` question as r2dtotree,
`qn:rlbl idnt="n" crct="true"` answers), `qn:open case="0"` (open response: `qn:mtxt`, `qn:rstr`, `qn:rsft`),
`qn:srsp`, `qn:lout`, `qn:vinfo` **[files]**. `crct="true"` marks the correct answer.

### 7.10 Vernier DataQuest (`urn:TI.vstAppC1W`)

`app type="18"` with `graphView`, `tblv`, `mtrv`, start/stop settings; data in `sym` lists such as
`run1.time` with `f="262144"` **[files]**. Not decoded here.

### 7.11 Widgets (`/MyWidgets`)

A widget is an ordinary one-page document saved in `/MyWidgets`; TI's Stopwatch is a single `TI.ScriptApp`
page, version `0600` **[files]**.

### 7.12 Images

Attachments named `<32 uppercase hex digits>.BMP`, method 8 **[files]**. The name is not the MD5 of the
content **[files]**. Two kinds **[files]**:

- page images (Notes, Graphs): standard Windows BMP, 52-byte info header, 16 bpp, `BI_BITFIELDS` with masks
  `f800 07e0 001f` (RGB565), bottom-up, image size = width × height × 2;
- Lua resources: 40-byte info header, 16 bpp, compression field `0x00010007` (not a Windows value), image
  size = width × height × **3**: RGB565 plus an 8-bit alpha value per pixel **[inferred]**; the plane order is
  unknown, so a previewer may fall back to ignoring alpha.

References: Notes `1widgetNode widgetType="1"` → `wdgt type="Image"` with `name`, `width`, `height`, `crop`,
scale and ratio fields; Graphs `gg:wdgt type="Image"`; Lua `sc:img_info` + `_RES` **[files]**. The
`path`/`tpath` elements hold the author's local Windows path and are ignored by readers **[inferred]**.

### 7.13 Math expressions

Two encodings coexist **[files]**:

- **Linear text**: TI-Basic syntax in Unicode, used in `sym`, `sp:entr`, `sp:disp`, `tb:formula`,
  `pe:laststoredexpr`. TI-specific characters seen: `−` U+2212 (negation, distinct from `-` subtraction), U+F000
  (EE), `→` (store), `≠ ≤ ≥`, `▶` (convert), `©` (comment), `θ`, `√`, `∑`, `∫`, `²`. Further TI symbols use the
  Private Use Area (U+F000 is one of them); a display font or mapping table is needed (open question).
- **2D trees**: r2dtotree `0el` nodes (`0text`, `0paren` with `data` bracket type, `0power`, `0fraction`,
  `0sqrt`, `0matrix data="rows"`, `0list`, `0system`, `0mline`), in Notes math boxes, `sp:intr`, `sp:auth`,
  `pe:editor`, Question text.

## 8. Writing documents

### 8.1 Packaging, byte by byte

Input: Document.xml, Problem1.xml (UTF-8 strings), attachments (bytes).

1. Each XML string starts with `<?xml version="1.0" encoding="UTF-8" ?>` and has no whitespace between
   elements. Remember `X` = its bytes.
2. TIXC-encode `X` ([§4.5](#45-encoding-rules-for-writers)) and check `decode(TIXC) == X`.
3. Raw-deflate the TIXC (zlib level 6, memLevel 8, windowBits −15).
4. XOR the deflated bytes with the keystream of [§3.4](#34-body-keystream) using K1..K3 and seed
   `0x6fe21307` from [§3.6](#36-writing-without-the-header-key). Payload = the 40 constant header bytes ||
   result. CRC field = CRC-32(`X`), uncompressed size = `len(X)`, compressed size = `len(payload)`, method 13.
5. Attachments: payload = raw deflate of the bytes, CRC and uncompressed size of the raw bytes, method 8.
6. Write entries in order Document.xml, Problem1.xml, attachments. For each: local header
   ([§2.2](#22-local-file-header)) with signature `*TIMLP0500` for the first and `PK\x03\x04` for the rest,
   version needed 20, flags 0, DOS time/date (any valid value), sizes, name, payload. Record each header's
   absolute offset.
7. Central directory: per entry `PK\x01\x02`, made-by `0x0014`, needed 20, flags 0, method, time, date, CRC,
   sizes, name length, extra 0, comment 0, disk 0, internal 1, external `0x20`, offset, name.
8. `TIPD`, disk 0, CD disk 0, count, count, CD size, CD offset, comment length 0.

### 8.2 Minimal Python program

Entries: `Document.xml`, `Problem1.xml`, `hello.py`.

```xml
<?xml version="1.0" encoding="UTF-8" ?><doc ver="1.0"><settings><assessmentMode>0</assessmentMode><lastview>1</lastview><readOnlyMode>0</readOnlyMode><lang>en</lang><dfmt>0</dfmt><tfmt>0</tfmt><curr>0</curr><expf>1</expf><ddig>7</ddig><angf>1</angf><exapp>1</exapp><cplxf>1</cplxf><unit>1</unit><vectf>1</vectf><base>1</base><gg_ddig>4</gg_ddig><gg_graphang>1</gg_graphang><gg_geomang>2</gg_geomang><gg_axisendv>1</gg_axisendv><gg_tooltipfunman>0</gg_tooltipfunman><gg_autopoi>1</gg_autopoi><gg_calcmenu>0</gg_calcmenu><gg_hideplotlabels>0</gg_hideplotlabels></settings><cardIntendedData><cardIntendedWidth>320</cardIntendedWidth><cardIntendedHeight>217</cardIntendedHeight><cardIntendedDensity>125.000000</cardIntendedDensity></cardIntendedData><rights></rights><nps>1</nps><imgsize>0</imgsize></doc>
```

This is Luna's built-in Document.xml with `lastview` 1 (0 in Luna) **[src: Luna]** and TI's `cardIntendedData`
added (801 bytes). Luna's own form, without `cardIntendedData`, opens on a CX II with OS 6.4.0.74, but Run in the
Python editor then hangs the handheld for hours **[HW]** ([§8.7](#87-hardware-results)). A TI-style alternative
also adds `properties` before `settings` as in §5.

```xml
<?xml version="1.0" encoding="UTF-8" ?><prob xmlns="urn:TI.Problem" ver="1.0" pbname=""><sym></sym><card clay="0" h1="10000" h2="10000" w1="10000" w2="10000"><isDummyCard>0</isDummyCard><flag>0</flag><wdgt xmlns:py="urn:TI.PythonEditor" type="TI.PythonEditor" ver="1.0"><py:data><py:name>hello.py</py:name><py:dirf>0</py:dirf></py:data><py:mFlags>1024</py:mFlags><py:value>10</py:value></wdgt></card></prob>
```

Its TIXC stream (§4.5 rules) is:

```
TIXC0100-1.0?><prob xmlns="urn:TI.Problem" ver="1.0" pbname=""><sym>␎01<card clay="0" h1="10000" h2="10000"
w1="10000" w2="10000"><isDummyCard>0␎03<flag>0␎04<wdgt xmlns:py="urn:TI.PythonEditor" type="TI.PythonEditor"
ver="1.0"><py:data><py:name>hello.py␎07<py:dirf>0␎08␎06<py:mFlags>1024␎09<py:value>10␎0a␎05␎02␎00
(␎xx = bytes 0e xx; line breaks added here)
```

`hello.py` is the user's file as is. For several programs add one card per `.py` (Luna adds a card for
the first only; the others are still stored) **[src: Luna]**. The first card is the page shown on opening
**[src: Luna]**. This differs from Luna's output only in `py:dirf` (0, as TI desktop writes for a saved
program, instead of −10000000) and the CRC convention.

### 8.3 Python module for PyLib

Same as §8.2 with the document named after the module (`mymod.tns` holding `mymod.py` and an editor page
for it), to be placed in `/PyLib`; `import mymod` / `from mymod import *` should then work from any
document **[inferred]** from TI's modules and the _Install as Python Module_ behaviour. Unknown: whether the
`.tns` name or the `.py` name is the import name when they differ, and whether a module needs the editor page
**[HW-pending]**. Do not try to produce `.mpy` files: TI's MicroPython bytecode version is not documented
here and source modules work **[inferred]**.

### 8.4 Notes

Problem1.xml with one Notes page, minimal r2dtotree ([§7.1](#71-notes-tinotepad)):

```xml
<card clay="0" h1="10000" h2="10000" w1="10000" w2="10000"><isDummyCard>0</isDummyCard><flag>0</flag><wdgt xmlns:np="urn:TI.Notepad" type="TI.Notepad" ver="2.0"><np:mFlags>1024</np:mFlags><np:value>3</np:value><np:fmtxt>&lt;r2dtotree&gt;&lt;node name=&quot;1doc&quot;&gt;&lt;node name=&quot;1para&quot;&gt;&lt;node name=&quot;1rtline&quot;&gt;&lt;leaf name=&quot;1word&quot;&gt;Hello &lt;/leaf&gt;&lt;leaf name=&quot;1word&quot;&gt;world&lt;/leaf&gt;&lt;/node&gt;&lt;/node&gt;&lt;/node&gt;&lt;/r2dtotree&gt;</np:fmtxt></wdgt></card>
```

Text → r2dtotree: one `1para` per input line; inside, one `1rtline`; one `1word` leaf per word including
its trailing spaces; an empty line is `<leaf name="1word"/>`. Escape the text for XML (`& < > "`), build the
r2dtotree string, then escape that whole string again for `np:fmtxt`. Whether the handheld re-wraps a long
single `1rtline` is **[HW-pending]**; TI itself writes the wrapped lines.

### 8.5 Lua

Problem1.xml with Luna's minimal ScriptApp page ([§7.5](#75-lua-tiscriptapp)), source in CDATA, raw UTF-8,
`]]>` split. Document version `0500` (`0700` with images). For images add BMP entries, `sc:img_info` and a
`_RES` metadata entry **[src: Luna issue #14]** **[HW-pending]**.

### 8.6 Round-trip verification

Probe implementation (Python, written for this spec, not derived from Luna/TnsTools code): decoder for §2–§4
and writer for §4.5/§8.1. Results on the corpus **[files]**:

| Test                                                                                                   | Result                                                                                                                                                                                                          |
|--------------------------------------------------------------------------------------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Decode every method 13 entry, compare CRC-32 and size of the XML with the container                    | 53/53 match (XML up to 633 KB)                                                                                                                                                                                  |
| Rebuild each file from its decoded entries, reusing TI's own TIXC stream and TIEN header, zlib level 6 | **byte-identical** for 18 of 20 files, including all five `py-lib` files, _Getting Started Python_ and `Playground.tns`; the two others (`0400`, `0500`) differ only because their DEFLATE stream is not zlib's |
| Re-encode each XML with the §4.5 encoder and the Luna triple, decode again                             | XML identical for all 20; every file smaller than TI's (0.1–33 %), because TI's packed text deflates worse                                                                                                      |
| Regenerate Luna's fixed header from its keys with the header key                                       | equals Luna's constant                                                                                                                                                                                          |

Why the own-encoder files are not byte-identical to TI's: TI packs text runs (§4.3) and uses `0x0C` start
references; our encoder writes literal text and literal start tags. Both decode to the same XML. TI also
draws a fresh seed and key per entry, while we reuse Luna's.

### 8.7 Hardware results

Tested 2026-11-18 on a TI-Nspire CX II-T CAS, OS 6.4.0.74, with documents from `nspire-tns` (Rust writer
for §8.2 to §8.5, Luna header, literal TIXC, miniz DEFLATE), opened and run with keys over USB. **[HW]** marks
these facts.

| # | Check                                                                                                                            | Result                                                                                                                                                                                                                                                                                     |
|---|----------------------------------------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| 1 | §8.2 Python document as Luna writes it (`0500`, no `cardIntendedData`)                                                           | **Opens** in the Python editor, but Menu > Run > Run leaves the handheld busy: no redraw, keys ignored, USB still answering, no Shell page; it recovered by itself hours later and had re-saved the document in its own format (`0900`, full TI Document.xml, same Problem1.xml and `.py`) |
| 2 | Same document with only `cardIntendedData` (320, 217, 125.000000) added to Document.xml, still `0500`                            | **Runs**: a Python Shell page 1.2 opens and shows the output within a second                                                                                                                                                                                                               |
| 3 | Same program with TI's full handheld Document.xml (`properties`, all settings) and `0900`; the handheld's own re-save from row 1 | Both run                                                                                                                                                                                                                                                                                   |
| 4 | Control: TI's _Getting Started Python_ (`loop_example.py`)                                                                       | Runs the same way                                                                                                                                                                                                                                                                          |
| 5 | Non-ASCII in the `.py` (`zażółć ∑ π ≤`)                                                                                          | Displays in the editor and prints correctly; `len()` counts code points                                                                                                                                                                                                                    |
| 6 | §8.4 Notes with a title paragraph (`1title` leaves), an empty paragraph, `< & "`, Polish letters, `∑ π √ ≤`, one long `1rtline`  | Shows as written; the title is styled; the handheld re-wraps the long line itself                                                                                                                                                                                                          |
| 7 | §8.5 Lua (Luna's minimal ScriptApp, `0500`) drawing a string with `]]>` and Polish letters                                       | Runs and draws both strings                                                                                                                                                                                                                                                                |
| 8 | Upload and read-back over USB                                                                                                    | Byte-identical; the handheld does not rewrite a document until it is saved                                                                                                                                                                                                                 |

Not run: a `0900` document without `cardIntendedData` (would show whether the version alone also avoids the
hang); it risks blocking the shared handheld for hours. The cause of the hang is therefore pinned to the
missing `cardIntendedData` by a one-variable difference (rows 1 and 2), not by a repeated reproduction.

Still open:

1. A §8.3 module in `/PyLib` is importable from another document; whether the name rule matters.
2. The calculator ignores the `py:dirf` value (0 vs −10000000) and the central directory attributes.
3. Behaviour on a document whose method 13 CRC is wrong in both conventions (to learn whether CRCs are
   checked at all).

## 9. Previewer: what can be shown

| Page / entry               | Can show                                                                                                                                | Opaque or partial                                                                                                  |
|----------------------------|-----------------------------------------------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------|
| Notes                      | paragraphs, words, title/subhead styling, fonts/sizes from `formatEntry`; math boxes as linear text or rendered 2D; embedded BMP images | exact layout and some format bits [inferred]                                                                       |
| Calculator                 | history as (entry, result) pairs from `sp:entr`/`sp:disp`, modes from `sp:ctxt`; 2D rendering from `sp:intr`                            | none for display; re-evaluation needs a CAS                                                                        |
| Python editor              | source of each program (`.pyt` when `dirf < 0`), page per program                                                                       | running it                                                                                                         |
| Python shell               | that a shell page exists                                                                                                                | history is not saved                                                                                               |
| PyLib `.mpy`               | module name, file size, description from its Notes page                                                                                 | bytecode (MicroPython `.mpy` v4 [inferred])                                                                        |
| Program Editor / libraries | name, type, visibility, full source (`pe:laststoredexpr`; `sym` `t=6/7` definitions with parameters)                                    | —                                                                                                                  |
| Lua                        | script source, `TITLE`, API level, images                                                                                               | running it (needs a Lua 5.1 VM plus TI's `gc`/`platform` API)                                                      |
| Lists & Spreadsheet        | grid of columns: names, formulas, cell formulas and values; bound columns from `sym` lists                                              | spreadsheet recalculation                                                                                          |
| Graphs & Geometry          | functions defined in `sym` (could be plotted); window size fields                                                                       | the construction in `gg:objs` (points, objects, constraints)                                                       |
| Data & Statistics          | data source list names and their values from `sym`                                                                                      | plot configuration                                                                                                 |
| Question                   | question text, choices, answer type                                                                                                     | `crct` (correct answer) should be hidden by default                                                                |
| Vernier DataQuest          | run lists from `sym`                                                                                                                    | app state                                                                                                          |
| Variables (`sym`)          | all variables per problem with type and value                                                                                           | —                                                                                                                  |
| Images                     | page images decode with any BMP reader                                                                                                  | Lua resources need the TI variant of §7.12 (alpha layout unknown)                                                  |
| Protected content          | that it is protected                                                                                                                    | everything: a password-protected document, or a widget with `cry ≠ 0`, must not be shown ([§3.7](#37-legal-notes)) |

Document-level: number of problems and pages, page layout (single/split), saving software and date from
`properties`, settings, copyright entries.

## 10. Worked examples

TI's `ti_system.tns` (PyLib, 2416 bytes, desktop 5.3.0, version `0901`). First local header and the start of
the method 13 payload **[files]**:

```
000000  2a 54 49 4d 4c 50 30 39 30 31 14 00 00 00 0d 00  |*TIMLP0901......|   signature+version, needed 20, flags 0, method 13
000010  dc 70 66 51 51 ca b8 39 02 02 00 00 96 04 00 00  |.pfQQ..9........|   time 0x70dc, date 0x5166 (2020-11-06 14:06:56), CRC 0x39b8ca51, csize 514, usize 1174
000020  0c 00 00 00 44 6f 63 75 6d 65 6e 74 2e 78 6d 6c  |....Document.xml|   name length 12, extra 0, name
000030  0f ce d8 d2 81 06 86 5b 50 2c 62 7c b6 22 d4 90  |.......[P,b|."..|   TIEN header (40 bytes) …
000040  1e 24 ed 8a 2b bf 84 84 47 d2 70 af 14 9b f0 c7  |.$..+...G.p.....|
000050  66 f8 5b c3 5a 0b cd 3c                          |f.[.Z..<|           … end of header; ciphertext follows
```

The header decrypted with the header key:

```
54 49 45 4e 30 31 30 30  00 04 00 00  40 0e 4a 99  33 cd cd 5c 09 31 37 7b 49 d6 75 b4 d5 7f c7 13 5a 0d 94 2c 05  00 00 00
"TIEN0100"               period 0x400 seed 0x994a0e40  key material (21 bytes)                                       padding
→ K1|K2|K3 = 32 e6 73 ab c1 49 c4 6e  7a a4 75 ce 5b a7 54 fe  c7 89 d6 40 d9 a1 b0 0b
```

Body after XOR (raw DEFLATE): `55 51 cb 6e 13 31 14 0d …`; inflated TIXC:

```
000000  54 49 58 43 30 31 30 30 2d 31 2e 30 3f 3e 3c 64  |TIXC0100-1.0?><d|
000010  6f 63 20 76 65 72 3d 22 31 2e 30 22 3e 3c 70 72  |oc ver="1.0"><pr|
000020  6f 70 65 72 74 69 65 73 3e 3c 70 72 6f 64 75 63  |operties><produc|
000030  74 3e 30 0e 02 3c 70 6c 61 74 66 6f 72 6d 3e 34  |t>0..<platform>4|   0e 02 = </product>
000040  0e 03 3c 73 77 76 65 72 3e f5 d3 d0 d0 a2 ff 43  |..<swver>......C|   f5 … ff = "5.3.0.0 "
000050  45 20 43 41 53 a0 d1 f5 ef 30 aa 57 69 6e 20 0e  |E CAS....0.Win .|   a0 … aa = " debug "
```

→ `<?xml version="1.0" encoding="UTF-8" ?><doc ver="1.0"><properties><product>0</product><platform>4</platform><swver>5.3.0.0 CE CAS debug Win </swver>…`

Third local header (the compiled module, method 8):

```
000541  50 4b 03 04 14 00 00 00 08 00 dc 70 66 51 c7 b7  |PK.........pfQ..|
000551  e9 42 3f 03 00 00 a5 04 00 00 0d 00 00 00 74 69  |.B?...........ti|   CRC 0x42e9b7c7, csize 831, usize 1189
000561  5f 73 79 73 74 65 6d 2e 6d 70 79                 |_system.mpy|
```

Central directory and `TIPD`:

```
0008ab  50 4b 01 02 14 00 14 00 00 00 0d 00 dc 70 66 51  |PK...........pfQ|   made-by 0x14, needed 20, method 13
0008bb  51 ca b8 39 02 02 00 00 96 04 00 00 0c 00 00 00  |Q..9............|
0008cb  00 00 00 00 01 00 20 00 00 00 00 00 00 00 44 6f  |...... .......Do|   internal 1, external 0x20, offset 0
…
00095b  49 50 44 00 00 00 00 03 00 03 00 af 00 00 00 ab  |IPD.............|   "TIPD" (from 0x95a), 3 entries, CD size 175
00096b  08 00 00 00 00                                   |.....|               CD offset 0x8ab, comment 0
```

A §8.2 document built by the probe writer before `cardIntendedData` was added (954 bytes) starts:

```
000000  2a 54 49 4d 4c 50 30 35 30 30 14 00 00 00 0d 00  |*TIMLP0500......|
000010  00 00 71 5d 79 01 ef ea 30 01 00 00 71 02 00 00  |..q]y...0...q...|   date 2026-11-17, CRC of the 625-byte XML, csize 304
000020  0c 00 00 00 44 6f 63 75 6d 65 6e 74 2e 78 6d 6c  |....Document.xml|
000030  0f ce d8 d2 81 06 86 5b 99 dd a2 3d d9 e9 4b d4  |.......[...=..K.|   Luna's constant header
```

## 11. Related containers

- `.tcc2`, `.tco2`, `.tct2` (CX II CAS, CX II, CX II-T OS updates) and `.tcc`/`.tco`/`.tnc` (older OS
  files) are not documents. The CX II ones are plain ZIP files (`manifest.txt` with SHA-256 hashes,
  `manifest.sig`, `manifest.cer`, `TI-Nspire.img`, `samples.zip`, …) signed by TI **[files]**; the driver
  only transfers them.
- `.tnsp` (TI-Nspire Navigator / PublishView documents): a ZIP variant whose files extract with a lenient
  ZIP reader except one stored in clear at the start **[src: hackspire xml_file_format]**; out of scope, no
  samples.
- `.tns` files built by Ndless tools are ordinary documents produced with Luna **[src: Luna PR #22]**.

## 12. Open questions

1. ~~Header key in the product~~: decided, `nspire-tns` embeds it ([§3.7](#37-legal-notes)).
2. The open items of [§8.7](#87-hardware-results) (PyLib import, `py:dirf`, CRC checking).
3. PyLib import rule: `.tns` name vs `.py` name; whether an editor page is required in a module.
4. Meaning of `mFlags` 1024, the `value` constants, Lua `version` (512 vs 34013703); `py:dirf` other than 0 and
   −10000000 (§7.3 has what TI 6.3 writes).
5. Where the password of a protected document is stored, so the previewer can detect it. No protected
   sample exists in the corpus.
6. Which OS version first accepts each document version (`0600`, `0601`, `0700`, `0900`, `0901`, `0905`).
7. Mapping of TI Private Use Area characters in math text, and the 2D math layout rules.
8. Graphs & Geometry and Data & Statistics object models (needed only for a richer preview).
9. `imgsize` in Document.xml and the BMP naming rule (does the handheld care if the name is arbitrary?).
10. How `h1 h2 w1 w2` encode moved dividers in general (one two-pane case is in §6.3), and which fields a resized
    Notes image changes (§7.1).

## 13. Sources and licences

This document states facts (layouts, algorithms, constants) only; no code from any source below is
included, and the probe code was written from the observed data. Nspire Desktop's implementation must be
written from this document, not ported from the projects below, and in particular not from the TIXC state
machines in TnsTools/tns-tool-wasm, which mirror TI's disassembled `phoenix.dll`.

| Source                                                                                                                                                                                     | What it provided                                                                                                                                             | Licence                                                              |
|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------|----------------------------------------------------------------------|
| Sample documents (TI, on this machine and on the test handheld)                                                                                                                            | the corpus; all **[files]** facts                                                                                                                            | TI copyright; structure studied, no content reproduced               |
| [Luna](https://github.com/ndless-nspire/Luna) (ExtendeD/Olivier Armand, Vogtinator, adriweb, Legimet) and fork [adriweb/Luna](https://github.com/adriweb/Luna); built locally as an oracle | writer conventions, fixed key triple, Python/Lua XML, version rules; issues #10, #11, #13, #14, #22, #26, #27, #29, #31, #32, #34, PR #35 (hardware reports) | MPL-1.1; `DES.c` © Eric Young (SSLeay licence); MiniZip (zlib-style) |
| [TnsTools](https://github.com/MaksimirKurtov/TnsTools) (`docs/REVERSE_NOTES.md`)                                                                                                           | header key, TIEN layout, TIXC tables, phoenix.dll attribute-reference caveat                                                                                 | MIT, © 2026 tnstools contributors                                    |
| [rust-tns](https://github.com/dev1837457/rust-tns) (`FORMAT.md`)                                                                                                                           | offset tolerance, CRC conventions, name rules                                                                                                                | MPL-1.1                                                              |
| [acewalt/tns-tool-wasm](https://github.com/acewalt/tns-tool-wasm)                                                                                                                          | copy of TnsTools; Program Editor template; TI-Planet thread                                                                                                  | no licence stated (all rights reserved); facts only                  |
| US patent application [US 2009/0055395 A1](https://patents.google.com/patent/US20090055395A1/en) (TI)                                                                                      | TIXC purpose, header, 0x0C/0x0E/0x0F, Unicode forms, reserved codes; abandoned 2011                                                                          | public record                                                        |
| [hackspire](https://hackspire.org/index.php/TNS_File_Format) pages TNS_File_Format, Document_management, xml_file_format                                                                   | `*TIMLP`/`TIPD`, ±6 offset, type numbers, `.tnsp`, old-OS behaviour                                                                                          | not stated on the pages; facts only                                  |
| TI education pages on CX II Python modules                                                                                                                                                 | PyLib behaviour, _Install as Python Module_                                                                                                                  | TI copyright; facts only                                             |
| TI-Planet, Omnimaga, Cemetech threads                                                                                                                                                      | history, patent warnings, tool landscape                                                                                                                     | forum posts; facts only                                              |
