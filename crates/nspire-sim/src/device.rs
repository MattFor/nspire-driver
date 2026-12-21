//! The simulated handheld: USB pipe, clock, presence, timers, inspection and control. Link layers live in
//! `classic.rs` and `nnse.rs`, services in `services.rs`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nspire_link::{Family, Key, Transport, TransportError, Version};

use crate::classic::ClassicLink;
use crate::codec::NnseFrame;
use crate::fault::{Direction, Fault, Faults, Phase, Rng};
use crate::fs::Fs;
use crate::nnse::NnseLink;
use crate::profile::Profile;
use crate::screen::Screen;
use crate::services::{HostPut, Session};

/// One bulk transfer seen on the simulated pipe.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FrameRecord {
	/// Simulated time of the transfer.
	pub at: Duration,
	/// Host to device or device to host.
	pub direction: Direction,
	/// The bytes as they crossed the pipe (OUT: as written; IN: as delivered, padding included).
	pub data: Vec<u8>,
	/// An injected fault lost this transfer.
	pub lost: bool,
}

/// A modal dialog on the handheld's screen (§12.11). A new one replaces the open one.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Dialog {
	/// "Document Received — Folder: …, Document: …" after a PutFile (buttons Open, Go To, OK).
	DocumentReceived {
		/// Folder of the document (`/` for the root).
		folder: String,
		/// Name of the document.
		document: String,
	},
	/// "Document Sent — Folder: …, Document: …" after a GetFile.
	DocumentSent {
		/// Folder of the document.
		folder: String,
		/// Name of the document.
		document: String,
	},
	/// "Document Deleted — Folder: …, Document: …" after a DeleteFile.
	DocumentDeleted {
		/// Folder of the document.
		folder: String,
		/// Name of the document.
		document: String,
	},
}

/// How the handheld's clock, used for file timestamps, runs (§12.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Timestamps {
	/// Seconds since the last reboot (the real unit, whose clock was never set). The value is the uptime the
	/// device has when the simulator starts.
	SinceReboot(u32),
	/// Calendar time: Unix seconds at simulator start; unaffected by reboots.
	Calendar(u32),
}

/// Link state as the device sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkState {
	/// Not on the bus.
	Absent,
	/// Waiting for the host to answer the address request.
	WaitingForAddress,
	/// NNSE handshake in progress (service 8 or TIME not answered yet).
	Handshake,
	/// Link up.
	Up,
	/// NNSE session left over from another host process that did not reset the device: frames are ACKed
	/// but NavNet requests are not answered until a USB reset (§2.8).
	Stale,
}

/// Why opening the device fails, for testing a host's error reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OpenRefusal {
	/// The device node exists but the user may not open it (no udev rule).
	PermissionDenied,
	/// Another process or driver holds the device.
	Busy,
	/// The device stays on the bus but does not come back in time after the port reset of each open.
	Lost,
}

pub(crate) type PresenceHook = Arc<dyn Fn(bool) + Send + Sync>;

/// What a queued IN transfer does when the host reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InKind {
	Plain,
	/// The frame the device waits an ACK for: reading it starts the retransmission timer.
	Awaited(u16),
	/// Zero-length packet after a classic transfer that is a multiple of 64 bytes.
	Zlp,
}

#[derive(Clone, Debug)]
pub(crate) struct InItem {
	pub(crate) data: Vec<u8>,
	pub(crate) ready_at: Duration,
	pub(crate) kind: InKind,
	pub(crate) disconnect_after: bool,
}

/// What the device wants to send through its stop-and-wait queue.
#[derive(Clone, Debug)]
pub(crate) enum OutKind {
	/// A NavNet packet (framed by the active link).
	Nav {
		src_addr: u16,
		src_sid: u16,
		dst_addr: u16,
		dst_sid: u16,
		data: Vec<u8>,
	},
	/// An NNSE control frame that needs an ACK (service 8 request).
	Control { service: u8, payload: Vec<u8> },
}

#[derive(Clone, Debug)]
pub(crate) struct OutItem {
	pub(crate) kind: OutKind,
	/// Latency after the item reaches the head of the queue.
	pub(crate) delay: Duration,
	pub(crate) disconnect_after: bool,
	/// Reboot shortly after this item goes out, acknowledged or not (the 100 % frame of an OS installation).
	pub(crate) reboot_after: bool,
}

/// The device frame waiting for an ACK.
#[derive(Clone, Debug)]
pub(crate) struct Awaiting {
	pub(crate) seq: u16,
	/// NNSE frame to retransmit; `None` on the classic, which never retransmits.
	pub(crate) frame: Option<NnseFrame>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Timer {
	ClassicAddrRequest,
	NnseAddrRepeat,
	Login,
	Retransmit(u16),
	ShowDialog,
	Reboot,
	ReturnToBus,
	AutoOff,
}

pub(crate) enum Link {
	Classic(ClassicLink),
	Nnse(NnseLink),
}

#[derive(Clone, Copy, Debug)]
enum ClockMode {
	Simulated,
	RealTime { origin: Instant, base: Duration },
}

pub(crate) struct Device {
	pub(crate) profile: Profile,
	clock: ClockMode,
	pub(crate) now: Duration,
	pub(crate) present: bool,
	pub(crate) enumeration: u64,
	hook: Option<PresenceHook>,
	rx: Vec<u8>,
	pub(crate) inq: VecDeque<InItem>,
	pub(crate) out: VecDeque<OutItem>,
	pub(crate) awaiting: Option<Awaiting>,
	pub(crate) link: Link,
	pub(crate) nnse_seq: u16,
	pub(crate) nav_addr: u16,
	pub(crate) sessions: HashMap<(u16, u16), Session>,
	pub(crate) host_put: Option<HostPut>,
	pub(crate) dead_clients: HashSet<u16>,
	pub(crate) device_client: u16,
	pub(crate) fs: Fs,
	pub(crate) screen: Screen,
	pub(crate) keys: Vec<Key>,
	/// When the last key arrived, and how many keys came sooner than [`KEY_GAP`] after the one before.
	pub(crate) last_key: Option<Duration>,
	pub(crate) key_bursts: u32,
	/// `83` replies the host sent to our NNSE ADDRESS `03` (node reset) requests.
	pub(crate) node_resets: u32,
	pub(crate) dialog: Option<Dialog>,
	/// The next dialog and whether its replacement frame (no dialog) has been shown.
	pending_dialog: Option<Dialog>,
	dialog_transition: bool,
	dialog_transition_time: Duration,
	timestamps: Timestamps,
	boot_at: Duration,
	pub(crate) os_refusal: Option<u8>,
	pub(crate) put_latency: Duration,
	pub(crate) installed: Vec<Vec<u8>>,
	pub(crate) faults: Faults,
	pub(crate) rng: Rng,
	timers: Vec<(Duration, u64, Timer)>,
	timer_order: u64,
	frames: Vec<FrameRecord>,
	pub(crate) reboots: u32,
	last_activity: Duration,
	auto_off: Option<Duration>,
	auto_zlp: bool,
	open_refusal: Option<OpenRefusal>,
	busy_opens: u32,
	/// [`SimCalculator::hold`]: host reads wait in real time.
	held: bool,
}

/// Device latencies (§2.7): ACK, typical response, delete/rmdir.
pub(crate) const ACK_LATENCY: Duration = Duration::from_millis(1);
pub(crate) const RESPONSE_LATENCY: Duration = Duration::from_millis(10);
pub(crate) const SLOW_LATENCY: Duration = Duration::from_millis(110);
/// The CX II's retransmission interval (§5.5).
pub(crate) const RETRANSMIT_INTERVAL: Duration = Duration::from_millis(1230);
/// Time off the bus after a crash or OS installation (§12.9).
pub(crate) const REBOOT_TIME: Duration = Duration::from_secs(25);
/// TI's software waits this long after each key. Keys that came faster (50 in 0.55 s) restarted a CX II-T on OS
/// 6.4, so a key sooner than this after the previous one restarts the simulated handheld.
pub(crate) const KEY_GAP: Duration = Duration::from_millis(250);
/// Non-zero padding bytes seen after CX II frames that are a multiple of 64 bytes.
const STALE_PADS: [u8; 6] = [0x97, 0x1C, 0x79, 0xCE, 0xDC, 0xF7];
/// One display frame at 60 Hz: how long a replaced dialog leaves the screen without any dialog (§12.11).
const DIALOG_TRANSITION: Duration = Duration::from_micros(16_667);

/// From the 100 % progress frame of an OS installation to the reboot.
pub(crate) const INSTALL_REBOOT_DELAY: Duration = Duration::from_millis(500);

impl Device {
	fn new(profile: Profile) -> Device {
		let screen = Screen::test_pattern(profile.lcd_width, profile.lcd_height, profile.lcd_bpp);
		let link = Device::fresh_link(&profile);
		Device {
			nnse_seq: profile.nnse_initial_seq,
			device_client: profile.device_client_base,
			profile,
			clock: ClockMode::Simulated,
			now: Duration::ZERO,
			present: true,
			enumeration: 1,
			hook: None,
			rx: Vec::new(),
			inq: VecDeque::new(),
			out: VecDeque::new(),
			awaiting: None,
			link,
			nav_addr: 0x6401,
			sessions: HashMap::new(),
			host_put: None,
			dead_clients: HashSet::new(),
			fs: Fs::new(),
			screen,
			keys: Vec::new(),
			last_key: None,
			key_bursts: 0,
			node_resets: 0,
			dialog: None,
			pending_dialog: None,
			dialog_transition: false,
			dialog_transition_time: DIALOG_TRANSITION,
			timestamps: Timestamps::SinceReboot(3600),
			boot_at: Duration::ZERO,
			os_refusal: None,
			put_latency: RESPONSE_LATENCY,
			installed: Vec::new(),
			faults: Faults::default(),
			rng: Rng::new(0x6E73_7069_7265),
			timers: Vec::new(),
			timer_order: 0,
			frames: Vec::new(),
			reboots: 0,
			last_activity: Duration::ZERO,
			auto_off: None,
			auto_zlp: true,
			open_refusal: None,
			busy_opens: 0,
			held: false,
		}
	}

	fn fresh_link(profile: &Profile) -> Link {
		match profile.family() {
			Family::Classic => Link::Classic(ClassicLink::default()),
			Family::CxII => Link::Nnse(NnseLink::default()),
		}
	}

	// ----- clock and timers -----

	fn wall(&self) -> Option<Duration> {
		match self.clock {
			ClockMode::Simulated => None,
			ClockMode::RealTime { origin, base } => Some(base + origin.elapsed()),
		}
	}

	/// In real-time mode, run everything that is due by now.
	fn catch_up(&mut self) {
		if let Some(t) = self.wall() {
			self.advance_to(t);
		}
	}

	pub(crate) fn schedule(&mut self, at: Duration, timer: Timer) {
		self.timer_order += 1;
		self.timers.push((at, self.timer_order, timer));
	}

	fn next_timer(&self) -> Option<Duration> {
		self.timers.iter().map(|t| t.0).min()
	}

	/// Run timers in order up to `t` and set the clock to `t`.
	pub(crate) fn advance_to(&mut self, t: Duration) {
		loop {
			let next = self
				.timers
				.iter()
				.enumerate()
				.filter(|(_, x)| x.0 <= t)
				.min_by_key(|(_, x)| (x.0, x.1))
				.map(|(i, _)| i);
			let Some(i) = next else { break };
			let (at, _, timer) = self.timers.remove(i);
			self.now = self.now.max(at);
			self.fire(timer);
		}
		self.now = self.now.max(t);
	}

	fn fire(&mut self, timer: Timer) {
		match timer {
			Timer::ReturnToBus => self.arrive(),
			Timer::AutoOff => {
				if let Some(limit) = self.auto_off.filter(|_| self.present) {
					let due = self.last_activity + limit;
					if self.now >= due {
						self.leave_bus(None);
					} else {
						self.schedule(due, Timer::AutoOff);
					}
				}
			}
			Timer::ShowDialog => self.show_dialog(),
			Timer::Reboot => self.reboot(REBOOT_TIME),
			_ if !self.present => {}
			Timer::ClassicAddrRequest | Timer::Login => self.classic_timer(timer),
			Timer::NnseAddrRepeat => self.nnse_addr_repeat(),
			Timer::Retransmit(seq) => self.retransmit(seq),
		}
	}

	/// Open `dialog` `after` from now, as the handheld does after a transfer's final status.
	pub(crate) fn open_dialog(&mut self, dialog: Dialog, after: Duration) {
		self.pending_dialog = Some(dialog);
		let at = self.now + after;
		self.schedule(at, Timer::ShowDialog);
	}

	fn show_dialog(&mut self) {
		if self.pending_dialog.is_none() {
			return;
		}
		if self.dialog.is_some() && !self.dialog_transition && !self.dialog_transition_time.is_zero() {
			// Replacing a dialog shows one frame without any dialog first (§12.11).
			self.dialog = None;
			self.dialog_transition = true;
			let at = self.now + self.dialog_transition_time;
			self.schedule(at, Timer::ShowDialog);
			return;
		}
		self.dialog_transition = false;
		self.dialog = self.pending_dialog.take();
	}

	/// The screen as a screenshot shows it now.
	pub(crate) fn visible_screen(&self) -> Screen {
		match &self.dialog {
			Some(d) => self.screen.with_dialog(d),
			None => self.screen.clone(),
		}
	}

	/// Seconds on the handheld's clock (file timestamps).
	pub(crate) fn device_clock(&self) -> u32 {
		match self.timestamps {
			Timestamps::SinceReboot(start) => {
				let base = if self.reboots == 0 { start } else { 0 };
				base.wrapping_add(self.now.saturating_sub(self.boot_at).as_secs() as u32)
			}
			Timestamps::Calendar(start) => start.wrapping_add(self.now.as_secs() as u32),
		}
	}

	// ----- presence -----

	fn leave_bus(&mut self, back_after: Option<Duration>) {
		if !self.present {
			return;
		}
		self.present = false;
		self.rx.clear();
		self.inq.clear();
		self.out.clear();
		self.awaiting = None;
		self.timers
			.retain(|t| matches!(t.2, Timer::ReturnToBus | Timer::ShowDialog | Timer::Reboot));
		if let Some(d) = back_after {
			let at = self.now + d;
			self.schedule(at, Timer::ReturnToBus);
		}
		if let Some(hook) = &self.hook {
			hook(false);
		}
	}

	/// Back on the bus: a new enumeration, the handshake starts as after a reset.
	fn arrive(&mut self) {
		if self.present {
			return;
		}
		self.present = true;
		self.enumeration += 1;
		self.last_activity = self.now;
		self.reset_link();
		if let Some(hook) = &self.hook {
			hook(true);
		}
	}

	/// Reboot: off the bus for `absent`, clock restarted, sessions gone, files kept.
	pub(crate) fn reboot(&mut self, absent: Duration) {
		self.leave_bus(Some(absent));
		self.reboots += 1;
		self.boot_at = self.now;
		self.nnse_seq = self.profile.nnse_initial_seq;
		self.device_client = self.profile.device_client_base;
		self.dialog = None;
		self.pending_dialog = None;
		self.last_key = None;
	}

	/// Unplug now: no return until [`SimCalculator::plug`].
	pub(crate) fn unplug(&mut self) {
		self.leave_bus(None);
	}

	/// What a USB port reset does: forget every session and restart the handshake.
	pub(crate) fn reset_link(&mut self) {
		self.rx.clear();
		self.inq.clear();
		self.out.clear();
		self.awaiting = None;
		self.sessions.clear();
		self.host_put = None;
		self.dead_clients.clear();
		self.nav_addr = 0x6401;
		self.timers.retain(|t| {
			matches!(
				t.2,
				Timer::ReturnToBus | Timer::AutoOff | Timer::ShowDialog | Timer::Reboot
			)
		});
		self.link = Device::fresh_link(&self.profile);
		match self.profile.family() {
			Family::Classic => {
				self.device_client = self.profile.device_client_base;
				self.classic_start();
			}
			Family::CxII => self.nnse_start(),
		}
		if let Some(limit) = self.auto_off {
			let at = self.now + limit;
			self.schedule(at, Timer::AutoOff);
		}
	}

	/// Phase hook for [`Fault::DisconnectAt`]: `true` if the device just left the bus.
	pub(crate) fn hit(&mut self, phase: Phase) -> bool {
		if self.faults.take(|f| *f == Fault::DisconnectAt(phase)) {
			self.unplug();
			return true;
		}
		false
	}

	// ----- IN side -----

	/// Queue one IN transfer `delay` from now, behind everything already queued (bulk IN is a FIFO).
	pub(crate) fn push_in(&mut self, mut data: Vec<u8>, delay: Duration, kind: InKind, disconnect_after: bool) {
		let mut ready_at = self.now + delay;
		if let Some(last) = self.inq.back() {
			ready_at = ready_at.max(last.ready_at);
		}
		let classic_zlp = self.profile.is_genuine_classic() && data.len().is_multiple_of(64);
		if !self.profile.is_genuine_classic() && data.len().is_multiple_of(64) {
			// The CX II ends such transfers with one extra byte instead of a zero-length packet, usually 00 but
			// sometimes a stale buffer byte (§2.6); one in four here, from the seeded generator.
			let pad = if self.rng.below(4) == 0 {
				STALE_PADS[self.rng.below(STALE_PADS.len() as u64) as usize]
			} else {
				0
			};
			data.push(pad);
		}
		self.inq.push_back(InItem {
			data,
			ready_at,
			kind,
			disconnect_after,
		});
		if classic_zlp {
			self.inq.push_back(InItem {
				data: Vec::new(),
				ready_at,
				kind: InKind::Zlp,
				disconnect_after: false,
			});
		}
	}

	/// Queue an ACK/NACK, applying [`Fault::DelayAcks`].
	pub(crate) fn push_ack(&mut self, data: Vec<u8>) {
		let mut delay = ACK_LATENCY;
		let mut extra = None;
		if let Some(Fault::DelayAcks { delay: d, .. }) =
			self.faults.armed.iter().find(|f| matches!(f, Fault::DelayAcks { .. }))
		{
			extra = Some(*d);
		}
		if let Some(d) = extra {
			self.faults.take(|f| matches!(f, Fault::DelayAcks { .. }));
			delay += d;
		}
		self.push_in(data, delay, InKind::Plain, false);
	}

	/// Whether to skip the ACK of the frame being processed ([`Fault::WithholdAcks`]).
	pub(crate) fn withhold_ack(&mut self) -> bool {
		self.faults.take(|f| matches!(f, Fault::WithholdAcks { .. }))
	}

	/// Queue an item for the stop-and-wait output.
	pub(crate) fn enqueue(&mut self, kind: OutKind, delay: Duration) {
		self.out.push_back(OutItem {
			kind,
			delay,
			disconnect_after: false,
			reboot_after: false,
		});
		self.pump();
	}

	/// Send a NavNet message from device service `src_sid` to host client `dst_sid`, applying
	/// [`Fault::SlowReplies`].
	pub(crate) fn send_nav(&mut self, src_sid: u16, dst_sid: u16, data: Vec<u8>, mut delay: Duration) {
		let slow = |f: &Fault| matches!(f, Fault::SlowReplies { service, .. } if *service == src_sid);
		let mut extra = None;
		if let Some(Fault::SlowReplies { delay: d, .. }) = self.faults.armed.iter().find(|f| slow(f)) {
			extra = Some(*d);
		}
		if let Some(d) = extra {
			self.faults.take(slow);
			delay += d;
		}
		let src_addr = self.nav_addr;
		self.enqueue(
			OutKind::Nav {
				src_addr,
				src_sid,
				dst_addr: 0x6400,
				dst_sid,
				data,
			},
			delay,
		);
	}

	/// Mark the last queued output item to reboot the device shortly after it goes out.
	pub(crate) fn reboot_after_last(&mut self) {
		if let Some(last) = self.out.back_mut() {
			last.reboot_after = true;
		}
	}

	/// Mark the last queued output item to unplug the device right after the host reads it.
	pub(crate) fn disconnect_after_last(&mut self) {
		if let Some(last) = self.out.back_mut() {
			last.disconnect_after = true;
		} else if let Some(last) = self.inq.back_mut() {
			last.disconnect_after = true;
		}
	}

	/// Move the head of the stop-and-wait queue onto the pipe if nothing is waiting for an ACK.
	pub(crate) fn pump(&mut self) {
		while self.awaiting.is_none() && self.present {
			let Some(item) = self.out.pop_front() else { return };
			if item.reboot_after {
				let at = self.now + item.delay + INSTALL_REBOOT_DELAY;
				self.schedule(at, Timer::Reboot);
			}
			match self.link {
				Link::Classic(_) => self.classic_send(item.kind, item.delay, item.disconnect_after),
				Link::Nnse(_) => self.nnse_send(item.kind, item.delay, item.disconnect_after),
			}
		}
	}

	/// The device's own client IDs for sessions it opens (LOGIN, notifications).
	pub(crate) fn next_device_client(&mut self) -> u16 {
		let id = self.device_client;
		self.device_client = if id == 0xFFFF { 0x8000 } else { id + 1 };
		id
	}

	fn record(&mut self, direction: Direction, data: &[u8], lost: bool) {
		self.frames.push(FrameRecord {
			at: self.now,
			direction,
			data: data.to_vec(),
			lost,
		});
	}

	fn count_bytes(&mut self, n: usize) -> bool {
		let Some(i) = self
			.faults
			.armed
			.iter()
			.position(|f| matches!(f, Fault::DisconnectAfterBytes(_)))
		else {
			return false;
		};
		if let Fault::DisconnectAfterBytes(left) = &mut self.faults.armed[i]
			&& (n as u64) < *left
		{
			*left -= n as u64;
			return false;
		}
		self.faults.armed.remove(i);
		self.unplug();
		true
	}

	fn lose(&mut self, dir: Direction) -> bool {
		if self
			.faults
			.take(|f| matches!(f, Fault::Drop { dir: d, .. } if *d == dir))
		{
			return true;
		}
		let percent = self.faults.armed.iter().find_map(|f| match f {
			Fault::Lossy { dir: d, percent } if *d == dir => Some(*percent),
			_ => None,
		});
		percent.is_some_and(|p| self.rng.below(100) < u64::from(p))
	}

	fn corrupt(&mut self, dir: Direction, data: &mut [u8]) {
		if self
			.faults
			.take(|f| matches!(f, Fault::CorruptChecksum { dir: d, .. } if *d == dir))
		{
			// NNSE checksum or NavNet header checksum.
			let at = if self.profile.family() == Family::CxII { 10 } else { 15 };
			if let Some(b) = data.get_mut(at) {
				*b ^= 0xA5;
			}
		}
	}

	// ----- OUT side -----

	/// One bulk OUT transfer from the host, split into USB packets: a transfer only ends at a short packet
	/// or a zero-length packet, so a multiple of the packet size merges with the next write (§2.6).
	fn usb_out(&mut self, data: &[u8]) {
		// With auto-ZLP (the `Transport` contract) every write ends its transfer; raw mode is the bare USB rule.
		self.record(Direction::Out, data, false);
		self.last_activity = self.now;
		if data.is_empty() {
			if !self.rx.is_empty() {
				let t = std::mem::take(&mut self.rx);
				self.transfer(t);
			}
			return;
		}
		self.rx.extend_from_slice(data);
		if self.auto_zlp || !data.len().is_multiple_of(self.profile.max_packet()) {
			let t = std::mem::take(&mut self.rx);
			self.transfer(t);
		}
	}

	fn transfer(&mut self, mut t: Vec<u8>) {
		if self.faults.has(|f| *f == Fault::Stall) || self.lose(Direction::Out) {
			return;
		}
		self.corrupt(Direction::Out, &mut t);
		let twice = self.faults.take(|f| {
			matches!(
				f,
				Fault::Duplicate {
					dir: Direction::Out,
					..
				}
			)
		});
		for _ in 0..if twice { 2 } else { 1 } {
			if !self.present {
				return;
			}
			match self.link {
				Link::Classic(_) => self.classic_rx(&t),
				Link::Nnse(_) => self.nnse_rx(&t),
			}
		}
	}
}

/// A simulated TI-Nspire handheld and an open handle to it.
///
/// Clones share the device; each handle belongs to one USB enumeration and fails with
/// [`TransportError::Disconnected`] once the device has left the bus (unplug, power-off, reboot), like a libusb
/// handle. Inspection and control methods work on any clone at any time.
#[derive(Clone)]
pub struct SimCalculator {
	shared: Arc<Mutex<Device>>,
	/// Wakes reads parked by [`SimCalculator::hold`].
	released: Arc<Condvar>,
	enumeration: u64,
}

impl std::fmt::Debug for SimCalculator {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let d = self.lock();
		f.debug_struct("SimCalculator")
			.field("model", &d.profile.model)
			.field("present", &d.present)
			.field("now", &d.now)
			.finish()
	}
}

impl SimCalculator {
	/// A handheld that is plugged in and has just been opened and reset by the host: the handshake starts
	/// (NNSE ADDR request queued; classic address request after 0.5 s).
	pub fn new(profile: Profile) -> SimCalculator {
		let mut dev = Device::new(profile);
		dev.reset_link();
		SimCalculator {
			shared: Arc::new(Mutex::new(dev)),
			released: Arc::new(Condvar::new()),
			enumeration: 1,
		}
	}

	pub(crate) fn lock(&self) -> MutexGuard<'_, Device> {
		self.shared.lock().unwrap_or_else(|e| e.into_inner())
	}

	fn alive(&self, dev: &Device) -> Result<(), TransportError> {
		if dev.present && dev.enumeration == self.enumeration {
			Ok(())
		} else {
			Err(TransportError::Disconnected)
		}
	}

	/// Seed the generator behind [`Fault::Lossy`] and [`Fault::Garbage`].
	pub fn set_seed(&self, seed: u64) {
		self.lock().rng = Rng::new(seed);
	}

	/// Follow the wall clock instead of the simulated one: reads really wait, timers fire on time.
	pub fn set_real_time(&self, on: bool) {
		let mut d = self.lock();
		d.catch_up();
		d.clock = if on {
			ClockMode::RealTime {
				origin: Instant::now(),
				base: d.now,
			}
		} else {
			ClockMode::Simulated
		};
	}

	/// The profile the device was built from.
	pub fn profile(&self) -> Profile {
		self.lock().profile.clone()
	}

	// ----- host-side USB operations -----

	/// USB port reset (what every host does after opening, §2.4): the device drops its sessions and starts a
	/// new handshake. Fails if the device is not on the bus.
	pub fn usb_reset(&self) -> Result<(), TransportError> {
		let mut d = self.lock();
		d.catch_up();
		if !d.present {
			return Err(TransportError::Disconnected);
		}
		d.reset_link();
		Ok(())
	}

	/// Open a new handle without resetting, as a second host process would. An NNSE device keeps its old
	/// session and stays silent (§2.8); call [`usb_reset`](Self::usb_reset) on the new handle to recover.
	pub fn open(&self) -> Result<SimCalculator, TransportError> {
		let mut d = self.lock();
		d.catch_up();
		if !d.present {
			return Err(TransportError::Disconnected);
		}
		match d.open_refusal {
			Some(OpenRefusal::PermissionDenied) => {
				return Err(TransportError::PermissionDenied(
					"no udev rule for the simulated device".into(),
				));
			}
			Some(OpenRefusal::Busy) => return Err(TransportError::Busy("held by another process".into())),
			Some(OpenRefusal::Lost) => return Err(TransportError::Disconnected),
			None => {}
		}
		if d.busy_opens > 0 {
			d.busy_opens -= 1;
			return Err(TransportError::Busy("interface is busy".into()));
		}
		if let Link::Nnse(n) = &mut d.link {
			n.go_stale();
		}
		Ok(SimCalculator {
			shared: Arc::clone(&self.shared),
			released: Arc::clone(&self.released),
			enumeration: d.enumeration,
		})
	}

	/// Open a new handle and reset the device: the normal way to (re)connect.
	pub fn reopen(&self) -> Result<SimCalculator, TransportError> {
		let h = self.open()?;
		h.usb_reset()?;
		Ok(h)
	}

	/// Make [`open`](Self::open), [`reopen`](Self::reopen) and [`crate::SimBus::open`] fail as on a device
	/// without a udev rule, held by another process or lost after its port reset; `None` allows opening again.
	pub fn set_open_refusal(&self, refusal: Option<OpenRefusal>) {
		self.lock().open_refusal = refusal;
	}

	/// Make the next `count` opens fail with `Busy`, as a claim does while the kernel still holds interface 0
	/// for a handle that was just closed.
	pub fn set_busy_opens(&self, count: u32) {
		self.lock().busy_opens = count;
	}

	/// `true` (default, the [`Transport`] contract): every write is a complete transfer, as if the transport
	/// sent a zero-length packet after multiples of the packet size. `false`: bare USB, where a write of a
	/// multiple of the packet size (512 B on the CX II, 64 B on classic handhelds) does not end the transfer
	/// and merges with the next one, so the frame is lost unless a zero-length write or a padding byte
	/// follows (§2.6).
	pub fn set_auto_zlp(&self, on: bool) {
		self.lock().auto_zlp = on;
	}

	// ----- presence -----

	/// Pull the cable: the device leaves the bus until [`plug`](Self::plug).
	pub fn unplug(&self) {
		self.lock().unplug();
	}

	/// Plug the cable back in: a new enumeration; open it again with [`reopen`](Self::reopen).
	pub fn plug(&self) {
		let mut d = self.lock();
		d.timers.retain(|t| t.2 != Timer::ReturnToBus);
		d.arrive();
	}

	/// The handheld turns itself off (or auto power-off strikes) and disappears from USB (§2.8) until
	/// [`power_on`](Self::power_on). Not to be confused with [`Transport::sleep`], which lets simulated time pass.
	pub fn power_off(&self) {
		self.unplug();
	}

	/// The handheld is switched on again.
	pub fn power_on(&self) {
		self.plug();
	}

	/// Turn off after this much time without host traffic, like the real auto power-off (`None` = never,
	/// the default).
	pub fn set_auto_power_off(&self, after: Option<Duration>) {
		let mut d = self.lock();
		d.auto_off = after;
		d.timers.retain(|t| t.2 != Timer::AutoOff);
		if let Some(limit) = after {
			let at = d.last_activity.max(d.now) + limit;
			d.schedule(at, Timer::AutoOff);
		}
	}

	/// Whether the device is on the bus.
	pub fn is_present(&self) -> bool {
		let mut d = self.lock();
		d.catch_up();
		d.present
	}

	// ----- time -----

	/// Simulated time since the simulator was created.
	pub fn now(&self) -> Duration {
		let mut d = self.lock();
		d.catch_up();
		d.now
	}

	/// Park the host's reads, as a handheld that is slow to answer: a read waits in real time, up to its timeout,
	/// and no simulated time passes, until [`release`](Self::release). The device still takes host transfers.
	/// Lets a test act while another thread is inside a request.
	pub fn hold(&self) {
		self.lock().held = true;
	}

	/// End [`hold`](Self::hold): parked reads go on at once.
	pub fn release(&self) {
		self.lock().held = false;
		self.released.notify_all();
	}

	/// Let simulated time pass (timers fire: retransmissions, address requests, return after a reboot).
	pub fn advance(&self, by: Duration) {
		let mut d = self.lock();
		let t = d.now + by;
		d.advance_to(t);
	}

	/// The handheld's clock in seconds, as used for file timestamps.
	pub fn device_clock(&self) -> u32 {
		let mut d = self.lock();
		d.catch_up();
		d.device_clock()
	}

	/// Choose how the handheld's clock runs (default: [`Timestamps::SinceReboot`] starting at 3600 s).
	pub fn set_timestamps(&self, t: Timestamps) {
		self.lock().timestamps = t;
	}

	// ----- faults -----

	/// Arm a fault. Counted faults with a count of 0 are ignored.
	pub fn inject(&self, fault: Fault) {
		let zero = matches!(
			fault,
			Fault::Drop { count: 0, .. }
				| Fault::CorruptChecksum { count: 0, .. }
				| Fault::Duplicate { count: 0, .. }
				| Fault::DelayAcks { count: 0, .. }
				| Fault::SlowReplies { count: 0, .. }
				| Fault::WithholdAcks { count: 0 }
				| Fault::Garbage { count: 0 }
		);
		if !zero {
			self.lock().faults.armed.push(fault);
		}
	}

	/// Disarm every fault; a stalled device resumes.
	pub fn clear_faults(&self) {
		let mut d = self.lock();
		d.faults.armed.clear();
		d.pump();
	}

	/// Faults still armed.
	pub fn faults(&self) -> Vec<Fault> {
		self.lock().faults.armed.clone()
	}

	/// Refuse the next OS installations at once with `FF code` (e.g. `0x20` type not recognised, `0x80`
	/// anti-downgrade); `None` accepts them.
	pub fn set_os_install_refusal(&self, code: Option<u8>) {
		self.lock().os_refusal = code;
	}

	/// Time from an upload's last data to its final status, while the handheld stores the document. The
	/// transfer dialog follows the status, as on the handheld. Default 10 ms.
	pub fn set_put_latency(&self, latency: Duration) {
		self.lock().put_latency = latency;
	}

	// ----- state -----

	/// Run `f` on the filesystem (setup and inspection). Timestamps for files added here come from
	/// [`device_clock`](Self::device_clock).
	pub fn with_fs<R>(&self, f: impl FnOnce(&mut Fs) -> R) -> R {
		f(&mut self.lock().fs)
	}

	/// Add a file (and missing parent folders), timestamped with the device clock.
	pub fn add_file(&self, path: &str, data: &[u8]) -> Result<(), u8> {
		let mut d = self.lock();
		let t = d.device_clock();
		d.fs.add_file(path, data, t)
	}

	/// Add a folder (and missing parents), timestamped with the device clock.
	pub fn add_dir(&self, path: &str) -> Result<(), u8> {
		let mut d = self.lock();
		let t = d.device_clock();
		d.fs.add_dir(path, t)
	}

	/// Contents of the file stored under exactly `path`, if any. Case-sensitive, so a test can check which
	/// case the handheld kept; the handheld itself matches names case-insensitively (§12.9).
	pub fn file(&self, path: &str) -> Option<Vec<u8>> {
		self.lock().fs.read_exact(path).ok().map(<[u8]>::to_vec)
	}

	/// Send `data` to the host's file service under the name `path`, as a handheld sends a document to another
	/// one: a PutFile the other way round (§12.12). `stop_after` ends it with a disconnect after that many chunks.
	pub fn send_to_host(&self, path: &str, data: &[u8], stop_after: Option<usize>) {
		self.lock().put_to_host(path, data.to_vec(), stop_after);
	}

	/// The host's final status for the last [`send_to_host`](Self::send_to_host): `None` until it came.
	pub fn host_status(&self) -> Option<u8> {
		self.lock().host_put.as_ref().and_then(|p| p.status)
	}

	/// Replace the framebuffer (defaults to [`Screen::test_pattern`] in the profile's format).
	pub fn set_screen(&self, screen: Screen) {
		self.lock().screen = screen;
	}

	/// The framebuffer, without any dialog.
	pub fn screen(&self) -> Screen {
		self.lock().screen.clone()
	}

	/// What a screenshot would show now (the framebuffer with the open dialog drawn on top).
	pub fn visible_screen(&self) -> Screen {
		let mut d = self.lock();
		d.catch_up();
		d.visible_screen()
	}

	/// How long a replaced dialog leaves the screen without any dialog before the new one is drawn (default one
	/// display frame, about 17 ms; zero skips the blank frame).
	pub fn set_dialog_transition(&self, d: Duration) {
		self.lock().dialog_transition_time = d;
	}

	/// Key presses received, oldest first.
	pub fn keys(&self) -> Vec<Key> {
		self.lock().keys.clone()
	}

	/// Keys that arrived less than 250 ms (TI's pause) after the previous key. Each one restarted the handheld,
	/// as such a burst restarted a real one, and was lost. A host that paces its keys keeps this at 0.
	pub fn key_bursts(&self) -> u32 {
		self.lock().key_bursts
	}

	/// CX II: send an NNSE ADDRESS request with opcode `03`, which asks the host to reset this node (TI's host
	/// answers `83`, protocol.md §5.6). The real handheld was never seen to send it. No effect on classic framing.
	pub fn request_node_reset(&self) {
		self.lock().nnse_node_reset();
	}

	/// How many `83` replies to [`request_node_reset`](Self::request_node_reset) the host sent.
	pub fn node_resets(&self) -> u32 {
		self.lock().node_resets
	}

	/// The dialog open on the handheld now, if any. Transfer dialogs appear 180-260 ms after the final
	/// status; Esc (or Enter) closes the open one.
	pub fn dialog(&self) -> Option<Dialog> {
		let mut d = self.lock();
		d.catch_up();
		d.dialog.clone()
	}

	/// Every bulk transfer so far.
	pub fn frames(&self) -> Vec<FrameRecord> {
		self.lock().frames.clone()
	}

	/// Forget the recorded transfers.
	pub fn clear_frames(&self) {
		self.lock().frames.clear();
	}

	/// How often the device rebooted (crash or OS installation).
	pub fn reboot_count(&self) -> u32 {
		self.lock().reboots
	}

	/// Link state as the device sees it.
	pub fn link_state(&self) -> LinkState {
		let mut d = self.lock();
		d.catch_up();
		if !d.present {
			return LinkState::Absent;
		}
		match &d.link {
			Link::Classic(c) => c.state(),
			Link::Nnse(n) => n.state(),
		}
	}

	/// The time the host sent in the NNSE TIME reply, once answered.
	pub fn host_time(&self) -> Option<u32> {
		match &self.lock().link {
			Link::Nnse(n) => n.host_time,
			Link::Classic(_) => None,
		}
	}

	/// The time zone in the same reply: seconds west of UTC and the daylight-saving flag.
	pub fn host_zone(&self) -> Option<(i32, u32)> {
		match &self.lock().link {
			Link::Nnse(n) => n.host_zone,
			Link::Classic(_) => None,
		}
	}

	/// OS images installed successfully, oldest first.
	pub fn installed_os_images(&self) -> Vec<Vec<u8>> {
		self.lock().installed.clone()
	}

	/// The running OS version (changes after an installation).
	pub fn os_version(&self) -> Version {
		self.lock().profile.os_version
	}

	/// Set the device's next sequence number (to replay captures): the NNSE counter, or the classic NavNet
	/// sequence number (low byte; 0 becomes 1).
	pub fn set_next_seq(&self, seq: u16) {
		let mut d = self.lock();
		d.nnse_seq = seq;
		if let Link::Classic(c) = &mut d.link {
			c.next_seq = (seq as u8).max(1);
		}
	}

	/// Set the next client ID the device allocates for its own sessions (to replay captures).
	pub fn set_device_client(&self, id: u16) {
		self.lock().device_client = id;
	}

	pub(crate) fn set_presence_hook(&self, hook: Option<PresenceHook>) {
		self.lock().hook = hook;
	}
}

impl Transport for SimCalculator {
	fn family(&self) -> Family {
		self.lock().profile.family()
	}

	fn write(&mut self, data: &[u8], _timeout: Duration) -> Result<(), TransportError> {
		let mut d = self.lock();
		d.catch_up();
		self.alive(&d)?;
		if d.count_bytes(data.len()) {
			return Err(TransportError::Disconnected);
		}
		d.usb_out(data);
		Ok(())
	}

	/// Let `d` pass in simulated time (timers fire: retransmissions, dialogs, the return after a reboot); in
	/// real-time mode the thread really sleeps.
	fn sleep(&mut self, d: Duration) {
		let real = self.lock().wall().is_some();
		if real {
			std::thread::sleep(d);
			self.lock().catch_up();
		} else {
			self.advance(d);
		}
	}

	fn reset(&mut self) -> Result<(), TransportError> {
		let d = self.lock();
		self.alive(&d)?;
		drop(d);
		self.usb_reset()
	}

	fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, TransportError> {
		let start = {
			let mut d = self.lock();
			d.catch_up();
			d.now
		};
		let deadline = start + timeout;
		let real_deadline = Instant::now().checked_add(timeout);
		loop {
			let mut d = self.lock();
			d.catch_up();
			self.alive(&d)?;
			if d.held {
				let left = real_deadline.map_or(Duration::from_secs(86_400), |t| {
					t.saturating_duration_since(Instant::now())
				});
				if left.is_zero() {
					return Err(TransportError::Timeout);
				}
				drop(self.released.wait_timeout(d, left));
				continue;
			}
			let stalled = d.faults.has(|f| *f == Fault::Stall);
			if !stalled {
				if d.faults.take(|f| matches!(f, Fault::Garbage { .. })) {
					let len = 1 + d.rng.below(64) as usize;
					let junk: Vec<u8> = (0..len).map(|_| d.rng.next() as u8).collect();
					let n = len.min(buf.len());
					buf[..n].copy_from_slice(&junk[..n]);
					d.record(Direction::In, &junk[..n], false);
					return Ok(n);
				}
				if d.inq.front().is_some_and(|i| i.ready_at <= d.now) {
					if let Some(n) = self.deliver(&mut d, buf)? {
						return Ok(n);
					}
					continue;
				}
			}
			let head = if stalled {
				None
			} else {
				d.inq.front().map(|i| i.ready_at)
			};
			let next = [head, d.next_timer()].into_iter().flatten().min();
			match (next, d.wall()) {
				(Some(t), None) if t <= deadline => d.advance_to(t),
				(_, None) => {
					d.advance_to(deadline);
					return Err(TransportError::Timeout);
				}
				(next, Some(now)) => {
					if now >= deadline {
						return Err(TransportError::Timeout);
					}
					let until = next.unwrap_or(deadline).min(deadline).max(now);
					drop(d);
					std::thread::sleep((until - now).max(Duration::from_micros(200)));
				}
			}
		}
	}
}

impl SimCalculator {
	/// Hand the head IN transfer to the host. `Ok(None)` when a fault swallowed it.
	fn deliver(&self, d: &mut Device, buf: &mut [u8]) -> Result<Option<usize>, TransportError> {
		let Some(mut item) = d.inq.pop_front() else {
			return Ok(None);
		};
		if item.kind == InKind::Zlp {
			// A zero-length packet the host did not absorb with a larger buffer.
			d.record(Direction::In, &[], false);
			return Ok(Some(0));
		}
		if let InKind::Awaited(seq) = item.kind {
			let at = d.now + RETRANSMIT_INTERVAL;
			if d.profile.family() == Family::CxII {
				d.schedule(at, Timer::Retransmit(seq));
			}
		}
		if d.count_bytes(item.data.len()) {
			return Err(TransportError::Disconnected);
		}
		if d.lose(Direction::In) {
			d.record(Direction::In, &item.data, true);
			if item.disconnect_after {
				d.unplug();
			}
			return Ok(None);
		}
		d.corrupt(Direction::In, &mut item.data);
		if d.faults
			.take(|f| matches!(f, Fault::Duplicate { dir: Direction::In, .. }))
		{
			let mut copy = item.clone();
			copy.kind = InKind::Plain;
			copy.disconnect_after = false;
			d.inq.push_front(copy);
		}
		let len = item.data.len();
		let n = if buf.len() >= len {
			if d.inq.front().is_some_and(|i| i.kind == InKind::Zlp) && buf.len() > len {
				d.inq.pop_front();
			}
			len
		} else if !buf.is_empty() && buf.len().is_multiple_of(d.profile.max_packet()) {
			// The rest stays for the next read, as with a libusb buffer of whole packets.
			let rest = item.data.split_off(buf.len());
			d.inq.push_front(InItem {
				data: rest,
				ready_at: d.now,
				kind: InKind::Plain,
				disconnect_after: item.disconnect_after,
			});
			item.disconnect_after = false;
			buf.len()
		} else {
			d.record(Direction::In, &item.data, true);
			return Err(TransportError::Io(format!(
				"overflow: {len}-byte transfer into a {}-byte buffer",
				buf.len()
			)));
		};
		buf[..n].copy_from_slice(&item.data[..n]);
		d.record(Direction::In, &item.data[..n], false);
		if item.disconnect_after {
			d.unplug();
		}
		Ok(Some(n))
	}
}
