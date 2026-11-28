//! Development stand-in for `nspired`'s Wine bridge: serves the shim's leases and hotplug events with
//! `nspire_wine::server` and forwards the raw bulk traffic to the first TI-Nspire on USB (configuration 1,
//! interface 0, reset on every lease). It sends nothing of its own to the handheld.
//!
//! ```text
//! cargo run -p nspire-wine --example bridge-forwarder [token-file]
//! ```
//!
//! The token file defaults to `$XDG_RUNTIME_DIR/nspired/wine-bridge`. `RUST_LOG=debug|trace` shows the
//! lease (trace: every frame).

#[cfg(not(unix))]
fn main() {
	eprintln!("bridge-forwarder runs on Linux");
}

#[cfg(unix)]
fn main() -> std::process::ExitCode {
	forwarder::main()
}

#[cfg(unix)]
mod forwarder {
	use std::net::{TcpListener, TcpStream};
	use std::path::PathBuf;
	use std::process::ExitCode;
	use std::sync::atomic::{AtomicBool, Ordering};
	use std::sync::{Arc, OnceLock};
	use std::thread;
	use std::time::{Duration, Instant};

	use nspire_link::usb::{self, Config, UsbDevice, UsbTransport};
	use nspire_wine::proto::{Endpoint, Interface, status};
	use nspire_wine::server::{self, Request, TokenFile, Watchers};
	use nusb::MaybeFuture;

	struct Stderr;
	static T0: OnceLock<Instant> = OnceLock::new();

	impl log::Log for Stderr {
		fn enabled(&self, m: &log::Metadata) -> bool {
			m.target().starts_with("nspire") || m.target().starts_with("bridge_forwarder")
		}

		fn log(&self, r: &log::Record) {
			if !self.enabled(r.metadata()) {
				return;
			}
			let t = T0.get_or_init(Instant::now).elapsed().as_secs_f64();
			eprintln!("{t:9.3} {} {}", r.level(), r.args());
		}

		fn flush(&self) {}
	}

	struct Bridge {
		token: String,
		watchers: Watchers,
		leased: AtomicBool,
	}

	pub fn main() -> ExitCode {
		let level = match std::env::var("RUST_LOG").as_deref() {
			Ok("trace") => log::LevelFilter::Trace,
			Ok("debug") => log::LevelFilter::Debug,
			_ => log::LevelFilter::Info,
		};
		if log::set_logger(&Stderr).is_ok() {
			log::set_max_level(level);
		}
		let Some(path) = std::env::args_os()
			.nth(1)
			.map(PathBuf::from)
			.or_else(server::default_token_path)
		else {
			eprintln!("no token file given and XDG_RUNTIME_DIR is not set");
			return ExitCode::FAILURE;
		};
		let started = TcpListener::bind("127.0.0.1:0").and_then(|l| {
			let port = l.local_addr()?.port();
			Ok((TokenFile::create(&path, port)?, l, port))
		});
		let (token_file, listener, port) = match started {
			Ok(s) => s,
			Err(e) => {
				eprintln!("cannot start: {e}");
				return ExitCode::FAILURE;
			}
		};
		log::info!("listening on 127.0.0.1:{port}; token file {}", path.display());
		let bridge = Arc::new(Bridge {
			token: token_file.token().to_owned(),
			watchers: Watchers::default(),
			leased: AtomicBool::new(false),
		});
		let b = bridge.clone();
		thread::spawn(move || {
			loop {
				// A lease resets the handheld, which leaves the bus for a moment: no events while leased.
				if !b.leased.load(Ordering::SeqCst) {
					b.watchers.set(usb::list().is_ok_and(|l| !l.is_empty()));
				}
				thread::sleep(Duration::from_secs(1));
			}
		});
		for conn in listener.incoming().flatten() {
			let b = bridge.clone();
			thread::spawn(move || serve(&b, conn));
		}
		drop(token_file);
		ExitCode::SUCCESS
	}

	fn serve(b: &Bridge, mut s: TcpStream) {
		use std::os::unix::fs::MetadataExt;
		let me = std::fs::metadata("/proc/self").map(|m| m.uid()).ok();
		if server::peer_uid(&s).ok() != me {
			log::info!("connection from another user refused");
			return;
		}
		match server::handshake(&mut s, &b.token) {
			Ok(Request::Watch) => {
				log::info!("hotplug watcher connected");
				b.watchers.add(s);
			}
			Ok(Request::Lease) => {
				if b.leased.swap(true, Ordering::SeqCst) {
					log::info!("lease refused: busy");
					let _ = server::refuse(&mut s, Request::Lease, status::DEVICE_BUSY);
					return;
				}
				lease(b, s);
				b.leased.store(false, Ordering::SeqCst);
			}
			Err(e) => log::info!("connection rejected: {e}"),
		}
	}

	fn lease(b: &Bridge, mut s: TcpStream) {
		let opened = usb::list()
			.map_err(|e| e.to_string())
			.and_then(|l| l.into_iter().next().ok_or_else(|| "no handheld".to_owned()))
			.and_then(|dev| {
				let iface = interface(&dev)?;
				log::info!(
					"lease: opening {} on bus {} address {}",
					dev.product,
					dev.bus,
					dev.address
				);
				let t = UsbTransport::open(&dev, Config::Nnse).map_err(|e| e.to_string())?;
				Ok((iface, t))
			});
		let (iface, mut transport) = match opened {
			Ok(o) => o,
			Err(e) => {
				log::info!("lease refused: {e}");
				let _ = server::refuse(&mut s, Request::Lease, status::DEVICE_NOT_CONNECTED);
				return;
			}
		};
		if server::grant(&mut s, &iface).is_err() {
			return;
		}
		log::info!("lease granted: {iface:?}");
		let end = server::run_lease(s, &mut transport, &iface);
		log::info!("lease ended: {end:?}");
		if end == server::LeaseEnd::DeviceLost {
			b.watchers.set(false);
		}
	}

	/// Interface 0 of configuration 1 as the descriptors give it (what Windows WinUSB would report).
	fn interface(dev: &UsbDevice) -> Result<Interface, String> {
		let info = nusb::list_devices()
			.wait()
			.map_err(|e| e.to_string())?
			.find(|d| d.busnum() == dev.bus && d.device_address() == dev.address)
			.ok_or("the handheld left the bus")?;
		let handle = info.open().wait().map_err(|e| e.to_string())?;
		let config = handle
			.configurations()
			.find(|c| c.configuration_value() == 1)
			.ok_or("no configuration 1")?;
		let alt = config
			.interface_alt_settings()
			.find(|i| i.interface_number() == 0 && i.alternate_setting() == 0)
			.ok_or("no interface 0")?;
		Ok(Interface {
			class: alt.class(),
			subclass: alt.subclass(),
			protocol: alt.protocol(),
			endpoints: alt
				.endpoints()
				.map(|e| Endpoint {
					address: e.address(),
					attributes: e.attributes(),
					max_packet_size: e.max_packet_size_raw(),
				})
				.collect(),
		})
	}
}
