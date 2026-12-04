// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Sony controllers: DualSense (PS5) and DualShock 4 (PS4), over USB and Bluetooth.
//!
//! Over USB both send input report 0x01. Over Bluetooth they first send a short
//! report 0x01 (sticks, buttons, triggers only); after the host reads feature report
//! 0x05 they send the full report, 0x31 or 0x11, with
//! the USB layout one or two bytes further on. Bluetooth output reports end with a
//! CRC-32 over a 0xA2 prefix and the report.
//!
//! Byte layouts follow the public descriptions of both controllers (Linux's
//! `hid-playstation` documents them); nothing here is copied code.

use crate::{axis_u8, button::*, crc::crc32, hat, trigger_u8, Battery, Out, State};

/// The feature report that turns on full Bluetooth input (calibration data): 0x05 on
/// both controllers over Bluetooth (the DualShock 4 numbers it 0x02 over USB).
pub const BLUETOOTH_FEATURE_CALIBRATION: u8 = 0x05;

/// Sticks, the face buttons and d-pad (`b0`), the shoulders and options (`b1`), PS and
/// touchpad (`b2`): the part both controllers and every report share. `sticks` are
/// X, Y, RX, RY.
fn common(sticks: &[u8], b0: u8, b1: u8, b2: u8, l2: u8, r2: u8, misc_mute: bool) -> State {
    let bit = |byte: u8, n: u8, v: u32| if byte >> n & 1 != 0 { v } else { 0 };
    let mut buttons = hat(b0 & 0x0F)
        | bit(b0, 4, X) | bit(b0, 5, A) | bit(b0, 6, B) | bit(b0, 7, Y)
        | bit(b1, 0, LEFT_SHOULDER) | bit(b1, 1, RIGHT_SHOULDER)
        | bit(b1, 4, BACK) | bit(b1, 5, START) | bit(b1, 6, LEFT_STICK) | bit(b1, 7, RIGHT_STICK)
        | bit(b2, 0, GUIDE) | bit(b2, 1, TOUCHPAD);
    if misc_mute { buttons |= bit(b2, 2, MISC); }
    State {
        buttons,
        left_x: axis_u8(sticks[0]), left_y: axis_u8(sticks[1]),
        right_x: axis_u8(sticks[2]), right_y: axis_u8(sticks[3]),
        left_trigger: trigger_u8(l2), right_trigger: trigger_u8(r2),
    }
}

/// The short Bluetooth report both send before full input is on (report 0x01, at
/// least 10 bytes): X Y RX RY, three button bytes, L2 R2.
fn short(r: &[u8], dualsense: bool) -> Option<State> {
    if r.len() < 10 || r[0] != 0x01 { return None; }
    Some(common(&r[1..5], r[5], r[6], r[7], r[8], r[9], dualsense))
}

/// A DualSense input report. `bluetooth` says which link it came over.
pub fn dualsense(r: &[u8], bluetooth: bool) -> Option<(State, Option<Battery>)> {
    let at = match (bluetooth, r.first()) {
        (false, Some(0x01)) => 1,
        (true, Some(0x31)) => 2,
        (true, Some(0x01)) => return short(r, true).map(|s| (s, None)),
        _ => return None,
    };
    // X Y RX RY L2 R2 seq, buttons x4, ... status 52 bytes in.
    if r.len() < at + 53 { return None; }
    let d = &r[at..];
    let state = common(&d[0..4], d[7], d[8], d[9], d[4], d[5], true);
    let status = d[52];
    let level = status & 0x0F;
    let charge = status >> 4;
    let battery = match charge {
        0x0 | 0x1 => Some(Battery { percent: (level as u32 * 10 + 5).min(100) as u8, charging: charge == 1 }),
        0x2 => Some(Battery { percent: 100, charging: false }),
        _ => None,
    };
    Some((state, battery))
}

/// A DualShock 4 input report.
pub fn dualshock4(r: &[u8], bluetooth: bool) -> Option<(State, Option<Battery>)> {
    let at = match (bluetooth, r.first()) {
        (false, Some(0x01)) => 1,
        (true, Some(0x11)) => 3,
        (true, Some(0x01)) => return short(r, false).map(|s| (s, None)),
        _ => return None,
    };
    // X Y RX RY, buttons x3, L2 R2, ... status 29 bytes in.
    if r.len() < at + 30 { return None; }
    let d = &r[at..];
    let state = common(&d[0..4], d[4], d[5], d[6], d[7], d[8], false);
    let status = d[29];
    let (level, cable) = (status & 0x0F, status & 0x10 != 0);
    let battery = if cable {
        Some(if level >= 11 { Battery { percent: 100, charging: false } } else { Battery { percent: (level as u32 * 10).min(100) as u8, charging: true } })
    } else {
        Some(Battery { percent: (level as u32 * 10 + 5).min(100) as u8, charging: false })
    };
    Some((state, battery))
}

/// Player lights on a DualSense: five LEDs under the touchpad, centred patterns.
fn dualsense_player(player: u8) -> u8 {
    match player { 1 => 0b00100, 2 => 0b01010, 3 => 0b10101, 4 => 0b11011, _ => 0 }
}

/// The 47 bytes every DualSense output report carries. `first` also fades out the
/// blue light the controller shows until the host takes over.
fn dualsense_common(o: Out, first: bool) -> [u8; 47] {
    let mut c = [0u8; 47];
    c[0] = 0x01 | 0x02; // compatible vibration, haptics select
    c[1] = 0x04 | 0x10; // light bar, player lights
    c[2] = (o.high >> 8) as u8; // right motor: the light, fast one
    c[3] = (o.low >> 8) as u8;  // left motor: the heavy one
    if first { c[38] = 0x02; c[41] = 0x02; }
    c[43] = dualsense_player(o.player);
    let rgb = o.rgb.unwrap_or([0, 0, 64]);
    c[44] = rgb[0]; c[45] = rgb[1]; c[46] = rgb[2];
    c
}

/// A DualSense output report (rumble, light bar, player lights): its bytes and length.
/// `seq` counts Bluetooth reports (0..=15).
pub fn dualsense_out(o: Out, bluetooth: bool, seq: u8, first: bool) -> ([u8; 78], usize) {
    let mut r = [0u8; 78];
    let c = dualsense_common(o, first);
    if !bluetooth {
        r[0] = 0x02;
        r[1..48].copy_from_slice(&c);
        return (r, 63);
    }
    r[0] = 0x31;
    r[1] = (seq & 0x0F) << 4;
    r[2] = 0x10;
    r[3..50].copy_from_slice(&c);
    let crc = crc32(&[&[0xA2], &r[..74]]);
    r[74..78].copy_from_slice(&crc.to_le_bytes());
    (r, 78)
}

/// A DualShock 4 output report (rumble and light bar).
pub fn dualshock4_out(o: Out, bluetooth: bool) -> ([u8; 78], usize) {
    let mut r = [0u8; 78];
    let rgb = o.rgb.unwrap_or([0, 0, 64]);
    let at = if bluetooth { 3 } else { 1 };
    if bluetooth { r[0] = 0x11; r[1] = 0xC0; } else { r[0] = 0x05; }
    r[at] = 0x01 | 0x02; // motors, light bar
    r[at + 3] = (o.high >> 8) as u8;
    r[at + 4] = (o.low >> 8) as u8;
    r[at + 5] = rgb[0]; r[at + 6] = rgb[1]; r[at + 7] = rgb[2];
    if !bluetooth { return (r, 32); }
    let crc = crc32(&[&[0xA2], &r[..74]]);
    r[74..78].copy_from_slice(&crc.to_le_bytes());
    (r, 78)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ds_usb() -> [u8; 64] {
        let mut r = [0u8; 64];
        r[0] = 0x01;
        r[1] = 128; r[2] = 0; r[3] = 255; r[4] = 128; // left stick up, right stick right
        r[5] = 255; r[6] = 0;                         // L2 full
        r[8] = 0x20 | 0x02;                           // cross, d-pad east
        r[9] = 0x01 | 0x20;                           // L1, options
        r[10] = 0x01 | 0x04;                          // PS, mute
        r[1 + 52] = 0x17;                             // charging, level 7
        r
    }

    #[test]
    fn dualsense_usb_report() {
        let (s, b) = dualsense(&ds_usb(), false).unwrap();
        assert_eq!(s.buttons, A | RIGHT | LEFT_SHOULDER | START | GUIDE | MISC);
        assert_eq!((s.left_x, s.left_y, s.right_x, s.right_y), (128, -32768, 32767, 128));
        assert_eq!((s.left_trigger, s.right_trigger), (32767, 0));
        assert_eq!(b, Some(Battery { percent: 75, charging: true }));
        assert_eq!(dualsense(&ds_usb()[..40], false), None);
        assert_eq!(dualsense(&ds_usb(), true), Some((short(&ds_usb(), true).unwrap(), None)));
    }

    #[test]
    fn dualsense_bluetooth_reports() {
        // Full report: the USB layout one byte further on.
        let usb = ds_usb();
        let mut r = [0u8; 78];
        r[0] = 0x31; r[1] = 0x00;
        r[2..65].copy_from_slice(&usb[1..64]);
        assert_eq!(dualsense(&r, true).unwrap().0, dualsense(&usb, false).unwrap().0);
        assert_eq!(dualsense(&r, false), None);
        // Short report before calibration is read.
        let short = [0x01, 128, 128, 128, 128, 0x08 | 0x80, 0x02, 0x02, 0, 10];
        let (s, b) = dualsense(&short, true).unwrap();
        assert_eq!(s.buttons, Y | RIGHT_SHOULDER | TOUCHPAD);
        assert_eq!(s.right_trigger, trigger_u8(10));
        assert_eq!(b, None);
    }

    #[test]
    fn dualshock4_reports() {
        let mut r = [0u8; 64];
        r[0] = 0x01; r[1] = 0; r[2] = 255; r[3] = 128; r[4] = 128;
        r[5] = 0x10 | 0x06; r[6] = 0x10 | 0x80; r[7] = 0x02; r[8] = 0; r[9] = 128;
        r[1 + 29] = 0x10 | 0x0B;
        let (s, b) = dualshock4(&r, false).unwrap();
        assert_eq!(s.buttons, X | LEFT | BACK | RIGHT_STICK | TOUCHPAD);
        assert_eq!((s.left_x, s.left_y), (-32768, 32767));
        assert_eq!(b, Some(Battery { percent: 100, charging: false }));
        let mut bt = [0u8; 78];
        bt[0] = 0x11;
        bt[3..66].copy_from_slice(&r[1..64]);
        assert_eq!(dualshock4(&bt, true).unwrap().0, s);
        assert_eq!(dualshock4(&r[..20], false), None);
    }

    #[test]
    fn outputs() {
        let o = Out { low: 0xFF00, high: 0x8000, rgb: Some([1, 2, 3]), player: 2 };
        let (r, n) = dualsense_out(o, false, 0, true);
        assert_eq!(n, 63);
        assert_eq!(&r[..5], &[0x02, 0x03, 0x14, 0x80, 0xFF]);
        assert_eq!(&r[44..48], &[0b01010, 1, 2, 3]);
        assert_eq!((r[39], r[42]), (0x02, 0x02));
        let (r, n) = dualsense_out(o, true, 3, false);
        assert_eq!(n, 78);
        assert_eq!(&r[..6], &[0x31, 0x30, 0x10, 0x03, 0x14, 0x80]);
        let crc = crc32(&[&[0xA2], &r[..74]]);
        assert_eq!(&r[74..], &crc.to_le_bytes());
        let (r, n) = dualshock4_out(o, false);
        assert_eq!(n, 32);
        assert_eq!(&r[..9], &[0x05, 0x03, 0, 0, 0x80, 0xFF, 1, 2, 3]);
        let (r, n) = dualshock4_out(o, true);
        assert_eq!(n, 78);
        assert_eq!(&r[..11], &[0x11, 0xC0, 0, 0x03, 0, 0, 0x80, 0xFF, 1, 2, 3]);
    }
}
