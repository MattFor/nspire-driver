//! Test harness: the real `nspire` binary against simulated calculators (the `NSPIRE_SIM` backend of the `sim`
//! feature, `src/backend/sim.rs`). Each [`Sim`] owns a temporary folder with the calculator's filesystem (`calc/`,
//! one local file per calculator document, persisted between runs) and a working folder (`work/`) the binary runs
//! in.

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use assert_cmd::assert::Assert;
use serde_json::Value;
use tempfile::TempDir;

/// A classic model and a CX II model.
pub const MODELS: [&str; 2] = ["cx", "cx2tcas"];

/// One simulated calculator plus a working folder.
pub struct Sim {
	tmp: TempDir,
	/// `NSPIRE_SIM` model name.
	pub model: &'static str,
}

impl Sim {
	/// An empty calculator.
	pub fn new(model: &'static str) -> Sim {
		let tmp = tempfile::tempdir().expect("temporary folder");
		fs::create_dir(tmp.path().join("calc")).expect("calc folder");
		fs::create_dir(tmp.path().join("work")).expect("work folder");
		Sim { tmp, model }
	}

	/// `/a.tns`, `/b.tns` (200 KB), `/Empty/`, `/School/notes.tns` (a Notes document) and
	/// `/School/Math/algebra.tns`.
	pub fn populated(model: &'static str) -> Sim {
		let s = Sim::new(model);
		s.calc_write("/a.tns", b"document a");
		s.calc_write("/b.tns", &big());
		s.calc_mkdir("/Empty");
		s.calc_write("/School/notes.tns", &notes_doc());
		s.calc_write("/School/Math/algebra.tns", b"algebra");
		s
	}

	pub fn root(&self) -> &Path {
		self.tmp.path()
	}

	pub fn calc_dir(&self) -> PathBuf {
		self.tmp.path().join("calc")
	}

	pub fn work(&self) -> PathBuf {
		self.tmp.path().join("work")
	}

	pub fn log_path(&self) -> PathBuf {
		self.tmp.path().join("sim.log")
	}

	/// The binary, in `work/`, connected to this calculator.
	pub fn cmd(&self) -> Command {
		let mut c = bare();
		c.current_dir(self.work())
			.env("NSPIRE_SIM", format!("{}={}", self.model, self.calc_dir().display()))
			.env("NSPIRE_SIM_LOG", self.log_path())
			.env("XDG_CACHE_HOME", self.tmp.path().join("cache"))
			.env("XDG_CONFIG_HOME", self.tmp.path().join("config"));
		c
	}

	pub fn run(&self, args: &[&str]) -> Assert {
		self.cmd().args(args).assert()
	}

	pub fn faulty(&self, faults: &str, args: &[&str]) -> Assert {
		self.cmd().env("NSPIRE_SIM_FAULTS", faults).args(args).assert()
	}

	/// Run with `--json`, expect success, parse standard output.
	pub fn json(&self, args: &[&str]) -> Value {
		let a = self.cmd().arg("--json").args(args).assert().success();
		serde_json::from_slice(&a.get_output().stdout).expect("JSON on standard output")
	}

	fn calc_path(&self, path: &str) -> PathBuf {
		self.calc_dir().join(path.trim_start_matches('/'))
	}

	pub fn calc_write(&self, path: &str, data: &[u8]) {
		let p = self.calc_path(path);
		fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
		fs::write(p, data).expect("write");
	}

	pub fn calc_mkdir(&self, path: &str) {
		fs::create_dir_all(self.calc_path(path)).expect("mkdir");
	}

	pub fn calc_read(&self, path: &str) -> Option<Vec<u8>> {
		fs::read(self.calc_path(path)).ok()
	}

	pub fn calc_exists(&self, path: &str) -> bool {
		self.calc_path(path).exists()
	}

	pub fn calc_is_dir(&self, path: &str) -> bool {
		self.calc_path(path).is_dir()
	}

	/// Every path on the calculator, sorted; folders end in `/`.
	pub fn calc_tree(&self) -> Vec<String> {
		paths_below(&self.calc_dir())
	}

	pub fn local(&self, rel: &str) -> PathBuf {
		self.work().join(rel)
	}

	pub fn write_local(&self, rel: &str, data: &[u8]) -> PathBuf {
		let p = self.local(rel);
		fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
		fs::write(&p, data).expect("write");
		p
	}

	/// What the simulated handheld saw, appended after every run (`key ...`, `dialog ...`, `os-installs n`).
	pub fn log(&self) -> String {
		fs::read_to_string(self.log_path()).unwrap_or_default()
	}

	/// Key presses in the log, as `ascii scancode modifier`.
	pub fn keys(&self) -> Vec<String> {
		self.log()
			.lines()
			.filter_map(|l| l.strip_prefix("key ").map(str::to_owned))
			.collect()
	}
}

/// The binary with no calculator configured.
pub fn bare() -> Command {
	let mut c = Command::new(env!("CARGO_BIN_EXE_nspire"));
	c.env_remove("NSPIRE_SIM")
		.env_remove("NSPIRE_SIM_FAULTS")
		.env_remove("NSPIRE_SIM_LOG")
		.env_remove("NSPIRE_DEVICE")
		.env_remove("NSPIRE_UPDATE_FEED")
		.env("NO_COLOR", "1");
	c
}

/// Every path below `dir`, sorted; folders end in `/`.
pub fn paths_below(dir: &Path) -> Vec<String> {
	fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) {
		for e in fs::read_dir(dir).expect("readable") {
			let e = e.expect("entry");
			let name = format!("{prefix}/{}", e.file_name().to_string_lossy());
			if e.path().is_dir() {
				out.push(format!("{name}/"));
				walk(&e.path(), &name, out);
			} else {
				out.push(name);
			}
		}
	}
	let mut out = Vec::new();
	if dir.exists() {
		walk(dir, "", &mut out);
	}
	out.sort();
	out
}

pub fn stdout(a: &Assert) -> String {
	String::from_utf8_lossy(&a.get_output().stdout).into_owned()
}

pub fn stderr(a: &Assert) -> String {
	String::from_utf8_lossy(&a.get_output().stderr).into_owned()
}

/// The JSON error object a `--json` run printed on standard error.
pub fn json_error(a: &Assert) -> Value {
	let text = stderr(a);
	let line = text.lines().last().unwrap_or_default();
	let v: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {text}"));
	v["error"].clone()
}

/// 200 KB of varied bytes.
pub fn big() -> Vec<u8> {
	(0..200_000u32).map(|i| (i * 31 + 7) as u8).collect()
}

pub fn notes_doc() -> Vec<u8> {
	nspire_tns::notes("Homework", "Line one\nLine two").expect("notes")
}

const CALCULATOR: &str = "<wdgt xmlns:sp=\"urn:TI.Scratchpad\" type=\"TI.Scratchpad\" ver=\"1.0\"><sp:mFlags>0</sp:mFlags>\
	<sp:value>0</sp:value><sp:erow><sp:entr>1+1</sp:entr><sp:exct>1+1</sp:exct><sp:rslt><sp:warn>0</sp:warn>\
	<sp:disp>2</sp:disp><sp:full>2</sp:full></sp:rslt><sp:ctxt ang=\"1\" cplx=\"1\" comp=\"1\"/></sp:erow><sp:erow>\
	<sp:entr>Define f(x)=x^2</sp:entr><sp:rslt><sp:disp>Done</sp:disp></sp:rslt></sp:erow></wdgt>";
const PROGRAM: &str = "<wdgt xmlns:pe=\"urn:TI.ProgramEditor\" type=\"TI.ProgramEditor\" ver=\"1.0\"><pe:data>\
	<pe:dirty>0</pe:dirty><pe:visibility>LibPub </pe:visibility><pe:name>greet</pe:name><pe:type>Prgm</pe:type>\
	<pe:laststoredexpr>Define LibPub greet()=&#10;Prgm&#13;:Disp &quot;hi&quot;&#13;:EndPrgm</pe:laststoredexpr>\
	<pe:editor></pe:editor></pe:data><pe:mFlags>1024</pe:mFlags><pe:value>6</pe:value></wdgt>";
const SPREADSHEET: &str = "<wdgt xmlns:tb=\"urn:tabulator\" type=\"tabulator\" ver=\"1.0\"><tb:showingLnS>1</tb:showingLnS>\
	<tb:table><tb:rowHeights></tb:rowHeights><tb:columns><tb:column type=\"cell-column\"><tb:globalName>xs\
	</tb:globalName><tb:columnWidth>80</tb:columnWidth><tb:cells><tb:cell><tb:rowId>1</tb:rowId><tb:formula>=2\
	</tb:formula><tb:data>2.</tb:data></tb:cell><tb:cell><tb:rowId>2</tb:rowId><tb:data>3.</tb:data></tb:cell>\
	</tb:cells></tb:column><tb:column type=\"formula-column\"><tb:formula>=xs*2</tb:formula><tb:cells></tb:cells>\
	</tb:column></tb:columns></tb:table></wdgt>";
const SYMBOLS: &str = "<e t=\"1\" f=\"0\"><n>xs</n><v>{2.,3.}</v></e><e t=\"7\" f=\"65536\"><n>hello</n><p></p>\
	<v>Prgm&#13;:Disp 1&#13;:EndPrgm</v></e>";

/// A document with a Calculator history, a TI-Basic program, a spreadsheet and stored variables (one problem,
/// three pages), built from a Notes document by replacing its problem.
pub fn rich_doc() -> Vec<u8> {
	let base = nspire_tns::notes("x", "y").expect("notes");
	let mut pkg = nspire_tns::Package::read(&base).expect("package");
	let card = |w: &str| {
		format!(
			"<card clay=\"0\" h1=\"10000\" h2=\"10000\" w1=\"10000\" w2=\"10000\"><isDummyCard>0</isDummyCard>\
			 <flag>0</flag>{w}</card>"
		)
	};
	let xml = format!(
		"<?xml version=\"1.0\" encoding=\"UTF-8\" ?><prob xmlns=\"urn:TI.Problem\" ver=\"1.0\" pbname=\"\">\
		 <sym>{SYMBOLS}</sym>{}{}{}</prob>",
		card(CALCULATOR),
		card(PROGRAM),
		card(SPREADSHEET)
	);
	let entry = pkg
		.entries
		.iter_mut()
		.find(|e| e.name == "Problem1.xml")
		.expect("problem");
	entry.set_xml(&xml, None).expect("xml");
	pkg.write().expect("written")
}

/// Compare with `tests/snapshots/<name>.json`; `NSPIRE_CLI_BLESS=1` rewrites the file.
pub fn snapshot(name: &str, actual: &Value) {
	let path = Path::new(env!("CARGO_MANIFEST_DIR"))
		.join("tests/snapshots")
		.join(format!("{name}.json"));
	let mut text = serde_json::to_string_pretty(actual).expect("JSON");
	text.push('\n');
	if std::env::var_os("NSPIRE_CLI_BLESS").is_some() {
		fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
		fs::write(&path, &text).expect("write snapshot");
	}
	let stored = fs::read_to_string(&path)
		.unwrap_or_else(|e| panic!("{}: {e}; run with NSPIRE_CLI_BLESS=1 to create it", path.display()));
	assert!(
		stored == text,
		"{name} changed; rerun with NSPIRE_CLI_BLESS=1 if intended\n--- stored\n{stored}\n--- now\n{text}"
	);
}

/// Width and height from a PNG's IHDR chunk.
pub fn png_size(png: &[u8]) -> (u32, u32) {
	assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "PNG signature");
	let be = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
	(be(&png[16..20]), be(&png[20..24]))
}

/// The page contents of a document.
pub fn contents(doc: &[u8]) -> Vec<nspire_tns::PageContent> {
	nspire_tns::Document::read(doc)
		.expect("a readable document")
		.problems
		.into_iter()
		.flat_map(|p| p.pages)
		.flat_map(|g| g.panes)
		.map(|p| p.content)
		.collect()
}
