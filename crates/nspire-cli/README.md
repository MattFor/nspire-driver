# nspire

The command-line tool of nspire-driver: files, document previews, screenshots, key presses, backups and OS
installation for every TI-Nspire calculator over USB.

## Features

- Every handheld with a USB link, from the original Clickpad to the CX II family (classic and NNSE framing).
- Shares the calculator with the file manager: when `nspired` runs, requests go through the daemon, otherwise
  the calculator is opened directly.
- Python, Notes and Lua documents from plain files (`.py` is converted automatically), and a text preview of
  documents: Notes, Python, Lua and TI-Basic source, Calculator history, spreadsheet cells.
- Whole-calculator backups that resume after an interruption, with a manifest, and restores that check
  everything before sending anything.
- OS updates straight from Texas Instruments: `nspire os-update` finds the newest OS for the connected model,
  downloads and verifies it and installs it; no Windows, no Chrome.
- Scriptable: `--json` output, documented exit codes, wildcards, nothing replaced without
  `--force`, progress bars only on a terminal.
- Shell completions and man pages generated from the command definitions.

## Requirements

Linux, and access to the calculator's USB device. Without it every command stops with exit status 4 and prints
the udev rule that fixes it (`nspire devices` shows it too).

## Install

```sh
cargo install --path crates/nspire-cli
nspire completions bash > ~/.local/share/bash-completion/completions/nspire
nspire man --dir ~/.local/share/man/man1
```

## Usage

```sh
nspire info                                  # model, ID, OS, storage, battery
nspire ls /School                            # one folder; nspire tree for all of them
nspire put homework.tns notes.py /School     # notes.py becomes a Python document, /School/notes.tns
nspire put --module mylib.py /PyLib          # a module every document can import
nspire put --as notes shopping.txt /         # a Notes page titled "shopping"
nspire get '/School/*.tns' ~/school          # wildcards are expanded on the calculator
nspire get -r /School ~/school-copy          # a folder with everything inside
nspire cat /School/notes.tns                 # preview without opening the document on the handheld
nspire mv /School/old.tns /Archive           # into a folder; cp works the same way for documents
nspire rm -r /Archive
nspire shot screen.png
nspire key esc home
nspire type 'x^2+1'
nspire backup ~/nspire-backup                # run it again to resume or refresh
nspire restore ~/nspire-backup
nspire os-install TI-Nspire.tcc2             # goes on after the word "install" is typed
nspire os-update --check                     # is a newer OS out? (exit status 12 if so)
nspire os-update                             # download the newest OS from TI and install it
```

`nspire --help` and `nspire <command> --help` describe every option.

### Choosing a calculator

With one calculator connected there is nothing to choose. With several, pass `--device` (or set
`NSPIRE_DEVICE`) to one of: the index in `nspire devices`, the USB port (`usb:1-9` or `1-9`), the calculator ID
or a unique start of it (four characters or more), the calculator name, or (through the daemon) the name of its
mount folder. Without the daemon, names and IDs are only known once a calculator is opened, so they cost one
connection per calculator.

### Paths, wildcards and overwriting

Calculator paths start at `/`, the handheld's My Documents; the leading `/` may be left out, and `.` and `..`
work as usual. `get`, `rm`, `mv`, `cp` and `ls` accept `*` and `?` in the last path component (quote them for the
shell); a pattern that matches nothing is an error. Calculators ignore the case of names: `mv a.tns A.tns`
changes the case of that document, and a document replaced through another case keeps the name it has.

Nothing is replaced silently: `put`, `get`, `mv`, `cp` and `restore` stop with exit status 7 when a target exists
and replace it only with `--force` (`mv --force` copies over the target and then deletes the source, so a refused
request never costs the target). Commands that work on several files check every source and target first, so a
mistake in one argument is reported before anything is transferred or deleted. `shot` replaces the file it is
told to write.

### Documents

`put` sends `.tns` files unchanged and turns `.py` files into Python documents named after the file (the file
name must therefore be a Python identifier). `.txt` and `.lua` files are converted on request (`--as notes`,
`--as lua`); `--as tns` sends any file unchanged. `--module` writes Python modules for `/PyLib` and creates that
folder when needed.

`cat` reads a local `.tns` file, or a calculator document when no local file has that name (`--remote` forces
the calculator).

### Backups

`nspire backup [DIR]` copies every folder and document into `DIR/documents` and writes `DIR/manifest.json`
(calculator, folders, documents with sizes and times, and whether the backup finished). Interrupted backups
resume when the same command runs again: `DIR/progress.jsonl` lists what the interrupted run downloaded, and a
document is skipped only if its size and modification time are still the same (handhelds whose clock was never set
report no time, so then the size alone decides). Running it on a finished backup downloads everything again, so
a change that keeps a document's size is never missed. Every file is flushed to disk before the manifest marks
the backup finished.
`nspire restore DIR` checks the manifest and every file, the free storage and existing documents before sending
anything, recreates the folders and uploads the documents; files a calculator cannot store (anything but `.tns`)
are skipped with a warning.

### OS installation

`nspire os-install FILE` checks the image's extension against the one the calculator accepts (`nspire info`
shows it) and names the model an image is for when they differ, shows the installed and the new OS version, and
asks for the word `install` before sending anything. `--yes` skips the question; nothing else does, not even
`--json` or a closed standard input. An image older than the installed OS is refused unless `--force` is given
(calculators refuse downgrades themselves). Images in TI's layouts are checked for damage first (the CRC of every
part).

### OS updates

`nspire os-update` asks Texas Instruments' update feed (the one TI's own TI-Nspire CX II Connect web app uses) for
the newest OS of the connected model, and when it is newer than the installed one downloads it into
`~/.cache/nspire/os` (`$XDG_CACHE_HOME`), verifies it and installs it exactly as `os-install` does, confirmation
included. An interrupted download resumes on the next run; a verified download is reused.

- TI licenses the OS: the first download shows the licence's name, its page and a summary. Type `accept`, or
  pass `--accept-ti-license`. The acceptance is remembered per licence in `~/.config/nspire`
  (`$XDG_CONFIG_HOME`). `--yes` and `--json` do not accept it.
- `--check` only compares: it prints the installed and the newest version and exits 0 when the installed OS is the
  newest, 12 when an update is available (11 when TI's server cannot be reached). With `--json` it prints
  `installed`, `latest`, `update_available`, `file`, `url`, `size`, `info_url` and `license_url`; without
  `--check` the same object carries `install`, the `os-install` summary (or `null` when nothing was installed).
- `--os-file FILE` installs a file from the computer, with the same checks and no network.
- `--force` reinstalls the installed version or sends an older one.

The Clickpad and Touchpad models' OS is no longer served by TI; `os-update` says so. Which file each model takes,
what is verified and TI's licence terms are in `docs/os-updates.md`.

### Press-to-Test

TI's software ends Press-to-Test on a handheld by copying a document named `Exit Test Mode.tns` to it. `nspire`
never writes that name, in any spelling (`exit_test_mode.tns`, `EXIT TEST MODE.tns`): `put`, `cp` and `mv` refuse
it with exit status 1, and `restore` skips it with a warning.

### JSON output

With `--json`, results are printed as JSON on standard output: listings, `info`, `devices`, `tree`, previews
(`cat`), and a summary of what write commands did. Errors are printed as one JSON object on standard error:

```json
{
  "error": {
    "code": 6,
    "hint": null,
    "kind": "not_found",
    "message": "no such file or directory: /x.tns"
  }
}
```

The schemas are fixed by the snapshot tests in `tests/snapshots`.

### Exit status

| Code | Meaning                                                          |
|------|------------------------------------------------------------------|
| 0    | success                                                          |
| 1    | failure (refused by the calculator, protocol or local I/O error) |
| 2    | invalid usage or argument                                        |
| 3    | no calculator found, or `--device` matches none or several       |
| 4    | permission denied (the udev rule is missing)                     |
| 5    | the calculator is busy (another program holds it, or it says so) |
| 6    | no such file or folder                                           |
| 7    | the target already exists (see `--force`)                        |
| 8    | calculator storage is full                                       |
| 9    | connection lost (unplugged, switched off or not answering)       |
| 10   | cancelled at the confirmation prompt                             |
| 11   | TI's update server cannot be reached or answers unexpectedly     |
| 12   | `os-update --check`: a newer OS is available                     |

### Shell completions and man pages

`nspire completions <bash|zsh|fish|elvish|powershell>` prints a completion script; `nspire man` prints the man
page and `nspire man --dir DIR` writes `nspire.1` and one `nspire-<command>.1` per command. Both are generated
at run time from the same definitions as `--help`, so they never go stale.

## Building

```sh
cargo test -p nspire-cli --features sim                 # from the workspace: --features nspire-cli/sim
```

The end-to-end tests run the real binary against simulated calculators (a classic TI-Nspire CX and a CX II-T
CAS) through a test backend that only the cargo feature `sim` compiles in, so release builds do not contain the
simulator, and they stop with an error when `NSPIRE_SIM` is set:
`NSPIRE_SIM=<model>[=<state dir>],...` replaces USB with `nspire-sim`, `NSPIRE_SIM_FAULTS` injects
faults (full storage, unplugging mid-transfer, a stalled or locked device) and `NSPIRE_SIM_LOG` records the keys
the handheld received; see `src/backend/sim.rs`. `NSPIRE_UPDATE_FEED` points `os-update` at a local stand-in for
TI's update feed (also `sim` builds only; release builds always ask TI). Without `--features sim`, `cargo test -p nspire-cli` runs only
the unit tests and the daemon tests (a stand-in daemon covers the path through `nspired`); CI must pass the
flag. JSON snapshots are rewritten with `NSPIRE_CLI_BLESS=1 cargo test -p nspire-cli --features sim` after an
intended change.

The hardware test uses a real calculator, touches only `/nspire-driver-test-cli` (removed afterwards) and leaves
one Python document, `/nspire-driver-test-cli-keep/hello_cli.tns`:

```sh
NSPIRE_HW=1 cargo test -p nspire-cli --test hardware -- --ignored --test-threads=1
```

TI-Nspire is a trademark of Texas Instruments. This project is not affiliated with or endorsed by TI.

## License

MIT, see [LICENSE](../../LICENSE). By [MattFor](https://github.com/MattFor).
