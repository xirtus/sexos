// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Host-to-chip ("H2C") command framing, and the firmware download cut into
//! the packets the firmware-command ring carries.
//!
//! A command is an 8-byte header and its payload. Header word 0: delivery
//! type (19:16), category (1:0), class (7:2), function (15:8), sequence
//! (31:24), plus "ack on receive" (bit 14) and "ack when done" (bit 15).
//! Word 1: total length including the header (13:0).

use crate::fw::{Image, Section};

pub const HEADER_BYTES: usize = 8;
pub const CAT_MAC: u8 = 1;
pub const CLASS_MAC_FWDL: u8 = 3;
pub const FUNC_FWHDR_DL: u8 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub cat: u8,
    pub class: u8,
    pub func: u8,
    pub seq: u8,
    pub rec_ack: bool,
    pub done_ack: bool,
}

impl Header {
    pub fn encode(&self, payload_len: usize) -> [u8; HEADER_BYTES] {
        let w0 = (self.cat as u32 & 0x3) | (self.class as u32 & 0x3f) << 2 | (self.func as u32) << 8
            | if self.rec_ack { 1 << 14 } else { 0 } | if self.done_ack { 1 << 15 } else { 0 }
            | (self.seq as u32) << 24;
        let w1 = (payload_len + HEADER_BYTES) as u32 & 0x3fff;
        let mut b = [0u8; HEADER_BYTES];
        b[..4].copy_from_slice(&w0.to_le_bytes());
        b[4..].copy_from_slice(&w1.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8; HEADER_BYTES]) -> (Self, usize) {
        let w0 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let w1 = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        (Self { cat: (w0 & 3) as u8, class: ((w0 >> 2) & 0x3f) as u8, func: (w0 >> 8) as u8, seq: (w0 >> 24) as u8,
            rec_ack: w0 & (1 << 14) != 0, done_ack: w0 & (1 << 15) != 0 },
         (w1 & 0x3fff) as usize)
    }
}

/// The first download packet: the image header (static part, with the packet
/// size in word 7) behind a FWDL/FWHDR_DL command header. Returns its length.
pub fn fwdl_header_packet(img: &Image<'_>, part_size: u32, seq: u8, out: &mut [u8]) -> Result<usize, crate::fw::Error> {
    let (head, body) = out.split_at_mut(HEADER_BYTES.min(out.len()));
    let n = img.download_header(part_size, body)?;
    let h = Header { cat: CAT_MAC, class: CLASS_MAC_FWDL, func: FUNC_FWHDR_DL, seq, rec_ack: false, done_ack: false };
    head.copy_from_slice(&h.encode(n));
    Ok(HEADER_BYTES + n)
}

/// The section packets that follow the header, in order: raw bytes of each
/// section sent (no command header) in `part_size` pieces. On a secure-boot
/// part the section's key replaces the end of its last piece.
#[derive(Clone)]
pub struct SectionPackets<'a> {
    sections: &'a [Section<'a>],
    part_size: usize,
    section: usize,
    at: usize,
}

impl<'a> SectionPackets<'a> {
    pub fn new(img: &'a Image<'a>, part_size: u32) -> Self {
        Self { sections: img.sections(), part_size: part_size as usize, section: 0, at: 0 }
    }

    /// Writes the next packet into `out`; None when every section is sent.
    pub fn next_into(&mut self, out: &mut [u8]) -> Option<usize> {
        loop {
            let s = self.sections.get(self.section)?;
            if s.ignore || self.at >= s.body.len() { self.section += 1; self.at = 0; continue; }
            let n = (s.body.len() - self.at).min(self.part_size);
            out[..n].copy_from_slice(&s.body[self.at..self.at + n]);
            self.at += n;
            if let Some(key) = s.key {
                // Only applied when the whole section fits one packet, as the
                // boot ROM checks the key at the end of that single packet.
                if s.body.len() <= self.part_size && key.len() <= n { out[n - key.len()..n].copy_from_slice(key); }
            }
            return Some(n);
        }
    }

    /// Packets left, counting from the current position.
    pub fn remaining(&self) -> usize {
        self.sections[self.section.min(self.sections.len())..].iter().enumerate()
            .filter(|(_, s)| !s.ignore)
            .map(|(i, s)| { let left = if i == 0 { s.body.len().saturating_sub(self.at) } else { s.body.len() }; left.div_ceil(self.part_size) })
            .sum()
    }
}
