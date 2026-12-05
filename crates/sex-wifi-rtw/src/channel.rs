// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Switching to a channel: what Linux rtw89 does for the RTL8852C (single
//! PHY, no DBCC) when mac80211 sets a channel (`rtw89_set_channel` ->
//! `__rtw89_set_channel`), and the channel calibrations it runs when a
//! station is added (`rtw89_chip_rfk_channel` = `rtw8852c_rfk_channel`).
//! `Stage` is that order:
//!
//! 1. `Enter`: `rtw8852c_set_channel_help(enter)`: TX scheduler stopped
//!    (`rtw89_mac_stop_sch_tx_v1`, the old enables kept), PPDU status
//!    reports off, DFS off, TSSI tracking held, ADC FIFO reset, 40 us, BB
//!    reset asserted (`rtw8852c_bb_reset_en(false)`).
//! 2. `Mac`: `rtw8852c_set_channel_mac`: RF mode (bandwidth), TX
//!    subcarriers, CCK / OFDM6 rate checks.
//! 3. `Bb`: `rtw8852c_set_channel_bb`: CCK SCO thresholds, the channel
//!    (`rtw8852c_ctrl_ch`: RX gain error and offsets of both paths, band
//!    select, center frequency, CCK filter, channel index), the bandwidth
//!    (`rtw8852c_ctrl_bw`), CCK on/off, spur elimination (CSI tone, notch
//!    or NBI), the BT-shared RX setting, the 5 MHz mask, the 160 MHz
//!    primary-80 setting, CDD EVM check, TX power reset pulses, MU-MIMO
//!    for 6 GHz, the TX path (`rtw8852c_ctrl_tx_path_tmac`), BB reset.
//! 4. `Rf`: `rtw8852c_set_channel_rf`: RF channel and band (RR_CFGCH and
//!    its shadow 0x10018) and bandwidth of both paths, RX baseband and TIA
//!    bandwidth.
//! 5. `Txpwr`: `rtw8852c_set_txpwr` (`txpwr`): by-rate powers, rate
//!    offsets, TX shape, the limit and RU-limit pages, the TX power
//!    reference and the SAR cap, for `Inputs::regulatory` and the TX power
//!    data (`txpwr::Rfe`: built-in tables or the firmware file's). The
//!    values are worked out when the `SetChannel` is made.
//! 6. `Exit`: `rtw8852c_set_channel_help(exit)`: PPDU status on, ADC and
//!    DFS on, TSSI tracking released with the efuse TSSI offsets for the
//!    channel (`_tssi_set_efuse_to_de`), BB reset released, TX scheduler
//!    restored. Then, on the first switch or a change of band,
//!    `rtw89_chip_rfk_band_changed` (`rtw8852c_tssi_scan`, stage
//!    `TssiScan`), which writes only while both paths are in TSSI mode
//!    (after a `calibrate` switch ran `rtw8852c_tssi`).
//! 7. With `calibrate`: `rtw8852c_rfk_channel`: the RFK channel table
//!    (`rtw8852c_mcc_get_ch_info`), RX DCK (`rfk::Rfk::rx_dck`), IQK
//!    (`iqk::Iqk`), TSSI (`rtw8852c_tssi`, `tssi`), DPK (`dpk::Dpk`), then
//!    the firmware is told the RFK channels (`rtw89_fw_h2c_rf_ntfy_mcc`).
//!
//! As in Linux nothing here is fatal on the chip side: a poll that never
//! sees its value is counted and named (`Report`), CMAC being off skips
//! the scheduler and PPDU writes (Linux returns early there too). Only a
//! stalled firmware-command ring is an error.

use crate::chan::{self, Band, Bw, Chan};
use crate::channel_regs as c;
use crate::efuse;
use crate::h2c::{self, Header, HEADER_BYTES};
use crate::dpk::{Dpk, DpkState, DpkStep};
use crate::iqk::{self, Iqk, IqkState};
use crate::link::{Link, LinkError, RING_POLL_US};
use crate::pcie::{Dma, TxError};
use crate::phy::{BbGain, RfPath, LNA_GAIN_NUM, TIA_GAIN_NUM};
use crate::prog::{Act, Prog, Run};
use crate::rfk::{self, Rfk, RfkStep};
use crate::tssi::{self, Tmeter, TssiState};
use crate::txpwr::{self, Regulatory};
use crate::Mmio;

// ---- Linux's literals (rtw8852c.c, rtw8852c_rfk.c) ----

/// rtw8852c_sco_barker_threshold / rtw8852c_sco_cck_threshold.
pub const SCO_BARKER_THRESHOLD: [u32; 14] = [
    0x1fe4f, 0x1ff5e, 0x2006c, 0x2017b, 0x2028a, 0x20399, 0x204a8, 0x205b6, 0x206c5, 0x207d4, 0x208e3, 0x209f2,
    0x20b00, 0x20d8a,
];
pub const SCO_CCK_THRESHOLD: [u32; 14] = [
    0x2bdac, 0x2bf21, 0x2c095, 0x2c209, 0x2c37e, 0x2c4f2, 0x2c666, 0x2c7db, 0x2c94f, 0x2cac3, 0x2cc38, 0x2cdac,
    0x2cf21, 0x2d29e,
];

/// rtw8852c_ctrl_ch: the CCK filter coefficients, channel 14 and the others.
pub const CCK_COEFF_CH14: [u32; 8] = [0x3b13ff, 0x1c42de, 0xfdb0ad, 0xf60f6e, 0xfd8f92, 0x2d011, 0x1c02c, 0xfff00a];
pub const CCK_COEFF: [u32; 8] = [0x3d23ff, 0x29b354, 0xfc1c8, 0xfdb053, 0xf86f9a, 0xfaef92, 0xfe5fcc, 0xffdff5];

/// bb_gain_lna / bb_gain_tia / bb_gain_bypass_lna / bb_gain_op1db_a of
/// rtw8852c.c: (2.4 GHz register per path, 5/6 GHz register per path, mask).
const BB_GAIN_LNA: [([u32; 2], [u32; 2], u32); LNA_GAIN_NUM] = [
    ([0x4678, 0x475C], [0x45DC, 0x4740], 0x00ff0000),
    ([0x4678, 0x475C], [0x45DC, 0x4740], 0xff000000),
    ([0x467C, 0x4760], [0x4660, 0x4744], 0x000000ff),
    ([0x467C, 0x4760], [0x4660, 0x4744], 0x0000ff00),
    ([0x467C, 0x4760], [0x4660, 0x4744], 0x00ff0000),
    ([0x467C, 0x4760], [0x4660, 0x4744], 0xff000000),
    ([0x4680, 0x4764], [0x4664, 0x4748], 0x000000ff),
];
const BB_GAIN_TIA: [([u32; 2], [u32; 2], u32); TIA_GAIN_NUM] = [
    ([0x4680, 0x4764], [0x4664, 0x4748], 0x00ff0000),
    ([0x4680, 0x4764], [0x4664, 0x4748], 0xff000000),
];
/// (2.4 GHz registers, 5/6 GHz registers, 2.4 GHz mask, 5/6 GHz mask).
const BB_GAIN_BYPASS_LNA: [([u32; 2], [u32; 2], u32, u32); LNA_GAIN_NUM] = [
    ([0x4BB8, 0x4C7C], [0x4BB4, 0x4C78], 0xff000000, 0xff),
    ([0x4BBC, 0x4C80], [0x4BB4, 0x4C78], 0xff, 0xff00),
    ([0x4BBC, 0x4C80], [0x4BB4, 0x4C78], 0xff00, 0xff0000),
    ([0x4BBC, 0x4C80], [0x4BB4, 0x4C78], 0xff0000, 0xff000000),
    ([0x4BBC, 0x4C80], [0x4BB8, 0x4C7C], 0xff000000, 0xff),
    ([0x4BC0, 0x4C84], [0x4BB8, 0x4C7C], 0xff, 0xff00),
    ([0x4BC0, 0x4C84], [0x4BB8, 0x4C7C], 0xff00, 0xff0000),
];
/// (LNA registers, TIA-LNA registers, mask).
const BB_GAIN_OP1DB_A: [([u32; 2], [u32; 2], u32); LNA_GAIN_NUM] = [
    ([0x4668, 0x474c], [0x4670, 0x4754], 0xff),
    ([0x4668, 0x474c], [0x4670, 0x4754], 0xff00),
    ([0x4668, 0x474c], [0x4670, 0x4754], 0xff0000),
    ([0x4668, 0x474c], [0x4670, 0x4754], 0xff000000),
    ([0x466c, 0x4750], [0x4674, 0x4758], 0xff),
    ([0x466c, 0x4750], [0x4674, 0x4758], 0xff00),
    ([0x466c, 0x4750], [0x4674, 0x4758], 0xff0000),
];
const OP1DB_TIA0_LNA6: [u32; 2] = [0x4674, 0x4758];
const OP1DB_TIA0_LNA6_MASK: u32 = 0xff000000;

/// rtw8852c_bw_setting: ADC and wideband ADC select per path.
const ADC_SEL: [u32; 2] = [0xC0EC, 0xC1EC];
const WBADC_SEL: [u32; 2] = [0xC0E4, 0xC1E4];

/// rtw8852c_nbi_reg_def: (register, notch 1 index, fraction, enable masks)
/// and the same for notch 2, per path.
const NBI: [(u32, u32); 2] = [(0x4C14, 0x4C20), (0x4CD8, 0x4CE4)];
const NBI_IDX: u32 = 0xFF;
const NBI_FRAC: u32 = 0xC00;
const NBI_EN: u32 = 0x1000;

/// CARRIER_SPACING_312_5, CARRIER_SPACING_78_125 (Hz), MAX_TONE_NUM.
pub const CARRIER_SPACING_312_5: i32 = 312_500;
pub const CARRIER_SPACING_78_125: i32 = 78_125;
pub const MAX_TONE_NUM: i32 = 2048;

/// rtw8852c_tssi_cont_en: tracking hold (bit 30) and enable hold (bit 31)
/// registers per path.
const TSSI_TRK: [u32; 2] = [0x5818, 0x7818];
const TSSI_EN: [u32; 2] = [0x5820, 0x7820];
/// _TSSI_DE_MASK and the TSSI DE registers per path (rtw8852c_rfk.c).
pub const TSSI_DE_MASK: u32 = 0x003f_f000;
const TSSI_DE_CCK_LONG: [u32; 2] = [0x5858, 0x7858];
const TSSI_DE_CCK_SHORT: [u32; 2] = [0x5860, 0x7860];
/// 20M, 40M, 80M, 80M+80M, 5M, 10M, in the order Linux writes them.
const TSSI_DE_MCS: [[u32; 2]; 6] =
    [[0x5838, 0x7838], [0x5840, 0x7840], [0x5848, 0x7848], [0x5850, 0x7850], [0x5828, 0x7828], [0x5830, 0x7830]];

/// rtw8852c_ctrl_tx_path_tmac: the RF path bitmaps (enum rtw89_rf_path_bit).
pub const RF_A: u8 = 1;
pub const RF_B: u8 = 2;
pub const RF_AB: u8 = 3;

/// _ch_setting / _bw_setting: the RF channel register and its shadow, and
/// the RF settle time after a channel write.
pub const RF_CH_SETTLE_US: u32 = 100;
/// set_channel_help: the wait before the BB reset.
pub const HELP_SETTLE_US: u32 = 40;

/// The chip cut Linux calls CHIP_CAV.
pub const CHIP_CAV: u8 = 0;

const fn put(mask: u32, value: u32) -> u32 { (value << mask.trailing_zeros()) & mask }

/// rtw8852c_spur_freq: the spur frequency (MHz) near a channel, or 0.
pub const fn spur_freq(ch: &Chan) -> u32 {
    let cen = ch.channel;
    match ch.band {
        Band::G2 => match ch.bw {
            Bw::B20 if cen >= 5 && cen <= 8 => 2440,
            Bw::B20 if cen == 13 => 2480,
            Bw::B40 if cen >= 3 && cen <= 10 => 2440,
            _ => 0,
        },
        Band::G5 => if matches!(cen, 151 | 153 | 155 | 163) { 5760 } else { 0 },
        Band::G6 => if matches!(cen, 195 | 197 | 199 | 207) { 6920 } else { 0 },
    }
}

/// s32_div_u32_round_down: (quotient, remainder), the remainder in
/// [0, divisor).
pub const fn div_round_down(dividend: i32, divisor: i32) -> (i32, i32) {
    let mut q = dividend / divisor;
    let mut r = dividend % divisor;
    if r < 0 { q -= 1; r += divisor; }
    (q, r)
}

/// s32_div_u32_round_closest.
pub const fn div_round_closest(dividend: i32, divisor: i32) -> i32 { div_round_down(dividend + divisor / 2, divisor).0 }

/// `(spur - fc) * 1000000` in Linux's u32 arithmetic, read as s32.
const fn freq_diff(spur: u32, fc: u32) -> i32 { spur.wrapping_sub(fc).wrapping_mul(1_000_000) as i32 }

/// rtw8852c_set_csi_tone_idx: the CSI tone index for a spur, `None`
/// without one.
pub const fn csi_tone_idx(ch: &Chan) -> Option<u32> {
    let spur = spur_freq(ch);
    if spur == 0 { return None; }
    let csi_idx = div_round_closest(freq_diff(spur, ch.freq), CARRIER_SPACING_78_125);
    Some(div_round_down(csi_idx, MAX_TONE_NUM).1 as u32)
}

/// rtw8852c_set_nbi_tone_idx's arithmetic: (tone index, fraction index,
/// use notch 2), `None` without a spur.
pub const fn nbi_tone(ch: &Chan) -> Option<(i32, i32, bool)> {
    let spur = spur_freq(ch);
    if spur == 0 { return None; }
    let mut fc = ch.freq;
    let mut notch2 = false;
    if matches!(ch.bw, Bw::B160) {
        fc = if spur > fc { fc + 40 } else { fc - 40 };
        notch2 = (fc > spur && ch.channel < ch.primary_channel) || (fc < spur && ch.channel > ch.primary_channel);
    }
    let (nbi_idx, frac) = div_round_down(freq_diff(spur, fc), CARRIER_SPACING_312_5);
    let tone = match ch.bw {
        Bw::B20 => div_round_down(nbi_idx + 32, 64).1,
        Bw::B40 => div_round_down(nbi_idx, 128).1,
        _ => div_round_down(nbi_idx, 256).1,
    };
    Some((tone, div_round_closest(frac, CARRIER_SPACING_78_125), notch2))
}

/// rtw8852c_ctrl_ch: DIV_ROUND_CLOSEST(1 << 18, fc).
pub const fn sco_inv(freq: u32) -> u32 { ((1 << 18) + freq / 2) / freq }

/// rtw8852c_ctrl_sco_cck: the threshold table entry, `None` where Linux
/// refuses the bandwidth (and writes nothing).
pub const fn sco_cck_element(ch: &Chan) -> Option<usize> {
    match ch.bw {
        Bw::B20 => Some(ch.channel as usize - 1),
        // Linux compares the primary channel with 1 here.
        Bw::B40 => Some(if ch.primary_channel == 1 { ch.channel as usize - 1 + 2 } else { ch.channel as usize - 1 - 2 }),
        _ => None,
    }
}

// ---- TSSI DE from the efuse (_tssi_set_efuse_to_de) ----

const TSSI_EXTRA: u32 = 1 << 31;

/// _tssi_get_cck_group.
pub const fn tssi_cck_group(ch: u8) -> usize {
    match ch { 3..=5 => 1, 6..=8 => 2, 9..=11 => 3, 12..=13 => 4, 14 => 5, _ => 0 }
}

/// _tssi_get_ofdm_group (2.4 and 5 GHz); bit 31: "between this group and
/// the next".
pub const fn tssi_ofdm_group(ch: u8) -> u32 {
    match ch {
        1..=2 => 0, 3..=5 => 1, 6..=8 => 2, 9..=11 => 3, 12..=14 => 4,
        36..=40 => 5, 41..=43 => TSSI_EXTRA | 5, 44..=48 => 6, 49..=51 => TSSI_EXTRA | 6,
        52..=56 => 7, 57..=59 => TSSI_EXTRA | 7, 60..=64 => 8,
        100..=104 => 9, 105..=107 => TSSI_EXTRA | 9, 108..=112 => 10, 113..=115 => TSSI_EXTRA | 10,
        116..=120 => 11, 121..=123 => TSSI_EXTRA | 11, 124..=128 => 12, 129..=131 => TSSI_EXTRA | 12,
        132..=136 => 13, 137..=139 => TSSI_EXTRA | 13, 140..=144 => 14,
        149..=153 => 15, 154..=156 => TSSI_EXTRA | 15, 157..=161 => 16, 162..=164 => TSSI_EXTRA | 16,
        165..=169 => 17, 170..=172 => TSSI_EXTRA | 17, 173..=177 => 18,
        _ => 0,
    }
}

/// _tssi_get_6g_ofdm_group.
pub const fn tssi_6g_ofdm_group(ch: u8) -> u32 {
    match ch {
        1..=5 => 0, 6..=8 => TSSI_EXTRA, 9..=13 => 1, 14..=16 => TSSI_EXTRA | 1, 17..=21 => 2, 22..=24 => TSSI_EXTRA | 2,
        25..=29 => 3, 33..=37 => 4, 38..=40 => TSSI_EXTRA | 4, 41..=45 => 5, 46..=48 => TSSI_EXTRA | 5,
        49..=53 => 6, 54..=56 => TSSI_EXTRA | 6, 57..=61 => 7, 65..=69 => 8, 70..=72 => TSSI_EXTRA | 8,
        73..=77 => 9, 78..=80 => TSSI_EXTRA | 9, 81..=85 => 10, 86..=88 => TSSI_EXTRA | 10, 89..=93 => 11,
        97..=101 => 12, 102..=104 => TSSI_EXTRA | 12, 105..=109 => 13, 110..=112 => TSSI_EXTRA | 13,
        113..=117 => 14, 118..=120 => TSSI_EXTRA | 14, 121..=125 => 15, 129..=133 => 16, 134..=136 => TSSI_EXTRA | 16,
        137..=141 => 17, 142..=144 => TSSI_EXTRA | 17, 145..=149 => 18, 150..=152 => TSSI_EXTRA | 18,
        153..=157 => 19, 161..=165 => 20, 166..=168 => TSSI_EXTRA | 20, 169..=173 => 21, 174..=176 => TSSI_EXTRA | 21,
        177..=181 => 22, 182..=184 => TSSI_EXTRA | 22, 185..=189 => 23, 193..=197 => 24, 198..=200 => TSSI_EXTRA | 24,
        201..=205 => 25, 206..=208 => TSSI_EXTRA | 25, 209..=213 => 26, 214..=216 => TSSI_EXTRA | 26,
        217..=221 => 27, 225..=229 => 28, 230..=232 => TSSI_EXTRA | 28, 233..=237 => 29, 238..=240 => TSSI_EXTRA | 29,
        241..=245 => 30, 246..=248 => TSSI_EXTRA | 30, 249..=253 => 31,
        _ => 0,
    }
}

/// _tssi_get_trim_group.
pub const fn tssi_trim_group(ch: u8) -> u32 {
    match ch {
        1..=8 => 0, 9..=14 => 1, 36..=48 => 2, 49..=51 => TSSI_EXTRA | 2, 52..=64 => 3,
        100..=112 => 4, 113..=115 => TSSI_EXTRA | 4, 116..=128 => 5, 132..=144 => 6, 149..=177 => 7,
        _ => 0,
    }
}

/// _tssi_get_6g_trim_group.
pub const fn tssi_6g_trim_group(ch: u8) -> u32 {
    match ch {
        1..=13 => 0, 14..=16 => TSSI_EXTRA, 17..=29 => 1, 33..=45 => 2, 46..=48 => TSSI_EXTRA | 2, 49..=61 => 3,
        65..=77 => 4, 78..=80 => TSSI_EXTRA | 4, 81..=93 => 5, 97..=109 => 6, 110..=112 => TSSI_EXTRA | 6,
        113..=125 => 7, 129..=141 => 8, 142..=144 => TSSI_EXTRA | 8, 145..=157 => 9, 161..=173 => 10,
        174..=176 => TSSI_EXTRA | 10, 177..=189 => 11, 193..=205 => 12, 206..=208 => TSSI_EXTRA | 12,
        209..=221 => 13, 225..=237 => 14, 238..=240 => TSSI_EXTRA | 14, 241..=253 => 15,
        _ => 0,
    }
}

/// A group's value, or the mean of it and the next (C int division, cut
/// to s8 as Linux stores it).
fn group_value(table: &[i8], g: u32) -> i8 {
    if g & TSSI_EXTRA != 0 {
        let i = (g & !TSSI_EXTRA) as usize;
        ((table[i] as i32 + table[i + 1] as i32) / 2) as i8
    } else {
        table[g as usize]
    }
}

/// The efuse TSSI values of `struct rtw89_tssi_info` (`efuse::Info`,
/// `efuse::Phycap`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tssi {
    pub cck: [[i8; efuse::TSSI_CCK_GROUPS]; 2],
    pub mcs: [[i8; efuse::TSSI_MCS_GROUPS]; 2],
    pub mcs_6g: [[i8; efuse::TSSI_MCS_6G_GROUPS]; 2],
    pub trim: [[i8; efuse::TSSI_TRIM_GROUPS]; 2],
    pub trim_6g: [[i8; efuse::TSSI_TRIM_6G_GROUPS]; 2],
    /// `tssi->thermal` (`map->path_{a,b}_therm`): the thermal meter value
    /// the TSSI tables were calibrated at; 0xff when blank.
    pub thermal: [u8; 2],
}

impl Tssi {
    pub fn from_efuse(e: &efuse::Efuse) -> Self {
        Self { cck: e.info.tssi_cck, mcs: e.info.tssi_mcs, mcs_6g: e.info.tssi_6g_mcs, trim: e.phycap.tssi_trim,
            trim_6g: e.phycap.tssi_trim_6g, thermal: e.info.thermal }
    }

    /// _tssi_set_efuse_to_de for one path: (CCK DE, MCS DE) as Linux
    /// computes them (s32; the register takes the low 10 bits).
    pub fn de(&self, ch: &Chan, path: usize) -> (i32, i32) {
        let n = ch.channel;
        let six = matches!(ch.band, Band::G6);
        let trim = if six { group_value(&self.trim_6g[path], tssi_6g_trim_group(n)) }
            else { group_value(&self.trim[path], tssi_trim_group(n)) };
        let cck = self.cck[path][tssi_cck_group(n)] as i32 + trim as i32;
        let ofdm = if six { group_value(&self.mcs_6g[path], tssi_6g_ofdm_group(n)) }
            else { group_value(&self.mcs[path], tssi_ofdm_group(n)) };
        (cck, ofdm as i32 + trim as i32)
    }
}

// ---- inputs ----

/// The BB gain table values of one gain band (`rtwdev->bb_gain.ax` for the
/// channel's subband), per path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gain {
    pub lna: [[i8; LNA_GAIN_NUM]; 2],
    pub bypass: [[i8; LNA_GAIN_NUM]; 2],
    pub lna_op1db: [[i8; LNA_GAIN_NUM]; 2],
    pub tia_lna_op1db: [[i8; LNA_GAIN_NUM + 1]; 2],
    pub tia: [[i8; TIA_GAIN_NUM]; 2],
}

impl Gain {
    pub fn of(g: &BbGain, ch: &Chan) -> Self {
        let b = chan::bb_gain_band(ch.subband);
        Self { lna: g.lna_gain[b], bypass: g.lna_gain_bypass[b], lna_op1db: g.lna_op1db[b], tia_lna_op1db: g.tia_lna_op1db[b],
            tia: g.tia_gain[b] }
    }
}

/// What the channel setup reads besides the channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inputs {
    /// `efuse_gain.offset` and `offset_valid` (`efuse::Info`).
    pub gain_offset: [[i8; efuse::GAIN_BANDS]; 2],
    pub gain_offset_valid: bool,
    /// `efuse_gain.offset_base[PHY 0]`: `dm::State::rpl_offset_base[0]`.
    pub offset_base: i8,
    pub tssi: Tssi,
    /// `hal->antenna_tx` (`phycap::Hal::antenna_tx`; 0 = not limited).
    pub antenna_tx: u8,
    /// `hal->cv` (`devices::chip_cut`).
    pub cut: u8,
    /// The thermal averages (`dm::State::avg_thermal`, read) for the
    /// calibrations.
    pub avg_thermal: [u8; 2],
    /// `rtwdev->regulatory` for the TX power limits (`Inputs::new` starts
    /// from the efuse country, as `rtw89_regd_init_hint`, looked up in
    /// `rfe`'s map; the service sets the system's country with
    /// `Regulatory::set_country`).
    pub regulatory: Regulatory,
}

impl Inputs {
    pub fn new(e: &efuse::Efuse, offset_base: i8, antenna_tx: u8, cut: u8, avg_thermal: [u8; 2], rfe: &txpwr::Rfe) -> Self {
        Self { gain_offset: e.info.gain_offset, gain_offset_valid: e.info.gain_offset_valid, offset_base,
            tssi: Tssi::from_efuse(e), antenna_tx, cut, avg_thermal,
            regulatory: Regulatory::new(e.info.country_code, rfe) }
    }
}

/// rtw8852c_set_gain_offset: (RPL offset for CCK when 2.4 GHz, RSSI
/// offset, RPL / RSSI-M offset) of one path, as the register bytes.
pub fn gain_offset_values(inputs: &Inputs, ch: &Chan, path: usize) -> (Option<u32>, u32, u32) {
    let base = inputs.offset_base as i32;
    let cck = if matches!(ch.band, Band::G2) {
        let q0 = inputs.gain_offset[path][chan::GAIN_OFFSET_2G_CCK] as i32;
        let tmp = ((-q0 << 3) + (base >> 1)).clamp(i8::MIN as i32 >> 1, i8::MAX as i32 >> 1);
        Some(tmp as u32 & 0x7f)
    } else {
        None
    };
    let q0 = -(inputs.gain_offset[path][chan::gain_offset_band_ofdm(ch.subband)] as i32);
    let tmp = (q0 << 2) + (base >> 2);
    let rssi = (-tmp).clamp(i8::MIN as i32, i8::MAX as i32) as u32 & 0xff;
    let rpl = (q0 << 4).clamp(i8::MIN as i32, i8::MAX as i32) as u32 & 0xff;
    (cck, rssi, rpl)
}

/// What the channel stages keep from one switch to the next (Linux keeps
/// it in `rtwdev`): the calibration state of the init calibrations and
/// of RX DCK (`rfk::State`), IQK's (`iqk::IqkState`), the RFK channel
/// table (`rfk_mcc`), and whether a channel was set before
/// (`rtw89_get_entity_state`) and its band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelState {
    pub rfk: rfk::State,
    pub iqk: IqkState,
    /// `rtwdev->tssi` (base thermal values) and `rtwdev->dpk`.
    pub tssi: TssiState,
    pub dpk: DpkState,
    pub mcc: RfkMcc,
    /// The band of the last channel set, `None` before the first.
    pub band: Option<Band>,
}

impl ChannelState {
    /// After the start: what `rtw8852c_rfk_init` left (`Dm::rfk().state`).
    pub fn new(rfk: rfk::State) -> Self {
        Self { rfk, iqk: IqkState::new(), tssi: TssiState::default(), dpk: DpkState::default(), mcc: RfkMcc::new(), band: None }
    }
}

/// `struct rtw89_rfk_mcc_info_data` as the 8852C uses it (two entries,
/// `__RTW89_RFK_CHS_NR_V0`), cleared by `rtw8852c_rfk_init`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RfkMcc {
    pub ch: [u8; 2],
    pub band: [u8; 2],
    pub table_idx: u8,
}

impl RfkMcc {
    pub const fn new() -> Self { Self { ch: [0; 2], band: [0; 2], table_idx: 0 } }

    /// rtw8852c_mcc_get_ch_info with `rtw89_rfk_chan_lookup`, for one
    /// active channel (no MCC): the entry that holds the channel, else the
    /// first entry no active channel uses, else entry 0.
    pub fn get_ch_info(&mut self, ch: &Chan) {
        let mut sel = None;
        let mut found = None;
        for i in 0..2 {
            let valid = self.ch[i] != 0;
            let same = valid && self.ch[i] == ch.channel && self.band[i] == ch.band as u8;
            if same { found = Some(i); break; }
            // rtw89_iterate_entity_chan: the only active channel is `ch`.
            if !same && sel.is_none() { sel = Some(i); }
        }
        let idx = found.or(sel).unwrap_or(0);
        self.ch[idx] = ch.channel;
        self.band[idx] = ch.band as u8;
        self.table_idx = idx as u8;
    }
}

/// H2C_CAT_OUTSRC / H2C_CL_OUTSRC_RF_FW_NOTIFY / H2C_FUNC_OUTSRC_RF_GET_MCCCH,
/// and sizeof(struct rtw89_fw_h2c_rf_get_mccch_v0): every 8852C firmware
/// has RFK_NTFY_MCC_V0 (fw_feat_tbl: "ge 0.0.0.0").
pub const H2C_CAT_OUTSRC: u8 = 0x2;
pub const H2C_CL_OUTSRC_RF_FW_NOTIFY: u8 = 0xa;
pub const H2C_FUNC_OUTSRC_RF_GET_MCCCH: u8 = 0x2;
pub const RF_GET_MCCCH_V0_LEN: usize = 24;

/// rtw89_fw_h2c_rf_ntfy_mcc (v0 layout: ch_0, ch_1, band_0, band_1,
/// current channel, current band; no ack asked).
pub fn rf_ntfy_mcc_packet(mcc: &RfkMcc, seq: u8) -> [u8; HEADER_BYTES + RF_GET_MCCCH_V0_LEN] {
    let i = mcc.table_idx as usize;
    let words = [mcc.ch[0], mcc.ch[1], mcc.band[0], mcc.band[1], mcc.ch[i], mcc.band[i]];
    let mut p = [0u8; RF_GET_MCCCH_V0_LEN];
    for (n, w) in words.iter().enumerate() { p[4 * n..4 * n + 4].copy_from_slice(&(*w as u32).to_le_bytes()); }
    h2c::packet(Header::command(H2C_CAT_OUTSRC, H2C_CL_OUTSRC_RF_FW_NOTIFY, H2C_FUNC_OUTSRC_RF_GET_MCCCH, seq, false, false), p)
}

// ---- the stepper ----

/// The order of `SetChannel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Enter,
    Mac,
    Bb,
    Rf,
    /// `rtw8852c_set_txpwr`.
    Txpwr,
    Exit,
    /// `rtw89_chip_rfk_band_changed` = `rtw8852c_tssi_scan`, when the band
    /// changed (or on the first switch) and both paths are in TSSI mode.
    TssiScan,
    /// `rtw8852c_rfk_channel`: the RFK record reads and RX DCK.
    RxDck,
    Iqk,
    /// `rtw8852c_tssi`.
    Tssi,
    /// `rtw8852c_dpk`.
    Dpk,
    /// `rtw89_fw_h2c_rf_ntfy_mcc`.
    Notify,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Start,
    Enter,
    Mac,
    BbCh,
    BbBw,
    BbSpur,
    BbTail,
    BbReset,
    RfCh,
    RfBw,
    Txpwr,
    Exit,
    /// tssi_scan: disable + path A, path B, enable + DE.
    TssiScan(u8),
    Record,
    RxDck,
    Iqk,
    /// rtw8852c_tssi: disable + path A, path B, enable + DE.
    Tssi(u8),
    Dpk,
    Notify,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The firmware-command ring refused the command.
    Ring(TxError),
    /// The chip stopped taking host commands (CH12 stayed full).
    RingStalled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Call again (after `wait_us` microseconds, or now when 0).
    More { wait_us: u32 },
    Done,
}

/// Counters and soft failures, for the log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The TX scheduler enables read before the switch
    /// (`R_AX_CTN_DRV_TXEN`), and written back after it.
    pub tx_en: u32,
    /// Scheduler / PPDU status writes skipped because CMAC was off.
    pub cmac_off: u32,
    /// Polls that never saw their value (the channel switch's and IQK's),
    /// and the last one's name.
    pub timeouts: u32,
    pub last_timeout: Option<&'static str>,
    /// RF operations dropped because SWSI stayed busy.
    pub rf_busy_timeouts: u32,
    /// The TX path the switch set (`RF_A`, `RF_B`, `RF_AB`).
    pub tx_path: u8,
    /// Calibrations finished, in order (RX DCK, IQK, TSSI, DPK).
    pub rx_dck_done: bool,
    pub iqk_done: bool,
    pub tssi_done: bool,
    pub dpk_done: bool,
    /// DPK found RF 0x95 bit 3 set on path A and ran RX DCK again.
    pub dpk_rx_dck: bool,
    /// `rtw8852c_tssi_scan` wrote (both paths were in TSSI mode on a band
    /// change).
    pub tssi_scan: bool,
    pub h2c_sent: u32,
    /// Register operations of the switch itself (MMIO and RF).
    pub ops: u32,
    /// TX power writes `rtw89_mac_get_txpwr_cr_ax` refused (Linux logs
    /// and skips them).
    pub txpwr_refused: u32,
}

/// Switches to `chan` one bounded step per call (and calibrates it when
/// asked).
pub struct SetChannel {
    ch: Chan,
    inputs: Inputs,
    gain: Gain,
    calibrate: bool,
    phase: Phase,
    prog: Prog,
    rfk: Option<Rfk>,
    iqk: Option<Iqk>,
    dpk: Option<Dpk>,
    tmeter: Tmeter,
    state: ChannelState,
    plan: txpwr::Plan,
    txpwr: Option<txpwr::Plan>,
    pub report: Report,
}

impl SetChannel {
    /// `gain`: the BB gain tables the start left (`phy::Store::gain`);
    /// `state`: what the start (`ChannelState::new(dm.rfk().state)`) or the
    /// last switch (`SetChannel::state`) left; `calibrate`: run
    /// `rtw8852c_rfk_channel` after the switch (Linux runs it when the
    /// station is added, `rtw89_core_sta_link_add`); `rfe`: the TX power
    /// data (`txpwr::Rfe::builtin()` or `Rfe::with_firmware`, with the TX
    /// power tracking tables TSSI reads), read here once.
    pub fn new(ch: Chan, inputs: Inputs, gain: &BbGain, state: ChannelState, calibrate: bool, rfe: &txpwr::Rfe) -> Self {
        let plan = txpwr::Plan::new(&ch, &inputs.regulatory, rfe);
        let tmeter = Tmeter::new(&rfe.trk, &ch, inputs.tssi.thermal);
        Self { ch, inputs, gain: Gain::of(gain, &ch), calibrate, phase: Phase::Start, prog: Prog::new(), rfk: None,
            iqk: None, dpk: None, tmeter, state, plan, txpwr: None, report: Report::default() }
    }

    /// What `_tssi_set_tmeter_tbl` writes on this channel.
    pub fn tmeter(&self) -> &Tmeter { &self.tmeter }

    pub fn chan(&self) -> &Chan { &self.ch }
    pub fn state(&self) -> &ChannelState { &self.state }
    pub fn done(&self) -> bool { self.phase == Phase::Done }
    /// The TX power values the switch writes (once it reached `Txpwr`).
    pub fn txpwr(&self) -> Option<&txpwr::Plan> { self.txpwr.as_ref() }

    pub fn stage(&self) -> Stage {
        match self.phase {
            Phase::Start | Phase::Enter => Stage::Enter,
            Phase::Mac => Stage::Mac,
            Phase::BbCh | Phase::BbBw | Phase::BbSpur | Phase::BbTail | Phase::BbReset => Stage::Bb,
            Phase::RfCh | Phase::RfBw => Stage::Rf,
            Phase::Txpwr => Stage::Txpwr,
            Phase::Exit => Stage::Exit,
            Phase::TssiScan(_) => Stage::TssiScan,
            Phase::Record | Phase::RxDck => Stage::RxDck,
            Phase::Iqk => Stage::Iqk,
            Phase::Tssi(_) => Stage::Tssi,
            Phase::Dpk => Stage::Dpk,
            Phase::Notify => Stage::Notify,
            Phase::Done => Stage::Done,
        }
    }

    /// The part being run, for a log line.
    pub fn current(&self) -> Option<&'static str> {
        Some(match self.phase {
            Phase::Start | Phase::Enter => "set_channel_help(enter)",
            Phase::Mac => "set_channel_mac",
            Phase::BbCh => "set_channel_bb: sco, ctrl_ch",
            Phase::BbBw => "set_channel_bb: ctrl_bw, cck",
            Phase::BbSpur => "set_channel_bb: spur, btg, 5m mask",
            Phase::BbTail => "set_channel_bb: p80, cdd, tx path",
            Phase::BbReset => "set_channel_bb: bb reset",
            Phase::RfCh => "set_channel_rf: channel",
            Phase::RfBw => "set_channel_rf: bandwidth",
            Phase::Txpwr => "set_txpwr",
            Phase::Exit => "set_channel_help(exit)",
            Phase::TssiScan(0) => "tssi_scan: disable, path A",
            Phase::TssiScan(1) => "tssi_scan: path B",
            Phase::TssiScan(_) => "tssi_scan: enable, efuse DE",
            Phase::Record => "rfk record",
            Phase::RxDck => return self.rfk.as_ref().and_then(|r| r.current()),
            Phase::Iqk => return self.iqk.as_ref().and_then(|r| r.current()),
            Phase::Tssi(0) => "tssi: disable, path A",
            Phase::Tssi(1) => "tssi: path B",
            Phase::Tssi(_) => "tssi: enable, efuse DE",
            Phase::Dpk => return self.dpk.as_ref().and_then(|r| r.current()),
            Phase::Notify => "rf ntfy mcc",
            Phase::Done => return None,
        })
    }

    // ---- lists ----

    fn bb(&mut self, reg: u32, mask: u32, v: u32) { self.prog.push(Act::Bb(reg, mask, v)); }

    /// rtw8852c_bb_reset_en.
    fn bb_reset_en(&mut self, en: bool) {
        if en {
            self.bb(c::R_S0_HW_SI_DIS, c::B_S0_HW_SI_DIS_W_R_TRIG, 0x0);
            self.bb(c::R_S1_HW_SI_DIS, c::B_S1_HW_SI_DIS_W_R_TRIG, 0x0);
            self.bb(c::R_RSTB_ASYNC, c::B_RSTB_ASYNC_ALL, 1);
            if self.ch.band == Band::G2 { self.bb(c::R_RXCCA_V1, c::B_RXCCA_DIS_V1, 0x0); }
            self.bb(c::R_PD_CTRL, c::B_PD_HIT_DIS, 0x0);
        } else {
            self.bb(c::R_RXCCA_V1, c::B_RXCCA_DIS_V1, 0x1);
            self.bb(c::R_PD_CTRL, c::B_PD_HIT_DIS, 0x1);
            self.bb(c::R_S0_HW_SI_DIS, c::B_S0_HW_SI_DIS_W_R_TRIG, 0x7);
            self.bb(c::R_S1_HW_SI_DIS, c::B_S1_HW_SI_DIS_W_R_TRIG, 0x7);
            self.prog.push(Act::Sleep(1));
            self.bb(c::R_RSTB_ASYNC, c::B_RSTB_ASYNC_ALL, 0);
        }
    }

    /// rtw8852c_tssi_cont_en_phyidx (no DBCC: path A, then path B; each
    /// "on" writes the DE values of both paths).
    fn tssi_cont_en(&mut self, en: bool) {
        for p in 0..2 {
            self.bb(TSSI_TRK[p], 1 << 30, !en as u32);
            self.bb(TSSI_EN[p], 1 << 31, !en as u32);
            if en { self.tssi_efuse_to_de(); }
        }
    }

    /// _tssi_set_efuse_to_de(PHY 0): both paths.
    fn tssi_efuse_to_de(&mut self) {
        for p in 0..2 {
            let (cck, mcs) = self.inputs.tssi.de(&self.ch, p);
            self.bb(TSSI_DE_CCK_LONG[p], TSSI_DE_MASK, cck as u32);
            self.bb(TSSI_DE_CCK_SHORT[p], TSSI_DE_MASK, cck as u32);
            for regs in TSSI_DE_MCS { self.bb(regs[p], TSSI_DE_MASK, mcs as u32); }
        }
    }

    fn enter_list(&mut self) {
        // rtw89_mac_stop_sch_tx_v1(SEL_ALL): the enables are read first.
        self.prog.push(Act::MacRead(c::R_AX_CTN_DRV_TXEN));
        self.prog.push(Act::CmacGuard(1));
        self.prog.push(Act::Mac(c::R_AX_CTN_DRV_TXEN, c::B_AX_CTN_TXEN_ALL_MASK_V1, 0));
        // rtw89_mac_cfg_ppdu_status_ax(false).
        self.prog.push(Act::CmacGuard(1));
        self.prog.push(Act::Mac(c::R_AX_PPDU_STAT, c::B_AX_PPDU_STAT_RPT_EN, 0));
        // rtw8852c_dfs_en(false), tssi_cont_en(false), adc_en(false).
        self.bb(c::R_UPD_P0, c::B_UPD_P0_EN, 0);
        self.tssi_cont_en(false);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_RST, 0xf);
        self.prog.push(Act::Sleep(HELP_SETTLE_US));
        self.bb_reset_en(false);
    }

    fn mac_list(&mut self) {
        let ch = self.ch;
        let (t20, t40, t80) = match ch.bw {
            Bw::B160 => (chan::txsc(&ch, Bw::B20), chan::txsc(&ch, Bw::B40), chan::txsc(&ch, Bw::B80)),
            Bw::B80 => (chan::txsc(&ch, Bw::B20), chan::txsc(&ch, Bw::B40), 0),
            Bw::B40 => (chan::txsc(&ch, Bw::B20), 0, 0),
            Bw::B20 => (0, 0, 0),
        };
        let (rf_mod, txsc) = match ch.bw {
            Bw::B160 => (c::AX_WMAC_RFMOD_160M,
                put(c::B_AX_TXSC_20M_MASK, t20 as u32) | put(c::B_AX_TXSC_40M_MASK, t40 as u32) | put(c::B_AX_TXSC_80M_MASK, t80 as u32)),
            Bw::B80 => (c::AX_WMAC_RFMOD_80M, put(c::B_AX_TXSC_20M_MASK, t20 as u32) | put(c::B_AX_TXSC_40M_MASK, t40 as u32)),
            Bw::B40 => (c::AX_WMAC_RFMOD_40M, put(c::B_AX_TXSC_20M_MASK, t20 as u32)),
            Bw::B20 => (c::AX_WMAC_RFMOD_20M, 0),
        };
        let m8 = c::B_AX_WMAC_RFMOD_MASK & 0xff;
        self.prog.push(Act::Mac8(c::R_AX_WMAC_RFMOD, m8 as u8, put(m8, rf_mod) as u8));
        self.prog.push(Act::MacWrite(c::R_AX_TX_SUB_CARRIER_VALUE, txsc));
        let chk = if ch.band == Band::G2 { c::B_AX_BAND_MODE } else { c::B_AX_CHECK_CCK_EN | c::B_AX_RTS_LIMIT_IN_OFDM6 };
        let all = c::B_AX_BAND_MODE | c::B_AX_CHECK_CCK_EN | c::B_AX_RTS_LIMIT_IN_OFDM6;
        self.prog.push(Act::Mac8(c::R_AX_TXRATE_CHK, all as u8, 0));
        self.prog.push(Act::Mac8(c::R_AX_TXRATE_CHK, 0, chk as u8));
    }

    /// rtw8852c_set_gain_error for one path.
    fn gain_error(&mut self, p: usize) {
        let g = self.gain;
        let two = self.ch.subband == chan::Subband::Ch2g;
        for i in 0..LNA_GAIN_NUM {
            let (rg, ra, mask) = BB_GAIN_LNA[i];
            self.bb(if two { rg[p] } else { ra[p] }, mask, g.lna[p][i] as i32 as u32);
            let (rg, ra, mg, ma) = BB_GAIN_BYPASS_LNA[i];
            if two { self.bb(rg[p], mg, g.bypass[p][i] as i32 as u32); } else { self.bb(ra[p], ma, g.bypass[p][i] as i32 as u32); }
            if !two {
                let (lna, tia, mask) = BB_GAIN_OP1DB_A[i];
                self.bb(lna[p], mask, g.lna_op1db[p][i] as i32 as u32);
                self.bb(tia[p], mask, g.tia_lna_op1db[p][i] as i32 as u32);
            }
        }
        if !two { self.bb(OP1DB_TIA0_LNA6[p], OP1DB_TIA0_LNA6_MASK, g.tia_lna_op1db[p][7] as i32 as u32); }
        for i in 0..TIA_GAIN_NUM {
            let (rg, ra, mask) = BB_GAIN_TIA[i];
            self.bb(if two { rg[p] } else { ra[p] }, mask, g.tia[p][i] as i32 as u32);
        }
    }

    /// rtw8852c_set_gain_offset for one path (nothing without valid efuse offsets).
    fn gain_offset(&mut self, p: usize) {
        if !self.inputs.gain_offset_valid { return; }
        let (cck, rssi, rpl) = gain_offset_values(&self.inputs, &self.ch, p);
        if let Some(v) = cck { self.bb(c::R_RPL_OFST, c::B_RPL_OFST_MASK, v); }
        self.bb([c::R_PATH0_G_TIA0_LNA6_OP1DB_V1, c::R_PATH1_G_TIA0_LNA6_OP1DB_V1][p], c::B_PATH0_R_G_OFST_MASK, rssi);
        self.bb(c::R_RPL_PATHAB, [c::B_RPL_PATHA_MASK, c::B_RPL_PATHB_MASK][p], rpl);
        self.bb(c::R_RSSI_M_PATHAB, [c::B_RSSI_M_PATHA_MASK, c::B_RSSI_M_PATHB_MASK][p], rpl);
    }

    /// rtw8852c_ctrl_sco_cck (2.4 GHz only) and rtw8852c_ctrl_ch (PHY 0, no DBCC).
    fn bb_ch_list(&mut self) {
        let ch = self.ch;
        let two = ch.band == Band::G2;
        if two {
            if let Some(e) = sco_cck_element(&ch) {
                self.bb(c::R_BK_FC0_INV_V1, c::B_BK_FC0_INV_MSK_V1, SCO_BARKER_THRESHOLD[e]);
                self.bb(c::R_CCK_FC0_INV_V1, c::B_CCK_FC0_INV_MSK_V1, SCO_CCK_THRESHOLD[e]);
            }
        }
        self.gain_error(0);
        self.gain_offset(0);
        self.bb(c::R_PATH0_BAND_SEL_V1, c::B_PATH0_BAND_SEL_MSK_V1, two as u32);
        self.gain_error(1);
        self.gain_offset(1);
        self.bb(c::R_PATH1_BAND_SEL_V1, c::B_PATH1_BAND_SEL_MSK_V1, two as u32);
        self.prog.push(Act::BbClr(c::R_2P4G_BAND, c::B_2P4G_BAND_SEL));
        self.bb(c::R_FC0_V1, c::B_FC0_MSK_V1, ch.freq);
        self.bb(c::R_FC0_BW, c::B_FC0_BW_INV, sco_inv(ch.freq));
        if two {
            let coeff = if ch.channel == 14 { CCK_COEFF_CH14 } else { CCK_COEFF };
            let regs = [
                (c::R_PCOEFF0_V1, c::B_PCOEFF01_MSK_V1), (c::R_PCOEFF2_V1, c::B_PCOEFF23_MSK_V1),
                (c::R_PCOEFF4_V1, c::B_PCOEFF45_MSK_V1), (c::R_PCOEFF6_V1, c::B_PCOEFF67_MSK_V1),
                (c::R_PCOEFF8_V1, c::B_PCOEFF89_MSK_V1), (c::R_PCOEFFA_V1, c::B_PCOEFFAB_MSK_V1),
                (c::R_PCOEFFC_V1, c::B_PCOEFFCD_MSK_V1), (c::R_PCOEFFE_V1, c::B_PCOEFFEF_MSK_V1),
            ];
            for (i, (reg, mask)) in regs.into_iter().enumerate() { self.bb(reg, mask, coeff[i]); }
        }
        self.bb(c::R_MAC_PIN_SEL, c::B_CH_IDX_SEG0, chan::encode_chan_idx(ch.primary_channel, ch.band) as u32);
    }

    /// rtw8852c_ctrl_bw, then the CCK enables of set_channel_bb.
    fn bb_bw_list(&mut self) {
        let ch = self.ch;
        let (set, sbw, prich, dly, sel) = match ch.bw {
            Bw::B20 => (0x0, 0x0, 0x0, 0x3, 0xf),
            Bw::B40 => (0x1, 0x0, ch.pri_ch_idx as u32, 0x3, 0xf),
            Bw::B80 => (0x2, 0x0, ch.pri_ch_idx as u32, 0x2, 0xd),
            Bw::B160 => (0x3, 0x0, ch.pri_ch_idx as u32, 0x1, 0xb),
        };
        self.bb(c::R_FC0_BW, c::B_FC0_BW_SET, set);
        self.bb(c::R_CHBW_MOD, c::B_CHBW_MOD_SBW, sbw);
        self.bb(c::R_CHBW_MOD, c::B_CHBW_MOD_PRICH, prich);
        self.bb(c::R_PATH0_SAMPL_DLY_T_V1, c::B_PATH0_SAMPL_DLY_T_MSK_V1, dly);
        self.bb(c::R_PATH1_SAMPL_DLY_T_V1, c::B_PATH1_SAMPL_DLY_T_MSK_V1, dly);
        self.bb(c::R_PATH0_BW_SEL_V1, c::B_PATH0_BW_SEL_MSK_V1, sel);
        self.bb(c::R_PATH1_BW_SEL_V1, c::B_PATH1_BW_SEL_MSK_V1, sel);
        let forty = (ch.bw == Bw::B40) as u32;
        self.bb(c::R_RX_BW40_2XFFT_EN_V1, c::B_RX_BW40_2XFFT_EN_MSK_V1, forty);
        self.bb(c::R_T2F_GI_COMB, c::B_T2F_GI_COMB_EN, forty);
        // rtw8852c_bw_setting, path A then B (20..160 MHz).
        for p in 0..2 {
            self.bb(ADC_SEL[p], 0x6000, 0x0);
            self.bb(WBADC_SEL[p], 0x30, 0x2);
        }
        // rtw8852c_edcca_per20_bitmap_sifs.
        self.bb(c::R_SNDCCA_A1, c::B_SNDCCA_A1_EN, if ch.bw == Bw::B20 { 0xff } else { 0 });
        self.bb(c::R_SNDCCA_A2, c::B_SNDCCA_A2_VAL, 0);
        // CCK on 2.4 GHz only.
        let cck = ch.band == Band::G2;
        self.bb(c::R_UPD_CLK_ADC, c::B_ENABLE_CCK, cck as u32);
        self.bb(c::R_RXCCA_V1, c::B_RXCCA_DIS_V1, !cck as u32);
        self.bb(c::R_PD_ARBITER_OFF, c::B_PD_ARBITER_OFF, !cck as u32);
    }

    /// rtw8852c_spur_notch for a PHY's registers (both use path 0's masks).
    fn spur_notch(&mut self, val: u32, phy1: bool) {
        let (notch, notch2) = if phy1 { (c::R_PATH1_NOTCH, c::R_PATH1_NOTCH2) } else { (c::R_PATH0_NOTCH, c::R_PATH0_NOTCH2) };
        self.bb(notch, c::B_PATH0_NOTCH_VAL | c::B_PATH0_NOTCH_EN, val);
        self.prog.push(Act::BbSet(notch, c::B_PATH0_NOTCH_EN));
        self.bb(notch2, c::B_PATH0_NOTCH2_VAL | c::B_PATH0_NOTCH2_EN, val);
        self.prog.push(Act::BbSet(notch2, c::B_PATH0_NOTCH2_EN));
    }

    /// rtw8852c_set_nbi_tone_idx for a path.
    fn nbi(&mut self, p: usize) {
        let (n1, n2) = NBI[p];
        match nbi_tone(&self.ch) {
            None => {
                // Linux clears notch 1's enable twice.
                self.bb(n1, NBI_EN, 0);
                self.bb(n1, NBI_EN, 0);
            }
            Some((tone, frac, true)) if self.ch.bw == Bw::B160 => {
                self.bb(n2, NBI_IDX, tone as u32);
                self.bb(n2, NBI_FRAC, frac as u32);
                self.bb(n2, NBI_EN, 0);
                self.bb(n2, NBI_EN, 1);
                self.bb(n1, NBI_EN, 0);
            }
            Some((tone, frac, _)) => {
                self.bb(n1, NBI_IDX, tone as u32);
                self.bb(n1, NBI_FRAC, frac as u32);
                self.bb(n1, NBI_EN, 0);
                self.bb(n1, NBI_EN, 1);
                self.bb(n2, NBI_EN, 0);
            }
        }
    }

    /// rtw8852c_ctrl_btg_bt_rx.
    fn btg_bt_rx(&mut self, en: bool) {
        if en {
            self.bb(c::R_PATH0_BT_SHARE_V1, c::B_PATH0_BT_SHARE_V1, 0x1);
            self.bb(c::R_PATH0_BTG_PATH_V1, c::B_PATH0_BTG_PATH_V1, 0x0);
            self.bb(c::R_PATH1_G_LNA6_OP1DB_V1, c::B_PATH1_G_LNA6_OP1DB_V1, 0x20);
            self.bb(c::R_PATH1_G_TIA0_LNA6_OP1DB_V1, c::B_PATH1_G_TIA0_LNA6_OP1DB_V1, 0x30);
            self.bb(c::R_PATH1_BT_SHARE_V1, c::B_PATH1_BT_SHARE_V1, 0x1);
            self.bb(c::R_PATH1_BTG_PATH_V1, c::B_PATH1_BTG_PATH_V1, 0x1);
            self.bb(c::R_PMAC_GNT, c::B_PMAC_GNT_P1, 0x0);
            self.bb(c::R_CHBW_MOD, c::B_BT_SHARE, 0x1);
            self.bb(c::R_FC0_BW, c::B_ANT_RX_BT_SEG0, 0x2);
            self.bb(c::R_BT_DYN_DC_EST_EN, c::B_BT_DYN_DC_EST_EN_MSK, 0x1);
            self.bb(c::R_GNT_BT_WGT_EN, c::B_GNT_BT_WGT_EN, 0x1);
        } else {
            self.bb(c::R_PATH0_BT_SHARE_V1, c::B_PATH0_BT_SHARE_V1, 0x0);
            self.bb(c::R_PATH0_BTG_PATH_V1, c::B_PATH0_BTG_PATH_V1, 0x0);
            self.bb(c::R_PATH1_G_LNA6_OP1DB_V1, c::B_PATH1_G_LNA6_OP1DB_V1, 0x1a);
            self.bb(c::R_PATH1_G_TIA0_LNA6_OP1DB_V1, c::B_PATH1_G_TIA0_LNA6_OP1DB_V1, 0x2a);
            self.bb(c::R_PATH1_BT_SHARE_V1, c::B_PATH1_BT_SHARE_V1, 0x0);
            self.bb(c::R_PATH1_BTG_PATH_V1, c::B_PATH1_BTG_PATH_V1, 0x0);
            self.bb(c::R_PMAC_GNT, c::B_PMAC_GNT_P1, 0xf);
            self.bb(c::R_PMAC_GNT, c::B_PMAC_GNT_P2, 0x4);
            self.bb(c::R_CHBW_MOD, c::B_BT_SHARE, 0x0);
            self.bb(c::R_FC0_BW, c::B_ANT_RX_BT_SEG0, 0x0);
            self.bb(c::R_BT_DYN_DC_EST_EN, c::B_BT_DYN_DC_EST_EN_MSK, 0x0);
            self.bb(c::R_GNT_BT_WGT_EN, c::B_GNT_BT_WGT_EN, 0x0);
        }
    }

    /// rtw8852c_spur_elimination (PHY 0, no DBCC), rtw8852c_ctrl_btg_bt_rx,
    /// rtw8852c_5m_mask.
    fn bb_spur_list(&mut self) {
        let ch = self.ch;
        let pri = ch.pri_ch_idx;
        match csi_tone_idx(&ch) {
            None => self.bb(c::R_SEG0CSI_EN, c::B_SEG0CSI_EN, 0),
            Some(idx) => {
                self.bb(c::R_SEG0CSI, c::B_SEG0CSI_IDX, idx);
                self.bb(c::R_SEG0CSI_EN, c::B_SEG0CSI_EN, 1);
            }
        }
        if ch.bw == Bw::B160 && (pri == chan::SC_20_LOWER || pri == chan::SC_20_UP3X) {
            self.spur_notch(0xe7f, false);
            self.spur_notch(0xe7f, true);
        } else if ch.bw == Bw::B160 && (pri == chan::SC_20_UPPER || pri == chan::SC_20_LOW3X) {
            self.spur_notch(0x280, false);
            self.spur_notch(0x280, true);
        } else {
            self.nbi(0);
            self.nbi(1);
        }
        let boost = !(pri == chan::SC_20_UP3X || pri == chan::SC_20_LOW3X);
        self.bb(c::R_PD_BOOST_EN, c::B_PD_BOOST_EN, boost as u32);
        self.btg_bt_rx(ch.band == Band::G2);
        // rtw8852c_5m_mask.
        let (en, low) = match ch.bw {
            Bw::B40 => (true, pri == chan::SC_20_LOWER),
            Bw::B80 => (pri == chan::SC_20_UPMOST || pri == chan::SC_20_LOWEST, pri == chan::SC_20_LOWEST),
            _ => (false, false),
        };
        if !en {
            self.bb(c::R_PATH0_5MDET, c::B_PATH0_5MDET_EN, 0x0);
            self.bb(c::R_PATH1_5MDET, c::B_PATH1_5MDET_EN, 0x0);
            self.bb(c::R_ASSIGN_SBD_OPT, c::B_ASSIGN_SBD_OPT_EN, 0x0);
        } else {
            let (sb2, sb0) = if low { (0x0, 0x1) } else { (0x1, 0x0) };
            self.bb(c::R_PATH0_5MDET, c::B_PATH0_5MDET_TH, 0x4);
            self.bb(c::R_PATH0_5MDET, c::B_PATH0_5MDET_EN, 0x1);
            self.bb(c::R_PATH0_5MDET, c::B_PATH0_5MDET_SB2, sb2);
            self.bb(c::R_PATH0_5MDET, c::B_PATH0_5MDET_SB0, sb0);
            self.bb(c::R_PATH1_5MDET, c::B_PATH1_5MDET_TH, 0x4);
            self.bb(c::R_PATH1_5MDET, c::B_PATH1_5MDET_EN, 0x1);
            self.bb(c::R_PATH1_5MDET, c::B_PATH1_5MDET_SB2, sb2);
            self.bb(c::R_PATH1_5MDET, c::B_PATH1_5MDET_SB0, sb0);
            self.bb(c::R_ASSIGN_SBD_OPT, c::B_ASSIGN_SBD_OPT_EN, 0x1);
        }
    }

    /// The TX path set_channel_bb picks: `hal->antenna_tx`, else path B on
    /// 6 GHz and both elsewhere.
    pub fn tx_path(&self) -> u8 {
        if self.inputs.antenna_tx != 0 { self.inputs.antenna_tx } else if self.ch.band == Band::G6 { RF_B } else { RF_AB }
    }

    /// The rest of set_channel_bb up to the BB reset.
    fn bb_tail_list(&mut self) {
        let ch = self.ch;
        if ch.bw == Bw::B160 && self.inputs.cut != CHIP_CAV {
            self.bb(c::R_P80_AT_HIGH_FREQ, c::B_P80_AT_HIGH_FREQ, 0x0);
            let hi = (ch.primary_channel > ch.channel) as u32;
            self.bb(c::R_P80_AT_HIGH_FREQ_RU_ALLOC, c::B_P80_AT_HIGH_FREQ_RU_ALLOC_PHY0, hi);
            self.prog.push(Act::Mac(c::R_P80_AT_HIGH_FREQ_BB_WRP, c::B_P80_AT_HIGH_FREQ_BB_WRP, hi));
        }
        self.bb(c::R_CDD_EVM_CHK_EN, c::B_CDD_EVM_CHK_EN, !(ch.band == Band::G6 && ch.bw == Bw::B160) as u32);
        let m0 = c::B_P0_TXPW_RSTB_TSSI | c::B_P0_TXPW_RSTB_MANON;
        self.bb(c::R_P0_TXPW_RSTB, m0, 0x1);
        self.bb(c::R_P0_TXPW_RSTB, m0, 0x3);
        let m1 = c::B_P1_TXPW_RSTB_TSSI | c::B_P1_TXPW_RSTB_MANON;
        self.bb(c::R_P1_TXPW_RSTB, m1, 0x1);
        self.bb(c::R_P1_TXPW_RSTB, m1, 0x3);
        if ch.band == Band::G6 {
            self.prog.push(Act::BbSet(c::R_MUIC, c::B_MUIC_EN));
        } else {
            self.prog.push(Act::BbClr(c::R_MUIC, c::B_MUIC_EN));
        }
        // rtw8852c_ctrl_tx_path_tmac(ntx_path, MAC 0): PHY 0 and PHY 1's
        // MAC select (the same register without DBCC), the MAC id antenna
        // table cleared, the path registers.
        let tx = self.tx_path();
        self.report.tx_path = tx;
        self.bb(c::R_MAC_SEL, c::B_MAC_SEL_MOD, 0);
        self.bb(c::R_MAC_SEL, c::B_MAC_SEL_MOD, 0);
        self.prog.push(Act::MacFill(c::R_AX_MACID_ANT_TABLE, c::R_AX_MACID_ANT_TABLE_LAST, 0));
        if let Some(words) = path_com(tx) {
            for (reg, v) in words { self.prog.push(Act::MacWrite(reg, v)); }
        }
    }

    /// rtw8852c_bb_reset_all.
    fn bb_reset_list(&mut self) {
        self.bb(c::R_S0_HW_SI_DIS, c::B_S0_HW_SI_DIS_W_R_TRIG, 0x7);
        self.bb(c::R_S1_HW_SI_DIS, c::B_S1_HW_SI_DIS_W_R_TRIG, 0x7);
        self.prog.push(Act::Sleep(1));
        self.bb(c::R_RSTB_ASYNC, c::B_RSTB_ASYNC_ALL, 1);
        self.bb(c::R_RSTB_ASYNC, c::B_RSTB_ASYNC_ALL, 0);
        self.bb(c::R_S0_HW_SI_DIS, c::B_S0_HW_SI_DIS_W_R_TRIG, 0x0);
        self.bb(c::R_S1_HW_SI_DIS, c::B_S1_HW_SI_DIS_W_R_TRIG, 0x0);
        self.bb(c::R_RSTB_ASYNC, c::B_RSTB_ASYNC_ALL, 1);
    }

    /// _ctrl_ch (kpath = both paths): each path's RR_CFGCH, then its
    /// shadow at 0x10018, each followed by 100 us. Nothing for a channel
    /// number Linux skips.
    fn rf_ch_list(&mut self) {
        let ch = self.ch;
        let n = ch.channel;
        let skip = if ch.band != Band::G6 {
            (n > 14 && n < 36) || (n > 64 && n < 100) || (n > 144 && n < 149) || n > 177
        } else {
            n > 253 || n == 2
        };
        if skip { return; }
        let (b1, b0) = match ch.band {
            Band::G2 => (c::CFGCH_BAND1_2G, c::CFGCH_BAND0_2G),
            Band::G5 => (c::CFGCH_BAND1_5G, c::CFGCH_BAND0_5G),
            Band::G6 => (c::CFGCH_BAND1_6G, c::CFGCH_BAND0_6G),
        };
        let clear = c::RR_CFGCH_BAND1 | c::RR_CFGCH_BAND0 | c::RR_CFGCH_CH;
        let set = put(c::RR_CFGCH_CH, n as u32) | put(c::RR_CFGCH_BAND1, b1) | put(c::RR_CFGCH_BAND0, b0);
        let mut idx = 0;
        for path in [RfPath::A, RfPath::B] {
            for addr in [c::RR_CFGCH, c::RR_CFGCH_V1] {
                self.prog.push(Act::RfRead(path, addr, c::RFREG_MASK));
                self.prog.push(Act::RfKept { path, addr, mask: c::RFREG_MASK, idx, clear, set });
                self.prog.push(Act::Sleep(RF_CH_SETTLE_US));
                idx += 1;
            }
        }
    }

    /// _ctrl_bw and _rxbb_bw (kpath = both paths).
    fn rf_bw_list(&mut self) {
        let bw = self.ch.bw;
        let (cfg, bw0, bw1) = match bw {
            Bw::B20 => (c::CFGCH_BW_20M, 0x3, 0xf),
            Bw::B40 => (c::CFGCH_BW_40M, 0x3, 0xf),
            Bw::B80 => (c::CFGCH_BW_80M, 0x2, 0xd),
            Bw::B160 => (c::CFGCH_BW_160M, 0x1, 0xb),
        };
        let mut idx = 0;
        for (p, path) in [RfPath::A, RfPath::B].into_iter().enumerate() {
            for addr in [c::RR_CFGCH, c::RR_CFGCH_V1] {
                self.prog.push(Act::RfRead(path, addr, c::RFREG_MASK));
                self.bb(c::R_P0_CFCH_BW0 | (p as u32) << 8, c::B_P0_CFCH_BW0, bw0);
                self.bb(c::R_P0_CFCH_BW1 | (p as u32) << 8, c::B_P0_CFCH_BW1, bw1);
                self.prog.push(Act::RfKept { path, addr, mask: c::RFREG_MASK, idx, clear: c::RR_CFGCH_BW, set: put(c::RR_CFGCH_BW, cfg) });
                idx += 1;
            }
            if path == RfPath::B && self.inputs.cut == CHIP_CAV {
                self.prog.push(Act::Rf(RfPath::B, c::RR_RSV1, c::RR_RSV1_RST, 0x0));
                self.prog.push(Act::RfRead(RfPath::A, c::RR_CFGCH, c::RFREG_MASK));
                self.prog.push(Act::Rf(RfPath::B, c::RR_APK, c::RR_APK_MOD, 0x3));
                self.prog.push(Act::RfKept { path: RfPath::B, addr: c::RR_CFGCH, mask: c::RFREG_MASK, idx, clear: 0, set: 0 });
                self.prog.push(Act::Sleep(RF_CH_SETTLE_US));
                self.prog.push(Act::Rf(RfPath::B, c::RR_RSV1, c::RR_RSV1_RST, 0x1));
            }
        }
        let rxbb = match bw { Bw::B20 => 0x1b, Bw::B40 => 0x13, Bw::B80 => 0xb, Bw::B160 => 0x3 };
        for path in [RfPath::A, RfPath::B] {
            self.prog.push(Act::Rf(path, c::RR_LUTWE2, c::RR_LUTWE2_RTXBW, 0x1));
            self.prog.push(Act::Rf(path, c::RR_LUTWA, c::RR_LUTWA_M2, 0xa));
            self.prog.push(Act::Rf(path, c::RR_LUTWD0, c::RR_LUTWD0_LB, rxbb));
            self.prog.push(Act::Rf(path, c::RR_LUTWE2, c::RR_LUTWE2_RTXBW, 0x0));
            self.prog.push(Act::Rf(path, c::RR_RXBB2, c::RR_RXBB2_EBW, if bw == Bw::B160 { 0x0 } else { 0x2 }));
        }
    }

    fn exit_list(&mut self) {
        // rtw89_mac_cfg_ppdu_status_ax(true).
        self.prog.push(Act::CmacGuard(2));
        self.prog.push(Act::MacWrite(c::R_AX_PPDU_STAT, crate::start::PPDU_STAT_ON));
        self.prog.push(Act::Mac(c::R_AX_HW_RPT_FWD, c::B_AX_FWD_PPDU_STAT_MASK, c::RTW89_PRPT_DEST_HOST));
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_RST, 0x0);
        self.bb(c::R_UPD_P0, c::B_UPD_P0_EN, 1);
        self.tssi_cont_en(true);
        self.bb_reset_en(true);
        // rtw89_mac_resume_sch_tx_v1.
        self.prog.push(Act::CmacGuard(1));
        self.prog.push(Act::Mac(c::R_AX_CTN_DRV_TXEN, c::B_AX_CTN_TXEN_ALL_MASK_V1, self.report.tx_en));
    }

    /// rtw89_core_rfk_record(start): RR_CFGCH, RR_VCO and RR_SYNFB of each
    /// path, read for Linux's debug record.
    fn record_list(&mut self) {
        for path in [RfPath::A, RfPath::B] {
            self.prog.push(Act::RfRead(path, c::RR_CFGCH, c::RR_CFGCH_BAND0 | c::RR_CFGCH_CH));
            self.prog.push(Act::RfRead(path, c::RR_VCO, c::RR_VCO_SEL | c::RR_VCO_STS));
            self.prog.push(Act::RfRead(path, c::RR_SYNFB, c::RFREG_MASK));
        }
    }

    /// The list is through: queue the next one.
    fn next(&mut self) {
        let after = self.phase;
        if after == Phase::Enter { self.report.tx_en = self.prog.kept(0); }
        self.prog.clear();
        self.phase = match after {
            Phase::Start => { self.enter_list(); Phase::Enter }
            Phase::Enter => { self.mac_list(); Phase::Mac }
            Phase::Mac => { self.bb_ch_list(); Phase::BbCh }
            Phase::BbCh => { self.bb_bw_list(); Phase::BbBw }
            Phase::BbBw => { self.bb_spur_list(); Phase::BbSpur }
            Phase::BbSpur => { self.bb_tail_list(); Phase::BbTail }
            Phase::BbTail => { self.bb_reset_list(); Phase::BbReset }
            Phase::BbReset => { self.rf_ch_list(); Phase::RfCh }
            Phase::RfCh => { self.rf_bw_list(); Phase::RfBw }
            // __rtw89_set_channel: chip->ops->set_txpwr after set_channel.
            Phase::RfBw => {
                self.report.txpwr_refused = txpwr::push_set_txpwr(&mut self.prog, &self.ch, &self.plan);
                self.txpwr = Some(self.plan);
                Phase::Txpwr
            }
            Phase::Txpwr => { self.exit_list(); Phase::Exit }
            Phase::Exit => {
                // __rtw89_set_channel: rtw89_chip_rfk_band_changed when the
                // entity was not active or the band changed;
                // rtw8852c_tssi_scan returns at once unless both paths are
                // in TSSI mode.
                let changed = self.state.band != Some(self.ch.band);
                self.state.band = Some(self.ch.band);
                if changed && self.state.rfk.is_tssi_mode[0] && self.state.rfk.is_tssi_mode[1] {
                    self.report.tssi_scan = true;
                    self.tssi_lists(0, true)
                } else {
                    self.after_band_changed()
                }
            }
            Phase::TssiScan(n) if n < 2 => self.tssi_lists(n + 1, true),
            Phase::TssiScan(_) => self.after_band_changed(),
            Phase::Record => {
                self.rfk = Some(Rfk::rx_dck(self.inputs.avg_thermal, self.state.rfk));
                Phase::RxDck
            }
            Phase::RxDck => {
                self.iqk = Some(Iqk::new(&self.ch, self.state.iqk, self.state.mcc.table_idx));
                Phase::Iqk
            }
            // rtw8852c_rfk_channel: IQK, TSSI, DPK.
            Phase::Iqk => self.tssi_lists(0, false),
            Phase::Tssi(n) if n < 2 => self.tssi_lists(n + 1, false),
            Phase::Tssi(_) => {
                self.report.tssi_done = true;
                self.dpk = Some(Dpk::new(&self.ch, self.state.dpk, self.state.rfk, self.inputs.avg_thermal, self.inputs.cut));
                Phase::Dpk
            }
            Phase::Dpk => Phase::Notify,
            Phase::Notify | Phase::Done => Phase::Done,
        };
    }

    /// rtw8852c_tssi (`scan` false) or rtw8852c_tssi_scan (`scan` true),
    /// list `n`: 0 = _tssi_disable and path A, 1 = path B, 2 =
    /// _tssi_enable and _tssi_set_efuse_to_de.
    fn tssi_lists(&mut self, n: u8, scan: bool) -> Phase {
        match n {
            0 => {
                tssi::push_disable(&mut self.prog);
                self.state.rfk.is_tssi_mode = [false; 2];
                tssi::push_path(&mut self.prog, &self.ch, &self.tmeter, 0, scan);
            }
            1 => tssi::push_path(&mut self.prog, &self.ch, &self.tmeter, 1, scan),
            _ => {
                tssi::push_enable(&mut self.prog);
                self.state.tssi.base_thermal = self.inputs.avg_thermal;
                self.state.rfk.is_tssi_mode = [true; 2];
                self.tssi_efuse_to_de();
            }
        }
        if scan { Phase::TssiScan(n) } else { Phase::Tssi(n) }
    }

    /// After the band-changed hook: the calibrations when asked.
    fn after_band_changed(&mut self) -> Phase {
        if self.calibrate {
            self.state.mcc.get_ch_info(&self.ch);
            self.record_list();
            Phase::Record
        } else {
            Phase::Done
        }
    }

    fn fold_prog(&mut self) {
        self.report.cmac_off = self.prog.cmac_off;
        self.report.rf_busy_timeouts = self.prog.rf_busy_timeouts
            + self.iqk.as_ref().map_or(0, |i| i.prog_rf_busy())
            + self.dpk.as_ref().map_or(0, |d| d.prog_rf_busy())
            + self.rfk.as_ref().map_or(0, |r| r.state.rf_busy_timeouts.saturating_sub(self.state.rfk.rf_busy_timeouts));
        self.report.ops = self.prog.ops;
        let (it, il) = self.iqk.as_ref().map_or((0, None), |i| i.timeouts());
        let (dt, dl) = self.dpk.as_ref().map_or((0, None), |d| d.timeouts());
        self.report.timeouts = self.prog.timeouts + it + dt;
        self.report.last_timeout = dl.or(il).or(self.prog.last_timeout);
    }

    /// Runs until the next wait or the end of a part. The link is used
    /// only at the end (`Stage::Notify`).
    pub fn advance(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, link: &mut Link, now_us: u64) -> Result<Step, Error> {
        let step = self.advance_inner(m, dma, link, now_us);
        self.fold_prog();
        step
    }

    fn advance_inner(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, link: &mut Link, now_us: u64) -> Result<Step, Error> {
        match self.phase {
            Phase::Done => return Ok(Step::Done),
            Phase::RxDck => {
                let r = self.rfk.as_mut().expect("rx dck running");
                match r.advance(m, now_us) {
                    RfkStep::More { wait_us } => return Ok(Step::More { wait_us }),
                    RfkStep::Done => {
                        self.state.rfk = r.state;
                        self.report.rx_dck_done = true;
                    }
                }
            }
            Phase::Iqk => {
                let q = self.iqk.as_mut().expect("iqk running");
                match q.advance(m, now_us) {
                    iqk::IqkStep::More { wait_us } => return Ok(Step::More { wait_us }),
                    iqk::IqkStep::Done => {
                        self.state.iqk = q.state;
                        self.report.iqk_done = true;
                    }
                }
            }
            Phase::Dpk => {
                let d = self.dpk.as_mut().expect("dpk running");
                match d.advance(m, now_us) {
                    DpkStep::More { wait_us } => return Ok(Step::More { wait_us }),
                    DpkStep::Done => {
                        self.state.dpk = d.state;
                        self.state.rfk = d.rfk_state;
                        self.report.dpk_done = true;
                        self.report.dpk_rx_dck = d.rx_dck_ran;
                    }
                }
            }
            Phase::Notify => {
                let p = rf_ntfy_mcc_packet(&self.state.mcc, link.seq);
                match link.send(m, dma, now_us, &p) {
                    Ok(true) => self.report.h2c_sent += 1,
                    Ok(false) => return Ok(Step::More { wait_us: RING_POLL_US }),
                    Err(LinkError::Stalled) => return Err(Error::RingStalled),
                    Err(LinkError::Ring(e)) => return Err(Error::Ring(e)),
                }
            }
            _ => match self.prog.run(m, now_us) {
                Run::Wait(us) => return Ok(Step::More { wait_us: us }),
                Run::Empty => {}
            },
        }
        self.next();
        Ok(if self.phase == Phase::Done { Step::Done } else { Step::More { wait_us: 0 } })
    }
}

/// rtw8852c_ctrl_tx_path_tmac's twelve path registers for a TX path;
/// `None` for a bitmap Linux refuses (it warns and writes nothing more).
pub fn path_com(tx: u8) -> Option<[(u32, u32); 12]> {
    let (p0, p1, p2, p7, p8) = match tx {
        RF_A => (c::AX_PATH_COM0_PATHA, c::AX_PATH_COM1_PATHA, c::AX_PATH_COM2_PATHA, c::AX_PATH_COM7_PATHA, c::AX_PATH_COM8_PATHA),
        RF_B => (c::AX_PATH_COM0_PATHB, c::AX_PATH_COM1_PATHB, c::AX_PATH_COM2_PATHB, c::AX_PATH_COM7_PATHB, c::AX_PATH_COM8_PATHB),
        RF_AB => (c::AX_PATH_COM0_PATHAB, c::AX_PATH_COM1_PATHAB, c::AX_PATH_COM2_PATHAB, c::AX_PATH_COM7_PATHAB, c::AX_PATH_COM8_PATHAB),
        _ => return None,
    };
    Some([
        (c::R_AX_PATH_COM0, p0), (c::R_AX_PATH_COM1, p1), (c::R_AX_PATH_COM2, p2),
        (c::R_AX_PATH_COM3, c::AX_PATH_COM3_DFVAL), (c::R_AX_PATH_COM4, c::AX_PATH_COM4_DFVAL),
        (c::R_AX_PATH_COM5, c::AX_PATH_COM5_DFVAL), (c::R_AX_PATH_COM6, c::AX_PATH_COM6_DFVAL),
        (c::R_AX_PATH_COM7, p7), (c::R_AX_PATH_COM8, p8),
        (c::R_AX_PATH_COM9, c::AX_PATH_COM9_DFVAL), (c::R_AX_PATH_COM10, c::AX_PATH_COM10_DFVAL),
        (c::R_AX_PATH_COM11, c::AX_PATH_COM11_DFVAL),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_arithmetic() {
        assert_eq!(div_round_down(-7, 4), (-2, 1));
        assert_eq!(div_round_down(7, 4), (1, 3));
        assert_eq!(div_round_closest(5, 4), 1);
        assert_eq!(div_round_closest(-5, 4), -1);
        assert_eq!(sco_inv(2412), 109);
        assert_eq!(sco_inv(5210), 50);
        assert_eq!(TSSI_DE_MASK, 0x3ff << 12);
    }
}
