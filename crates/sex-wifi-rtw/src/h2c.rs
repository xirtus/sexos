// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Host-to-chip ("H2C") command framing, and the firmware download cut into
//! the packets the firmware-command ring carries.
//!
//! A command is an 8-byte header and its payload. Header word 0: category
//! (1:0), class (7:2), function (15:8), delivery type (19:16, 0 for a
//! command), sequence (31:24). Word 1: total length including the header
//! (13:0), "ack on receive" (bit 14) and "ack when done" (bit 15). (Linux
//! fw.h, H2C_HDR_*; `rtw89_h2c_pkt_set_hdr`.)
//!
//! The commands of the start sequence that carry fixed payloads are built
//! here too: the offload configuration, the firmware log switch and the
//! dynamic BA CAM entries.

use crate::fw::{Image, Section};

pub const HEADER_BYTES: usize = 8;
pub const CAT_MAC: u8 = 1;
pub const CLASS_MAC_FWDL: u8 = 3;
pub const FUNC_FWHDR_DL: u8 = 0;
/// H2C_CL_FW_INFO / H2C_FUNC_LOG_CFG.
pub const CLASS_FW_INFO: u8 = 0x0;
pub const FUNC_LOG_CFG: u8 = 0x0;
/// H2C_CL_MAC_FW_OFLD / H2C_FUNC_OFLD_CFG.
pub const CLASS_MAC_FW_OFLD: u8 = 0x9;
pub const FUNC_OFLD_CFG: u8 = 0x14;
/// H2C_CL_BA_CAM / H2C_FUNC_MAC_BA_CAM.
pub const CLASS_BA_CAM: u8 = 0xc;
pub const FUNC_MAC_BA_CAM: u8 = 0x0;

/// H2C_HDR_REC_ACK / H2C_HDR_DONE_ACK, in header word 1.
pub const REC_ACK: u32 = 1 << 14;
pub const DONE_ACK: u32 = 1 << 15;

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
            | (self.seq as u32) << 24;
        let w1 = ((payload_len + HEADER_BYTES) as u32 & 0x3fff)
            | if self.rec_ack { REC_ACK } else { 0 } | if self.done_ack { DONE_ACK } else { 0 };
        let mut b = [0u8; HEADER_BYTES];
        b[..4].copy_from_slice(&w0.to_le_bytes());
        b[4..].copy_from_slice(&w1.to_le_bytes());
        b
    }

    /// The header of an ordinary command the way `rtw89_h2c_pkt_set_hdr`
    /// fills it on an 802.11ax chip: the receive ack is also asked for on
    /// every fourth sequence number, whatever the command wants.
    pub const fn command(cat: u8, class: u8, func: u8, seq: u8, rec_ack: bool, done_ack: bool) -> Self {
        Self { cat, class, func, seq, rec_ack: rec_ack || seq % 4 == 0, done_ack }
    }

    pub fn decode(b: &[u8; HEADER_BYTES]) -> (Self, usize) {
        let w0 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let w1 = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        (Self { cat: (w0 & 3) as u8, class: ((w0 >> 2) & 0x3f) as u8, func: (w0 >> 8) as u8, seq: (w0 >> 24) as u8,
            rec_ack: w1 & REC_ACK != 0, done_ack: w1 & DONE_ACK != 0 },
         (w1 & 0x3fff) as usize)
    }
}

pub(crate) fn packet<const P: usize, const N: usize>(h: Header, payload: [u8; P]) -> [u8; N] {
    let mut out = [0u8; N];
    out[..HEADER_BYTES].copy_from_slice(&h.encode(P));
    out[HEADER_BYTES..].copy_from_slice(&payload);
    out
}

/// H2C_OFLD_CFG_LEN and the payload `rtw89_fw_h2c_set_ofld_cfg` sends.
pub const OFLD_CFG_LEN: usize = 8;
pub const OFLD_CFG: [u8; OFLD_CFG_LEN] = [0x09, 0x00, 0x00, 0x00, 0x5e, 0x00, 0x00, 0x00];

/// The offload configuration sent at the end of the MAC init (MAC / FW_OFLD
/// / OFLD_CFG, done ack).
pub fn ofld_cfg_packet(seq: u8) -> [u8; HEADER_BYTES + OFLD_CFG_LEN] {
    packet(Header::command(CAT_MAC, CLASS_MAC_FW_OFLD, FUNC_OFLD_CFG, seq, false, true), OFLD_CFG)
}

/// H2C_LOG_CFG_LEN; RTW89_FW_LOG_LEVEL_LOUD; the C2H path bit
/// (BIT(RTW89_FW_LOG_LEVEL_C2H)); the components Linux turns on (INIT, TASK,
/// PS, ERROR, MLO, SCAN).
pub const LOG_CFG_LEN: usize = 12;
pub const FW_LOG_LEVEL_LOUD: u32 = 4;
pub const FW_LOG_PATH_C2H: u32 = 1 << 1;
pub const FW_LOG_COMPONENTS: u32 = 1 << 1 | 1 << 2 | 1 << 11 | 1 << 12 | 1 << 26 | 1 << 28;

/// The firmware log switch (MAC / FW_INFO / LOG_CFG, no acks): level in
/// word 0 bits 7:0, path in 15:8, the component bitmap in word 1 (none when
/// the log is off), word 2 (extended components) zero.
pub fn fw_log_packet(enable: bool, seq: u8) -> [u8; HEADER_BYTES + LOG_CFG_LEN] {
    let mut p = [0u8; LOG_CFG_LEN];
    p[..4].copy_from_slice(&(FW_LOG_LEVEL_LOUD | FW_LOG_PATH_C2H << 8).to_le_bytes());
    p[4..8].copy_from_slice(&(if enable { FW_LOG_COMPONENTS } else { 0 }).to_le_bytes());
    packet(Header::command(CAT_MAC, CLASS_FW_INFO, FUNC_LOG_CFG, seq, false, false), p)
}

/// The 8852C's BA CAM (`bacam_ver = RTW89_BACAM_V0_EXT`): `bacam_num` static
/// entries, then `bacam_dynamic_num` dynamic ones the host announces at start.
pub const BACAM_NUM: u8 = 8;
pub const BACAM_DYNAMIC_NUM: u8 = 8;
pub const BA_CAM_LEN: usize = 8;

/// Dynamic BA CAM entry `n` (0..BACAM_DYNAMIC_NUM) of
/// `rtw89_fw_h2c_init_dynamic_ba_cam_v0_ext` (MAC / BA_CAM / MAC_BA_CAM, done
/// ack): word 0 = valid, word 1 = entry index `BACAM_NUM + n` in 31:28 and
/// uid `n` in 7:0 (band 0, STD_EN 0).
pub fn ba_cam_dynamic_packet(n: u8, seq: u8) -> [u8; HEADER_BYTES + BA_CAM_LEN] {
    let mut p = [0u8; BA_CAM_LEN];
    p[..4].copy_from_slice(&1u32.to_le_bytes());
    p[4..].copy_from_slice(&(((BACAM_NUM + n) as u32 & 0xf) << 28 | n as u32).to_le_bytes());
    packet(Header::command(CAT_MAC, CLASS_BA_CAM, FUNC_MAC_BA_CAM, seq, false, true), p)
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
