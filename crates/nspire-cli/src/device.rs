//! Device commands: devices, info, shot, key, type, os-install, os-update.

use std::fs;
use std::io::{self, BufRead, IsTerminal};
use std::path::Path;

use nspire_link::{Battery, DeviceInfo, Family, Key, keys};
use serde_json::{Value, json};

use crate::Ctx;
use crate::backend;
use crate::cli::OsUpdateArgs;
use crate::error::{CliError, Result, code};
use crate::output::{self, Out, version};

pub fn devices(ctx: &mut Ctx) -> Result<()> {
	let out = ctx.out;
	let found = backend::list()?;
	let mut rows = vec![
		["INDEX", "NAME", "MODEL", "ID", "OS", "PORT", "STATE"]
			.map(str::to_owned)
			.to_vec(),
	];
	let mut list = Vec::new();
	let mut problems = Vec::new();
	for f in &found {
		let d = &f.summary;
		let usable = nspired::state_error(d).is_none();
		let mut state = serde_json::to_value(d.state)
			.ok()
			.and_then(|v| v.as_str().map(str::to_owned))
			.unwrap_or_else(|| "unknown".into());
		let (mut name, mut model, mut id, mut os, mut problem) = (
			d.name.clone(),
			d.model.clone(),
			d.id.clone(),
			d.os_version.clone(),
			d.message.clone(),
		);
		// Without the daemon a calculator says what it is only once opened.
		if usable && d.model.is_none() {
			match backend::peek(f) {
				Ok(i) => {
					(name, model, id, os) = (i.name, Some(i.model), Some(i.id), Some(version(i.os_version)));
					state = "ready".into();
				}
				Err(e) => {
					state = match e.kind {
						"permission_denied" | "busy" => e.kind,
						_ => "failed",
					}
					.into();
					problem = Some(match e.hint {
						Some(h) => format!("{}\n  hint: {h}", e.message),
						None => e.message,
					});
				}
			}
		}
		let dash = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".into());
		rows.push(vec![
			f.index.to_string(),
			name.clone(),
			dash(&model),
			dash(&id),
			dash(&os),
			d.port.clone(),
			state.clone(),
		]);
		if let Some(p) = &problem {
			problems.push(format!("calculator {} ({}): {p}", f.index, d.port));
		}
		list.push(json!({
			"index": f.index,
			"port": d.port,
			"usb_product_id": format!("{:04x}", d.product_id),
			"product": backend::usb_product(d.product_id),
			"state": state,
			"name": name,
			"model": model,
			"id": id,
			"os_version": os,
			"error": problem,
			"mount": d.mount,
		}));
	}
	if out.json {
		return out.json(&Value::Array(list));
	}
	if found.is_empty() {
		out.status("no calculator connected");
		return Ok(());
	}
	out.print(&output::table(&rows))?;
	for p in problems {
		out.warn(p);
	}
	Ok(())
}

pub fn info(ctx: &mut Ctx) -> Result<()> {
	let out = ctx.out;
	let i = ctx.calc()?.info()?;
	if out.json {
		return out.json(&info_json(&i));
	}
	let battery = match (i.battery_percent(), i.battery) {
		(Some(p), _) => format!("{p} %"),
		(None, Battery::Ok) => "ok".to_owned(),
		(None, Battery::Low) => "low".into(),
		(None, Battery::Unknown(0xFF)) => "level not reported".into(),
		(None, Battery::Unknown(b)) => format!("unknown ({b:#04x})"),
	};
	let rows: Vec<Vec<String>> = [
		("Name", i.name.clone()),
		(
			"Model",
			format!(
				"{}{}",
				i.model,
				if i.cas && !i.model.contains("CAS") {
					" (CAS)"
				} else {
					""
				}
			),
		),
		("ID", i.id.clone()),
		(
			"OS",
			format!(
				"{} (boot1 {}, boot2 {})",
				version(i.os_version),
				version(i.boot1_version),
				version(i.boot2_version)
			),
		),
		(
			"Storage",
			format!(
				"{} free of {}",
				output::size(i.free_storage),
				output::size(i.total_storage)
			),
		),
		(
			"RAM",
			format!("{} free of {}", output::size(i.free_ram), output::size(i.total_ram)),
		),
		(
			"Battery",
			format!("{battery}{}", if i.charging { ", charging" } else { "" }),
		),
		(
			"Screen",
			format!("{}x{}, {} bits per pixel", i.lcd_width, i.lcd_height, i.lcd_bpp),
		),
		("OS images", i.os_extension.clone()),
		("Link", family(i.family).to_owned()),
	]
	.into_iter()
	.map(|(k, v)| vec![k.to_owned(), v])
	.collect();
	out.print(&output::table(&rows))
}

fn family(f: Family) -> &'static str {
	match f {
		Family::Classic => "classic",
		Family::CxII => "cx2",
	}
}

fn info_json(i: &DeviceInfo) -> Value {
	json!({
		"name": i.name,
		"id": i.id,
		"model": i.model,
		"cas": i.cas,
		"hardware_type": i.hardware_type,
		"os_version": version(i.os_version),
		"boot1_version": version(i.boot1_version),
		"boot2_version": version(i.boot2_version),
		"free_storage": i.free_storage,
		"total_storage": i.total_storage,
		"free_ram": i.free_ram,
		"total_ram": i.total_ram,
		"battery": match i.battery {
			Battery::Ok => "ok".to_owned(),
			Battery::Low => "low".to_owned(),
			Battery::Unknown(b) => format!("unknown-{b}"),
		},
		"battery_percent": i.battery_percent(),
		"charging": i.charging,
		"lcd_width": i.lcd_width,
		"lcd_height": i.lcd_height,
		"lcd_bpp": i.lcd_bpp,
		"os_extension": i.os_extension,
		"file_extension": i.file_extension,
		"run_level": i.run_level,
		"link": family(i.family),
	})
}

pub fn shot(ctx: &mut Ctx, path: &Path) -> Result<()> {
	let out = ctx.out;
	let to_stdout = path == Path::new("-");
	if to_stdout && io::stdout().is_terminal() {
		return Err(CliError::usage("refusing to write PNG data to a terminal")
			.hint("redirect standard output to a file, or give a file name"));
	}
	let shot = ctx.calc()?.screenshot()?;
	let png = shot
		.to_png()
		.map_err(|e| CliError::failure("protocol", format!("screenshot: {e}")))?;
	if to_stdout {
		return output::write_stdout(&png);
	}
	crate::files::write_atomic(path, &png)?;
	out.status(format!(
		"saved {}x{} screenshot to {}",
		shot.width,
		shot.height,
		path.display()
	));
	if out.json {
		out.json(&json!({ "path": path, "width": shot.width, "height": shot.height, "size": png.len() }))?;
	}
	Ok(())
}

/// `esc`, `Ctrl-Home`, `ctrl home` → the key; unknown names are an error with suggestions.
fn key_by_name(name: &str) -> Result<Key> {
	let wanted: String = name
		.trim()
		.chars()
		.map(|c| if c == '-' || c == ' ' { '_' } else { c })
		.collect();
	keys::by_name(&wanted).ok_or_else(|| {
		let lower = wanted.to_ascii_lowercase();
		let close: Vec<String> = keys::ALL
			.iter()
			.map(|(n, _)| n.to_ascii_lowercase())
			// One-letter names are in every typo: only longer ones count when the input holds them.
			.filter(|n| !lower.is_empty() && (n.contains(&lower) || (n.len() > 1 && lower.contains(n.as_str()))))
			.take(8)
			.collect();
		let e = CliError::usage(format!("unknown key {name:?}"));
		if close.is_empty() {
			e.hint("nspire key --list shows every key name")
		} else {
			e.hint(format!(
				"did you mean {}? (nspire key --list shows every name)",
				close.join(", ")
			))
		}
	})
}

pub fn key(ctx: &mut Ctx, names: &[String], list: bool) -> Result<()> {
	let out = ctx.out;
	if list {
		let all: Vec<String> = keys::ALL.iter().map(|(n, _)| n.to_ascii_lowercase()).collect();
		if out.json {
			return out.json(&json!(all));
		}
		return out.print(&(all.join("\n") + "\n"));
	}
	let keys = names.iter().map(|n| key_by_name(n)).collect::<Result<Vec<_>>>()?;
	press(ctx, &keys)
}

pub fn type_text(ctx: &mut Ctx, text: &str) -> Result<()> {
	let keys = keys::text(text).map_err(|keys::UnsupportedChar(c)| {
		CliError::usage(format!("no key types {c:?}")).hint(
			"type knows ASCII letters, digits, space, newline, tab, π, θ and the punctuation on the keypad; press \
			 other keys with nspire key",
		)
	})?;
	press(ctx, &keys)
}

fn press(ctx: &mut Ctx, keys: &[Key]) -> Result<()> {
	let out = ctx.out;
	let calc = ctx.calc()?;
	for &k in keys {
		calc.send_key(k)?;
	}
	out.status(format!(
		"pressed {} {}",
		keys.len(),
		if keys.len() == 1 { "key" } else { "keys" }
	));
	if out.json {
		out.json(&json!({ "keys": keys.len() }))?;
	}
	Ok(())
}

pub fn os_install(ctx: &mut Ctx, file: &Path, yes: bool, force: bool) -> Result<()> {
	let image = fs::read(file).map_err(|e| CliError::io(file, &e))?;
	let summary = install_image(ctx, file, &image, yes, force, None)?;
	if ctx.out.json {
		ctx.out.json(&summary)?;
	}
	Ok(())
}

/// What `os-install` and `os-update` share: check `image` against the calculator (extension, model, OS header,
/// integrity), refuse an older OS unless `force`, ask for confirmation unless `yes`, send it. With `expected_id`,
/// the connected calculator must be that one. Returns the JSON summary.
fn install_image(
	ctx: &mut Ctx,
	file: &Path,
	image: &[u8],
	yes: bool,
	force: bool,
	expected_id: Option<&str>,
) -> Result<Value> {
	let out = ctx.out;
	if image.is_empty() {
		return Err(CliError::usage(format!("{} is empty", file.display())));
	}
	let calc = ctx.calc()?;
	let info = calc.info()?;
	if let Some(id) = expected_id
		&& info.id != id
	{
		return Err(CliError::new(
			code::NO_DEVICE,
			"device_changed",
			format!(
				"the calculator connected now (ID {}) is not the one checked (ID {id}); nothing was sent",
				info.id
			),
		)
		.hint("connect the calculator that was checked and run the command again (the download is kept)"));
	}
	let name = file.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
	let new = nspire_update::check_image(image, &name, &info).map_err(|e| {
		let wrong = matches!(e, nspire_update::Error::WrongImage(_));
		let e = CliError::from(e);
		if wrong {
			e.hint(format!(
				"this calculator is a {} and accepts only {} images",
				info.model, info.os_extension
			))
		} else {
			e
		}
	})?;
	let (current, new_text) = (version(info.os_version), version(new));
	if new < info.os_version && !force {
		return Err(CliError::new(
			code::FAILURE,
			"downgrade",
			format!("the image ({new_text}) is older than the installed OS ({current})"),
		)
		.hint("calculators normally refuse downgrades; pass --force to send it anyway"));
	} else if new < info.os_version {
		out.warn(format!(
			"the image ({new_text}) is older than the installed OS ({current}); the calculator may refuse it"
		));
	} else if new == info.os_version {
		out.warn(format!("OS {current} is already installed"));
	}
	if !yes {
		confirm(&info, &current, &new_text)?;
	}
	let bar = out.bar(2 * image.len() as u64, "installing OS");
	calc.install_os(image, &mut |p| bar.update(p))?;
	bar.finish();
	out.status(format!(
		"sent OS {new_text} to {}; the calculator installs it and restarts (do not unplug it until it has restarted)",
		info.name
	));
	Ok(json!({ "file": file, "previous_os": current, "new_os": new_text }))
}

/// Ask for `word` on standard input; true only if exactly that word (spaces aside) is typed.
fn ask(prompt: &str, word: &str) -> bool {
	eprint!("{prompt}");
	let mut answer = String::new();
	let read = io::stdin().lock().read_line(&mut answer);
	if answer.is_empty() {
		eprintln!();
	}
	read.is_ok() && answer.trim() == word
}

/// Ask for the word `install` on standard input; anything else, or end of input, cancels.
fn confirm(info: &DeviceInfo, current: &str, new: &str) -> Result<()> {
	eprintln!(
		"About to install OS {new} on {} ({}, ID {}), which runs OS {current}.\nThe calculator restarts when it is \
		 done; do not unplug it meanwhile.",
		info.name, info.model, info.id
	);
	if !ask("Type \"install\" to continue: ", "install") {
		return Err(CliError::new(
			code::CANCELLED,
			"cancelled",
			"cancelled; nothing was sent to the calculator",
		)
		.hint("type install at the prompt, or pass --yes"));
	}
	Ok(())
}

/// TI's feed; builds with the `sim` feature (tests) may point `NSPIRE_UPDATE_FEED` at a stand-in.
fn update_client() -> nspire_update::Client {
	#[cfg(feature = "sim")]
	if let Some(feed) = std::env::var_os("NSPIRE_UPDATE_FEED") {
		return nspire_update::Client::with_feed(&feed.to_string_lossy(), std::time::Duration::from_secs(5));
	}
	nspire_update::Client::new()
}

/// TI's licence must be accepted before its OS is downloaded: remembered, by flag, or typed at a prompt.
fn accept_license(out: Out, license: &nspire_update::License, accepted_by_flag: bool) -> Result<()> {
	let dir = nspire_update::config_dir();
	if dir
		.as_deref()
		.is_some_and(|d| nspire_update::license_accepted(license, d))
	{
		return Ok(());
	}
	if accepted_by_flag {
		out.status(format!("accepted TI's licence: {} ({})", license.name, license.url));
	} else {
		eprintln!(
			"Texas Instruments licenses this OS under the {}.\nFull text: {}\nIn short: {}",
			license.name, license.url, license.summary
		);
		if !ask("Type \"accept\" to accept TI's licence and download the OS: ", "accept") {
			return Err(CliError::new(
				code::CANCELLED,
				"license_not_accepted",
				"TI's licence was not accepted; nothing was downloaded",
			)
			.hint(format!(
				"read it at {}, then type accept or pass --accept-ti-license",
				license.url
			)));
		}
	}
	match dir.map(|d| nspire_update::accept_license(license, &d)) {
		Some(Ok(())) => {}
		Some(Err(e)) => out.warn(format!("the acceptance is not remembered: {e}")),
		None => out.warn("HOME is not set; the acceptance is not remembered"),
	}
	Ok(())
}

pub fn os_update(ctx: &mut Ctx, a: &OsUpdateArgs) -> Result<()> {
	let out = ctx.out;
	if let Some(file) = &a.os_file {
		return os_install(ctx, file, a.yes, a.force);
	}
	let info = ctx.calc()?.info()?;
	// The handheld is not needed while TI's server is asked and the image downloads; afterwards exactly this one
	// is reconnected (by ID, not by the selector, which may fit another calculator by then).
	ctx.close()?;
	ctx.device = Some(info.id.clone());
	let client = update_client();
	let release = client.latest_os(&info)?;
	let (installed, latest) = (version(info.os_version), version(release.version));
	let available = release.version > info.os_version;
	let mut summary = json!({
		"name": info.name,
		"model": info.model,
		"installed": installed,
		"latest": latest,
		"update_available": available,
		"file": release.file_name,
		"url": release.url,
		"size": release.size,
		"info_url": release.product.page,
		"license_url": release.product.license.url,
	});
	if a.check {
		if out.json {
			out.json(&summary)?;
		} else {
			let rows = [
				(
					"Calculator",
					if info.name == info.model {
						info.name.clone()
					} else {
						format!("{} ({})", info.name, info.model)
					},
				),
				("Installed", installed),
				(
					"Newest",
					format!("{latest} ({}, {})", release.file_name, output::size(release.size)),
				),
				(
					"Status",
					if available {
						"update available (nspire os-update installs it)".to_owned()
					} else {
						"up to date".to_owned()
					},
				),
			];
			out.print(&output::table(&rows.map(|(k, v)| vec![k.to_owned(), v])))?;
		}
		return if available {
			Err(CliError::silent(code::UPDATE_AVAILABLE, "update_available"))
		} else {
			Ok(())
		};
	}
	if !available && !a.force {
		out.status(format!(
			"OS {installed} on {} is up to date (TI's newest: {latest})",
			info.name
		));
		summary["install"] = Value::Null;
		return if out.json { out.json(&summary) } else { Ok(()) };
	}
	accept_license(out, release.product.license, a.accept_ti_license)?;
	let dir = nspire_update::cache_dir()
		.ok_or_else(|| CliError::failure("io", "no cache folder: neither XDG_CACHE_HOME nor HOME is set"))?;
	let bar = out.bar(release.size, "downloading OS");
	let path = client.download(&release, &dir, &mut |p| bar.update(p))?;
	bar.finish();
	out.status(format!("downloaded and verified {}", path.display()));
	let image = fs::read(&path).map_err(|e| CliError::io(&path, &e))?;
	summary["install"] = install_image(ctx, &path, &image, a.yes, a.force, Some(&info.id))?;
	if out.json {
		out.json(&summary)?;
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn key_names() {
		assert_eq!(key_by_name("esc").ok(), Some(keys::ESC));
		assert_eq!(key_by_name("Ctrl-Home").ok(), Some(keys::CTRL_HOME));
		assert_eq!(key_by_name("ctrl home").ok(), Some(keys::CTRL_HOME));
		let e = key_by_name("hom").unwrap_err();
		assert_eq!(e.code, code::USAGE);
		assert!(e.hint.unwrap_or_default().contains("home"));
		assert!(key_by_name("").is_err());
	}
}
