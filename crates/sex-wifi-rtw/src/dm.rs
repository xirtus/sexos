// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The PHY "dm init": what Linux rtw89 `rtw89_phy_dm_init` (phy.c) does for
//! the RTL8852C once the BB and RF tables are in, in its order. `Part` is
//! that order: register writes, a few reads, the crystal capacitance
//! through XTAL SI, the thermal meter and the factory trims through the RF
//! registers (`rf`), the RF calibrations (`rfk`) and the TX/RX path setup.
//!
//! One part is not this module's and stops `Dm::advance` with
//! `DmStep::Gate`: the NCTL table (`phy::Nctl`, run by the caller, which
//! owns the table scratch). The caller passes the gate with `Dm::pass`.
//!
//! Where a part depends on the channel (the DIG reset, the BT-shared RX
//! setting of the TX/RX path setup) it takes what Linux has on a first
//! start: the default channel, 2.4 GHz channel 1, 20 MHz.
//!
//! Linux calls that do nothing on this chip are not parts:
//! `rtw89_phy_diag_init` (software state), `rtw89_phy_nhm_setting_init`
//! (`support_noise` is false), `rtw89_phy_bb_wrap_init` and
//! `rtw89_phy_ch_info_init` (NULL on 802.11ax), `rtw89_phy_ul_tb_info_init`
//! (`ul_tb_waveform_ctrl` is false), `rtw89_phy_antdiv_init` / `_set_ant`
//! (antenna diversity is only set on one-path chips), `rtw89_chip_rfe_gpio`
//! and `rtw89_chip_rfk_hw_init` (NULL).
//!
//! `rtw8852c_init_txpwr_unit` is also here (`INIT_TXPWR_UNIT`); Linux runs
//! it between the BB table and the BB gain table, and so does `phy::PhyInit`.

use crate::dm_regs as d;
use crate::efuse;
use crate::phy::{RfPath, CR_BASE};
use crate::regs as r;
use crate::rf::{RfIo, RfOp, RfPoll};
use crate::rfk::{Rfk, RfkStep};
use crate::rfk_regs as k;
use crate::seq::{self, s, xtal_read, xtal_write, Op, Progress, Sequence, Step};
use crate::Mmio;

/// The calls of `rtw89_phy_dm_init` that do something on the 8852C, in
/// Linux's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    /// `rtw89_phy_stat_init`: the thermal meter of each path.
    StatInit,
    /// `rtw89_chip_bb_sethw` = `rtw8852c_bb_sethw`.
    BbSethw,
    /// `rtw89_phy_env_monitor_init`: CCX top setting, IFS-CLM thresholds.
    EnvMonitor,
    /// `rtw89_physts_parsing_init`: fail reports off, PHY status IE bitmaps.
    PhystsParsing,
    /// `rtw89_phy_dig_init`: packet-detect thresholds reset.
    DigInit,
    /// `rtw89_phy_cfo_init`: crystal capacitance, digital CFO compensation.
    CfoInit,
    /// `rtw89_phy_edcca_init`.
    EdccaInit,
    /// `rtw89_phy_init_rf_nctl` (`phy::Nctl`). A gate: the caller runs it.
    Nctl,
    /// `rtw89_chip_rfk_init` = `rtw8852c_rfk_init` (`rfk::Rfk`): RCK, DACK,
    /// RX DCK.
    RfkInit,
    /// `rtw89_chip_set_txpwr_ctrl` = `rtw8852c_set_txpwr_ref`.
    TxpwrCtrl,
    /// `rtw89_chip_power_trim`: thermal and PA bias trims from the efuse.
    PowerTrim,
    /// `rtw89_chip_cfg_txrx_path` = `rtw8852c_bb_cfg_txrx_path`.
    CfgTxrxPath,
    Done,
}

impl Part {
    /// The caller's part: `Dm::advance` stops at it.
    pub const fn is_gate(self) -> bool { matches!(self, Part::Nctl) }

    const fn next(self) -> Part {
        match self {
            Part::StatInit => Part::BbSethw,
            Part::BbSethw => Part::EnvMonitor,
            Part::EnvMonitor => Part::PhystsParsing,
            Part::PhystsParsing => Part::DigInit,
            Part::DigInit => Part::CfoInit,
            Part::CfoInit => Part::EdccaInit,
            Part::EdccaInit => Part::Nctl,
            Part::Nctl => Part::RfkInit,
            Part::RfkInit => Part::TxpwrCtrl,
            Part::TxpwrCtrl => Part::PowerTrim,
            Part::PowerTrim => Part::CfgTxrxPath,
            Part::CfgTxrxPath | Part::Done => Part::Done,
        }
    }
}

// ---- table building ----

struct Tab<const N: usize> {
    steps: [Step; N],
    n: usize,
}

impl<const N: usize> Tab<N> {
    const fn new() -> Self { Self { steps: [s("", Op::Sleep(0)); N], n: 0 } }
    const fn push(mut self, name: &'static str, op: Op) -> Self {
        self.steps[self.n] = s(name, op);
        self.n += 1;
        self
    }
    const fn done(self) -> [Step; N] {
        assert!(self.n == N);
        self.steps
    }
}

/// A BB register's BAR offset.
const fn bb(reg: u32) -> u32 { CR_BASE + reg }
/// `value` moved into the field `mask`.
const fn fld(mask: u32, value: u32) -> u32 { (value << mask.trailing_zeros()) & mask }
/// Replace the field `mask` of a BB register with `value`.
const fn bb_field(reg: u32, mask: u32, value: u32) -> Op { Op::Field(bb(reg), mask, fld(mask, value)) }

// ---- rtw8852c_init_txpwr_unit ----

/// rtw8852c_set_txpwr_ul_tb_offset: the 1TX and 2TX bytes for a power
/// offset (2TX is 3 lower, floor -32; both in quarter units).
pub const fn ul_tb_offsets(pw_ofst: i8) -> (u8, u8) {
    let two = if pw_ofst - 3 > -32 { pw_ofst - 3 } else { -32 };
    ((pw_ofst << 2) as u8, (two << 2) as u8)
}

/// rtw89_tssi_bandedge_regs_flat: the 15 sub-bandwidth fields.
const TSSI_BANDEDGE_FLAT: [(u32, u32); 15] = [
    (0xD91C, 0xff000000), (0xD920, 0xff), (0xD920, 0xff00), (0xD920, 0xff0000), (0xD920, 0xff000000),
    (0xD924, 0xff), (0xD924, 0xff00), (0xD914, 0xff000000), (0xD918, 0xff), (0xD918, 0xff00),
    (0xD918, 0xff0000), (0xD918, 0xff000000), (0xD91C, 0xff), (0xD91C, 0xff00), (0xD91C, 0xff0000),
];
/// rtw89_tssi_fastmode_regs_flat.
const TSSI_FASTMODE_FLAT: [(u32, u32); 4] = [(0xD934, 0xff0000), (0xD934, 0xff000000), (0xD938, 0xff), (0xD934, 0xff00)];
/// rtw8852c_init_tssi_ctrl's `ctrl_ini`.
const TSSI_CTRL_INI: [(u32, u32); 6] = [
    (0xD938, 0x00010100), (0xD93C, 0x0500D500), (0xD940, 0x00000500), (0xD944, 0x00000005),
    (0xD94C, 0x00220000), (0xD950, 0x00030000),
];
/// RTW89_TSSI_BANDEDGE_FLAT, and rtw89_8852c_tssi_dbw_table's data for it
/// (all 15 entries are 0).
const TSSI_BANDEDGE_CFG_FLAT: u32 = 0;
const TSSI_DBW_FLAT: u32 = 0;

const TSSI_CTRL_WORDS: usize = ((d::R_AX_TSSI_CTRL_TAIL - d::R_AX_TSSI_CTRL_HEAD) / 4 + 1) as usize;
const TXPWR_UNIT_STEPS: usize = 3 + 8 + TSSI_CTRL_WORDS + 6 + 15 + 1 + 4;

const fn init_txpwr_unit() -> [Step; TXPWR_UNIT_STEPS] {
    let mut t = Tab::new()
        .push("ul power ctrl2", Op::Write(d::R_AX_PWR_UL_CTRL2, 0x07763333))
        .push("coext power ctrl", Op::Write(d::R_AX_PWR_COEXT_CTRL, 0x01ebf000))
        .push("ul power ctrl0", Op::Write(d::R_AX_PWR_UL_CTRL0, 0x0002f8ff));
    // rtw8852c_set_txpwr_ul_tb_offset(0).
    let (one, two) = ul_tb_offsets(0);
    let mut i = 0;
    while i < 4 {
        let m1 = d::B_AX_PWR_UL_TB_1T_V1_MASK << (8 * i);
        let m2 = d::B_AX_PWR_UL_TB_2T_V1_MASK << (8 * i);
        t = t.push("ul tb 1tx offset", Op::Field(d::R_AX_PWR_UL_TB_1T, m1, fld(m1, one as u32)))
            .push("ul tb 2tx offset", Op::Field(d::R_AX_PWR_UL_TB_2T, m2, fld(m2, two as u32)));
        i += 1;
    }
    // rtw8852c_init_tssi_ctrl.
    let mut addr = d::R_AX_TSSI_CTRL_HEAD;
    while addr <= d::R_AX_TSSI_CTRL_TAIL {
        t = t.push("tssi ctrl clear", Op::Write(addr, 0));
        addr += 4;
    }
    let mut i = 0;
    while i < TSSI_CTRL_INI.len() {
        t = t.push("tssi ctrl init", Op::Write(TSSI_CTRL_INI[i].0, TSSI_CTRL_INI[i].1));
        i += 1;
    }
    // rtw89_phy_tssi_ctrl_set_bandedge_cfg(RTW89_TSSI_BANDEDGE_FLAT).
    let mut i = 0;
    while i < TSSI_BANDEDGE_FLAT.len() {
        let (reg, mask) = TSSI_BANDEDGE_FLAT[i];
        t = t.push("tssi bandedge", Op::Field(reg, mask, fld(mask, TSSI_DBW_FLAT)));
        i += 1;
    }
    t = t.push("tssi bandedge cfg", Op::Field(d::R_AX_BANDEDGE_CFG, d::B_AX_BANDEDGE_CFG_IDX_MASK,
        fld(d::B_AX_BANDEDGE_CFG_IDX_MASK, TSSI_BANDEDGE_CFG_FLAT)));
    let mut i = 0;
    while i < TSSI_FASTMODE_FLAT.len() {
        let (reg, mask) = TSSI_FASTMODE_FLAT[i];
        t = t.push("tssi fast mode", Op::Field(reg, mask, fld(mask, TSSI_DBW_FLAT)));
        i += 1;
    }
    t.done()
}

/// rtw8852c_init_txpwr_unit for PHY 0 / MAC 0: the UL power controls, the
/// UL trigger-based offsets (0), and the TSSI control block with the flat
/// band-edge setting. MAC registers, plain writes.
pub static INIT_TXPWR_UNIT: [Step; TXPWR_UNIT_STEPS] = init_txpwr_unit();

// ---- rtw8852c_bb_sethw ----

const MACID_LMT_WORDS: usize = ((d::R_AX_PWR_MACID_LMT_TABLE127 - d::R_AX_PWR_MACID_LMT_TABLE0) / 4 + 1) as usize;
const BB_SETHW_STEPS: usize = 2 + MACID_LMT_WORDS + 10 + 4 + 16 + 6;
/// Per-path bases of the RFE pin registers (TRSW at +0x68, RFM at +0x94).
const PATH_CR: [u32; 2] = [0x5800, 0x7800];

/// rtw8852c_bb_gpio_trsw: the two-bit TRSW field for one (TX path enable,
/// TRSW TX, TRSW RX) combination.
const fn gpio_trsw(path: usize, tx_path_en: u32, trsw_tx: u32, trsw_rx: u32, trsw: u32, trsw_b: u32) -> Op {
    let ofst = 16 + (tx_path_en * 4 + trsw_tx * 2 + trsw_rx) * 2;
    let val = fld(d::B_P0_TRSW_A, trsw) | fld(d::B_P0_TRSW_B, trsw_b);
    Op::Field(bb(PATH_CR[path] | 0x68), (d::B_P0_TRSW_A | d::B_P0_TRSW_B) << ofst, val << ofst)
}

/// rtw8852c_bb_gpio_rfm: source 0/1/2 = PAPE/TRSW/LNAON, one byte each.
const fn gpio_rfm(path: usize, src: u32, dis_tx_gnt_wl: u32, active_tx_opt: u32, act_bt_en: u32, out: u32) -> Op {
    let ofst = 8 * src;
    let val = fld(d::B_P0_RFM_DIS_WL, dis_tx_gnt_wl) | fld(d::B_P0_RFM_TX_OPT, active_tx_opt)
        | fld(d::B_P0_RFM_BT_EN, act_bt_en) | fld(d::B_P0_RFM_OUT, out);
    Op::Field(bb(PATH_CR[path] | 0x94), 0xff << ofst, val << ofst)
}

const fn bb_sethw() -> [Step; BB_SETHW_STEPS] {
    let mut t = Tab::new()
        .push("evm report", Op::Set(bb(d::R_DBCC_80P80_SEL_EVM_RPT), d::B_DBCC_80P80_SEL_EVM_RPT_EN))
        .push("evm report 2", Op::Set(bb(d::R_DBCC_80P80_SEL_EVM_RPT2), d::B_DBCC_80P80_SEL_EVM_RPT2_EN));
    // rtw8852c_bb_macid_ctrl_init.
    let mut addr = d::R_AX_PWR_MACID_LMT_TABLE0;
    while addr <= d::R_AX_PWR_MACID_LMT_TABLE127 {
        t = t.push("macid power limit clear", Op::Write(addr, 0));
        addr += 4;
    }
    // rtw8852c_bb_gpio_init.
    let mut p = 0;
    while p < 2 {
        let base = PATH_CR[p];
        t = t.push("trsw a", Op::Set(bb(base | 0x68), d::B_P0_TRSW_A))
            .push("trsw x", Op::Clear(bb(base | 0x68), d::B_P0_TRSW_X))
            .push("trsw so", Op::Clear(bb(base | 0x68), d::B_P0_TRSW_SO_A2))
            .push("rfe pins 0", Op::Write(bb(base | 0x80), 0x77777777))
            .push("rfe pins 1", Op::Write(bb(base | 0x84), 0x77777777));
        p += 1;
    }
    t = t.push("rfe enable", Op::Write(bb(d::R_RFE_E_A2), 0xffffffff))
        .push("rfe output select", Op::Write(bb(d::R_RFE_O_SEL_A2), 0))
        .push("rfe select 0", Op::Write(bb(d::R_RFE_SEL0_A2), 0))
        .push("rfe select 32", Op::Write(bb(d::R_RFE_SEL32_A2), 0));
    let mut p = 0;
    while p < 2 {
        // (tx_path_en, trsw_tx, trsw_rx) counts 0..8; "TRSW TX and RX both 0"
        // drives TRSW_B, every other combination TRSW.
        let mut combo = 0;
        while combo < 8 {
            let (trsw, trsw_b) = if combo & 3 == 0 { (0, 1) } else { (1, 0) };
            t = t.push("trsw map", gpio_trsw(p, combo >> 2, (combo >> 1) & 1, combo & 1, trsw, trsw_b));
            combo += 1;
        }
        p += 1;
    }
    let mut p = 0;
    while p < 2 {
        t = t.push("rfm pape", gpio_rfm(p, 0, 0, 0, 0, 0x0))
            .push("rfm trsw", gpio_rfm(p, 1, 0, 0, 0, 0x4))
            .push("rfm lnaon", gpio_rfm(p, 2, 0, 0, 0, 0x8));
        p += 1;
    }
    t.done()
}

/// rtw8852c_bb_sethw's writes: EVM report enables, the 128 per-MACID power
/// limit words cleared, the RFE pin maps (TRSW and RFM). Its two reads
/// (the RPL bias bases) follow in `Dm`.
pub static BB_SETHW: [Step; BB_SETHW_STEPS] = bb_sethw();

// ---- rtw89_phy_env_monitor_init ----

/// RTW89_CCX_32_US, the unit rtw89_phy_ccx_top_setting_init selects.
pub const CCX_UNIT_IDX: u32 = 3;
/// RTW89_CCX_EDCCA_BW20_0.
const CCX_EDCCA_BW20_0: u32 = 0;

/// The IFS-CLM thresholds (low, high) of the four regions for
/// RTW89_IFS_CLM_INIT: high[0] = 64 us, each next one 4 times longer,
/// low[i] = high[i-1] + 1, all in CCX units of `4 << unit_idx` us.
pub const fn ifs_clm_thresholds(unit_idx: u32) -> ([u16; 4], [u16; 4]) {
    let shift = d::CCX_US_BASE_RATIO.trailing_zeros() + unit_idx;
    let mut low = [0u16; 4];
    let mut high = [0u16; 4];
    let mut us = d::IFS_CLM_TH0_UPPER;
    high[0] = (us >> shift) as u16;
    let mut i = 1;
    while i < 4 {
        low[i] = high[i - 1] + 1;
        us *= d::IFS_CLM_TH_MUL;
        high[i] = (us >> shift) as u16;
        i += 1;
    }
    (low, high)
}
pub const IFS_CLM_TH: ([u16; 4], [u16; 4]) = ifs_clm_thresholds(CCX_UNIT_IDX);

const IFS_T: [(u32, u32, u32, u32); 4] = [
    (d::R_IFS_T1, d::B_IFS_T1_TH_LOW_MSK, d::B_IFS_T1_TH_HIGH_MSK, d::B_IFS_T1_EN_MSK),
    (d::R_IFS_T2, d::B_IFS_T2_TH_LOW_MSK, d::B_IFS_T2_TH_HIGH_MSK, d::B_IFS_T2_EN_MSK),
    (d::R_IFS_T3, d::B_IFS_T3_TH_LOW_MSK, d::B_IFS_T3_TH_HIGH_MSK, d::B_IFS_T3_EN_MSK),
    (d::R_IFS_T4, d::B_IFS_T4_TH_LOW_MSK, d::B_IFS_T4_TH_HIGH_MSK, d::B_IFS_T4_EN_MSK),
];

const fn env_monitor() -> [Step; 17] {
    // rtw89_phy_ccx_top_setting_init.
    let mut t = Tab::new()
        .push("ccx enable", bb_field(d::R_CCX, d::B_CCX_EN_MSK, 1))
        .push("ccx trigger option", bb_field(d::R_CCX, d::B_CCX_TRIG_OPT_MSK, 1))
        .push("ccx measurement trigger", bb_field(d::R_CCX, d::B_MEASUREMENT_TRIG_MSK, 1))
        .push("ccx edcca option", bb_field(d::R_CCX, d::B_CCX_EDCCA_OPT_MSK, CCX_EDCCA_BW20_0));
    // rtw89_phy_ifs_clm_setting_init: thresholds (rtw89_phy_ifs_clm_set_th_reg), then the enables.
    let mut i = 0;
    while i < 4 {
        t = t.push("ifs low threshold", bb_field(IFS_T[i].0, IFS_T[i].1, IFS_CLM_TH.0[i] as u32));
        i += 1;
    }
    let mut i = 0;
    while i < 4 {
        t = t.push("ifs high threshold", bb_field(IFS_T[i].0, IFS_T[i].2, IFS_CLM_TH.1[i] as u32));
        i += 1;
    }
    t = t.push("ifs collect enable", bb_field(d::R_IFS_COUNTER, d::B_IFS_COLLECT_EN, 1));
    let mut i = 0;
    while i < 4 {
        t = t.push("ifs region enable", bb_field(IFS_T[i].0, IFS_T[i].3, 1));
        i += 1;
    }
    t.done()
}

/// rtw89_phy_env_monitor_init for PHY 0.
pub static ENV_MONITOR: [Step; 17] = env_monitor();

// ---- rtw89_physts_parsing_init ----

/// enum rtw89_phy_status_bitmap: the IE bitmap pages. Page 9 is reserved
/// and page 16 (EHT) does not exist on 802.11ax chips.
pub const PHYSTS_PAGES: u32 = 17;
const PHYSTS_RSVD_9: u32 = 9;
const PHYSTS_HE_MU: u32 = 6;
const PHYSTS_VHT_MU: u32 = 7;
const PHYSTS_TRIG_BASE_PPDU: u32 = 10;
const PHYSTS_CCK_PKT: u32 = 11;
const PHYSTS_HT_PKT: u32 = 13;
const PHYSTS_EHT_PKT: u32 = 16;
/// IE numbers (bit positions in a page's bitmap).
const IE01_CMN_OFDM: u32 = 1 << 1;
const IE04_TO_07_CMN_EXT_PATH: u32 = 0xf << 4;
const IE13_DL_MU_DEF: u32 = 1 << 13;
const IE20_DBG_OFDM_FD_USER_SEG_0: u32 = 1 << 20;

/// A page's bitmap register (BB-relative), or `None` for a page the chip
/// does not have. Pages above the reserved one sit one slot lower.
pub const fn physts_bitmap_reg(page: u32) -> Option<u32> {
    if page >= PHYSTS_PAGES || page == PHYSTS_RSVD_9 || page == PHYSTS_EHT_PKT { return None; }
    let slot = if page > PHYSTS_RSVD_9 { page - 1 } else { page };
    Some(d::R_PHY_STS_BITMAP_SEARCH_FAIL + (slot << 2))
}

/// What the init does to a page's bitmap (not in monitor mode): (bits
/// set, bits cleared).
pub const fn physts_bitmap_change(page: u32) -> (u32, u32) {
    if page == PHYSTS_HE_MU || page == PHYSTS_VHT_MU { return (IE13_DL_MU_DEF, 0); }
    if page == PHYSTS_TRIG_BASE_PPDU { return (IE13_DL_MU_DEF | IE01_CMN_OFDM, 0); }
    if page >= PHYSTS_CCK_PKT {
        let set = if page == PHYSTS_CCK_PKT { IE01_CMN_OFDM } else if page >= PHYSTS_HT_PKT { IE20_DBG_OFDM_FD_USER_SEG_0 } else { 0 };
        return (set, IE04_TO_07_CMN_EXT_PATH);
    }
    (0, 0)
}

const fn physts_parsing() -> [Step; 17] {
    // rtw89_physts_enable_fail_report(false).
    let mut t = Tab::new()
        .push("no status on fail", Op::Set(bb(d::R_PLCP_HISTOGRAM), d::B_STS_DIS_TRIG_BY_FAIL))
        .push("no status on break", Op::Set(bb(d::R_PLCP_HISTOGRAM), d::B_STS_DIS_TRIG_BY_BRK));
    let mut page = 0;
    while page < PHYSTS_PAGES {
        if let Some(reg) = physts_bitmap_reg(page) {
            // One read and one write per page, also when nothing changes.
            let (set, clear) = physts_bitmap_change(page);
            t = t.push("phy status ie bitmap", Op::Field(bb(reg), set | clear, set));
        }
        page += 1;
    }
    t.done()
}

/// rtw89_physts_parsing_init for PHY 0, not in monitor mode.
pub static PHYSTS_PARSING: [Step; 17] = physts_parsing();

// ---- rtw89_phy_dig_init ----

/// `rssi_nolink`, the RSSI rtw89_phy_dig_reset passes.
pub const DIG_RSSI_NOLINK: u8 = 22;
const DIG_PD_LOW_TH_OFFSET: u8 = 16;
const DIG_IGI_MAX_PERFORMANCE: u8 = 0x5a;
const DIG_DYNAMIC_IGI_MIN: u8 = 0x20;
const DIG_FA_TH_NOLINK: [u16; 4] = [196, 352, 440, 528];
const DIG_IGI_RSSI_TH: [u8; 5] = [68, 84, 90, 98, 104];

/// rtw89_phy_dig_cal_under_region on an 802.11ax chip: the offset below
/// the RSSI at which packet detection sits, for a channel width's
/// compensation value (`PD_TH_BW*_CMP_VAL`).
pub const fn dig_under_region(pd_low_th_ofst: u8, bw_cmp: u8) -> u8 { pd_low_th_ofst + d::PD_TH_SB_FLTR_CMP_VAL + bw_cmp }

/// The CCK packet-detect lower bound rtw89_phy_dig_dyn_pd_th writes (an
/// 8-bit two's-complement field): max(min(rssi, igi_rssi) - under, -18) - 110.
pub const fn dig_cck_pd_low(rssi: u8, igi_rssi: u8, under_region: u8) -> u8 {
    let final_rssi = if rssi < igi_rssi { rssi } else { igi_rssi };
    let th = (final_rssi as i32 - under_region as i32) as i8 as i32;
    let th = if th > d::CCKPD_TH_MIN_RSSI { th } else { d::CCKPD_TH_MIN_RSSI };
    (th - d::IGI_RSSI_MAX) as u8
}

/// DIG state as rtw89_phy_dig_reset leaves it on a first start with
/// nothing associated and Linux's default channel (2.4 GHz channel 1,
/// 20 MHz). The dynamic part (`rtw89_phy_dig`) is not implemented; these
/// are its inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dig {
    /// Not written by the reset: 0 until the first DIG run.
    pub igi_rssi: u8,
    pub dyn_igi_max: u8,
    pub dyn_igi_min: u8,
    pub dyn_pd_th_max: u8,
    pub pd_low_th_ofst: u8,
    /// The OFDM packet-detect lower bound last written (`bak_dig`).
    pub pd_low: u8,
    /// The CCK packet-detect lower bound last written.
    pub cck_pd_low: u8,
    pub fa_th: [u16; 4],
    pub igi_rssi_th: [u8; 5],
    pub force_gaincode_idx_en: bool,
    pub dyn_pd_th_en: bool,
}

impl Dig {
    pub const fn reset() -> Self {
        let igi_rssi = 0;
        Self {
            igi_rssi, dyn_igi_max: DIG_IGI_MAX_PERFORMANCE, dyn_igi_min: DIG_DYNAMIC_IGI_MIN, dyn_pd_th_max: igi_rssi,
            pd_low_th_ofst: DIG_PD_LOW_TH_OFFSET, pd_low: 0,
            cck_pd_low: dig_cck_pd_low(DIG_RSSI_NOLINK, igi_rssi, dig_under_region(DIG_PD_LOW_TH_OFFSET, d::PD_TH_BW20_CMP_VAL)),
            fa_th: DIG_FA_TH_NOLINK, igi_rssi_th: DIG_IGI_RSSI_TH, force_gaincode_idx_en: false, dyn_pd_th_en: true,
        }
    }
}

const DIG_RESET: Dig = Dig::reset();

/// rtw89_phy_dig_init for PHY 0 on the 8852C (no IGI support, CCK PD
/// support): dynamic PD thresholds off (rtw89_phy_dig_dyn_pd_th with
/// enable = false), then "SDAGC follows PAGC" off.
pub static DIG_INIT: [Step; 8] = Tab::new()
    .push("ofdm pd lower bound", bb_field(d::R_SEG0R_PD, d::B_SEG0R_PD_LOWER_BOUND_MSK, DIG_RESET.pd_low as u32))
    .push("pd spatial reuse off", bb_field(d::R_SEG0R_PD, d::B_SEG0R_PD_SPATIAL_REUSE_EN_MSK, 0))
    .push("cck pd limit off", bb_field(d::R_BMODE_PDTH_EN_V1, d::B_BMODE_PDTH_LIMIT_EN_MSK_V1, 0))
    .push("cck pd lower bound", bb_field(d::R_BMODE_PDTH_V1, d::B_BMODE_PDTH_LOWER_BOUND_MSK_V1, DIG_RESET.cck_pd_low as u32))
    .push("path0 p20 follows pagc off", bb_field(d::R_PATH0_P20_FOLLOW_BY_PAGCUGC_V1, d::B_PATH0_P20_FOLLOW_BY_PAGCUGC_EN_MSK, 0))
    .push("path0 s20 follows pagc off", bb_field(d::R_PATH0_S20_FOLLOW_BY_PAGCUGC_V1, d::B_PATH0_S20_FOLLOW_BY_PAGCUGC_EN_MSK, 0))
    .push("path1 p20 follows pagc off", bb_field(d::R_PATH1_P20_FOLLOW_BY_PAGCUGC_V1, d::B_PATH1_P20_FOLLOW_BY_PAGCUGC_EN_MSK, 0))
    .push("path1 s20 follows pagc off", bb_field(d::R_PATH1_S20_FOLLOW_BY_PAGCUGC_V1, d::B_PATH1_S20_FOLLOW_BY_PAGCUGC_EN_MSK, 0))
    .done();

// ---- rtw89_phy_cfo_init ----

/// Crystal state as rtw89_phy_cfo_init leaves it. CFO tracking
/// (`rtw89_phy_cfo_track`) is not implemented; these are its inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cfo {
    /// The efuse's crystal capacitance, 7 bits.
    pub crystal_cap_default: u8,
    /// What the chip reads back as SC_XI after the write.
    pub crystal_cap: u8,
    pub def_x_cap: u8,
    /// Tracking bounds: default +/- 64, inside 0x01..=0x7f.
    pub x_cap_ub: u8,
    pub x_cap_lb: u8,
    pub x_cap_ofst: i8,
}

impl Cfo {
    pub const fn new(efuse_xtal_cap: u8) -> Self {
        let def = efuse_xtal_cap & d::B_AX_XTAL_SC_MASK;
        let ub = def as i32 + d::CFO_BOUND;
        let lb = def as i32 - d::CFO_BOUND;
        Self {
            crystal_cap_default: def, crystal_cap: def, def_x_cap: def,
            x_cap_ub: if ub < 0x7f { ub as u8 } else { 0x7f }, x_cap_lb: if lb > 1 { lb as u8 } else { 1 }, x_cap_ofst: 0,
        }
    }

    /// rtw89_phy_cfo_set_crystal_cap's bookkeeping after the read-back.
    fn read_back(&mut self, sc_xi: u8) {
        self.crystal_cap = sc_xi;
        self.x_cap_ofst = (sc_xi as i32 - self.def_x_cap as i32) as i8;
    }
}

/// rtw89_dcfo_comp_init on an 802.11ax chip without hardware CFO
/// compensation (`cfo_hw_comp` false): DCFO option valid, weighting 8,
/// DCFO = 1, and the UL CFO field of the MAC's power control cleared.
pub static DCFO_COMP_INIT: [Step; 4] = Tab::new()
    .push("dcfo valid", bb_field(d::R_DCFO_OPT, d::B_DCFO_OPT_EN, 1))
    .push("dcfo weighting", bb_field(d::R_DCFO_WEIGHT, d::B_DCFO_WEIGHT_MSK, 8))
    .push("dcfo", bb_field(d::R_DCFO, d::B_DCFO, 1))
    .push("ul cfo off", Op::Clear(d::R_AX_PWR_UL_CTRL2, d::B_AX_PWR_UL_CFO_MASK))
    .done();

// ---- rtw89_phy_edcca_init ----

pub static EDCCA_INIT: [Step; 1] = Tab::new()
    .push("tx collision t2r state", bb_field(d::R_TX_COLLISION_T2R_ST, d::B_TX_COLLISION_T2R_ST_M, 0x29))
    .done();

// ---- rtw8852c_set_txpwr_ref ----

/// rtw8852c_bb_cal_txpwr_ref: the 27-bit reference word (TSSI offset code
/// 26:18, power code 17:9, reference 8:0) for a reference power and a
/// per-path decrease.
pub const fn txpwr_ref_word(reference: i16, pwr_ofst_decrease: u16) -> u32 {
    const BASE_CW_0DB: i32 = 0x27;
    const TSSI_16DBM_CW: i32 = 0x12c;
    let pwr_s10_3 = (((reference as i32) << 1) + (BASE_CW_0DB << 3) - pwr_ofst_decrease as i32) as i16;
    let bb_pwr_cw = pwr_s10_3 as u32 & 0x7;
    let rf = ((pwr_s10_3 as u32) >> 3) & 0x3f;
    let rf_pwr_cw = if rf < 15 { 15 } else if rf > 63 { 63 } else { rf };
    let pwr_cw = rf_pwr_cw << 3 | bb_pwr_cw;
    let tssi_ofst_cw = ((TSSI_16DBM_CW + ((reference as i32) << 1) - (16 << 3)) as i16 as i32 as u32)
        .wrapping_sub(pwr_ofst_decrease as u32);
    (tssi_ofst_cw << 18) | (pwr_cw << 9) | (reference as u32 & 0x1ff)
}

const TXPWR_REF_MASK: u32 = 0x7FFFFFF;
const TXPWR_REF_OFDM: u32 = 0x4;
const TXPWR_REF_CCK: u32 = 0x8;
const TXPWR_RATE_CTRL_REF: u32 = 0x3ffff << 10;

/// rtw8852c_set_txpwr_ref(pwr_ofst = 0): the MAC's rate-control reference
/// cleared, then the OFDM and the CCK reference of each path.
pub static TXPWR_REF: [Step; 5] = Tab::new()
    .push("txpwr rate ctrl reference", Op::Field(d::R_AX_PWR_RATE_CTRL, TXPWR_RATE_CTRL_REF, 0))
    .push("path a ofdm reference", bb_field(PATH_CR[0] + TXPWR_REF_OFDM, TXPWR_REF_MASK, txpwr_ref_word(0, 0)))
    .push("path b ofdm reference", bb_field(PATH_CR[1] + TXPWR_REF_OFDM, TXPWR_REF_MASK, txpwr_ref_word(0, 0)))
    .push("path a cck reference", bb_field(PATH_CR[0] + TXPWR_REF_CCK, TXPWR_REF_MASK, txpwr_ref_word(0, 0)))
    .push("path b cck reference", bb_field(PATH_CR[1] + TXPWR_REF_CCK, TXPWR_REF_MASK, txpwr_ref_word(0, 0)))
    .done();

// ---- rtw8852c_bb_cfg_txrx_path ----

/// `hal->antenna_rx`: the RX antenna the firmware's capability report
/// leaves (0 = no limit, RF_A, RF_B).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RxAntenna {
    Both,
    A,
    B,
}

/// What rtw8852c_bb_cfg_txrx_path reads from `rtwdev->hal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RxConfig {
    pub antenna: RxAntenna,
    /// `hal->rx_nss`: receive spatial streams (1 or 2).
    pub nss: u8,
}

impl RxConfig {
    /// A 2x2 card whose firmware does not limit it: both antennas, the
    /// chip's two streams (`rtw8852c_chip_info.rx_nss`).
    pub const CHIP_DEFAULT: Self = Self { antenna: RxAntenna::Both, nss: 2 };
}

/// rtw8852c_ctrl_btg_bt_rx(en = true): the RX settings of a band shared
/// with Bluetooth (2.4 GHz). 11 writes.
const fn ctrl_btg_bt_rx_on<const N: usize>(t: Tab<N>) -> Tab<N> {
    t.push("btg: path0 bt share", bb_field(k::R_PATH0_BT_SHARE_V1, k::B_PATH0_BT_SHARE_V1, 0x1))
        .push("btg: path0 btg path", bb_field(k::R_PATH0_BTG_PATH_V1, k::B_PATH0_BTG_PATH_V1, 0x0))
        .push("btg: path1 lna6 op1db", bb_field(k::R_PATH1_G_LNA6_OP1DB_V1, k::B_PATH1_G_LNA6_OP1DB_V1, 0x20))
        .push("btg: path1 tia0 lna6 op1db", bb_field(k::R_PATH1_G_TIA0_LNA6_OP1DB_V1, k::B_PATH1_G_TIA0_LNA6_OP1DB_V1, 0x30))
        .push("btg: path1 bt share", bb_field(k::R_PATH1_BT_SHARE_V1, k::B_PATH1_BT_SHARE_V1, 0x1))
        .push("btg: path1 btg path", bb_field(k::R_PATH1_BTG_PATH_V1, k::B_PATH1_BTG_PATH_V1, 0x1))
        .push("btg: pmac gnt", bb_field(k::R_PMAC_GNT, k::B_PMAC_GNT_P1, 0x0))
        .push("btg: bt share", bb_field(k::R_CHBW_MOD, k::B_BT_SHARE, 0x1))
        .push("btg: rx ant bt seg0", bb_field(k::R_FC0_BW, k::B_ANT_RX_BT_SEG0, 0x2))
        .push("btg: bt dynamic dc estimate", bb_field(k::R_BT_DYN_DC_EST_EN, k::B_BT_DYN_DC_EST_EN_MSK, 0x1))
        .push("btg: gnt bt weight", bb_field(k::R_GNT_BT_WGT_EN, k::B_GNT_BT_WGT_EN, 0x1))
}

/// rtw8852c_bb_cfg_txrx_path without DBCC, on Linux's default channel
/// (2.4 GHz, so the BT-shared RX setting is on when both paths receive):
/// rtw8852c_bb_cfg_rx_path for the antenna setting (RX antenna maps,
/// stream limits, the TX power reset pulse of each path used, 8 HE users),
/// then the stream limits again for `hal->rx_nss`. 14 steps on one path,
/// 27 on both.
const fn cfg_txrx_path<const N: usize>(rx: RxConfig) -> [Step; N] {
    // (antenna map, "more than one stream")
    let (ant, mimo) = match rx.antenna {
        RxAntenna::A => (1, 0),
        RxAntenna::B => (2, 0),
        RxAntenna::Both => (3, 1),
    };
    let rst0 = k::B_P0_TXPW_RSTB_MANON | k::B_P0_TXPW_RSTB_TSSI;
    let rst1 = k::B_P1_TXPW_RSTB_MANON | k::B_P1_TXPW_RSTB_TSSI;
    let mut t = Tab::new()
        .push("rx antenna seg0", bb_field(k::R_CHBW_MOD, k::B_ANT_RX_SEG0, ant))
        .push("rx 1r cca seg0", bb_field(k::R_FC0_BW, k::B_ANT_RX_1RCCA_SEG0, ant))
        .push("rx 1r cca seg1", bb_field(k::R_FC0_BW, k::B_ANT_RX_1RCCA_SEG1, ant))
        .push("rx ht mcs limit", bb_field(k::R_RXHT_MCS_LIMIT, k::B_RXHT_MCS_LIMIT, mimo))
        .push("rx vht mcs limit", bb_field(k::R_RXVHT_MCS_LIMIT, k::B_RXVHT_MCS_LIMIT, mimo))
        .push("rx he max nss", bb_field(k::R_RXHE, k::B_RXHE_MAX_NSS, mimo))
        .push("rx he tb max nss", bb_field(k::R_RXHE, k::B_RXHETB_MAX_NSS, mimo));
    if matches!(rx.antenna, RxAntenna::Both) { t = ctrl_btg_bt_rx_on(t); }
    if !matches!(rx.antenna, RxAntenna::B) {
        t = t.push("path0 tx power reset", bb_field(k::R_P0_TXPW_RSTB, rst0, 1))
            .push("path0 tx power run", bb_field(k::R_P0_TXPW_RSTB, rst0, 3));
    }
    if !matches!(rx.antenna, RxAntenna::A) {
        t = t.push("path1 tx power reset", bb_field(k::R_P1_TXPW_RSTB, rst1, 1))
            .push("path1 tx power run", bb_field(k::R_P1_TXPW_RSTB, rst1, 3));
    }
    t = t.push("rx he user max", bb_field(k::R_RXHE, k::B_RXHE_USER_MAX, 8));
    // rtw8852c_bb_cfg_txrx_path's own tail: one stream when a single path
    // receives or the firmware allows only one.
    let nss = if matches!(rx.antenna, RxAntenna::Both) && rx.nss != 1 { 1 } else { 0 };
    t.push("rx ht mcs limit (nss)", bb_field(k::R_RXHT_MCS_LIMIT, k::B_RXHT_MCS_LIMIT, nss))
        .push("rx vht mcs limit (nss)", bb_field(k::R_RXVHT_MCS_LIMIT, k::B_RXVHT_MCS_LIMIT, nss))
        .push("rx he max nss (nss)", bb_field(k::R_RXHE, k::B_RXHE_MAX_NSS, nss))
        .push("rx he tb max nss (nss)", bb_field(k::R_RXHE, k::B_RXHETB_MAX_NSS, nss))
        .done()
}

static CFG_TXRX_A: [Step; 14] = cfg_txrx_path(RxConfig { antenna: RxAntenna::A, nss: 1 });
static CFG_TXRX_B: [Step; 14] = cfg_txrx_path(RxConfig { antenna: RxAntenna::B, nss: 1 });
static CFG_TXRX_AB_1SS: [Step; 27] = cfg_txrx_path(RxConfig { antenna: RxAntenna::Both, nss: 1 });
static CFG_TXRX_AB_2SS: [Step; 27] = cfg_txrx_path(RxConfig { antenna: RxAntenna::Both, nss: 2 });

/// The steps of rtw8852c_bb_cfg_txrx_path for a `hal` setting.
pub fn cfg_txrx_path_steps(rx: RxConfig) -> &'static [Step] {
    match (rx.antenna, rx.nss) {
        (RxAntenna::A, _) => &CFG_TXRX_A,
        (RxAntenna::B, _) => &CFG_TXRX_B,
        (RxAntenna::Both, 1) => &CFG_TXRX_AB_1SS,
        (RxAntenna::Both, _) => &CFG_TXRX_AB_2SS,
    }
}

// ---- thermal meter and trims ----

/// Bits of a thermal trim byte from the efuse: sign, a 3-bit value, and
/// "the meter reads 8 off".
const THM_MASK_SIGN: u8 = 1 << 0;
const THM_MASK_3BITS: u8 = 0x7 << 1;
const THM_MASK_VAL8: u8 = 1 << 4;
/// How long the thermal meter takes after its trigger.
pub const THERMAL_SETTLE_US: u32 = 200;

/// rtw8852c_thermal_trim: the RF offset field for a trim byte (sign in
/// bit 3, the 3-bit value below it).
pub const fn thermal_trim_setting(raw: u8) -> u8 { ((raw & THM_MASK_SIGN) << 3) | ((raw & THM_MASK_3BITS) >> 1) }

/// rtw8852c_get_thermal: the meter value corrected by the trim byte's
/// "8 off" flag (`trim` is `None` when the efuse has no thermal trim).
pub const fn thermal_value(meter: u8, trim: Option<u8>) -> u8 {
    match trim {
        Some(t) if t & THM_MASK_VAL8 != 0 => if t & THM_MASK_SIGN != 0 { meter.wrapping_sub(8) } else { meter.wrapping_add(8) },
        _ => meter,
    }
}

/// rtw8852c_pa_bias_trim: (2.4 GHz, 5 GHz) bias from a trim byte.
pub const fn pa_bias(raw: u8) -> (u8, u8) { (raw & 0xf, raw >> 4) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RfStep {
    Write(u32, u32, u32),
    Read(u32, u32),
    Sleep(u32),
}

/// rtw8852c_get_thermal: trigger high, low, high; wait; read the value.
const THERMAL_READ: [RfStep; 5] = [
    RfStep::Write(d::RR_TM, d::RR_TM_TRI, 1),
    RfStep::Write(d::RR_TM, d::RR_TM_TRI, 0),
    RfStep::Write(d::RR_TM, d::RR_TM_TRI, 1),
    RfStep::Sleep(THERMAL_SETTLE_US),
    RfStep::Read(d::RR_TM, d::RR_TM_VAL),
];

const PATHS: [RfPath; 2] = [RfPath::A, RfPath::B];

/// Linux's `ewma_thermal` (4 fraction bits, weight 1/4): the first sample
/// is taken as is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThermalAvg(u32);

impl ThermalAvg {
    pub fn add(&mut self, value: u8) {
        let v = (value as u32) << 4;
        self.0 = if self.0 == 0 { v } else { ((self.0 << 2) - self.0 + v) >> 2 };
    }
    pub fn read(&self) -> u8 { (self.0 >> 4) as u8 }
}

/// What the dm init needs from the efuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inputs {
    /// Crystal capacitance (`efuse::Info::xtal_cap`).
    pub xtal_cap: u8,
    /// Thermal trim bytes of path A and B when the efuse has them
    /// (`efuse::Phycap::thermal_trim_programmed`).
    pub thermal_trim: Option<[u8; 2]>,
    /// PA bias trim bytes when the efuse has them.
    pub pa_bias_trim: Option<[u8; 2]>,
    /// The RX antenna setting (`hal->antenna_rx`, `hal->rx_nss`). Not from
    /// the efuse: Linux takes it from the firmware's capability report at
    /// probe (`phycap::Phycap`, then `with_rx(hal.rx_config())`).
    /// `from_efuse` alone puts the chip's default, which is only right for
    /// a card whose firmware reports two antennas: a fallback for a caller
    /// that has no report.
    pub rx: RxConfig,
}

impl Inputs {
    /// The same inputs with the RX setting of the firmware's capability
    /// report (`phycap::Hal::rx_config`).
    pub fn with_rx(mut self, rx: RxConfig) -> Self { self.rx = rx; self }

    pub fn from_efuse(e: &efuse::Efuse) -> Self {
        Self {
            xtal_cap: e.info.xtal_cap,
            thermal_trim: e.phycap.thermal_trim_programmed.then_some(e.phycap.thermal_trim),
            pa_bias_trim: e.phycap.pa_bias_trim_programmed.then_some(e.phycap.pa_bias_trim),
            rx: RxConfig::CHIP_DEFAULT,
        }
    }
}

/// What the dm init leaves for later stages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// Thermal meter per path: the value read at init, its running average
    /// (`phystat->avg_thermal`) and the highest of the two (`last_thermal_max`).
    pub thermal: [u8; 2],
    pub avg_thermal: [ThermalAvg; 2],
    pub last_thermal_max: u8,
    /// The RPL bias compensation the BB table left, PHY 0 and PHY 1
    /// (`efuse_gain.offset_base`), read in bb_sethw. Used when a channel's
    /// RX gain offsets are set.
    pub rpl_offset_base: [i8; 2],
    pub dig: Dig,
    pub cfo: Cfo,
}

/// Counters for the boot log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// RF operations dropped because SWSI stayed busy (Linux logs and goes
    /// on), the calibrations' included once they are through.
    pub rf_busy_timeouts: u32,
    /// XTAL SI requests the analog block did not answer (Linux warns and goes on).
    pub xtal_timeouts: u32,
    /// The crystal capacitances read back (SC_XO, SC_XI).
    pub sc_xo: u8,
    pub sc_xi: u8,
    /// RF trim writes done (0 when the efuse has no trims).
    pub trim_writes: u32,
}

/// What `Dm::advance` wants next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DmStep {
    /// Call again (after `wait_us` microseconds, or now when 0).
    More { wait_us: u32 },
    /// The sequence stands at a part that is the caller's (`Part::is_gate`).
    /// Run it, then call `pass`.
    Gate(Part),
    Done,
}

/// Runs the dm init one bounded step per call.
pub struct Dm {
    part: Part,
    seq: Sequence,
    /// Step inside an RF or XTAL program, and the path being worked on.
    sub: u8,
    path: u8,
    rf: RfIo,
    rfk: Rfk,
    sleep_until: Option<u64>,
    xtal_deadline: Option<u64>,
    inputs: Inputs,
    pub state: State,
    pub report: Report,
}

enum Sub {
    Wait(u32),
    Done(Option<u32>),
}

impl Dm {
    /// What the dm init was given (efuse values, the RX setting).
    pub fn inputs(&self) -> &Inputs { &self.inputs }

    pub fn new(inputs: Inputs) -> Self {
        Self {
            part: Part::StatInit, seq: Sequence::new(&BB_SETHW), sub: 0, path: 0, rf: RfIo::new(), rfk: Rfk::new([0; 2]),
            sleep_until: None,
            xtal_deadline: None, inputs,
            state: State {
                thermal: [0; 2], avg_thermal: [ThermalAvg::default(); 2], last_thermal_max: 0, rpl_offset_base: [0; 2],
                dig: Dig::reset(), cfo: Cfo::new(inputs.xtal_cap),
            },
            report: Report::default(),
        }
    }

    pub fn part(&self) -> Part { self.part }

    /// The RF calibrations: where they stand (`Rfk::cal`) and what they
    /// left (`Rfk::state`; complete once `part()` is past `Part::RfkInit`).
    pub fn rfk(&self) -> &Rfk { &self.rfk }

    /// The part being run, for a log line.
    pub fn current(&self) -> Option<&'static str> {
        Some(match self.part {
            Part::StatInit => "thermal meter",
            Part::BbSethw | Part::EnvMonitor | Part::PhystsParsing | Part::DigInit | Part::EdccaInit | Part::TxpwrCtrl
            | Part::CfgTxrxPath => return self.seq.current(),
            Part::CfoInit if self.sub < 4 => "crystal capacitance",
            Part::CfoInit => return self.seq.current(),
            Part::Nctl => "nctl table",
            Part::RfkInit => return self.rfk.current(),
            Part::PowerTrim => "power trim",
            Part::Done => return None,
        })
    }

    /// Moves past the gate the sequence stands at. False (and nothing
    /// changes) when it stands anywhere else.
    pub fn pass(&mut self, gate: Part) -> bool {
        if !gate.is_gate() || self.part != gate { return false; }
        self.enter(gate.next());
        true
    }

    fn enter(&mut self, part: Part) {
        self.part = part;
        self.sub = 0;
        self.path = 0;
        self.seq = Sequence::new(match part {
            Part::BbSethw => &BB_SETHW,
            Part::EnvMonitor => &ENV_MONITOR,
            Part::PhystsParsing => &PHYSTS_PARSING,
            Part::DigInit => &DIG_INIT,
            Part::CfoInit => &DCFO_COMP_INIT,
            Part::EdccaInit => &EDCCA_INIT,
            Part::TxpwrCtrl => &TXPWR_REF,
            Part::CfgTxrxPath => cfg_txrx_path_steps(self.inputs.rx),
            _ => &[],
        });
        if part == Part::RfkInit {
            // rtw8852c_rfk_init starts from the thermal averages stat_init left.
            self.rfk = Rfk::new([self.state.avg_thermal[0].read(), self.state.avg_thermal[1].read()]);
        }
    }

    fn rf_step(&mut self, m: &mut impl Mmio, now_us: u64, path: RfPath, step: RfStep) -> Sub {
        let op = match step {
            RfStep::Sleep(us) => {
                return match self.sleep_until {
                    None => { self.sleep_until = Some(now_us + us as u64); Sub::Wait(us) }
                    Some(t) if now_us < t => Sub::Wait((t - now_us) as u32),
                    Some(_) => { self.sleep_until = None; Sub::Done(Some(0)) }
                };
            }
            RfStep::Write(addr, mask, data) => RfOp::Write { path, addr, mask, data },
            RfStep::Read(addr, mask) => RfOp::Read { path, addr, mask },
        };
        match self.rf.run(m, op, now_us) {
            RfPoll::More { wait_us } => Sub::Wait(wait_us),
            RfPoll::Done(v) => {
                if v.is_none() { self.report.rf_busy_timeouts += 1; }
                Sub::Done(v)
            }
        }
    }

    /// One XTAL SI request: issue, then poll every 50 us for up to 50 ms.
    /// `Done(None)` when the analog block never answered.
    fn xtal(&mut self, m: &mut impl Mmio, now_us: u64, word: u32) -> Sub {
        const POLL_US: u32 = 50;
        let deadline = match self.xtal_deadline {
            Some(t) => t,
            None => {
                m.write32(r::WLAN_XTAL_SI_CTRL, word);
                *self.xtal_deadline.insert(now_us + crate::power::XTAL_WAIT_US as u64)
            }
        };
        let v = m.read32(r::WLAN_XTAL_SI_CTRL);
        if v & r::XTAL_SI_CMD_POLL != 0 {
            if now_us < deadline { return Sub::Wait(POLL_US); }
            self.xtal_deadline = None;
            self.report.xtal_timeouts += 1;
            return Sub::Done(None);
        }
        self.xtal_deadline = None;
        Sub::Done(Some((v >> r::XTAL_SI_DATA_SHIFT) & 0xff))
    }

    /// The `idx`th RF write of rtw8852c_power_trim: the thermal trim of
    /// each path, then the 2.4 GHz and 5 GHz PA bias of each path; each
    /// kind only when the efuse has it.
    fn trim_step(&self, idx: u8) -> Option<(RfPath, RfStep)> {
        let mut idx = idx as usize;
        if let Some(t) = self.inputs.thermal_trim {
            if idx < 2 { return Some((PATHS[idx], RfStep::Write(d::RR_TM2, d::RR_TM2_OFF, thermal_trim_setting(t[idx]) as u32))); }
            idx -= 2;
        }
        let b = self.inputs.pa_bias_trim?;
        if idx >= 4 { return None; }
        let (g, a) = pa_bias(b[idx / 2]);
        Some((PATHS[idx / 2], if idx % 2 == 0 { RfStep::Write(d::RR_BIASA, d::RR_BIASA_TXG, g as u32) }
            else { RfStep::Write(d::RR_BIASA, d::RR_BIASA_TXA, a as u32) }))
    }

    pub fn advance(&mut self, m: &mut impl Mmio, now_us: u64) -> Result<DmStep, seq::Error> {
        loop {
            match self.part {
                Part::StatInit => {
                    let p = self.path as usize;
                    let v = match self.rf_step(m, now_us, PATHS[p], THERMAL_READ[self.sub as usize]) {
                        Sub::Wait(wait_us) => return Ok(DmStep::More { wait_us }),
                        Sub::Done(v) => v,
                    };
                    self.sub += 1;
                    if (self.sub as usize) < THERMAL_READ.len() { continue; }
                    // A failed read is Linux's INV_RF_DATA cut to a byte.
                    let th = thermal_value(v.unwrap_or(d::INV_RF_DATA) as u8, self.inputs.thermal_trim.map(|t| t[p]));
                    self.state.thermal[p] = th;
                    if th != 0 { self.state.avg_thermal[p].add(th); }
                    self.sub = 0;
                    self.path += 1;
                    if (self.path as usize) < PATHS.len() { continue; }
                    self.state.last_thermal_max = self.state.thermal[0].max(self.state.thermal[1]);
                    self.enter(Part::BbSethw);
                }
                Part::CfoInit if self.sub < 4 => {
                    let cap = self.state.cfo.crystal_cap_default;
                    let word = match self.sub {
                        0 => xtal_write(d::XTAL_SI_XTAL_SC_XO, cap, d::XTAL_SC_XO_MASK),
                        1 => xtal_write(d::XTAL_SI_XTAL_SC_XI, cap, d::XTAL_SC_XI_MASK),
                        2 => xtal_read(d::XTAL_SI_XTAL_SC_XO),
                        _ => xtal_read(d::XTAL_SI_XTAL_SC_XI),
                    };
                    let v = match self.xtal(m, now_us, word) {
                        Sub::Wait(wait_us) => return Ok(DmStep::More { wait_us }),
                        // An unanswered read leaves Linux's value at 0.
                        Sub::Done(v) => v.unwrap_or(0) as u8,
                    };
                    match self.sub {
                        2 => self.report.sc_xo = v,
                        3 => { self.report.sc_xi = v; self.state.cfo.read_back(v); }
                        _ => {}
                    }
                    self.sub += 1;
                }
                Part::RfkInit => {
                    if let RfkStep::More { wait_us } = self.rfk.advance(m, now_us) { return Ok(DmStep::More { wait_us }); }
                    self.report.rf_busy_timeouts += self.rfk.state.rf_busy_timeouts;
                    self.enter(Part::TxpwrCtrl);
                }
                Part::BbSethw | Part::EnvMonitor | Part::PhystsParsing | Part::DigInit | Part::CfoInit | Part::EdccaInit
                | Part::TxpwrCtrl | Part::CfgTxrxPath => {
                    if let Progress::More { wait_us } = self.seq.advance(m, now_us)? { return Ok(DmStep::More { wait_us }); }
                    match self.part {
                        Part::BbSethw => {
                            // Linux: "read these registers after loading BB parameters".
                            self.state.rpl_offset_base = [
                                (m.read32(bb(d::R_RPL_BIAS_COMP)) & d::B_RPL_BIAS_COMP_MASK) as u8 as i8,
                                (m.read32(bb(d::R_RPL_BIAS_COMP1)) & d::B_RPL_BIAS_COMP1_MASK) as u8 as i8,
                            ];
                        }
                        Part::DigInit => self.state.dig = Dig::reset(),
                        _ => {}
                    }
                    self.enter(self.part.next());
                }
                Part::PowerTrim => {
                    let Some((path, step)) = self.trim_step(self.sub) else { self.enter(Part::CfgTxrxPath); continue };
                    match self.rf_step(m, now_us, path, step) {
                        Sub::Wait(wait_us) => return Ok(DmStep::More { wait_us }),
                        Sub::Done(v) => { if v.is_some() { self.report.trim_writes += 1; } }
                    }
                    self.sub += 1;
                }
                Part::Nctl => return Ok(DmStep::Gate(self.part)),
                Part::Done => return Ok(DmStep::Done),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_values() {
        // rtw8852c_bb_cal_txpwr_ref(ref 0, decrease 0): power code 0x27 << 3,
        // TSSI offset 0x12c - 128.
        assert_eq!(txpwr_ref_word(0, 0), 172 << 18 | 0x138 << 9);
        assert_eq!(txpwr_ref_word(0, 0), 0x02b2_7000);
        // A decrease lowers both codes; the RF code is floored at 15.
        assert_eq!(txpwr_ref_word(0, 8), 164 << 18 | 0x130 << 9);
        assert_eq!(txpwr_ref_word(0, 300) >> 9 & 0x1ff, 15 << 3 | 4);
        // UL trigger-based offsets: 0 and -3, in quarter units.
        assert_eq!(ul_tb_offsets(0), (0, 0xf4));
        assert_eq!(ul_tb_offsets(-32), (0x80, 0x80));
        // IFS-CLM: 64/256/1024/4096 us in 32 us units.
        assert_eq!(IFS_CLM_TH, ([0, 3, 9, 33], [2, 8, 32, 128]));
        // DIG reset, nothing associated: max(0 - 23, -18) - 110 = -128.
        assert_eq!(dig_under_region(16, d::PD_TH_BW20_CMP_VAL), 23);
        assert_eq!(Dig::reset().cck_pd_low, 0x80);
        // With an RSSI: 22 - 23 = -1 -> -111; on 160 MHz 22 - 32 = -10 -> -120.
        assert_eq!(dig_cck_pd_low(22, 40, 23), (-111i8) as u8);
        assert_eq!(dig_cck_pd_low(22, 40, dig_under_region(16, d::PD_TH_BW160_CMP_VAL)), (-120i8) as u8);
        // Thermal trim byte: sign to bit 3, value below.
        assert_eq!(thermal_trim_setting(0b0000_1011), 0b1101);
        assert_eq!(thermal_trim_setting(0b1111_0110), 0b0011);
        assert_eq!(thermal_value(0x20, Some(0x10)), 0x28);
        assert_eq!(thermal_value(0x20, Some(0x11)), 0x18);
        assert_eq!(thermal_value(0x20, Some(0x0f)), 0x20);
        assert_eq!(thermal_value(0x20, None), 0x20);
        assert_eq!(pa_bias(0xa5), (0x5, 0xa));
    }

    #[test]
    fn txpwr_registers_are_inside_the_txpwr_block() {
        // rtw89_mac_get_txpwr_cr_ax: R_AX_PWR_RATE_CTRL..CMAC1_START, single MAC.
        let ok = |reg: u32| (d::R_AX_PWR_RATE_CTRL..d::CMAC1_START_ADDR_AX).contains(&reg);
        for st in INIT_TXPWR_UNIT.iter().chain(&BB_SETHW[2..2 + MACID_LMT_WORDS]).chain(&TXPWR_REF[..1]) {
            match st.op {
                Op::Write(reg, _) | Op::Field(reg, _, _) => assert!(ok(reg), "{reg:#x}"),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn thermal_average_follows_ewma() {
        let mut a = ThermalAvg::default();
        a.add(40);
        assert_eq!(a.read(), 40);
        a.add(44);
        assert_eq!(a.read(), 41);
        a.add(44);
        // (41 * 16 * 3 + 44 * 16) / 4 = 668 -> 41.75
        assert_eq!(a.0, 668);
    }
}
