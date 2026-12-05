// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Messages between the host and the chip's MCU (first the boot ROM, then the
//! WM firmware). A command is a 64-byte descriptor (32-byte hardware TXD + the
//! MCU header: length, port/queue, command id, packet type, sequence) followed
//! by its payload, sent on the WM ring; firmware download data ("scatter") is
//! sent raw, without any header, on the FWDL ring. Replies come back as events
//! on the MCU RX ring: an RXD, the event header, then the payload; the reply
//! to a command carries the command's sequence number.
//!
//! Field layouts are Linux mt76's (`struct mt76_connac2_mcu_txd` and
//! `_mcu_rxd`, mt76_connac2_mcu_fill_message, mt7925_mcu_fill_message and
//! mt7925's `struct mt7925_mcu_rxd`, which has two more RXD words).

use crate::devices::Family;

/// Bytes of a command header (struct mt76_connac2_mcu_txd).
pub const TXD_BYTES: usize = 64;
/// The hardware part of the TXD (MT_TXD_SIZE).
pub const HW_TXD_BYTES: usize = 32; // linux: MT_TXD_SIZE mt76_connac2_mac.h

// Command ids (enum in mt76_connac_mcu.h).
pub const CMD_TARGET_ADDRESS_LEN_REQ: u8 = 0x01; // linux: MCU_CMD_TARGET_ADDRESS_LEN_REQ mt76_connac_mcu.h
pub const CMD_FW_START_REQ: u8 = 0x02; // linux: MCU_CMD_FW_START_REQ mt76_connac_mcu.h
pub const CMD_NIC_POWER_CTRL: u8 = 0x04; // linux: MCU_CMD_NIC_POWER_CTRL mt76_connac_mcu.h
pub const CMD_PATCH_START_REQ: u8 = 0x05; // linux: MCU_CMD_PATCH_START_REQ mt76_connac_mcu.h
pub const CMD_PATCH_FINISH_REQ: u8 = 0x07; // linux: MCU_CMD_PATCH_FINISH_REQ mt76_connac_mcu.h
pub const CMD_PATCH_SEM_CONTROL: u8 = 0x10; // linux: MCU_CMD_PATCH_SEM_CONTROL mt76_connac_mcu.h
pub const CMD_FW_SCATTER: u8 = 0xee; // linux: MCU_CMD_FW_SCATTER mt76_connac_mcu.h

pub const PATCH_SEM_RELEASE: u32 = 0;
pub const PATCH_SEM_GET: u32 = 1;
/// Patch semaphore replies (enum in mt76_connac_mcu.h).
pub const PATCH_NOT_DL_SEM_FAIL: u8 = 0;
pub const PATCH_IS_DL: u8 = 1;
pub const PATCH_NOT_DL_SEM_SUCCESS: u8 = 2;
pub const PATCH_REL_SEM_SUCCESS: u8 = 3;

// TXD fields (mt76_connac2_mac.h / mt76_connac3_mac.h).
pub const TXD0_TX_BYTES: u32 = 0xffff; // linux: MT_TXD0_TX_BYTES mt76_connac2_mac.h
pub const TXD0_PKT_FMT_SHIFT: u32 = 23;
pub const TXD0_Q_IDX_SHIFT: u32 = 25;
pub const TX_TYPE_CMD: u32 = 2; // linux: MT_TX_TYPE_CMD mt76_connac2_mac.h
pub const TX_MCU_PORT_RX_Q0: u32 = 0x20; // linux: MT_TX_MCU_PORT_RX_Q0 mt76_connac2_mac.h
pub const TX_PORT_IDX_MCU: u32 = 1; // linux: MT_TX_PORT_IDX_MCU mt76_connac2_mac.h
pub const TXD1_LONG_FORMAT: u32 = 1 << 31; // linux: MT_TXD1_LONG_FORMAT mt76_connac2_mac.h
/// TXD1 header format field: bits 17:16 on connac2, 15:14 on connac3.
pub const TXD1_HDR_FORMAT_SHIFT_CONNAC2: u32 = 16;
pub const TXD1_HDR_FORMAT_SHIFT_CONNAC3: u32 = 14;
pub const HDR_FORMAT_CMD: u32 = 1; // linux: MT_HDR_FORMAT_CMD mt76_connac2_mac.h
pub const MCU_PKT_ID: u8 = 0xa0; // linux: MCU_PKT_ID mt76_connac_mcu.h
pub const MCU_Q_NA: u8 = 3; // linux: MCU_Q_NA mt76_connac_mcu.h
pub const MCU_S2D_H2N: u8 = 0; // linux: MCU_S2D_H2N mt76_connac_mcu.h

// RXD fields.
pub const RXD0_LENGTH: u32 = 0xffff; // linux: MT_RXD0_LENGTH mt76_connac2_mac.h
pub const RXD0_PKT_TYPE_SHIFT: u32 = 27;
pub const PKT_TYPE_RX_EVENT: u32 = 7; // linux: PKT_TYPE_RX_EVENT mt76_connac.h
pub const PKT_TYPE_TXRX_NOTIFY: u32 = 6; // linux: PKT_TYPE_TXRX_NOTIFY mt76_connac.h

/// MCU queue id field of the header (MCU_PQ_ID).
pub const fn pq_id(port: u32, queue: u32) -> u16 { ((port << 15) | (queue << 10)) as u16 }

/// Sequence numbers 1..=15 (0 marks an unsolicited event).
#[derive(Clone, Copy, Debug, Default)]
pub struct Seq(u8);

impl Seq {
    /// The next number: every message takes one, scatter data included
    /// (mt76_connac2_mcu_fill_message increments before it looks at the command).
    pub fn next(&mut self) -> u8 {
        self.0 = self.0.wrapping_add(1);
        if self.0 & 0xf == 0 { self.0 = self.0.wrapping_add(1); }
        self.0 & 0xf
    }
}

/// Writes a command header for a `payload_len`-byte payload into `out[..64]`.
pub fn header(family: Family, cid: u8, seq: u8, payload_len: usize, out: &mut [u8]) {
    let total = TXD_BYTES + payload_len;
    out[..TXD_BYTES].fill(0);
    let w0 = (total as u32 & TXD0_TX_BYTES) | TX_TYPE_CMD << TXD0_PKT_FMT_SHIFT | TX_MCU_PORT_RX_Q0 << TXD0_Q_IDX_SHIFT;
    let w1 = match family {
        Family::Mt7921 => TXD1_LONG_FORMAT | HDR_FORMAT_CMD << TXD1_HDR_FORMAT_SHIFT_CONNAC2,
        Family::Mt7925 => HDR_FORMAT_CMD << TXD1_HDR_FORMAT_SHIFT_CONNAC3,
    };
    out[0..4].copy_from_slice(&w0.to_le_bytes());
    out[4..8].copy_from_slice(&w1.to_le_bytes());
    out[32..34].copy_from_slice(&((total - HW_TXD_BYTES) as u16).to_le_bytes());
    out[34..36].copy_from_slice(&pq_id(TX_PORT_IDX_MCU, TX_MCU_PORT_RX_Q0).to_le_bytes());
    out[36] = cid;
    out[37] = MCU_PKT_ID;
    // Plain (non-extended) commands: no set/query.
    out[38] = MCU_Q_NA;
    out[39] = seq;
    out[42] = MCU_S2D_H2N;
}

/// A command with a payload of up to 12 bytes (every boot command fits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    pub cid: u8,
    pub payload: [u8; 12],
    pub len: usize,
    /// The host waits for the reply with this command's sequence.
    pub wait: bool,
}

impl Command {
    fn new(cid: u8, words: &[u32], wait: bool) -> Self {
        let mut payload = [0u8; 12];
        for (i, w) in words.iter().enumerate() { payload[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes()); }
        Self { cid, payload, len: words.len() * 4, wait }
    }

    /// PATCH_SEM_CONTROL get/release (mt76_connac_mcu_patch_sem_ctrl).
    pub fn patch_sem(get: bool) -> Self { Self::new(CMD_PATCH_SEM_CONTROL, &[if get { PATCH_SEM_GET } else { PATCH_SEM_RELEASE }], true) }

    /// Opens a download of `len` bytes to `addr` (mt76_connac_mcu_init_download):
    /// patch areas start with PATCH_START_REQ, everything else with TARGET_ADDRESS_LEN_REQ.
    pub fn init_download(family: Family, addr: u32, len: u32, mode: u32) -> Self {
        let patch_area = addr == crate::fw::MCU_PATCH_ADDRESS
            || addr == 0x90_0000
            || (family == Family::Mt7925 && addr == 0xe000_2800);
        let cid = if patch_area { CMD_PATCH_START_REQ } else { CMD_TARGET_ADDRESS_LEN_REQ };
        Self::new(cid, &[addr, len, mode], true)
    }

    /// PATCH_FINISH_REQ with check_crc = 0 (mt76_connac_mcu_start_patch).
    pub fn patch_finish() -> Self { Self::new(CMD_PATCH_FINISH_REQ, &[0], true) }

    /// FW_START_REQ (mt76_connac_mcu_start_firmware): option, then address.
    pub fn fw_start(addr: u32, option: u32) -> Self { Self::new(CMD_FW_START_REQ, &[option, addr], true) }

    /// NIC_POWER_CTRL power_mode 1, no reply awaited (mt76_connac_mcu_restart).
    pub fn restart() -> Self { Self::new(CMD_NIC_POWER_CTRL, &[1], false) }

    pub fn payload(&self) -> &[u8] { &self.payload[..self.len] }

    /// Writes header + payload into `out`; returns the length.
    pub fn encode(&self, family: Family, seq: u8, out: &mut [u8]) -> usize {
        header(family, self.cid, seq, self.len, out);
        out[TXD_BYTES..TXD_BYTES + self.len].copy_from_slice(self.payload());
        TXD_BYTES + self.len
    }
}

/// Bytes of an event header before its payload.
pub fn rxd_bytes(family: Family) -> usize {
    match family { Family::Mt7921 => 36, Family::Mt7925 => 44 }
}

/// A firmware event as read from the MCU RX ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event<'a> {
    pub pkt_type: u32,
    pub eid: u8,
    pub seq: u8,
    pub option: u8,
    pub ext_eid: u8,
    /// Bytes after the event header.
    pub payload: &'a [u8],
}

impl<'a> Event<'a> {
    pub fn parse(family: Family, b: &'a [u8]) -> Option<Self> {
        let h = rxd_bytes(family);
        if b.len() < h { return None; }
        let w0 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let len = ((w0 & RXD0_LENGTH) as usize).clamp(h, b.len());
        let at = h - 12; // len, pkt_type_id, eid, seq, option, rsv, ext_eid, rsv1[2], s2d
        Some(Self { pkt_type: w0 >> RXD0_PKT_TYPE_SHIFT, eid: b[at + 4], seq: b[at + 5], option: b[at + 6], ext_eid: b[at + 8], payload: &b[h..len] })
    }

    /// The one-byte status of a PATCH_SEM_CONTROL / PATCH_FINISH_REQ reply:
    /// Linux reads the byte four before the end of the header (the ext_eid slot).
    pub fn status_byte(&self) -> u8 { self.ext_eid }
}
