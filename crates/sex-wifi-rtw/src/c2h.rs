// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Chip-to-host events ("C2H"): packets of type `rx::PktType::C2h` on RXQ.
//!
//! A C2H starts with an 8-byte header. Word 0: category (1:0), class (7:2),
//! function (15:8). Word 1: total length, header included (13:0). (Linux
//! fw.h RTW89_C2H_HDR_*; fw.c `rtw89_fw_c2h_parse_attr`.) Handled here, as
//! far as the start and the interface commands need them (mac.c
//! `rtw89_mac_c2h_handle`, class INFO):
//!
//! - the receive ack (`RecAck`) and the done ack (`DoneAck`) of a host
//!   command, which name the command by category, class, function and
//!   sequence number; the done ack carries the firmware's return code;
//! - the firmware log (`Log`: the bytes after the header).
//!
//! Everything else is `Other`. `Acks` remembers the host commands that asked
//! for acks and matches the acks against them, so a command the firmware
//! rejected (non-zero return code) or never answered is visible.

use crate::h2c;
use crate::hostif_regs as h;

pub const HEADER_BYTES: usize = h::RTW89_C2H_HEADER_LEN as usize;
/// enum rtw89_fw_c2h_category (numbered implicitly in Linux fw.h: TEST 0,
/// MAC 1, OUTSRC 2).
pub const CAT_TEST: u8 = 0;
pub const CAT_MAC: u8 = 1;
pub const CAT_OUTSRC: u8 = 2;
pub const CLASS_INFO: u8 = h::RTW89_MAC_C2H_CLASS_INFO as u8;
/// enum rtw89_mac_c2h_info_func (implicit in Linux mac.h: REC_ACK 0,
/// DONE_ACK 1, C2H_LOG 2, BCN_CNT 3).
pub const FUNC_REC_ACK: u8 = 0;
pub const FUNC_DONE_ACK: u8 = 1;
pub const FUNC_C2H_LOG: u8 = 2;

const fn get(word: u32, mask: u32) -> u32 { (word & mask) >> mask.trailing_zeros() }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub category: u8,
    pub class: u8,
    pub func: u8,
    /// Total length the firmware states, header included.
    pub len: u16,
}

impl Header {
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < HEADER_BYTES { return None; }
        let w0 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let w1 = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        Some(Self {
            category: get(w0, h::RTW89_C2H_HDR_W0_CATEGORY) as u8,
            class: get(w0, h::RTW89_C2H_HDR_W0_CLASS) as u8,
            func: get(w0, h::RTW89_C2H_HDR_W0_FUNC) as u8,
            len: get(w1, h::RTW89_C2H_HDR_W1_LEN) as u16,
        })
    }

    pub fn encode(&self) -> [u8; HEADER_BYTES] {
        let w0 = self.category as u32 & 3 | (self.class as u32 & 0x3f) << 2 | (self.func as u32) << 8;
        let mut b = [0u8; HEADER_BYTES];
        b[..4].copy_from_slice(&w0.to_le_bytes());
        b[4..].copy_from_slice(&(self.len as u32 & h::RTW89_C2H_HDR_W1_LEN).to_le_bytes());
        b
    }
}

/// The host command an ack names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Acked {
    pub cat: u8,
    pub class: u8,
    pub func: u8,
    pub seq: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event<'a> {
    /// The firmware took the command off the ring (struct rtw89_c2h_rev_ack).
    RecAck(Acked),
    /// The firmware ran the command; `ret` 0 is success
    /// (struct rtw89_c2h_done_ack).
    DoneAck { cmd: Acked, ret: u8 },
    /// Firmware log bytes (plain text, or a formatted record starting with
    /// the signature 0xa5a5, which needs the firmware's format file).
    Log(&'a [u8]),
    /// Any other event: its header and the bytes after it.
    Other(Header, &'a [u8]),
    /// Too short for the header, or for the ack it claims to be.
    Malformed,
}

/// Decodes one C2H packet (the bytes behind the RX descriptor).
pub fn parse(b: &[u8]) -> Event<'_> {
    let Some(hdr) = Header::decode(b) else { return Event::Malformed };
    let body = &b[HEADER_BYTES..];
    if hdr.category != CAT_MAC || hdr.class != CLASS_INFO { return Event::Other(hdr, body); }
    let w2 = || body.get(..4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
    match hdr.func {
        FUNC_REC_ACK => match w2() {
            Some(w) => Event::RecAck(Acked {
                cat: get(w, h::RTW89_C2H_REV_ACK_W2_CAT) as u8,
                class: get(w, h::RTW89_C2H_REV_ACK_W2_CLASS) as u8,
                func: get(w, h::RTW89_C2H_REV_ACK_W2_FUNC) as u8,
                seq: get(w, h::RTW89_C2H_REV_ACK_W2_H2C_SEQ) as u8,
            }),
            None => Event::Malformed,
        },
        FUNC_DONE_ACK => match w2() {
            Some(w) => Event::DoneAck {
                cmd: Acked {
                    cat: get(w, h::RTW89_C2H_DONE_ACK_W2_CAT) as u8,
                    class: get(w, h::RTW89_C2H_DONE_ACK_W2_CLASS) as u8,
                    func: get(w, h::RTW89_C2H_DONE_ACK_W2_FUNC) as u8,
                    seq: get(w, h::RTW89_C2H_DONE_ACK_W2_H2C_SEQ) as u8,
                },
                ret: get(w, h::RTW89_C2H_DONE_ACK_W2_H2C_RETURN) as u8,
            },
            None => Event::Malformed,
        },
        // rtw89_fw_log_dump: the stated length bounds the text.
        FUNC_C2H_LOG => {
            let n = (hdr.len as usize).saturating_sub(HEADER_BYTES).min(body.len());
            Event::Log(&body[..n])
        }
        _ => Event::Other(hdr, body),
    }
}

/// A receive ack (struct rtw89_c2h_rev_ack), as the firmware sends it.
pub fn rec_ack_packet(cmd: Acked) -> [u8; HEADER_BYTES + 4] {
    let w2 = cmd.cat as u32 & 3 | (cmd.class as u32 & 0x3f) << 2 | (cmd.func as u32) << 8 | (cmd.seq as u32) << 16;
    ack_packet(FUNC_REC_ACK, w2)
}

/// A done ack (struct rtw89_c2h_done_ack), as the firmware sends it.
pub fn done_ack_packet(cmd: Acked, ret: u8) -> [u8; HEADER_BYTES + 4] {
    let w2 = cmd.cat as u32 & 3 | (cmd.class as u32 & 0x3f) << 2 | (cmd.func as u32) << 8 | (ret as u32) << 16
        | (cmd.seq as u32) << 24;
    ack_packet(FUNC_DONE_ACK, w2)
}

fn ack_packet(func: u8, w2: u32) -> [u8; HEADER_BYTES + 4] {
    let mut b = [0u8; HEADER_BYTES + 4];
    b[..HEADER_BYTES].copy_from_slice(&Header { category: CAT_MAC, class: CLASS_INFO, func, len: (HEADER_BYTES + 4) as u16 }.encode());
    b[HEADER_BYTES..].copy_from_slice(&w2.to_le_bytes());
    b
}

/// Host commands whose acks can be outstanding at once before the oldest
/// is given up (the start sends about 500 RF pages in a row, of which every
/// fourth asks for a receive ack).
pub const PENDING: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pending {
    cmd: Acked,
    rec: bool,
    done: bool,
}

/// A host command the firmware answered with a non-zero return code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rejected {
    pub cmd: Acked,
    pub ret: u8,
}

/// Matches acks against the host commands that asked for them.
///
/// Linux keeps no such list: `rtw89_mac_c2h_rec_ack` / `_done_ack` log every
/// ack and act on a handful (scan offload, IPS, TRX protect waits), and no
/// ack is fatal. So nothing here fails anything either: it counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Acks {
    slots: [Option<Pending>; PENDING],
    /// The slot given up next when the table is full (they go in rotation).
    next: usize,
    /// Commands sent that asked for a receive / done ack.
    pub rec_wanted: u32,
    pub done_wanted: u32,
    /// Acks that matched a pending command.
    pub rec_acks: u32,
    pub done_acks: u32,
    /// Done acks with a non-zero return code, and the last of them.
    pub rejected: u32,
    pub last_rejected: Option<Rejected>,
    /// Acks naming no pending command.
    pub unmatched: u32,
    /// Pending commands pushed out by newer ones before their acks came.
    pub lost: u32,
}

impl Default for Acks {
    fn default() -> Self { Self::new() }
}

impl Acks {
    pub const fn new() -> Self {
        Self { slots: [None; PENDING], next: 0, rec_wanted: 0, done_wanted: 0, rec_acks: 0, done_acks: 0, rejected: 0,
            last_rejected: None, unmatched: 0, lost: 0 }
    }

    /// A host command went out with this header.
    pub fn sent(&mut self, hdr: &h2c::Header) {
        if !hdr.rec_ack && !hdr.done_ack { return; }
        if hdr.rec_ack { self.rec_wanted += 1; }
        if hdr.done_ack { self.done_wanted += 1; }
        let slot = match self.slots.iter().position(|s| s.is_none()) {
            Some(free) => free,
            None => { self.lost += 1; let i = self.next; self.next = (i + 1) % PENDING; i }
        };
        self.slots[slot] = Some(Pending {
            cmd: Acked { cat: hdr.cat, class: hdr.class, func: hdr.func, seq: hdr.seq },
            rec: hdr.rec_ack, done: hdr.done_ack,
        });
    }

    /// Commands still waiting for an ack.
    pub fn outstanding(&self) -> usize { self.slots.iter().filter(|s| s.is_some()).count() }

    /// Feeds one event; anything but an ack is ignored.
    pub fn on_event(&mut self, ev: &Event<'_>) {
        let (cmd, done, ret) = match *ev {
            Event::RecAck(cmd) => (cmd, false, 0),
            Event::DoneAck { cmd, ret } => (cmd, true, ret),
            _ => return,
        };
        let found = self.slots.iter_mut().find(|s| matches!(s, Some(p) if p.cmd == cmd && if done { p.done } else { p.rec }));
        let Some(slot) = found else { self.unmatched += 1; return; };
        let p = slot.as_mut().unwrap();
        if done { p.done = false; self.done_acks += 1; } else { p.rec = false; self.rec_acks += 1; }
        if !p.rec && !p.done { *slot = None; }
        if done && ret != 0 {
            self.rejected += 1;
            self.last_rejected = Some(Rejected { cmd, ret });
        }
    }
}
