// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The ACPI service → Input touchpad hand-off survives the wire, Intel and AMD shapes.
use sex_pdx::touchpad::{amd_slot, AmdPin, Found, Irq, AMD_FCH_SLOT, AMD_GPIO_PAGE};

#[test]
fn intel_and_amd_touchpads_round_trip() {
    for f in [
        Found { device: 0x15, function: 1, address: 0x2c, khz: 400, hid_register: 0x20, counts: Some((0x32, 0x71, 0x1e)), gpio_pin: Some(0x15c), ..Default::default() },
        Found { device: 0x15, address: 0x15, khz: 400, hid_register: 0x20, gpio_pin: Some(295), irq: Some(Irq { gsi: 119, edge: true, active_low: true }), ..Default::default() },
        // The A14 shape: FCH I2C1, pin 9 level low behind the GPIO controller's line 7.
        Found { address: 0x2c, khz: 400, hid_register: 0x20, gpio_pin: Some(9), irq: Some(Irq { gsi: 7, edge: false, active_low: true }),
            platform: Some(0xFEDC_3000), clock_mhz: 150, amd_pin: Some(AmdPin { pin: 9, edge: false, active_low: true, offset: 0x500 }), ..Default::default() },
    ] {
        assert_eq!(Found::decode(f.encode()), Some(f));
    }
}

#[test]
fn refuses_stray_bits() {
    let w = Found { khz: 400, ..Default::default() }.encode();
    assert!(Found::decode([w[0] | 1 << 50, w[1], w[2]]).is_none(), "an address without the platform flag");
    assert!(Found::decode([w[0], w[1] | 1 << 60, w[2]]).is_none());
    assert!(Found::decode([w[0], w[1] | 1 << 46, w[2]]).is_none(), "an AMD pin needs the GPIO pin");
    assert!(Found::decode([w[0], w[1], w[2] | 1 << 62]).is_none());
}

#[test]
fn only_the_lent_fch_pages_have_slots() {
    assert_eq!(amd_slot(0xFEDC_2000), Some(AMD_FCH_SLOT));
    assert_eq!(amd_slot(0xFEDC_5000), Some(AMD_FCH_SLOT + 3));
    assert_eq!(amd_slot(AMD_GPIO_PAGE + 0x500), Some(AMD_FCH_SLOT + 4));
    assert_eq!(amd_slot(0xFEDC_6000), None);
}
