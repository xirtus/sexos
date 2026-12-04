// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Classic Bluetooth HID (HID Profile 1.1): two L2CAP channels, control (PSM 0x11) and
//! interrupt (PSM 0x13). The host opens control first, then interrupt (a device that
//! reconnects opens them to us in the same order), then asks for the boot protocol, so
//! every keyboard and mouse sends the fixed boot reports: `A1 01` + keyboard report,
//! `A1 02` + mouse report, on the interrupt channel.
//!
//! Report protocol (reports laid out by the descriptor in the device's SDP record) is not
//! used: SDP is not implemented, and the boot protocol is mandatory for keyboards and
//! mice that claim it, which is what a desktop needs.

use crate::hid::{self, Input};
use alloc::vec::Vec;

pub const PSM_CONTROL: u16 = 0x0011;
pub const PSM_INTERRUPT: u16 = 0x0013;

/// Transaction headers (type << 4 | parameter).
pub const HANDSHAKE: u8 = 0x00;
pub const HID_CONTROL: u8 = 0x10;
pub const SET_PROTOCOL_BOOT: u8 = 0x70;
/// GET_REPORT of a feature report (type 3); the report id follows.
pub const GET_REPORT_FEATURE: u8 = 0x43;
pub const SET_PROTOCOL_REPORT: u8 = 0x71;
pub const DATA_INPUT: u8 = 0xA1;
pub const DATA_OUTPUT: u8 = 0xA2;
/// HID_CONTROL parameter: the device is unplugged (bond removed on the device).
pub const VIRTUAL_CABLE_UNPLUG: u8 = 0x05;

/// Boot report ids.
pub const BOOT_KEYBOARD: u8 = 1;
pub const BOOT_MOUSE: u8 = 2;

/// Decode one interrupt-channel message.
pub fn input(msg: &[u8]) -> Option<Input> {
    let (&header, rest) = msg.split_first()?;
    if header != DATA_INPUT { return None; }
    let (&id, report) = rest.split_first()?;
    match id {
        BOOT_KEYBOARD => hid::boot_keyboard(report),
        BOOT_MOUSE => hid::boot_mouse(report),
        _ => None,
    }
}

/// A game controller on classic HID: Sony's DualSense and DualShock 4. They do not
/// speak the boot protocol; the host reads their calibration feature report, after
/// which they send full input reports (0x31 DualSense, 0x11 DualShock 4) and the report
/// id tells which controller it is. Until then they send a short report 0x01.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadLink {
    pub kind: Option<sex_gamepad::Kind>,
    /// Short reports seen before a full one.
    pub short: u16,
    /// DualSense output reports sent (their sequence number).
    pub seq: u8,
}

/// The request that turns on a Sony controller's full reports, on the control channel.
pub fn pad_start() -> [u8; 2] { [GET_REPORT_FEATURE, sex_gamepad::sony::BLUETOOTH_FEATURE_CALIBRATION] }

/// What a game controller's interrupt-channel message gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadEvent {
    /// The controller said which it is (its first full report): announce it.
    Identified(sex_gamepad::Kind),
    State(sex_gamepad::State, Option<sex_gamepad::Battery>),
}

/// Decode one interrupt-channel message from a game controller: up to two events
/// (the identification, then the state).
pub fn pad_input(link: &mut PadLink, msg: &[u8]) -> ([Option<PadEvent>; 2], bool) {
    use sex_gamepad::{sony, Kind};
    let mut out = [None, None];
    let Some((&DATA_INPUT, report)) = msg.split_first() else { return (out, false) };
    let id = report.first().copied().unwrap_or(0);
    let kind = match id { 0x31 => Some(Kind::DualSense), 0x11 => Some(Kind::DualShock4), _ => None };
    let mut fresh = false;
    if let Some(k) = kind {
        if link.kind != Some(k) { link.kind = Some(k); out[0] = Some(PadEvent::Identified(k)); fresh = true; }
    } else if id == 0x01 && link.kind.is_none() {
        link.short = link.short.saturating_add(1);
    }
    let decoded = match link.kind {
        Some(Kind::DualShock4) => sony::dualshock4(report, true),
        Some(_) => sony::dualsense(report, true),
        None => None,
    };
    if let Some((s, b)) = decoded { out[1] = Some(PadEvent::State(s, b)); }
    (out, fresh)
}

/// A DualSense or DualShock 4 output report (light bar, player light, rumble) as an
/// interrupt-channel message.
pub fn pad_output(link: &mut PadLink, o: sex_gamepad::Out, first: bool) -> Option<Vec<u8>> {
    use sex_gamepad::{sony, Kind};
    let (r, len) = match link.kind? {
        Kind::DualSense => { let seq = link.seq; link.seq = (link.seq + 1) & 0x0F; sony::dualsense_out(o, true, seq, first) }
        Kind::DualShock4 => sony::dualshock4_out(o, true),
        _ => return None,
    };
    let mut m = Vec::with_capacity(len + 1);
    m.push(DATA_OUTPUT);
    m.extend_from_slice(&r[..len]);
    Some(m)
}

/// Whether a class of device is a game controller: major class Peripheral, minor
/// Joystick or Gamepad.
pub fn is_pad_class(class: u32) -> bool { (class >> 8) & 0x1F == 0x05 && matches!((class >> 2) & 0x0F, 1 | 2) }

/// The keyboard LEDs (num, caps, scroll lock), sent on the interrupt channel.
pub fn leds(bits: u8) -> [u8; 3] { [DATA_OUTPUT, BOOT_KEYBOARD, bits] }

/// What a control-channel message means to the host.
#[derive(Debug, PartialEq, Eq)]
pub enum Control { Handshake(u8), Unplug, Other }

pub fn control(msg: &[u8]) -> Control {
    match msg.first() {
        Some(&h) if h >> 4 == HANDSHAKE >> 4 => Control::Handshake(h & 0x0F),
        Some(&h) if h == HID_CONTROL | VIRTUAL_CABLE_UNPLUG => Control::Unplug,
        _ => Control::Other,
    }
}

#[cfg(test)]
mod pad_tests {
    use super::*;
    #[test]
    fn sony_pads() {
        use sex_gamepad::Kind;
        assert!(is_pad_class(0x002508));
        assert!(!is_pad_class(0x002540));
        assert_eq!(pad_start(), [0x43, 0x05]);
        let mut link = PadLink::default();
        let short = [DATA_INPUT, 0x01, 128, 128, 128, 128, 0x08, 0, 0, 0, 0];
        let (ev, fresh) = pad_input(&mut link, &short);
        assert_eq!((ev, fresh, link.short), ([None, None], false, 1));
        let mut full = [0u8; 79];
        full[0] = DATA_INPUT; full[1] = 0x31; full[3] = 128; full[4] = 128; full[5] = 128; full[6] = 128; full[10] = 0x28;
        let (ev, fresh) = pad_input(&mut link, &full);
        assert!(fresh);
        assert_eq!(ev[0], Some(PadEvent::Identified(Kind::DualSense)));
        let Some(PadEvent::State(s, _)) = ev[1] else { panic!() };
        assert_eq!(s.buttons, sex_gamepad::button::A);
        let (ev, fresh) = pad_input(&mut link, &full);
        assert!(!fresh && ev[0].is_none() && ev[1].is_some());
        let m = pad_output(&mut link, sex_gamepad::Out::default(), true).unwrap();
        assert_eq!((m[0], m[1], m.len()), (DATA_OUTPUT, 0x31, 79));
        assert_eq!(link.seq, 1);
        assert_eq!(pad_input(&mut link, &[0xA3, 0x05, 1, 2]).0, [None, None]);
    }
}
