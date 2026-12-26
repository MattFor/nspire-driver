//! Find, download and check the newest TI-Nspire handheld OS from Texas Instruments.
//!
//! The source is the update feed TI's own WebUSB app (TI-Nspire CX II Connect) uses: `version`, a JSON object
//! of the newest version per OS extension, and one URL per extension that serves (or redirects to) the newest
//! image. `docs/os-updates.md` in the nspire-driver repository records how it was found, the model table and
//! TI's licence terms.
//!
//! ```no_run
//! use nspire_link::{Calculator, Device, usb};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let dev = usb::list()?.into_iter().next().expect("a calculator");
//! let mut calc = Device::open_usb(&dev, usb::Config::Nnse)?;
//! let info = calc.info()?;
//! let release = nspire_update::latest_os(&info)?;
//! if release.version > info.os_version {
//!     // Show release.product.license first: TI's terms apply to the download.
//!     let dir = nspire_update::cache_dir().expect("a home folder");
//!     let path = nspire_update::download(&release, &dir, &mut |p| eprintln!("{}/{}", p.done, p.total))?;
//!     let image = std::fs::read(&path)?;
//!     nspire_update::check_image(&image, &release.file_name, &info)?;
//!     calc.install_os(&image, &mut |_| {})?;
//! }
//! # Ok(())
//! # }
//! ```

mod image;
#[cfg(feature = "test-server")]
pub mod test_server;

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use nspire_link::{DeviceInfo, Progress, Version, model};

#[cfg(feature = "test-server")]
pub use image::fake;
pub use image::{ImageInfo, image_info, parse_version};

/// TI's update feed (what TI-Nspire CX II Connect fetches).
pub const TI_FEED: &str = "https://education.ti.com/nspire/update/";

const USER_AGENT: &str = concat!("nspire-update/", env!("CARGO_PKG_VERSION"));

/// Everything that can go wrong; messages name the URL, file or model.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// No OS product is known for what the calculator reports.
	#[error("no TI OS is known for this calculator ({0})")]
	UnknownModel(String),
	/// TI's feed has no image for this model any more.
	#[error("Texas Instruments no longer serves an OS for the {model} ({extension} images)")]
	NotServed {
		/// Model names.
		model: String,
		/// OS extension.
		extension: &'static str,
	},
	/// The server could not be reached, or the connection failed or timed out.
	#[error("cannot reach {url}: {message}")]
	Network {
		/// URL of the request.
		url: String,
		/// What failed.
		message: String,
	},
	/// An HTTP status other than success.
	#[error("{url}: HTTP status {status}")]
	Http {
		/// URL of the request.
		url: String,
		/// Status code.
		status: u16,
	},
	/// The feed answered something this crate does not understand.
	#[error("unexpected answer from {url}: {message}")]
	Feed {
		/// URL of the request.
		url: String,
		/// What was wrong.
		message: String,
	},
	/// A downloaded or local image failed verification.
	#[error("{0}")]
	Corrupt(String),
	/// The image is for another model.
	#[error("{0}")]
	WrongImage(String),
	/// A local file operation failed.
	#[error("{path}: {source}")]
	Io {
		/// File or folder.
		path: PathBuf,
		/// The error.
		source: io::Error,
	},
}

/// Result with [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> Error + '_ {
	move |source| Error::Io {
		path: path.to_owned(),
		source,
	}
}

/// A licence TI attaches to its OS downloads.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct License {
	/// Stable key under which an acceptance is remembered.
	pub id: &'static str,
	/// TI's name for the licence.
	pub name: &'static str,
	/// Page that shows the full text.
	pub url: &'static str,
	/// What it says, in short; the full text at [`License::url`] is what applies.
	pub summary: &'static str,
}

const CX_II_CAS_PAGE: &str =
	"https://education.ti.com/en/software/details/en/8CBC7A5F94D447B39E7C8C7F8178DB28/TI-NspireCXIICAS_OS";
const CX_CAS_PAGE: &str =
	"https://education.ti.com/en/software/details/en/0607F21D07B14ACB9EE85E57A9C30EDA/ti-nspirecxcas_os";

/// The licence of the CX II family's OS images (one text for all five CX II models).
pub const CX_II_LICENSE: License = License {
	id: "ti-nspire-cx-ii-os",
	name: "Texas Instruments Education Technology License Agreement, TI-Nspire CX II Handheld Operating Systems",
	url: CX_II_CAS_PAGE,
	summary: "A personal, non-exclusive, non-transferable single-user licence to download and install the OS on a \
	          TI-Nspire CX II, CX II-T, CX II CAS, CX II-T CAS or CX II-C CAS. One copy for backup is \
	          allowed; redistribution, modification, reverse engineering, rent and sale are not. Users under 18 must \
	          review the terms with a parent or guardian. No warranty; Texas law applies.",
};

/// The licence of the TI-Nspire 3.x/4.x handheld software (CX, CX CAS, CM, Clickpad and Touchpad models).
pub const CLASSIC_LICENSE: License = License {
	id: "ti-nspire-3x-4x-handheld",
	name: "TI-Nspire 3.x/4.x Math and Science Learning Software for TI Handheld, Single User License",
	url: CX_CAS_PAGE,
	summary: "A personal, non-exclusive, non-transferable licence to install and use the software on a TI handheld. \
	          One copy for backup is allowed; reverse assembly or compilation, defeat of its protection, sale, rent, \
	          lease and transfer are not. No warranty.",
};

/// One OS product: the image extension and the handhelds that take it.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Product {
	/// OS extension with the dot, lower case: `.tcc2`.
	pub extension: &'static str,
	/// Models that install it (several identify alike on the link: the CX II-T CAS reports "TI-Nspire CX II CAS").
	pub models: &'static [&'static str],
	/// TI's download page for it (version, guidebooks and the licence), where one exists.
	pub page: Option<&'static str>,
	/// Licence TI attaches to the download.
	pub license: &'static License,
}

impl Product {
	/// Model names joined with " / ".
	pub fn model_names(&self) -> String {
		self.models.join(" / ")
	}
}

/// Every TI-Nspire OS product (docs/os-updates.md, "Which image a calculator takes").
pub const PRODUCTS: &[Product] = &[
	Product {
		extension: ".tcc2",
		models: &["TI-Nspire CX II CAS", "TI-Nspire CX II-T CAS", "TI-Nspire CX II-C CAS"],
		page: Some(CX_II_CAS_PAGE),
		license: &CX_II_LICENSE,
	},
	Product {
		extension: ".tco2",
		models: &["TI-Nspire CX II"],
		page: Some("https://education.ti.com/en/software/details/en/2726D6FC251C40648FDEE5AFABED3B95/TI-NspireCXII_OS"),
		license: &CX_II_LICENSE,
	},
	Product {
		extension: ".tct2",
		models: &["TI-Nspire CX II-T"],
		page: None,
		license: &CX_II_LICENSE,
	},
	Product {
		extension: ".tcc",
		models: &["TI-Nspire CX CAS", "TI-Nspire CX CAS-C"],
		page: Some(CX_CAS_PAGE),
		license: &CLASSIC_LICENSE,
	},
	Product {
		extension: ".tco",
		models: &["TI-Nspire CX", "TI-Nspire CX-C"],
		page: Some("https://education.ti.com/en/software/details/en/E7EE7A44207B41069B05C45A8149A7F9/ti-nspirecx_os"),
		license: &CLASSIC_LICENSE,
	},
	Product {
		extension: ".tmc",
		models: &["TI-Nspire CM-C CAS"],
		page: None,
		license: &CLASSIC_LICENSE,
	},
	Product {
		extension: ".tmo",
		models: &["TI-Nspire CM-C"],
		page: None,
		license: &CLASSIC_LICENSE,
	},
	Product {
		extension: ".tnc",
		models: &["TI-Nspire CAS (Clickpad / Touchpad)"],
		page: Some("https://education.ti.com/en/software/details/en/B7BEEE5950D846149F252FDEB7D06BD1/ti-nspirecas_os"),
		license: &CLASSIC_LICENSE,
	},
	Product {
		extension: ".tno",
		models: &["TI-Nspire (Clickpad / Touchpad)"],
		page: Some("https://education.ti.com/en/software/details/en/33AADF01417343C6B4DCA1A8199647F4/ti-nspire_os"),
		license: &CLASSIC_LICENSE,
	},
];

/// The product for an OS extension (`.tcc2`, `tcc2`, any case).
pub fn product_for_extension(ext: &str) -> Option<&'static Product> {
	let ext = ext.trim().trim_start_matches('.');
	PRODUCTS.iter().find(|p| p.extension[1..].eq_ignore_ascii_case(ext))
}

/// The product a calculator takes: by the OS extension it reports itself (device information record `03`), or,
/// when that is empty, by its model in `nspire_link::model`.
pub fn product(device: &DeviceInfo) -> Result<&'static Product> {
	let reported = device.os_extension.trim();
	let ext = if reported.is_empty() {
		model::MODELS
			.iter()
			.find(|m| m.name == device.model)
			.map_or("", |m| m.os_extension)
	} else {
		reported
	};
	product_for_extension(ext).ok_or_else(|| {
		Error::UnknownModel(format!(
			"{} accepting OS images {:?}",
			device.model, device.os_extension
		))
	})
}

/// `6.4.0.74`.
pub fn version_string(v: Version) -> String {
	format!("{}.{}.{}.{}", v.major, v.minor, v.patch, v.build)
}

/// The newest OS TI offers for a product.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct OsRelease {
	/// Product (extension, models, download page, licence).
	pub product: &'static Product,
	/// OS version.
	pub version: Version,
	/// File name TI gives the image (always a plain name).
	pub file_name: String,
	/// Where the image is downloaded from, after redirects.
	pub url: String,
	/// Size in bytes.
	pub size: u64,
}

/// Talks to an update feed: TI's ([`Client::new`]) or a test server ([`Client::with_feed`]).
#[derive(Debug)]
pub struct Client {
	agent: ureq::Agent,
	feed: String,
	/// Scheme, host and port every request must stay on: `https://education.ti.com` for TI.
	origin: String,
}

impl Default for Client {
	fn default() -> Client {
		Client::new()
	}
}

impl Client {
	/// TI's feed with 30-second timeouts (connect, first byte, and every read).
	pub fn new() -> Client {
		Client::with_feed(TI_FEED, Duration::from_secs(30))
	}

	/// Another feed URL (a folder: `version` and the extensions are looked up below it), with `timeout` for the
	/// connection, the response and every read. Requests never leave the feed's origin (scheme, host and port):
	/// a redirect elsewhere is an error, and an `https` feed allows no plain HTTP at all.
	pub fn with_feed(feed: &str, timeout: Duration) -> Client {
		let agent = ureq::Agent::config_builder()
			.user_agent(USER_AGENT)
			.http_status_as_error(false)
			.https_only(feed.starts_with("https://"))
			// Followed by hand in `call`, after the origin check.
			.max_redirects(0)
			.timeout_connect(Some(timeout))
			.timeout_recv_response(Some(timeout))
			.timeout_per_read(Some(timeout))
			.build()
			.new_agent();
		let mut feed = feed.to_owned();
		if !feed.ends_with('/') {
			feed.push('/');
		}
		let origin = origin(&feed).unwrap_or_default();
		Client { agent, feed, origin }
	}

	/// GET (or HEAD) `url`, from byte `from` on, following up to five redirects within the feed's origin (TI
	/// redirects the pre-CX II images to `/-/media/...` and dead ones to `/404`, all on education.ti.com).
	/// Returns the successful answer and the URL that gave it; any other final status is [`Error::Http`],
	/// including TI's soft 404 (a web page with status 200).
	fn call(&self, head: bool, url: &str, from: u64) -> Result<(ureq::http::Response<ureq::Body>, String)> {
		let mut url = url.to_owned();
		for _ in 0..=5 {
			if origin(&url).as_deref() != Some(self.origin.as_str()) || self.origin.is_empty() {
				return Err(Error::Feed {
					message: format!("redirected outside {}", self.origin),
					url,
				});
			}
			let sent = if head {
				self.agent.head(&url).call()
			} else if from > 0 {
				self.agent.get(&url).header("Range", format!("bytes={from}-")).call()
			} else {
				self.agent.get(&url).call()
			};
			let resp = sent.map_err(|e| Error::Network {
				url: url.clone(),
				message: match e {
					ureq::Error::Timeout(_) => "timed out".to_owned(),
					e => e.to_string(),
				},
			})?;
			let status = resp.status();
			if status.is_redirection() {
				let to = resp
					.headers()
					.get("location")
					.and_then(|v| v.to_str().ok())
					.ok_or_else(|| Error::Feed {
						url: url.clone(),
						message: format!("HTTP status {} without a Location", status.as_u16()),
					})?;
				url = if to.starts_with('/') && !to.starts_with("//") {
					format!("{}{to}", self.origin)
				} else {
					to.to_owned()
				};
				continue;
			}
			if !status.is_success() || is_web_page(&resp) {
				let status = if status.is_success() { 404 } else { status.as_u16() };
				return Err(Error::Http { url, status });
			}
			return Ok((resp, url));
		}
		Err(Error::Feed {
			url,
			message: "too many redirects".into(),
		})
	}

	/// Versions in the feed's `version` file, by extension without the dot. A missing or unreadable file is
	/// not fatal (the image's file name carries the version too); a network failure is.
	fn versions(&self) -> Result<Vec<(String, Version)>> {
		let url = format!("{}version", self.feed);
		let parsed = self.call(false, &url, 0).and_then(|(resp, _)| {
			let mut body = resp.into_body();
			let bytes = body
				.with_config()
				.limit(64 * 1024)
				.read_to_vec()
				.map_err(|e| Error::Network {
					url: url.clone(),
					message: e.to_string(),
				})?;
			parse_versions(&bytes).map_err(|message| Error::Feed {
				url: url.clone(),
				message,
			})
		});
		match parsed {
			Err(e @ Error::Network { .. }) => Err(e),
			Err(e) => {
				log::warn!("{e}; using the version in the image's file name");
				Ok(Vec::new())
			}
			ok => ok,
		}
	}

	/// The newest OS for a calculator.
	pub fn latest_os(&self, device: &DeviceInfo) -> Result<OsRelease> {
		self.latest_for(product(device)?)
	}

	/// The newest OS of a product.
	pub fn latest_for(&self, product: &'static Product) -> Result<OsRelease> {
		let ext = &product.extension[1..];
		let versions = self.versions()?;
		let listed = versions.iter().find(|(e, _)| e == ext).map(|(_, v)| *v);
		let url = format!("{}{ext}", self.feed);
		let (resp, url) = match self.call(true, &url, 0) {
			// Missing, unless the version list still names it (then the feed is broken, not the model retired).
			Err(Error::Http { status: 404 | 410, .. }) if listed.is_none() => {
				return Err(Error::NotServed {
					model: product.model_names(),
					extension: product.extension,
				});
			}
			r => r?,
		};
		let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok());
		let size = header("content-length")
			.and_then(|v| v.trim().parse::<u64>().ok())
			.filter(|&n| n > 0)
			.ok_or_else(|| Error::Feed {
				url: url.clone(),
				message: "no file size (Content-Length)".into(),
			})?;
		let served_name = header("content-disposition").and_then(disposition_file_name);
		let named = served_name.as_deref().and_then(version_in_name);
		if let (Some(l), Some(n)) = (listed, named)
			&& l != n
		{
			return Err(Error::Feed {
				message: format!(
					"TI's version list names OS {} but the server sends {} (OS {}); TI is probably updating its \
					 files, try again later",
					version_string(l),
					served_name.as_deref().unwrap_or_default(),
					version_string(n)
				),
				url,
			});
		}
		let version = listed.or(named).ok_or_else(|| Error::Feed {
			url: url.clone(),
			message: format!("no version for {} images", product.extension),
		})?;
		let file_name = served_name
			.filter(|n| n.to_ascii_lowercase().ends_with(product.extension))
			.unwrap_or_else(|| format!("TI-Nspire-{}{}", version_string(version), product.extension));
		Ok(OsRelease {
			product,
			version,
			file_name,
			url,
			size,
		})
	}

	/// Download a release into `cache_dir` and verify it; returns the image's path. An image already there is
	/// reused when it verifies; an interrupted download (`<name>.part`) resumes. The file appears under its
	/// final name only once verified.
	pub fn download(
		&self,
		release: &OsRelease,
		cache_dir: &Path,
		progress: &mut dyn FnMut(Progress),
	) -> Result<PathBuf> {
		fs::create_dir_all(cache_dir).map_err(io_err(cache_dir))?;
		let target = cache_dir.join(&release.file_name);
		let done = Progress {
			done: release.size,
			total: release.size,
		};
		if fs::read(&target).is_ok_and(|data| check_release(&data, release).is_ok()) {
			progress(done);
			return Ok(target);
		}
		let part = cache_dir.join(format!("{}.part", release.file_name));
		let mut retried = false;
		loop {
			let have = fs::metadata(&part).map_or(0, |m| m.len());
			let have = if have > release.size { 0 } else { have };
			if have < release.size {
				self.fetch(release, &part, have, progress)?;
			}
			let data = fs::read(&part).map_err(io_err(&part))?;
			match check_release(&data, release) {
				Ok(()) => {
					fs::rename(&part, &target).map_err(io_err(&target))?;
					// Windows opens no folder as a file.
					if cfg!(unix) {
						File::open(cache_dir)
							.and_then(|d| d.sync_all())
							.map_err(io_err(cache_dir))?;
					}
					progress(done);
					return Ok(target);
				}
				Err(e) => {
					fs::remove_file(&part).map_err(io_err(&part))?;
					// The resumed part may be from an older file on the server: start over once.
					if have == 0 || retried {
						return Err(e);
					}
					retried = true;
					log::warn!("{e}; downloading again from the start");
				}
			}
		}
	}

	/// Append the rest of the image to `part`, which holds `have` bytes.
	fn fetch(&self, release: &OsRelease, part: &Path, have: u64, progress: &mut dyn FnMut(Progress)) -> Result<()> {
		let url = &release.url;
		let (resp, _) = self.call(false, url, have)?;
		let status = resp.status().as_u16();
		let start = match status {
			206 => {
				let from = resp
					.headers()
					.get("content-range")
					.and_then(|v| v.to_str().ok())
					.and_then(|v| v.strip_prefix("bytes "))
					.and_then(|v| v.split('-').next())
					.and_then(|v| v.trim().parse::<u64>().ok());
				if from != Some(have) {
					return Err(Error::Feed {
						url: url.clone(),
						message: format!("asked for bytes from {have}, got {from:?}"),
					});
				}
				have
			}
			200 => 0,
			_ => {
				return Err(Error::Http {
					url: url.clone(),
					status,
				});
			}
		};
		let mut file = OpenOptions::new()
			.create(true)
			.write(true)
			.append(start > 0)
			.truncate(start == 0)
			.open(part)
			.map_err(io_err(part))?;
		let mut reader = resp.into_body().into_reader();
		let mut buf = vec![0u8; 64 * 1024];
		let mut done = start;
		let interrupted = |e: io::Error| Error::Network {
			url: url.clone(),
			message: format!("download interrupted ({e}); run again to resume"),
		};
		loop {
			let n = match reader.read(&mut buf) {
				Ok(0) => break,
				Ok(n) => n,
				Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
				Err(e) => {
					file.sync_all().map_err(io_err(part))?;
					return Err(interrupted(e));
				}
			};
			done += n as u64;
			if done > release.size {
				drop(file);
				fs::remove_file(part).map_err(io_err(part))?;
				return Err(Error::Corrupt(format!(
					"{url} sent more than the announced {} bytes",
					release.size
				)));
			}
			file.write_all(&buf[..n]).map_err(io_err(part))?;
			progress(Progress {
				done,
				total: release.size,
			});
		}
		file.sync_all().map_err(io_err(part))?;
		if done < release.size {
			return Err(interrupted(io::Error::new(
				io::ErrorKind::UnexpectedEof,
				format!("{done} of {} bytes", release.size),
			)));
		}
		Ok(())
	}
}

/// `https://education.ti.com` of `https://education.ti.com/nspire/update/tcc2`, lower case; `None` for URLs
/// with a user part or no host.
fn origin(url: &str) -> Option<String> {
	let (scheme, rest) = url.split_once("://")?;
	let host = rest.split(['/', '?', '#']).next()?;
	(!host.is_empty() && !host.contains(['@', '\\'])).then(|| format!("{scheme}://{host}").to_ascii_lowercase())
}

fn is_web_page(resp: &ureq::http::Response<ureq::Body>) -> bool {
	resp.headers()
		.get("content-type")
		.and_then(|v| v.to_str().ok())
		.is_some_and(|t| t.trim_start().to_ascii_lowercase().starts_with("text/html"))
}

/// `{"tcc2": "6.4.0.74", ...}`, tolerating dots, case, spaces and entries that are not versions.
fn parse_versions(bytes: &[u8]) -> Result<Vec<(String, Version)>, String> {
	let value: serde_json::Value =
		serde_json::from_slice(bytes).map_err(|e| format!("the version list is not JSON ({e})"))?;
	let map = value.as_object().ok_or("the version list is not a JSON object")?;
	Ok(map
		.iter()
		.filter_map(|(k, v)| {
			let ext = k.trim().trim_start_matches('.').to_ascii_lowercase();
			Some((ext, parse_version(v.as_str()?)?))
		})
		.collect())
}

/// The file name of `attachment; filename="TI-NspireCXIICAS-6.4.0.74.tcc2"`, if it is a plain, safe name.
fn disposition_file_name(header: &str) -> Option<String> {
	let value = header
		.split(';')
		.filter_map(|p| p.trim().split_once('='))
		.find(|(k, _)| k.trim().eq_ignore_ascii_case("filename"))?
		.1
		.trim()
		.trim_matches('"');
	let safe = !value.is_empty()
		&& !value.starts_with('.')
		&& value.len() <= 128
		&& value.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b));
	safe.then(|| value.to_owned())
}

/// The version in `TI-NspireCXCAS-4.5.5.79.tcc`: the last `-`-separated part before the extension.
fn version_in_name(name: &str) -> Option<Version> {
	let stem = name.rsplit_once('.')?.0;
	parse_version(stem.rsplit('-').next()?)
}

/// A downloaded image is the release: size, the image's own checks, extension and version.
fn check_release(data: &[u8], release: &OsRelease) -> Result<()> {
	if data.len() as u64 != release.size {
		return Err(Error::Corrupt(format!(
			"{} has {} bytes, {} expected",
			release.file_name,
			data.len(),
			release.size
		)));
	}
	image::verify_content(data)?;
	let info =
		image_info(data).ok_or_else(|| Error::Corrupt(format!("{} is not a TI-Nspire OS image", release.file_name)))?;
	if info.extension != release.product.extension || info.version != release.version {
		return Err(Error::Corrupt(format!(
			"{} is a {} image of OS {}, but the feed announced a {} image of OS {}",
			release.file_name,
			info.extension,
			version_string(info.version),
			release.product.extension,
			version_string(release.version)
		)));
	}
	Ok(())
}

/// Check a local OS image against a calculator before sending it: the file name's extension and the image's own
/// header must name the extension the calculator accepts, and the image must pass its own integrity checks.
/// Returns the version its header names; data without a TI-Nspire OS header is refused.
pub fn check_image(image: &[u8], file_name: &str, device: &DeviceInfo) -> Result<Version> {
	let wanted = device.os_extension.trim().to_ascii_lowercase();
	let wrong = |ext: &str, what: &str| {
		let owners = models_for_extension(ext);
		Error::WrongImage(if owners.is_empty() {
			format!("{file_name} is not a TI-Nspire OS image")
		} else {
			format!("{file_name} {what} an OS image for the {}", owners.join(" / "))
		})
	};
	let named = Path::new(file_name)
		.extension()
		.map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
		.unwrap_or_default();
	if named != wanted {
		return Err(wrong(&named, "is"));
	}
	let info = image_info(image).ok_or_else(|| wrong("", "is"))?;
	if info.extension != wanted {
		return Err(wrong(&info.extension, "contains"));
	}
	image::verify_content(image)?;
	Ok(info.version)
}

/// Model names whose OS images have extension `ext` (with or without the dot, any case).
pub fn models_for_extension(ext: &str) -> Vec<&'static str> {
	product_for_extension(ext).map_or_else(Vec::new, |p| p.models.to_vec())
}

/// `${XDG_CACHE_HOME:-~/.cache}/nspire/os`, where downloads are kept; `%LOCALAPPDATA%\nspire\os` on Windows.
pub fn cache_dir() -> Option<PathBuf> {
	xdg("XDG_CACHE_HOME", ".cache").map(|d| d.join("nspire/os"))
}

/// `${XDG_CONFIG_HOME:-~/.config}/nspire`, where licence acceptances are remembered; `%LOCALAPPDATA%\nspire` on
/// Windows.
pub fn config_dir() -> Option<PathBuf> {
	xdg("XDG_CONFIG_HOME", ".config").map(|d| d.join("nspire"))
}

fn xdg(var: &str, fallback: &str) -> Option<PathBuf> {
	std::env::var_os(var)
		.map(PathBuf::from)
		.filter(|p| p.is_absolute())
		.or_else(|| match cfg!(windows) {
			true => std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
			false => std::env::var_os("HOME").map(|h| PathBuf::from(h).join(fallback)),
		})
}

const ACCEPTED_FILE: &str = "ti-licenses-accepted";

/// Whether the user accepted `license` before (recorded by [`accept_license`] in `config_dir`).
pub fn license_accepted(license: &License, config_dir: &Path) -> bool {
	fs::read_to_string(config_dir.join(ACCEPTED_FILE)).is_ok_and(|t| t.lines().any(|l| l.trim() == license.id))
}

/// Remember that the user accepted `license`; TI's terms cover later OS versions under the same licence.
pub fn accept_license(license: &License, config_dir: &Path) -> Result<()> {
	if license_accepted(license, config_dir) {
		return Ok(());
	}
	fs::create_dir_all(config_dir).map_err(io_err(config_dir))?;
	let path = config_dir.join(ACCEPTED_FILE);
	let mut f = OpenOptions::new()
		.create(true)
		.append(true)
		.open(&path)
		.map_err(io_err(&path))?;
	writeln!(f, "{}", license.id).map_err(io_err(&path))
}

/// [`Client::latest_os`] on TI's feed.
pub fn latest_os(device: &DeviceInfo) -> Result<OsRelease> {
	Client::new().latest_os(device)
}

/// [`Client::download`] from TI.
pub fn download(release: &OsRelease, cache_dir: &Path, progress: &mut dyn FnMut(Progress)) -> Result<PathBuf> {
	Client::new().download(release, cache_dir, progress)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn version_lists() {
		// Recorded 2026-11-18 from https://education.ti.com/nspire/update/version (71 bytes, verbatim).
		let live = b"{\n \"tct2\":  \"6.4.0.74\",\n \"tco2\":  \"6.4.0.74\",\n \"tcc2\":  \"6.4.0.74\" \n }";
		let v = parse_versions(live).unwrap();
		assert_eq!(v.len(), 3);
		assert!(v.iter().all(|(_, v)| version_string(*v) == "6.4.0.74"));
		assert!(v.iter().any(|(e, _)| e == "tct2"));
		let odd = br#"{".TCC2": " 6.5.0.1 ", "tco2": 6, "x": "soon", "tco": "4.55.79"}"#;
		let v = parse_versions(odd).unwrap();
		assert_eq!(
			v.iter()
				.map(|(e, v)| (e.as_str(), version_string(*v)))
				.collect::<Vec<_>>(),
			[("tcc2", "6.5.0.1".to_owned()), ("tco", "4.5.5.79".to_owned())]
		);
		assert!(parse_versions(b"<!doctype html><title>404</title>").is_err());
		assert!(parse_versions(b"[\"6.4.0.74\"]").is_err());
		assert!(parse_versions(b"").is_err());
	}

	#[test]
	fn file_names() {
		// Content-Disposition values TI sent on 2026-11-18.
		let name = disposition_file_name("attachment; filename=\"TI-NspireCXIICAS-6.4.0.74.tcc2\"");
		assert_eq!(name.as_deref(), Some("TI-NspireCXIICAS-6.4.0.74.tcc2"));
		assert_eq!(
			name.as_deref().and_then(version_in_name).map(version_string).as_deref(),
			Some("6.4.0.74")
		);
		for (header, version) in [
			("attachment; filename=\"TI-NspireCXCAS-4.5.5.79.tcc\"", "4.5.5.79"),
			("attachment; filename=\"TI-NspireCM-3.2.0.1219.tmo\"", "3.2.0.1219"),
			("attachment; filename=\"TI-NspireCXII-T-6.4.0.74.tct2\"", "6.4.0.74"),
			("attachment;filename=TI-NspireCX-4.5.5.79.tco", "4.5.5.79"),
			("Attachment; FileName=\"TI-NspireCXII-TCAS-6.4.0.74.tcc2\"", "6.4.0.74"),
		] {
			let n = disposition_file_name(header).unwrap();
			assert_eq!(
				version_in_name(&n).map(version_string).as_deref(),
				Some(version),
				"{header}"
			);
		}
		for unsafe_name in [
			"attachment; filename=\"../../.bashrc\"",
			"attachment; filename=\"a/b.tcc2\"",
			"attachment; filename=\".tcc2\"",
			"attachment; filename=\"\"",
			"attachment",
			"inline; filename=\"x y.tcc2\"",
		] {
			assert_eq!(disposition_file_name(unsafe_name), None, "{unsafe_name}");
		}
		assert_eq!(version_in_name("TI-Nspire.tcc2"), None);
	}

	#[test]
	fn products() {
		for p in PRODUCTS {
			assert_eq!(product_for_extension(p.extension), Some(p));
			assert_eq!(product_for_extension(&p.extension[1..].to_ascii_uppercase()), Some(p));
			assert!(!p.models.is_empty() && p.license.url.starts_with("https://education.ti.com/"));
		}
		assert_eq!(product_for_extension(".zip"), None);
		assert_eq!(product_for_extension(""), None);
		assert_eq!(models_for_extension(".tcc2")[0], "TI-Nspire CX II CAS");
		// Every model nspire-link knows has a product.
		for m in model::MODELS {
			assert!(product_for_extension(m.os_extension).is_some(), "{}", m.name);
		}
	}

	#[test]
	fn licence_acceptance_is_remembered() {
		let dir = tempfile::tempdir().unwrap();
		let cfg = dir.path().join("nspire");
		assert!(!license_accepted(&CX_II_LICENSE, &cfg));
		accept_license(&CX_II_LICENSE, &cfg).unwrap();
		accept_license(&CX_II_LICENSE, &cfg).unwrap();
		assert!(license_accepted(&CX_II_LICENSE, &cfg));
		assert!(!license_accepted(&CLASSIC_LICENSE, &cfg));
		accept_license(&CLASSIC_LICENSE, &cfg).unwrap();
		assert!(license_accepted(&CLASSIC_LICENSE, &cfg));
		let text = fs::read_to_string(cfg.join(ACCEPTED_FILE)).unwrap();
		assert_eq!(text.lines().count(), 2);
	}
}
