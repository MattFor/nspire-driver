//! `latest_os`, `download` and `check_image` against a local stand-in for TI's feed (recorded answers, fake
//! images in TI's layouts, no TI binaries), the model mapping for every simulated model, and opt-in live tests
//! against TI (`NSPIRE_UPDATE_LIVE=1 cargo test -p nspire-update -- --ignored --nocapture`).

use std::fs;
use std::time::{Duration, Instant};

use nspire_link::{Calculator, Device, DeviceInfo, Version};
use nspire_sim::{Model, SimCalculator};
use nspire_update::test_server::{Route, Server};
use nspire_update::{Client, Error, OsRelease, PRODUCTS, fake, product, product_for_extension, version_string};

fn v(a: u8, b: u8, c: u8, d: u16) -> Version {
	Version {
		major: a,
		minor: b,
		patch: c,
		build: d,
	}
}

fn info(model: Model) -> DeviceInfo {
	Device::connect(SimCalculator::new(model.profile()))
		.and_then(|mut d| d.info())
		.expect("simulated device information")
}

/// Recorded 2026-11-18: https://education.ti.com/nspire/update/version.
const VERSION_JSON: &[u8] = b"{\n \"tct2\":  \"6.4.0.74\",\n \"tco2\":  \"6.4.0.74\",\n \"tcc2\":  \"6.4.0.74\" \n }";

/// The feed as TI served it on 2026-11-18 (images replaced by fakes of the same layout, sizes scaled down).
fn ti_like() -> (Server, Client) {
	let s = Server::start().expect("test server");
	s.route("/version", Route::file(VERSION_JSON.to_vec(), Some("version.json")));
	let cx2 = |ext: &str, name: &str| Route::file(fake::cx2(ext, v(6, 4, 0, 74), 20_000), Some(name));
	s.route("/tcc2", cx2(".tcc2", "TI-NspireCXIICAS-6.4.0.74.tcc2"));
	s.route("/tco2", cx2(".tco2", "TI-NspireCXII-6.4.0.74.tco2"));
	s.route("/tct2", cx2(".tct2", "TI-NspireCXII-T-6.4.0.74.tct2"));
	// Pre-CX II extensions redirect to the download centre; the Clickpad ones end at the soft 404.
	for (ext, name, version) in [
		("tcc", "TI-NspireCXCAS-4.5.5.79.tcc", v(4, 5, 5, 79)),
		("tco", "TI-NspireCX-4.5.5.79.tco", v(4, 5, 5, 79)),
		("tmc", "TI-NspireCMCAS-3.2.0.1219.tmc", v(3, 2, 0, 1219)),
		("tmo", "TI-NspireCM-3.2.0.1219.tmo", v(3, 2, 0, 1219)),
	] {
		s.route(&format!("/{ext}"), Route::Redirect(format!("/-/media/{ext}.ashx")));
		s.route(
			&format!("/-/media/{ext}.ashx"),
			Route::file(fake::classic(&format!(".{ext}"), version, 9_000), Some(name)),
		);
	}
	for ext in ["tnc", "tno"] {
		s.route(&format!("/{ext}"), Route::Redirect("/en/404".into()));
	}
	s.route("/en/404", Route::soft_404());
	let c = Client::with_feed(&s.url(), Duration::from_secs(5));
	(s, c)
}

#[test]
fn every_simulated_model_maps_to_its_os() {
	let expected = [
		(Model::NspireClickpad, ".tno"),
		(Model::NspireCasClickpad, ".tnc"),
		(Model::NspireTouchpad, ".tno"),
		(Model::NspireCasTouchpad, ".tnc"),
		(Model::NspireCx, ".tco"),
		(Model::NspireCxCas, ".tcc"),
		(Model::NspireCxC, ".tco"),
		(Model::NspireCxCasC, ".tcc"),
		(Model::NspireCmC, ".tmo"),
		(Model::NspireCmCasC, ".tmc"),
		(Model::NspireCx2, ".tco2"),
		(Model::NspireCx2Cas, ".tcc2"),
		(Model::NspireCx2T, ".tct2"),
		(Model::NspireCx2TCas, ".tcc2"),
		(Model::NspireCx2CCas, ".tcc2"),
	];
	assert_eq!(expected.len(), Model::ALL.len());
	for (model, ext) in expected {
		let mut i = info(model);
		assert_eq!(
			product(&i).unwrap().extension,
			ext,
			"{model:?} by its reported extension"
		);
		// Without the reported extension, the model name decides.
		i.os_extension.clear();
		assert_eq!(product(&i).unwrap().extension, ext, "{model:?} by model {}", i.model);
	}
	// The CX II-T CAS reports itself as a CX II CAS; both take .tcc2.
	let tcas = info(Model::NspireCx2TCas);
	assert_eq!(tcas.name, "TI-Nspire CX II CAS");
	assert!(product(&tcas).unwrap().models.contains(&"TI-Nspire CX II-T CAS"));
	let mut unknown = tcas.clone();
	unknown.os_extension = ".tx9".into();
	assert!(matches!(product(&unknown), Err(Error::UnknownModel(m)) if m.contains(".tx9")));
}

#[test]
fn newest_os_for_every_product() {
	let (s, c) = ti_like();
	for (ext, version, name) in [
		(".tcc2", "6.4.0.74", "TI-NspireCXIICAS-6.4.0.74.tcc2"),
		(".tco2", "6.4.0.74", "TI-NspireCXII-6.4.0.74.tco2"),
		(".tct2", "6.4.0.74", "TI-NspireCXII-T-6.4.0.74.tct2"),
		(".tcc", "4.5.5.79", "TI-NspireCXCAS-4.5.5.79.tcc"),
		(".tco", "4.5.5.79", "TI-NspireCX-4.5.5.79.tco"),
		(".tmc", "3.2.0.1219", "TI-NspireCMCAS-3.2.0.1219.tmc"),
		(".tmo", "3.2.0.1219", "TI-NspireCM-3.2.0.1219.tmo"),
	] {
		let r = c.latest_for(product_for_extension(ext).unwrap()).unwrap();
		assert_eq!(version_string(r.version), version, "{ext}");
		assert_eq!(r.file_name, name);
		assert_eq!(r.product.extension, ext);
		assert!(r.size > 9_000, "{ext}: {}", r.size);
		if ext.ends_with('2') {
			assert_eq!(r.url, format!("{}{}", s.url(), &ext[1..]));
		} else {
			assert!(r.url.ends_with(&format!("/-/media/{}.ashx", &ext[1..])), "{}", r.url);
		}
	}
	for ext in [".tnc", ".tno"] {
		let e = c.latest_for(product_for_extension(ext).unwrap()).unwrap_err();
		assert!(
			matches!(e, Error::NotServed { extension, .. } if extension == ext),
			"{e}"
		);
	}
	let r = c.latest_os(&info(Model::NspireCx2TCas)).unwrap();
	assert_eq!(r.file_name, "TI-NspireCXIICAS-6.4.0.74.tcc2");
	assert!(
		s.requests()
			.iter()
			.all(|r| r.starts_with("GET /version") || r.starts_with("HEAD "))
	);
}

#[test]
fn feed_variations() {
	let tcc2 = product_for_extension(".tcc2").unwrap();
	// No version list (or TI's soft 404 for it): the file name has the version.
	let s = Server::start().unwrap();
	let c = Client::with_feed(&s.url(), Duration::from_secs(5));
	s.route("/version", Route::soft_404());
	s.route(
		"/tcc2",
		Route::file(
			fake::cx2(".tcc2", v(6, 5, 0, 1), 100),
			Some("TI-NspireCXIICAS-6.5.0.1.tcc2"),
		),
	);
	assert_eq!(version_string(c.latest_for(tcc2).unwrap().version), "6.5.0.1");
	s.route("/version", Route::Status(500));
	assert_eq!(version_string(c.latest_for(tcc2).unwrap().version), "6.5.0.1");
	// The list wins over the file name; a file name without a version is replaced by one with it.
	s.route("/version", Route::file(br#"{"tcc2":"6.6.0.2"}"#.to_vec(), None));
	s.route("/tcc2", Route::file(vec![0; 10], Some("TI-Nspire.tcc2")));
	let r = c.latest_for(tcc2).unwrap();
	assert_eq!(
		(version_string(r.version).as_str(), r.file_name.as_str()),
		("6.6.0.2", "TI-Nspire.tcc2")
	);
	s.route("/tcc2", Route::file(vec![0; 10], Some("../../evil.tcc2")));
	assert_eq!(c.latest_for(tcc2).unwrap().file_name, "TI-Nspire-6.6.0.2.tcc2");
	s.route("/tcc2", Route::file(vec![0; 10], Some("TI-NspireCXII-6.6.0.2.tco2")));
	assert_eq!(c.latest_for(tcc2).unwrap().file_name, "TI-Nspire-6.6.0.2.tcc2");
	// Neither: an error naming the feed.
	s.route("/version", Route::Status(404));
	s.route("/tcc2", Route::file(vec![0; 10], None));
	assert!(matches!(c.latest_for(tcc2), Err(Error::Feed { message, .. }) if message.contains("no version")));
	// Server errors and missing files.
	s.route("/tcc2", Route::Status(503));
	assert!(matches!(c.latest_for(tcc2), Err(Error::Http { status: 503, .. })));
	s.route("/tcc2", Route::Status(404));
	assert!(matches!(c.latest_for(tcc2), Err(Error::NotServed { .. })));
	// A web page for an image the version list names is a missing file, not a retired model.
	s.route("/version", Route::file(br#"{"tcc2":"6.6.0.2"}"#.to_vec(), None));
	s.route("/tcc2", Route::soft_404());
	assert!(matches!(c.latest_for(tcc2), Err(Error::Http { status: 404, .. })));
	// The version list and the served file name disagree (TI mid-update): stop before any download.
	s.route("/tcc2", Route::file(vec![0; 10], Some("TI-NspireCXIICAS-6.5.0.1.tcc2")));
	let e = c.latest_for(tcc2).unwrap_err();
	assert!(
		matches!(&e, Error::Feed { message, .. } if message.contains("6.6.0.2") && message.contains("TI-NspireCXIICAS-6.5.0.1.tcc2")),
		"{e}"
	);
	assert!(s.requests().iter().all(|r| !r.starts_with("GET /tcc2")));
	// Nothing listening.
	let gone = Client::with_feed("http://127.0.0.1:9/", Duration::from_secs(2));
	assert!(matches!(gone.latest_for(tcc2), Err(Error::Network { .. })));
}

#[test]
fn a_stalled_server_times_out() {
	let s = Server::start().unwrap();
	s.route("/version", Route::Stall);
	let c = Client::with_feed(&s.url(), Duration::from_millis(300));
	let t = Instant::now();
	let e = c.latest_for(product_for_extension(".tco2").unwrap()).unwrap_err();
	assert!(
		matches!(&e, Error::Network { message, .. } if message.contains("timed out")),
		"{e}"
	);
	assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

fn served(s: &Server, image: Vec<u8>) -> OsRelease {
	s.route("/version", Route::file(br#"{"tcc2":"6.4.0.74"}"#.to_vec(), None));
	s.route("/tcc2", Route::file(image, Some("TI-NspireCXIICAS-6.4.0.74.tcc2")));
	Client::with_feed(&s.url(), Duration::from_secs(5))
		.latest_for(product_for_extension(".tcc2").expect("product"))
		.expect("release")
}

fn gets(s: &Server) -> Vec<String> {
	s.requests()
		.into_iter()
		.filter(|r| r.starts_with("GET /tcc2"))
		.collect()
}

#[test]
fn download_verify_reuse_and_resume() {
	let image = fake::cx2(".tcc2", v(6, 4, 0, 74), 300_000);
	let s = Server::start().unwrap();
	let c = Client::with_feed(&s.url(), Duration::from_secs(5));
	let r = served(&s, image.clone());
	let dir = tempfile::tempdir().unwrap();
	let mut last = None;
	let path = c.download(&r, dir.path(), &mut |p| last = Some(p)).unwrap();
	assert_eq!(path, dir.path().join("TI-NspireCXIICAS-6.4.0.74.tcc2"));
	assert_eq!(fs::read(&path).unwrap(), image);
	assert_eq!(
		last.map(|p| (p.done, p.total)),
		Some((image.len() as u64, image.len() as u64))
	);
	assert!(!dir.path().join("TI-NspireCXIICAS-6.4.0.74.tcc2.part").exists());
	// A verified copy is reused without a request.
	c.download(&r, dir.path(), &mut |_| {}).unwrap();
	assert_eq!(gets(&s).len(), 1);

	// Interrupted after 100 000 bytes: the part stays, the next run asks for the rest.
	let dir = tempfile::tempdir().unwrap();
	s.route(
		"/tcc2",
		Route::File {
			body: image.clone(),
			name: None,
			content_type: "application/octet-stream",
			drop_after: Some(100_000),
		},
	);
	let e = c.download(&r, dir.path(), &mut |_| {}).unwrap_err();
	assert!(
		matches!(&e, Error::Network { message, .. } if message.contains("resume")),
		"{e}"
	);
	let part = dir.path().join("TI-NspireCXIICAS-6.4.0.74.tcc2.part");
	assert_eq!(fs::metadata(&part).unwrap().len(), 100_000);
	assert!(!dir.path().join("TI-NspireCXIICAS-6.4.0.74.tcc2").exists());
	let path = c.download(&r, dir.path(), &mut |_| {}).unwrap();
	assert_eq!(fs::read(path).unwrap(), image);
	assert_eq!(gets(&s).last().map(String::as_str), Some("GET /tcc2 bytes=100000-"));
}

#[test]
fn a_resume_onto_another_file_starts_over() {
	let image = fake::cx2(".tcc2", v(6, 4, 0, 74), 50_000);
	let s = Server::start().unwrap();
	let c = Client::with_feed(&s.url(), Duration::from_secs(5));
	let r = served(&s, image.clone());
	let dir = tempfile::tempdir().unwrap();
	// A part left from a different file of the same name.
	let part = dir.path().join("TI-NspireCXIICAS-6.4.0.74.tcc2.part");
	fs::write(&part, vec![0xAA; 30_000]).unwrap();
	let path = c.download(&r, dir.path(), &mut |_| {}).unwrap();
	assert_eq!(fs::read(path).unwrap(), image);
	assert_eq!(gets(&s), ["GET /tcc2 bytes=30000-", "GET /tcc2"]);
	assert!(!part.exists());
	// A part longer than the file is dropped; a server that ignores Range sends everything again.
	let dir = tempfile::tempdir().unwrap();
	let part = dir.path().join("TI-NspireCXIICAS-6.4.0.74.tcc2.part");
	fs::write(&part, vec![0; image.len() + 5]).unwrap();
	c.download(&r, dir.path(), &mut |_| {}).unwrap();
	assert_eq!(gets(&s).last().map(String::as_str), Some("GET /tcc2"));
}

#[test]
fn corrupt_wrong_and_missing_downloads_are_refused() {
	let image = fake::cx2(".tcc2", v(6, 4, 0, 74), 50_000);
	let s = Server::start().unwrap();
	let c = Client::with_feed(&s.url(), Duration::from_secs(5));
	let r = served(&s, image.clone());
	let final_name = |d: &tempfile::TempDir| d.path().join("TI-NspireCXIICAS-6.4.0.74.tcc2");
	let nothing_left = |d: &tempfile::TempDir| fs::read_dir(d.path()).unwrap().count() == 0;

	// One flipped byte: the image's CRC catches it, nothing is kept.
	let mut bad = image.clone();
	bad[40_000] ^= 0x10;
	s.route("/tcc2", Route::file(bad, None));
	let dir = tempfile::tempdir().unwrap();
	let e = c.download(&r, dir.path(), &mut |_| {}).unwrap_err();
	assert!(matches!(&e, Error::Corrupt(m) if m.contains("CRC")), "{e}");
	assert!(nothing_left(&dir));

	// Longer than announced.
	let mut long = image.clone();
	long.extend([0; 10]);
	s.route("/tcc2", Route::file(long, None));
	let e = c.download(&r, dir.path(), &mut |_| {}).unwrap_err();
	assert!(matches!(&e, Error::Corrupt(m) if m.contains("more than")), "{e}");
	assert!(nothing_left(&dir));

	// Shorter than announced: an interrupted download, kept for resuming.
	s.route("/tcc2", Route::file(image[..image.len() - 10].to_vec(), None));
	assert!(matches!(
		c.download(&r, dir.path(), &mut |_| {}),
		Err(Error::Network { .. })
	));
	assert!(!final_name(&dir).exists());

	// Another OS version or model than the feed announced.
	for other in [
		fake::cx2(".tcc2", v(6, 3, 0, 119), 50_000),
		fake::cx2(".tco2", v(6, 4, 0, 74), 50_000),
	] {
		let dir = tempfile::tempdir().unwrap();
		let r = OsRelease {
			size: other.len() as u64,
			..r.clone()
		};
		s.route("/tcc2", Route::file(other, None));
		let e = c.download(&r, dir.path(), &mut |_| {}).unwrap_err();
		assert!(matches!(&e, Error::Corrupt(m) if m.contains("announced")), "{e}");
		assert!(nothing_left(&dir));
	}

	// Not an image at all, TI's soft 404, a missing file, a stall.
	let dir = tempfile::tempdir().unwrap();
	s.route("/tcc2", Route::file(vec![b'x'; image.len()], None));
	assert!(matches!(c.download(&r, dir.path(), &mut |_| {}), Err(Error::Corrupt(m)) if m.contains("not a TI-Nspire")));
	s.route("/tcc2", Route::soft_404());
	assert!(matches!(
		c.download(&r, dir.path(), &mut |_| {}),
		Err(Error::Http { status: 404, .. })
	));
	s.route("/tcc2", Route::Status(404));
	assert!(matches!(
		c.download(&r, dir.path(), &mut |_| {}),
		Err(Error::Http { status: 404, .. })
	));
	s.route("/tcc2", Route::Stall);
	let quick = Client::with_feed(&s.url(), Duration::from_millis(300));
	assert!(
		matches!(quick.download(&r, dir.path(), &mut |_| {}), Err(Error::Network { message, .. }) if message.contains("timed out"))
	);
	assert!(!final_name(&dir).exists());
}

#[test]
fn check_image_against_a_device() {
	let tcas = info(Model::NspireCx2TCas);
	let good = fake::cx2(".tcc2", v(6, 5, 0, 1), 1000);
	assert_eq!(
		nspire_update::check_image(&good, "x.TCC2", &tcas).unwrap(),
		v(6, 5, 0, 1)
	);
	let classic = fake::classic(".tco", v(4, 5, 5, 79), 1000);
	assert_eq!(
		nspire_update::check_image(&classic, "x.tco", &info(Model::NspireCx)).unwrap(),
		v(4, 5, 5, 79)
	);
	// The simulator's images (in test builds).
	let sim = nspire_sim::os_image(".tcc2", v(9, 1, 0, 1), 100);
	assert_eq!(
		nspire_update::check_image(&sim, "a.tcc2", &tcas).unwrap(),
		v(9, 1, 0, 1)
	);
	let wrong = |image: &[u8], name: &str| match nspire_update::check_image(image, name, &tcas) {
		Err(Error::WrongImage(m)) => m,
		other => panic!("{other:?}"),
	};
	assert!(wrong(&good, "x.tco").contains("is an OS image for the TI-Nspire CX / TI-Nspire CX-C"));
	assert!(wrong(&good, "x.zip").contains("is not a TI-Nspire OS image"));
	assert!(wrong(&good, "noext").contains("is not a TI-Nspire OS image"));
	// No OS header: a saved soft 404 page, anything else, a header without a version.
	for junk in [
		&b"<!doctype html><title>404  - No Page Found</title>"[..],
		b"opaque",
		b"",
		b"TI-Nspire.tcc2\0",
		b"PK\x03\x04",
	] {
		assert!(wrong(junk, "TI-NspireCXIICAS-6.5.0.1.tcc2").contains("is not a TI-Nspire OS image"));
	}
	// Renamed: the header tells.
	let cx2 = fake::cx2(".tco2", v(6, 4, 0, 74), 1000);
	assert!(wrong(&cx2, "renamed.tcc2").contains("contains an OS image for the TI-Nspire CX II"));
	let mut bad = good.clone();
	bad[500] ^= 1;
	assert!(matches!(
		nspire_update::check_image(&bad, "x.tcc2", &tcas),
		Err(Error::Corrupt(_))
	));
	// Cut short: inside the end record, inside the central directory, right after the last entry.
	let cd_size = u32::from_le_bytes(good[good.len() - 10..good.len() - 6].try_into().unwrap()) as usize;
	for cut in [20, 22 + 10, 22 + cd_size] {
		let r = nspire_update::check_image(&good[..good.len() - cut], "x.tcc2", &tcas);
		assert!(matches!(r, Err(Error::Corrupt(_))), "cut by {cut}: {r:?}");
	}
}

#[test]
fn requests_stay_on_the_feed_origin() {
	let image = fake::cx2(".tcc2", v(6, 5, 0, 1), 3000);
	let feed = Server::start().unwrap();
	let other = Server::start().unwrap();
	other.route(
		"/evil.tcc2",
		Route::file(image.clone(), Some("TI-NspireCXIICAS-6.5.0.1.tcc2")),
	);
	feed.route("/version", Route::file(br#"{"tcc2": "6.5.0.1"}"#.to_vec(), None));
	let c = Client::with_feed(&feed.url(), Duration::from_secs(5));
	let tcc2 = product_for_extension(".tcc2").unwrap();
	// Another port, another host name for the same machine, a user part: refused before any request goes there.
	let port = other.url().trim_end_matches('/').rsplit(':').next().unwrap().to_owned();
	for to in [
		format!("{}evil.tcc2", other.url()),
		format!("http://localhost:{port}/evil.tcc2"),
		format!("{}@127.0.0.1:{port}/evil.tcc2", feed.url().trim_end_matches('/')),
	] {
		feed.route("/tcc2", Route::Redirect(to.clone()));
		let e = c.latest_for(tcc2).unwrap_err();
		assert!(
			matches!(&e, Error::Feed { message, .. } if message.contains("outside")),
			"{to}: {e}"
		);
	}
	assert!(other.requests().is_empty(), "{:?}", other.requests());
	// Redirects within the origin, relative or absolute, are followed (as TI's pre-CX II paths are).
	feed.route("/tcc2", Route::Redirect("/-/media/a.ashx".into()));
	feed.route(
		"/-/media/a.ashx",
		Route::Redirect(format!("{}-/media/b.ashx", feed.url())),
	);
	feed.route(
		"/-/media/b.ashx",
		Route::file(image.clone(), Some("TI-NspireCXIICAS-6.5.0.1.tcc2")),
	);
	let r = c.latest_for(tcc2).unwrap();
	assert_eq!(r.url, format!("{}-/media/b.ashx", feed.url()));
	let dir = tempfile::tempdir().unwrap();
	assert_eq!(
		fs::read(c.download(&r, dir.path(), &mut |_| {}).unwrap()).unwrap(),
		image
	);
	// A download URL that redirects away later is refused too, and a redirect loop ends.
	feed.route("/-/media/b.ashx", Route::Redirect(format!("{}evil.tcc2", other.url())));
	let dir = tempfile::tempdir().unwrap();
	assert!(matches!(
		c.download(&r, dir.path(), &mut |_| {}),
		Err(Error::Feed { .. })
	));
	feed.route("/tcc2", Route::Redirect("/tcc2".into()));
	assert!(matches!(c.latest_for(tcc2), Err(Error::Feed { message, .. }) if message.contains("too many")));
	assert!(other.requests().is_empty());
}

fn live() -> bool {
	std::env::var_os("NSPIRE_UPDATE_LIVE").is_some()
}

/// What TI serves right now, for every product (prints a table).
#[test]
#[ignore = "network: set NSPIRE_UPDATE_LIVE=1 and pass --ignored"]
fn live_newest_os_per_product() {
	if !live() {
		return;
	}
	let c = Client::new();
	for p in PRODUCTS {
		match c.latest_for(p) {
			Ok(r) => println!(
				"{:6} {:12} {:9} {:36} {}",
				p.extension,
				version_string(r.version),
				r.size,
				r.file_name,
				r.url
			),
			Err(e) => println!("{:6} {e}", p.extension),
		}
		if p.extension.ends_with('2') || [".tcc", ".tco"].contains(&p.extension) {
			assert!(c.latest_for(p).is_ok(), "{}", p.extension);
		}
	}
}

/// The first kilobyte of each served image parses as the version the feed announced.
#[test]
#[ignore = "network: set NSPIRE_UPDATE_LIVE=1 and pass --ignored"]
fn live_headers_match_the_feed() {
	if !live() {
		return;
	}
	let c = Client::new();
	let agent = ureq::Agent::new_with_defaults();
	for p in PRODUCTS {
		let Ok(r) = c.latest_for(p) else { continue };
		let mut resp = agent.get(&r.url).header("Range", "bytes=0-4095").call().unwrap();
		let head = resp.body_mut().read_to_vec().unwrap();
		let info = nspire_update::image_info(&head).unwrap_or_else(|| panic!("{}: no header", r.file_name));
		assert_eq!(
			(info.extension.as_str(), info.version),
			(p.extension, r.version),
			"{}",
			r.file_name
		);
	}
}

/// Download TI's newest CX II CAS and CX CAS images (about 28 MB) and verify them as `os-update` does.
#[test]
#[ignore = "network, 28 MB: set NSPIRE_UPDATE_LIVE=1 and pass --ignored"]
fn live_download_verifies() {
	if !live() {
		return;
	}
	let c = Client::new();
	let dir = tempfile::tempdir().unwrap();
	for ext in [".tcc2", ".tcc"] {
		let r = c.latest_for(product_for_extension(ext).unwrap()).unwrap();
		let path = c.download(&r, dir.path(), &mut |_| {}).unwrap();
		let image = fs::read(&path).unwrap();
		let tcas = info(Model::NspireCx2TCas);
		if ext == ".tcc2" {
			assert_eq!(
				nspire_update::check_image(&image, &r.file_name, &tcas).unwrap(),
				r.version
			);
		} else {
			let cx_cas = info(Model::NspireCxCas);
			assert_eq!(
				nspire_update::check_image(&image, &r.file_name, &cx_cas).unwrap(),
				r.version
			);
		}
		println!("{} {} bytes verified", path.display(), image.len());
	}
}
