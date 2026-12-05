//! The nine exported WinUSB functions TI's `nwb_nspire_connector.dll` imports, and the hotplug watcher
//! (wine-bridge.md §4.2-4.3). Windows types and calling conventions around [`crate::client`].
//!
//! Set `NSPIRED_WINE_LOG` to a file (a Unix path starting with `/`, or a Windows path) to log every call.
#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering, fence};
use std::sync::{Arc, Mutex, MutexGuard, Once, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Devices::Usb::{USB_INTERFACE_DESCRIPTOR, WINUSB_INTERFACE_HANDLE, WINUSB_PIPE_INFORMATION};
use windows_sys::Win32::Foundation::{
	ERROR_GEN_FAILURE, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING,
	ERROR_NO_MORE_ITEMS, HANDLE, HWND, SetLastError,
};
use windows_sys::Win32::System::IO::OVERLAPPED;
use windows_sys::Win32::System::LibraryLoader::{
	GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN, GetModuleHandleExW,
};
use windows_sys::Win32::System::Threading::{ResetEvent, SetEvent, WaitForSingleObject};
use windows_sys::Win32::UI::WindowsAndMessaging::{
	DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE, DBT_DEVTYP_DEVICEINTERFACE, FindWindowA, SMTO_ABORTIFHUNG,
	SendMessageTimeoutA, WM_DEVICECHANGE,
};
use windows_sys::core::{BOOL, GUID};

use crate::client::{self, Completion, Lease};
use crate::proto::{self, policy, status};

const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

/// TI's device interface GUID (`tinspirecxii.inf`).
const TI_GUID: GUID = GUID::from_u128(0xa532d1a2_13a7_4099_94be_c74535e35eaf);
/// The interface path the connector enumerates, as it expects it in `DBT_DEVICEARRIVAL`.
const DEVICE_PATH: &[u8] = b"\\\\?\\usb#vid_0451&pid_e022#nspired0#{a532d1a2-13a7-4099-94be-c74535e35eaf}\0";
/// Delay between attempts to reach the daemon for events.
const WATCH_RETRY: Duration = Duration::from_secs(2);
/// How long an arrival waits for the connector's notify window and for an open in progress.
const ARRIVAL_WAIT: Duration = Duration::from_secs(30);

/// Lets `wine-setup` recognise its own DLL.
#[unsafe(no_mangle)]
pub static NSPIRE_WINE_MARKER: [u8; crate::MARKER.len()] = {
	let mut a = [0u8; crate::MARKER.len()];
	let mut i = 0;
	while i < a.len() {
		a[i] = crate::MARKER.as_bytes()[i];
		i += 1;
	}
	a
};

/// Handles from a successful `WinUsb_Initialize` not yet freed.
static OPEN: AtomicUsize = AtomicUsize::new(0);
/// The live handles: opaque numbers, so a stale or made-up handle finds nothing instead of freed memory, and a
/// call racing `WinUsb_Free` keeps its lease alive until it returns.
static LEASES: OnceLock<Mutex<HashMap<usize, Arc<Lease>>>> = OnceLock::new();
static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(1);

fn leases() -> MutexGuard<'static, HashMap<usize, Arc<Lease>>> {
	LEASES
		.get_or_init(Mutex::default)
		.lock()
		.unwrap_or_else(|e| e.into_inner())
}
/// `WinUsb_Initialize` calls in progress.
static OPENING: AtomicUsize = AtomicUsize::new(0);

// ----- logging -----

struct Log {
	file: Mutex<File>,
	t0: Instant,
}

static LOG: OnceLock<Option<Log>> = OnceLock::new();

fn log_line(args: fmt::Arguments) {
	let log = LOG.get_or_init(|| {
		let path = std::env::var("NSPIRED_WINE_LOG").ok()?;
		let path = if path.starts_with('/') { unix_path(&path) } else { path };
		let file = OpenOptions::new().create(true).append(true).open(path).ok()?;
		Some(Log {
			file: Mutex::new(file),
			t0: Instant::now(),
		})
	});
	if let Some(l) = log {
		let mut f = l.file.lock().unwrap_or_else(|e| e.into_inner());
		let _ = writeln!(
			f,
			"{:9.3} {:?} {args}",
			l.t0.elapsed().as_secs_f64(),
			thread::current().id()
		);
	}
}

macro_rules! log {
	($($a:tt)*) => { log_line(format_args!($($a)*)) };
}

fn hex(data: &[u8]) -> String {
	let mut s: String = data.iter().take(32).map(|b| format!("{b:02x}")).collect();
	if data.len() > 32 {
		s.push_str("..");
	}
	s
}

// ----- daemon address -----

/// A Unix path as Wine opens it without needing a drive letter (ntdll's `\??\unix` namespace). Backslashes:
/// after a `\\?\` prefix Windows treats `/` as part of the name, so the path would have no parent.
fn unix_path(p: &str) -> String {
	format!(r"\\?\unix{}", p.replace('/', "\\"))
}

/// Linux's `$XDG_RUNTIME_DIR`: Wine hands every `XDG_*` variable to Windows programs as `WINE_HOST_XDG_*`.
fn runtime_dir() -> Option<String> {
	std::env::var("WINE_HOST_XDG_RUNTIME_DIR")
		.or_else(|_| std::env::var("XDG_RUNTIME_DIR"))
		.ok()
}

/// Port and token from `$XDG_RUNTIME_DIR/nspired/wine-bridge`.
fn endpoint() -> Result<(SocketAddr, String), String> {
	let dir = runtime_dir().ok_or("XDG_RUNTIME_DIR is not set")?;
	let file = format!("{dir}/{}", proto::TOKEN_FILE);
	let text = std::fs::read_to_string(unix_path(&file))
		// Fallback for a Wine without the `\??\unix` namespace: the Z: drive.
		.or_else(|_| std::fs::read_to_string(format!("Z:{}", file.replace('/', "\\"))))
		.map_err(|e| format!("cannot read {file}: {e}"))?;
	let (port, token) = proto::parse_token_file(&text).map_err(|e| format!("{file}: {e}"))?;
	Ok((SocketAddr::from((Ipv4Addr::LOCALHOST, port)), token))
}

// ----- hotplug -----

fn notify_window() -> Option<HWND> {
	// SAFETY: both arguments are NUL-terminated string literals.
	let w = unsafe { FindWindowA(c"WinUSBNotifyClass".as_ptr().cast(), c"WinUSBNotify".as_ptr().cast()) };
	(!w.is_null()).then_some(w)
}

/// `DEV_BROADCAST_DEVICEINTERFACE_A` with room for the path.
#[repr(C)]
struct Broadcast {
	size: u32,
	device_type: u32,
	reserved: u32,
	class: GUID,
	name: [u8; 80],
}

const _: () = assert!(DEVICE_PATH.len() <= 80);

/// Send `WM_DEVICECHANGE` with `event` for the bridge's device path to the connector's notify window.
fn notify(w: HWND, event: u32) {
	let mut b = Broadcast {
		size: size_of::<Broadcast>() as u32,
		device_type: DBT_DEVTYP_DEVICEINTERFACE,
		reserved: 0,
		class: TI_GUID,
		name: [0; 80],
	};
	b.name[..DEVICE_PATH.len()].copy_from_slice(DEVICE_PATH);
	let mut result = 0usize;
	// SAFETY: `w` came from FindWindowA (a stale handle only makes the call fail); `b` and `result` outlive the
	// call, which is synchronous. Never sent from the receive thread: the handler calls WinUsb_Free, which joins it.
	let r = unsafe {
		SendMessageTimeoutA(
			w,
			WM_DEVICECHANGE,
			event as usize,
			&b as *const Broadcast as isize,
			SMTO_ABORTIFHUNG,
			10_000,
			&mut result,
		)
	};
	log!(
		"sent WM_DEVICECHANGE {event:#x} to {w:?}: {}",
		if r != 0 { "delivered" } else { "failed" }
	);
}

/// The lease connection dropped (unplug or daemon restart): tell the connector the device left, so it calls
/// AbortPipe and Free.
fn on_lost() {
	log!("daemon closed the lease: device removed");
	thread::spawn(|| match notify_window() {
		Some(w) => notify(w, DBT_DEVICEREMOVECOMPLETE),
		None => log!("no WinUSBNotify window for the removal"),
	});
}

/// The daemon reports a handheld: make the connector open it, unless a handle is open already (the connector
/// does not de-duplicate and would open it twice).
fn arrive() {
	let deadline = Instant::now() + ARRIVAL_WAIT;
	while Instant::now() < deadline {
		if OPENING.load(Ordering::SeqCst) == 0 {
			if OPEN.load(Ordering::SeqCst) > 0 {
				log!("handheld attached; a handle is open already");
				return;
			}
			if let Some(w) = notify_window() {
				return notify(w, DBT_DEVICEARRIVAL);
			}
		}
		thread::sleep(Duration::from_millis(250));
	}
	log!("handheld attached, but the connector's notify window never appeared");
}

/// Watcher thread: keep an event connection to the daemon, reconnecting forever.
fn watch() {
	let mut quiet = false;
	loop {
		match endpoint().and_then(|(a, t)| client::watch(a, &t).map_err(|s| format!("refused: {s:#x}"))) {
			Ok((mut s, mut attached)) => {
				log!("watching the daemon's hotplug events; attached={attached}");
				quiet = false;
				loop {
					if attached {
						arrive();
					}
					match client::next_event(&mut s) {
						Ok(a) => {
							log!("hotplug event: attached={a}");
							attached = a;
						}
						Err(e) => {
							log!("event connection closed: {e}");
							break;
						}
					}
				}
			}
			Err(e) if !quiet => {
				log!("hotplug events unavailable ({e}); retrying every {WATCH_RETRY:?}");
				quiet = true;
			}
			Err(_) => {}
		}
		thread::sleep(WATCH_RETRY);
	}
}

/// Keep this DLL loaded for the life of the process: the watcher thread runs its code forever, so an unload
/// (the connector's `FreeLibrary`) would crash the process.
fn pin_module() -> bool {
	let mut module = ptr::null_mut();
	// SAFETY: with FROM_ADDRESS the name argument is any address inside this module (this function); `module`
	// is a valid out pointer.
	unsafe {
		GetModuleHandleExW(
			GET_MODULE_HANDLE_EX_FLAG_PIN | GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
			pin_module as *const () as *const u16,
			&mut module,
		) != 0
	}
}

fn start_watcher() {
	// Started by the connector's first open (its initial scan always opens the static device node), not from
	// DllMain, so it never runs under the loader lock.
	static ONCE: Once = Once::new();
	ONCE.call_once(|| {
		log!("{} {} loaded", crate::MARKER, env!("CARGO_PKG_VERSION"));
		if !pin_module() {
			log!("could not pin the DLL; not starting the hotplug watcher");
			return;
		}
		if thread::Builder::new()
			.name("nspire-wine watcher".into())
			.spawn(watch)
			.is_err()
		{
			log!("could not start the hotplug watcher");
		}
	});
}

// ----- requests -----

fn fail(err: u32) -> BOOL {
	// SAFETY: SetLastError has no preconditions.
	unsafe { SetLastError(err) };
	FALSE
}

/// The lease behind a live handle; `None` for null, freed or unknown handles.
fn lease(h: WINUSB_INTERFACE_HANDLE) -> Option<Arc<Lease>> {
	leases().get(&h.addr()).cloned()
}

/// The event of an OVERLAPPED, without the low "no completion port" bit.
///
/// # Safety
/// `ov` points to a valid OVERLAPPED.
unsafe fn event(ov: *const OVERLAPPED) -> HANDLE {
	// SAFETY: per this function's contract.
	unsafe { ((*ov).hEvent as usize & !1) as HANDLE }
}

enum Signal {
	/// Overlapped request: fill in the caller's OVERLAPPED and set its event.
	Overlapped(*mut OVERLAPPED),
	/// Synchronous request: the caller waits on this channel.
	Blocking(mpsc::Sender<(i32, u32)>),
}

/// Where one request completes: the caller's buffer (reads) and OVERLAPPED or waiting thread.
struct Target {
	buf: *mut u8,
	cap: u32,
	signal: Signal,
}

// SAFETY: the pointers are only dereferenced by `complete`, which WinUSB allows on any thread; the caller keeps
// them valid until the request completes.
unsafe impl Send for Target {}

impl Completion for Target {
	fn complete(self: Box<Self>, code: i32, transferred: u32, data: &[u8]) {
		log!("completed: status={code:#x} bytes={transferred} {}", hex(data));
		let n = data.len().min(self.cap as usize);
		if n > 0 {
			// SAFETY: the caller's buffer holds `cap` bytes and stays valid until this completion, which the client
			// runs at most once and never after AbortPipe or Free returned.
			unsafe { ptr::copy_nonoverlapping(data.as_ptr(), self.buf, n) };
		}
		match self.signal {
			Signal::Overlapped(ov) => {
				// SAFETY: as above for `ov`. The event is read before Internal: once Internal leaves STATUS_PENDING
				// the caller may reuse the OVERLAPPED. Internal is written last, after a release fence, for callers
				// that poll it (HasOverlappedIoCompleted).
				unsafe {
					let ev = event(ov);
					ptr::addr_of_mut!((*ov).InternalHigh).write_volatile(transferred as usize);
					fence(Ordering::Release);
					ptr::addr_of_mut!((*ov).Internal).write_volatile(code as u32 as usize);
					if !ev.is_null() {
						SetEvent(ev);
					}
				}
			}
			Signal::Blocking(tx) => {
				let _ = tx.send((code, transferred));
			}
		}
	}
}

/// Common body of ReadPipe (`data` = None) and WritePipe.
///
/// # Safety
/// `buf` holds `len` bytes; `done` is null or writable; `ov` is null or a valid OVERLAPPED; `buf` and `ov` stay
/// valid until the request completes.
unsafe fn transfer(
	lease: &Lease,
	pipe: u8,
	buf: *mut u8,
	len: u32,
	write: bool,
	done: *mut u32,
	ov: *mut OVERLAPPED,
) -> BOOL {
	let submit = |t: Target| {
		if write {
			// SAFETY: per this function's contract; the data is copied out before `write` returns.
			let data = if len == 0 {
				&[][..]
			} else {
				unsafe { std::slice::from_raw_parts(buf, len as usize) }
			};
			lease.write(pipe, data, Box::new(t))
		} else {
			lease.read(pipe, len, Box::new(t))
		}
	};
	let cap = if write { 0 } else { len };
	if !ov.is_null() {
		// SAFETY: per this function's contract; nothing completes before `submit`.
		unsafe {
			(*ov).Internal = status::PENDING as usize;
			(*ov).InternalHigh = 0;
			let ev = event(ov);
			if !ev.is_null() {
				ResetEvent(ev);
			}
			if !done.is_null() {
				*done = 0;
			}
		}
		// Always pending, as on Windows: the connector logs "surprise!" on an overlapped request that succeeds at once.
		return match submit(Target {
			buf,
			cap,
			signal: Signal::Overlapped(ov),
		}) {
			Ok(()) => fail(ERROR_IO_PENDING),
			Err(code) => {
				// SAFETY: the request was not queued, so nothing else touches `ov`.
				unsafe { (*ov).Internal = code as u32 as usize };
				fail(status::to_win32(code))
			}
		};
	}
	let (tx, rx) = mpsc::channel();
	if let Err(code) = submit(Target {
		buf,
		cap,
		signal: Signal::Blocking(tx),
	}) {
		return fail(status::to_win32(code));
	}
	let Ok((code, n)) = rx.recv() else {
		return fail(ERROR_GEN_FAILURE);
	};
	if !done.is_null() {
		// SAFETY: per this function's contract.
		unsafe { *done = n };
	}
	if code < 0 { fail(status::to_win32(code)) } else { TRUE }
}

// ----- the WinUSB exports -----

/// `WinUsb_Initialize`: ignores `file`, opens a lease from the daemon.
///
/// # Safety
/// `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn WinUsb_Initialize(file: HANDLE, out: *mut WINUSB_INTERFACE_HANDLE) -> BOOL {
	start_watcher();
	log!("WinUsb_Initialize(file={file:?})");
	if out.is_null() {
		return fail(ERROR_INVALID_PARAMETER);
	}
	OPENING.fetch_add(1, Ordering::SeqCst);
	let r = endpoint().map_err(|e| {
		log!("no daemon: {e}");
		status::DEVICE_NOT_CONNECTED
	});
	let deadline = Instant::now() + client::OPEN_TIMEOUT;
	let r = r.and_then(|(addr, token)| Lease::open(addr, &token, deadline, Box::new(on_lost)));
	let ok = match r {
		Ok(lease) => {
			log!("lease granted: {:?}", lease.iface);
			let id = NEXT_HANDLE.fetch_add(1, Ordering::SeqCst);
			leases().insert(id, Arc::new(lease));
			OPEN.fetch_add(1, Ordering::SeqCst);
			// SAFETY: `out` is writable (checked non-null; caller contract).
			unsafe { *out = ptr::without_provenance_mut(id) };
			TRUE
		}
		Err(code) => {
			log!("open refused: status={code:#x}");
			fail(status::to_win32(code))
		}
	};
	OPENING.fetch_sub(1, Ordering::SeqCst);
	ok
}

/// `WinUsb_Free`: ends the lease; pending requests complete with `ERROR_OPERATION_ABORTED` before it returns.
/// A null, freed or unknown handle is ignored.
///
/// # Safety
/// None beyond the export's signature: the handle is only looked up.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn WinUsb_Free(h: WINUSB_INTERFACE_HANDLE) -> BOOL {
	log!("WinUsb_Free({h:?})");
	let freed = leases().remove(&h.addr());
	if let Some(lease) = freed {
		lease.close();
		OPEN.fetch_sub(1, Ordering::SeqCst);
	}
	TRUE
}

/// `WinUsb_QueryInterfaceSettings`: the interface descriptor the daemon reported; only alternate setting 0.
///
/// # Safety
/// `desc` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn WinUsb_QueryInterfaceSettings(
	h: WINUSB_INTERFACE_HANDLE,
	alt: u8,
	desc: *mut USB_INTERFACE_DESCRIPTOR,
) -> BOOL {
	log!("WinUsb_QueryInterfaceSettings(alt={alt})");
	let Some(lease) = lease(h) else {
		return fail(ERROR_INVALID_HANDLE);
	};
	if desc.is_null() {
		return fail(ERROR_INVALID_PARAMETER);
	}
	if alt != 0 {
		return fail(ERROR_NO_MORE_ITEMS);
	}
	let i = &lease.iface;
	let d = USB_INTERFACE_DESCRIPTOR {
		bLength: 9,
		bDescriptorType: 4,
		bInterfaceNumber: 0,
		bAlternateSetting: 0,
		bNumEndpoints: i.endpoints.len() as u8,
		bInterfaceClass: i.class,
		bInterfaceSubClass: i.subclass,
		bInterfaceProtocol: i.protocol,
		iInterface: 0,
	};
	// SAFETY: `desc` is writable (checked non-null; caller contract).
	unsafe { desc.write(d) };
	TRUE
}

/// `WinUsb_QueryPipe`: endpoint `index` in descriptor order.
///
/// # Safety
/// `info` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn WinUsb_QueryPipe(
	h: WINUSB_INTERFACE_HANDLE,
	alt: u8,
	index: u8,
	info: *mut WINUSB_PIPE_INFORMATION,
) -> BOOL {
	log!("WinUsb_QueryPipe(alt={alt}, index={index})");
	let Some(lease) = lease(h) else {
		return fail(ERROR_INVALID_HANDLE);
	};
	if info.is_null() {
		return fail(ERROR_INVALID_PARAMETER);
	}
	let Some(e) = lease.iface.endpoints.get(usize::from(index)).filter(|_| alt == 0) else {
		return fail(ERROR_NO_MORE_ITEMS);
	};
	let p = WINUSB_PIPE_INFORMATION {
		PipeType: i32::from(e.attributes & 3),
		PipeId: e.address,
		MaximumPacketSize: e.max_packet_size,
		Interval: 0,
	};
	// SAFETY: `info` is writable (checked non-null; caller contract).
	unsafe { info.write(p) };
	TRUE
}

/// `WinUsb_SetPipePolicy`: validated here, applied by the daemon.
///
/// # Safety
/// `value` is null or points to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn WinUsb_SetPipePolicy(
	h: WINUSB_INTERFACE_HANDLE,
	pipe: u8,
	kind: u32,
	len: u32,
	value: *const c_void,
) -> BOOL {
	let Some(lease) = lease(h) else {
		return fail(ERROR_INVALID_HANDLE);
	};
	let known = (policy::SHORT_PACKET_TERMINATE..=policy::RESET_PIPE_ON_RESUME).contains(&kind);
	if value.is_null() || len == 0 || !known || kind == policy::MAXIMUM_TRANSFER_SIZE {
		return fail(ERROR_INVALID_PARAMETER);
	}
	if lease.iface.endpoints.iter().all(|e| e.address != pipe) {
		return fail(ERROR_INVALID_PARAMETER);
	}
	let mut v = [0u8; 4];
	// SAFETY: `value` points to `len` readable bytes (caller contract); at most 4 are copied.
	unsafe { ptr::copy_nonoverlapping(value.cast::<u8>(), v.as_mut_ptr(), (len as usize).min(4)) };
	let v = u32::from_le_bytes(v);
	log!("WinUsb_SetPipePolicy(pipe={pipe:#04x}, type={kind}, value={v})");
	match lease.policy(pipe, kind, v) {
		Ok(()) => TRUE,
		Err(code) => fail(status::to_win32(code)),
	}
}

/// `WinUsb_ReadPipe`: one bulk IN transfer. Overlapped requests always return `ERROR_IO_PENDING`.
///
/// # Safety
/// `buf` holds `len` bytes; `done` is null or writable; `ov` is null or a valid OVERLAPPED;
/// `buf` and `ov` stay valid until the request completes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn WinUsb_ReadPipe(
	h: WINUSB_INTERFACE_HANDLE,
	pipe: u8,
	buf: *mut u8,
	len: u32,
	done: *mut u32,
	ov: *mut OVERLAPPED,
) -> BOOL {
	log!("WinUsb_ReadPipe(pipe={pipe:#04x}, len={len}, ov={ov:?})");
	let Some(lease) = lease(h) else {
		return fail(ERROR_INVALID_HANDLE);
	};
	if lease.iface.endpoint(pipe, true).is_none() || (buf.is_null() && len > 0) {
		return fail(ERROR_INVALID_PARAMETER);
	}
	// SAFETY: caller contract, as documented above.
	unsafe { transfer(&lease, pipe, buf, len, false, done, ov) }
}

/// `WinUsb_WritePipe`: one bulk OUT transfer (the daemon adds the zero-length packet).
///
/// # Safety
/// As [`WinUsb_ReadPipe`]; `buf` only needs to stay valid until this function returns.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn WinUsb_WritePipe(
	h: WINUSB_INTERFACE_HANDLE,
	pipe: u8,
	buf: *mut u8,
	len: u32,
	done: *mut u32,
	ov: *mut OVERLAPPED,
) -> BOOL {
	// SAFETY: `buf` holds `len` bytes (caller contract).
	let head = if buf.is_null() || len == 0 {
		&[][..]
	} else {
		unsafe { std::slice::from_raw_parts(buf, len as usize) }
	};
	log!("WinUsb_WritePipe(pipe={pipe:#04x}, len={len}, ov={ov:?}) {}", hex(head));
	let Some(lease) = lease(h) else {
		return fail(ERROR_INVALID_HANDLE);
	};
	if lease.iface.endpoint(pipe, false).is_none() || (buf.is_null() && len > 0) {
		return fail(ERROR_INVALID_PARAMETER);
	}
	// SAFETY: caller contract, as documented above.
	unsafe { transfer(&lease, pipe, buf, len, true, done, ov) }
}

/// `WinUsb_GetOverlappedResult`: the result of an overlapped ReadPipe/WritePipe.
///
/// # Safety
/// `ov` is the OVERLAPPED of a request on this handle; `done` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn WinUsb_GetOverlappedResult(
	_h: WINUSB_INTERFACE_HANDLE,
	ov: *mut OVERLAPPED,
	done: *mut u32,
	wait: BOOL,
) -> BOOL {
	if ov.is_null() || done.is_null() {
		return fail(ERROR_INVALID_PARAMETER);
	}
	let internal = || {
		// SAFETY: `ov` is valid (caller contract); the acquire fence pairs with the completion's release fence.
		let v = unsafe { ptr::addr_of!((*ov).Internal).read_volatile() };
		fence(Ordering::Acquire);
		v as u32 as i32
	};
	if internal() == status::PENDING {
		if wait == FALSE {
			return fail(ERROR_IO_INCOMPLETE);
		}
		// SAFETY: `ov` is valid.
		let ev = unsafe { event(ov) };
		while internal() == status::PENDING {
			if ev.is_null() {
				thread::sleep(Duration::from_millis(1));
			} else {
				// SAFETY: `ev` is the caller's event handle. Bounded wait: the completion may race the reset.
				unsafe { WaitForSingleObject(ev, 50) };
			}
		}
	}
	let code = internal();
	// SAFETY: `ov` is valid and complete; `done` is writable (caller contract).
	unsafe { *done = (*ov).InternalHigh as u32 };
	if code < 0 { fail(status::to_win32(code)) } else { TRUE }
}

/// `WinUsb_AbortPipe`: pending requests on `pipe` complete with `ERROR_OPERATION_ABORTED` before it returns.
///
/// # Safety
/// None beyond the export's signature: the handle is only looked up.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn WinUsb_AbortPipe(h: WINUSB_INTERFACE_HANDLE, pipe: u8) -> BOOL {
	log!("WinUsb_AbortPipe(pipe={pipe:#04x})");
	let Some(lease) = lease(h) else {
		return fail(ERROR_INVALID_HANDLE);
	};
	if lease.iface.endpoints.iter().all(|e| e.address != pipe) {
		return fail(ERROR_INVALID_PARAMETER);
	}
	lease.abort(pipe);
	TRUE
}

#[cfg(test)]
mod tests {
	//! Run under Wine: `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine cargo test -p nspire-wine --target
	//! x86_64-pc-windows-gnu`. Drives the exports with real events and OVERLAPPEDs against an in-process daemon,
	//! including the token file read through `\\?\unix`.
	use super::*;
	use crate::proto::{Header, Interface, Op};
	use std::net::{TcpListener, TcpStream};
	use windows_sys::Win32::Foundation::ERROR_DEVICE_NOT_CONNECTED;
	use windows_sys::Win32::System::Threading::CreateEventA;

	const TOKEN: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

	/// The tests share the token file; one at a time.
	static SERIAL: Mutex<()> = Mutex::new(());

	/// Writes the token file under `$XDG_RUNTIME_DIR` (a Unix path, through `\\?\unix`) and serves one lease.
	/// The hotplug watcher's connections are answered with DETACHED and parked.
	fn daemon(script: impl FnOnce(TcpStream) + Send + 'static) -> std::sync::MutexGuard<'static, ()> {
		let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
		let l = TcpListener::bind("127.0.0.1:0").unwrap();
		let port = l.local_addr().unwrap().port();
		let dir = runtime_dir().expect("run under Wine with XDG_RUNTIME_DIR set");
		std::fs::create_dir_all(unix_path(&format!("{dir}/nspired"))).unwrap();
		std::fs::write(
			unix_path(&format!("{dir}/{}", proto::TOKEN_FILE)),
			proto::format_token_file(port, TOKEN),
		)
		.unwrap();
		thread::spawn(move || {
			let mut watchers = Vec::new();
			loop {
				let (mut s, _) = l.accept().unwrap();
				let deadline = Instant::now() + Duration::from_secs(5);
				let Ok(op) = proto::server_handshake(&s, TOKEN, deadline) else {
					continue;
				};
				if op == Op::Watch {
					proto::write_frame(&mut s, Header::new(Op::Detached, 0), &[]).unwrap();
					watchers.push(s);
					continue;
				}
				let cx2 = Interface::decode(&[0xFF, 2, 0, 2, 0x81, 2, 0, 2, 0x01, 2, 0, 2]).unwrap();
				proto::write_frame(&mut s, Header::new(Op::Hello, 0), &cx2.encode()).unwrap();
				return script(s);
			}
		});
		serial
	}

	fn last_error() -> u32 {
		unsafe { windows_sys::Win32::Foundation::GetLastError() }
	}

	fn overlapped() -> OVERLAPPED {
		let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
		ov.hEvent = unsafe { CreateEventA(ptr::null(), TRUE, FALSE, ptr::null()) };
		ov
	}

	#[test]
	fn overlapped_read_write_abort_free() {
		let (go_tx, go_rx) = mpsc::channel::<()>();
		let _serial = daemon(move |mut s| {
			let (p, _) = proto::read_frame(&mut s).unwrap();
			assert_eq!(p.op, Op::Policy);
			let (r, _) = proto::read_frame(&mut s).unwrap();
			let (w, data) = proto::read_frame(&mut s).unwrap();
			assert_eq!(data, b"\x00\x01\xfe\x01");
			proto::write_frame(
				&mut s,
				Header {
					tag: w.tag,
					status: 4,
					..Header::new(Op::Write, 1)
				},
				&[],
			)
			.unwrap();
			go_rx.recv().unwrap();
			// A padded 513-byte IN frame passes through unchanged.
			proto::write_frame(
				&mut s,
				Header {
					tag: r.tag,
					status: 513,
					..Header::new(Op::Read, 0x81)
				},
				&[0xAB; 513],
			)
			.unwrap();
			let _r2 = proto::read_frame(&mut s).unwrap();
			let (a, _) = proto::read_frame(&mut s).unwrap();
			assert_eq!(a.op, Op::Abort);
			while proto::read_frame(&mut s).is_ok() {}
		});
		unsafe {
			let mut h: WINUSB_INTERFACE_HANDLE = ptr::null_mut();
			assert_eq!(WinUsb_Initialize(ptr::null_mut(), &mut h), TRUE);
			let mut d: USB_INTERFACE_DESCRIPTOR = std::mem::zeroed();
			assert_eq!(WinUsb_QueryInterfaceSettings(h, 0, &mut d), TRUE);
			assert_eq!((d.bNumEndpoints, d.bInterfaceClass, d.bInterfaceSubClass), (2, 0xFF, 2));
			assert_eq!(WinUsb_QueryInterfaceSettings(h, 1, &mut d), FALSE);
			assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);
			let mut p: WINUSB_PIPE_INFORMATION = std::mem::zeroed();
			assert_eq!(WinUsb_QueryPipe(h, 0, 1, &mut p), TRUE);
			assert_eq!((p.PipeType, p.PipeId, p.MaximumPacketSize), (2, 0x01, 512));
			assert_eq!(WinUsb_QueryPipe(h, 0, 2, &mut p), FALSE);
			let on = 1u8;
			assert_eq!(WinUsb_SetPipePolicy(h, 0x01, 1, 1, (&on as *const u8).cast()), TRUE);
			assert_eq!(WinUsb_SetPipePolicy(h, 0x01, 8, 1, (&on as *const u8).cast()), FALSE);

			let mut rbuf = [0u8; 4096];
			let mut rov = overlapped();
			assert_eq!(
				WinUsb_ReadPipe(h, 0x81, rbuf.as_mut_ptr(), 4096, ptr::null_mut(), &mut rov),
				FALSE
			);
			assert_eq!(last_error(), ERROR_IO_PENDING);
			let mut n = 0u32;
			assert_eq!(WinUsb_GetOverlappedResult(h, &mut rov, &mut n, FALSE), FALSE);
			assert_eq!(last_error(), ERROR_IO_INCOMPLETE);

			let mut wbuf = *b"\x00\x01\xfe\x01";
			let mut wov = overlapped();
			assert_eq!(
				WinUsb_WritePipe(h, 0x01, wbuf.as_mut_ptr(), 4, ptr::null_mut(), &mut wov),
				FALSE
			);
			assert_eq!(last_error(), ERROR_IO_PENDING);
			assert_eq!(WaitForSingleObject(wov.hEvent, 5000), 0);
			assert_eq!(WinUsb_GetOverlappedResult(h, &mut wov, &mut n, FALSE), TRUE);
			assert_eq!(n, 4);

			go_tx.send(()).unwrap();
			assert_eq!(WinUsb_GetOverlappedResult(h, &mut rov, &mut n, TRUE), TRUE);
			assert_eq!(n, 513);
			assert!(rbuf[..513].iter().all(|&b| b == 0xAB));

			// AbortPipe completes the pending read with ERROR_OPERATION_ABORTED before it returns.
			assert_eq!(
				WinUsb_ReadPipe(h, 0x81, rbuf.as_mut_ptr(), 4096, ptr::null_mut(), &mut rov),
				FALSE
			);
			assert_eq!(WinUsb_AbortPipe(h, 0x81), TRUE);
			assert_eq!(WaitForSingleObject(rov.hEvent, 0), 0);
			assert_eq!(WinUsb_GetOverlappedResult(h, &mut rov, &mut n, FALSE), FALSE);
			assert_eq!(last_error(), 995);
			assert_eq!(
				WinUsb_ReadPipe(h, 0x01, rbuf.as_mut_ptr(), 64, ptr::null_mut(), &mut rov),
				FALSE
			);
			assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
			assert_eq!(WinUsb_Free(h), TRUE);
		}
	}

	#[test]
	fn unplug_fails_pending_read_with_device_not_connected() {
		let _serial = daemon(|mut s| {
			let _r = proto::read_frame(&mut s).unwrap();
		});
		unsafe {
			let mut h: WINUSB_INTERFACE_HANDLE = ptr::null_mut();
			assert_eq!(WinUsb_Initialize(ptr::null_mut(), &mut h), TRUE);
			let mut rbuf = [0u8; 64];
			let mut rov = overlapped();
			assert_eq!(
				WinUsb_ReadPipe(h, 0x81, rbuf.as_mut_ptr(), 64, ptr::null_mut(), &mut rov),
				FALSE
			);
			let mut n = 0;
			assert_eq!(WinUsb_GetOverlappedResult(h, &mut rov, &mut n, TRUE), FALSE);
			assert_eq!(last_error(), ERROR_DEVICE_NOT_CONNECTED);
			let mut wbuf = [0u8; 4];
			assert_eq!(
				WinUsb_WritePipe(h, 0x01, wbuf.as_mut_ptr(), 4, ptr::null_mut(), &mut rov),
				FALSE
			);
			assert_eq!(last_error(), ERROR_DEVICE_NOT_CONNECTED);
			assert_eq!(WinUsb_Free(h), TRUE);
		}
	}

	#[test]
	fn the_dll_pins_itself() {
		assert!(pin_module());
	}

	#[test]
	fn synchronous_write() {
		let _serial = daemon(|mut s| {
			let (w, data) = proto::read_frame(&mut s).unwrap();
			proto::write_frame(
				&mut s,
				Header {
					tag: w.tag,
					status: data.len() as i32,
					..Header::new(Op::Write, 1)
				},
				&[],
			)
			.unwrap();
			while proto::read_frame(&mut s).is_ok() {}
		});
		unsafe {
			let mut h: WINUSB_INTERFACE_HANDLE = ptr::null_mut();
			assert_eq!(WinUsb_Initialize(ptr::null_mut(), &mut h), TRUE);
			let mut buf = [7u8; 512];
			let mut n = 0u32;
			assert_eq!(
				WinUsb_WritePipe(h, 0x01, buf.as_mut_ptr(), 512, &mut n, ptr::null_mut()),
				TRUE
			);
			assert_eq!(n, 512);
			assert_eq!(WinUsb_Free(h), TRUE);
			// A freed or made-up handle finds nothing; freeing it again changes nothing.
			assert_eq!(
				WinUsb_WritePipe(h, 0x01, buf.as_mut_ptr(), 512, &mut n, ptr::null_mut()),
				FALSE
			);
			assert_eq!(last_error(), ERROR_INVALID_HANDLE);
			assert_eq!(WinUsb_AbortPipe(ptr::without_provenance_mut(0xdead), 0x81), FALSE);
			assert_eq!(last_error(), ERROR_INVALID_HANDLE);
			assert_eq!(WinUsb_Free(h), TRUE);
			assert_eq!(OPEN.load(Ordering::SeqCst), 0);
		}
	}
}
