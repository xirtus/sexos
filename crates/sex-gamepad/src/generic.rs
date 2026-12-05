// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Any HID gamepad or joystick, read through its report descriptor (HID 1.11).
//!
//! [`parse`] finds the fields of the first Joystick, Game Pad or Multi-axis
//! application collection: up to 16 buttons, the X/Y/Z/Rx/Ry/Rz axes, a hat switch
//! and the simulation page's accelerator and brake. [`Layout::decode`] reads a report
//! into the standard layout:
//!
//! - left stick X/Y; right stick Z/Rz when both are there, otherwise Rx/Ry;
//! - triggers: brake/accelerator, otherwise Rx/Ry when the right stick is Z/Rz;
//! - the hat switch is the d-pad;
//! - buttons 1..=11 are A B X Y, LB RB, Back Start, left and right stick, Xbox.
//!
//! A controller that orders its buttons otherwise still works, with other labels.

use crate::{button::*, hat, State};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Field { pub bit: u16, pub size: u8, pub signed: bool, pub min: i32, pub max: i32 }

impl Field {
    pub fn present(&self) -> bool { self.size != 0 }
    /// The raw value in `data` (the report without its id byte).
    pub fn raw(&self, data: &[u8]) -> Option<i32> {
        if !self.present() || self.size > 32 { return None; }
        let end = self.bit as usize + self.size as usize;
        if end > data.len() * 8 { return None; }
        let mut v: u64 = 0;
        for i in 0..self.size as usize {
            let b = self.bit as usize + i;
            if data[b / 8] >> (b % 8) & 1 != 0 { v |= 1 << i; }
        }
        Some(if self.signed && self.size < 64 && v >> (self.size - 1) & 1 != 0 { (v as i64 - (1i64 << self.size)) as i32 } else { v as i32 })
    }
    /// The value as a stick axis, -32768..=32767.
    pub fn axis(&self, data: &[u8]) -> i16 {
        let Some(v) = self.raw(data) else { return 0 };
        let (min, max) = (self.min as i64, self.max as i64);
        if max <= min { return 0; }
        (((v as i64).clamp(min, max) - min) * 65535 / (max - min) - 32768) as i16
    }
    /// The value as a trigger, 0..=32767.
    pub fn trigger(&self, data: &[u8]) -> i16 {
        let Some(v) = self.raw(data) else { return 0 };
        let (min, max) = (self.min as i64, self.max as i64);
        if max <= min { return 0; }
        (((v as i64).clamp(min, max) - min) * 32767 / (max - min)) as i16
    }
}

pub const MAX_BUTTONS: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    /// The report id the fields are in (0: the device uses no report ids).
    pub report_id: u8,
    /// X Y Z Rx Ry Rz.
    pub axes: [Field; 6],
    pub hat: Field,
    pub brake: Field,
    pub accelerator: Field,
    /// Button n+1 is `buttons[n]`.
    pub buttons: [Field; MAX_BUTTONS],
}

const BUTTON_MAP: [u32; 11] = [A, B, X, Y, LEFT_SHOULDER, RIGHT_SHOULDER, BACK, START, LEFT_STICK, RIGHT_STICK, GUIDE];

impl Layout {
    /// A report, with its id byte when the device uses ids.
    pub fn decode(&self, report: &[u8]) -> Option<State> {
        let data = if self.report_id != 0 {
            let (&id, rest) = report.split_first()?;
            if id != self.report_id { return None; }
            rest
        } else { report };
        let a = &self.axes;
        let (zrz, rxry) = (a[2].present() && a[5].present(), a[3].present() && a[4].present());
        let (rx, ry) = if zrz { (a[2], a[5]) } else { (a[3], a[4]) };
        let (lt, rt) = if self.brake.present() || self.accelerator.present() { (self.brake, self.accelerator) }
            else if zrz && rxry { (a[3], a[4]) } else { (Field::default(), Field::default()) };
        let mut buttons = 0u32;
        for (n, f) in self.buttons.iter().enumerate() {
            if f.raw(data).is_some_and(|v| v != 0) { buttons |= BUTTON_MAP.get(n).copied().unwrap_or(0); }
        }
        if let Some(v) = self.hat.raw(data) {
            let v = v - self.hat.min;
            let range = self.hat.max - self.hat.min + 1;
            // A four-way hat counts in quarters.
            let eighths = if range == 4 { v * 2 } else { v };
            if (0..8).contains(&eighths) { buttons |= hat(eighths as u8); }
        }
        Some(State {
            buttons,
            left_x: a[0].axis(data), left_y: a[1].axis(data),
            right_x: rx.axis(data), right_y: ry.axis(data),
            left_trigger: lt.trigger(data), right_trigger: rt.trigger(data),
        })
    }
}

/// The layout of the first gamepad-like application collection, if the descriptor has
/// one with at least two axes or four buttons.
pub fn parse(desc: &[u8]) -> Option<Layout> {
    #[derive(Clone, Copy, Default)]
    struct Globals { page: u16, min: i32, max: i32, size: u32, count: u32, id: u8 }
    let mut g = Globals::default();
    let mut stack = [Globals::default(); 4];
    let mut depth = 0usize;
    let mut usages = [0u32; 16];
    let mut nusages = 0usize;
    let (mut umin, mut umax) = (0u32, 0u32);
    let mut collection = 0u32;   // nesting inside the pad collection, 0 outside
    let mut found = false;
    // The pad's report id: the id of its first input field.
    let mut id_known = false;
    let mut layout = Layout::default();
    let mut bits = [0u32; 256];  // bit offset per report id
    let mut at = 0usize;
    while at < desc.len() {
        let prefix = desc[at];
        if prefix == 0xFE {
            // A long item: skip it.
            let len = *desc.get(at + 1)? as usize;
            at += 3 + len;
            continue;
        }
        let size = [0usize, 1, 2, 4][(prefix & 3) as usize];
        if at + 1 + size > desc.len() { break; }
        let mut udata = 0u32;
        for i in 0..size { udata |= (desc[at + 1 + i] as u32) << (8 * i); }
        let sdata = match size { 1 => udata as u8 as i8 as i32, 2 => udata as u16 as i16 as i32, 4 => udata as i32, _ => 0 };
        let (kind, tag) = ((prefix >> 2) & 3, prefix >> 4);
        at += 1 + size;
        match (kind, tag) {
            // Main items.
            (0, 0xA) => { // Collection
                let usage = if nusages > 0 { usages[0] } else { 0 };
                let full = if usage >> 16 == 0 { (g.page as u32) << 16 | usage } else { usage };
                if collection > 0 { collection += 1; }
                else if !found && udata == 1 && matches!(full, 0x0001_0004 | 0x0001_0005 | 0x0001_0008) {
                    collection = 1;
                    id_known = false;
                }
                nusages = 0; umin = 0; umax = 0;
            }
            (0, 0xC) => { // End Collection
                if collection > 0 { collection -= 1; if collection == 0 { found = true; } }
            }
            (0, 0x8) | (0, 0x9) | (0, 0xB) => { // Input, Output, Feature
                let count = g.count.min(256);
                let size = g.size.min(32);
                let start = bits[g.id as usize];
                bits[g.id as usize] = start.saturating_add(count * size);
                if tag == 0x8 && collection > 0 && udata & 1 == 0 && !id_known { layout.report_id = g.id; id_known = true; }
                if tag == 0x8 && collection > 0 && udata & 1 == 0 && g.id == layout.report_id && size > 0 {
                    for n in 0..count {
                        let usage = if nusages > 0 { usages[(n as usize).min(nusages - 1)] }
                            else if umax >= umin && umax > 0 { umin.saturating_add(n).min(umax) } else { 0 };
                        let full = if usage >> 16 == 0 { (g.page as u32) << 16 | usage } else { usage };
                        let bit = start + n * size;
                        if bit + size > 0xFFFF { break; }
                        let f = Field { bit: bit as u16, size: size as u8, signed: g.min < 0, min: g.min, max: g.max };
                        match full {
                            0x0001_0030..=0x0001_0035 => layout.axes[(full - 0x0001_0030) as usize] = f,
                            0x0001_0039 => layout.hat = f,
                            0x0002_00C4 => layout.accelerator = f,
                            0x0002_00C5 => layout.brake = f,
                            0x0009_0001..=0x0009_0010 => layout.buttons[(full - 0x0009_0001) as usize] = f,
                            _ => {}
                        }
                    }
                }
                nusages = 0; umin = 0; umax = 0;
            }
            // Global items.
            (1, 0x0) => g.page = udata as u16,
            (1, 0x1) => g.min = sdata,
            (1, 0x2) => g.max = if g.min >= 0 && size < 4 { udata as i32 } else { sdata },
            (1, 0x7) => g.size = udata,
            (1, 0x8) => { g.id = udata as u8; }
            (1, 0x9) => g.count = udata,
            (1, 0xA) => { if depth < stack.len() { stack[depth] = g; depth += 1; } }
            (1, 0xB) => { if depth > 0 { depth -= 1; g = stack[depth]; } }
            // Local items.
            (2, 0x0) => { if nusages < usages.len() { usages[nusages] = if size == 4 { udata } else { udata & 0xFFFF }; nusages += 1; } }
            (2, 0x1) => umin = udata,
            (2, 0x2) => umax = udata,
            _ => {}
        }
    }
    let axes = layout.axes.iter().filter(|f| f.present()).count();
    let buttons = layout.buttons.iter().filter(|f| f.present()).count();
    (axes >= 2 || buttons >= 4).then_some(layout)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain USB gamepad: 12 buttons, hat, X Y Z Rz, no report id.
    const PAD: &[u8] = &[
        0x05, 0x01, 0x09, 0x05, 0xA1, 0x01,
        0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x0C, 0x05, 0x09, 0x19, 0x01, 0x29, 0x0C, 0x81, 0x02,
        0x95, 0x04, 0x81, 0x01, // padding
        0x05, 0x01, 0x25, 0x07, 0x46, 0x3B, 0x01, 0x75, 0x04, 0x95, 0x01, 0x65, 0x14, 0x09, 0x39, 0x81, 0x42,
        0x65, 0x00, 0x95, 0x01, 0x81, 0x01,
        0x26, 0xFF, 0x00, 0x46, 0xFF, 0x00, 0x09, 0x30, 0x09, 0x31, 0x09, 0x32, 0x09, 0x35, 0x75, 0x08, 0x95, 0x04, 0x81, 0x02,
        0xC0,
    ];

    #[test]
    fn plain_gamepad() {
        let l = parse(PAD).unwrap();
        assert_eq!(l.report_id, 0);
        assert_eq!(l.buttons[0].bit, 0);
        assert_eq!(l.buttons[11].bit, 11);
        assert!(!l.buttons[12].present());
        assert_eq!(l.hat.bit, 16);
        assert_eq!(l.axes[0].bit, 24);
        assert_eq!(l.axes[5].bit, 48);
        // Buttons 1 and 4, hat south-west, left stick full left, right stick down.
        let s = l.decode(&[0x09, 0x00, 0x05, 0x00, 0x80, 0x80, 0xFF]).unwrap();
        assert_eq!(s.buttons, A | Y | DOWN | LEFT);
        assert_eq!((s.left_x, s.left_y, s.right_x, s.right_y), (-32768, 128, 128, 32767));
        // Null hat (8) is centred.
        assert_eq!(l.decode(&[0, 0, 0x08, 0x80, 0x80, 0x80, 0x80]).unwrap().buttons, 0);
        // A report too short for its fields reads them as released / centred.
        assert_eq!(l.decode(&[0x01]).unwrap().buttons, A);
    }

    #[test]
    fn report_ids_and_triggers() {
        // Report id 3; X Y Z Rz sticks and Rx Ry triggers (DualShock 4's own descriptor style).
        let desc = [
            0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0x85, 0x03,
            0x09, 0x30, 0x09, 0x31, 0x09, 0x32, 0x09, 0x35, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x04, 0x81, 0x02,
            0x09, 0x33, 0x09, 0x34, 0x95, 0x02, 0x81, 0x02,
            0x05, 0x09, 0x19, 0x01, 0x29, 0x04, 0x25, 0x01, 0x75, 0x01, 0x95, 0x04, 0x81, 0x02,
            0xC0,
        ];
        let l = parse(&desc).unwrap();
        assert_eq!(l.report_id, 3);
        let s = l.decode(&[3, 0x80, 0x80, 0x00, 0xFF, 0xFF, 0x00, 0x02]).unwrap();
        assert_eq!((s.right_x, s.right_y, s.left_trigger, s.right_trigger), (-32768, 32767, 32767, 0));
        assert_eq!(s.buttons, B);
        assert_eq!(l.decode(&[4, 0, 0, 0, 0, 0, 0, 0]), None);
    }

    #[test]
    fn mice_and_keyboards_are_not_pads() {
        const MOUSE: &[u8] = &[0x05,0x01,0x09,0x02,0xa1,0x01,0x09,0x01,0xa1,0x00,0x05,0x09,0x19,0x01,0x29,0x03,
            0x15,0x00,0x25,0x01,0x95,0x03,0x75,0x01,0x81,0x02,0x95,0x01,0x75,0x05,0x81,0x01,0x05,0x01,0x09,0x30,
            0x09,0x31,0x09,0x38,0x15,0x81,0x25,0x7f,0x75,0x08,0x95,0x03,0x81,0x06,0xc0,0xc0];
        assert_eq!(parse(MOUSE), None);
        assert_eq!(parse(&[]), None);
    }

    #[test]
    fn hostile_descriptors_are_bounded() {
        // Huge counts and sizes, deep pushes, truncated items, long items.
        let mut d = vec![0x05, 0x01, 0x09, 0x05, 0xA1, 0x01];
        for _ in 0..10 { d.extend_from_slice(&[0xA4]); }
        d.extend_from_slice(&[0x27, 0xFF, 0xFF, 0xFF, 0x7F, 0x77, 0xFF, 0xFF, 0xFF, 0xFF, 0x97, 0xFF, 0xFF, 0xFF, 0xFF, 0x09, 0x30, 0x81, 0x02]);
        d.extend_from_slice(&[0xFE, 0x05, 0x00, 1, 2, 3, 4, 5]);
        d.extend_from_slice(&[0x05, 0x09, 0x19, 0x01, 0x29, 0xFF, 0x75, 0x01, 0x95, 0xFF, 0x81, 0x02, 0xC0, 0x26]);
        let l = parse(&d);
        if let Some(l) = l { let _ = l.decode(&[0xFF; 64]); }
        for cut in 0..PAD.len() { if let Some(l) = parse(&PAD[..cut]) { let _ = l.decode(&[0xFF; 3]); } }
        let wide = Field { bit: 0, size: 32, signed: true, min: i32::MIN, max: i32::MAX };
        assert_eq!(wide.axis(&[0xFF, 0xFF, 0xFF, 0x7F]), 32767);
        assert_eq!(wide.trigger(&[0, 0, 0, 0x80]), 0);
    }
}
