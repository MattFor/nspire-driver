//! The simulator's model table (built from protocol.md) against `nspire_link::model` (built independently from the
//! same spec): every simulated handheld must be recognised as itself.

use nspire_link::model;
use nspire_sim::Profile;

#[test]
fn every_profile_is_identified_by_the_core_table() {
	for p in Profile::all() {
		let label = format!("{:?}", p.model);
		let usb = model::usb_product(p.usb_product_id).unwrap_or_else(|| panic!("{label}: PID unknown"));
		assert_eq!(usb.pid, p.usb_product_id);
		assert!(model::is_candidate(model::VENDOR_ID, p.usb_product_id), "{label}");
		assert_eq!(model::native_family(p.usb_product_id), p.family(), "{label}");
		assert_eq!(model::product_id_of(&p.device_id), Some(p.product_id), "{label}");
		let m = model::identify(Some(p.product_id), p.hw_type, &p.name, p.family())
			.unwrap_or_else(|| panic!("{label}: not identified"));
		assert_eq!(m.cas, p.cas, "{label} → {}", m.name);
		assert_eq!(m.os_extension, p.os_extension, "{label} → {}", m.name);
		assert_eq!(
			(m.lcd_width, m.lcd_height, m.screen.bpp()),
			(p.lcd_width, p.lcd_height, p.lcd_bpp),
			"{label}"
		);
		assert_eq!(m.family, p.family(), "{label}");
		if let Some(hw) = m.hw_type {
			assert_eq!(hw, p.hw_type, "{label} → {}", m.name);
		}
		let by_id = model::by_product_id(p.product_id).unwrap_or_else(|| panic!("{label}: product ID unknown"));
		assert_eq!(
			(by_id.cas, by_id.os_extension),
			(p.cas, p.os_extension.as_str()),
			"{label}"
		);
	}
}

#[test]
fn cx2_in_configuration_two_is_still_a_cx2() {
	let p = Profile::cx2_t_cas().with_usb_config(2);
	// The PID's native framing stays NNSE; the host chose classic by selecting configuration 2.
	assert_eq!(model::native_family(p.usb_product_id), nspire_link::Family::CxII);
	let m = model::by_product_id(p.product_id).expect("known");
	assert_eq!(m.os_extension, ".tcc2");
}
