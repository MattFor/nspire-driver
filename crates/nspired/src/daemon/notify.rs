//! Desktop notifications (freedesktop `org.freedesktop.Notifications` over the session bus). Sending never
//! blocks the daemon and never fails it: without a session bus or a notification daemon the messages only go to
//! the log.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use zbus::blocking::{Connection, Proxy, connection};
use zbus::zvariant::Value;

/// How urgent a notification is (the freedesktop `urgency` hint).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Urgency {
	/// Connected / disconnected.
	Normal,
	/// Something needs the user (permissions, a crash).
	Critical,
}

/// One notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
	/// Groups notifications about one calculator: a new one replaces the previous one with the same key.
	pub key: String,
	/// Title.
	pub summary: String,
	/// Text.
	pub body: String,
	/// Urgency.
	pub urgency: Urgency,
	/// Offer an "Open" action that opens this folder in the file manager.
	pub open: Option<PathBuf>,
	/// freedesktop category: `device.added`, `device.removed`, `device.error`, `transfer.complete` or `transfer.error`.
	pub category: &'static str,
}

/// Where notifications go.
pub trait Notifier: Send + Sync {
	/// Show `n` (asynchronously; must not block).
	fn notify(&self, n: Notification);
}

/// Notifications that only reach the log (no desktop session).
#[derive(Debug, Default)]
pub struct LogNotifier;

impl Notifier for LogNotifier {
	fn notify(&self, n: Notification) {
		info!("{}: {}", n.summary, n.body.replace('\n', " "));
	}
}

/// The freedesktop notification service, used from one worker thread.
#[derive(Debug)]
pub struct DesktopNotifier {
	tx: Mutex<Sender<Notification>>,
}

const DEST: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// Do not retry a missing session bus more often than this.
const RECONNECT_EVERY: Duration = Duration::from_secs(30);

impl DesktopNotifier {
	/// Start the worker. Connecting to the session bus happens lazily, on the first notification.
	pub fn new() -> DesktopNotifier {
		let (tx, rx) = mpsc::channel();
		let spawned = thread::Builder::new().name("notify".into()).spawn(move || worker(&rx));
		if let Err(e) = spawned {
			warn!("notifications disabled: cannot start their thread: {e}");
		}
		DesktopNotifier { tx: Mutex::new(tx) }
	}
}

impl Default for DesktopNotifier {
	fn default() -> Self {
		DesktopNotifier::new()
	}
}

impl Notifier for DesktopNotifier {
	fn notify(&self, n: Notification) {
		info!("notification: {}: {}", n.summary, n.body.replace('\n', " "));
		let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner());
		if tx.send(n).is_err() {
			debug!("notification thread is gone");
		}
	}
}

struct Session {
	conn: Connection,
	/// Notification ID per key, for `replaces_id`.
	ids: HashMap<String, u32>,
	/// Folders to open, by notification ID (shared with the action listener).
	opens: Arc<Mutex<HashMap<u32, PathBuf>>>,
}

fn connect() -> zbus::Result<Session> {
	let conn = connection::Builder::session()?
		.method_timeout(Duration::from_secs(5))
		.build()?;
	let opens: Arc<Mutex<HashMap<u32, PathBuf>>> = Arc::default();
	let (listen, map) = (conn.clone(), Arc::clone(&opens));
	thread::Builder::new()
		.name("notify-actions".into())
		.spawn(move || listen_actions(&listen, &map))
		.map_err(|e| zbus::Error::Failure(e.to_string()))?;
	Ok(Session {
		conn,
		ids: HashMap::new(),
		opens,
	})
}

fn worker(rx: &Receiver<Notification>) {
	let mut session: Option<Session> = None;
	let mut last_try: Option<Instant> = None;
	let mut warned = false;
	while let Ok(n) = rx.recv() {
		if session.is_none() && last_try.is_none_or(|t| t.elapsed() >= RECONNECT_EVERY) {
			last_try = Some(Instant::now());
			match connect() {
				Ok(s) => session = Some(s),
				Err(e) if !warned => {
					warned = true;
					warn!("desktop notifications unavailable (session bus: {e}); logging them instead");
				}
				Err(e) => debug!("session bus still unavailable: {e}"),
			}
		}
		let Some(s) = session.as_mut() else { continue };
		if let Err(e) = send(s, &n) {
			match e {
				zbus::Error::InputOutput(_) => {
					debug!("session bus connection lost: {e}");
					session = None;
				}
				e if !warned => {
					warned = true;
					warn!("cannot show desktop notifications ({e}); logging them instead");
				}
				e => debug!("notification not shown: {e}"),
			}
		}
	}
}

/// Notification servers render a subset of HTML in the body (some in the summary too): device names must show as
/// text, never as links or markup.
pub fn markup_escape(s: &str) -> String {
	s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn send(s: &mut Session, n: &Notification) -> zbus::Result<()> {
	let replaces = s.ids.get(&n.key).copied().unwrap_or(0);
	let actions: Vec<&str> = if n.open.is_some() {
		vec!["default", "Open", "open", "Open"]
	} else {
		vec![]
	};
	let urgency: u8 = match n.urgency {
		Urgency::Normal => 1,
		Urgency::Critical => 2,
	};
	let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
	hints.insert("urgency", Value::U8(urgency));
	hints.insert("category", Value::from(n.category));
	let icon = match n.urgency {
		Urgency::Normal => "accessories-calculator",
		Urgency::Critical => "dialog-warning",
	};
	let (summary, body) = (markup_escape(&n.summary), markup_escape(&n.body));
	let reply = s.conn.call_method(
		Some(DEST),
		PATH,
		Some(DEST),
		"Notify",
		&(
			"TI-Nspire",
			replaces,
			icon,
			summary.as_str(),
			body.as_str(),
			actions,
			hints,
			-1i32,
		),
	)?;
	let id: u32 = reply.body().deserialize()?;
	s.ids.insert(n.key.clone(), id);
	let mut opens = s.opens.lock().unwrap_or_else(|e| e.into_inner());
	opens.remove(&replaces);
	if let Some(dir) = &n.open {
		opens.insert(id, dir.clone());
	}
	Ok(())
}

fn listen_actions(conn: &Connection, opens: &Mutex<HashMap<u32, PathBuf>>) {
	let proxy = match Proxy::new(conn, DEST, PATH, DEST) {
		Ok(p) => p,
		Err(e) => return debug!("notification actions unavailable: {e}"),
	};
	let signals = match proxy.receive_signal("ActionInvoked") {
		Ok(s) => s,
		Err(e) => return debug!("notification actions unavailable: {e}"),
	};
	for msg in signals {
		let Ok((id, action)) = msg.body().deserialize::<(u32, String)>() else {
			continue;
		};
		let dir = opens.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned();
		if let (Some(dir), "open" | "default") = (dir, action.as_str()) {
			open_folder(dir);
		}
	}
}

/// Open a folder in the user's file manager (`xdg-open`, else `gio open`), reaping the child.
pub fn open_folder(dir: PathBuf) {
	let spawn = |prog: &str, args: &[&std::ffi::OsStr]| {
		Command::new(prog)
			.args(args)
			.stdin(Stdio::null())
			.stdout(Stdio::null())
			.stderr(Stdio::null())
			.spawn()
	};
	let child = spawn("xdg-open", &[dir.as_os_str()]).or_else(|_| spawn("gio", &["open".as_ref(), dir.as_os_str()]));
	match child {
		Ok(mut c) => {
			let reaped = thread::Builder::new()
				.name("open-folder".into())
				.spawn(move || c.wait());
			if let Err(e) = reaped {
				debug!("cannot wait for the file manager launcher: {e}");
			}
		}
		Err(e) => warn!("cannot open {} (no xdg-open or gio): {e}", dir.display()),
	}
}

#[cfg(test)]
mod tests {
	use super::markup_escape;

	#[test]
	fn markup_is_shown_as_text() {
		assert_eq!(
			markup_escape("<a href=\"https://x/\">Click</a> & <b>"),
			"&lt;a href=\"https://x/\"&gt;Click&lt;/a&gt; &amp; &lt;b&gt;"
		);
		assert_eq!(markup_escape("TI-Nspire CX II"), "TI-Nspire CX II");
	}
}
