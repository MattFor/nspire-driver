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
| **[TI]**         | seen in documents saved by TI-Nspire CX CAS Student Software 6.3.0.119 from 2026-11-28 on, built one change at a time and compared (the observed corpus, below)  |

Sample corpus (2026-11-17), 20 distinct documents: 10 from the documents folder of TI's desktop software (TI's PyLib modules,
MyLib libraries, the Stopwatch widget, _Getting Started_ and _Getting Started Python_; the folder holds 8 more
byte-identical copies) and 10 read from a TI-Nspire CX II CAS on OS 6.4.0.74 (`Playground.tns` and documents
in `/Tools`, `/Guides`). They were written by TI desktop software 3.6 to 6.0.3 and by handhelds on OS 3.2 to
5.3.2, plus older files without a version stamp; Luna 2.1 output built locally was used for comparison. All
80 entries decode, and every one (53 of them method 13 XML) matches the CRC-32 in the container.

Observed corpus (from 2026-11-28, **[TI]**): documents built in TI-Nspire CX CAS Student Software 6.3.0.119 under
Wine, one feature or option per document or page, saved by TI and decoded (Nspire Desktop's
`_study/corpus-observed/`, not in any repository). Facts from it are in §5 (rights, Boldness), §6.2 (Finance
Solver), §6.3 (page layouts, dividers), §7.1 (Notes), §7.2 (program output), §7.3 (Python), §7.4 (Program Editor),
§7.6 (Lists & Spreadsheet), §7.7 (Graphs, Geometry) and §7.8 (Data & Statistics). The same software also opened
documents that Nspire Desktop wrote and saved them again (round trips); what it kept and what it changed is noted
under each page type.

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
| `rights`              | empty, or `copyright` (author, year, owner, comments) / `publicdomain` (author, comments) entries        | empty in new documents; several entries may stand side by side (_Getting Started Python_ has two `copyright`, one with an empty `year`)                                                   |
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

`boldnessFactor` is the status bar's Boldness in percent, set in the Computer preview only: 150 in a new document,
then steps of 10 (150, 160, 150, 140, 130 saved `130`) **[TI]**. TI disables File ▸ View Copyright Information for
a document whose `rights` is empty **[TI]**.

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

Names ignore the case of every letter, Greek and Cyrillic too. The one exception is a capital Σ after the first
character: `stat.Σx` and `stat.σx` are two variables **[TI]**.

| `t` | Type                                        | Example `v`                                         |
|-----|---------------------------------------------|-----------------------------------------------------|
| 1   | list                                        | `{1,2,3.456,7}`                                     |
| 2   | matrix                                      | `[["Title","Quadratic Regression"]["RegEqn",…]]`    |
| 3   | number: an integer, a decimal or a fraction | `72.`                                               |
| 4   | any other expression                        | `x+1`, `√(2)`, `π`, `i+3`, `y=2*x`, `true`, `∞`     |
| 5   | string                                      | `"0.927791"` (quotes included, escaped as `&quot;`) |
| 6   | function                                    | `Func&#13;:…&#13;:EndFunc`, parameters in `p`       |
| 7   | program                                     | `Prgm&#13;:…&#13;:EndPrgm`, parameters in `p`       |

`f` flags seen: 0 (plain), 65536 = 0x10000 (`LibPub`, library public), 196608 = 0x30000 (`LibPriv`),
256 (internal hidden variables), 262144 = 0x40000 (DataQuest run lists) **[files]**; the bit meanings are
**[inferred]**. Bit 2 is a locked variable: `f="2"` after `Lock`, 65538 for a locked `LibPub` function, `f="0"` again
after `UnLock` **[TI]**. Type numbers 1, 3, 5, 6 match hackspire **[src: hackspire Document_management]**. Program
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
a page of three or four applications in all gets `clay` 6 or 7 with the dividers in the middle **[TI]** (static reading).
Ungroup (Ctrl+6) and Delete Application leave one-pane pages with `clay="0"` and full sizes **[TI]**. A
two-pane page whose divider was dragged to about a third was saved as `clay="1" h1="9500" h2="9500" w1="3531"
w2="3531"` **[TI]**. It mirrors the corpus page with `h1=5921 w1=9500`.

**Dragged dividers [TI].** A divider's value is its position from the left or top edge of the page in 1/10000.
A divider dragged about 168 px right of the middle of a page 1000 px wide was saved as `6687`. Drags on each
layout gave:

| `clay` | Drag                                                                    | `h1` | `h2` | `w1` | `w2` |
|--------|-------------------------------------------------------------------------|------|------|------|------|
| 1      | the divider 168 px right (page 1000 px wide)                            | 9500 | 9500 | 6687 | 6687 |
| 2      | the divider 150 px up (page 665 px high)                                | 2834 | 2834 | 9500 | 9500 |
| 3      | the main divider 120 px up                                              | 3248 | 3248 | 9500 | 5000 |
| 3      | the bottom row's divider 198 px right                                   | 5000 | 5000 | 9500 | 7000 |
| 4      | the top row's divider to a quarter of the width                         | 5000 | 5000 | 2500 | 9500 |
| 5      | the column divider 148 px right                                         | 5000 | 9500 | 6500 | 6500 |
| 5      | the left column's divider 130 px down                                   | 6935 | 9500 | 5000 | 5000 |
| 6      | the right column's divider 120 px up, then the main divider 142 px left | 9500 | 3248 | 3593 | 3593 |
| 7      | the vertical divider 142 px left                                        | 5000 | 5000 | 3593 | 3593 |
| 7      | the horizontal divider 100 px up                                        | 3571 | 3571 | 5000 | 5000 |

- The main divider, the one across the whole page, is written twice: `w1` = `w2` on `clay` 1, 5, 6; `h1` = `h2`
  on `clay` 2, 3, 7. On `clay` 4 it is `h1` = `h2` **[inferred]**: its main divider was not moved.
- `clay` 3: `w2` is the bottom row's divider. `clay` 4: `w1` is the top row's divider; a drag that starts on the
  main divider moves the top row's divider instead. `clay` 5: `h1` is the left column's divider, measured from
  the top. `clay` 6: `h2` is the right column's divider, measured from the top.
- `clay` 7 is a cross: one vertical divider across both rows, in `w1` and `w2`, and one horizontal divider across
  both columns, in `h1` and `h2`. It writes no 9500.
- A row or column without a divider of its own gets 9500 at the first drag on the page, also a drag that moves
  nothing: `h1` `h2` on `clay` 1, `w1` `w2` on `clay` 2, `w1` (top row) on `clay` 3, `w2` (bottom row) on
  `clay` 4, `h2` (right column) on `clay` 5, `h1` (left column) on `clay` 6. Its pane still fills the row or
  column.

Edit ▸ Page Layout ▸ Select Application (Ctrl+K), then Copy and Paste on a new page, puts a copy of the
application's `wdgt` on that page **[TI]**.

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
  of run K, `ppK` = the end of run K in characters from the start of the leaf: in a leaf of one run `pp0` is its
  length, and `small` plus a space in two runs is `np="2" id0="3" pp0="5" id1="4" pp1="6"` **[TI]**.
- `formatEntry` fields **[inferred]** from names: `fn0` font, `fs` size, `fst` style bits, `fc`/`tc`
  colours, `fest`/`feun`/`fesub`/`fesup` strike/underline/sub/superscript.
- Other node names: `1title`, `1subhead`, `1keyword` leaves (styled text), `0el` (math box: an expression
  with `0text`, `0paren`, `0power`, `0fraction`, `0sqrt`, `0matrix`, `0list`, `0system`, `0mline` children),
  `mbox` with `attr`/`out`/`err` (live math box with its result), `1widgetNode` (embedded image, §7.12),
  `1lineseg`, `cursor` (saved caret) **[files]**.
- The minimal form, with no `version` attribute, no `formatManager` and no run attributes, is used by a
  `0500` document on the test calculator **[files]**.
- `formatManager capacity` starts at 10 and grows by a quarter, rounded down, each time `tableSize` passes it:
  10, 12, 15, 18, 22. The corpus holds the pairs 11/12, 14/15, 15/15 and 20/22 **[files]**.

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
- TI runs the evaluated boxes when it opens a document, and a box wins over the stored variable: with `a` = 10 in `sym` and
  the box `a:=5`, `a+1` shows 6 **[TI]**. The document does not count as changed.
- A box that gave a variable its value loses the definition when something else sets the variable: `a:=5` becomes `a` in the
  stored text too. `Define f(x)=x^2` stays **[TI]**.
- Enter in a box evaluates it and then starts a new paragraph holding a new, empty math box with the caret in it.
- Actions ▸ Deactivate All sets `active="false"` on every box and keeps `out` and the result node; such boxes are
  drawn on a grey background.
- TI 6.3, saving a document that has a deactivated evaluated box, wrote `<updatevars>_</updatevars>` after its
  `out` (seen 2026-12-05, on a box Nspire Desktop had written without it). Its meaning is not known.
- An active box is evaluated again when TI opens the document: a box saved with the result `a+1` before `a`
  was defined (and `a:=5` stored on another page) was saved back by TI with `6` in `out/full` and the result
  node, and without `readonly` on that node. The handheld shows `6` for the same box too **[HW]**.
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
`wdgt` **[TI]**. Resizing changes only `baseWidth`, `baseHeight`, `scfactorw`, `scfactorh`, `ratiow` and `ratioh`:
a corner drag from 64 × 48 to 81 × 60 gave `scfactorw` 1.265625 (81/64), `scfactorh` 1.250000 (60/48), `ratiow`
0.265574 (81/305) and `ratioh` 0.283019 (60/212). `width`, `height`, `crop`, `ratiox` and `ratioy` stay; a drag
of the right edge changes only the width fields **[TI]**.

**Chem box [TI]** (Insert ▸ Chem Box, Ctrl+E): a `0el` with `flags="32"` and no `mbox`, holding one `0el` with
the text. Typing `H2O+O2` stores `H₂O + O₂`: digits as Unicode subscripts, spaces around `+`:

```xml
<node name="0el" flags="32" id0="1"><node name="0el" id0="1"><leaf name="0text" np="1" id0="1" pp0="8">H₂O + O₂</leaf></node></node>
```

**Q&A page [TI]** (Templates ▸ Q&A): the widget holds `np:fmqatq` (the question) and `np:fmqata qah="0"` (the
answer), each an escaped r2dtotree, and no `np:fmtxt`. Templates ▸ Hide Answer (Q&A) sets `qah="1"` and keeps the
answer text. Templates ▸ Default on a Q&A page asks nothing and writes an `np:fmtxt` holding the question's
paragraphs, then the answer's.

**Proof page [TI]** (Templates ▸ Proof): `np:fmprfs` (the Statements column) and `np:fmprfr` (the Reasons
column), each an escaped r2dtotree, and no `np:fmtxt`. The two trees are independent: rows are not linked. Tab
moves the caret to the end of the other column, and Enter adds a paragraph to the column it is in.

**Comment [TI]** (Insert ▸ Comment ▸ Teacher): plain text runs in the paragraph, `[Teacher: ` and `] ` in a
formatEntry with `fst="1"` (bold) around the typed text in the default entry:

```xml
<leaf name="1word" np="1" id0="0" pp0="7">before </leaf><leaf name="1word" np="1" id0="1" pp0="10">[Teacher: </leaf>
<leaf name="1word" np="1" id0="0" pp0="8">teacher </leaf><leaf name="1word" np="1" id0="0" pp0="5">note </leaf>
<leaf name="1word" np="1" id0="1" pp0="2">] </leaf>
```

Insert ▸ Comment ▸ Reviewer writes `[Reviewer: ` the same way. In both, the typed text ends with a plain space
before the bold `] `.

**Shapes [TI]** (Insert ▸ Shape): a shape is a text leaf of its own that holds what is typed after it, one run
as in a `1word`. Leaf names: `1angle`, `1tri`, `1circle` (these three with `ef="0"`), `1line`, `1lineseg`,
`1ray`, `1vector`. An empty Angle between empty `1word` leaves is `<leaf name="1angle" np="1" id0="0" pp0="0"
ef="0"/>`; a Triangle followed by `in` is `<leaf name="1tri" np="1" id0="0" pp0="2" ef="0">in</leaf>`. On a page
without a `formatManager`, TI also reads a shape leaf with no run attributes, and adds its default entry on save.

**Text formats [TI].** One formatEntry per distinct combination, referenced by `idK`; entry 0 is the default
(`tc="1"`, `fc="268435199"`, `fs="11"`, `fn0="TI-Nspire Sans"`).

- `tc` of entry 0 is `1` in all 42 documents TI 6.3 saved in the observed corpus; older documents (a `0500`
  document from the handheld) write `0`. Both show black text **[files]**.
- `fst`: bold 1, italic 2, both 3. `feun`, `fest`, `fesub`, `fesup` are `1` when set; setting subscript clears
  superscript.
- `fs` is the point size from the size list (`7`, `9`, `10`, `11`, `12`, `16`, `24`); A+ and A− step through that
  list (`9` → `10` → `9`). TI reuses an equal `formatEntry` and adds no new one. A new paragraph keeps the font
  of the paragraph before it.
- TI marks a run the user formatted with `ucf="1"`, and a bold or italic run also with `ucfa="1"`. Comment and
  template runs carry neither. TI does not need them: it opens runs without them and adds none on save.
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

**Round trip [TI].** TI 6.3 opened Notes pages written by Nspire Desktop (colours, fonts and sizes, comments, the
seven shapes, Proof) without a message and saved the same text and formats. On save it counts `entryRefCnt`
again, joins one-run leaves into word leaves of several runs, re-wraps a long paragraph into one `1rtline` per
laid-out line, and adds its default entry to runs that name none.

**Slider [TI].** `<leaf name="1widgetNode" widgetType="2" id0="0" sliderString="…"></leaf>` stands between the `1word`
leaves of a line. The attribute is the escaped XML of the fields of §7.7 "Sliders", without a prefix. `SliderX` and
`SliderY` are 4, both ratios `0.000000`, and `SliderHeight` is 114.

- `out/warn` of a math box lists the codes of its warnings: `{10009,10012}` **[TI]**.
- A math box that gave a variable its value loses the definition when something else sets the variable: the stored text
  `a:=5` becomes `a`, and `7→c` becomes `c`. `Define f(x)=…` stays **[TI]**.
- TI writes `formatEntry` `cc` from the format and does not read it back, so it cannot carry the line colour of a
  shape through a save **[TI]** (static reading).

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

**Program output [TI].** The lines a program shows (`Disp`) are saved with its history entry in `sp:intr`,
followed by `sp:left` 0, as an r2dtotree: one `1para`/`1rtline` per line, strings in `1word` leaves, values in
`0el` nodes with `flags="16"` and one `0text`. Items stand one thin space (U+2009) apart: `"k= "`, the value, an
empty word. TI's caret is in the last word of the first line, and `entryRefCnt` is the number of elements with
`id0` plus 1. An entry that showed nothing has no `sp:intr`. A top-level `Disp 5,"a"` is saved the same way. TI
showed such lines written by Nspire Desktop when it opened the document and kept them byte for byte on save.

More program output forms **[TI]**:

- The echo of `Request "Width",wd` (answered 7) and the line of `Text "hi"` are saved with `sp:left` 1, as plain
  words (`Width `, `7`; `hi`) with no `0el`. TI shows them left-aligned. An entry with `Disp` lines keeps
  `sp:left` 0. An entry that mixes both was not seen.
- `Disp 1/3,0.5,x+1,{1,2}`: each value is an `0el flags="16"`. `1/3` is an empty `0text`, a `0fraction` with
  `0el` 1 over `0el` 3, and an empty `0text`. The list is an empty `0text`, a `0list` holding `0el` `1,2`, and an
  empty `0text`. `0.5` and `x+1` are one `0text` each.
- `DispAt 3,"a":Disp "b"` with nothing shown before saves four lines: two empty `1para`s, `a`, then `b`.
- A program that shows 2500 lines keeps all of them in `sp:intr`: 2500 `1para`s, `sp:left` 0. TI's cap, if any,
  is above 2500.
- `getKey()` on the entry line gives `sp:disp` `""`.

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
have only Notes and Calculator pages plus the `sym` table **[files]**. They store indentation as leading spaces
in the body lines of the `sym` value (`&#13;:  Local i,…`) **[files]**.

Saved form **[TI]**:

- OK in the New dialog stores the empty program at once: `sym` value `Prgm&#13;:&#13;:EndPrgm` (one empty body
  line), `pe:laststoredexpr` `Define [LibPriv |LibPub ]name()=`, a line feed, then the same block. Later edits set
  `pe:dirty` to 1; `sym` keeps the last stored form.
- `sym` `t="7"` for Prgm, `t="6"` for Func; `f="65536"` LibPub, `f="196608"` LibPriv, `f="0"` none.
  `pe:visibility` is written, with its trailing space, only for library programs.
- `pe:laststoredexpr` spells powers as `x^(2)`, `sym` as `x^2`.
- Round trip: TI opened Program Editor pages written by Nspire Desktop without a warning and ran their programs.
  Stored programs kept `pe:dirty` 0; an unstored one showed `*` before its name. On save TI kept `sym` and
  `pe:laststoredexpr` byte for byte and added its syntax-colour runs to `pe:editor`, with the same text.
- Run (Ctrl+R) in the editor of a stored program inserts a new Calculator page right after the editor's page,
  even when a Calculator page comes later, and puts `NAME()` on its entry line. Not seen: a Calculator on the
  editor's own page or on the next page.
- `sym` keeps a definition with 256 nested `If … EndIf` blocks, and TI runs it: a reader must not cap nesting at
  32.
- A string in `pe:editor` is a node of its own between two `0text` leaves, the last of which can be empty:
  `<node name="0mline">"<node name="0el"><leaf name="0text">TEXT</leaf></node>"</node>`. TEXT holds a quote as one
  character; `sym` and `pe:laststoredexpr` double it. A quote in a plain `0text` leaf is a character of the text: TI
  doubles it at the next store, and `Disp "a"` becomes `Disp ""*a*""`.
- A one-line function (`f(x):=x^2+1`) has no `0func` node: the second row of `0mlstatement` holds the expression.
  `pe:laststoredexpr` is `Define f(x)=`, a line feed and `x^(2)+1`; `pe:dirty` is 0.
- After a store TI writes brackets as `0paren` leaves (`data` 0 and 2147483648). It also reads brackets in a text leaf.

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
- A new script page of TI 6.3 has `mFlags` 0, `value` 0, `cry` 0, `legal` none, `schk` false, a GUID, `_VER` `1:1` and
  script version 34013703 **[TI]**.

Metadata entries (`sc:mde`), read from TI's code **[TI]** (static reading):

| Name    | `prop`       | Value                                                                                                          |
|---------|--------------|----------------------------------------------------------------------------------------------------------------|
| `_VER`  | `0x8000000`  | `1:1`                                                                                                          |
| `TITLE` | `0x80010000` | the title                                                                                                      |
| `REQAL` | `0x8000000`  | lowest API level that runs the script, `major:minor`; no entry when the user empties the field                 |
| `TARAL` | `0x8000000`  | target API level, `major:minor`                                                                                |
| `PERM`  | `0x8000000`  | bits: 1 unprotected, 2 view only, 4 run only, 8 locked; 0 also means unprotected; 2 and 4 come with 8 (10, 12) |
| `PASSW` | `0x20000100` | Base64 of two parts: the Base64 text of the SHA-1 of the password in UTF-8, then a zero byte                   |
| `_RES`  | `0x4000000`  | the string list above                                                                                          |
| `BLERQ` | not known    | one number; its meaning is not known                                                                           |

- By `prop`: `0x8000000` is whole numbers joined with `:`, `0x4000000` a string list, `0x80000000` plain text.
- `sc:state` holds the Lua text that the script's `on.save` returned.
- TI puts one line before a script whose `version` low half is not `0x207` (Luna writes 512), so its error messages
  count one line more there. Version 34013703 (API 2.7) has no such line.

### 7.6 Lists & Spreadsheet (`tabulator`)

`tb:showingLnS`, then `tb:table` → `tb:rowHeights`, `tb:columns` → `tb:column type="cell-column"|"formula-column"`
with `tb:globalName` (the list variable the column is bound to, optional), `tb:columnWidthNative`,
`tb:columnWidth`, `tb:columnCharWidth`, `tb:columnFlags`, `tb:formula` (column formula, formula columns),
`tb:cells` → `tb:cell` (`tb:rowId` 1-based, `tb:formula` e.g. `=0.5377358490566`, `tb:data` the value).
Also `tb:color` (cell colours) **[files]**. A bound column may have no cells: its data is the list in `sym`
**[files]**.

**Widget.** `wdgt type="tabulator" ver="1.0"`, prefix `tb`. Children in order: `mFlags`, `value` 2, `cry`, `legal`,
`schk`, `guid`, `showingLnS`, `table`, `color`, `functiontable` **[files]**. `table` holds `rowHeights` (empty
unless a row was resized, below) and `columns`, which always holds 26 `column` elements, A to Z, also when most
are empty **[files]**.

**A new page [TI].**

- `mFlags` 1024, `value` 2, `cry` 0, `legal` none, `schk` false, `showingLnS` 1.
- Each of the 26 columns: `<tb:column type="cell-column"><tb:columnWidthNative>70</tb:columnWidthNative>
  <tb:columnWidth>68</tb:columnWidth><tb:columnCharWidth>8.000000</tb:columnCharWidth><tb:columnFlags>0
  </tb:columnFlags><tb:cells></tb:cells></tb:column>`. The default width is 68 (_Getting Started_ has 72).
- `tb:color version="2.0"` holds only `tb:columns` with 52 zeros.
- `tb:functiontable`, with its own `xmlns:tb="urn:TI.FunctionTable"`: `defaultColumnWidth` 70,
  `defaultIndependantStartValue` 0.0, `defaultIndependantStepValue` 1.0, `defaultIndependantAutoModeValue` 1,
  `defaultDependantAutoModeValue` 1, then `tb:table/tb:columns` with two columns. `function table independant
  column`: native 70, width 68, characters 8.000000, flags 0, `nvColumnWidth` 45, `autoSize` 1. `function table
  dependant column`: native 234, width 68, characters 8.000000, flags 0, `nvColumnWidth` 0.

**Columns [files].**

- Children in order: `globalName` (only when the column is named), `columnWidthNative`, `columnWidth`,
  `columnCharWidth`, `columnFlags` 0, `formula` (formula columns only), `cells`.
- Width triple: `columnWidthNative` = `columnWidth` + 2; `columnCharWidth` = (`columnWidth` − 4) / 8, written with
  six decimals (`59` → `61`, `6.875000`; `72` → `74`, `8.500000`; `110` → `112`, `13.250000`).
- A column formula is stored with its `=`, and list names in it carry a quote mark:
  `=QuadReg('xcoord,'ycoord,1 ): CopyVar Stat.RegEqn,'f2: CopyVar Stat., Stat2.`. Such a column is
  `type="formula-column"`, and its results are cells of the same form as typed numbers, at most 14 significant
  digits.
- Data ▸ Data Capture stores the column formula `=capture('v,1)` (Automatic; Manual is `=capture('v,0)`), and the
  column `type` is `capture column`, with a space. Each captured value is a cell
  `<formula>=1</formula><data>1</data>` **[TI]**.
- Resize ▸ Maximize Column Width writes `columnWidth` 228 (28 characters) and Minimize 44 (5 characters), whatever
  the column holds **[TI]**.
- A named column has a list variable of the same name in the problem's `sym` (`t="1"`) holding the column's
  values; an empty named column has `{}`. Naming column A `xs` with 1, 2, 3 in it adds `globalName` and
  `<e t="1" f="0" c="0"><n>xs</n><v>{1,2,3}</v></e>` **[TI]**.

**Cells and entries.**

- _Getting Started_ stores a typed number as its own formula: `formula` `=0.5377358490566`, `data`
  `0.5377358490566`; strings keep their quotes in both (`="Title"`, `"Title"`); negative numbers use U+2212 in
  both **[files]**.
- TI 6.3 writes no `=` for a typed entry and stores it unevaluated, the same text in `formula` and `data`: `1`,
  `1/3`, `2+3`, `qq`, `x+1`, `2/4`, `12345678.123456`, `"abc"` (quotes kept). It rewrites `-5` as `−5` and `1.50`
  as `1.5` **[TI]**.
- The grid shows a number entry evaluated and right-aligned (`2/4` shows `1/2`). Other entries show as typed and
  left-aligned (`2+3`, `x+1`, `qq`; `"abc"` shows `abc`) **[TI]**.
- A formula entry keeps its text in `formula` and its result in `data`: `=a1*2` / `2`, `=$a$1+1` / `2`,
  `=sum(a1:a3)` / `6` **[TI]**.
- A gap in a named column is a cell `formula` `_`, `data` `_`; the list holds `_` (`{1,2,3,_,5}`). A formula
  column's results are cells `=2` / `2`, a void result `_` / `_` **[TI]**.
- A bound column that the Calculator changes (`xs:={4,5}`) gets cells `=4` / `4`, and its rows past the new length
  go. A column named after an existing list takes its values the same way. Formulas that read the column follow in
  the same save: `=xs+1` in column C gets `=5`, `=6`, and `=a1*2` in D1 gets `8` **[TI]**.
- Naming a second column after a list that a column already holds opens `Link Error` (`Cannot link to same
  list/variable twice`); the column stays unnamed **[TI]**.
- Insert ▸ Insert Row on A2 inserts a row in every column. Named and formula columns get a `_` cell at row 2, and
  their lists a `_` (`{4,_,5}`). References at or below the row shift: `=sum(a1:a3)` becomes `=sum(a1:a4)`;
  `=$a$1+1` and `=a1*2` stay **[TI]**.
- Data ▸ Generate Sequence with u(n) = `n^2`, n0 1, nMax 5 (nStep 1, no initial terms, no ceiling) sets the column
  formula `=seqgen(n^2,n,u,{1,5},{},1)` and the cells `=1` to `=25` **[TI]**.

**Statistics output [TI].** One-Variable Statistics of `xs` (column A), run from B1 with `1st Result Column:` `c[]`,
writes two columns. C, a cell column, gets the labels as string formula cells: `="Title"` / `"Title"`, then `x̄`,
`Σx`, `Σx²`, `sx := sₙ₋₁x`, `σx := σₙx`, `n`, `MinX`, `Q₁X`, `MedianX`, `Q₃X`, `MaxX`, `SSX := Σ(x-x̄)²`, with
the private-use glyphs U+F003 and U+F043 for x̄ and ₙ. D becomes a formula column `=OneVar(xs,1): CopyVar Stat.,
Stat1.` with `="One-Variable Statistics"` in row 1 and the values `=3.` to `=10.` below it. `sym` gets every
`stat.*` variable and a `stat1.*` copy of each. A regression's `Resid` row holds the whole residual list as one
string cell (`="{−0.314…,…}"`), taken from `stat.values` **[TI]**.

**Distributions and Draw [TI].**

- A distribution from the Statistics menu goes into the cell as TI writes it, lower case, with an ASCII `-` before
  `∞`: `=normcdf(-∞,1,0,1)` / `0.84134474043687`, `=normcdf(1,2,2,0.5)`, `=tpdf(0.5,3)`, `=χ²cdf(1,4,3)` (χ²
  kept). The eight Pdf and Cdf forms store the cell at OK. Inverse Normal and Binomial Pdf use the Calculator's
  form: OK types the command into the cell editor, and Enter stores `=invnorm(0.975,0,1)` / `1.9599639859915` or
  `=binompdf(10,0.5,3)` / `0.1171875`.
- Draw (`Shade area` on a Cdf, `Plot pdf` on a Pdf, `Shade P Value` on a test; the box starts unchecked) adds a
  link block. In a cell it follows `<tb:data>`; in a formula column it comes before `<tb:formula>`:
  `<tb:dnsLink><tb:functionName>normCdf</tb:functionName><tb:symbolNames> zzz_p1 zzz_p2 zzz_p3
  zzz_p4</tb:symbolNames><tb:paramValues> 0 1 0 1</tb:paramValues><tb:numberOfParams>4</tb:numberOfParams>
  <tb:statIndex>37</tb:statIndex><tb:stat>0</tb:stat></tb:dnsLink>`. Each text value starts with a space, and
  `functionName` is TI's mixed-case name.
- The `symbolNames` are new problem variables (`sym`, `t="6"`) that hold the parameters. Their numbers go on from
  the problem's last `zzz_pN`. A Pdf's x value is in `paramValues` but gets no variable (`normPdf`: ` zzz_p5
  zzz_p6`, ` 0.5 0 1`, 3 parameters). A test's variables hold evaluated values: `a[]` is stored as `{1,2,3}`.
- `statIndex`, each number read in a file that TI saved **[TI]**: z Test 15, t Test 16, 2-Sample z Test 17, 2-Sample t
  Test 18, 1-Prop z Test 19, 2-Prop z Test 20, χ² GOF 21, 2-Sample F Test 23, Normal Pdf 36, Normal Cdf 37, t Pdf 39,
  t Cdf 40, χ² Pdf 42, χ² Cdf 43, F Pdf 44, F Cdf 45. The order of the Statistics menu does not give the numbers after
  43. TI's software ends when it opens an F Pdf with 49, so write only numbers from this list.
- `stat` is 0 for a distribution and for a test with the Data Input Method `Data`. It is 1 for `Stats` and for a test
  without that choice (1-Prop, 2-Prop, χ² GOF) **[TI]**.
- Each Draw adds a `TI.DataGrapher` pane (`PlotType galileoType="4"`, `mFlags` 3072) after the Lists widget, in
  Draw order. One pane: `card clay="1"`, `h1` `h2` 10000, `w1` `w2` 5000 (Lists left). Two: `clay="6"`, `h1` 10000,
  `h2` 5000 (the new pane bottom right). Three: `clay="7"`, all four 5000 (the third bottom left). A fourth Draw
  adds a page after it (`clay="0"`) that holds only the new pane (`dg:Height` 212, `Width` 318) and shows it.
  TI writes each pane's own `Height`, `Width` and plot rectangles (a half-width pane has `Width` 158). One undo
  after the fourth Draw takes back only the cell; the new page and its variables stay.
- A distribution pane holds one `PlotElement ElementType="Function"`: `FunctionType value="8"` `StatFunction`, a
  `FunctionSubType` such as `14` `Auto_Normal_PDF`, `Expression` `normPdf(zzz_dummy,zzz_p3(),zzz_p4())` (also
  `tPdf(zzz_dummy,zzz_p9())`, `χ²Pdf(zzz_dummy,zzz_p12())`), `IndependentVar` `zzz_dummy`, `AutoLaunchVars` the
  same variables and `TextLine1` `normPdf(x, 0, 1)`, with a thin space U+2009 after each comma. `Caption` is a
  space. A Cdf pane draws the Pdf with a `ShadedRegion`: `RegionEdge1` and `RegionEdge2` the bounds, `IsCDF` 1,
  `LowerBoundStr` and `UpperBoundStr` their variables, `ShadedColor` 12632512. The plot shows `Area: .539788`
  (six significant digits, not stored).
- A test pane: `FunctionType value="9"` `TestFunction`, `FunctionSubType` 18 `zTest_1Sample` or 19
  `tTest_1Sample`, `Expression` `zTest zzz_p7(),zzz_p8(),zzz_p9(),zzz_p10(),zzz_p11()`, `Hypothesis` the last
  variable, `TextLine1` `z = 2.2361`, `TextLine2` `PVal = 0.0253`, no `ShadedRegion`. The plot shades both tails.
- `FunctionSubType` values, read from TI's code **[TI]**: 13 Normal_PDF, 14 Auto_Normal_PDF, 15 Auto_t_PDF,
  16 Auto_chi2_PDF, 17 Auto_F_PDF, 18 zTest_1Sample, 19 tTest_1Sample, 20 zTest_2Sample, 21 tTest_2Sample,
  22 zTest_1Proportion, 23 zTest_2Proportion, 24 chi2Test_GoodnessOfFit, 25 FTest_2Sample, 26 NormalQuantile.
- Windows: normal μ ± 3.5σ, t −5 to 5 (df 3), χ² 0 to 15.6969 (df 3), z −3 to 3; y from 0 to 1.2 × the curve's top
  (z Test 0 to 0.5). The x label is `x` (`LabelMode` 2), `z` (3), `t` (4) or `χ²` (5, text `Chi2`); y is `Density`
  (1). The t and χ² rules rest on one sample each.

**Row height [TI].** Actions ▸ Resize ▸ Resize Row Height stores
`<tb:rowHeights><tb:rowHeight><tb:id>2</tb:id><tb:height>108</tb:height></tb:rowHeight></tb:rowHeights>` first in
`tb:table`, before `tb:columns`. The default height is 27, and one key press changes it by 27.

**Table mode [TI].** Table ▸ Switch to Table sets `showingLnS` 0 and shows the page's function table. It switches
also when the problem has no function, after a notice. Picking `f1` in an empty column's head stores the
dependent column `<tb:formula>f1(x):=x*x</tb:formula>` and adds an empty dependent column, as the Graphs split
table writes. Switching back sets `showingLnS` 1 and keeps the cells, the row heights and the function table.

**Function table [TI].**

- A Lists pane that Ctrl+T switches to a table beside a Graphs pane has no `variant`; a split-screen table has the one
  of its graph (§7.7).
- Resize Column Width goes in steps of 8. Maximize stores `columnWidth` 228 on a full page and 143 beside a Graphs
  pane, Minimize 44.
- `Independent: Ask` stores the typed rows as cells of the independent column, unevaluated: `<tb:rowId>1</tb:rowId>
  <tb:formula>=1/2</tb:formula><tb:data>1/2</tb:data>`. They stay when Independent goes back to Auto.
- `Dependent: Ask` stores the rows whose value shows as the column's `askCell` numbers, from 1 at the table's start.
  Under Auto the list holds the rows in view.
- A step of 0 is stored as `0.`. The table's columns are its own: a new graph adds none to a split-screen table that
  had a column deleted, and Delete Column keeps the function and its graph.

**Colour [files].** `tb:color version="2.0"` holds `tb:columns`, 52 hex digits, and on one page `tb:cells`, base64
of 1041 zero bytes. One page has `F886` followed by zeros; the layout is not decoded.

**Round trip [TI].** TI opened and saved a page written by Nspire Desktop (a named column with a `_` gap, a
formula column with `=v` and `_` cells, `=a1*2`, `2+3`, `"abc"`, `−5`, width 100, an inserted column) with every
field kept. Its one change: the function table's independent column, `nvColumnWidth` 45 becomes 50. On a page
with One-Variable Statistics output and a Data & Statistics pane, TI also sorted `sym` by name, added a function
`stat.stat` (`t="6"`), and set the dependent column's `columnWidthNative` from 234 to 74.

### 7.7 Graphs & Geometry (`TI.GeoGrapher`)

`gg:fig` with `gg:objs` (the construction: functions, points, constraints), `gg:geos`, `gg:geou`, view
fields (`gg:w`, `gg:h`, `gg:vpx`, `gg:vpy`, `gg:scle`, …), animation and trace settings, embedded
`gg:wdgt` children of types `EditingLine`, `NewEditingLine`, `TextEdit`, `Ambiguity`, `Container`, `Image`
**[files]**. Graphed functions also exist as `sym` functions (`f1`, `f2`, … with `p="x"`) **[files]**.

The rest of this section was read from documents TI 6.3.0.119 saved with one feature each (Handheld page size,
default settings): a new Graphs page, f1 to f12, a hidden function, every Zoom item, Window Settings, the Analyze
Graph items, and a new Geometry page with points and a circle.

**Widget [TI].**

- `wdgt type="TI.GeoGrapher" ver="1.0"`, namespace `urn:TI.GeoGrapher`, prefix `gg`. Children in order:
  `mFlags` (3072 on a new page), `value` 1, `cry` 0, `legal` none, `schk` false, `guid` (32 hex), `anim_x` 10,
  `anim_y` 35, `fig`, then eleven empty `gg:wdgt` elements (`Container`, four `NewEditingLine`, four
  `EditingLine`, `TextEdit`, `Ambiguity`) **[TI]**.
- `fig` holds `ver` 10, `objs` (the construction), `tool` (one element per tool, see below), then page fields:
  `anim`, `w` 100, `h` 100, `vpx`, `vpy`, `geos` 1, `geou` cm, `mode` (1 Graphs, 2 Geometry, 0 Geometry with the analytic window, 3 3D Graphing), `trst`, `trmd`,
  `trpi`, `trcm`, `bkgp`, `gcid`, `scle`, `rscl`, `dpik`, `qmax`, `prek`, `aspa`, `aspp`, `aspo`, `afsh`, `acod`.
- `trst` is the Trace Step and `trmd` its source: Automatic is `trst` −1 (U+2212) with `trmd` 0, a step typed in
  Trace ▸ Trace Step is that step with `trmd` 1 (`0.25`), and Zoom – Decimal writes `0.1` with `trmd` 2. Zoom –
  Standard after Zoom – Decimal brings back the typed step, which TI keeps in memory, not in the file.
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

**Tick steps [TI].** Let S be the axis span scaled to a 320-pixel axis: the x span, or the y span × 1.5 on a
handheld page. The steps TI wrote after Window Settings, Zoom In and Zoom Out:

| S                                               | Step |
|-------------------------------------------------|------|
| 10 (Zoom In)                                    | 0.2  |
| 11.5, 12, 12.5, 12.57, 13.3, 15, 16, 17, 18, 19 | 0.5  |
| 19.5, 20, 24, 30, 40, 45                        | 1    |
| 50, 55, 60, 63.9, 110                           | 2    |
| 120, 180                                        | 5    |

The step changes from 0.2 to 0.5 between 11 and 11.5, to 1 between 19 and 19.5, to 2 between 45 and 50 and to 5
between 110 and 115: the same rule repeats by tens. No single minimum gap between tick marks explains it.

**Entry line [TI].** Ctrl+G shows the entry line without marking the document changed; `ToolGrapher/vis` is written
when the document is saved.

**Analyze Graph [TI].** Zero, Minimum, Maximum, Inflection and Intersection each add four objects:

- `point`, `par` the graph (Intersection: both graphs), constructor `pgrng` (`pggrng` for Intersection): `min`,
  `max` (the bounds as clicked, in whole handheld pixels), `poi` (1 zero, 2 minimum, 3 maximum, 4 inflection,
  5 intersection), `rgt` 1, `frtx` `frty` `scdx` `scdy` 0; then `x` `y` (page units), `acol` 65536, `adst` 0, `ansy`
  0, `asho` 1, `aloc` 0, `lbl` empty, `stat` 0.
- Two `number` objects, `par` = the point and the axes (`31 1 `), `coord_p/ty` 0 (x) and 1 (y), `num` the value
  (13 decimals: `3.1415926535898`, `−1.9984014443253−13`), `cpr` 0, `anst` 0, `apre` 4, `aloc` 0, `asho` 1, `acol`
  65536, `tge` empty, `anfc` 1, `stat` 16.
- `text`, `par` = both numbers and the axes, `an_text_` (`dx` 0, `dy` −0.3, `t` 0, `px` `py` = the point's x and
  y − 0.1875), `chrs` five runs, one per line: `4 1 2 1 0 0 (`, `1 2 1 0 0 1 3.142`, `5 3 2 1 0 0 ,`,
  `2 4 1 0 0 2 0`, `3 5 2 1 0 0 )`; `x` `y` the point's page position (y 0.3 lower), `w`, `h` 2.2138364779874,
  `atco` 1. TI shows it as `(3.142, 0)` below and right of a black dot.

The other Analyze Graph items:

- dy/dx: a `point` `pton_g` on the graph (`t` = x, `rstv` 0, `eqnm` 1, `gcrx` `gcry` `aani` `aanb` `sg` 0), a
  `number` `dydx_g` (`par` the graph and the point, `acol` 0) and a `text` `text_` that shows it (`0.5179`).
- Integral: two bound points, a `number` `intg_g` (`par` the graph and both points), its `text_` (`t` 0.5) and an
  `integral_hint` (`afco` 12632512, the grey fill).
- A bound that snapped to a point of interest is a `point` `obj_seq` (`i` the index) on a `sequence` `pts_lg`
  (`par` the x axis and the graph, `xmin` `xmax` the window). A bound on the x axis is a `point` `pton_a` (`type`
  1, `t` = x).
- Bounded Area: two `pton_g` points, a `number` `area_gg` (`par` both graphs and both points), its `text_` and an
  `area_hint`.
- Integral with the upper bound clicked first: `par` of the number keeps the click order, and the value keeps
  its sign (1.0613238634212 for −1.5 to −π). A click near a bound point already there reuses that point.
- Nothing between the bounds: TI shows `No zero found within the specified bounds` and still saves a broken
  point: `pgrng` with the bounds, `x` `y` 0, both `coord_p` numbers 0 with `apre` 1, and a `text` with empty runs
  at page (0, −0.3). A writer must not copy this form.

**Other entry types [TI].** Each type keeps its name history in `tool`: `ToolGrapher` `phs` `*x1;y1*` and `pohs`
`*r1*`, `ToolSequenceGrapher` `sqhs` `*u1*`; `ToolDiffEqGrapher`, `ToolScatterPlotGrapher`, `ToolCustomGrapher`,
`ToolConic` and `Tool3DGrapher` each have `vis` 0.

- Parametric `x1(t)=cos(t)`, `y1(t)=sin(t)`: two `expression`s (`prms` t, `xtpe` 1, `lbl` x1 and y1, `stat`
  8208), a `systexpression` (`par` both, `r_systexpr` and `lbl` empty, `stat` 16), a `graphp` and a `label`
  `lbl_gp`. `graphp` has `par` the axes and the systexpression; `graphp_e` with `step` π/24, `nmpt` 47, `tmin` 0,
  `tmax` 2π; then `expu`, `expv` (the bodies), `preu` x1, `prev` y1, `pvar` t, `alco`, `apst` 0, `apth` 0, `asho`
  1, `adsp` 0, `alps` 0, `stat` 0. The label's `chrs` is `1 1 3 0 0 0 system(x1(t)=cos(t),y1(t)=sin(t))`. `sym`
  gets `x1` and `y1`, `t="6"`, `<p>t</p>`.
- Polar `r1(θ)=2*cos(3*θ)`: an `expression` (`prms` θ, `lbl` r1), a `graphpol` and a `label` `lbl_gpol` (`thta`
  the angle it hangs at, `dx` `dy` 0). `graphpol` holds `graphpol_e` as `graphp_e`, then `exp`, `pre` r1, `pvar` θ,
  `alco`, `apst` 0, `apth` 0, `asho` 1, `adsp` 0, `apcs` 0, `alps` 0.
- Relation `x^2+y^2=9`: an `expression` (`prms` `x,y`, `xtpe` 4, `lbl` rel1, `relv` with templates spelled out,
  `x^(2)+y^(2)=9`), a `graph_r` and a `label` `lbl_gr` (`eqnm` 1, `chrs` the relation). `graph_r` holds `graph_rg`
  (`step` π/24, `nmpt` 49), `rllb` rel1, `rlst` the relation, `rlfl` 1, `arls` 255, `rlmp` 0, empty `clab`, `cful`
  (`cir_center(0,0,3)`: TI saw a circle), `lbpf` 1, `cnct` 0, `expr`, empty `pref`, `type` 0, `alco`, `afco`
  268435199, `apst` 0, `apth` 0, `asho` 1, `alas` 2, `adsc` 0, `alps` 0. `sym` gets `rel1` (`t="6"`, `<p>x,y</p>`).
- Inequality `y>x^2` (rel2, red): `expression` `xtpe` 3, `relv` `x^(2)`; `graph_r` `step` 0.4, `rlfl` 7, `cful`
  `par_vtx_x(1,0,0)`, `type` 2, `afco` the colour. TI shades the region above in the colour lightened, draws a
  dotted boundary and labels it `y>x²`.
- TI's other forms: `x*y<1` has `rlfl` 3, `type` 0, `cful` `con_gen(0,1,0,0,0,−1)`, `step` 0.0984305877628;
  `y≥x` has `rlfl` 15, `type` 4, `expr` x, `cful` `lin_expr3(−1,1,0)`; `y≤1` has `rlfl` 7, `type` 3, `expr` 1,
  `cful` `lin_expr1(0,1)`. Relations take the colours blue, red, black, magenta and green in turn. A strict
  boundary (`<`, `>`) is dotted, `≤` and `≥` solid, and overlapping regions mix their colours. TI classifies a
  relation as it is entered (`cful` holds a circle's centre and radius or a parabola's vertex).
- A general form also opens: `xtpe` 4, `relv` and `rlst` the whole relation, empty `cful`, `type` 0, `rlfl` 1 for
  `=` and 7 for an inequality. TI draws `x^2+y^2=9` and `y>x^2` written so, without a message, and classifies them
  again on save: the circle gets `cful` `cir_center(0,0,3)` and `step` π/24, the inequality `expr` `x^(2)`, `type`
  2 and `step` 0.4. Not seen: TI opening this form for `<`, `≤`, `≥` or for a relation such as `x*y<1`.
- Sequence `u1(n)=10.9*u1(n-1)`, initial term 10: an `expression` (`prms` n, `lbl` u1), a `graphseq`, a `label`
  `lbl_gseq` (`n` 1) and a `point` `pton_gseq_it` (`n` 1, `xit` 1, `yit` 10, `dof` 0, `iniv` `*`, `acol` 98304).
  `graphseq_e` has `step` 1, `nmpt` 100, `nmin` 1, `nmax` 99, `nini` 1, `inis` 10, `iniv` `1+1`; then `exp1`,
  `pre1` u1, `pvar` n, `adct` 0, `adcw` 1, `asqm` 1, `npvl` 0, `orgs` the body, `lbl` `u1.initialterms`, `stat`
  8192. `sym` gets `u1` (`f="524288"`, `<x>1,−1,0,10.9*u1(n-1)</x>`) and the list `u1.initialterms` `{10}`
  (`t="1"`, `f="256"`).
- Differential equation `y2'=−0.5*y1`, no initial condition: an `expression` (`prms` `x,y2`, `lbl` y2p) and seven
  empty ones, a `systexpression` `DE1` of all eight (`stat` 73744), a `diffeqfoc` (`par` the axes and DE1, `lbl`
  de1_1), and four `graphdfq` (`obj_seq` `i` 0 to 3, `dfqn` DE1, `dsln` 1 to 4, own colours), each with a `label`
  `lbl_gdfq` and a hidden `point` `pton_gdfq_it`. `sym` `de1` holds the settings in `<x>`.
- A scatter plot is five objects. Two `expression`s name the lists (`expr`, `relv` and `lbl` the list name, empty
  `prms`, `xtpe` 0, `acol` 65536, `stat` 73744). A `systexpression` has `par` both, empty `r_systexpr`, `lbl` `s1`
  and `stat` 16. The `scatter_plot` has `par` the systexpression, then the axes (the reverse of `graphp`), and
  `scat_s` with `z` 0, `acol` the colour, `asho`, `adst` 0, `ansy` 0, `adcn` 0, `apac` (sixteen `-1`, each with
  a trailing space), empty `lbl` and `stat` 0. A `label` has `par` the plot, `lbl_sp` with `t` `dx` `dy` `pset`,
  `chrs` `1 1 3 0 0 0 (xcoord,ycoord)` and `atco` the colour. `s1` gets no `sym` entry; the lists are ordinary
  list variables.
- TI's scatter entry (`s2`, with `x←` over `y←`) writes the same five objects, ids next free, x before y. The second
  plot's colour is `16646144` (`FE0000`), and its label is shown: `asho` 1, `lbl_sp` `t` 2, `chrs` `(ys,xs)`. TI
  fills `ToolScatterPlotGrapher/shs` with `*s1**s2*` and sets `ToolGrapher/vis` 0; with the scatter entry line
  shown, `ToolScatterPlotGrapher/vis` is 1. Each entry type keeps its own `vis`. TI draws a new scatter label at
  the third dot, its left edge at the dot, bold, in the plot's colour.
- TI opens a scatter plot written with `lbl_sp` `t` 0 and keeps its five objects on save. Not seen: the default
  marker, Zoom – Data's margin and `aazm` after it.

More saved forms of these types **[TI]**:

- Sequence: `iniv` is the first term, then U+F000 and `+0` when the term lies inside the window, `+1` when it lies
  outside. Outside, the label's `stat` is 16 and the point's `dof` 0; inside they are 0 and 2. Without initial terms
  `nini` is 0, `inis` and `iniv` are empty, there is no `point`, and `u2.initialterms` is `{}`.
- The second number in a sequence's `<x>` is −1 for a body with `u1(n-1)` and 0 for one without. −2 for `u(n-2)` is
  **[inferred]**. The body has its templates spelled out: `((n^(2))/(10))`.
- Differential equation: `<x>` of `de1` lists, in order, as read from documents that differ in one setting:
  1. method, field (1 slope), custom axes (0 or 1), plot start, end and step, field resolution;
  2. iterations (0 with Runge-Kutta), tolerance, the direction field's x;
  3. the number of unknowns with an equation, and their names in one quoted text: `1,"y1"` or `2,"y1,y2"`;
  4. the number of conditions, each x₀, then the values of every unknown: `1,1,2,0` is x₀ 1, y1₀ 2 and y2₀ 0. The order
     of the values with two conditions was not seen;
  5. `1`, then the boxes of the equations as bits: `−1` all ticked, `−3` y2 not ticked;
  6. `4,1` (`1,1` with custom axes), the names of the two axes and `1,2`.

  `y1'=0.2*y1` with (0, 1) is `0,1,0,−10,10,0.1,14,1,0.001,0,1,"y1",1,0,1,1,−1,4,1,"","y1"1,2,`; without a condition the
  middle is `"y1",0,1,−1`. `sym` also gets `y1p` (`<p>x,y1</p>`), and `de1` is `t="5"`, `f="1048576"`, `"DIFEQ"`.
- The body of a second equation is in the variable `y2p` only: its `expression` stays empty, with `xtpe` 1. With custom
  axes `graphdfq` has `deq1` 1 and `deq2` 2, its label is `(y1_1,y2_1)`, and the `point` has `n` x₀ and `xic` `yic` the two
  values.
- Sequence ▸ Custom `p1` of u1 and u2: two `expression`s `u1(n)` and `u2(n)` (`acol` 65536, `stat` 73744), a
  `systexpression` `p1` (`stat` 16), a `graphphs` (`graphphs_e` with step, `nmpt`, `nmin` and `nmax`; `pre1` `pre2` `pvar`
  `pnam`, `adst` 0, `asqm` 3) and a `label` `lbl_gphs` `p1:(u1(n),u2(n))`. `ToolCustomGrapher` `phhs` is `*p1*`. There is
  no `sym` entry, and the colour counts the Custom plots only.
- A solved equation keeps its curve in the lists `de1.x_01`, `de1.y1_01_y` and `de1.y1p_01_y` and in the function
  `de1.y1_01`, `interpolate(x,de1.x_01,de1.y1_01_y,de1.y1p_01_y)`. Its `graphdfq` has a label `y1_1` and a shown `point`
  `pton_gdfq_it` (`n` 0, `xic` 0, `yic` 1).
- Equation template: an `expression` `e1` (`xtpe` 4, `stat` 73744), a `graph_c` (`clab` e1) and a `label` `lbl_gc`. `cful`
  names the form: `ellip_center(11,4,0,2)`, `hyp_e_w(0,2,0,1)`, `cir_center((−5),3,2)`.
- Asymptotes of a conic: a `sequence` `conic_asympt` (`par` the graph), then per asymptote a `line` `obj_seq` (`alco`
  3355647) and a `text` `equa_x`. Radius of a circle: a `segment` `conic_srad` (`ux` `uy` the direction of the click),
  two `point`s `vx_subl`, a `number` `conic_nrad` and its `an_text_`.
- Foci of a conic: a `sequence` `conic_foci` (`par` the graph, `stat` 16), then always two `point`s `obj_seq` 0 and 1
  (`acol` 65536, `stat` 0). Each has two `number`s `coord_p` and a `text` `an_text_` below right. A parabola's missing
  second point has the place 0, 0 and a `text_` label without values.

**3D Graphing [TI].** Every Graphs page has the objects `axes_3d`, `camera3d` and `ztrace3d` (ids 19 to 21), also in the
2D view. The switch sets `mode` 3, `ToolGrapher/vis` 0 and `Tool3DGrapher/vis` 1. `Tool3DGrapher/dhs` lists the names
used (`*z1**z2*`).

- `camera3d`: `hang` is θ and `vang` Φ in radians (0.6109 and 2.7925 at the start), `dist` 1.9, `cidx` 4 the place in a
  table of distances, `prsp` 1 orthographic.
- `axes_3d`: `xmin` to `zmax` the ranges, `xsca` `ysca` `zsca` the scales, `asbx` the box, `asho` the axes, `aslg` the
  legend. `ztrace3d`: `asho` 1 while the trace plane shows, `zpos` its height.
- `z1(x,y)=…`: an `expression` (`xtpe` 0, `prms` `x,y`, `acol` 65536, `stat` 8208), a `graph3d` (`par` the expression) and a
  `label` `lbl_g3d` (`ldis` 1 hides it). `sym` gets `z1` (`t="6"`, `<p>x,y</p>`).
- `graph3d`: `alco` the lines, `afco` the top and `abco` the bottom colour, `atns` transparency (30), `ashd` shading
  (50), `arex` `arey` resolution (21), `acmo` the colour mode, `adft` the format.
- Colours are stored one step off in red: +1, or −1 for `FF`. Black is 65536 and blue 65791.
- `camera3d` `prsp` 0 is the perspective projection. `cidx` is −1 for a distance that is not in the table; `dist` holds it
  (1 to 100).
- The box, the axes and the legend have their line fields beside them: `asbx` with `bls` `tcs` `mns` `mxs`, `asho` with
  `als`, `aslg` with `lls`. `aalh` 1 hides the end values. `axes_3d` `afco` is the background colour (white 16776959).
- A new range also sets the scale: 0.5 for ±5, 0.1 for ±1, 2 for ±20. `adft` 1 draws the surface without its wires. Hide
  sets the graph's `asho` to 0.
- The second graph is red: `afco` and `abco` 16646144. The colour follows the number in the name, modulo 7, not the order
  on the page.
- A parametric graph is three `expression`s (`lbl` `xp1` `yp1` `zp1`, `prms` `t,u`), a `systexpression` (`par` the three,
  `stat` 16) and a `graph3dp` (`par` the `systexpression`). `graph3dp_e` holds `tmin` `tmax` `umin` `umax` (new: 0 to 2π and
  0 to π), then empty `expx` `expy` `expz` `prex` `prey` `prez`, then the look of a `graph3d` with the resolution `aret`
  `areu`. The label is `lbl_g3dp`, and `Tool3DGrapher/phs` lists the names (`*xp1*yp1*zp1*`).
- `ztrace3d`: `adcp` the number of steps, `atns` the transparency, `arex` `arey` the resolution.

**Geometry on a Graphs page [TI].** On a `mode` 1 page every length is in graph units, whatever `geos` and `geou` say:
`circle_p` `r`, the place `t` along a line, `rect_pp` `d` and every `num`. The unit shows as `u` and `u²`.

- Free point: `point` `pton_axes` (`par` the axes system) with `x` `y` in graph coordinates, beside its place on the page.
  Point by Coordinates adds `xx` and `xy` (the typed expressions), `qy` 0 and `qr` 0; its two `coord_p` numbers then
  hold the expressions in `tge`.
- Point by Coordinates with variables: `ptby2num` in place of `pton_axes`, with `par` the axes system and a number for each
  coordinate. A plain variable is a `number` `num_` (`lbl` the name, `cpr` 1, `apre` 9, `stat` 8208). An expression is an
  `expression` `r_expr` (`par` the axes system, `xtpe` 0, `stat` 16) and a `number` `calc` on it. `xx`, `xy` and `tge` then
  hold the values. File order: the numbers, the point, its `coord_p` numbers, its text.
- Point on a graph: `pton_g`, two `coord_p` numbers and a `text` `text_` with both numbers as `par`. A point on an axis is
  `pton_a` without a text. On a line, ray or vector `pton_l` has `t` as a length along the unit vector, on a segment as
  a fraction. On a line or ray through two points (`line_pp`, `ray_pp`) `t` counts in steps from the first point to the
  second.
- Crossings: a `sequence` and 16 `point` `obj_seq` (`i` 0 to 15). `pts_gg` is for two graphs, `pts_lg` for a line and a
  graph, `pts_cg` for a circle and a graph; the graph comes last in `par`. A place without a crossing has `x` `y` 0.
  The order of `i` is not left to right. Only the points of `pts_gg` have coordinates.
- Tangent to a graph: `pton_g`, a `line` `tgline_p` and a `text` `equa_l` (`y=0.77x+4.75`). On a zero of the graph the
  point is an `obj_seq` of the x axis and the graph. Perpendicular to an axis: `perpline_lp` (`par` the axis and the
  point; `smrt` 1, `sm1` −6, `sm2` 6, `acst` 0).
- The text of a measurement or a typed number is `an_text_` with `par` the number and the axes system; `px` `py` is its
  top left corner in graph coordinates. A free text has only the axes system as `par` and `atta` 0.
- An attached text (`atta` 1) is kept inside the page, one with `atta` 0 follows `px` `py`. Zoom changes only the cached
  places on the page.
- Angles follow `gg_graphang` (0 is the document's angle), not `gg_geomang`; `num` is in that unit.
- View ▸ Plane Geometry sets `mode` 2, `ToolScale/vis` 1, `ToolGrapher/vis` 0, `fsmo` 1 and the small axes rectangle
  (`srfw` 9.6, `srfh` 7.104). Graphing puts them back. Objects of the other view stay in the file and are not drawn.

**Sliders [TI].** A slider is a `wdgt type="Slider" ver="2.0"` among the embedded widgets of a page, with the page's
prefix: `gg` on Graphs and Geometry pages, right after the `Container` widget, and `dg` on Data & Statistics pages, after
the ten `D2EditorVtbl` widgets. A Notes page holds it in a leaf (§7.1). Children in TI's order, with the values of a new
slider:

| Element                                                 | New                | Meaning                                                                                    |
|---------------------------------------------------------|--------------------|--------------------------------------------------------------------------------------------|
| `SliderVersion`                                         | `3.0`              | version of the fields                                                                      |
| `SliderName`                                            | `v1`               | the variable                                                                               |
| `SliderX`, `SliderY`                                    | `228`, `53`        | left and top edge in handheld pixels                                                       |
| `SliderOrientation`                                     | `0`                | 0 horizontal, 1 vertical                                                                   |
| `SliderAnimate`                                         | `0`                | 1 while it moves by itself; the document then opens so                                     |
| `SliderShowVar`, `SliderShowScale`                      | `1`, `1`           | variable and scale shown                                                                   |
| `SliderDisplayDigits`, `SliderNumberDigits`             | `1`, `3`           | Display Digits, kind and count                                                             |
| `SliderValue`, `SliderMin`, `SliderMax`, `SliderStep`   | `1` `-5` `5` `0`   | expressions, with an ASCII minus in a new slider; step 0 is Automatic                      |
| `SliderRatioX`, `SliderRatioY`                          | `0.716981` `0.25…` | X / 318 and Y / 212, six decimals                                                          |
| `SliderMinimized`                                       | `0`                | 1 minimized                                                                                |
| `SliderAuto`                                            | `0`                | use not known                                                                              |
| `SliderTrackSize`                                       | `56`               | length of the track in handheld pixels                                                     |
| `SliderLockedOnSerialization`, `SliderVarNameIsDeleted` | `0`, `0`           | state of the variable when saved                                                           |
| `SliderHeight`, `SliderWidth`                           | `82`, `56`         | size of the box; a horizontal slider has its width in `SliderHeight`, minimized 56         |
| `SliderStyle`                                           | `0`                | 1 vertical, 2 minimized                                                                    |
| `SliderSnapTo`                                          | `0`                | 1 with a step of its own                                                                   |
| `SliderResult`                                          | `4`                | Display Digits as one number: 0 Auto, 1 Float, 2 to 13 Float 1 to 12, 14 to 26 Fix 0 to 12 |
| `SliderNumDec`                                          | `3`                | the count of `SliderResult`, −1 for Auto                                                   |

The variable is stored like every other variable of the problem. A new slider stores `1`; one that moved stores a
decimal (`3.`), in the variable and in `SliderValue`. A limit typed as `2π` is stored as its value with 12 digits
(`6.28318530718`). TI reads U+2212 and `-` in these fields, but `2π` only as `2.` **[TI]**.

**Picture behind a page [files].** A Graphs page keeps its picture as `gg:wdgt type="Image"` right after `gg:fig`, before
the `Container` widget: `path`, `name`, `width` `height` (the picture's own size), `crop`, `scfactorw` `scfactorh`,
`ratiox` `ratioy` `ratiow` `ratioh`, `transp` 0, `appstate` −1, `ispinned` 0, `bg` 1. The ratios are parts of the
318 × 212 page from its top left corner. The same page has `icmode`, `isx`, `isy`, `isw`, `ish`, `imgx` and `imgy` between
`fig` and the picture.

**Attributes and the View menu [TI].**

- Actions ▸ Attributes on a function graph: line weight medium is `apth` 1 (thin 0); line style dotted is `apst` 1
  (continuous 0); label style 4 of 5 is `alas` 3 and shows `y=f1(x)` (the default, 3 of 5, is `alas` 2 with
  `f1(x)=sin(x)`). Thick and the third line style were not seen.
- View ▸ Hide Axes: `axes_system/asho` 0, and `asho` 0 on the `text`s of the end values (ids 8, 10, 12, 14) and the
  tick steps (16, 18). The same item sets them back to 1.
- View ▸ Grid: the `grid` object (id 6) gets `agst` 0 (No Grid), 1 (Dot) or 2 (Lined). No Grid also has `asho` 0
  and `stat` 16; Dot and Lined have `asho` 1 and `stat` 0.
- View ▸ Hide Axes End Values: `axes_system/aalh` 1, and `stat` 16 on the four end value `text`s, whose `asho`
  stays 1.
- Actions ▸ Delete all removes every object after id 21 and the graphs' `sym` entries, and sets `aalh` and the end
  values' `stat` back to 0. The grid, the window, `gcid` and `dhs` stay.

**Table beside the graph [TI].** Ctrl+T splits the page: `card` gets `clay` 1 and `w1`, `w2` 5000, a second
widget `type="tabulator"` (namespace `urn:tabulator`) follows the Graphs widget, and TI places the axes again for
half the width. A second Ctrl+T joins the page again. TI's own split page writes the column formula as
`f1(x):=sin(x)`; when TI saves a split page another program wrote, it writes `=f1(x):=sin(x)` and sets the
independent column's `nvColumnWidth` from 45 to 50. A reader must take both forms.

TI ties the table to its graph with a `variant` pair: `gg:variant` right after `gg:value` in the Graphs widget and
`tb:variant` right after `tb:value` in the table, the same number (the Unix time of the split). With the pair,
Ctrl+T on the graph removes the table and the table pane's Table menu starts with Remove Table; after Remove Table
the graph keeps its `gg:variant`. Without the pair that item is Switch to Lists & Spreadsheet, and Ctrl+T on the
graph adds a second table (`clay` 6, `h2` 5000). The saved `defaultIndependantStartValue` follows the table's
scroll: `0.0`, then `12.` and `13.` (whole numbers with a trailing point).

**Round trips [TI].** TI opened Graphs pages written by Nspire Desktop (eight functions; a ±2π by −3…10 window with
one function hidden; a Calculator page with `a:=2` and a Graphs page with f2 = a·x) without a message and drew
every graph in its colour. The entry line showed `f9(x)=` after f1…f8. It kept every `expression`, `graph`,
`label` and `sym` field and worked out again on open:

- `srfx`, `srfy`, `vpx`, `vpy` and every `x` `y` `w` `h` of labels and texts (its own text metrics), label `t` and
  `dy` (it moved sin(x)'s label above its maximum);
- the tick steps (above);
- `acol` of `axes_system` and the six `number` objects, 0 to 1 (pages TI made save 0);
- end values of a window typed by value, as decimals (`6.28`, `−6.28`; only Zoom ▸ Trig shows `2*π`);
- an empty `guid`, which gets a fresh one.

For a Graphs page it did not show before the save, TI wrote the axes 15.9 units wide and a hidden function's
`graph/expr` in linear form (`x^2-3`; `expression/expr` kept `x^(2)-3`), with `ToolGrapher/vis` 0.

**Geometry view [TI].** A Geometry page is a Graphs page with `fig/mode` 2: both views share one construction, and
`mode` says which one the page shows.

- A new Geometry page has the same 21 analytic-window objects as a new Graphs page, with a small window rectangle:
  `srfx` 37.9622641509434, `srfy` 44.0251572327044, `srfw` 9.6, `srfh` 7.104, `fsmo` 1, axis `sm1`/`sm2` ±4.8 and
  ±3.552, tick steps 2. The page shows no axes (View has Show Analytic Window).
- Page fields: `anim` 0, `vpx` 33.9622641509434, `vpy` 59.9245283018868, `geos` 1, `geou` cm, `mode` 2, `gcid` −1
  (ASCII minus), `prek` 1; `tool/ToolScale` `len` 20, `vis` 1 (the scale `1 cm` at the top right).
- One handheld pixel is 16/159 page units (318 px = 32 units). A one-line label is 352/159 high; the width of `A`
  176/159.
- `vpx`, `vpy` are the top left corner of the visible page (page units, y up). A click `hx`, `hy` handheld pixels
  from the page's top left corner makes a point at (`vpx` + `hx`·16/159, `vpy` − `hy`·16/159). A drag on the empty
  page pans: it moves `vpx` and `vpy`, and objects keep their coordinates.
- `geos` is page units per length unit, `geou` the unit: a length shows as page distance / `geos` in `geou`. A
  segment 8 units long at `geos` 0.5 shows `16 cm` (`num` 15.9999937190998).

Every object holds `id`, `par` (the parent ids, each followed by a space; absent without parents), one element
that names its constructor and holds its parameters, then the attributes, `lbl`, `stat`, `gpid` 0, `pin` 0 and the
empty `lhf`, `dlc`, `dfc`, `dbc`. Ids follow the 21 analytic objects (22, 23, …):

| Class      | Constructor    | Parents            | Fields                                                                                                  |
|------------|----------------|--------------------|---------------------------------------------------------------------------------------------------------|
| `point`    | `point_`       | none (free point)  | `x` `y`, `acol` 65536, `adst` 0, `ansy` 0, `asho` 1, `aloc` 0, `lbl` (the name), `stat` 0               |
| `point`    | `pton_l`       | a line             | in `pton_l`: `t` (page units from the line's point), `rstv`, `aani`, `aanb`, `sg`; then as a free point |
| `circle`   | `circle_p`     | the centre         | in `circle_p`: `r` (page units); `alco` 65536, `afco` 268435199, `apst`, `apth`, `asho`, `aces` 0       |
| `segment`  | `seg_pp`       | two points         | `smrt` 0, `sm1` −6, `sm2` 6, `alco`, `acst`, `apst`, `apth`, `asho`, `ales`                             |
| `line`     | `perpline_lp`  | a segment, a point | the perpendicular through the point; `smrt` 1, then as a segment                                        |
| `triangle` | `triangle_ppp` | three points       | `alco` line colour, `afco` fill colour, `apst`, `avst`, `apth`, `asho`                                  |
| `label`    | `lbl_p`        | a point            | in `lbl_p`: `t`, `dx` `dy`; `chrs` = `1 1 3 0 0 0` and the name, `x` `y` (top left) `w` `h`, `atco`     |
| `number`   | `length_s`     | a segment          | in `length_s`: `untx`, `unty`; `num` the length in `geou`, `apre` 3, `acol`                             |
| `text`     | `text_`        | a number           | in `text_`: `dx`, `dy`, `t`; `chrs` `1 1 1 0 0 1 16 cm` and a line break; `x` `y` `w` `h`               |

- TI 6.3 writes a new free point in black (65536), without the `xx`, `xy`, `qy`, `qr` that the points of _Getting
  Started_ (an older version) have.
- The Circle tool makes `circle_p`: the centre point and a radius, not a point on the circle. TI takes clicks in
  whole handheld pixels: a radius clicked 22 handheld pixels from the centre is `r` 2.2138364779874.
- A point's name is its `lbl`. A separate `label` object (`lbl_p`, `par` the point) draws it, with its top left
  corner at the point plus (`dx`, `dy`).
- Line and point colours are stored as in Graphs, with bit 16 flipped (65536 is black, 65791 blue). Fill colours
  (`afco`) seem to flip bit 8 instead: 2003455 is `0x1E90FF`, and a new circle's 268435199, above 24 bits, is no
  fill **[inferred]**.
- A measurement's `text` (`text_`, `par` the number) holds the value as shown and the unit after a space
  (`16 cm`). A hidden object keeps its place with `asho` 0.

More constructors, each as TI 6.3 saved it after one tool **[TI]** (class, constructor, parents in order, then
fields; the common tail left out):

- Lines: `line` `line_pp` and `ray` `ray_pp` (two points). A second click on nothing makes one point and `line_p`
  or `ray_p` (`ux` `uy` the unit direction, `smrt` 1, `sm1` 0, `sm2` the distance to the click). Tangent:
  `line` `tgline_p` (a `pton_c` point; `smrt` 1, `sm1` −3, `sm2` 3, `acst` 1, arrows at both ends).
- Points on objects: `pton_c` on a circle has `t` the angle in radians (π/2 at the top). On a segment, `pton_l` has
  `t` the fraction from the first point. Intersection of two lines or segments: one `point` `point_ll` (the two in
  click order), no sequence. Of a line and a circle: a `sequence` `pts_lc` (`stat` 16), then two `point`
  `obj_seq` with `par` the sequence and `i` 0 and 1. Two circles: `pts_cc`; with the centres level, the crossing
  with the larger y is `i` 0.
- Arcs and conics: `circle_arc` `carc_ppp` (three points). `geoellipse` `el_ffp` and `geohyperbola` `hyperb_ffp`
  (two foci, a point on it). `geoparabola` `pab_fv` (focus, vertex) or `pab_fd` (focus, directrix line).
  `geogenericconic` `conic_5p` (five points). Each has `alco` 65536, `afco` 268435199, `apst` 0, `apth` 0, `asho`
  1.
- Compass: `circle` `compass_ps` (centre, then the segment), no `r`.
- Polygons: `triangle` `triangle_ppp` also for a three-corner Polygon. `polygon` `pol_pts` (the corners);
  `polygon` `rect_pp` (two corners; `d` the signed distance of the third click along `ux` `uy`, the side turned
  +90°); `polygon` `pol_reg` (centre, corner; `s` the sides, `r` the star step). Corners that are not points of
  their own are `point` `vx_pol` (`par` the polygon, `i`, cached `x` `y`, `stat` 64). `pol_reg` corner `i` is the
  first corner turned −i·r·360°/s about the centre.
- Transformations, the object first: `symm_po` (object, centre), `refl_lo` (object, line), `rot_ao` (object, the
  angle number, centre), `rot_pno` dilation (object, the factor number, centre). The image is of the object's
  class with its attributes. A segment image has two `point` `vx_subl`, a triangle image three `vx_pol` (`stat`
  64). With two points TI takes the first click as the centre and the second as the object.
- Measurements are `number`s: `area_pol` and `area_e` (πab in `geou`²; both `apre` 4, `cpr` 0), `perim_pol`, `perim_c`
  (the circumference), `length_pp` (two points; its text has `atta` 0 and stays where it is when a point moves; a
  segment's length text has `atta` 1 and follows). Directed angle: `number` `dirangle_ppp` (arm point, vertex,
  arm point; `dira` 0, `ckws` 16646144, `ctcw` 98304; `num` 0 to 360 counter-clockwise, y up) and its mark
  `circle_arc` `dirangle_ca` (`alco` 98304). A text's `t` on a polygon is the side index plus the fraction along
  it; on a circle or ellipse, the angle in radians.
- Typed value: `number` `num_` (`rstv` 0, `aani` 0, `aanb` 0, `sg` 0, `num`, `cpr` 1, `apre` 9, `tge` the typed
  text, `stat` 16). Measurement transfer: `point` `meastr_r` (ray, number), at the ray's start plus `num`·`geos`
  along `ux` `uy`. On an axis it is `meastr_a` (axis, number): the point with that coordinate. On a vector it is
  `meastr_v` (vector, number). On a circle it is `meastr_c` (circle, start point, number): the end of an arc of that
  length, counter-clockwise from the start point.
- Locus: `polyline` `locus_pt` (the driving point, then the moved point; `step` 0, `nmpt` 40, `adst` 2, `ansy` 2, `stat`
  1024). The driving point can be on a triangle, an arc, a vector or an ellipse too. The locus of an object is a `locus`
  `locus_o` (the driving point, the object, the path of the driving point; `alco` 65536, `asho` 1, `stat` 1024).
- Free text: `text` `text_` with no `par`, `chrs` `1 1 2 0 0 0 hi` and a line break, `atta` 0. Calculate on the
  text `a*2`: the text stays; then an `expression` `r_expr` (`expr` and `relv` `a*2`, empty `prms`, `xtpe` 6,
  `stat` 73744), a `text_ref` `r_textref` (text, expression; `tid` 1), a `number` `calc` (expression, then a number
  per variable; `vars` a, `type` 0, `iobj` 1, `isgm` 1, `num` the value, `acol` 0) and its `text_` with no unit.
- Display Digits and Geometry Angle are `Document.xml` `gg_ddig` (Float n is n + 1, Fix n is n + 14) and `gg_geomang`
  (3 Gradian). A new measurement gets `apre` from Display Digits, and a changed setting sets `apre` on every number.
  `apre` is n for Float n and for Fix n, so only the document tells them apart (`2 cm`, `2.00 cm`). TI corrects `apre` and
  the texts when it opens the file. An angle is stored in the unit shown (`50` and `50 grad`).
- Redefine of a free point onto a segment made before it writes the point after the segment and renumbers the ids
  between them: a parent always comes before its child.
- View ▸ Show Analytic Window: `ToolGrapher/vis` 1 and `mode` 0; Hide Analytic Window sets them back to 0 and 2.
  View ▸ Hide Scale: `ToolScale/vis` 0. A Geometry Trace is not saved.
- On a `mode` 0 page Hide Axes, Hide Axes End Values and Lined Grid write what they write on a Graphs page: seven `asho` 0;
  `aalh` 1 with the end texts' `asho` and `stat` 0; `grid` `agst` 2 and `asho` 1. Not seen there: Enter in the entry line.
  Nspire Desktop then writes the function and `ToolGrapher/vis` 0 as on a Graphs page, with `mode` kept 0 **[inferred]**.
- A side of a triangle or polygon that something is built on is a `segment` `side_pol`: `par` the shape, `i` the side from
  0, `smrt` 0, `sm1` −6, `sm2` 6, `stat` 16. Midpoint and Perpendicular Bisector of two points are `midpt_pp` and
  `perpbis_pp`.
- Place `t` of a Point On: on a triangle or polygon (`pton_pol`) the side from 0 plus the fraction along it (1.5106), on an
  arc (`pton_arc`) the fraction of its sweep, on an ellipse (`pton_gco`) tan(θ/2). θ is the angle in the ellipse's own axes
  from the second focus, clockwise. `rstv` `aani` `aanb` `sg` 0 follow `t`.
- MathDraw names every point it makes, whatever the settings say. It writes an ellipse as `el_ffp`, a box as `rect_pp`, a
  triangle as `triangle_ppp`, and one `side_pol` for each side of the last two.
- The first field of Actions ▸ Conditions, `Show When`, is stored in the object's `lhf` (`a>1`), also for a graph. TI works
  it out when it opens the file, and corrects `asho` to 1 or 0.
- An `area_e` text's `t` fits −tan(E/2) of the nearest point of the ellipse, E its eccentric angle, on the one
  sample seen **[inferred]**.
- Also saved by TI: `vector` `vector_pp` (two points, fields as a segment), `circle` `circle_pp` (centre, a point
  on it), `line` `paraline_lp` (a line, a point), `line` `perpbis_s` (a segment), `line` `anglebis_ppp` (three
  points, the vertex in the middle), `point` `midpt_s` (a segment; `x` `y` cached), `number` `slope_l` (a line),
  `number` `area_c` (a circle; `num` in `geou`²), `point` `transl_vo` (the object, a vector). Angle: `number`
  `angle_ppp` (three points; `num` in degrees, `apre` 4), its `text` (`67.38°`) and a `circle_arc` `arcofa` with
  `par` the number. The reflection of a circle is a `circle` `refl_lo` and a `point` `center_c` (`par` the image).
- TI's constructor table also names, with fields not yet seen in a saved document: `pton_side`,
  `pton_locp`, `circle_pr`, `compass_ppp`, `length_c`, `length_ca`, `length_pl`,
  `length_pc`, `length_ppol`, `meastr_pol`, `transl_ppo`,
  `rot_pppo`, and the labels `lbl_l`, `lbl_c`, `lbl_a`, `lbl_ca`, `lbl_pol` **[TI]** (static reading).

### 7.8 Data & Statistics (`TI.DataGrapher`)

`dg:DG_WIDGET` with `DG_DATASRC`, `DG_GRAPH`, `WIDGET_DATA`, `Width`, `Height`, `DC_Listen`, and
`dg:wdgt type="D2EditorVtbl"` children **[files]**. Data comes from `sym` lists.

The rest of this section was read from documents TI 6.3.0.119 saved with lists `num` = {1,2,2,3,3,3,4,5}, `num2` =
{2,3,1,4,5,3,6,7} and `zcat` = {"a","b","a","c","b","a","c","a"} stored from a Calculator page **[TI]**.

**Widget [TI].**

- `wdgt type="TI.DataGrapher" ver="1.0"`, prefix `dg`. Children in order: `DG_WIDGET`, `mFlags`, `value` 4, then
  empty `wdgt type="D2EditorVtbl"` elements: 7 on a new page, 10 while a box plot, histogram or normal
  probability plot is shown.
- `mFlags` is 3072 on a page TI 6.3 creates; _Getting Started_ has 2048 **[files]**.
- `DG_WIDGET` holds, in order: `WIDGET_DATA` (the fixed text `This is the DataGrapher widget data.`), `Height` 212,
  `Width` 318, `DC_Listen` 0, `DG_DATASRC`, `DG_GRAPH`. Each `*_DATA` element holds a fixed English sentence
  (`This is the DG graph data: the graph rectangle`, `This is the DG plot data`, `This is the DG axis data`).
- `DG_GRAPH`: `GRAPH_DATA`, `top` 0, `bottom` 212, `left` 0, `right` 318 (handheld pixels), then `XAttr` and `YAttr`
  when set, one `DG_PLOT`, and two `DG_AXIS` (`Orientation="horizontal"`, then `"vertical"`).
- `DG_PLOT`: `PLOT_DATA`, `PlotType`, `PlotType2`, `top`, `bottom`, `left`, `right` (the plot rectangle), `sortOrder`
  0, `MinWorldX`, `MaxWorldX`, `MinWorldY`, `MaxWorldY`, `Caption`, `FreqAttr` (one space), `FreqType` 3,
  `ShowLeastSquareLine` 0, `ShowMoveableLine` 0, then the elements of the plot type, then `PlotInstance type="N"`.
- `DG_AXIS`: `AXIS_DATA`, `top`, `bottom`, `left`, `right`, `AxisMin`, `AxisMax` (pixel ends), `WorldMin`,
  `WorldMax`, `LockedZero`, `FrequencyAxis`, `TicsEnabled`, `ScaleMode`, `ScaleMode2`, `ScaleMode3`, `LabelMode
  value="0"` with the text `None`, then `Label` (the axis title) when the axis has one.

**Numbers [TI].** World values are written as C's `%.15E` with a five-digit exponent (`4.000000000000000E-00001`,
`1.840944653897490E+00000`); zero is `0.00000`. The minus is ASCII `-`. The last digit can differ from the plain
sum (data 1–7 padded by 0.6 gave `7.599999999999999E+00000`); the values are display caches (see Ranges), so a
writer can round normally.

**A new page [TI].** One plot of type 5 (`PlotType galileoType="5"` with the text `>0`, `PlotType2` 5,
`PlotInstance type="5"`), plot rectangle 20, 0, 318, 192, worlds 0 to 1, `Caption` one space. The horizontal axis
band is 192–212, the vertical band 0–20; `TicsEnabled` 0, `ScaleMode*` 3. Once the problem has lists, the page
shows the case plot: one dot per case, with `Caption` set to a list name and that list in `DG_DATASRC`.

**Data source and axes [TI].**

- `DG_DATASRC` holds one `DG_ATTRIBUTE` per list the page has used: `AttrName`, then for a string list one `Color
  value="RGB"` per category, sorted by name (text = the category), for a numeric list one empty
  `Color value="2003455"`.
- Categories sort by name. Their colours in that order: 2003455 (`0x1E91FF`), 16751155 (`0xFF9A33`), 33024
  (`0x008100`), 16711936 (`0xFF0100`), 16776704 (`0xFFFE00`), 16712191 (`0xFF01FF`), 511 (`0x0001FF`); the eighth
  is not known. Data points are drawn in `0x1E91FF` with a black edge.
- `Caption` of every page is the problem's string list, also on pages that plot other lists.
- A list on the x axis: `XAttr intPlace="1" place="XAxis" intRole="1" role="PrimaryNumeric"` with the list name as
  text, after `right` of `DG_GRAPH`. A string list on the y axis of a numeric plot splits it by category: `YAttr
  intPlace="2" place="YAxis" intRole="6" role="SplitNominal"` after `XAttr`. The axis gets `Label` = the list name.

**Plot types (one numeric x) [TI].**

| Plot                    | galileoType | text | PlotType2 | plot left | Elements of the plot type                                     |
|-------------------------|-------------|------|-----------|-----------|---------------------------------------------------------------|
| case plot (none)        | 5           | `>0` | 5         | 20        |                                                               |
| Dot Plot                | 1           | `>1` | 1         | 20        |                                                               |
| Histogram               | 2           | `>2` | 2         | 40        | `Histogram` (before `PlotInstance`)                           |
| Box Plot                | 3           | `>3` | 3         | 20        | `WhiskerType` 1 (before `PlotInstance`)                       |
| Normal Probability Plot | 6           | `>1` | 6         | 61        | `PlotElement ElementType="Function"` (the fitted line, below) |

- A numeric x moves the plot bottom and the top of the horizontal band from 192 to 170; the vertical axis gets
  `bottom` and `AxisMax` 170. The horizontal axis gets `TicsEnabled` 1, `ScaleMode3` 5 and its world range.
- A plot with a vertical scale widens the vertical band: plot `left`, horizontal axis `left` and `AxisMin`, and
  vertical axis `right` become 40 (histogram), 61 (normal probability) or 41 (a split variable).
- Box plot: the vertical axis gets `LockedZero` 1.
- Histogram: `Histogram` holds `Orientation` 1, `BinWidth`, `BinEdge`, `BinAlignment`, `BinRanges` (empty); data
  1–7 gave width 1, edge 1, alignment 0. Vertical axis: `LockedZero` 1, `FrequencyAxis` 1, `TicsEnabled` 1,
  `ScaleMode*` 0, `Label` `Frequency`, world 0 to 2.3 for a highest bin of 2.
- Normal probability: `PlotElement ElementType="Function"` with `FunctionType value="11"` `QuantileFunction`,
  `FunctionSubType value="26"` `NormalQuantile`, empty `Association`, `Expression`
  `(zzz_dummy-3.875\u{F000}+0)/2.03100960116\u{F000}+0` (the mean and the sample standard deviation sx to 12
  digits, each followed by U+F000), `IndependentVar` `zzz_dummy`, `Orientation` horizontal, `TextDisplay`
  (`TextLeft` 189, `TextTop` 93, `TextRight` 273, `TextBottom` 139, `TextLine1` `y = (x-3.875)/2.03101`, then
  `AutoPlacementDisabled`, `TextPositioned`, `TextEditable`, `TextPersistent` 0), `TextFixed` 1, `DrawSquares` 0,
  `ColorPlotLine` 65536. Vertical axis: `FrequencyAxis` 1, `TicsEnabled` 1, `ScaleMode2` and `ScaleMode3` 4, world
  ±1.840944653897490.

**Ranges [TI].**

- A numeric axis spans the data with 10 % of the data range added at each end: data 1–7 gives 0.4 to 7.6.
- Normal probability: the expected z of the i-th of n sorted values is invNorm((i − 0.5)/n). The vertical axis
  spans ±1.2 × the largest |z|; for n = 8 that is ±1.840944653897490, 7e-10 above 1.2 × the exact invNorm(1/16), so
  TI's invNorm is an approximation. The fitted line uses the sample standard deviation sx (n − 1), not σx.
- Histogram: the horizontal axis spans the bins from the first edge to one bin past the last data bin, with half a
  bin added at each end (bins 1 to 9: 0.5 to 9.5); the frequency axis runs from 0 to 1.15 × the highest bin.
- `MinWorldX` … `MaxWorldY` of the plot are caches: TI leaves old values in them after a plot type change.

**Round trip [TI].** TI opened five pages written by Nspire Desktop (empty, dot plot, split box plot, histogram,
normal probability) without a message, drew the same plots, and kept every field on Save As. It changed only:

- the last digit of `WorldMin` and `WorldMax`, which it maps through pixels (`4.000000000000001E-00001`);
- the `D2EditorVtbl` count (10 while a box plot, histogram or normal probability plot is shown, 7 otherwise);
- for a split box plot, `sortOrder` 1 and the vertical axis back to 0 to 1 with `FrequencyAxis` 0. A split dot
  plot keeps `sortOrder` 0 and `FrequencyAxis` 1. Each category gets a box in its colour, with modified whiskers.

- A page of a problem lists in `DG_DATASRC` every list that any Data & Statistics page of that problem used, in
  order of first use. TI opens a page that lists only its own lists without a message.

**Numeric y and categorical x [TI].**

- Scatter Plot: `PlotType galileoType="0"` (text `>0`), `PlotType2` 0, `YAttr intRole="2" role="SecondaryNumeric"`,
  `LineBetweenPoints` 0 after `ShowMoveableLine`, and `PlotInstance type="0"` holding the self-closed
  `ShowLegend value="0" name="false"`, `LegendLocation x="0" y="0"` and `LegendHasDragged value="0" name="false"`.
  Vertical axis: `LockedZero` 0, `FrequencyAxis` 0, `TicsEnabled` 1, `ScaleMode` 3, 3, 5, `Label` the y list. Both
  ranges pad 10 %.
- X-Y Line Plot, and Plot Properties ▸ Connect Data Points on a scatter plot: `LineBetweenPoints` 1; nothing else
  changes.
- A string list on x (`XAttr intRole="4" role="PrimaryNominal"`): Dot Chart galileoType 7 (an empty
  `PlotInstance type="7"`), Bar Chart 8 (`allLabelsShowing` 0 in the plot and in `PlotInstance`; the vertical
  axis a frequency axis with `Label` Frequency), Pie Chart 9.

**Analyses [TI].** `DG_PLOT` holds them in this order: `ShowMoveableLine`, every `PlotLine`, every `PlotElement`,
`LineBetweenPoints`, `PlotInstance`. A residual plot's `ResidualTarget`, `ResidualAxisMin` and `ResidualAxisMax`
are the last children of `PlotInstance`.

- Movable line: `ShowMoveableLine` 1 and a `PlotLine type="Movable"` with `SymName` (the first free `mN` of the
  problem), `LineEquation` `m1(x) := 1.8055555556*x -1.4305555556` (ten decimals; a positive intercept is
  `+ 8.25`; the slope's minus is ASCII), `Slope`, `Intercept`, `ColorLine` 65536, `LockIntercept` 0, `DrawSquares`
  0 and a `TextDisplay` (`TextLine1` `m1(x):=1.80556*x-1.43056`, then the four flags 0). The problem gets the
  function `m1(x)` with the same value, U+2212 on a negative slope. Each drag rewrites `Slope`, `Intercept`,
  `LineEquation`, `TextLine1` and the function.
- Lock Intercept at Zero: `Intercept` 0, `LockIntercept` 1, `LineEquation` `m4(x) := 1.8055555556*x`. Remove takes
  off the `PlotLine` and deletes the function from the problem.
- Each regression shown adds one `PlotElement ElementType="Function"` after the last one: `FunctionType value="7"`,
  `FunctionSubType`, `SubTypeHigh value="0"`, `Association` the y list, `Expression` the command, two spaces and
  the lists (`LinRegMx  a1,b1`), `Orientation` horizontal, `TextDisplay` (`TextLine1` `y = 1.47024*x+2.72024`),
  `TextFixed` 1, `DrawSquares` 0, `ColorPlotLine` 65536. The problem gets the `stat.` variables, and TI runs the
  regression again when it opens the page.
- `FunctionSubType` by command: LinRegMx 1, LinRegBx 2, MedMed 3, QuadReg 4, CubicReg 5, QuartReg 6, PowerReg 7,
  ExpReg 8, LnReg 9, SinReg 10, LogisticD 11, Logistic 12. `TextLine3` is `r² = …` for LinRegMx, LinRegBx,
  PowerReg, ExpReg and LnReg, `R² = …` for the three polynomials, and absent for the others. The coefficients in
  `TextLine1` use Float 6 (`3.` for a whole number) and keep U+2212 after `+` (`y = 3.*x+−1.66667`).
- Show Residual Squares: the line's or fit's `DrawSquares` 1 and `TextLine2` `Sum of squares = 4.63774` after
  `TextLine1`.
- Show Residual Plot: `ResidualTarget` with `movableIndex`, `functionType`, `functionSubType` and `functionIndex`
  (`1 0 0 0` for a movable line, `0 7 1 1` for the first fit), and the residual range with margins. The plot
  rectangle and the horizontal axis move up; the residual plot is drawn below them.
- Plot Value `3`: `PlotElement ElementType="value"`, `FunctionType` 4, empty `Association`, `Expression` `v1 := 3`,
  `Orientation` horizontal, `TextDisplay` 195/40/238/61 (left, top, right, bottom), `TextLine1` `v1:=3.`,
  `TextEditable` 1, then `TextFixed` 0, `DrawSquares` 0, `ColorPlotLine` 65536. The problem gets `v1` = `3.`. TI
  adds three `D2EditorVtbl`.
- Plot Function `x+1`: `PlotElement ElementType="Function"`, `FunctionType` 6, `Expression` `f1(x) := x+1`,
  `IndependentVar` x, `TextDisplay` 185/80/254/101, `TextLine1` `f1(x):=x+1`. The problem gets `f1`. A residual
  plot's `ResidualTarget` moves to the function: `movableIndex="0" functionType="6" functionSubType="0"
  functionIndex="1"`, `functionIndex` being the 1-based place among the elements of that type. Remove takes off the
  `PlotElement`, keeps `f1` and sets `ResidualTarget` back to the line.
- `FunctionType` values: XYMovable 0, LstSqrLine 1, XMovable 2, YMovable 3, UserValue 4, StatValue 5,
  UserFunction 6, RegressionFunction 7, StatFunction 8, TestFunction 9, QuantileFunction 11.

**Window, histogram and other plot options [TI].**

- A page keeps its window when its lists change. A new variable, a new plot type and Zoom - Data fit it again.
- Histogram Scale: `ScaleMode`, `ScaleMode2` and `ScaleMode3` of the vertical axis are 0 frequency, 1 percent or 2
  density, and `Label` follows. Variable Bin Width: `BinRanges` holds the list name, `BinEdge` its first boundary, and
  `BinWidth` stays.
- Show Normal PDF: a `PlotElement` with `normPdf(x,mean,sd)` before `Histogram`; `sd` is the sample deviation. The drawn
  curve is multiplied by n·w for frequency and 100·w for percent, w being the bin width.
- `WhiskerType` 0 is an extended box plot, 1 one with outliers. `allLabelsShowing` 1 (in `DG_PLOT` and in `PlotInstance`)
  is Show All Labels.
- `sortOrder` 0 is alphabetic, 1 list order, 3 value. TI writes 1 on alphabetic pages too: only a sorted page has
  `AxisCell` children after the axis `Label`, which give the places.
- Split Categories by Variable: `AddAttr intPlace="3" place="Legend" intRole="6" role="SplitNominal"` after `XAttr`,
  `ShowLegend` 1 and `LegendLocation` in the plot and in `PlotInstance`, and the axis label `e1 / a1`. A case without a
  value in the split list is dropped.
- Categories on x and numbers on y: `XAttr` role 6 `SplitNominal`, `YAttr` role 1 `PrimaryNumeric`, `galileoType` 1 and
  `FrequencyAxis` 1 on the horizontal axis.
- Force Categorical X without a y list: `XAttr intRole="4" role="PrimaryNominal"`, `galileoType` 7; with one, the roles
  of the line above. The attribute then lists a `Color` per value, sorted as text. Force Numerical Y on a list of
  strings: `SecondaryNumeric`, `galileoType` 0.
- Add Y Summary List: `AddFreqAttr intPlace="2" place="YAxis" intRole="3" role="FrequencyNumeric"` after `XAttr`,
  `FreqAttr` the list name, `galileoType` 2. The bars are the sums of the list per bin.
- Insert Text: `UserText` with `UniqueID`, `ShowUserText` (0 after Hide Text), `Height`, `Width`, `ScaleX`, `ScaleY`,
  `TextDisplay` and `UserTextFormatted` (an r2dtotree). A new box is 63 × 54.
- Shade Under Function: a `ShadedRegion` in the function's `PlotElement`: `RegionEdge1`, `RegionEdge2`, `ObjectType1`,
  `ObjectId1`, `ObjectType`, `ObjectId2` (−1), `IsCDF`, `LowerBoundStr`, `UpperBoundStr`, `ShadedColor` 12632512,
  `RegionLineColor` 65536, `DisableAreaCalculation`. An edge at −∞ is `NEGINF` **[TI]**, one at ∞ `POSINF` **[TI]** (static
  reading).
- Movable line on a dot plot, box plot, histogram or normal probability plot: `PlotLine type="UnivarX"` with `LineEquation`
  `m2 := 5.5`, `Slope` the value and `Intercept` 0. Its variable is a number (`t="3"`).
- `Document.xml` `ds_dispdig` is 0 for Auto, 1 for Float, n + 1 for Float n and 14 + n for Fix n. The labels of fits, movable
  lines and plotted values follow it. With `ds_diagnostics` 1 the label of a fit also shows r² or R²; `TextLine3` holds
  that text in both cases.
- The selected cases are one set for all pages of a problem and are not saved.

### 7.9 Question (`TI.QuestionApp`)

`qn:ques tmpl="…" vers="2.0"` with `qn:mltc type="1|2"` (multiple choice: `qn:mtxt` question as r2dtotree,
`qn:rlbl idnt="n" crct="true"` answers), `qn:open case="0"` (open response: `qn:mtxt`, `qn:rstr`, `qn:rsft`),
`qn:srsp`, `qn:lout`, `qn:vinfo` **[files]**. `crct="true"` marks the correct answer.

Element tree as TI's serializer writes it **[TI]** (static reading):

- `qn:ques tmpl="N" vers="2.0"`: one body, then `qn:srsp`, `qn:vinfo`, `qn:lout`. `tmpl` is an integer 0 to
  32768.
- Each body starts with `qn:mtxt`, the question as r2dtotree. `qn:mltc type="1|2"`: one or several choices, one
  `qn:rlbl idnt="n"` per choice, `crct="true"` only on correct ones. `qn:open case="0|1"`: open response with
  `qn:rstr` and `qn:rsft`. `qn:expn` (`type sywk stno eval eqve`) and `qn:equa` (`type sywk prev stno eqno eqve`):
  `qn:crct` with `qn:xact` (the accepted answer), for `qn:expn` also `qn:tolr` and `qn:crcp`. `qn:chem`:
  `qn:crct/qn:xact`. `qn:coor type prev show eqve`: points. `qn:list nlst`: lists. `qn:scrp`: a script question.
- `qn:srsp` holds `qn:frsp`, the response. `qn:vinfo` holds `qn:rfmt`, `qn:vnam`, `qn:lnam`, `qn:ouid`; `qn:lout`
  holds `qn:pcnt`, `qn:ornt`.

Saved form after TI 6.3 opened and saved a Question page **[TI]**:

- Widget children before `qn:ques`: `qn:mFlags` 0, `qn:value` 7, `qn:cry` 0, `qn:legal` none, `qn:schk`,
  `qn:guid` (32 upper-case hex digits). `qn:schk` is `true` when `Document.xml/settings/assessmentMode` is 1,
  `false` when it is 0. TI rewrites each r2dtotree with a formatManager.
- The response is in `qn:frsp` and in hidden variables of the problem (`f="256"`, `c="0"`). TI writes them on
  save, also for a question with no answer. A name is `q`, the first 15 digits of the GUID, `.q`, 8 hex digits
  and a suffix: lower case in `sym`, upper case in `vinfo`. `qn:lnam` is that name with suffix `_l0`; `qn:ouid` is
  the GUID.

| Question type      | `frsp`            | `rfmt`                 | Variables (`sym`)                                                     |
|--------------------|-------------------|------------------------|-----------------------------------------------------------------------|
| One choice         | `choice(2)`       | `choice(NAME_mcl)`     | `_mcl` `t="1"` `{2}`                                                  |
| Several choices    | `choices({1,3})`  | `choices(NAME_mcl)`    | `_mcl` `t="1"` `{1,3}`                                                |
| Open response      | `text("green")`   | `text(NAME_ors)`       | `_ors` `t="5"` `"green"`                                              |
| Chemistry          | `text("H2O")`     | `text(NAME_ors)`       | `_ors` `t="5"` `"H2O"`                                                |
| Expression         | `expression(5)`   | `expression(NAME_ex2)` | `_ex1` `t="5"` `""`, `_ex2` `t="5"` `"5"`; `vinfo` names both         |
| Equation (`y=2*x`) | `equation(y=2*x)` | `equation(y=NAME_eq2)` | `_eq1` to `_eq6` `t="6"`, `<p>x</p>`; `_eq2` is `2*x`, the others `_` |

- An open response with no answer yet keeps `qn:rstr` and `qn:rsft` as `text("")`; `qn:lout` is
  `<qn:pcnt>0.000000</qn:pcnt><qn:ornt>0</qn:ornt>`.
- TI 6.3 reads `qn:coor` and `qn:list` bodies only in the full form that it writes itself; `qn:coor` needs `qn:crct`.

Bodies, read from TI's code **[TI]** (static reading):

- `tmpl`: 11 expression, 13 equation `y=`, 14 equation `f(x)=`, 15 numeric points, 16 points dropped on a graph, 17
  lists.
- `qn:expn`: `eval` 1 expression, 3 number; `sywk` 1 shows the work, `stno` its steps. `qn:xact` is `expression(TEXT)` or
  `value(5)`, `qn:tolr` `tolerance(0.1)`. `eqve` 1 also takes an equivalent answer as right.
- `qn:equa`: `type` 1 `y=`, 2 `f(x)=`; `eqno` the number of answers, at most 5; `qn:xact` `equation(y=2*x)`.
- `qn:coor`: `type` 1 typed, 2 dropped on a graph; an accepted answer is `qn:crct/qn:crcp` `point(1,2)`. `qn:list`: `nlst`
  lists. `qn:chem`: `qn:xact` `chemistry("H2O")`.

Responses with TI's variable names in `rfmt` (`N_` stands for NAME):

| Question           | `rfmt`                                                                                                      |
|--------------------|-------------------------------------------------------------------------------------------------------------|
| Chemistry          | `chemistry(N_chem)`, the text with subscript digits (`H₂O`)                                                 |
| Expression, number | `expression(N_ex2)`; with work `promptexpression(N_ex1);steps({N_sw1,…});expression(N_ex2)`                 |
| Equation           | `equation(y=N_eq2);equation(y=N_eq3);…` up to `eq6`; with work `promptequation(…);steps({…});equation(y=…)` |
| Points             | `point(N_x1,N_y1);point(N_x2,N_y2);…`                                                                       |
| Lists              | `list(N_l1,"list1");…`, and `N__l0` holds `{"list1","l1",…}`                                                |

- An empty expression is `expression()`; an empty equation, point or list field is `_`. A quote in a string is doubled.
- TI opened open responses, expressions with work, numbers and chemistry answers written this way and saved the same
  strings back **[TI]**. Points, lists and equations were not checked.
- In an open response an expression box is `\0el {x^(2)}` and a chemistry box `\chem {H₂O}`. The response holds no text
  formatting.

### 7.10 Vernier DataQuest (`urn:TI.vstAppC1W`)

`app type="18"` with `graphView`, `tblv`, `mtrv`, start/stop settings; data in `sym` lists such as
`run1.time` with `f="262144"` **[files]**.

- The page widget holds only the views: `vst:app type="18"` with `vst:view`, `vst:mtrv` (meter), `vst:graphView`
  (per graph a `vst:axis` with label, range and ticks) and `vst:tblv/vst:table` (a `vst:tableinfo` per column)
  **[files]**.
- The data is in the problem's `<controller><controller xmlns:vst="urn:vstController" type="3">`: `vst:dataWorld`,
  then per run `vst:dataSetPrettyName` and `vst:dataSet`, and per column `vst:dataColumnPrettyName` and
  `vst:dataColumn` with `vst:unit`, `vst:prec`, `vst:rmin`, `vst:rmax`, `vst:expr` (calculated column) and
  `vst:cels` (cells as `0-1;"1.000000000",…`). `sym` mirrors each column as a list `runN.name` (`t="1"`,
  `f="262144"`) and the meter as numbers `meter.name` (`t="3"`) **[files]**.
- A new page opens in the Meter view. An experiment without data is `run1` with the columns `x` and `y`
  (`dataColumnFlags` 352 and 96) and the variables `meter.x`, `meter.y` (`0.`), `run1.x` and `run1.y` (`{}`, flag
  262144) **[TI]**.
- `vst:view` 1 shows the Meter view, 2 the Graph view and 4 the Table view. The view shown has `mFlags` 2050, the other
  two have 2056 **[TI]**.
- TI 6.3 saves `vst:dataSet` with `type` 17 and `vst:dataColumn` with `type` 18 (Getting Started has 16 and 17),
  and a new `laststmp`; the data stays the same **[TI]**.
- Meter details come from `vst:dataCollection`: `mode` 1 is Time Based, 2 Events With Entry, 3 Selected Events, 4 Photogate
  Timing, 5 Drop Counting; `tbi` the seconds between samples, `tbd` the duration **[TI]**.

Views, from saved documents and TI's code **[TI]**:

- `vst:mtr cstm="N"` is a meter for the column with the stamp N. A hidden object has `mFlags` 2056, a shown one 2048.
- `vst:graphView`: `infoboxdelta`, `tangent`, `snapToData` (0 is Interpolate), `ppNonEWE` the point marks,
  `connectLinesNonEWE`, `autoscaleAfter`, `autoscaleDuring`, `showTickLabels`, `baseId` the column of the x axis; per trace
  `traceId`, `examineOn` and `expandMarker`.
- `vst:graph` holds, in order: `title`, `traceId`…, `axis`, `graphHelper`…, `showMotionMatch`, `motionMatchPoint`…,
  `predPoints` and `point`…, `nextCommentPositionX`, `nextCommentPositionY`. TI's reader clears the motion match points
  when it meets `showMotionMatch`.
- A stroke of Draw Prediction is `<vst:predPoints>1</vst:predPoints>` and then one sibling `<vst:point>` per point
  (`360.000000000,118.765432099`). `motionMatchPoint` has the same form.
- `vst:graphHelper`: `helperType` 34 Integral, 35 Statistics, 36 Curve Fit, 37 Model; `TraceId`, `RangeMin`, `RangeMax`,
  `ExpandState` (2 when new), `ViewOnGraph` (0 for Statistics, 1 for the others). Curve Fit types 0 to 10: Linear,
  Quadratic, Cubic, Quartic, Power, Exponential, Logarithmic, Sinusoidal, Logistic, Natural Exponential, Proportional;
  then `Coefficient`…, `R`, `R2` and `RMSE` (√SSE).
- `vst:tableinfo` `COLUMN 1 65 NEW 0`: one per table column, run after run; `NEW` 1 marks the columns of a new data set.
- `vst:printAllflags`: 1 prints the view shown, else the sum of 2 Meter, 4 Graph and 8 Table.

Data (`vst:dataWorld`), from saved documents and TI's code **[TI]**:

- `vst:cels` holds cells `SN;"TEXT",`: `S` 1 on a struck cell, `N` −1 in recorded data. A number has nine decimals, zero is
  `0`, an empty cell `""`. At most 2500 rows.
- In the list `runN.column` a struck cell is `_` and an empty one `1.*undef`. Strike and Restore write the list with
  `f="0"`. A list name has at most 15 characters, `var_` before a first digit and `_` for a space or a hyphen.
- An object starts with `vst:stop` 1, `vst:stamp` and `vst:mFlags`, and ends with `vst:start` 1.
- `vst:dataColumn` fields, in order: `snst edit del usrvsbl usf prec scno dcam dcat color PPType calccoll singleValue
  trackerId linkToSt gvsv gvev gviv rmin rmax unit shnm LinkedList expr cels`. `gvsv`, `gvev` and `gviv` are Start, End and
  Increment of Generate Values.
- `dataColumnFlags`: 386 Time, 1 a sensor, 352 x, 96 y, `0x20` a new manual column, `0x10` a calculated one. Bit 2 marks the
  column that a run is recorded over.
- New Data Set is `runN` after the last one. `vst:snsr/vst:col` and `vst:mtr cstm` of every page move to its columns.
- `vst:dataWorld` ends with `replay_datasetid`, `replay_basecolumnid`, `replay_repeat`, `replay_most_current`,
  `replay_playback_rate` and `MarkerStart`. `replay_basecolumnid` 0 is the column with flag bit 2; the stamp of the data
  set stands for Row Numbers.

A run that a sensor recorded, seen in one document (a Go!Temp on USB, 600 rows) **[files]**:

- `vst:snsw` holds one `vst:devc` (the interface) and one `vst:snsr` for each sensor. Fields of `vst:snsr`: `id`
  `USB_TMP`, `dchn` 1 the channel, `dtyp` 11, `dstm` the stamp of its `vst:devc`, `col` the stamp of its column, `auto` 60,
  `savecal` 0, `reversed` 0, `roc` 1, `unit` 4, `k0` to `k3`, `sensorname` `EasyTemp/Go!Temp`, `sensorcolnamelng`
  `Temperature`, `sensorcolnameshrt` `Temp`, `sensordispunit` `°F`. `k0` to `k3` look like the calibration polynomial
  **[inferred]**.
- Column `Time`: `dataColumnFlags` 386, `snst` 0, `color` 1, `PPType` −1, `rmax` the duration, `unit` `s`. Column
  `Temperature`: `dataColumnFlags` 1, `snst` the stamp of its `vst:snsr`, `prec` 1, `color` 2, `PPType` 0, `unit` `°F`,
  `shnm` `Temp`.
- Times are 1, 2, … 600 with `tbi` 1 and `tbd` 600: the first row is 1, not 0.
- `vst:dataCollection` after `mode`: `usetyp` 1, `tbi` and `tbri` the seconds between samples, `tbd`, `time` the stamp of the
  Time column, `st0` 1, `strp` 0, `evntmrkr` 0, `shwrt` 1, the trigger fields `trigthresh` 0, `triggerenable` 0, `trigpre`
  0, `trigdelay` 10, `trigsen` 0, `trigtype` 0, then `ewe`, `ewea`, `se`, `sea` 0.
- The list keeps the reading as measured (`163.3991299269999`), the cell nine decimals.

A DataQuest page pasted into another problem **[TI]**:

- The page brings the runs with data, their lists and the `meter.…` variables. In a problem without data the sensor and the
  collection settings come too.
- A run whose name is taken gets the first free `runN`. A stamp that is taken gets a new number.
- All runs of a problem then have the same columns. The copied columns lose their sensor (`snst` 0).
- Pasted into its own problem, the page brings no run twice.

### 7.11 Widgets (`/MyWidgets`)

A widget is an ordinary one-page document saved in `/MyWidgets`; TI's Stopwatch is a single `TI.ScriptApp`
page, version `0600` **[files]**. Insert ▸ Widget puts page 1 of the widget document after the current page; the
copy gets a new `sc:guid`. In a self-check document its `sc:schk` was `true`; the Stopwatch stores `false` **[TI]**.

### 7.12 Images

Attachments named `<32 uppercase hex digits>.BMP`, method 8 **[files]**. The name is not the MD5 of the
content **[files]**. Two kinds **[files]**:

- page images (Notes, Graphs): standard Windows BMP, 52-byte info header, 16 bpp, `BI_BITFIELDS` with masks
  `f800 07e0 001f` (RGB565), bottom-up, image size = width × height × 2;
- Lua resources: 40-byte info header, 16 bpp, compression field `0x00010007` (not a Windows value), image
  size = width × height × **3**: RGB565 plus an 8-bit alpha value per pixel **[inferred]**; the plane order is
  unknown, so a previewer may fall back to ignoring alpha.

TI's software makes a larger picture smaller when it is inserted **[TI]** (static reading): to a width of 845, then to a
height of 573, each time in proportion and cut to whole pixels. It refuses a picture file of more than 10,485,760 bytes
**[TI]**. A picture of a Lua script has a name of at most 32 letters, digits and underscores, and at most 9,437,184
bytes at 3 bytes a pixel **[TI]**.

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

1. A §8.3 module in `/PyLib` is importable from another document; whether the name rule matters. On 2026-12-05 a
   module copied into `/PyLib` gave `ImportError` ("no module named") in a program of another document, also after
   Tools ▸ Reinitialize Shell; TI's Refresh Libraries was not run **[HW]**.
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
| Graphs & Geometry          | functions defined in `sym` (could be plotted); the window; the points, lines, circles, triangles and measurements of §7.7               | constructions not in §7.7 (transformations, loci, animation)                                                       |
| Data & Statistics          | data source list names and their values from `sym`; the plot types and axes of §7.8                                                     | plots with a numeric y or a categorical x                                                                          |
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
8. The Graphs & Geometry objects and Data & Statistics plots not yet in §7.7 and §7.8.
9. `imgsize` in Document.xml and the BMP naming rule (does the handheld care if the name is arbitrary?).
10. ~~Moved dividers and resized Notes images~~: answered in §6.3 and §7.1.
11. The meaning of `BLERQ` in a Lua page (§7.5).
12. DataQuest: the numbers of the point marks, column colours and autoscale choices, the text of a formula in
    `vst:expr`, and the time unit of a replay (§7.10).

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
