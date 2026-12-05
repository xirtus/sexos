// SPDX-License-Identifier: GPL-3.0-only
//! PCI Express native hot-plug (stage H1), run from the ACPI service.
//!
//! The kernel records every hot-plug port at BOOT (Thunderbolt/USB4 root ports, a
//! dock's downstream ports, server slots) and lists them through `FW_HOTPLUG`. This
//! file turns their hot-plug interrupts off, looks at each slot on every pass of the
//! service loop (three config reads a port) and feeds what it sees to
//! `sex_hotplug::slot`, which owns the rules: settle, power, link, attention button
//! and surprise removal.
//!
//! When devices arrive, it numbers the buses below the port, sizes every BAR, asks
//! `sex_hotplug::plan` for addresses inside the port's windows and writes them, so
//! the tree decodes. Bridges get memory and bus-master on; endpoints stay off until
//! a driver lease turns them on (stage H2: runtime leases into BOOT-prepared slots).
//! When they leave, everything below the port has decode and bus mastering turned
//! off. All of it goes through `FW_PCI`, where the kernel lets BARs, bridge buses and
//! windows be written only on buses below a recorded port.
//!
//! This ran in the kernel's timer interrupt until 2026-12-05. It needs no AML, so it
//! starts before the tables load and keeps running if they never do.
use alloc::boxed::Box;
use sex_hotplug::{pcie, plan, slot};
use sex_pdx::power as w;
use sex_pdx::serial_println;

const MAX_PORTS: usize = 16;

/// One PCI function, reached through the kernel's firmware window.
#[derive(Clone, Copy, Default)]
struct PciDevice { bus: u8, dev: u8, func: u8, vendor_id: u16, device_id: u16, class_id: u8, subclass_id: u8, prog_if: u8 }
impl PciDevice {
    fn read_u32(&self, offset: u8) -> u32 {
        let r = w::call4(w::FW_PCI, w::pci_address(0, self.bus, self.dev, self.func, offset as u16), 4, 0);
        if r[0] == w::OK { r[1] as u32 } else { u32::MAX }
    }
    fn write_u32(&self, offset: u8, value: u32) {
        let at = w::pci_address(0, self.bus, self.dev, self.func, offset as u16);
        let r = w::call4(w::FW_PCI, at, 4 | 1 << 8, value as u64);
        if r[0] != w::OK { serial_println!("[hotplug.write.refused] at={:#x} status={:#x}", at, r[0]); }
    }
}

#[derive(Clone, Copy)]
struct Port { at: PciDevice, cap: u8, link_reporting: bool, slot: slot::Slot }

/// The tree being planned (too large for the stack).
struct Work { nodes: [plan::Node; plan::MAX_NODES], at: [PciDevice; plan::MAX_NODES], placed: [plan::Placed; plan::MAX_NODES] }

/// The ports BOOT recorded and the tree being planned below one of them.
pub struct Hotplug { ports: [Option<Port>; MAX_PORTS], work: Box<Work> }

fn at(bus: u8, dev: u8, func: u8) -> PciDevice { PciDevice { bus, dev, func, ..Default::default() } }
fn byte(d: &PciDevice, off: u8) -> u8 { (d.read_u32(off & !3) >> ((off & 3) * 8)) as u8 }
fn half(d: &PciDevice, off: u8) -> u16 { (d.read_u32(off & !3) >> ((off & 2) * 8)) as u16 }

fn look(p: &Port) -> (slot::Look, u16, u16) {
    let d = &p.at;
    let word = d.read_u32(p.cap + pcie::SLOT_CONTROL);
    let (control, status) = (word as u16, (word >> 16) as u16);
    let present = status & pcie::status::PRESENT != 0;
    let link = if p.link_reporting { half(d, p.cap + pcie::LINK_STATUS) & pcie::LINK_ACTIVE != 0 } else { present };
    let powered = !p.slot.power_controller || control & pcie::control::POWER_OFF == 0;
    (slot::Look { present, link, button: status & pcie::status::BUTTON != 0, powered }, control, status)
}

/// Write slot control and clear the event bits seen, in one 32-bit write.
fn write_control(p: &Port, control: u16, clear: u16) {
    p.at.write_u32(p.cap + pcie::SLOT_CONTROL, control as u32 | ((clear & pcie::status::EVENTS) as u32) << 16);
}

fn name(d: &PciDevice) -> (u8, u8, u8) { (d.bus, d.dev, d.func) }

impl Hotplug {
    /// The ports BOOT recorded, their hot-plug interrupts turned off. `None` when
    /// this machine has none (nothing to look at, ever).
    pub fn start() -> Option<Hotplug> {
        let mut ports = [None; MAX_PORTS];
        let mut n = 0;
        while n < MAX_PORTS {
            let r = w::call4(w::FW_HOTPLUG, n as u64, 0, 0);
            if r[0] != w::OK { break; }
            let (cap, mut d) = ((r[1] >> 16) as u8, at((r[1] >> 8) as u8, (r[1] >> 3) as u8 & 31, r[1] as u8 & 7));
            let id = d.read_u32(0);
            (d.vendor_id, d.device_id) = (id as u16, (id >> 16) as u16);
            let caps = half(&d, cap + pcie::CAPS);
            let sc = pcie::SlotCaps::decode(d.read_u32(cap + pcie::SLOT_CAPS));
            let link_reporting = d.read_u32(cap + pcie::LINK_CAPS) & pcie::LINK_ACTIVE_REPORTING != 0;
            let mut port = Port { at: d, cap, link_reporting, slot: slot::Slot { state: slot::State::Empty, power_controller: sc.power_controller } };
            let (seen, control, _) = look(&port);
            port.slot = slot::Slot::at_boot(seen, sc.power_controller);
            write_control(&port, pcie::quiet_control(control), pcie::status::EVENTS);
            let buses = d.read_u32(0x18);
            let (mem, pref) = plan::windows(d.read_u32(0x20), d.read_u32(0x24), d.read_u32(0x28), d.read_u32(0x2c));
            serial_println!("[hotplug.port] {:02x}:{:02x}.{} {:04x}:{:04x} kind={} slot={} button={} power={} surprise={} present={} link={} buses={:02x}-{:02x} mem={:#x}+{:#x} pref={:#x}+{:#x}",
                d.bus, d.dev, d.func, d.vendor_id, d.device_id, if (caps >> 4) & 0xf == pcie::TYPE_ROOT_PORT as u16 { "root" } else { "downstream" },
                sc.number, sc.button as u8, sc.power_controller as u8, sc.surprise as u8, seen.present as u8, seen.link as u8,
                (buses >> 8) as u8, (buses >> 16) as u8, mem.base, mem.size, pref.base, pref.size);
            ports[n] = Some(port);
            n += 1;
        }
        if n == 0 { return None; }
        let work = Box::new(Work {
            nodes: [plan::Node { parent: None, bridge: false, bars: [plan::Bar { size: 0, prefetch: false, wide: false }; 6] }; plan::MAX_NODES],
            at: [PciDevice::default(); plan::MAX_NODES],
            placed: [plan::Placed { bars: [0; 6], mem: plan::Window { base: 0, size: 0 }, pref: plan::Window { base: 0, size: 0 } }; plan::MAX_NODES],
        });
        Some(Hotplug { ports, work })
    }

    /// One look at every slot; `now` in milliseconds.
    pub fn tick(&mut self, now: u64) {
        let Hotplug { ports, work } = self;
        for port in ports.iter_mut().flatten() {
            let (seen, control, status) = look(port);
            let step = port.slot.step(now, seen);
            // Quiet what is below before the slot loses power (and QEMU lets it go).
            if step.left { leave(port); }
            let wanted = pcie::control(control, step.power, step.led, None);
            // Every write to slot control is a command and sets "command done": that bit
            // alone is not a reason to write again.
            if wanted != control || status & pcie::status::EVENTS & !pcie::status::COMMAND_DONE != 0 {
                write_control(port, wanted, pcie::status::EVENTS);
            }
            let (b, d, f) = name(&port.at);
            if step.power.is_some() {
                serial_println!("[hotplug.power] port={:02x}:{:02x}.{} on={}", b, d, f, (step.power == Some(true)) as u8);
            }
            if step.arrived { arrive(port, work); }
            if step.failed { serial_println!("[hotplug.failed] port={:02x}:{:02x}.{} reason=link_never_up", b, d, f); }
            if seen.button && !step.left { serial_println!("[hotplug.button] port={:02x}:{:02x}.{} state={:?}", b, d, f, port.slot.state); }
        }
    }
}

/// Every function present on buses `first..=last`, in bus order.
fn each_below(first: u8, last: u8, mut f: impl FnMut(&PciDevice)) {
    for bus in first..=last {
        for dev in 0..32u8 {
            for func in 0..8u8 {
                let d = at(bus, dev, func);
                let id = d.read_u32(0);
                if id & 0xffff == 0xffff { if func == 0 { break; } continue; }
                f(&d);
                if func == 0 && byte(&d, 0x0e) & 0x80 == 0 { break; }
            }
        }
    }
}

/// Firmware gave the port a bus range of its own; otherwise a walk would run over
/// the root bus (or another port's) and quiet devices that never left.
fn below(port: &PciDevice, first: u8, last: u8) -> bool {
    let ok = first > port.bus && last >= first;
    if !ok { serial_println!("[hotplug.buses.unset] port={:02x}:{:02x}.{} secondary={:02x} subordinate={:02x}", port.bus, port.dev, port.func, first, last); }
    ok
}

fn leave(port: &Port) {
    let buses = port.at.read_u32(0x18);
    let (first, last) = ((buses >> 8) as u8, (buses >> 16) as u8);
    if !below(&port.at, first, last) { return; }
    let mut n = 0;
    // Gone already on a surprise removal; on a button removal, quiet before power-off.
    // A zero status half clears nothing (its bits are write-one-to-clear).
    each_below(first, last.max(first), |d| { d.write_u32(0x04, 0); n += 1; });
    let (b, d, f) = name(&port.at);
    serial_println!("[hotplug.left] port={:02x}:{:02x}.{} functions_quieted={}", b, d, f, n);
}

/// Size one BAR with decode off; returns its request and how many registers it used.
fn size_bar(d: &PciDevice, index: u8) -> (plan::Bar, u8) {
    let at = 0x10 + index * 4;
    let low = d.read_u32(at);
    if low & 1 != 0 { return (plan::Bar::default(), 1); }
    let wide = (low >> 1) & 3 == 2 && index < 5;
    let high = if wide { d.read_u32(at + 4) } else { 0 };
    d.write_u32(at, u32::MAX);
    if wide { d.write_u32(at + 4, u32::MAX); }
    let (ml, mh) = (d.read_u32(at), if wide { d.read_u32(at + 4) } else { 0 });
    d.write_u32(at, low);
    if wide { d.write_u32(at + 4, high); }
    (plan::bar_size(low, ml, mh).unwrap_or_default(), if wide { 2 } else { 1 })
}

fn arrive(port: &Port, work: &mut Work) {
    let p = &port.at;
    let buses = p.read_u32(0x18);
    let (secondary, subordinate) = ((buses >> 8) as u8, (buses >> 16) as u8);
    if !below(p, secondary, subordinate) { return; }
    let (mem, pref) = plan::windows(p.read_u32(0x20), p.read_u32(0x24), p.read_u32(0x28), p.read_u32(0x2c));
    // The port itself forwards memory and DMA (firmware may have left an empty port off).
    p.write_u32(0x04, (p.read_u32(0x04) & 0xffff) | 0x0006);
    let Work { nodes, at: where_, placed } = work;
    let mut n = 0usize;
    let mut next_bus = secondary.wrapping_add(1);
    let mut overflow = false;
    // Depth-first: a bridge's buses are numbered before its children are read.
    fn walk(bus: u8, parent: Option<u8>, last: u8, next_bus: &mut u8, nodes: &mut [plan::Node], where_: &mut [PciDevice], n: &mut usize, overflow: &mut bool, depth: u8) {
        for dev in 0..32u8 {
            for func in 0..8u8 {
                let d = at(bus, dev, func);
                let id = d.read_u32(0);
                if id & 0xffff == 0xffff { if func == 0 { break; } continue; }
                let header = byte(&d, 0x0e);
                if *n == nodes.len() { *overflow = true; return; }
                let me = *n;
                *n += 1;
                d.write_u32(0x04, 0);
                let bridge = header & 0x7f == 1;
                let mut bars = [plan::Bar::default(); 6];
                let mut i = 0;
                while i < if bridge { 2 } else { 6 } { let (bar, used) = size_bar(&d, i); bars[i as usize] = bar; i += used; }
                nodes[me] = plan::Node { parent, bridge, bars };
                where_[me] = d;
                if bridge {
                    if *next_bus > last || *next_bus == 0 || depth > 8 { *overflow = true; }
                    else {
                        let sec = *next_bus;
                        *next_bus = next_bus.wrapping_add(1);
                        d.write_u32(0x18, (d.read_u32(0x18) & 0xff00_0000) | (last as u32) << 16 | (sec as u32) << 8 | bus as u32);
                        walk(sec, Some(me as u8), last, next_bus, nodes, where_, n, overflow, depth + 1);
                        let sub = next_bus.wrapping_sub(1);
                        d.write_u32(0x18, (d.read_u32(0x18) & 0xff00_0000) | (sub as u32) << 16 | (sec as u32) << 8 | bus as u32);
                    }
                }
                if func == 0 && header & 0x80 == 0 { break; }
            }
        }
    }
    walk(secondary, None, subordinate, &mut next_bus, &mut nodes[..], &mut where_[..], &mut n, &mut overflow, 0);
    let (b, dv, f) = name(p);
    if overflow { serial_println!("[hotplug.tree.partial] port={:02x}:{:02x}.{} reason=bus_numbers_or_size functions={}", b, dv, f, n); }
    let planned = plan::plan(&nodes[..n], mem, pref, &mut placed[..n]);
    if let Err(e) = planned {
        serial_println!("[hotplug.bar.fail] port={:02x}:{:02x}.{} reason={:?} mem={:#x} pref={:#x}", b, dv, f, e, mem.size, pref.size);
    }
    let mut census = sex_hwdb::Census::default();
    for i in 0..n {
        let d = &where_[i];
        let id = d.read_u32(0);
        let class = d.read_u32(0x08);
        let dev = PciDevice { vendor_id: id as u16, device_id: (id >> 16) as u16, class_id: (class >> 24) as u8,
            subclass_id: (class >> 16) as u8, prog_if: (class >> 8) as u8, ..*d };
        if planned.is_ok() {
            for (index, &address) in placed[i].bars.iter().enumerate() {
                if address == 0 { continue; }
                let at = 0x10 + index as u8 * 4;
                d.write_u32(at, address as u32 | (d.read_u32(at) & 0xf));
                if nodes[i].bars[index].wide { d.write_u32(at + 4, (address >> 32) as u32); }
                serial_println!("[hotplug.bar] {:02x}:{:02x}.{} bar={} address={:#x} bytes={:#x}", d.bus, d.dev, d.func, index, address, nodes[i].bars[index].size);
            }
            if nodes[i].bridge {
                let (lo, bh, lh) = plan::pref_registers(placed[i].pref);
                // I/O window closed (base above limit); secondary status left alone.
                d.write_u32(0x1c, 0x00f0);
                d.write_u32(0x30, 0);
                d.write_u32(0x20, plan::mem_register(placed[i].mem));
                d.write_u32(0x24, lo); d.write_u32(0x28, bh); d.write_u32(0x2c, lh);
                // Memory decode and bus mastering so the tree below passes reads and DMA.
                d.write_u32(0x04, 0x0006);
            }
        }
        census_line(&mut census, &dev);
    }
    serial_println!("[hotplug.arrived] port={:02x}:{:02x}.{} functions={} buses={:02x}-{:02x} planned={} lease=deferred",
        b, dv, f, n, secondary, next_bus.wrapping_sub(1).max(secondary), planned.is_ok() as u8);
}

/// One line per arrived device naming it, the service that owns its kind and how far
/// that support goes, as BOOT prints for the devices present at start.
fn census_line(census: &mut sex_hwdb::Census, dev: &PciDevice) {
    let id = sex_hwdb::Id { vendor: dev.vendor_id, device: dev.device_id, class: dev.class_id, subclass: dev.subclass_id, prog_if: dev.prog_if };
    let d = census.add(id);
    let model = if d.model.is_empty() { sex_hwdb::class_name(id.class, id.subclass, id.prog_if) } else { d.model };
    serial_println!("[hw.device] {:02x}:{:02x}.{} {:04x}:{:04x} class={:02x}{:02x}{:02x} {} {} service={} support={}",
        dev.bus, dev.dev, dev.func, dev.vendor_id, dev.device_id, dev.class_id, dev.subclass_id, dev.prog_if,
        sex_hwdb::vendor_name(id.vendor), model, d.service.name(), d.support.name());
    if let Some(text) = sex_hwdb::advice(id) {
        serial_println!("[hw.warning] {:02x}:{:02x}.{} {}", dev.bus, dev.dev, dev.func, text);
    }
}
