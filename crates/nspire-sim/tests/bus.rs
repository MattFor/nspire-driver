//! The virtual USB bus: attach/detach, events, re-enumeration after reboots and power-off, open refusals.

mod common;

use std::sync::mpsc::Receiver;
use std::time::Duration;

use common::{Host, HostError};
use nspire_link::{Family, TransportError};
use nspire_sim::{BusEvent, Model, OpenRefusal, Profile, SimBus, SimCalculator};

fn events(rx: &Receiver<BusEvent>) -> Vec<BusEvent> {
	rx.try_iter().collect()
}

#[test]
fn attach_open_detach() {
	let bus = SimBus::new();
	let rx = bus.subscribe();
	let a = bus.attach(&SimCalculator::new(Profile::cx2_t_cas()));
	let b = bus.attach(&SimCalculator::new(Model::NspireCx.profile()));
	let devs = bus.devices();
	assert_eq!(devs.len(), 2);
	assert_eq!(
		(devs[0].vendor_id, devs[0].product_id, devs[0].family),
		(0x0451, 0xE022, Family::CxII)
	);
	assert_eq!((devs[1].product_id, devs[1].family), (0xE012, Family::Classic));
	assert_ne!(devs[0].address, devs[1].address);
	assert_eq!(devs[0].product, "TI-Nspire(tm) CX II Handheld");
	let ev = events(&rx);
	assert!(matches!(&ev[..], [BusEvent::Arrived(x), BusEvent::Arrived(y)] if x.id == a && y.id == b));

	let mut h = Host::new(bus.open(a).expect("open"));
	h.handshake().expect("handshake");
	assert_eq!(h.request(0x4002, b"bus").expect("echo"), b"bus");

	assert!(bus.detach(a));
	assert!(!bus.detach(a));
	assert!(matches!(events(&rx)[..], [BusEvent::Left(ref x)] if x.id == a));
	assert_eq!(bus.devices().len(), 1);
	assert_eq!(h.request(0x4002, b"x"), Err(HostError::Disconnected));
	assert!(bus.open(a).is_err());
}

#[test]
fn reboot_and_power_off_reenumerate_with_a_new_address() {
	let bus = SimBus::new();
	let sim = SimCalculator::new(Profile::cx2_t_cas());
	let id = bus.attach(&sim);
	let rx = bus.subscribe();
	let first = bus.devices()[0].address;
	let mut h = Host::new(bus.open(id).expect("open"));
	h.handshake().expect("handshake");
	// The NewFolder crash.
	let _ = h.simple(0x0A, 0x03, &[&format!("/{}", "c".repeat(250))]);
	assert!(matches!(events(&rx)[..], [BusEvent::Left(_)]));
	assert!(bus.devices().is_empty());
	sim.advance(Duration::from_secs(25));
	let ev = events(&rx);
	let [BusEvent::Arrived(back)] = &ev[..] else {
		panic!("{ev:?}")
	};
	assert_ne!(back.address, first);
	assert_eq!(bus.devices()[0].address, back.address);
	// Power off and on.
	sim.power_off();
	sim.power_on();
	assert!(matches!(events(&rx)[..], [BusEvent::Left(_), BusEvent::Arrived(_)]));
	let mut h2 = Host::new(bus.open(id).expect("open"));
	h2.handshake().expect("handshake after power-on");
}

#[test]
fn unplugged_device_attached_later() {
	let bus = SimBus::new();
	let rx = bus.subscribe();
	let sim = SimCalculator::new(Model::NspireTouchpad.profile());
	sim.unplug();
	let id = bus.attach(&sim);
	assert!(matches!(events(&rx)[..], [BusEvent::Arrived(ref x)] if x.id == id));
	assert!(sim.is_present());
}

#[test]
fn open_refusals_and_open_without_reset() {
	let bus = SimBus::new();
	let sim = SimCalculator::new(Profile::cx2_t_cas());
	let id = bus.attach(&sim);
	sim.set_open_refusal(Some(OpenRefusal::PermissionDenied));
	assert!(matches!(bus.open(id), Err(TransportError::PermissionDenied(_))));
	assert_eq!(bus.devices().len(), 1, "still listed: present but not accessible");
	sim.set_open_refusal(Some(OpenRefusal::Busy));
	assert!(matches!(bus.open(id), Err(TransportError::Busy(_))));
	sim.set_open_refusal(None);
	sim.set_busy_opens(2);
	assert!(matches!(bus.open(id), Err(TransportError::Busy(_))));
	assert!(matches!(bus.open(id), Err(TransportError::Busy(_))));
	let mut h = Host::new(bus.open(id).expect("open"));
	h.handshake().expect("handshake");
	let mut quiet = Host::new(bus.open_without_reset(id).expect("open"));
	assert_eq!(quiet.handshake(), Err(HostError::Timeout));
	assert!(bus.sim(id).is_some());
	assert!(bus.sim(nspire_sim::DeviceId(999)).is_none());
}

#[test]
fn dropped_subscribers_are_forgotten() {
	let bus = SimBus::new();
	drop(bus.subscribe());
	let rx = bus.subscribe();
	let id = bus.attach(&SimCalculator::new(Profile::cx2_t_cas()));
	assert_eq!(events(&rx).len(), 1);
	bus.detach(id);
	assert_eq!(events(&rx).len(), 1);
	assert!(format!("{bus:?}").contains("SimBus"));
}
