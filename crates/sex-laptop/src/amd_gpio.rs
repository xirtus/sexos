// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The AMD FCH GPIO controller (ACPI `AMDI0030`): the pins behind a Ryzen laptop's
//! touchpad interrupt.
//!
//! Unlike Intel's PCH, AMD does not wire single pads to I/O APIC lines. Every pin's
//! interrupt goes through this controller, which raises ONE shared line (its own
//! `_CRS` `Interrupt`, GSI 7 on most boards). Whoever takes that line reads the summary
//! registers to see which pins fired, clears each pin's status, and ends with an EOI
//! write so the controller can raise the line again. [`service`] does exactly that.
//!
//! Each pin has one 32-bit register at `pin * 4` from the controller's base (its
//! `_CRS` `Memory32Fixed`, usually `0xFED81500`). The bit layout, the summary/EOI
//! registers and the order of operations (configure with the debounce settle wait,
//! acknowledge by writing the re-read register back, mask pins nobody handles, EOI
//! last) were checked line by line against Linux's `drivers/pinctrl/pinctrl-amd.{c,h}`
//! (docs/BRIDGE_LEDGER.md table 2); no code came from there. Pins numbered from 256
//! (the "RGPIO" bank some newer boards add) are not covered yet. The functions
//! here only compute values; the caller does the reads and writes, so tests run the
//! same logic against a simulated controller.

/// `_HID`s of the controller.
pub const HIDS: &[&str] = &["AMDI0030", "AMD0030", "AMDI0031"];

pub fn is_controller(hid: &str) -> bool { HIDS.contains(&hid) }

/// Master register: its bit [`EOI`] re-arms the shared interrupt. It sits where pin
/// 63's register would be, so pin 63 does not exist.
pub const MASTER: u32 = 0xFC;
/// Summary: bit `i` (0..=45 across the two words) = one of pins `4i..4i+3` is pending.
pub const SUMMARY0: u32 = 0x2F8;
pub const SUMMARY1: u32 = 0x2FC;
pub const EOI: u32 = 1 << 29;
/// Pins the summary covers (banks 0-2: pins 0-62, 64-127, 128-183).
pub const PINS: u16 = 46 * 4;

// Pin register bits.
pub const LEVEL_TRIG: u32 = 1 << 8;
pub const ACTIVE_SHIFT: u32 = 9;
pub const ACTIVE_MASK: u32 = 3 << ACTIVE_SHIFT;
pub const INT_ENABLE: u32 = 1 << 11;
/// Lets an enabled pin's interrupt reach the shared line (1 = delivered).
pub const INT_UNMASK: u32 = 1 << 12;
pub const WAKE_S0I3: u32 = 1 << 13;
pub const WAKE_S3: u32 = 1 << 14;
pub const WAKE_S4: u32 = 1 << 15;
/// The pin's current input level.
pub const PIN_STS: u32 = 1 << 16;
pub const OUTPUT_ENABLE: u32 = 1 << 23;
/// Write 1 to clear.
pub const INT_STS: u32 = 1 << 28;
/// Write 1 to clear.
pub const WAKE_STS: u32 = 1 << 29;
const W1C: u32 = INT_STS | WAKE_STS;

/// Which edge or level raises the pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Active { High, Low, Both }

/// Byte offset of `pin`'s register, or `None` for pin 63 and pins past the summary.
pub const fn pin_offset(pin: u16) -> Option<u32> {
    if pin == 63 || pin >= PINS { None } else { Some(pin as u32 * 4) }
}

/// A pin register as read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin(pub u32);

impl Pin {
    pub fn level(self) -> bool { self.0 & LEVEL_TRIG != 0 }
    pub fn active(self) -> Active {
        match (self.0 & ACTIVE_MASK) >> ACTIVE_SHIFT { 0 => Active::High, 1 => Active::Low, _ => Active::Both }
    }
    /// Enabled and delivered to the shared line.
    pub fn delivers(self) -> bool { self.0 & (INT_ENABLE | INT_UNMASK) == INT_ENABLE | INT_UNMASK }
    /// Pending and delivered: what the shared line is raised for.
    pub fn pending(self) -> bool { self.0 & PENDING != 0 && self.0 & INT_UNMASK != 0 }
    pub fn input_high(self) -> bool { self.0 & PIN_STS != 0 }
    pub fn is_output(self) -> bool { self.0 & OUTPUT_ENABLE != 0 }
}

/// Either status bit means the pin has something pending.
pub const PENDING: u32 = INT_STS | WAKE_STS;

/// The trigger fields set as `level`/`active` say, pulls, debounce and wake bits kept,
/// and the interrupt status cleared (the value Linux's `set_type` writes).
pub fn trigger(reg: u32, level: bool, active: Active) -> u32 {
    let a = match active { Active::High => 0, Active::Low => 1, Active::Both => 2 };
    let mut v = reg & !(WAKE_STS | LEVEL_TRIG | ACTIVE_MASK);
    if level { v |= LEVEL_TRIG; }
    v | a << ACTIVE_SHIFT | INT_STS
}

/// The value that makes a pin raise its interrupt as `level`/`active` says: the
/// trigger, then enabled and delivered.
pub fn configure(reg: u32, level: bool, active: Active) -> u32 {
    trigger(reg, level, active) | INT_ENABLE | INT_UNMASK
}

/// Configures `pin` and enables its interrupt. While `WAKE_INT_MASTER_REG.MaskStsEn`
/// is set, a write to any pin's debounce bits blocks status for a while and the
/// enable bit reads 0 until it settles, so the pin is first written enabled but
/// masked and polled (at most `budget` reads) until enable reads back, then written
/// final. False if it never settled; the final value is written either way.
pub fn configure_pin(pin: u16, level: bool, active: Active, budget: u32, mut read: impl FnMut(u32) -> u32, mut write: impl FnMut(u32, u32)) -> bool {
    let Some(at) = pin_offset(pin) else { return false };
    let t = trigger(read(at), level, active);
    write(at, (t | INT_ENABLE) & !INT_UNMASK);
    let settled = (0..budget.max(1)).any(|_| read(at) & INT_ENABLE != 0);
    write(at, t | INT_ENABLE | INT_UNMASK);
    settled
}

/// The value that stops a pin's interrupt (pending status left alone).
pub fn disable(reg: u32) -> u32 { reg & !(W1C | INT_ENABLE | INT_UNMASK) }

/// Acknowledging a pin is writing back the value just read: its set status bits are
/// write-1-to-clear. A pin nobody handles also loses its unmask bit, so a stuck line
/// cannot storm.
pub fn ack(reg: u32, handled: bool) -> u32 { if handled { reg } else { reg & !INT_UNMASK } }

/// Pin groups the summary words say are pending: bit `i` covers pins `4i..4i+3`.
pub fn pending_groups(summary0: u32, summary1: u32) -> impl Iterator<Item = u16> {
    let bits = summary0 as u64 | (summary1 as u64 & 0x3FFF) << 32;
    (0u16..46).filter(move |i| bits >> i & 1 != 0)
}

/// What one pass over the shared interrupt found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Serviced {
    /// The pin the caller cares about fired.
    pub ours: bool,
    /// Other pins that fired: cleared and masked, as nothing here handles them.
    pub others: u32,
}

/// Lets a held pin interrupt again once its device is quiet: Linux's
/// `amd_gpio_irq_unmask` (read, set the mask bit, write back).
pub fn unmask(reg: u32) -> u32 { reg | INT_UNMASK }

/// One service of the shared line: every pending, delivering pin is acknowledged (so
/// the line can drop), pins other than `pin` are masked, the master EOI is written,
/// and `ours` says whether `pin` fired. `read` and `write` take byte offsets from the
/// controller's base. The pin is read again before its write, as Linux does, since
/// it may have changed while the caller looked at the summary.
///
/// `hold`: `pin` is level triggered, so it stays masked after its acknowledgement
/// until the caller has read its device and calls [`unmask`] (Linux runs a level pin
/// through `handle_level_irq`, which masks it, and the threaded I2C HID handler
/// unmasks it when done). An edge pin is acknowledged and left delivering.
pub fn service(pin: u16, hold: bool, mut read: impl FnMut(u32) -> u32, mut write: impl FnMut(u32, u32)) -> Serviced {
    let mut out = Serviced::default();
    let (s0, s1) = (read(SUMMARY0), read(SUMMARY1));
    for g in pending_groups(s0, s1) {
        for p in g * 4..g * 4 + 4 {
            let Some(at) = pin_offset(p) else { continue };
            if !Pin(read(at)).pending() { continue; }
            let mine = p == pin;
            let now = read(at);
            write(at, ack(now, mine && !hold));
            if mine { out.ours = true } else { out.others += 1 }
        }
    }
    let m = read(MASTER);
    write(MASTER, m | EOI);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A controller: pin registers with write-1-to-clear status bits, summary bits
    /// derived from pending pins, and a line that stays raised until EOI.
    #[derive(Default)]
    struct Fake { regs: HashMap<u32, u32>, eois: u32 }
    impl Fake {
        fn read(&self, at: u32) -> u32 {
            match at {
                SUMMARY0 | SUMMARY1 => {
                    let mut bits = 0u64;
                    for (&a, &v) in &self.regs {
                        if a < 0x2E0 && a != MASTER && v & PENDING != 0 { bits |= 1 << (a / 16); }
                    }
                    if at == SUMMARY0 { bits as u32 } else { (bits >> 32) as u32 }
                }
                _ => *self.regs.get(&at).unwrap_or(&0),
            }
        }
        fn write(&mut self, at: u32, v: u32) {
            if at == MASTER { if v & EOI != 0 { self.eois += 1; } self.regs.insert(at, v & !EOI); return; }
            let old = self.regs.get(&at).copied().unwrap_or(0);
            let kept_sts = old & W1C & !(v & W1C);
            self.regs.insert(at, (v & !W1C) | kept_sts);
        }
        fn fire(&mut self, pin: u16) { let at = pin_offset(pin).unwrap(); *self.regs.entry(at).or_default() |= INT_STS; }
    }

    fn run(f: &mut Fake, pin: u16) -> Serviced {
        let cell = core::cell::RefCell::new(f);
        service(pin, false, |a| cell.borrow().read(a), |a, v| cell.borrow_mut().write(a, v))
    }

    #[test]
    fn a_held_level_pin_stays_masked_until_unmasked() {
        let mut f = Fake::default();
        let at = pin_offset(9).unwrap();
        f.write(at, configure(0, true, Active::Low));
        f.fire(9);
        let r = { let cell = core::cell::RefCell::new(&mut f); service(9, true, |a| cell.borrow().read(a), |a, v| cell.borrow_mut().write(a, v)) };
        assert_eq!(r, Serviced { ours: true, others: 0 });
        assert_eq!(f.eois, 1);
        let held = f.read(at);
        assert!(held & PENDING == 0 && held & INT_UNMASK == 0 && held & INT_ENABLE != 0, "acknowledged, enabled, masked");
        f.write(at, unmask(held));
        assert!(Pin(f.read(at)).delivers());
    }

    #[test]
    fn touchpad_pin_configured_level_low_keeps_other_bits() {
        let pulls = (1 << 20) | 0x5; // pull-up enable + a debounce
        let v = configure(pulls | WAKE_STS, true, Active::Low);
        let p = Pin(v);
        assert!(p.level() && p.delivers());
        assert_eq!(p.active(), Active::Low);
        assert_eq!(v & ((1 << 20) | 0xF), pulls, "pulls and debounce kept");
        assert_eq!(v & PENDING, INT_STS, "configuring clears the interrupt status (W1C), never the wake status");
        let off = Pin(disable(v));
        assert!(!off.delivers() && off.level());
    }

    #[test]
    fn service_clears_every_pending_pin_and_sends_eoi() {
        let mut f = Fake::default();
        for pin in [5u16, 9, 130] {
            let at = pin_offset(pin).unwrap();
            f.write(at, configure(0, true, Active::Low));
        }
        f.fire(9);
        f.fire(130);
        let r = run(&mut f, 9);
        assert_eq!(r, Serviced { ours: true, others: 1 });
        assert_eq!(f.eois, 1);
        assert_eq!(f.read(SUMMARY0) | f.read(SUMMARY1), 0, "nothing left pending");
        assert!(Pin(f.read(pin_offset(9).unwrap())).delivers(), "acknowledging keeps our pin enabled");
        assert!(!Pin(f.read(pin_offset(130).unwrap())).delivers(), "a pin nobody handles is masked");
        // A masked pin that fires does not count; an unmasked other pin does.
        f.fire(130);
        f.fire(5);
        let r = run(&mut f, 9);
        assert_eq!(r, Serviced { ours: false, others: 1 });
        assert_eq!(f.eois, 2);
    }

    #[test]
    fn wake_status_alone_is_pending_and_cleared() {
        let mut f = Fake::default();
        let at = pin_offset(9).unwrap();
        f.write(at, configure(0, true, Active::Low));
        *f.regs.get_mut(&at).unwrap() |= WAKE_STS;
        assert_eq!(run(&mut f, 9), Serviced { ours: true, others: 0 });
        assert_eq!(f.read(at) & PENDING, 0);
    }

    #[test]
    fn configure_waits_for_enable_to_settle() {
        // The controller reads enable as 0 for the first 3 reads after a write.
        struct Slow { reg: u32, hide: u32, writes: Vec<u32> }
        let s = core::cell::RefCell::new(Slow { reg: 1 << 20, hide: 0, writes: Vec::new() });
        let ok = configure_pin(9, true, Active::Low, 10,
            |_| { let mut s = s.borrow_mut(); if s.hide > 0 { s.hide -= 1; s.reg & !INT_ENABLE } else { s.reg } },
            |_, v| { let mut s = s.borrow_mut(); s.reg = v & !W1C; s.hide = 3; s.writes.push(v); });
        let s = s.into_inner();
        assert!(ok);
        assert_eq!(s.writes.len(), 2);
        assert!(s.writes[0] & INT_ENABLE != 0 && s.writes[0] & INT_UNMASK == 0, "settle write is enabled but masked");
        assert!(Pin(s.writes[1]).delivers() && Pin(s.writes[1]).level());
        assert!(!configure_pin(63, true, Active::Low, 10, |_| 0, |_, _| panic!("pin 63 is the master register")));
    }

    #[test]
    fn pin_63_is_the_master_register_and_summary_maps_groups() {
        assert_eq!(pin_offset(63), None);
        assert_eq!(pin_offset(62), Some(0xF8));
        assert_eq!(pin_offset(PINS), None);
        let g: Vec<u16> = pending_groups(1 << 2 | 1 << 31, 1 << 13 | 1 << 20).collect();
        assert_eq!(g, vec![2, 31, 45], "bits past 45 are ignored");
        assert!(is_controller("AMDI0030") && !is_controller("INT34C6"));
    }
}
