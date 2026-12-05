//! The Wine bridge listener (wine-bridge.md §4.4-4.5): loopback TCP guarded by a token file, an exclusive raw
//! lease per connection, hotplug events for the shim's watcher. The protocol and the lease loop are
//! `nspire_wine::server`'s; this module adds device ownership.

use std::collections::BTreeSet;
use std::io;
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use log::{debug, info, warn};
use nspire_link::Error;
use nspire_wine::proto::status;
use nspire_wine::server::{self, Request, TokenFile, Watchers};

use super::manager::Shared;
use super::peer;
use crate::proto::{DeviceEvent, DeviceState};

pub(crate) struct Bridge {
	token: TokenFile,
	port: u16,
	stop: Arc<AtomicBool>,
	accept: Option<JoinHandle<()>>,
}

impl Bridge {
	/// Listen on 127.0.0.1 and write `port token` to `token_path` (0600).
	pub(crate) fn start(shared: &Arc<Shared>, token_path: &Path) -> io::Result<Bridge> {
		let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
		let port = listener.local_addr()?.port();
		let token = TokenFile::create(token_path, port)?;
		let watchers = Arc::new(Watchers::default());
		let w = Arc::clone(&watchers);
		let mut available = BTreeSet::new();
		let _ = shared.subscribe(Box::new(move |ev: Option<&DeviceEvent>| {
			let Some(ev) = ev else { return false };
			let d = ev.device();
			match ev {
				DeviceEvent::Added(_) | DeviceEvent::Changed(_)
					if matches!(d.state, DeviceState::Ready | DeviceState::Leased) =>
				{
					available.insert(d.port.clone());
				}
				_ => {
					available.remove(&d.port);
				}
			}
			w.set(!available.is_empty());
			true
		}));
		let stop = Arc::new(AtomicBool::new(false));
		let accept = {
			let (stop, shared, secret) = (Arc::clone(&stop), Arc::clone(shared), token.token().to_owned());
			thread::Builder::new().name("wine-accept".into()).spawn(move || {
				let pending = Arc::new(AtomicUsize::new(0));
				let mut backoff = super::Backoff::default();
				for conn in listener.incoming() {
					if stop.load(Ordering::SeqCst) {
						break;
					}
					let s = match conn {
						Ok(s) => {
							backoff.ok();
							s
						}
						Err(e) => {
							backoff.failed("Wine bridge accept", &e);
							continue;
						}
					};
					// Connections that have not authenticated yet cost a thread each: only a few at a time.
					if pending.fetch_add(1, Ordering::SeqCst) >= MAX_PENDING {
						pending.fetch_sub(1, Ordering::SeqCst);
						debug!("wine bridge: {MAX_PENDING} connections are still authenticating; dropping one");
						continue;
					}
					let slot = Pending(Arc::clone(&pending));
					let (shared, watchers, secret) = (Arc::clone(&shared), Arc::clone(&watchers), secret.clone());
					let spawned = thread::Builder::new()
						.name("wine-client".into())
						.spawn(move || client(s, slot, &shared, &watchers, &secret));
					if let Err(e) = spawned {
						warn!("wine bridge: cannot serve a connection: {e}");
					}
				}
			})?
		};
		info!("Wine bridge on 127.0.0.1:{port} (token in {})", token.path().display());
		Ok(Bridge {
			token,
			port,
			stop,
			accept: Some(accept),
		})
	}

	pub(crate) fn stop(&mut self) {
		self.stop.store(true, Ordering::SeqCst);
		let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
		if let Some(t) = self.accept.take() {
			let _ = t.join();
		}
		debug!("Wine bridge stopped; removing {}", self.token.path().display());
	}
}

impl Drop for Bridge {
	fn drop(&mut self) {
		if self.accept.is_some() {
			self.stop();
		}
	}
}

/// Connections still authenticating at once; more are dropped unread.
const MAX_PENDING: usize = 8;

/// One of the [`MAX_PENDING`] places, given back when dropped.
struct Pending(Arc<AtomicUsize>);

impl Drop for Pending {
	fn drop(&mut self) {
		self.0.fetch_sub(1, Ordering::SeqCst);
	}
}

fn client(mut s: TcpStream, slot: Pending, shared: &Arc<Shared>, watchers: &Watchers, token: &str) {
	// Wine programs run as the user; anyone else is refused before a byte is read from them.
	let me = rustix::process::getuid().as_raw();
	match peer::tcp_peer_uid(&s) {
		Ok(uid) if uid == me => {}
		Ok(uid) => return warn!("wine bridge: refused a connection from uid {uid}"),
		Err(e) => return warn!("wine bridge: refused a connection whose owner is unknown: {e}"),
	}
	let req = server::handshake(&mut s, token);
	drop(slot);
	match req {
		Ok(Request::Watch) => watchers.add(s),
		Ok(Request::Lease) => lease(s, shared),
		Err(e) => debug!("wine bridge: refused a connection: {e}"),
	}
}

/// `NSPIRED_WINE_CAPTURE`: the file that gets every transfer of each lease, appended, mode 0600 (it holds the
/// documents that pass).
fn capture_file() -> Option<io::LineWriter<std::fs::File>> {
	use std::os::unix::fs::OpenOptionsExt;
	let path = std::env::var_os("NSPIRED_WINE_CAPTURE")?;
	match std::fs::OpenOptions::new()
		.create(true)
		.append(true)
		.mode(0o600)
		.open(&path)
	{
		Ok(f) => {
			info!(
				"wine bridge: capturing every transfer to {}",
				Path::new(&path).display()
			);
			Some(io::LineWriter::new(f))
		}
		Err(e) => {
			warn!(
				"wine bridge: cannot open the capture file {}: {e}",
				Path::new(&path).display()
			);
			None
		}
	}
}

fn lease(mut s: TcpStream, shared: &Arc<Shared>) {
	let started = Instant::now();
	let Some((port, handle)) = shared.bridge_candidate() else {
		debug!("wine bridge: lease refused, no calculator");
		let _ = server::refuse(&mut s, Request::Lease, status::DEVICE_NOT_CONNECTED);
		return;
	};
	let cancel: Box<dyn Fn() + Send> = match s.try_clone() {
		Ok(c) => Box::new(move || {
			let _ = c.shutdown(Shutdown::Both);
		}),
		Err(_) => return,
	};
	log::trace!(target: "nspire_wine", "t=+{:.6}s USB reset for lease started port={port}", started.elapsed().as_secs_f64());
	let mut lease = match handle.lease(cancel) {
		Ok(l) => l,
		Err(e) => {
			log::trace!(target: "nspire_wine", "t=+{:.6}s USB reset for lease failed port={port}: {e}", started.elapsed().as_secs_f64());
			let code = if matches!(e, Error::Busy(_)) {
				status::DEVICE_BUSY
			} else {
				status::DEVICE_NOT_CONNECTED
			};
			debug!("wine bridge: lease refused: {e}");
			let _ = server::refuse(&mut s, Request::Lease, code);
			return;
		}
	};
	log::trace!(target: "nspire_wine", "t=+{:.6}s USB reset for lease completed port={port}", started.elapsed().as_secs_f64());
	shared.touch(&port);
	if let Some(t) = lease.transport() {
		let iface = t.interface();
		if server::grant(&mut s, &iface).is_ok() {
			let end = match capture_file() {
				Some(f) => server::run_lease(s, &mut server::Capture::new(t, f), &iface),
				None => server::run_lease(s, t, &iface),
			};
			info!("wine bridge lease on {port} ended: {end:?}");
		}
	}
	log::trace!(target: "nspire_wine", "t=+{:.6}s USB reset after lease started port={port}", started.elapsed().as_secs_f64());
	drop(lease);
	log::trace!(target: "nspire_wine", "t=+{:.6}s USB reset after lease completed port={port}", started.elapsed().as_secs_f64());
	shared.touch(&port);
	shared.wake();
}
