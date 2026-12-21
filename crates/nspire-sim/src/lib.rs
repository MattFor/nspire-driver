//! Device-side simulator of TI-Nspire handhelds, the test oracle for every crate of nspire-driver.
//!
//! [`SimCalculator`] implements [`nspire_link::Transport`]: the host writes bulk OUT transfers and reads bulk IN
//! transfers exactly as it would over USB, and the simulator answers byte for byte like the real handheld
//! described in `docs/protocol.md` (every fixture of §15 replays byte-exactly), for every model of §2.2
//! ([`Model`], [`Profile`]):
//!
//! - classic framing: address request every 5 s until assigned, seq 1-255 with the wrap to 1, ACK/NACK, seq 0
//!   and disconnected client IDs ignored, LOGIN per OS version, big packets only on the CX II;
//! - NNSE framing: device-driven handshake (ADDR, service 8, TIME), ACKs, retransmission every 1.23 s with
//!   `opt 09`, duplicate and stale-frame detection, NNSE echo, silence for unknown services, a padding byte
//!   after IN frames that are a multiple of 64 bytes;
//! - services: echo, device information (CX II extended records too), screenshot with TI's own RLE encoder,
//!   key presses, file management with OS 6.4 semantics (transfer dialogs, `FF 18`, `FF 0C`, `FF 0F`, wedged
//!   session after `FF 09`, the post-GetFile notifications, the NewFolder crash), OS installation;
//! - a document that the handheld sends to the host's file service, from TI's code, not from a handheld;
//! - re-open without reset (the NNSE device stays silent), unplug, power-off, reboot and re-enumeration.
//!
//! # Opening a simulated device
//!
//! [`SimCalculator::new`] returns a handle to a handheld that is plugged in and has just been opened and reset,
//! so a host can start the handshake at once. Give it to the code under test (for example `nspire_link::Device`)
//! and keep a clone: clones share the device, so the test can inject faults and inspect state while the host
//! owns its handle. [`SimCalculator::reopen`] is a second open with port reset, [`SimCalculator::open`] one
//! without (§2.8), [`nspire_link::Transport::reset`] a port reset on an open handle. A handle dies with
//! `Disconnected` once the device leaves the bus, like a libusb handle.
//!
//! Time is simulated: a read with nothing pending advances the device clock (firing retransmissions, address
//! requests, delayed answers, the return after a reboot) and returns [`nspire_link::TransportError::Timeout`]
//! without sleeping, so tests are fast and deterministic. [`SimCalculator::advance`] lets time pass without a
//! read, and [`nspire_link::Transport::sleep`] is implemented the same way, so a host's pauses cost no wall time;
//! [`SimCalculator::set_real_time`] follows the wall clock instead.
//!
//! By default every write is a complete transfer, as the [`nspire_link::Transport`] contract promises (the USB
//! transport adds the zero-length packet). [`SimCalculator::set_auto_zlp`]`(false)` gives bare USB, where a
//! host frame of exactly 512 bytes (64 on classic handhelds) is lost, with the next one, unless a zero-length
//! write or a padding byte follows (§2.6).
//!
//! ```
//! use std::time::Duration;
//! use nspire_link::Transport;
//! use nspire_sim::{codec::NnseFrame, LinkState, Model, SimCalculator};
//!
//! let sim = SimCalculator::new(Model::NspireCx2TCas.profile());
//! sim.add_file("/School/notes.tns", b"hello").unwrap();
//! let mut host = sim.clone(); // what the code under test would own
//!
//! // Right after the reset the handheld sends its NNSE ADDR request.
//! let mut buf = [0u8; 4096];
//! let n = host.read(&mut buf, Duration::from_secs(2)).unwrap();
//! let addr = NnseFrame::decode(&buf[..n]).unwrap();
//! assert_eq!((addr.service, addr.src, addr.dst), (0x01, 0xFF, 0xFF));
//! assert_eq!(sim.link_state(), LinkState::WaitingForAddress);
//!
//! // Unanswered, it repeats the request 15 s later: in simulated time, instantly.
//! let n = host.read(&mut buf, Duration::from_secs(20)).unwrap();
//! assert_eq!(NnseFrame::decode(&buf[..n]).unwrap().seq, addr.seq + 1);
//! assert_eq!(sim.now(), Duration::from_secs(15));
//! ```
//!
//! # Faults
//!
//! [`SimCalculator::inject`] arms a [`Fault`]: lost, corrupted, duplicated or garbage transfers in either
//! [`Direction`], random loss from a seeded generator ([`SimCalculator::set_seed`]), delayed or withheld ACKs
//! (a withheld NNSE ACK is what libnspire reports as "Busy"), unplug after N bytes or at a [`Phase`], a
//! stalled device, full storage. [`SimCalculator::set_open_refusal`] makes opening fail with
//! `PermissionDenied` or `Busy`; [`SimCalculator::unplug`], [`SimCalculator::power_off`] and
//! [`SimCalculator::set_auto_power_off`] take the device off the bus; [`SimCalculator::set_os_install_refusal`]
//! refuses OS images.
//!
//! ```
//! use std::time::Duration;
//! use nspire_link::{Transport, TransportError};
//! use nspire_sim::{Direction, Fault, Model, Phase, SimCalculator};
//!
//! let sim = SimCalculator::new(Model::NspireCx.profile());
//! sim.set_seed(7);
//! sim.inject(Fault::Lossy { dir: Direction::In, percent: 10 });
//! sim.inject(Fault::DisconnectAt(Phase::FileUpload));
//! assert_eq!(sim.faults().len(), 2);
//! sim.clear_faults();
//!
//! sim.unplug();
//! let mut host = sim.clone();
//! assert!(matches!(host.read(&mut [0u8; 4096], Duration::from_secs(1)), Err(TransportError::Disconnected)));
//! sim.plug();
//! let _fresh = sim.reopen().unwrap();
//! ```
//!
//! # Inspection
//!
//! [`SimCalculator::with_fs`] (setup and inspection of the [`Fs`]), [`SimCalculator::add_file`],
//! [`SimCalculator::file`], [`SimCalculator::keys`], [`SimCalculator::dialog`],
//! [`SimCalculator::visible_screen`], [`SimCalculator::frames`] (every transfer, both directions),
//! [`SimCalculator::reboot_count`], [`SimCalculator::link_state`], [`SimCalculator::host_time`],
//! [`SimCalculator::installed_os_images`], [`SimCalculator::os_version`]. [`SimCalculator::set_screen`] replaces
//! the default home-screen-like [`Screen::test_pattern`]; [`SimCalculator::set_timestamps`] switches the file
//! clock from seconds since reboot to calendar time. OS images the simulator accepts are built with
//! [`os_image`].
//!
//! # Hotplug
//!
//! ```
//! use std::time::Duration;
//! use nspire_sim::{BusEvent, Model, SimBus, SimCalculator};
//!
//! let bus = SimBus::new();
//! let events = bus.subscribe();
//! let sim = SimCalculator::new(Model::NspireCx2.profile());
//! let id = bus.attach(&sim);
//! assert!(matches!(events.try_recv(), Ok(BusEvent::Arrived(d)) if d.product_id == 0xE022));
//! let _handle = bus.open(id).unwrap(); // open + port reset, as a host does
//!
//! // A reboot (OS install, NewFolder crash) or power-off leaves and re-enters the bus with a new address.
//! sim.power_off();
//! assert!(matches!(events.try_recv(), Ok(BusEvent::Left(_))));
//! sim.power_on();
//! assert!(matches!(events.try_recv(), Ok(BusEvent::Arrived(_))));
//! bus.detach(id);
//! assert!(bus.devices().is_empty());
//! ```
//!
//! # Where the spec is silent
//!
//! The simulator then follows OS 6.4 where it can and otherwise picks one documented answer; host code should
//! not depend on these:
//!
//! - GetFile on a folder, PutFile onto a folder's name, Copy onto a folder: `FF 0C`. Rename of a folder into
//!   itself or its own subtree (also through a case variant of its name), NewFolder below the first level on
//!   OS 1.x, DeleteFolder of `/`: `FF 14`. None of these was tried on hardware. NewFolder or Rename
//!   into a missing folder, DeleteFolder on a file: `FF 0A`. A path that is not absolute or has an empty
//!   component: `FF 0A` (lookups) or `FF 14` (creation).
//! - Name rules: only `:` and `?` are refused (`FF 16`); names match case-insensitively for ASCII letters
//!   only (non-ASCII case folding is untested); PutFile, Copy and Rename targets of 247-259 bytes get `FF 13`, any path of 260 bytes or more `FF 07`. NewFolder paths of
//!   247-259 bytes reboot OS ≥ 5 (the real crash was at 251), and give `FF 13` on classic OSes for folder
//!   names of 230 bytes or more (tilibs).
//! - Storage full: `FF 02` after the data, like `FF 09`. A transfer that another request interrupts is
//!   abandoned and the request handled.
//! - OS installation: the image must start with `TI-Nspire<extension>` and a space or NUL ([`os_image`]); the
//!   CX II answers `04` to the first chunk and validates after the second, classic models validate after the
//!   first; progress 0-100 % in steps of 10 (CX II adds 101); 0.5 s after the 100 % frame goes out the device
//!   reboots for 25 s, whether later frames are acknowledged or not and even across a port reset.
//! - Latencies: ACK 1 ms, answers 10 ms, delete/rmdir 110 ms, screenshot header 20 ms; dialogs 250 ms
//!   (PutFile), 260 ms (GetFile, after the host's `FF 00`) and 200 ms (DeleteFile) after the final status.
//!   Enter closes a dialog like Esc (the real "Open" button is not modelled).
//! - NNSE stream frames before the TIME reply are ignored (no ACK): §5.6 has the link up only after it.
//! - The padding byte after CX II frames that are a multiple of 64 bytes is `00` three times in four, else one
//!   of the stale values seen on hardware (seeded); a replaced dialog leaves one blank display frame (17 ms,
//!   [`SimCalculator::set_dialog_transition`]).
//! - The NNSE device retransmits without limit; the classic device never does. Retransmission timing starts
//!   when the host reads the frame.

mod bus;
mod classic;
pub mod codec;
mod device;
mod fault;
pub mod fs;
mod nnse;
pub mod profile;
pub mod screen;
mod services;

pub use bus::{BusEvent, DeviceId, SimBus, UsbDevice};
pub use device::{Dialog, FrameRecord, LinkState, OpenRefusal, SimCalculator, Timestamps};
pub use fault::{Direction, Fault, Phase};
pub use fs::{Entry, Fs};
pub use profile::{Login, Model, Profile, Quirks};
pub use screen::Screen;
pub use services::os_image;
