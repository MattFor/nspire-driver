//! `cat`: preview `.tns` documents from a local file or the calculator.

use std::path::Path;

use nspire_tns::{Column, Document, PageContent, Problem, RichText, VariableKind};
use serde_json::{Value, json};

use crate::Ctx;
use crate::error::{CliError, Result};
use crate::output;
use crate::remote;

pub fn cat(ctx: &mut Ctx, docs: &[String], force_remote: bool) -> Result<()> {
	let out = ctx.out;
	let mut all = Vec::new();
	let mut text = String::new();
	for (i, arg) in docs.iter().enumerate() {
		let local = Path::new(arg);
		let (label, bytes) = if !force_remote && local.exists() {
			if local.is_dir() {
				return Err(CliError::failure("is_directory", format!("{arg} is a folder")));
			}
			(arg.clone(), std::fs::read(local).map_err(|e| CliError::io(local, &e))?)
		} else {
			let path = remote::normalise(arg);
			let calc = ctx.calc()?;
			let size = calc.stat(&path)?.size;
			let bar = out.bar(size, remote::name(&path));
			let data = calc.read_file(&path, &mut |p| bar.update(p))?;
			bar.finish();
			(path, data)
		};
		let doc = Document::read(&bytes).map_err(|e| CliError::from(e).with_context(&label))?;
		for w in &doc.warnings {
			out.warn(format!("{label}: {w}"));
		}
		if out.json {
			all.push(doc_json(&label, &doc));
			continue;
		}
		if docs.len() > 1 {
			text.push_str(&format!("{}==> {label} <==\n", if i > 0 { "\n" } else { "" }));
		}
		render(&doc, &mut text);
	}
	if out.json {
		out.json(&Value::Array(all))
	} else {
		out.print(&text)
	}
}

impl CliError {
	fn with_context(mut self, label: &str) -> CliError {
		self.message = format!("{label}: {}", self.message);
		self
	}
}

fn render(doc: &Document, text: &mut String) {
	let pages: usize = doc.problems.iter().map(|p| p.pages.len()).sum();
	if pages == 0 {
		text.push_str("(empty document)\n");
	}
	let mut first = true;
	for (pi, problem) in doc.problems.iter().enumerate() {
		for (gi, page) in problem.pages.iter().enumerate() {
			for (ni, pane) in page.panes.iter().enumerate() {
				if !first {
					text.push('\n');
				}
				first = false;
				let part = if page.panes.len() > 1 {
					format!(" (part {} of {})", ni + 1, page.panes.len())
				} else {
					String::new()
				};
				text.push_str(&format!("--- {}.{} {}{part} ---\n", pi + 1, gi + 1, pane.kind));
				render_content(&pane.content, text);
			}
		}
		render_variables(problem, pi + 1, text);
	}
}

fn push_block(text: &mut String, s: &str) {
	text.push_str(s);
	if !s.ends_with('\n') {
		text.push('\n');
	}
}

fn render_content(content: &PageContent, text: &mut String) {
	match content {
		PageContent::Notes(t) | PageContent::Question(t) => push_block(text, &t.plain_text()),
		PageContent::Calculator(history) => {
			if history.is_empty() {
				text.push_str("(no history)\n");
			}
			for e in history {
				text.push_str(&format!("> {}\n", e.input));
				if !e.result.is_empty() {
					text.push_str(&format!("  {}\n", e.result));
				}
			}
		}
		PageContent::Python { name, source, dirty } => {
			let note = if *dirty { ", unsaved changes" } else { "" };
			text.push_str(&format!("# {name}{note}\n"));
			match source {
				Some(s) => push_block(text, s),
				None => text.push_str("(the source is missing from the document)\n"),
			}
		}
		PageContent::Program {
			name,
			kind,
			visibility,
			source,
		} => {
			let vis = if visibility.is_empty() {
				String::new()
			} else {
				format!(" {visibility}")
			};
			text.push_str(&format!("# {kind} {name}{vis}\n"));
			push_block(text, source);
		}
		PageContent::Lua {
			title,
			api_level,
			source,
		} => {
			if let Some(t) = title {
				text.push_str(&format!("-- {t}\n"));
			}
			if let Some(a) = api_level {
				text.push_str(&format!("-- API level {a}\n"));
			}
			push_block(text, source);
		}
		PageContent::Spreadsheet(columns) => text.push_str(&spreadsheet(columns)),
		_ => text.push_str("(nothing to preview on this page)\n"),
	}
}

/// Column letters as on the handheld: A..Z, AA..
fn letters(mut i: usize) -> String {
	let mut s = String::new();
	loop {
		s.insert(0, char::from(b'A' + (i % 26) as u8));
		if i < 26 {
			return s;
		}
		i = i / 26 - 1;
	}
}

fn spreadsheet(columns: &[Column]) -> String {
	if columns.is_empty() {
		return "(empty spreadsheet)\n".into();
	}
	let mut rows = vec![
		std::iter::once(String::new())
			.chain(columns.iter().enumerate().map(|(i, c)| match &c.name {
				Some(n) => format!("{} {n}", letters(i)),
				None => letters(i),
			}))
			.collect::<Vec<_>>(),
	];
	if columns.iter().any(|c| c.formula.is_some()) {
		rows.push(
			std::iter::once("=".to_owned())
				.chain(columns.iter().map(|c| c.formula.clone().unwrap_or_default()))
				.collect(),
		);
	}
	let last = columns
		.iter()
		.flat_map(|c| c.cells.iter().map(|x| x.row))
		.max()
		.unwrap_or(0)
		.min(10_000);
	for row in 1..=last {
		let mut line = vec![row.to_string()];
		for c in columns {
			let cell = c.cells.iter().find(|x| x.row == row);
			line.push(
				cell.and_then(|x| x.value.clone().or_else(|| x.formula.clone()))
					.unwrap_or_default(),
			);
		}
		rows.push(line);
	}
	output::table(&rows)
}

/// TI math text stores program lines separated by CR and `:`.
fn program_lines(value: &str) -> String {
	value.replace("\r:", "\n").replace('\r', "\n")
}

fn render_variables(problem: &Problem, number: usize, text: &mut String) {
	if problem.variables.is_empty() {
		return;
	}
	text.push_str(&format!("\n--- problem {number} variables ---\n"));
	for v in &problem.variables {
		match v.kind {
			VariableKind::Program | VariableKind::Function => {
				let params = v.params.as_deref().unwrap_or("");
				text.push_str(&format!("{}({params}) :=\n", v.name));
				push_block(text, &program_lines(&v.value));
			}
			_ => text.push_str(&format!("{} := {}\n", v.name, v.value)),
		}
	}
}

fn rich(t: &RichText) -> Value {
	json!(t.plain_text())
}

fn content_json(content: &PageContent) -> Value {
	match content {
		PageContent::Notes(t) => json!({ "type": "notes", "text": rich(t) }),
		PageContent::Question(t) => json!({ "type": "question", "text": rich(t) }),
		PageContent::Calculator(h) => json!({
			"type": "calculator",
			"history": h.iter().map(|e| json!({ "input": e.input, "result": e.result })).collect::<Vec<_>>(),
		}),
		PageContent::Python { name, source, dirty } => {
			json!({ "type": "python", "name": name, "source": source, "dirty": dirty })
		}
		PageContent::Program {
			name,
			kind,
			visibility,
			source,
		} => json!({ "type": "program", "name": name, "kind": kind, "visibility": visibility, "source": source }),
		PageContent::Lua {
			title,
			api_level,
			source,
		} => json!({ "type": "lua", "title": title, "api_level": api_level, "source": source }),
		PageContent::Spreadsheet(cols) => json!({
			"type": "spreadsheet",
			"columns": cols.iter().map(|c| json!({
				"name": c.name,
				"formula": c.formula,
				"cells": c.cells.iter().map(|x| json!({ "row": x.row, "formula": x.formula, "value": x.value }))
					.collect::<Vec<_>>(),
			})).collect::<Vec<_>>(),
		}),
		_ => json!({ "type": "none" }),
	}
}

fn variable_kind(k: VariableKind) -> String {
	match k {
		VariableKind::List => "list".into(),
		VariableKind::Matrix => "matrix".into(),
		VariableKind::Number => "number".into(),
		VariableKind::String => "string".into(),
		VariableKind::Function => "function".into(),
		VariableKind::Program => "program".into(),
		VariableKind::Other(n) => format!("other-{n}"),
		_ => "unknown".into(),
	}
}

fn doc_json(label: &str, doc: &Document) -> Value {
	let problems: Vec<Value> = doc
		.problems
		.iter()
		.enumerate()
		.map(|(pi, p)| {
			json!({
				"name": p.name,
				"variables": p.variables.iter().map(|v| json!({
					"name": v.name,
					"kind": variable_kind(v.kind),
					"value": v.value,
					"params": v.params,
				})).collect::<Vec<_>>(),
				"pages": p.pages.iter().enumerate().map(|(gi, g)| json!({
					"number": format!("{}.{}", pi + 1, gi + 1),
					"panes": g.panes.iter().map(|pane| json!({
						"kind": pane.kind.to_string(),
						"content": content_json(&pane.content),
					})).collect::<Vec<_>>(),
				})).collect::<Vec<_>>(),
			})
		})
		.collect();
	json!({
		"source": label,
		"version": doc.version,
		"saved_by": doc.saved_by,
		"read_only": doc.read_only,
		"problems": problems,
		"warnings": doc.warnings,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn column_letters() {
		assert_eq!(letters(0), "A");
		assert_eq!(letters(25), "Z");
		assert_eq!(letters(26), "AA");
		assert_eq!(letters(27), "AB");
		assert_eq!(letters(701), "ZZ");
		assert_eq!(letters(702), "AAA");
	}

	#[test]
	fn program_line_breaks() {
		assert_eq!(program_lines("Prgm\r:Disp 1\r:EndPrgm"), "Prgm\nDisp 1\nEndPrgm");
		assert_eq!(program_lines("a\rb"), "a\nb");
	}
}
