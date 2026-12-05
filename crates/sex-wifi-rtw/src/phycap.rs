// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The firmware's capability report: how many antennas and spatial streams
//! this card really has. Linux asks for it at probe, right after the efuse
//! (`rtw89_chip_efuse_info_setup` -> `rtw89_mac_setup_phycap`), and fills
//! `hal->tx_nss`, `rx_nss`, `antenna_tx`, `antenna_rx` from it; the RX path
//! setup of the dm init (`dm::Inputs::rx`) depends on those.
//!
//! The exchange does not use the rings. It is a "register message"
//! (`rtw89_fw_msg_reg`): four H2C data registers, a trigger byte the
//! firmware clears, four C2H data registers, a ready byte the host clears,
//! and two 4-bit counters in R_AX_UDM1 the host bumps for each direction.
//! On an 802.11ax chip only part 0 of the report exists.
//!
//! Run `Phycap` once the firmware is up (after `boot::Boot`, before
//! `start::Start`), then pass `Phycap::hal` on.

use crate::dm::{RxAntenna, RxConfig};
use crate::hostif_regs as h;
use crate::rfk::poll_tries;
use crate::seq::Progress;
use crate::Mmio;

/// enum rtw89_mac_h2c_type / rtw89_mac_c2h_type (numbered implicitly in
/// Linux fw.h: both are the fourth member).
pub const H2CREG_FUNC_GET_FEATURE: u32 = 3;
pub const C2HREG_FUNC_PHY_CAP: u8 = 3;
/// enum rtw89_rf_path_bit (core.h): RF_A = BIT(0), RF_B = BIT(1).
pub const RF_A: u8 = 1;
pub const RF_B: u8 = 2;
pub const RF_AB: u8 = 3;
/// rtw8852c_chip_info: tx_nss, rx_nss, rf_path_num.
pub const CHIP_TX_NSS: u8 = 2;
pub const CHIP_RX_NSS: u8 = 2;

pub const H2C_REGS: [u32; 4] = [h::R_AX_H2CREG_DATA0_V1, h::R_AX_H2CREG_DATA1_V1, h::R_AX_H2CREG_DATA2_V1, h::R_AX_H2CREG_DATA3_V1];
pub const C2H_REGS: [u32; 4] = [h::R_AX_C2HREG_DATA0_V1, h::R_AX_C2HREG_DATA1_V1, h::R_AX_C2HREG_DATA2_V1, h::R_AX_C2HREG_DATA3_V1];
/// `h2c_counter_reg` / `c2h_counter_reg` of the 8852C: the second byte of
/// R_AX_UDM1, low and high nibble.
pub const COUNTER_REG: u32 = h::R_AX_UDM1 + 1;
pub const H2C_COUNTER_MASK: u8 = (h::B_AX_UDM1_HALMAC_H2C_DEQ_CNT_MASK >> 8) as u8;
pub const C2H_COUNTER_MASK: u8 = (h::B_AX_UDM1_HALMAC_C2H_ENQ_CNT_MASK >> 8) as u8;
/// rtw89_fw_write_h2c_reg waits for the trigger byte to clear:
/// read_poll_timeout(.., 1000, 5000, ..).
pub const H2C_IDLE_POLL_US: u32 = 1000;
pub const H2C_IDLE_TIMEOUT_US: u32 = 5000;
/// rtw89_fw_read_c2h_reg: read_poll_timeout_atomic(.., 1, RTW89_C2H_TIMEOUT, ..).
pub const C2H_POLL_US: u32 = 1;

const fn get(word: u32, mask: u32) -> u32 { (word & mask) >> mask.trailing_zeros() }
const fn min(a: u8, b: u8) -> u8 { if a < b { a } else { b } }

/// The first H2C data word of "get feature, part 0": function in 6:0, the
/// message length in words in 11:8 (DIV_ROUND_UP(0 + RTW89_H2CREG_HDR_LEN,
/// 4) = 1), the part number in 23:16.
pub const fn get_feature_word(part: u8) -> u32 {
    let words = (h::RTW89_H2CREG_HDR_LEN + 3) / 4;
    (part as u32) << h::RTW89_H2CREG_GET_FEATURE_PART_NUM.trailing_zeros()
        | words << h::RTW89_H2CREG_HDR_LEN_MASK.trailing_zeros() | H2CREG_FUNC_GET_FEATURE
}

/// The four C2H data registers of the reply (struct rtw89_c2hreg_phycap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report(pub [u32; 4]);

impl Report {
    /// The message id (RTW89_C2HREG_HDR_FUNC_MASK).
    pub const fn id(&self) -> u8 { get(self.0[0], h::RTW89_C2HREG_HDR_FUNC_MASK) as u8 }
    pub const fn rx_nss(&self) -> u8 { get(self.0[0], h::RTW89_C2HREG_PHYCAP_W0_RX_NSS) as u8 }
    pub const fn tx_nss(&self) -> u8 { get(self.0[1], h::RTW89_C2HREG_PHYCAP_W1_TX_NSS) as u8 }
    /// 1 = 802.11n, 2 = ac, 3 = ax, 4 = be.
    pub const fn protocol(&self) -> u8 { get(self.0[1], h::RTW89_C2HREG_PHYCAP_W1_PROT) as u8 }
    pub const fn tx_ant(&self) -> u8 { get(self.0[3], h::RTW89_C2HREG_PHYCAP_W3_ANT_TX_NUM) as u8 }
    pub const fn rx_ant(&self) -> u8 { get(self.0[3], h::RTW89_C2HREG_PHYCAP_W3_ANT_RX_NUM) as u8 }
}

/// What `rtw89_mac_setup_phycap_part0` leaves in `rtwdev->hal` on the
/// 8852C (two RF paths, so its single-path branch is not taken).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hal {
    pub tx_nss: u8,
    pub rx_nss: u8,
    /// 0 = no limit (both paths), else an RF path bitmap (`RF_B`).
    pub antenna_tx: u8,
    pub antenna_rx: u8,
    pub tx_path_diversity: bool,
    pub no_eht: bool,
}

impl Hal {
    /// `one_ant`: Linux's RTW89_QUIRK_1ANT (set per machine from a DMI
    /// table; no entry for the TUF A14, so pass false).
    pub const fn from_report(r: &Report, one_ant: bool) -> Self {
        let (tx_nss, rx_nss) = (r.tx_nss(), r.rx_nss());
        let (tx_ant, rx_ant) = if one_ant { (1, 1) } else { (r.tx_ant(), r.rx_ant()) };
        let mut hal = Self {
            tx_nss: if tx_nss != 0 { min(tx_nss, CHIP_TX_NSS) } else { CHIP_TX_NSS },
            rx_nss: if rx_nss != 0 { min(rx_nss, CHIP_RX_NSS) } else { CHIP_RX_NSS },
            antenna_tx: if tx_ant == 1 { RF_B } else { 0 },
            antenna_rx: if rx_ant == 1 { RF_B } else { 0 },
            tx_path_diversity: false,
            no_eht: r.protocol() < h::RTW89_C2HREG_PHYCAP_W1_PROT_11BE as u8,
        };
        if tx_nss == 1 && tx_ant == 2 && rx_ant == 2 {
            hal.antenna_tx = RF_B;
            hal.tx_path_diversity = true;
        }
        hal
    }

    /// What rtw8852c_bb_cfg_txrx_path reads: `antenna_rx` RF_A or RF_B is
    /// that path alone, anything else both paths.
    pub const fn rx_config(&self) -> RxConfig {
        let antenna = match self.antenna_rx {
            RF_A => RxAntenna::A,
            RF_B => RxAntenna::B,
            _ => RxAntenna::Both,
        };
        RxConfig { antenna, nss: self.rx_nss }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The firmware never cleared the H2C trigger byte ("FW does not
    /// process h2c registers"); the byte read.
    H2cBusy(u8),
    /// No reply within Linux's poll ("c2h reg timeout").
    C2hTimeout,
    /// A reply, but not the capability report: its id.
    WrongReply(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    WaitH2cIdle,
    WaitC2h,
    Done,
}

/// Asks the firmware for capability report part 0 and reads it.
pub struct Phycap {
    pub stage: Stage,
    deadline: Option<u64>,
    tries_left: u32,
    /// `fw_info->h2c_counter` / `c2h_counter` (0 after a firmware download).
    pub h2c_counter: u8,
    pub c2h_counter: u8,
    /// Reads of the C2H ready byte.
    pub polls: u32,
    report: Option<Report>,
    one_ant: bool,
}

impl Phycap {
    /// For the first register message after a firmware download.
    pub fn new(one_ant: bool) -> Self {
        Self { stage: Stage::WaitH2cIdle, deadline: None, tries_left: poll_tries(C2H_POLL_US, h::RTW89_C2H_TIMEOUT),
            h2c_counter: 0, c2h_counter: 0, polls: 0, report: None, one_ant }
    }

    pub fn report(&self) -> Option<&Report> { self.report.as_ref() }
    /// The `hal` settings, once the report is read.
    pub fn hal(&self) -> Option<Hal> { self.report.as_ref().map(|r| Hal::from_report(r, self.one_ant)) }

    /// rtw89_write8_mask on the counter byte.
    fn write_counter(m: &mut impl Mmio, mask: u8, value: u8) {
        let v = m.read8(COUNTER_REG);
        m.write8(COUNTER_REG, (v & !mask) | ((value << mask.trailing_zeros()) & mask));
    }

    /// Runs until the next wait. `Ok(Progress::Done)` once the report is read.
    pub fn advance(&mut self, m: &mut impl Mmio, now_us: u64) -> Result<Progress, Error> {
        loop {
            match self.stage {
                // rtw89_fw_write_h2c_reg.
                Stage::WaitH2cIdle => {
                    let deadline = *self.deadline.get_or_insert(now_us + H2C_IDLE_TIMEOUT_US as u64);
                    // Like poll_timeout_us: the read made after the time is
                    // up is the last one.
                    let expired = now_us > deadline;
                    let busy = m.read8(h::R_AX_H2CREG_CTRL_V1);
                    if busy != 0 {
                        if expired { return Err(Error::H2cBusy(busy)); }
                        return Ok(Progress::More { wait_us: H2C_IDLE_POLL_US });
                    }
                    let words = [get_feature_word(0), 0, 0, 0];
                    for (reg, w) in H2C_REGS.iter().zip(words) { m.write32(*reg, w); }
                    self.h2c_counter = self.h2c_counter.wrapping_add(1);
                    Self::write_counter(m, H2C_COUNTER_MASK, self.h2c_counter);
                    m.write8(h::R_AX_H2CREG_CTRL_V1, h::B_AX_H2CREG_TRIGGER as u8);
                    self.stage = Stage::WaitC2h;
                }
                // rtw89_fw_read_c2h_reg.
                Stage::WaitC2h => {
                    self.polls += 1;
                    self.tries_left = self.tries_left.saturating_sub(1);
                    if m.read8(h::R_AX_C2HREG_CTRL_V1) == 0 {
                        if self.tries_left == 0 { return Err(Error::C2hTimeout); }
                        return Ok(Progress::More { wait_us: C2H_POLL_US });
                    }
                    let mut w = [0u32; 4];
                    for (reg, w) in C2H_REGS.iter().zip(w.iter_mut()) { *w = m.read32(*reg); }
                    m.write8(h::R_AX_C2HREG_CTRL_V1, 0);
                    self.c2h_counter = self.c2h_counter.wrapping_add(1);
                    Self::write_counter(m, C2H_COUNTER_MASK, self.c2h_counter);
                    let r = Report(w);
                    if r.id() != C2HREG_FUNC_PHY_CAP { return Err(Error::WrongReply(r.id())); }
                    self.report = Some(r);
                    self.stage = Stage::Done;
                }
                Stage::Done => return Ok(Progress::Done),
            }
        }
    }
}
