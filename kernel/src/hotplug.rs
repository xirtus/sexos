// SPDX-License-Identifier: GPL-3.0-only
//! PCI Express native hot-plug: the kernel's part.
//!
//! BOOT records every hot-plug port (Thunderbolt/USB4 root ports, a dock's
//! downstream ports, server slots). Slot life (settle, power, link, attention button,
//! surprise removal) and giving arrivals bus numbers and addresses run in the ACPI
//! service (`servers/sexacpi/src/hotplug.rs`, rules in `sex_hotplug`), through the
//! firmware window. The kernel keeps two facts: which ports those are (`port`), and
//! that header registers (BARs, bridge buses and windows) may be written only on
//! buses below one of them (`below`). Nothing here runs after BOOT unless asked.
use crate::hal::pci::PciDevice;
use core::sync::atomic::{AtomicU32, Ordering};
use sex_hotplug::pcie;

const MAX_PORTS: usize = 16;
/// 1 << 31 | PCIe capability << 16 | bus << 8 | device << 3 | function; 0 is unused.
static PORTS: [AtomicU32; MAX_PORTS] = [const { AtomicU32::new(0) }; MAX_PORTS];

fn byte(d: &PciDevice, off: u8) -> u8 { (d.read_u32(off & !3) >> ((off & 3) * 8)) as u8 }
fn half(d: &PciDevice, off: u8) -> u16 { (d.read_u32(off & !3) >> ((off & 2) * 8)) as u16 }

/// Offset of the PCI Express capability, if any.
fn express(d: &PciDevice) -> Option<u8> {
    if d.read_u32(0x04) & 1 << 20 == 0 { return None; }
    let mut cap = byte(d, 0x34) & !3;
    for _ in 0..48 {
        if cap < 0x40 { return None; }
        if byte(d, cap) == pcie::CAP_ID { return Some(cap); }
        cap = byte(d, cap + 1) & !3;
    }
    None
}

/// BOOT: remember the hot-plug ports among the devices found.
pub fn init(devices: &[PciDevice]) {
    let mut n = 0;
    for d in devices {
        if d.class_id != 0x06 || d.subclass_id != 0x04 || d.ecam != 0 { continue; }
        let Some(cap) = express(d) else { continue };
        if !pcie::is_hotplug_port(half(d, cap + pcie::CAPS), d.read_u32(cap + pcie::SLOT_CAPS)) { continue; }
        if n == MAX_PORTS { crate::serial_println!("[hotplug.port.skip] reason=table_full"); break; }
        PORTS[n].store(1 << 31 | (cap as u32) << 16 | (d.bus as u32) << 8 | (d.dev as u32) << 3 | d.func as u32, Ordering::Release);
        n += 1;
    }
}

/// The `index`th recorded port (capability << 16 | bus << 8 | device << 3 | function).
pub fn port(index: u64) -> Option<u32> {
    let v = PORTS.get(index as usize)?.load(Ordering::Acquire);
    (v != 0).then_some(v & 0x7fff_ffff)
}

/// Whether `bus` is below a recorded port right now. Firmware gave the port a bus
/// range of its own; one without (secondary not above its own bus) covers nothing.
pub fn below(bus: u8) -> bool {
    PORTS.iter().any(|p| {
        let v = p.load(Ordering::Acquire);
        if v == 0 { return false; }
        let port = PciDevice { bus: (v >> 8) as u8, dev: (v >> 3) as u8 & 31, func: v as u8 & 7, vendor_id: 0, device_id: 0, class_id: 0, subclass_id: 0, prog_if: 0, ecam: 0 };
        let buses = port.read_u32(0x18);
        let (first, last) = ((buses >> 8) as u8, (buses >> 16) as u8);
        first > port.bus && (first..=last).contains(&bus)
    })
}
