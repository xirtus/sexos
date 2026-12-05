// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Reads and masked writes of one RF register, the way the 8852C does them
//! (Linux rtw89 `rtw89_phy_read_rf_v1` / `rtw89_phy_write_rf_v1`).
//!
//! An RF address with bit 16 set goes through the path's direct window in
//! the BB register space (a plain masked read or write, 1 us settle after a
//! write). Any other address goes through the serial interface (SWSI):
//!
//! - both wait for SWSI idle (write-busy and read-busy clear), polling
//!   every 1 us for up to 30 us;
//! - a write of less than the full 20 bits first puts the mask into the
//!   bit-mask register and sets "bit mask enable" (bit 31) in the data
//!   word, with the value shifted to the mask's lowest bit; the data word
//!   is value 19:0, address 27:20, path 30:28;
//! - a read writes path (10:8) and address (7:0) into the read-address
//!   register, waits 2 us, polls "read data done" (bit 26 of the status
//!   word) every 1 us for up to 30 us, then takes the masked bits of the
//!   status word's low 20 bits.
//!
//! When SWSI stays busy Linux logs it, drops a write and returns
//! 0xffffffff for a read. `RfIo` reports that as `None` and counts it.

use crate::dm_regs as d;
use crate::phy::{RfPath, CR_BASE, RFREG_MASK, RF_BASE};
use crate::Mmio;

/// Poll interval and limit of the SWSI waits, and the settle times.
pub const SWSI_POLL_US: u32 = 1;
pub const SWSI_TIMEOUT_US: u32 = 30;
pub const SWSI_READ_SETTLE_US: u32 = 2;
pub const DIRECT_WRITE_SETTLE_US: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RfOp {
    /// `data` is the field's value (not shifted), `mask` the field.
    Write { path: RfPath, addr: u32, mask: u32, data: u32 },
    Read { path: RfPath, addr: u32, mask: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RfPoll {
    /// Call again with the same operation after `wait_us` microseconds.
    More { wait_us: u32 },
    /// Finished. A read gives its field's value; a write gives 0. `None`:
    /// SWSI stayed busy (the write was dropped; Linux's read returns
    /// `INV_RF_DATA`).
    Done(Option<u32>),
}

const fn shift_of(mask: u32) -> u32 { if mask == 0 { 0 } else { mask.trailing_zeros() } }

/// The direct-window register (BAR offset) of an RF address.
pub const fn direct_reg(path: RfPath, addr: u32) -> u32 { CR_BASE + RF_BASE[path as usize] + ((addr & 0xff) << 2) }

/// The SWSI data word of a write, and the bit-mask register value when the
/// write is masked (`None` for a full 20-bit write).
pub const fn swsi_write_words(path: RfPath, addr: u32, mask: u32, data: u32) -> (u32, Option<u32>) {
    let mask = mask & RFREG_MASK;
    let mut data = data & RFREG_MASK;
    let masked = mask != RFREG_MASK;
    if masked { data = (data << shift_of(mask)) & RFREG_MASK; }
    let word = (masked as u32) << 31 | (path as u32 & 0x7) << 28 | (addr & 0xff) << 20 | data;
    (word, if masked { Some(mask) } else { None })
}

/// The read-address field (bits 10:0) of a read.
pub const fn swsi_read_addr(path: RfPath, addr: u32) -> u32 { (path as u32 & 0x7) << 8 | (addr & 0xff) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Start,
    /// The direct write is done; its settle time is being waited.
    DirectSettle,
    /// Waiting for SWSI idle until this time.
    Idle(u64),
    /// The read address is written; the settle time is being waited.
    ReadSettle,
    /// Waiting for "read data done" until this time.
    ReadDone(u64),
}

/// Runs one RF operation, one bounded step per call.
#[derive(Clone, Copy, Debug)]
pub struct RfIo {
    phase: Phase,
    /// Operations given up because SWSI stayed busy.
    pub busy_timeouts: u32,
    pub reads: u32,
    pub writes: u32,
}

impl Default for RfIo {
    fn default() -> Self { Self::new() }
}

impl RfIo {
    pub const fn new() -> Self { Self { phase: Phase::Start, busy_timeouts: 0, reads: 0, writes: 0 } }

    /// Between operations (the next `run` starts a new one).
    pub fn idle(&self) -> bool { self.phase == Phase::Start }

    fn fail(&mut self) -> RfPoll {
        self.phase = Phase::Start;
        self.busy_timeouts += 1;
        RfPoll::Done(None)
    }

    pub fn run(&mut self, m: &mut impl Mmio, op: RfOp, now_us: u64) -> RfPoll {
        let (path, addr, mask) = match op {
            RfOp::Write { path, addr, mask, .. } | RfOp::Read { path, addr, mask } => (path, addr, mask & RFREG_MASK),
        };
        loop {
            match self.phase {
                Phase::Start if addr & d::RTW89_RF_ADDR_ADSEL_MASK != 0 => {
                    let reg = direct_reg(path, addr);
                    let v = m.read32(reg);
                    match op {
                        RfOp::Read { .. } => {
                            self.reads += 1;
                            return RfPoll::Done(Some((v & mask) >> shift_of(mask)));
                        }
                        RfOp::Write { data, .. } => {
                            m.write32(reg, (v & !mask) | ((data << shift_of(mask)) & mask));
                            self.writes += 1;
                            self.phase = Phase::DirectSettle;
                            return RfPoll::More { wait_us: DIRECT_WRITE_SETTLE_US };
                        }
                    }
                }
                Phase::DirectSettle => { self.phase = Phase::Start; return RfPoll::Done(Some(0)); }
                Phase::Start => self.phase = Phase::Idle(now_us + SWSI_TIMEOUT_US as u64),
                Phase::Idle(until) => {
                    if m.read32(CR_BASE + d::R_SWSI_V1) & (d::B_SWSI_W_BUSY_V1 | d::B_SWSI_R_BUSY_V1) != 0 {
                        if now_us >= until { return self.fail(); }
                        return RfPoll::More { wait_us: SWSI_POLL_US };
                    }
                    match op {
                        RfOp::Write { data, .. } => {
                            let (word, bit_mask) = swsi_write_words(path, addr, mask, data);
                            if let Some(bm) = bit_mask {
                                let v = m.read32(CR_BASE + d::R_SWSI_BIT_MASK_V1);
                                m.write32(CR_BASE + d::R_SWSI_BIT_MASK_V1, (v & !d::B_SWSI_BIT_MASK_V1) | bm);
                            }
                            // A full-word masked write: Linux reads the register first.
                            let _ = m.read32(CR_BASE + d::R_SWSI_DATA_V1);
                            m.write32(CR_BASE + d::R_SWSI_DATA_V1, word);
                            self.writes += 1;
                            self.phase = Phase::Start;
                            return RfPoll::Done(Some(0));
                        }
                        RfOp::Read { .. } => {
                            let v = m.read32(CR_BASE + d::R_SWSI_READ_ADDR_V1);
                            m.write32(CR_BASE + d::R_SWSI_READ_ADDR_V1, (v & !d::B_SWSI_READ_ADDR_V1) | swsi_read_addr(path, addr));
                            self.phase = Phase::ReadSettle;
                            return RfPoll::More { wait_us: SWSI_READ_SETTLE_US };
                        }
                    }
                }
                Phase::ReadSettle => self.phase = Phase::ReadDone(now_us + SWSI_TIMEOUT_US as u64),
                Phase::ReadDone(until) => {
                    if m.read32(CR_BASE + d::R_SWSI_V1) & d::B_SWSI_R_DATA_DONE_V1 == 0 {
                        if now_us >= until { return self.fail(); }
                        return RfPoll::More { wait_us: SWSI_POLL_US };
                    }
                    let v = m.read32(CR_BASE + d::R_SWSI_V1);
                    self.reads += 1;
                    self.phase = Phase::Start;
                    return RfPoll::Done(Some((v & mask) >> shift_of(mask)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_layout() {
        // Full write: no bit mask, value as given.
        assert_eq!(swsi_write_words(RfPath::B, 0xef, 0xfffff, 0x80000), (1 << 28 | 0xef << 20 | 0x80000, None));
        // Masked: enable bit, value shifted to the field (RR_TM trigger, bit 19).
        assert_eq!(swsi_write_words(RfPath::A, d::RR_TM, d::RR_TM_TRI, 1), (1 << 31 | 0x42 << 20 | 1 << 19, Some(1 << 19)));
        // A value wider than its field is cut at 20 bits, not at the field (as Linux).
        assert_eq!(swsi_write_words(RfPath::A, 0x43, 0xf0000, 0x1f).0 & 0xfffff, 0xf0000);
        assert_eq!(swsi_read_addr(RfPath::B, 0x42), 0x142);
        assert_eq!(direct_reg(RfPath::B, 0x1_0005), 0x1_f014);
    }
}
