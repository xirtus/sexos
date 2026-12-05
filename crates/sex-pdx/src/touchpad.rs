// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The touchpad hand-off from the ACPI service to the Input service.
//!
//! Firmware alone knows where a laptop's I2C touchpad sits: `_CRS` names its address,
//! bus speed and the Serial IO controller, `_DSM` names its HID descriptor register,
//! and the controller's `_ADR`, `FMCN`/`SSCN` give its PCI function and clock counts.
//! The ACPI service reads those and sends one [`Found`] to Input, which holds the
//! controller's register lease (BOOT leases every Intel Serial IO I2C function to
//! Input, at [`CONTROLLER_SLOT`] and then the extra device slots). When the pad's
//! interrupt reaches the I/O APIC directly, [`Found::irq`] names that line and Input
//! reads the pad when it fires instead of polling.
//!
//! AMD Ryzen laptops put the pad behind an FCH I2C controller that is not a PCI
//! function (ACPI `AMDI0010`, registers at its `_CRS` address) and wire its interrupt
//! through the FCH GPIO controller (`AMDI0030`), whose one shared line covers every
//! pin. BOOT lends Input the FCH's fixed register pages ([`AMD_FCH_PAGES`], at
//! [`AMD_FCH_SLOT`] onward) on AMD machines; [`Found::platform`] then names the
//! controller's address, [`Found::amd_pin`] the pad's pin, and [`Found::irq`] the GPIO
//! controller's shared line.

/// Slot in the ACPI service's table of its route to Input.
pub const ROUTE_SLOT: u64 = 61;
/// Slot in Input's table of its first Serial IO controller.
pub const CONTROLLER_SLOT: u64 = 28;
/// The message: ACPI service → Input. BOOT's ACPI identity is the only sender Input takes.
pub const OP_FOUND: u64 = 0x50F2;
/// ACPI service → Input on the same route: a laptop hotkey firmware reported (Dell WMI,
/// an ACPI video brightness notify), as the keyboard usage Input gives Shell for it:
/// arg0 = the usage (0xED brightness down, 0xEE brightness up). Input presses and
/// releases it, so Shell handles it as it does the keyboard's own key. Status 0: taken.
pub const OP_HOTKEY: u64 = 0x50F6;

/// The AMD FCH register pages BOOT lends Input, in slot order from [`AMD_FCH_SLOT`]:
/// the four I2C controllers (`APU_I2C0_BASE`..`APU_I2C3_BASE`, the same on every Zen
/// FCH: coreboot `soc/amd/{mendocino,phoenix,glinda}/include/soc/iomap.h`), then the
/// GPIO page (ACPI MMIO `0xFED80000` + `0x1000`; the GPIO banks start at `+0x500`).
/// Firmware's `_CRS` still decides which one a pad uses; Input refuses any other.
pub const AMD_FCH_PAGES: [u32; 5] = [0xFEDC_2000, 0xFEDC_3000, 0xFEDC_4000, 0xFEDC_5000, AMD_GPIO_PAGE];
pub const AMD_GPIO_PAGE: u32 = 0xFED8_1000;
pub const AMD_FCH_SLOT: u64 = 200;

/// The slot of the lent page holding `base`, if it is one of [`AMD_FCH_PAGES`].
pub fn amd_slot(base: u32) -> Option<u64> {
    AMD_FCH_PAGES.iter().position(|p| *p == base & !0xfff).map(|i| AMD_FCH_SLOT + i as u64)
}

/// The pad's pin on the AMD FCH GPIO controller and how it triggers (`GpioInt`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AmdPin {
    pub pin: u16,
    pub edge: bool,
    pub active_low: bool,
    /// The GPIO controller's registers: byte offset in [`AMD_GPIO_PAGE`] (`0x500`).
    pub offset: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The Serial IO controller (PCI function, from `_ADR`; bus 0 on every PCH).
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    /// The touchpad's I2C address and whether it is a 10-bit one.
    pub address: u16,
    pub ten_bit: bool,
    /// Bus speed in kHz (100 or 400; 1000 is run as 400).
    pub khz: u32,
    /// HID descriptor register, from `_DSM` function 1.
    pub hid_register: u16,
    /// SCL high and low counts and SDA hold for that speed (`FMCN`/`SSCN`), if firmware has them.
    pub counts: Option<(u16, u16, u16)>,
    /// GPIO interrupt pin, if `_CRS` names one.
    pub gpio_pin: Option<u16>,
    /// The I/O APIC line that carries the pad's interrupt, when firmware gives one:
    /// an `Interrupt` in `_CRS`, or a `GpioInt` pad firmware routed to the I/O APIC.
    /// `None`: Input polls.
    pub irq: Option<Irq>,
    /// A controller that is not a PCI function: its register address from `_CRS`
    /// (page aligned, below 4 GiB). `bus`/`device`/`function` are then 0.
    pub platform: Option<u32>,
    /// That controller's input clock in MHz (`AMDI0010` 150, `AMD0010` 133); 0 for a
    /// PCI controller, whose product id says it.
    pub clock_mhz: u8,
    /// The pad's pin when its interrupt comes through the AMD FCH GPIO controller; `irq`
    /// is then that controller's shared line.
    pub amd_pin: Option<AmdPin>,
}

/// An I/O APIC line as the I/O APIC sees it (after any pad inversion).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Irq {
    pub gsi: u16,
    pub edge: bool,
    pub active_low: bool,
}

impl Found {
    pub fn encode(&self) -> [u64; 3] {
        let a0 = self.bus as u64 | (self.device as u64 & 31) << 8 | (self.function as u64 & 7) << 13 | (self.khz as u64 & 0xffff) << 16
            | (self.address as u64 & 0x3ff) << 32 | (self.ten_bit as u64) << 42
            | self.platform.map_or(0, |b| 1 << 43 | (b as u64 >> 12) << 44);
        let a1 = self.hid_register as u64 | self.gpio_pin.map_or(0, |p| p as u64 | 1 << 16) << 16
            | self.irq.map_or(0, |i| (i.gsi as u64 & 0x3ff) | 1 << 10 | (i.edge as u64) << 11 | (i.active_low as u64) << 12) << 33
            | self.amd_pin.map_or(0, |p| 1 << 46 | (p.edge as u64) << 47 | (p.active_low as u64) << 48)
            | (self.clock_mhz as u64) << 49;
        let a2 = self.counts.map_or(0, |(h, l, s)| h as u64 | (l as u64) << 16 | (s as u64) << 32 | 1 << 48)
            | self.amd_pin.map_or(0, |p| (p.offset as u64 & 0xfff) << 49);
        [a0, a1, a2]
    }
    pub fn decode(w: [u64; 3]) -> Option<Self> {
        let [a0, a1, a2] = w;
        if a1 >> 57 != 0 || a2 >> 61 != 0 { return None; }
        if a0 >> 43 & 1 == 0 && a0 >> 44 != 0 { return None; }
        let khz = (a0 >> 16 & 0xffff) as u32;
        if khz == 0 { return None; }
        let gpio_pin = (a1 >> 32 & 1 != 0).then_some((a1 >> 16) as u16);
        let amd = a1 >> 46 & 1 != 0;
        // An AMD pin is the GPIO pin `_CRS` named.
        if amd && gpio_pin.is_none() { return None; }
        Some(Self {
            bus: a0 as u8, device: (a0 >> 8 & 31) as u8, function: (a0 >> 13 & 7) as u8, khz,
            address: (a0 >> 32 & 0x3ff) as u16, ten_bit: a0 >> 42 & 1 != 0,
            hid_register: a1 as u16,
            gpio_pin,
            irq: (a1 >> 43 & 1 != 0).then_some(Irq { gsi: (a1 >> 33 & 0x3ff) as u16, edge: a1 >> 44 & 1 != 0, active_low: a1 >> 45 & 1 != 0 }),
            counts: (a2 >> 48 & 1 != 0).then_some((a2 as u16, (a2 >> 16) as u16, (a2 >> 32) as u16)),
            platform: (a0 >> 43 & 1 != 0).then_some(((a0 >> 44) << 12) as u32),
            clock_mhz: (a1 >> 49) as u8,
            amd_pin: amd.then(|| AmdPin { pin: gpio_pin.unwrap_or(0), edge: a1 >> 47 & 1 != 0, active_low: a1 >> 48 & 1 != 0, offset: (a2 >> 49 & 0xfff) as u16 }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trips() {
        for f in [
            Found { bus: 0, device: 0x15, function: 1, address: 0x2c, ten_bit: false, khz: 400, hid_register: 0x20, counts: Some((0x32, 0x71, 0x1e)), gpio_pin: Some(0x15c), irq: None, ..Default::default() },
            Found { bus: 0, device: 0x19, function: 0, address: 0x2a5, ten_bit: true, khz: 100, hid_register: 1, counts: None, gpio_pin: None,
                irq: Some(Irq { gsi: 0x5d, edge: false, active_low: false }), ..Default::default() },
            Found { bus: 0, device: 0x15, function: 0, address: 0x15, ten_bit: false, khz: 400, hid_register: 0x20, counts: None, gpio_pin: Some(295),
                irq: Some(Irq { gsi: 119, edge: true, active_low: true }), ..Default::default() },
            // The A14 shape: FCH I2C controller at 0xFEDC3000, pad pin 9 level low, GPIO line 7.
            Found { address: 0x2c, khz: 400, hid_register: 0x20, gpio_pin: Some(9),
                irq: Some(Irq { gsi: 7, edge: false, active_low: true }), platform: Some(0xFEDC_3000), clock_mhz: 150,
                amd_pin: Some(AmdPin { pin: 9, edge: false, active_low: true, offset: 0x500 }), ..Default::default() },
        ] {
            assert_eq!(Found::decode(f.encode()), Some(f));
        }
    }
    #[test]
    fn refuses_stray_bits_and_no_speed() {
        let w = Found { khz: 400, ..Default::default() }.encode();
        assert!(Found::decode([w[0] | 1 << 50, w[1], w[2]]).is_none());
        assert!(Found::decode([w[0], w[1] | 1 << 60, w[2]]).is_none());
        assert!(Found::decode([0, 0, 0]).is_none());
        // An AMD pin without a GPIO pin.
        assert!(Found::decode([w[0], w[1] | 1 << 46, w[2]]).is_none());
    }
    #[test]
    fn finds_the_lent_fch_page() {
        assert_eq!(amd_slot(0xFEDC_2000), Some(AMD_FCH_SLOT));
        assert_eq!(amd_slot(0xFEDC_5000), Some(AMD_FCH_SLOT + 3));
        assert_eq!(amd_slot(0xFED8_1500), Some(AMD_FCH_SLOT + 4));
        assert_eq!(amd_slot(0xFEDC_6000), None);
    }
}
