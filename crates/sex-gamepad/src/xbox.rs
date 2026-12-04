// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Xbox controllers over USB.
//!
//! **Xbox One and Series** speak GIP (Game Input Protocol) on vendor interface
//! FF/47/D0, with an interrupt endpoint each way. Every packet starts with a four-byte
//! header: command, flags, sequence number, payload length. The host must power the
//! controller on (command 0x05) before it sends input; input comes as command 0x20, the
//! Xbox button alone as command 0x07, which the host acknowledges when asked to.
//!
//! **Xbox 360** wired controllers (FF/5D/01) send one fixed 20-byte report and take
//! fixed rumble and LED reports.
//!
//! Layouts follow the public descriptions of both protocols (the Linux `xpad` driver
//! documents them); nothing here is copied code.

use crate::{button::*, trigger_scaled, trigger_u8, flip, Out, State};

pub mod cmd {
    pub const ACK: u8 = 0x01;
    pub const ANNOUNCE: u8 = 0x02;
    pub const STATUS: u8 = 0x03;
    pub const POWER: u8 = 0x05;
    pub const VIRTUAL_KEY: u8 = 0x07;
    pub const RUMBLE: u8 = 0x09;
    pub const LED: u8 = 0x0A;
    pub const INPUT: u8 = 0x20;
}
/// Header flag bits.
pub const OPT_ACK: u8 = 0x10;
pub const OPT_INTERNAL: u8 = 0x20;

/// What a GIP packet from the controller asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gip {
    /// New input: the state now (the Xbox button is kept from command 0x07).
    Input(State),
    /// Nothing for the host.
    Nothing,
}

/// One GIP controller: its sequence counter and the Xbox button, which arrives apart
/// from the other input.
#[derive(Clone, Copy, Debug, Default)]
pub struct GipPad {
    seq: u8,
    guide: bool,
    last: State,
}

/// A packet to send: its bytes and length.
pub type Packet = ([u8; 64], usize);

fn packet(bytes: &[u8]) -> Packet {
    let mut p = [0u8; 64];
    p[..bytes.len()].copy_from_slice(bytes);
    (p, bytes.len())
}

impl GipPad {
    pub const fn new() -> GipPad { GipPad { seq: 0, guide: false, last: State { buttons: 0, left_x: 0, left_y: 0, right_x: 0, right_y: 0, left_trigger: 0, right_trigger: 0 } } }

    fn next_seq(&mut self) -> u8 {
        self.seq = self.seq.wrapping_add(1);
        if self.seq == 0 { self.seq = 1; }
        self.seq
    }

    /// The packets that start a controller, in order: power on, then (for the models
    /// that need it) the second start packet, then the Xbox button's light on.
    pub fn start(&mut self, product: u16) -> ([Packet; 3], usize) {
        let mut out = [packet(&[]); 3];
        let mut n = 0;
        let s = self.next_seq();
        out[n] = packet(&[cmd::POWER, OPT_INTERNAL, s, 0x01, 0x00]); n += 1;
        // Xbox One S, Elite Series 2 and Series X|S want this as well before input.
        if matches!(product, 0x02EA | 0x0B00 | 0x0B12) {
            let s = self.next_seq();
            out[n] = packet(&[cmd::POWER, OPT_INTERNAL, s, 0x0F, 0x06]); n += 1;
        }
        let s = self.next_seq();
        out[n] = packet(&[cmd::LED, OPT_INTERNAL, s, 0x03, 0x00, 0x01, 0x14]); n += 1;
        (out, n)
    }

    /// One packet from the controller. `reply` is set to a packet to send back
    /// (an acknowledgement) when the controller asked for one.
    pub fn input(&mut self, r: &[u8], reply: &mut Option<Packet>) -> Gip {
        *reply = None;
        if r.len() < 4 { return Gip::Nothing; }
        let (command, flags, seq) = (r[0], r[1], r[2]);
        match command {
            cmd::VIRTUAL_KEY if r.len() >= 5 => {
                if flags & OPT_ACK != 0 {
                    *reply = Some(packet(&[cmd::ACK, OPT_INTERNAL, seq, 0x09, 0x00, cmd::VIRTUAL_KEY, OPT_INTERNAL, 0, 0, 0, 0, 0, 0]));
                }
                self.guide = r[4] & 1 != 0;
                let mut s = self.last;
                s.buttons = (s.buttons & !GUIDE) | if self.guide { GUIDE } else { 0 };
                self.last = s;
                Gip::Input(s)
            }
            cmd::INPUT if r.len() >= 18 => {
                let le = |at: usize| i16::from_le_bytes([r[at], r[at + 1]]);
                let lt = u16::from_le_bytes([r[6], r[7]]) as u32;
                let rt = u16::from_le_bytes([r[8], r[9]]) as u32;
                let (b0, b1) = (r[4], r[5]);
                let mut b = 0u32;
                let bit = |byte: u8, n: u8, v: u32| if byte >> n & 1 != 0 { v } else { 0 };
                b |= bit(b0, 2, START) | bit(b0, 3, BACK) | bit(b0, 4, A) | bit(b0, 5, B) | bit(b0, 6, X) | bit(b0, 7, Y);
                b |= bit(b1, 0, UP) | bit(b1, 1, DOWN) | bit(b1, 2, LEFT) | bit(b1, 3, RIGHT);
                b |= bit(b1, 4, LEFT_SHOULDER) | bit(b1, 5, RIGHT_SHOULDER) | bit(b1, 6, LEFT_STICK) | bit(b1, 7, RIGHT_STICK);
                if self.guide { b |= GUIDE; }
                let s = State {
                    buttons: b,
                    left_trigger: trigger_scaled(lt, 1023), right_trigger: trigger_scaled(rt, 1023),
                    left_x: le(10), left_y: flip(le(12)), right_x: le(14), right_y: flip(le(16)),
                };
                if flags & OPT_ACK != 0 {
                    *reply = Some(packet(&[cmd::ACK, OPT_INTERNAL, seq, 0x09, 0x00, cmd::INPUT, OPT_INTERNAL, 0, 0, 0, 0, 0, 0]));
                }
                self.last = s;
                Gip::Input(s)
            }
            _ => {
                if flags & OPT_ACK != 0 {
                    *reply = Some(packet(&[cmd::ACK, OPT_INTERNAL, seq, 0x09, 0x00, command, OPT_INTERNAL, 0, 0, 0, 0, 0, 0]));
                }
                Gip::Nothing
            }
        }
    }

    /// Rumble: both main motors (the trigger motors stay still).
    pub fn rumble(&mut self, o: Out) -> Packet {
        let s = self.next_seq();
        let (strong, weak) = ((o.low >> 9) as u8, (o.high >> 9) as u8);
        packet(&[cmd::RUMBLE, 0x00, s, 0x09, 0x00, 0x0F, 0x00, 0x00, strong, weak, 0xFF, 0x00, 0xFF])
    }
}

/// An Xbox 360 report: `00 14` then buttons, triggers and sticks.
pub fn x360(r: &[u8]) -> Option<State> {
    if r.len() < 14 || r[0] != 0x00 || r[1] < 0x14 { return None; }
    let le = |at: usize| i16::from_le_bytes([r[at], r[at + 1]]);
    let (b0, b1) = (r[2], r[3]);
    let bit = |byte: u8, n: u8, v: u32| if byte >> n & 1 != 0 { v } else { 0 };
    let buttons = bit(b0, 0, UP) | bit(b0, 1, DOWN) | bit(b0, 2, LEFT) | bit(b0, 3, RIGHT)
        | bit(b0, 4, START) | bit(b0, 5, BACK) | bit(b0, 6, LEFT_STICK) | bit(b0, 7, RIGHT_STICK)
        | bit(b1, 0, LEFT_SHOULDER) | bit(b1, 1, RIGHT_SHOULDER) | bit(b1, 2, GUIDE)
        | bit(b1, 4, A) | bit(b1, 5, B) | bit(b1, 6, X) | bit(b1, 7, Y);
    Some(State {
        buttons,
        left_trigger: trigger_u8(r[4]), right_trigger: trigger_u8(r[5]),
        left_x: le(6), left_y: flip(le(8)), right_x: le(10), right_y: flip(le(12)),
    })
}

/// The Xbox 360 rumble report.
pub fn x360_rumble(o: Out) -> [u8; 8] { [0x00, 0x08, 0x00, (o.low >> 8) as u8, (o.high >> 8) as u8, 0, 0, 0] }

/// The Xbox 360 ring light: quadrant `player` (1..=4) lit; 0 turns it off.
pub fn x360_led(player: u8) -> [u8; 3] {
    [0x01, 0x03, if (1..=4).contains(&player) { 0x05 + player } else { 0x00 }]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gip_input(b0: u8, b1: u8, lt: u16, rt: u16, sticks: [i16; 4]) -> [u8; 18] {
        let mut r = [0u8; 18];
        r[0] = cmd::INPUT; r[1] = 0x00; r[2] = 7; r[3] = 0x0E;
        r[4] = b0; r[5] = b1;
        r[6..8].copy_from_slice(&lt.to_le_bytes()); r[8..10].copy_from_slice(&rt.to_le_bytes());
        for (n, v) in sticks.iter().enumerate() { r[10 + 2 * n..12 + 2 * n].copy_from_slice(&v.to_le_bytes()); }
        r
    }

    #[test]
    fn gip_starts_with_power_on() {
        let mut p = GipPad::new();
        let (packets, n) = p.start(0x0B12);
        assert_eq!(n, 3);
        assert_eq!(&packets[0].0[..packets[0].1], &[0x05, 0x20, 1, 0x01, 0x00]);
        assert_eq!(&packets[1].0[..packets[1].1], &[0x05, 0x20, 2, 0x0F, 0x06]);
        assert_eq!(packets[2].0[0], cmd::LED);
        let (_, n) = GipPad::new().start(0x02D1);
        assert_eq!(n, 2);
    }

    #[test]
    fn gip_input_and_guide() {
        let mut p = GipPad::new();
        let mut reply = None;
        // A + menu, d-pad up + LB, half left trigger, stick up-right.
        let r = gip_input(0x14, 0x11, 512, 1023, [32767, 32767, -100, 0]);
        let Gip::Input(s) = p.input(&r, &mut reply) else { panic!() };
        assert_eq!(s.buttons, A | START | UP | LEFT_SHOULDER);
        assert_eq!(s.left_trigger, trigger_scaled(512, 1023));
        assert_eq!(s.right_trigger, 32767);
        assert_eq!((s.left_x, s.left_y, s.right_x, s.right_y), (32767, -32768, -100, -1));
        assert!(reply.is_none());
        // The Xbox button, asking for an acknowledgement.
        let Gip::Input(s) = p.input(&[cmd::VIRTUAL_KEY, OPT_ACK | OPT_INTERNAL, 9, 2, 1, 0x5B], &mut reply) else { panic!() };
        assert_eq!(s.buttons, A | START | UP | LEFT_SHOULDER | GUIDE);
        let (ack, n) = reply.unwrap();
        assert_eq!(&ack[..n], &[cmd::ACK, OPT_INTERNAL, 9, 0x09, 0x00, cmd::VIRTUAL_KEY, OPT_INTERNAL, 0, 0, 0, 0, 0, 0]);
        // The next input keeps it held.
        let Gip::Input(s) = p.input(&gip_input(0, 0, 0, 0, [0; 4]), &mut reply) else { panic!() };
        assert_eq!(s.buttons, GUIDE);
    }

    #[test]
    fn gip_short_and_unknown_packets() {
        let mut p = GipPad::new();
        let mut reply = None;
        assert_eq!(p.input(&[], &mut reply), Gip::Nothing);
        assert_eq!(p.input(&[cmd::INPUT, 0, 1, 2, 0, 0], &mut reply), Gip::Nothing);
        assert_eq!(p.input(&[cmd::ANNOUNCE, OPT_INTERNAL | OPT_ACK, 4, 0x1C], &mut reply), Gip::Nothing);
        assert_eq!(reply.unwrap().0[5], cmd::ANNOUNCE);
    }

    #[test]
    fn gip_rumble() {
        let mut p = GipPad::new();
        let (r, n) = p.rumble(Out { low: 65535, high: 32768, rgb: None, player: 0 });
        assert_eq!(&r[..n], &[0x09, 0x00, 1, 0x09, 0x00, 0x0F, 0, 0, 127, 64, 0xFF, 0x00, 0xFF]);
    }

    #[test]
    fn x360_report() {
        let mut r = [0u8; 20];
        r[1] = 0x14; r[2] = 0x30; r[3] = 0x14; r[4] = 255; r[5] = 0;
        r[6..8].copy_from_slice(&(-32768i16).to_le_bytes());
        r[8..10].copy_from_slice(&(32767i16).to_le_bytes());
        let s = x360(&r).unwrap();
        assert_eq!(s.buttons, START | BACK | GUIDE | A);
        assert_eq!((s.left_trigger, s.right_trigger, s.left_x, s.left_y), (32767, 0, -32768, -32768));
        assert_eq!(x360(&r[..13]), None);
        r[0] = 1;
        assert_eq!(x360(&r), None);
        assert_eq!(x360_rumble(Out { low: 0xFFFF, high: 0x0100, rgb: None, player: 0 }), [0, 8, 0, 0xFF, 0x01, 0, 0, 0]);
        assert_eq!(x360_led(1), [1, 3, 6]);
        assert_eq!(x360_led(9), [1, 3, 0]);
    }
}
