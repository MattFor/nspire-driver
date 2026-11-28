//! A scripted HTTP/1.1 server on 127.0.0.1 standing in for TI's feed in tests (feature `test-server`): files
//! with Range support, status codes, redirects, TI's soft 404, dropped and stalled connections.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

/// What one path answers.
#[derive(Clone, Debug)]
pub enum Route {
	/// A file: `Content-Length`, `Accept-Ranges`, 206 for `Range: bytes=N-`, an optional
	/// `Content-Disposition` file name. `drop_after` closes the connection after that many body bytes, once.
	File {
		/// Contents.
		body: Vec<u8>,
		/// `Content-Disposition: attachment; filename="..."`.
		name: Option<String>,
		/// `Content-Type`.
		content_type: &'static str,
		/// Cut the next transfer after this many body bytes.
		drop_after: Option<usize>,
	},
	/// An empty answer with this status.
	Status(u16),
	/// `302 Found` to this path or URL.
	Redirect(String),
	/// Accept the connection and never answer.
	Stall,
}

impl Route {
	/// A file of type `application/octet-stream`.
	pub fn file(body: Vec<u8>, name: Option<&str>) -> Route {
		Route::File {
			body,
			name: name.map(str::to_owned),
			content_type: "application/octet-stream",
			drop_after: None,
		}
	}

	/// TI's answer for a path it does not have: an HTML page with status 200.
	pub fn soft_404() -> Route {
		Route::File {
			body: b"<!doctype html><title>404  - No Page Found</title>".to_vec(),
			name: None,
			content_type: "text/html; charset=utf-8",
			drop_after: None,
		}
	}
}

type Routes = Arc<Mutex<HashMap<String, Route>>>;

/// The server; it runs until the process ends.
pub struct Server {
	addr: SocketAddr,
	routes: Routes,
	log: Arc<Mutex<Vec<String>>>,
}

impl Server {
	/// Listen on a free port of 127.0.0.1.
	pub fn start() -> std::io::Result<Server> {
		let listener = TcpListener::bind("127.0.0.1:0")?;
		let server = Server {
			addr: listener.local_addr()?,
			routes: Routes::default(),
			log: Arc::default(),
		};
		let (routes, log) = (server.routes.clone(), server.log.clone());
		thread::spawn(move || {
			for stream in listener.incoming().flatten() {
				let (routes, log) = (routes.clone(), log.clone());
				thread::spawn(move || serve(stream, &routes, &log));
			}
		});
		Ok(server)
	}

	/// `http://127.0.0.1:<port>/`.
	pub fn url(&self) -> String {
		format!("http://{}/", self.addr)
	}

	/// Answer `path` (e.g. `/version`) with `route`.
	pub fn route(&self, path: &str, route: Route) {
		self.routes
			.lock()
			.unwrap_or_else(PoisonError::into_inner)
			.insert(path.to_owned(), route);
	}

	/// Requests so far: `GET /tcc2`, `GET /tcc2 bytes=100-`, `HEAD /tcc2`.
	pub fn requests(&self) -> Vec<String> {
		self.log.lock().unwrap_or_else(PoisonError::into_inner).clone()
	}
}

fn serve(stream: TcpStream, routes: &Routes, log: &Mutex<Vec<String>>) {
	let mut reader = BufReader::new(&stream);
	let mut line = String::new();
	if reader.read_line(&mut line).is_err() {
		return;
	}
	let mut words = line.split_whitespace();
	let (method, path) = (
		words.next().unwrap_or("").to_owned(),
		words.next().unwrap_or("").to_owned(),
	);
	let mut range = None;
	loop {
		let mut h = String::new();
		if reader.read_line(&mut h).is_err() || h.trim().is_empty() {
			break;
		}
		if let Some((k, v)) = h.split_once(':')
			&& k.trim().eq_ignore_ascii_case("range")
		{
			range = v.trim().strip_prefix("bytes=").map(str::to_owned);
		}
	}
	let mut entry = format!("{method} {path}");
	if let Some(r) = &range {
		entry.push_str(&format!(" bytes={r}"));
	}
	log.lock().unwrap_or_else(PoisonError::into_inner).push(entry);
	let route = {
		let mut map = routes.lock().unwrap_or_else(PoisonError::into_inner);
		let route = map.get(&path).cloned();
		// A drop happens once; the next transfer completes.
		if let Some(Route::File { drop_after, .. }) = map.get_mut(&path)
			&& method == "GET"
		{
			*drop_after = None;
		}
		route
	};
	let mut out = &stream;
	let head = |status: &str, headers: &str| format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}\r\n");
	let _ = match route {
		None => out.write_all(head("404 Not Found", "Content-Length: 0\r\n").as_bytes()),
		Some(Route::Status(code)) => out.write_all(head(&format!("{code} Status"), "Content-Length: 0\r\n").as_bytes()),
		Some(Route::Redirect(to)) => {
			out.write_all(head("302 Found", &format!("Location: {to}\r\nContent-Length: 0\r\n")).as_bytes())
		}
		Some(Route::Stall) => {
			thread::sleep(Duration::from_secs(60));
			Ok(())
		}
		Some(Route::File {
			body,
			name,
			content_type,
			drop_after,
		}) => {
			let from = range
				.as_deref()
				.and_then(|r| r.strip_suffix('-'))
				.and_then(|r| r.parse::<usize>().ok())
				.filter(|&f| f < body.len());
			let mut headers = format!("Content-Type: {content_type}\r\nAccept-Ranges: bytes\r\n");
			if let Some(n) = name {
				headers.push_str(&format!("Content-Disposition: attachment; filename=\"{n}\"\r\n"));
			}
			let (status, part) = match from {
				Some(f) => {
					headers.push_str(&format!(
						"Content-Range: bytes {f}-{}/{}\r\n",
						body.len() - 1,
						body.len()
					));
					("206 Partial Content", &body[f..])
				}
				None => ("200 OK", &body[..]),
			};
			headers.push_str(&format!("Content-Length: {}\r\n", part.len()));
			let sent = if method == "HEAD" {
				&[][..]
			} else {
				&part[..drop_after.map_or(part.len(), |d| d.min(part.len()))]
			};
			out.write_all(head(status, &headers).as_bytes())
				.and_then(|()| out.write_all(sent))
		}
	};
	let _ = out.flush();
}
