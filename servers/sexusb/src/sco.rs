// SPDX-License-Identifier: GPL-3.0-only
//! Bluetooth audio links (SCO/eSCO) over USB: the controller's second interface
//! (class 0xE0/0x01/0x01, the HCI interface's number + 1) has one isochronous IN and
//! OUT endpoint per alternate setting, sized for how many voice channels run. Alternate
//! setting 0 carries nothing; setting 2 carries one 16-bit CVSD channel in 17-byte packets
//! (Bluetooth Core, Vol 4 Part B, 2.1.1).
//!
//! The HCI synchronous packets (2-byte handle, 1-byte length, data) run through the
//! endpoints as one byte stream: what comes in is split back into packets by their
//! lengths, and what goes out is cut into packets of the endpoint's size.
//!
//! Pure arithmetic and parsing with no MMIO, so `tests/sexusb_isoch.rs` runs this exact file.

pub const MAX_ALTS: usize = 8;
/// The alternate setting for one 16-bit voice channel (CVSD, 8 kHz).
pub const ALT_ONE_16BIT: u8 = 2;
/// The HCI synchronous packet header: handle (with status bits), length.
pub const HEADER: usize = 3;

/// One alternate setting's endpoints: addresses, max packet sizes, bInterval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Alt { pub alt: u8, pub input: u8, pub in_mps: u16, pub output: u8, pub out_mps: u16, pub interval: u8 }

/// The isochronous interface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Iface { pub iface: u8, pub alts: [Alt; MAX_ALTS], pub n: usize }

impl Iface {
    pub fn alt(&self, alt: u8) -> Option<Alt> { self.alts[..self.n].iter().copied().find(|a| a.alt == alt) }
}

/// Find the isochronous interface that follows the HCI interface `hci` in one
/// configuration descriptor. Alternate settings without both endpoints are left out.
pub fn parse(cfg: &[u8], hci: u8) -> Option<Iface> {
    let mut f = Iface { iface: hci.wrapping_add(1), ..Default::default() };
    let (mut ours, mut cur) = (false, Alt::default());
    let mut at = 0;
    let flush = |f: &mut Iface, cur: Alt, ours: bool| {
        if ours && cur.input != 0 && cur.output != 0 && f.n < MAX_ALTS && f.alt(cur.alt).is_none() { f.alts[f.n] = cur; f.n += 1; }
    };
    while at + 2 <= cfg.len() {
        let len = cfg[at] as usize;
        if len < 2 || at + len > cfg.len() { break; }
        match cfg[at + 1] {
            4 if len >= 9 => {
                flush(&mut f, cur, ours);
                ours = cfg[at + 2] == f.iface && cfg[at + 5] == 0xE0 && cfg[at + 6] == 0x01 && cfg[at + 7] == 0x01;
                cur = Alt { alt: cfg[at + 3], ..Default::default() };
            }
            5 if len >= 7 && ours && cfg[at + 3] & 3 == 1 => {
                let (addr, mps, interval) = (cfg[at + 2], u16::from_le_bytes([cfg[at + 4], cfg[at + 5]]), cfg[at + 6]);
                if addr & 0x80 != 0 { cur.input = addr; cur.in_mps = mps; } else { cur.output = addr; cur.out_mps = mps; }
                cur.interval = interval;
            }
            _ => {}
        }
        at += len;
    }
    flush(&mut f, cur, ours);
    (f.n > 0).then_some(f)
}

/// Whole synchronous packets from the IN byte stream.
#[derive(Clone, Copy)]
pub struct Reassembly { buf: [u8; HEADER + 255], len: usize }

impl Default for Reassembly { fn default() -> Self { Reassembly { buf: [0; HEADER + 255], len: 0 } } }

impl Reassembly {
    pub fn reset(&mut self) { self.len = 0; }
    /// Feed what one isochronous packet carried; `emit` gets each whole packet.
    pub fn feed(&mut self, mut data: &[u8], mut emit: impl FnMut(&[u8])) {
        while !data.is_empty() {
            let need = if self.len < HEADER { HEADER } else { HEADER + self.buf[2] as usize };
            let take = (need - self.len).min(data.len());
            self.buf[self.len..self.len + take].copy_from_slice(&data[..take]);
            self.len += take;
            data = &data[take..];
            if self.len >= HEADER && self.len == HEADER + self.buf[2] as usize {
                emit(&self.buf[..self.len]);
                self.len = 0;
            }
        }
    }
}

/// The isochronous packets a synchronous packet of `len` bytes goes out in.
pub fn pieces(len: usize, mps: u16) -> usize { if mps == 0 { 0 } else { len.div_ceil(mps as usize) } }
