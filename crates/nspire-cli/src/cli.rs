//! Command-line definition (clap derive); completions and the man page are generated from it.

use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};

const AFTER_HELP: &str = "\
Calculator paths start at \"/\", the calculator's My Documents; the leading \"/\" may be left out.
Remote paths given to get, rm, mv, cp and ls may use the wildcards * and ? in their last component.

Exit status:
   0  success
   1  failure (refused by the calculator, protocol or local I/O error)
   2  invalid usage or argument
   3  no calculator found, or --device matches none or several
   4  permission denied (the udev rule is missing)
   5  the calculator is busy (another program holds it)
   6  no such file or folder
   7  the target already exists (see --force)
   8  calculator storage is full
   9  connection lost (unplugged, switched off or not answering)
  10  cancelled at the confirmation prompt
  11  Texas Instruments' update server could not be reached or answered something unexpected
  12  os-update --check: a newer OS is available";

/// Files, document previews, screenshots, key presses, backups and OS installation for TI-Nspire calculators
/// (every model from the original Clickpad to the CX II family) over USB.
#[derive(Debug, Parser)]
#[command(
	name = "nspire",
	version,
	after_help = AFTER_HELP,
	arg_required_else_help = true,
	propagate_version = true,
	max_term_width = 110
)]
pub struct Cli {
	#[command(flatten)]
	pub global: Global,
	#[command(subcommand)]
	pub command: Command,
}

/// Options accepted by every command.
#[derive(Debug, Args)]
pub struct Global {
	/// Calculator to use when several are connected: its index in `nspire devices`, its USB port (usb:1-9), its
	/// ID (or a unique start of it), its name, or, through the daemon, its mount folder name
	#[arg(short, long, global = true, env = "NSPIRE_DEVICE", value_name = "DEVICE")]
	pub device: Option<String>,

	/// Print machine-readable JSON on standard output (errors as JSON on standard error)
	#[arg(long, global = true)]
	pub json: bool,

	/// Print nothing but errors
	#[arg(short, long, global = true, conflicts_with = "verbose")]
	pub quiet: bool,

	/// Log more detail to standard error (-v, -vv, -vvv)
	#[arg(short, long, global = true, action = ArgAction::Count)]
	pub verbose: u8,
}

/// Every command.
#[derive(Debug, Subcommand)]
pub enum Command {
	/// List connected calculators
	Devices,

	/// Show device information: name, model, ID, OS version, storage, battery
	Info,

	/// List a folder on the calculator
	Ls {
		/// Folder, document or wildcard pattern
		#[arg(default_value = "/")]
		path: String,
	},

	/// Show the folder tree on the calculator
	Tree {
		/// Folder to start from
		#[arg(default_value = "/")]
		path: String,
	},

	/// Download documents from the calculator
	Get(GetArgs),

	/// Upload documents; .py files become Python documents, .txt and .lua files on request (--as)
	Put(PutArgs),

	/// Delete documents (and, with -r, folders) on the calculator
	Rm {
		/// Delete folders with everything inside
		#[arg(short, long)]
		recursive: bool,
		/// Documents or folders to delete
		#[arg(required = true, value_name = "PATH")]
		paths: Vec<String>,
	},

	/// Create folders on the calculator
	Mkdir {
		/// Create missing parent folders and accept folders that already exist
		#[arg(short, long)]
		parents: bool,
		/// Folders to create
		#[arg(required = true, value_name = "DIR")]
		paths: Vec<String>,
	},

	/// Delete empty folders on the calculator
	Rmdir {
		/// Folders to delete
		#[arg(required = true, value_name = "DIR")]
		paths: Vec<String>,
	},

	/// Move or rename documents and folders on the calculator
	Mv(MoveArgs),

	/// Copy documents on the calculator
	Cp(MoveArgs),

	/// Preview documents: Notes text, Python, Lua and TI-Basic source, Calculator history, spreadsheet cells
	///
	/// DOC is a local .tns file, or a document on the calculator when no local file has that name.
	Cat {
		/// Always read DOC from the calculator, even if a local file has the same name
		#[arg(long)]
		remote: bool,
		/// Documents to preview
		#[arg(required = true, value_name = "DOC")]
		docs: Vec<String>,
	},

	/// Save a screenshot as PNG (replacing the file if it exists)
	Shot {
		/// Output file, or - for standard output
		#[arg(default_value = "nspire.png", value_name = "OUT.png")]
		out: PathBuf,
	},

	/// Press keys on the handheld, by name (esc, home, enter, ctrl_s ...)
	///
	/// Keys go 250 ms apart, as TI's software sends them; faster keys can restart the handheld.
	Key {
		/// List every key name instead
		#[arg(long)]
		list: bool,
		/// Key names, pressed in order (case and - versus _ do not matter)
		#[arg(required_unless_present = "list", value_name = "NAME")]
		names: Vec<String>,
	},

	/// Type text on the handheld (letters, digits, space, newline and the punctuation on the keypad)
	///
	/// One key per character, 250 ms apart: 40 characters take 10 s.
	Type {
		/// Text to type; several arguments are joined by spaces
		#[arg(required = true, value_name = "TEXT")]
		text: Vec<String>,
	},

	/// Copy every document and folder on the calculator into a local folder, with a manifest
	///
	/// Running it again on the same folder resumes an interrupted backup, skipping the documents it already
	/// downloaded unless they changed since, or refreshes a finished one in full.
	Backup {
		/// Folder to create or resume [default: nspire-backup-<date>-<time>]
		dir: Option<PathBuf>,
	},

	/// Upload a backup made with `nspire backup` to the calculator
	///
	/// Nothing is sent if a document of the backup already exists on the calculator, unless --force is given.
	Restore {
		/// Backup folder (the one holding manifest.json)
		dir: PathBuf,
		/// Replace documents that already exist on the calculator
		#[arg(short, long)]
		force: bool,
	},

	/// Install an operating system image (the calculator restarts afterwards)
	///
	/// The image's extension must be the one the calculator accepts (nspire info shows it). An image older than
	/// the installed OS is refused unless --force is given. Asks for typed confirmation unless --yes is given.
	#[command(name = "os-install")]
	OsInstall {
		/// OS image file (.tcc2, .tco2, .tct2, .tcc, .tco, .tnc, .tno, .tmc, .tmo)
		file: PathBuf,
		/// Install without asking for confirmation
		#[arg(long)]
		yes: bool,
		/// Send an image older than the installed OS (calculators normally refuse it themselves)
		#[arg(long)]
		force: bool,
	},

	/// Download the newest OS for the calculator from Texas Instruments and install it
	///
	/// Asks TI's update feed (the one the TI-Nspire CX II Connect web app uses) for the newest OS of the connected
	/// model, downloads it into ~/.cache/nspire/os (an interrupted download resumes), verifies it, then installs it
	/// as os-install does. TI's licence must be accepted before the first download (it is shown, and remembered).
	/// --check only compares the versions.
	#[command(name = "os-update")]
	OsUpdate(OsUpdateArgs),

	/// Print a shell completion script (bash, zsh, fish, elvish, powershell)
	Completions {
		/// Shell to generate for
		shell: clap_complete::Shell,
	},

	/// Print the man page, or write one page per command into a folder
	Man {
		/// Write nspire.1 and nspire-<command>.1 into this folder
		#[arg(long, value_name = "DIR")]
		dir: Option<PathBuf>,
	},
}

/// `nspire os-update`.
#[derive(Debug, Args)]
pub struct OsUpdateArgs {
	/// Only compare the installed OS with TI's newest: exit status 0 when it is the newest, 12 when an update is
	/// available
	#[arg(long, conflicts_with = "os_file")]
	pub check: bool,
	/// Install without asking for confirmation (TI's licence still has to be accepted)
	#[arg(long)]
	pub yes: bool,
	/// Accept TI's licence for the OS download instead of typing it at the prompt; remembered in
	/// ~/.config/nspire
	#[arg(long)]
	pub accept_ti_license: bool,
	/// Install this OS image instead of downloading one (no network needed)
	#[arg(long, value_name = "FILE")]
	pub os_file: Option<PathBuf>,
	/// Reinstall the installed version, or send an older one
	#[arg(long)]
	pub force: bool,
}

/// `nspire get`.
#[derive(Debug, Args)]
pub struct GetArgs {
	/// Documents or folders on the calculator
	#[arg(required = true, value_name = "REMOTE")]
	pub remote: Vec<String>,
	/// Local folder (or, for one document, the file to write)
	#[arg(value_name = "LOCAL")]
	pub local: PathBuf,
	/// Download folders with everything inside
	#[arg(short, long)]
	pub recursive: bool,
	/// Replace local files that already exist
	#[arg(short, long)]
	pub force: bool,
}

/// `nspire put`.
#[derive(Debug, Args)]
pub struct PutArgs {
	/// Local files: .tns documents are sent unchanged, .py programs are converted
	#[arg(required = true, value_name = "LOCAL")]
	pub local: Vec<PathBuf>,
	/// Calculator folder (or, for one file, the document to write)
	#[arg(value_name = "REMOTE")]
	pub remote: String,
	/// Replace documents that already exist on the calculator
	#[arg(short, long)]
	pub force: bool,
	/// Convert every file to this kind of document instead of choosing by extension
	#[arg(long = "as", value_enum, value_name = "KIND")]
	pub kind: Option<Kind>,
	/// Send Python files as modules for /PyLib, importable from every document (creates /PyLib if needed)
	#[arg(long, conflicts_with = "kind")]
	pub module: bool,
}

/// What `put` turns a file into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Kind {
	/// Send the file unchanged as a .tns document
	Tns,
	/// Python program (the file is its source)
	Python,
	/// Notes page (the file name is the title, each line a paragraph)
	Notes,
	/// Lua script page
	Lua,
}

/// `nspire mv` and `nspire cp`.
#[derive(Debug, Args)]
pub struct MoveArgs {
	/// Sources on the calculator
	#[arg(required = true, value_name = "FROM")]
	pub from: Vec<String>,
	/// Target: an existing folder, or the new path for one source
	#[arg(value_name = "TO")]
	pub to: String,
	/// Replace a document that already exists at the target
	#[arg(short, long)]
	pub force: bool,
}
