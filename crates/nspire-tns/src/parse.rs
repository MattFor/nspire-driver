//! Document.xml and ProblemN.xml to the model (spec sections 5 to 7).

use roxmltree::{Node, ParsingOptions};

use crate::Error;
use crate::model::{
	Attachment, CalcEntry, Cell, Column, Page, PageContent, PageKind, Pane, Paragraph, Problem, RichText, Run,
	RunStyle, Variable, VariableKind,
};

/// Node cap per XML entry; it bounds memory on hostile input. Every page that fits an entry stays below it: a full
/// spreadsheet has 460 000 nodes in 6.5 MB.
const NODES_LIMIT: u32 = 4_000_000;

/// Attribute cap per element: the parser compares each attribute with all others of its element, so 100 000 in one
/// take 18 s, and 32 MiB of elements with 1000 each take 10 s (with 100 each 2.5 s, with a few 1.4 s). TI's
/// elements have fewer than ten.
const ATTRIBUTES_LIMIT: usize = 100;

/// Whether an element of `text` has more than [`ATTRIBUTES_LIMIT`] attributes, counted by their quoted values.
fn too_many_attributes(text: &str) -> bool {
	let mut rest = text;
	'markup: while let Some(at) = rest.find('<') {
		rest = &rest[at..];
		for (open, close) in [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")] {
			if let Some(inside) = rest.strip_prefix(open) {
				rest = inside.split_once(close).map_or("", |(_, after)| after);
				continue 'markup;
			}
		}
		let mut values = 0;
		loop {
			let Some(at) = rest.find(['>', '"', '\'']) else {
				return false;
			};
			let quote = rest.as_bytes()[at] as char;
			rest = &rest[at + 1..];
			if quote == '>' {
				break;
			}
			values += 1;
			if values > ATTRIBUTES_LIMIT {
				return true;
			}
			rest = rest.split_once(quote).map_or("", |(_, after)| after);
		}
	}
	false
}

fn xml(text: &str) -> Result<roxmltree::Document<'_>, String> {
	if too_many_attributes(text) {
		return Err(format!("an element has more than {ATTRIBUTES_LIMIT} attributes"));
	}
	// DTDs (and so entity declarations) are refused.
	let options = ParsingOptions {
		allow_dtd: false,
		nodes_limit: NODES_LIMIT,
		..ParsingOptions::default()
	};
	roxmltree::Document::parse_with_options(text, options).map_err(|e| e.to_string())
}

fn elements<'a, 'i>(node: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
	node.children().filter(Node::is_element)
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
	elements(node).find(|n| n.tag_name().name() == name)
}

/// All text below `node`, CDATA included.
fn text(node: Node<'_, '_>) -> String {
	node.descendants()
		.filter(Node::is_text)
		.filter_map(|n| n.text())
		.collect()
}

fn child_text(node: Node<'_, '_>, name: &str) -> Option<String> {
	child(node, name).map(text)
}

/// Refuses protected content: a non-zero `cry` element or a non-empty password-like element.
///
/// No protected sample exists (spec section 12, question 5), so this is the best available detection.
fn check_protection(root: Node<'_, '_>, place: &str) -> Result<(), Error> {
	for node in root.descendants().filter(Node::is_element) {
		let name = node.tag_name().name();
		let lower = name.to_ascii_lowercase();
		let cry = lower == "cry";
		if !cry && !lower.contains("passw") && !lower.contains("pwd") {
			continue;
		}
		let value = text(node);
		let value = value.trim();
		if !value.is_empty() && !(cry && value == "0") {
			return Err(Error::Protected {
				reason: format!("{place} has <{name}> set"),
			});
		}
	}
	Ok(())
}

/// Document-level facts from Document.xml.
#[derive(Debug, Default)]
pub(crate) struct DocInfo {
	pub saved_by: Option<String>,
	pub saved_on: Option<String>,
	pub cas: Option<bool>,
	pub page_size: Option<(u32, u32)>,
	pub read_only: bool,
	pub settings: Vec<(String, String)>,
	pub problem_count: Option<usize>,
}

pub(crate) fn document(source: &str) -> Result<DocInfo, Error> {
	let doc = xml(source).map_err(|e| Error::entry("Document.xml", e))?;
	let root = doc.root_element();
	check_protection(root, "Document.xml")?;
	let mut info = DocInfo::default();
	if let Some(props) = child(root, "properties") {
		info.saved_by = child_text(props, "swver").map(|s| s.trim().to_owned());
		info.saved_on = child_text(props, "date");
		info.cas = info.saved_by.as_ref().map(|s| s.split_whitespace().any(|w| w == "CAS"));
	}
	if let Some(settings) = child(root, "settings") {
		info.settings = elements(settings)
			.map(|n| (n.tag_name().name().to_owned(), text(n)))
			.collect();
		info.read_only = info
			.settings
			.iter()
			.any(|(k, v)| k == "readOnlyMode" && v.trim() == "1");
	}
	if let Some(card) = child(root, "cardIntendedData") {
		let dim = |name| child_text(card, name).and_then(|s| s.trim().parse().ok());
		info.page_size = dim("cardIntendedWidth").zip(dim("cardIntendedHeight"));
	}
	info.problem_count = child_text(root, "nps").and_then(|s| s.trim().parse().ok());
	Ok(info)
}

/// Parses a ProblemN.xml; `attachments` resolves Python sources.
pub(crate) fn problem(
	source: &str,
	entry: &str,
	attachments: &[Attachment],
	warnings: &mut Vec<String>,
) -> Result<Problem, Error> {
	let doc = xml(source).map_err(|e| Error::entry(entry, e))?;
	let root = doc.root_element();
	check_protection(root, entry)?;
	let variables = child(root, "sym")
		.map(|sym| elements(sym).map(variable).collect())
		.unwrap_or_default();
	let pages = elements(root)
		.filter(|n| n.tag_name().name() == "card")
		.map(|card| Page {
			layout: card.attribute("clay").and_then(|v| v.parse().ok()).unwrap_or(0),
			panes: elements(card)
				.filter(|n| n.tag_name().name() == "wdgt")
				.map(|w| pane(w, entry, attachments, warnings))
				.collect(),
		})
		.collect();
	Ok(Problem {
		name: root.attribute("pbname").unwrap_or_default().to_owned(),
		variables,
		pages,
	})
}

fn variable(e: Node<'_, '_>) -> Variable {
	let kind = match e.attribute("t").and_then(|t| t.parse().ok()).unwrap_or(0) {
		1 => VariableKind::List,
		2 => VariableKind::Matrix,
		3 => VariableKind::Number,
		5 => VariableKind::String,
		6 => VariableKind::Function,
		7 => VariableKind::Program,
		other => VariableKind::Other(other),
	};
	Variable {
		name: child_text(e, "n").unwrap_or_default(),
		kind,
		value: child_text(e, "v").unwrap_or_default(),
		params: child_text(e, "p"),
		flags: e.attribute("f").and_then(|f| f.parse().ok()).unwrap_or(0),
	}
}

fn pane(w: Node<'_, '_>, entry: &str, attachments: &[Attachment], warnings: &mut Vec<String>) -> Pane {
	let kind = PageKind::from_type(w.attribute("type").unwrap_or_default());
	let mut rich = |source: Option<String>, what: &str| {
		rich_text(&source.unwrap_or_default()).unwrap_or_else(|e| {
			warnings.push(format!("{entry}: unreadable {what} text: {e}"));
			RichText::default()
		})
	};
	let content = match kind {
		PageKind::Notes => PageContent::Notes(rich(child_text(w, "fmtxt"), "Notes")),
		PageKind::Question => {
			let mtxt = w.descendants().find(|n| n.tag_name().name() == "mtxt").map(text);
			PageContent::Question(rich(mtxt, "question"))
		}
		PageKind::Calculator => PageContent::Calculator(
			elements(w)
				.filter(|n| n.tag_name().name() == "erow")
				.map(|row| CalcEntry {
					input: child_text(row, "entr").unwrap_or_default(),
					result: child(row, "rslt")
						.and_then(|r| child_text(r, "disp"))
						.unwrap_or_default(),
				})
				.collect(),
		),
		PageKind::PythonEditor => python(w, entry, attachments, warnings),
		PageKind::ProgramEditor => {
			let data = child(w, "data");
			let field = |name| data.and_then(|d| child_text(d, name)).unwrap_or_default();
			PageContent::Program {
				name: field("name"),
				kind: field("type"),
				visibility: field("visibility").trim().to_owned(),
				source: field("laststoredexpr").replace("\r:", "\n").replace('\r', "\n"),
			}
		}
		PageKind::LuaScript => {
			let meta = |key| {
				child(w, "md")
					.and_then(|md| elements(md).find(|m| m.attribute("name") == Some(key)))
					.map(text)
			};
			PageContent::Lua {
				title: meta("TITLE"),
				api_level: meta("TARAL"),
				source: child_text(w, "script").unwrap_or_default(),
			}
		}
		PageKind::ListsSpreadsheet => PageContent::Spreadsheet(spreadsheet(w)),
		_ => PageContent::None,
	};
	Pane { kind, content }
}

fn python(w: Node<'_, '_>, entry: &str, attachments: &[Attachment], warnings: &mut Vec<String>) -> PageContent {
	let data = child(w, "data");
	let name = data.and_then(|d| child_text(d, "name")).unwrap_or_default();
	let dirty = data
		.and_then(|d| child_text(d, "dirf"))
		.and_then(|s| s.trim().parse::<i64>().ok())
		.is_some_and(|d| d < 0);
	let find = |n: &str| attachments.iter().find(|a| a.name == n);
	// A dirty editor's working copy is the .pyt (spec section 7.3).
	let working = name.strip_suffix(".py").map(|stem| format!("{stem}.pyt"));
	let file = working
		.as_deref()
		.filter(|_| dirty)
		.and_then(find)
		.or_else(|| find(&name));
	if file.is_none() {
		warnings.push(format!("{entry}: Python source {name} is missing"));
	}
	PageContent::Python {
		source: file.map(|a| String::from_utf8_lossy(&a.data).into_owned()),
		name,
		dirty,
	}
}

fn spreadsheet(w: Node<'_, '_>) -> Vec<Column> {
	let Some(columns) = child(w, "table").and_then(|t| child(t, "columns")) else {
		return Vec::new();
	};
	elements(columns)
		.filter(|n| n.tag_name().name() == "column")
		.map(|col| Column {
			name: child_text(col, "globalName"),
			formula: child_text(col, "formula"),
			cells: child(col, "cells")
				.map(|cells| {
					elements(cells)
						.map(|c| Cell {
							row: child_text(c, "rowId").and_then(|r| r.trim().parse().ok()).unwrap_or(0),
							formula: child_text(c, "formula"),
							value: child_text(c, "data"),
						})
						.collect()
				})
				.unwrap_or_default(),
		})
		.collect()
}

/// Reduces an r2dtotree (stored as text inside the page XML) to paragraphs of styled runs.
pub(crate) fn rich_text(source: &str) -> Result<RichText, String> {
	if source.trim().is_empty() {
		return Ok(RichText::default());
	}
	let doc = xml(source)?;
	let is_para = |n: &Node<'_, '_>| n.tag_name().name() == "node" && n.attribute("name") == Some("1para");
	let paragraphs = doc
		.root_element()
		.descendants()
		.filter(is_para)
		.filter(|p| !p.ancestors().skip(1).any(|a| is_para(&a)))
		.map(|p| {
			let mut para = Paragraph::default();
			collect_runs(p, &mut para.runs);
			para
		})
		.collect();
	Ok(RichText { paragraphs })
}

fn collect_runs(node: Node<'_, '_>, runs: &mut Vec<Run>) {
	for n in node.children() {
		if n.is_text() {
			push_run(runs, n.text().unwrap_or_default(), RunStyle::Normal);
			continue;
		}
		let kind = n.attribute("name").unwrap_or_default();
		match (n.tag_name().name(), kind) {
			("leaf", "1widgetNode") => {
				let image = n
					.descendants()
					.find(|d| d.tag_name().name() == "name")
					.map(text)
					.unwrap_or_default();
				push_run(runs, &image, RunStyle::Image);
			}
			("leaf", _) => {
				let style = match kind {
					"1title" => RunStyle::Title,
					"1subhead" => RunStyle::Subhead,
					"1keyword" => RunStyle::Keyword,
					_ => RunStyle::Normal,
				};
				push_run(runs, &text(n), style);
			}
			("node", "0el") => push_run(runs, &linear_math(n), RunStyle::Math),
			("node", _) => collect_runs(n, runs),
			_ => {}
		}
	}
}

/// Math boxes carry their linear form as text around the 2D nodes, e.g. `((a)/(b))`; `mbox` holds settings.
fn linear_math(node: Node<'_, '_>) -> String {
	let mut out = String::new();
	for n in node.children() {
		if n.is_text() {
			out.push_str(n.text().unwrap_or_default());
		} else if n.tag_name().name() != "mbox" {
			out.push_str(&linear_math(n));
		}
	}
	out
}

fn push_run(runs: &mut Vec<Run>, text: &str, style: RunStyle) {
	if text.is_empty() {
		return;
	}
	match runs.last_mut() {
		Some(last) if last.style == style && style != RunStyle::Image => last.text.push_str(text),
		_ => runs.push(Run {
			text: text.to_owned(),
			style,
		}),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn an_element_with_too_many_attributes_is_refused() {
		let attrs = |n: usize| (0..n).map(|i| format!(" a{i}='>'")).collect::<String>();
		assert!(xml(&format!("<r><e{}/></r>", attrs(ATTRIBUTES_LIMIT))).is_ok());
		// Behind a comment, CDATA or an instruction with a lone quote, too.
		for before in ["", "<!-- ' -->", "<![CDATA[ ' ]]>", "<?p ' ?>"] {
			let e = xml(&format!("<r>{before}<e{}/></r>", attrs(100_000))).unwrap_err();
			assert!(e.contains("more than 100 attributes"), "{before}: {e}");
		}
		// Cut off anywhere: refused by the parser, never read for ever.
		let whole = format!("<r><!--'--><![CDATA[']]><?p '?><e{}/></r>", attrs(3));
		for end in 0..whole.len() {
			assert!(xml(&whole[..end]).is_err(), "{}", &whole[..end]);
		}
		assert!(xml(&"<".repeat(1_000_000)).is_err());
		// Quotes in text, comments and scripts are not attributes.
		let quotes = "\"'".repeat(5000);
		assert!(xml(&format!("<r><!--{quotes}--><![CDATA[<{quotes}]]>{quotes}<e/></r>")).is_ok());
	}

	#[test]
	fn r2dtotree_minimal_and_styled() {
		let t = rich_text(
			r#"<r2dtotree><node name="1doc"><node name="1para"><node name="1rtline"><leaf name="1title">Part </leaf><leaf name="1title">One</leaf></node></node><node name="1para"><node name="1rtline"><leaf name="1word">Hello </leaf><leaf name="1word">wor<cursor index="0"/>ld</leaf></node><node name="1rtline"><leaf name="1keyword">key</leaf></node></node><node name="1para"><node name="1rtline"><leaf name="1word"/></node></node></node></r2dtotree>"#,
		)
		.unwrap();
		assert_eq!(t.plain_text(), "Part One\nHello worldkey\n");
		assert_eq!(
			t.paragraphs[0].runs,
			vec![Run {
				text: "Part One".into(),
				style: RunStyle::Title
			}]
		);
		assert_eq!(
			t.paragraphs[1].runs[1],
			Run {
				text: "key".into(),
				style: RunStyle::Keyword
			}
		);
	}

	#[test]
	fn r2dtotree_math_box_is_linearised() {
		let t = rich_text(
			r#"<r2dtotree><node name="1doc"><node name="1para"><node name="1rtline"><leaf name="1word">m=</leaf><node name="0el" flags="8"><mbox><attr iomode="1"/><out><err>0</err></out></mbox><node name="0el"><leaf name="0text"/><node name="0fraction">((<node name="0el"><leaf name="0text">y2-y1</leaf></node>)/(<node name="0el"><leaf name="0text">x2-x1</leaf></node>))</node><leaf name="0text"/></node></node><leaf name="1word"/></node></node></node></r2dtotree>"#,
		)
		.unwrap();
		assert_eq!(
			t.paragraphs[0].runs[1],
			Run {
				text: "((y2-y1)/(x2-x1))".into(),
				style: RunStyle::Math
			}
		);
	}

	#[test]
	fn r2dtotree_image_leaf() {
		let t = rich_text(
			r#"<r2dtotree><node name="1doc"><node name="1para"><node name="1rtline"><leaf name="1widgetNode" widgetType="1"><wdgt type="Image"><path>C:\x\</path><name>AB.BMP</name><width>4</width></wdgt></leaf></node></node></node></r2dtotree>"#,
		)
		.unwrap();
		assert_eq!(
			t.paragraphs[0].runs,
			vec![Run {
				text: "AB.BMP".into(),
				style: RunStyle::Image
			}]
		);
	}

	#[test]
	fn dtd_is_refused() {
		assert!(rich_text(r#"<!DOCTYPE a [<!ENTITY x "y">]><a>&x;</a>"#).is_err());
		assert!(rich_text("<a>").is_err());
	}
}
