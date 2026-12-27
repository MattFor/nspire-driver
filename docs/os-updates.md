# OS updates

How Texas Instruments publishes TI-Nspire handheld OS updates, which file each model takes, what can be verified,
and TI's licence terms. `crates/nspire-update` and `nspire os-update` implement it. Everything below was checked on
2026-11-18 against TI's live servers, TI-Nspire CX CAS Student Software 6.x (installed under Wine) and TI-Nspire CX
II Connect 6.3.0.7.

## Where TI's own software looks

| Software                                                                                                                                                    | Mechanism                                                                                                                                                                                                                                                                                                                                       | State on 2026-11-18                                                                                                                                        |
|-------------------------------------------------------------------------------------------------------------------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------|
| TI-Nspire CX II Connect (the WebUSB app at nspireconnect.ti.com, Chromium only)                                                                             | `GET https://education.ti.com/nspire/update/version` (JSON: newest version per OS extension), then `GET https://education.ti.com/nspire/update/<ext>` for the image, which it sends to the handheld unchanged                                                                                                                                   | **live**; the source this project uses                                                                                                                     |
| TI-Nspire CX CAS Student Software, Help > Check for OS Update (`upgrade.jar`, `pxconnect.jar`)                                                              | XML web service: `POST {server}/ws/webUpdate/queryForUpdate` with `<QueryUpdates><Request>` carrying the client name, version and OS, `<CurrentVersion>`, `<LanguageCode>`, `<RequestType>OS</RequestType>`, `<CalculatorModel>` (the handheld's product name); then `getDownloadDetail` returning `EULAText`, `DownloadServiceURL`, `FileSize` | **dead**: the endpoint answers TI's "404 - No Page Found" page                                                                                             |
| same, software updates                                                                                                                                      | JSON: `POST {server}/Services/Notifications/Update.svc/NspireUpdate` with `shortName`, `currentVersion`, `languageCode`; answers `productName`, `productVersion`, `upToDate`, `infoUrl`, `downloadUrl`                                                                                                                                          | live, but it knows only desktop software (`SwWinNspireCAS` → `upToDate`); a handheld name gets `{"errorNumber":6,"errorDescription":"Unknown shortName."}` |
| TI Connect CE                                                                                                                                               | TI-84 Plus CE / TI-83 Premium CE family only                                                                                                                                                                                                                                                                                                    | not applicable to the Nspire; not examined                                                                                                                 |
| education.ti.com download pages (e.g. [CX II CAS OS](https://education.ti.com/en/software/details/en/8CBC7A5F94D447B39E7C8C7F8178DB28/TI-NspireCXIICAS_OS)) | HTML; the licence text is embedded; the download link is `/download/en/ed-tech/<page id>/<media id>/<file>`, a redirect to `/-/media/<media id>`                                                                                                                                                                                                | live; not scraped by this project                                                                                                                          |

The Connect feed is the right source: it is machine-readable, it is what TI's current official updater uses, it
needs no account, cookie or device data, and it also serves the newest images of the pre-CX II colour models (by
redirect to the same download-centre files the HTML pages link). No fallback to the HTML pages was needed.

### The feed

- `version`: `application/octet-stream`, served as `version.json`, 71 bytes, `Last-Modified: Fri, 13 Feb 2026`:

  ```json
  {
    "tct2": "6.4.0.74",
    "tco2": "6.4.0.74",
    "tcc2": "6.4.0.74"
  }
  ```

  Only the CX II extensions are listed; for the others the version is in the served file name.

- `<ext>` (no dot): the image (`application/octet-stream`, `Content-Length`, `Content-Disposition: attachment;
filename="..."`, `Accept-Ranges: bytes`; ranged requests answer `206`). `tcc2`, `tco2`, `tct2` are served directly;
  `tcc`, `tco`, `tmc`, `tmo` answer `302` to `/-/media/<id>.ashx`; `tnc` and `tno` redirect to a page that no longer
  exists.
- A path the server does not have answers **status 200 with an HTML page** ("404 - No Page Found"). A client must
  treat `text/html` as "missing", never as an image. `version_latest` and `<ext>_latest` (Connect asks for these when
  its window is named `latest`, apparently a pre-release channel) are such pages now.
- No hashes, signatures or ETags are published; only `Content-Length` and `Last-Modified`.

`nspire-update` sends `GET`/`HEAD` with `User-Agent: nspire-update/<version>` and nothing else: no device ID, serial
number, installed version or language (the old XML service sent the installed version and client details). Cookies
TI sets (a geo-IP cookie among them) are not stored.

## Which image a calculator takes

The handheld names the extension it accepts itself (device information record `03`, `DeviceInfo::os_extension`),
and that decides; the model table of `nspire_link::model` is the fallback when the record is empty. TI's Connect app
does the same through its own table keyed by the device code it reads (`28` → `tcc2`, `29` → `tco2`, `46` → `tct2`).

| Model                                        | Reports itself as                                   | Image                                  | Served by the feed (newest on 2026-11-18)                                                     |
|----------------------------------------------|-----------------------------------------------------|----------------------------------------|-----------------------------------------------------------------------------------------------|
| TI-Nspire CX II CAS                          | TI-Nspire CX II CAS, `.tcc2`                        | `.tcc2`                                | `TI-NspireCXIICAS-6.4.0.74.tcc2`, 14 544 630 B                                                |
| TI-Nspire CX II-T CAS (Europe)               | TI-Nspire CX II CAS, `.tcc2` (verified on hardware) | `.tcc2`                                | same file. TI's CX II-T CAS page offers `TI-NspireCXII-TCAS-6.4.0.74.tcc2`, also 14 544 630 B |
| TI-Nspire CX II-C CAS (China)                | (no unit tested)                                    | `.tcc2` per TI's documents and licence | same file; whether China needs a regional build is unverified                                 |
| TI-Nspire CX II                              | TI-Nspire CX II, `.tco2`                            | `.tco2`                                | `TI-NspireCXII-6.4.0.74.tco2`, 14 283 403 B                                                   |
| TI-Nspire CX II-T (Europe, exact arithmetic) | `.tct2`                                             | `.tct2`                                | `TI-NspireCXII-T-6.4.0.74.tct2`, 14 491 334 B                                                 |
| TI-Nspire CX CAS, CX CAS-C                   | `.tcc`                                              | `.tcc`                                 | `TI-NspireCXCAS-4.5.5.79.tcc`, 13 784 836 B (2021-08-04)                                      |
| TI-Nspire CX, CX-C                           | `.tco`                                              | `.tco`                                 | `TI-NspireCX-4.5.5.79.tco`, 13 532 622 B                                                      |
| TI-Nspire CM-C CAS                           | `.tmc`                                              | `.tmc`                                 | `TI-NspireCMCAS-3.2.0.1219.tmc`, 11 123 901 B (2016-08-16)                                    |
| TI-Nspire CM-C                               | `.tmo`                                              | `.tmo`                                 | `TI-NspireCM-3.2.0.1219.tmo`, 10 887 189 B                                                    |
| TI-Nspire CAS, Clickpad / Touchpad           | `.tnc`                                              | `.tnc`                                 | **not served** (TI's page still shows the licence and "OS version 3.9" but no file)           |
| TI-Nspire, Clickpad / Touchpad               | `.tno`                                              | `.tno`                                 | **not served**                                                                                |

Older files show the pattern too: `TI-Nspire-6.3.0.119.tcc2`, `.tco2` and `.tct2` (three different builds of 6.3.0.119,
downloaded with TI's desktop software) are the CX II CAS, CX II and CX II-T images. Images are
not interchangeable: CAS/non-CAS, exact-arithmetic and CX/CX II images are refused by the other models.

TI's Connect app puts the CX II-T at device code 46 (`0x2E`), and TI's link code gives it device type `0x2E`.
`nspire_link::model` identifies it by that type and guesses product ID `0x1E` for it; see "Open points".

## Image formats and integrity

| Layout            | Used by                                                        | Structure                                                                                                                                                                                                                                                                                                                                                                                                                                                |
|-------------------|----------------------------------------------------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| ZIP               | `.tcc2`, `.tco2`, `.tct2`                                      | First entry `manifest.txt` (stored): `# TI-Nspire.tcc2`, the version as `6.40.74` (minor × 10 + patch, the device-info encoding), `5.00.0`, then one `name` / SHA-256 pair per entry. Then `manifest.sig` (262 B), `manifest.cer` (826 B), `TI-Nspire.img`, `.hdr`, `.rdh`, `.dat`, `samples.zip`, `osloader.dat`, `resources.zip`, `embedresources.zip`, `bootloader.img`, `osloader.img`, `installer.img`; 14 entries, all stored, no data descriptors |
| text header + ZIP | `.tcc`, `.tco`, `.tmc`, `.tmo` (and presumably `.tnc`, `.tno`) | `TI-Nspire.tcc 4.55.79 13784836 0\n__RES__ 4.55.79 0  1319169\n`, `0x1A`, then a ZIP (CX: `manifest.txt` with SHA-256 sums and `TI-Nspire.cer`; CM: starts with `TI-Nspire.img`). The third field is the total file size                                                                                                                                                                                                                                 |
| simulator         | `nspire_sim::os_image`                                         | `TI-Nspire.tcc2 6.4.0.74`, NUL, filler                                                                                                                                                                                                                                                                                                                                                                                                                   |

What `nspire-update` verifies before an image goes near the calculator: the size equals the announced
`Content-Length`; a classic header's stated total size; the CRC-32 of every ZIP entry (deflated entries are inflated
first); and that the header's extension and version are the ones the feed announced and the calculator accepts. A
resumed download that fails these checks is discarded and fetched once more from the start (the server's file may
have changed in between).

What it does not verify: `manifest.sig` against `manifest.cer` and TI's root of trust. That is the handheld's job: it
refuses images it does not accept (protocol.md §13: `FF 20` type not recognised, `FF 80` anti-downgrade, `FF 04`
failed), and TI's own tools rely on that (Connect: "-270/-284 Unsupported OS file", "-3 Invalid OS version";
Student Software: "The operating system file is corrupt or invalid"). The SHA-256 lines of `manifest.txt` are not
checked separately: the CRCs catch corruption, and tampering is only stopped by the signature the handheld checks.

## TI's licence

TI's download pages show the licence and state "By downloading the application you indicate your agreement with the
terms and conditions of the License". Student Software shows the EULA in a dialog with "I accept / I do not accept"
before its download; Connect links its own EULA. Two texts apply:

- **TI-Nspire CX II Handheld Operating Systems** (Texas Instruments Education Technology License Agreement; covers
  the CX II, CX II-T, CX II CAS, CX II-T CAS and CX II-C CAS): a personal, non-exclusive, non-transferable
  single-user licence to download and install on supported hardware; one backup copy; no redistribution,
  modification, reverse engineering, renting or selling; under-18s review it with a parent or guardian; no
  warranty; Texas law. It covers "any upgrades that replace or supplement the original Licensed Program".
  Shown on each CX II OS page, e.g. the CX II CAS page linked above.
- **TI-Nspire 3.x/4.x Math and Science Learning Software for TI Handheld, Single User License** (CX, CX CAS and the
  Clickpad/Touchpad pages): install and use on a TI handheld; one backup copy; no reverse-assembling, defeating
  protection, selling, renting or transferring. The CM-C models have no US page; this project shows the same licence
  for them.

How this project presents it: before the first download, `nspire os-update` prints the licence's name, the page with
the full text and a summary, and needs the word `accept` typed at the prompt or `--accept-ti-license`. The
acceptance is recorded per licence in `${XDG_CONFIG_HOME:-~/.config}/nspire/ti-licenses-accepted` and not asked again
for that licence. TI's terms allow remembering it: the agreement covers later upgrades, and TI's own pages count a
download as acceptance without asking again. `--yes` and `--json` never accept it, and neither does a closed standard
input. `--check` and `--os-file` download nothing and need no acceptance. Downloads are kept as the one copy the
licence allows, in `${XDG_CACHE_HOME:-~/.cache}/nspire/os`; nothing is redistributed, and the repository holds no TI
binaries (the tests build stand-in images).

## Using it

```sh
nspire os-update --check               # installed vs newest; exit 0 up to date, 12 update available, 11 network
nspire --json os-update --check
nspire os-update                       # licence (first time), download, verify, confirm, install
nspire os-update --yes --accept-ti-license
nspire os-update --os-file TI-NspireCXIICAS-6.4.0.74.tcc2   # offline: same checks, no network
nspire os-update --force               # reinstall the same version, or send an older one
```

Library: `nspire_update::latest_os(&info)` returns an `OsRelease` (product with its extension, models, download page
and licence; version; file name; final URL; size); `nspire_update::download(&release, &cache_dir, progress)` returns
the verified file; `nspire_update::check_image(&image, file_name, &info)` checks a local file against a calculator.
`Client::with_feed` points it at another feed (tests use `nspire_update::test_server`).

## Open points

- The CX II-T's device type is `0x2E` in TI's Connect app and link code; `nspire_link::model` lists product ID `0x1E`
  as a guess. No CX II-T was available to read its device information. Mapping is unaffected (the handheld names
  its extension).
- Whether the CX II-C CAS takes TI's global `.tcc2` or needs a Chinese build is unverified.
- If TI moves or retires the feed, `os-update` stops with exit status 11 and a hint to download the image from
  education.ti.com and pass it with `--os-file`.
