//! The decoded document model: what a previewer can show (spec section 9).

use std::fmt;

/// A decoded `.tns` document.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Document {
	/// Document format version, the 4 hex digits after `*TIMLP` (e.g. `"0500"`); `None` for a plain ZIP.
	pub version: Option<String>,
	/// Software that saved the document (`properties/swver`, e.g. `"5.3.2.129 CAS"`), when recorded.
	pub saved_by: Option<String>,
	/// Save date as written (`Y-M-D`, no padding, day may be 0), when recorded.
	pub saved_on: Option<String>,
	/// Whether the saving software was a CAS model, judged from `saved_by`; `None` when unknown.
	pub cas: Option<bool>,
	/// Page size in pixels the content was laid out for (width, height), when recorded.
	pub page_size: Option<(u32, u32)>,
	/// The author marked the document read-only (`readOnlyMode`).
	pub read_only: bool,
	/// Document settings (`settings` children) as (name, value) pairs in file order.
	pub settings: Vec<(String, String)>,
	/// Problems in order; each is a variable scope holding pages.
	pub problems: Vec<Problem>,
	/// Entries that are not XML (Python sources, compiled modules, images), as stored bytes.
	pub attachments: Vec<Attachment>,
	/// Non-fatal oddities found while reading (checksum mismatches, missing sources, ...).
	pub warnings: Vec<String>,
}

impl Document {
	/// The attachment with this entry name.
	pub fn attachment(&self, name: &str) -> Option<&Attachment> {
		self.attachments.iter().find(|a| a.name == name)
	}
}

/// A non-XML entry of the document.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Attachment {
	/// Entry name, e.g. `hello.py` or `5CDB619ABAA8E4C57EA59AC3E248F642.BMP` (always a flat name).
	pub name: String,
	/// Expanded contents.
	pub data: Vec<u8>,
}

/// A problem: pages sharing one set of variables.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Problem {
	/// Problem name (`pbname`, usually empty).
	pub name: String,
	/// Variables stored in the problem.
	pub variables: Vec<Variable>,
	/// Pages in order (the handheld numbers them problem.page: 1.1, 1.2, ...).
	pub pages: Vec<Page>,
}

/// A stored variable (spec section 6.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Variable {
	/// Variable name.
	pub name: String,
	/// Type.
	pub kind: VariableKind,
	/// Value as linear TI math text, as stored (program lines are separated by CR + `:`).
	pub value: String,
	/// Parameter list of functions and programs.
	pub params: Option<String>,
	/// Raw flag bits (0x10000 = library public, 0x30000 = library private).
	pub flags: u32,
}

/// Type of a [`Variable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VariableKind {
	/// `{1,2,3}`
	List,
	/// `[[1,2][3,4]]`
	Matrix,
	/// A number.
	Number,
	/// A string, quotes included.
	String,
	/// A TI-Basic function.
	Function,
	/// A TI-Basic program.
	Program,
	/// Any other type number.
	Other(u32),
}

/// A page (`card`); split pages hold several panes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Page {
	/// Layout number: 0 = one pane, 2 = split in two.
	pub layout: u32,
	/// One entry per application pane, in file order.
	pub panes: Vec<Pane>,
}

impl Page {
	/// Kind of the first pane, which names the page.
	pub fn kind(&self) -> &PageKind {
		static NONE: PageKind = PageKind::Unknown(String::new());
		self.panes.first().map_or(&NONE, |p| &p.kind)
	}
}

/// One application on a page.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pane {
	/// Which application.
	pub kind: PageKind,
	/// What can be previewed.
	pub content: PageContent,
}

/// The application of a pane (the widget `type`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PageKind {
	/// Calculator (`TI.Scratchpad`).
	Calculator,
	/// Graphs and Geometry (`TI.GeoGrapher`; both apps share one type).
	GraphsGeometry,
	/// Lists & Spreadsheet (`tabulator`).
	ListsSpreadsheet,
	/// Data & Statistics (`TI.DataGrapher`).
	DataStatistics,
	/// Notes (`TI.Notepad`).
	Notes,
	/// Python editor (`TI.PythonEditor`).
	PythonEditor,
	/// Python shell (`TI.PythonShell`).
	PythonShell,
	/// TI-Basic Program Editor (`TI.ProgramEditor`).
	ProgramEditor,
	/// Lua script, including widgets (`TI.ScriptApp`).
	LuaScript,
	/// Question (`TI.QuestionApp`).
	Question,
	/// Vernier DataQuest (`TI.vstAppC1W`, `TI.vstConsoleC1W`).
	Vernier,
	/// Any other widget type, as written.
	Unknown(String),
}

impl PageKind {
	pub(crate) fn from_type(t: &str) -> Self {
		match t {
			"TI.Scratchpad" => PageKind::Calculator,
			"TI.GeoGrapher" => PageKind::GraphsGeometry,
			"tabulator" => PageKind::ListsSpreadsheet,
			"TI.DataGrapher" => PageKind::DataStatistics,
			"TI.Notepad" => PageKind::Notes,
			"TI.PythonEditor" => PageKind::PythonEditor,
			"TI.PythonShell" => PageKind::PythonShell,
			"TI.ProgramEditor" => PageKind::ProgramEditor,
			"TI.ScriptApp" => PageKind::LuaScript,
			"TI.QuestionApp" => PageKind::Question,
			"TI.vstAppC1W" | "TI.vstConsoleC1W" => PageKind::Vernier,
			other => PageKind::Unknown(other.to_owned()),
		}
	}
}

impl fmt::Display for PageKind {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			PageKind::Calculator => "Calculator",
			PageKind::GraphsGeometry => "Graphs & Geometry",
			PageKind::ListsSpreadsheet => "Lists & Spreadsheet",
			PageKind::DataStatistics => "Data & Statistics",
			PageKind::Notes => "Notes",
			PageKind::PythonEditor => "Python",
			PageKind::PythonShell => "Python Shell",
			PageKind::ProgramEditor => "Program Editor",
			PageKind::LuaScript => "Lua script",
			PageKind::Question => "Question",
			PageKind::Vernier => "Vernier DataQuest",
			PageKind::Unknown(t) if t.is_empty() => "(empty page)",
			PageKind::Unknown(t) => t,
		})
	}
}

/// What a previewer can show for a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PageContent {
	/// Notes text.
	Notes(RichText),
	/// Calculator history, oldest first.
	Calculator(Vec<CalcEntry>),
	/// A Python program; the source is the `.pyt` working copy when the editor was dirty and it exists.
	Python {
		/// Program entry name, e.g. `hello.py`.
		name: String,
		/// Source text, `None` if the entry is missing.
		source: Option<String>,
		/// The editor had unsaved changes (`dirf < 0`).
		dirty: bool,
	},
	/// A TI-Basic program or function from the Program Editor.
	Program {
		/// Program name.
		name: String,
		/// `Prgm` or `Func`.
		kind: String,
		/// `LibPub`, `LibPriv` or empty.
		visibility: String,
		/// Last stored definition, lines separated by `\n`.
		source: String,
	},
	/// A Lua script.
	Lua {
		/// `TITLE` metadata.
		title: Option<String>,
		/// Target API level (`TARAL`, `major:minor`).
		api_level: Option<String>,
		/// Script source.
		source: String,
	},
	/// Lists & Spreadsheet columns.
	Spreadsheet(Vec<Column>),
	/// Question text (answers are not exposed).
	Question(RichText),
	/// Nothing to preview beyond the kind (graphs, statistics, shell, unknown apps).
	None,
}

/// Rich text from an r2dtotree (spec section 7.1), reduced to paragraphs of styled runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RichText {
	/// Paragraphs in order.
	pub paragraphs: Vec<Paragraph>,
}

impl RichText {
	/// The text with paragraphs joined by `\n`.
	pub fn plain_text(&self) -> String {
		self.paragraphs
			.iter()
			.map(Paragraph::text)
			.collect::<Vec<_>>()
			.join("\n")
	}
}

/// A paragraph: runs of styled text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Paragraph {
	/// Runs in order; adjacent runs differ in style.
	pub runs: Vec<Run>,
}

impl Paragraph {
	/// The paragraph's text.
	pub fn text(&self) -> String {
		self.runs.iter().map(|r| r.text.as_str()).collect()
	}
}

/// A run of text in one style.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Run {
	/// The text; for [`RunStyle::Image`] the image's attachment name.
	pub text: String,
	/// Style.
	pub style: RunStyle,
}

/// Style of a [`Run`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RunStyle {
	/// Body text.
	Normal,
	/// Title style.
	Title,
	/// Subheading style.
	Subhead,
	/// Keyword style.
	Keyword,
	/// A math box, as linear text.
	Math,
	/// An embedded image.
	Image,
}

/// One Calculator history entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CalcEntry {
	/// The entry as linear text.
	pub input: String,
	/// The displayed result (empty if none).
	pub result: String,
}

/// A Lists & Spreadsheet column.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Column {
	/// The list variable the column is bound to.
	pub name: Option<String>,
	/// Column formula.
	pub formula: Option<String>,
	/// Stored cells (a bound column's data may live only in the problem's variables).
	pub cells: Vec<Cell>,
}

/// A spreadsheet cell.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Cell {
	/// 1-based row.
	pub row: u32,
	/// Cell formula, e.g. `=2`.
	pub formula: Option<String>,
	/// Value.
	pub value: Option<String>,
}
