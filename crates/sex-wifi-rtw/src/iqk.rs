// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The IQ calibration of a channel: what Linux rtw89 `rtw8852c_iqk` does
//! (rtw8852c_rfk.c), without DBCC (both paths, A then B), in its order:
//!
//! 1. TX scheduler stopped (`rtw89_mac_stop_sch_tx_v1`), both paths
//!    waited into RX mode (`_wait_rx_mode`: RF 0x00 bits 19:16 not 2,
//!    every 2 us, 5 ms), `_iqk_init` (the IQK info register cleared; the
//!    state reset once).
//! 2. Per path, `_doiqk`: the channel noted in the IQK registers, 8 BB and
//!    7 RF registers saved, the MAC/BB/AFE setting for the calibration
//!    (`_iqk_macbb_setting`), `_iqk_preset`, then `_iqk_by_path`: TX
//!    setting, LO leakage calibration (`_iqk_lok`: coarse, buffer, fine,
//!    buffer; then the result checked), wideband TX IQK in three gain
//!    groups (`_txk_group_sel`), RX setting, wideband RX IQK in four gain
//!    groups (`_rxk_group_sel`), the results noted (`_iqk_info_iqk`); then
//!    `_iqk_restore`, `_iqk_afebb_restore` and the saved registers back.
//! 3. TX scheduler restored.
//!
//! Every one-shot (`_iqk_one_shot`) starts the NCTL engine with a command
//! word, waits 15 us and polls the NCTL report byte at 0xbff8 for 0x55
//! every 1 us for up to 8.2 ms (`_iqk_check_cal`). Linux's check never
//! reports a failure (it returns false whatever the poll says), so the
//! narrow-band fallbacks are never taken and the results registers are
//! written with "wideband OK". A poll that times out is counted and named
//! here (Linux logs it).
//!
//! BT coex is not told (`rtw89_btc_ntfy_wl_rfk`); see the R6b ledger.

use crate::chan::{Band, Chan};
use crate::channel_regs as c;
use crate::phy::RfPath;
use crate::prog::{Act, Cond, Prog, Run};
use crate::rfk_tables_8852c as t;
use crate::Mmio;

/// RTW8852C_IQK_VER, RTW8852C_NCTL_VER.
pub const IQK_VER: u32 = 0x2a;
pub const NCTL_VER: u32 = 0xd;
/// rtw8852c_backup_bb_regs / rtw8852c_backup_rf_regs.
pub const BACKUP_BB_REGS: [u32; 8] = [0x8120, 0xc0d4, 0xc0d8, 0xc0e8, 0x8220, 0xc1d4, 0xc1d8, 0xc1e8];
pub const BACKUP_RF_REGS: [u32; 7] = [0xdf, 0x5f, 0x8f, 0x97, 0xa3, 0x5, 0x10005];
/// _rxk_*_idxrxgain / _idxattc2 per band (2.4, 5, 6 GHz), RXK_GROUP_NR 4.
pub const RXK_GAIN: [[u32; 4]; 3] = [[0x252, 0x26c, 0x350, 0x360], [0x190, 0x198, 0x310, 0x318], [0x190, 0x196, 0x290, 0x316]];
pub const RXK_ATTC2: [[u32; 4]; 3] = [[0x00, 0x07, 0x00, 0x3], [0x00, 0x00, 0x00, 0x00], [0x00, 0x0, 0x00, 0x00]];
/// _txk_*_power_range / _track_range / _gain_bb / _itqt per band, TXK_GROUP_NR 3.
pub const TXK_POWER_RANGE: [[u32; 3]; 3] = [[0x0, 0x0, 0x0], [0x0, 0x0, 0x0], [0x0, 0x0, 0x0]];
pub const TXK_TRACK_RANGE: [[u32; 3]; 3] = [[0x5, 0x6, 0x6], [0x5, 0x6, 0x7], [0x6, 0x7, 0x7]];
pub const TXK_GAIN_BB: [[u32; 3]; 3] = [[0x0e, 0x0a, 0x0e], [0x12, 0x09, 0x0e], [0x12, 0x09, 0x0e]];
pub const TXK_ITQT: [[u32; 3]; 3] = [[0x12, 0x12, 0x12], [0x12, 0x12, 0x12], [0x12, 0x12, 0x12]];
/// _iqk_check_cal: the NCTL report byte, its "done" value and the poll.
pub const NCTL_DONE_REG: u32 = 0xbff8;
pub const NCTL_DONE: u32 = 0x55;
pub const NCTL_POLL_US: (u32, u32) = (1, 8200);
/// _iqk_one_shot: the wait between the command and the poll.
pub const ONE_SHOT_SETTLE_US: u32 = 15;
/// _wait_rx_mode: every 2 us, 5 ms, until RF 0x00 bits 19:16 are not 2.
pub const RX_MODE_POLL_US: (u32, u32) = (2, 5000);
pub const RF_MODE_TX: u32 = 2;
/// _iqk_restore: the wait after the restore command.
pub const RESTORE_SETTLE_US: u32 = 200;
/// _iqk_txk_setting / _rxk_group_sel: the RF settle times.
pub const TXK_SETTLE_US: u32 = 10;
pub const RXK_SETTLE_US: u32 = 10;
/// The results Linux writes when a group calibration did not fail.
pub const CFIR_WB_OK: u32 = 0x40000000;
pub const CFIR_FAIL: u32 = 0x40000002;
/// rxck_def: (ctl, en, bw0, bw1, mul, lp) of _ck480M, _ck960M, _ck1920M.
const RXCK_480M: (u32, u32, u32, u32, u32, u32) = (0x8, 0x2, 0x3, 0xf, 0x0, 0x9);
const RXCK_960M: (u32, u32, u32, u32, u32, u32) = (0x8, 0x2, 0x2, 0x8, 0x0, 0x9);
const RXCK_1920M: (u32, u32, u32, u32, u32, u32) = (0x8, 0x0, 0x2, 0x4, 0x6, 0x9);
/// enum adc_ck / dac_ck values used here.
pub const ADC_480M: u32 = 1;
pub const ADC_960M: u32 = 2;
pub const ADC_1920M: u32 = 3;
pub const DAC_960M: u32 = 7;

/// enum rtw8852c_iqk_type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ktype {
    Txagc,
    GFlokCoarse,
    AFlokCoarse,
    GFlokFine,
    AFlokFine,
    FlokVbuffer,
    Txk,
    Rxagc,
    Rxk,
    NbTxk,
    NbRxk,
}

/// _iqk_one_shot: (the RFC control bit 1 value to write first, if any;
/// the NCTL command word without its +1).
pub const fn one_shot_cmd(path: u32, bw: u32, k: Ktype) -> (Option<u32>, u32) {
    let p = 1 << (4 + path);
    match k {
        Ktype::Txagc => (None, 0x008 | p | path << 1),
        Ktype::AFlokCoarse => (Some(1), 0x008 | p),
        Ktype::GFlokCoarse => (Some(1), 0x108 | p),
        Ktype::AFlokFine => (Some(1), 0x508 | p),
        Ktype::GFlokFine => (Some(1), 0x208 | p),
        Ktype::FlokVbuffer => (Some(1), 0x308 | p),
        Ktype::Txk => (Some(0), 0x008 | p | (0x8 + bw) << 8),
        Ktype::Rxagc => (None, 0x508 | p | path << 1),
        Ktype::Rxk => (Some(1), 0x008 | p | (0xc + bw) << 8),
        Ktype::NbTxk => (Some(0), 0x408 | p),
        Ktype::NbRxk => (Some(1), 0x608 | p),
    }
}

/// _lok_finetune_check: the LO leakage result (RR_TXMO, RR_LOKVB) is
/// outside what Linux accepts.
pub const fn lok_fail(txmo: u32, lokvb: u32) -> bool {
    let (ci, cq) = ((txmo & c::RR_TXMO_COI) >> c::RR_TXMO_COI.trailing_zeros(), (txmo & c::RR_TXMO_COQ) >> c::RR_TXMO_COQ.trailing_zeros());
    let (vi, vq) = ((lokvb & c::RR_LOKVB_COI) >> c::RR_LOKVB_COI.trailing_zeros(), (lokvb & c::RR_LOKVB_COQ) >> c::RR_LOKVB_COQ.trailing_zeros());
    let f1 = ci < 0x2 || ci > 0x1d || cq < 0x2 || cq > 0x1d;
    let f2 = vi < 0x2 || vi > 0x3d || vq < 0x2 || vq > 0x3d;
    f1 || f2
}

/// `struct rtw89_iqk_info`, the parts the 8852C uses (index [0] of the
/// per-channel arrays, which is all Linux writes on this chip).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IqkState {
    pub is_init: bool,
    pub times: u8,
    pub fail_cnt: u32,
    pub lok_cor_fail: [bool; 2],
    pub lok_fin_fail: [bool; 2],
    pub lok_fail: [bool; 2],
    pub tx_fail: [bool; 2],
    pub rx_fail: [bool; 2],
    pub nb_txcfir: [u32; 2],
    pub nb_rxcfir: [u32; 2],
    pub is_wb_txiqk: [bool; 2],
    pub is_wb_rxiqk: [bool; 2],
    pub bp_iqkenable: [u32; 2],
    pub bp_txkresult: [u32; 2],
    pub bp_rxkresult: [u32; 2],
    /// [RFK table index][path].
    pub lok_idac: [[u32; 2]; 2],
    pub lok_vbuf: [[u32; 2]; 2],
    pub band: [u8; 2],
    pub bw: [u8; 2],
    pub ch: [u8; 2],
}

impl IqkState {
    pub const fn new() -> Self {
        Self {
            is_init: false, times: 0, fail_cnt: 0, lok_cor_fail: [false; 2], lok_fin_fail: [false; 2], lok_fail: [false; 2],
            tx_fail: [false; 2], rx_fail: [false; 2], nb_txcfir: [0; 2], nb_rxcfir: [0; 2], is_wb_txiqk: [false; 2],
            is_wb_rxiqk: [false; 2], bp_iqkenable: [0; 2], bp_txkresult: [0; 2], bp_rxkresult: [0; 2],
            lok_idac: [[0; 2]; 2], lok_vbuf: [[0; 2]; 2], band: [0; 2], bw: [0; 2], ch: [0; 2],
        }
    }
}

impl Default for IqkState {
    fn default() -> Self { Self::new() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IqkStep {
    More { wait_us: u32 },
    Done,
}

/// The lists, named by what they do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Start,
    /// Scheduler stopped, RX mode waited, info register cleared.
    Stop,
    /// The channel noted, the registers saved.
    Backup(u8),
    /// _iqk_macbb_setting, _iqk_preset, _iqk_txk_setting.
    Setting(u8),
    /// _iqk_lok and its check reads.
    Lok(u8),
    /// _txk_group_sel.
    Txk(u8),
    /// _iqk_rxk_setting.
    RxkSetting(u8),
    /// _rxk_group_sel.
    Rxk(u8),
    /// _iqk_info_iqk up to its read of the fail bits.
    Info(u8),
    /// The fail count, _iqk_restore, _iqk_afebb_restore, the saved registers.
    Restore(u8),
    /// Scheduler restored.
    Resume,
    Done,
}

/// rtw8852c_txck_force(path, true, ck).
pub(crate) fn push_txck_force(prog: &mut Prog, p: u8, ck: u32) {
    let reg = c::R_P0_RXCK | (p as u32) << 13;
    prog.push(Act::Bb(reg, c::B_P0_TXCK_ON, 0x0));
    prog.push(Act::Bb(reg, c::B_P0_TXCK_VAL, ck));
    prog.push(Act::Bb(reg, c::B_P0_TXCK_ON, 0x1));
}

/// rtw8852c_rxck_force(path, true, ck).
pub(crate) fn push_rxck_force(prog: &mut Prog, p: u8, ck: u32) {
    let reg = c::R_P0_RXCK | (p as u32) << 13;
    prog.push(Act::Bb(reg, c::B_P0_RXCK_ON, 0x0));
    prog.push(Act::Bb(reg, c::B_P0_RXCK_VAL, ck));
    prog.push(Act::Bb(reg, c::B_P0_RXCK_ON, 0x1));
    let (ctl, en, bw0, bw1, mul, lp) = match ck { ADC_480M => RXCK_480M, ADC_960M => RXCK_960M, _ => RXCK_1920M };
    let o = (p as u32) << 8;
    prog.push(Act::Bb(c::R_P0_CFCH_BW0 | o, c::B_P0_CFCH_CTL, ctl));
    prog.push(Act::Bb(c::R_P0_CFCH_BW0 | o, c::B_P0_CFCH_EN, en));
    prog.push(Act::Bb(c::R_P0_CFCH_BW0 | o, c::B_P0_CFCH_BW0, bw0));
    prog.push(Act::Bb(c::R_P0_CFCH_BW1 | o, c::B_P0_CFCH_BW1, bw1));
    prog.push(Act::Bb(c::R_DRCK | o, c::B_DRCK_MUL, mul));
    prog.push(Act::Bb(c::R_ADCMOD | o, c::B_ADCMOD_LP, lp));
}

/// rtw8852c_disable_rxagc.
pub(crate) fn push_disable_rxagc(prog: &mut Prog, p: u8, en: u32) {
    if p == 0 { prog.push(Act::Bb(c::R_P0_AGC_CTL, c::B_P0_AGC_EN, en)); } else { prog.push(Act::Bb(c::R_P1_AGC_CTL, c::B_P1_AGC_EN, en)); }
}

/// The paths of one PHY without DBCC (`_kpath`: both).
const PATHS: [RfPath; 2] = [RfPath::A, RfPath::B];

/// Runs `rtw8852c_iqk(PHY 0)` one bounded step per call.
pub struct Iqk {
    phase: Phase,
    prog: Prog,
    band: Band,
    bw: u32,
    channel: u8,
    table_idx: u8,
    tx_en: u32,
    bb_backup: [u32; 8],
    rf_backup: [u32; 7],
    pub state: IqkState,
}

impl Iqk {
    /// `table_idx`: the RFK channel table entry (`rfk_mcc.table_idx`).
    pub fn new(ch: &Chan, state: IqkState, table_idx: u8) -> Self {
        Self { phase: Phase::Start, prog: Prog::new(), band: ch.band, bw: ch.bw as u32, channel: ch.channel, table_idx, tx_en: 0,
            bb_backup: [0; 8], rf_backup: [0; 7], state }
    }

    pub fn done(&self) -> bool { self.phase == Phase::Done }
    /// The TX scheduler enables read before the calibration.
    pub fn tx_en(&self) -> u32 { self.tx_en }
    /// Polls that never saw their value, and the last one's name.
    pub fn timeouts(&self) -> (u32, Option<&'static str>) { (self.prog.timeouts, self.prog.last_timeout) }
    pub(crate) fn prog_rf_busy(&self) -> u32 { self.prog.rf_busy_timeouts }

    pub fn current(&self) -> Option<&'static str> {
        Some(match self.phase {
            Phase::Start | Phase::Stop => "iqk: stop tx, wait rx mode",
            Phase::Backup(_) => "iqk: channel info, backup",
            Phase::Setting(_) => "iqk: macbb setting, preset, txk setting",
            Phase::Lok(_) => "iqk: lok",
            Phase::Txk(_) => "iqk: txk groups",
            Phase::RxkSetting(_) => "iqk: rxk setting",
            Phase::Rxk(_) => "iqk: rxk groups",
            Phase::Info(_) => "iqk: info",
            Phase::Restore(_) => "iqk: restore",
            Phase::Resume => "iqk: resume tx",
            Phase::Done => return None,
        })
    }

    /// The path being calibrated (`None` before and after).
    pub fn path(&self) -> Option<u8> {
        match self.phase {
            Phase::Backup(p) | Phase::Setting(p) | Phase::Lok(p) | Phase::Txk(p) | Phase::RxkSetting(p) | Phase::Rxk(p)
            | Phase::Info(p) | Phase::Restore(p) => Some(p),
            _ => None,
        }
    }

    fn bb(&mut self, reg: u32, mask: u32, v: u32) { self.prog.push(Act::Bb(reg, mask, v)); }
    fn rf(&mut self, p: u8, addr: u32, mask: u32, v: u32) { self.prog.push(Act::Rf(PATHS[p as usize], addr, mask, v)); }
    fn band_idx(&self) -> usize { self.band as usize }

    /// _iqk_one_shot.
    fn one_shot(&mut self, p: u8, k: Ktype) {
        let rfc = c::R_UPD_CLK + ((p as u32) << 13);
        let (pre, cmd) = one_shot_cmd(p as u32, self.bw, k);
        if let Some(v) = pre { self.bb(rfc, 0x00000002, v); }
        self.bb(c::R_NCTL_CFG, c::MASKDWORD, cmd + 1);
        self.prog.push(Act::Sleep(ONE_SHOT_SETTLE_US));
        // _iqk_check_cal.
        self.prog.push(Act::PollBb(NCTL_DONE_REG, c::MASKBYTE0, Cond::Eq(NCTL_DONE), NCTL_POLL_US, "iqk: nctl one-shot"));
        self.prog.push(Act::BbClr(c::R_NCTL_N1, c::MASKBYTE0));
        self.prog.push(Act::BbPeek(c::R_NCTL_RPT));
        self.bb(rfc, 0x00000002, 0x0);
    }

    fn txck_force(&mut self, p: u8, ck: u32) { push_txck_force(&mut self.prog, p, ck); }
    fn rxck_force(&mut self, p: u8, ck: u32) { push_rxck_force(&mut self.prog, p, ck); }

    /// rtw8852c_disable_rxagc.
    fn rxagc(&mut self, p: u8, en: u32) { push_disable_rxagc(&mut self.prog, p, en); }

    fn stop_list(&mut self) {
        // rtw89_mac_stop_sch_tx_v1(phy 0 as MAC 0, SEL_ALL).
        self.prog.push(Act::MacRead(c::R_AX_CTN_DRV_TXEN));
        self.prog.push(Act::CmacGuard(1));
        self.prog.push(Act::Mac(c::R_AX_CTN_DRV_TXEN, c::B_AX_CTN_TXEN_ALL_MASK_V1, 0));
        for path in PATHS {
            self.prog.push(Act::PollRf(path, c::RR_MOD, c::RR_MOD_MASK, Cond::Ne(RF_MODE_TX), RX_MODE_POLL_US, "iqk: wait rx mode"));
        }
        // _iqk_init: the info register cleared on every call.
        self.prog.push(Act::BbClr(c::R_IQKINF, c::MASKDWORD));
    }

    fn backup_list(&mut self, p: u8) {
        let sh = (p as u32) * 16;
        // _iqk_get_ch_info.
        self.bb(c::R_IQKINF, c::B_IQKINF_VER, IQK_VER);
        self.bb(c::R_IQKCH, c::B_IQKCH_BAND << sh, self.band as u32);
        self.bb(c::R_IQKCH, c::B_IQKCH_BW << sh, self.bw);
        self.bb(c::R_IQKCH, c::B_IQKCH_CH << sh, self.channel as u32);
        self.bb(c::R_IQKINF2, c::B_IQKINF2_NCTLV, NCTL_VER);
        for reg in BACKUP_BB_REGS { self.prog.push(Act::BbRead(reg, c::MASKDWORD)); }
        for addr in BACKUP_RF_REGS { self.prog.push(Act::RfRead(PATHS[p as usize], addr, c::RFREG_MASK)); }
    }

    fn setting_list(&mut self, p: u8) {
        let pp = p as u32;
        let clk = c::R_UPD_CLK | pp << 13;
        // _iqk_macbb_setting.
        self.rf(p, c::RR_BBDC, c::RR_BBDC_SEL, 0x0);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A0 << pp, 0x1);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A1 << pp, 0x0);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A2 << pp, 0x1);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A3 << pp, 0x0);
        self.rxagc(p, 0x0);
        self.bb(clk, c::MASKDWORD, 0xf801fffd);
        self.bb(clk, c::B_DPD_DIS, 0x1);
        self.bb(clk, c::B_DAC_VAL, 0x1);
        self.txck_force(p, DAC_960M);
        self.bb(clk, c::B_DPD_GDIS, 0x1);
        self.rxck_force(p, ADC_1920M);
        self.bb(clk, c::B_ACK_VAL, 0x2);
        self.bb(c::R_P0_NRBW | pp << 13, c::B_P0_NRBW_DBG, 0x1);
        self.bb(c::R_ANAPAR_PW15, c::B_ANAPAR_PW15, 0x1f);
        self.bb(c::R_ANAPAR_PW15, c::B_ANAPAR_PW15, 0x13);
        self.bb(c::R_ANAPAR, c::B_ANAPAR_15, 0x0001);
        self.bb(c::R_ANAPAR, c::B_ANAPAR_15, 0x0041);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A1 << pp, 0x1);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A3 << pp, 0x1);
        // _iqk_preset.
        let idx = self.table_idx as u32;
        self.bb(c::R_COEF_SEL + (pp << 8), c::B_COEF_SEL_IQC, idx);
        self.bb(c::R_CFIR_LUT + (pp << 8), c::B_CFIR_LUT_G3, idx);
        self.rf(p, c::RR_RSV1, c::RR_RSV1_RST, 0x0);
        self.bb(c::R_NCTL_RPT, c::MASKDWORD, 0x00000080);
        self.bb(c::R_KIP_SYSCFG, c::MASKDWORD, 0x81ff010a);
        // _iqk_txk_setting (syn1to2 = 1 without DBCC).
        if self.band == Band::G2 {
            self.rf(p, c::RR_TXG1, c::RR_TXG1_ATT2, 0x0);
            self.rf(p, c::RR_TXG1, c::RR_TXG1_ATT1, 0x0);
            self.rf(p, c::RR_TXG2, c::RR_TXG2_ATT0, 0x1);
        } else {
            self.rf(p, c::RR_TXATANK, c::RR_TXATANK_LBSW2, 0x0);
            self.rf(p, c::RR_TXPOW, c::RR_TXPOW_TXAS, 0x1);
        }
        self.rf(p, c::RR_TXA2, c::RR_TXA2_LDO, 0xf);
        self.rf(p, c::RR_TXGA, c::RR_TXGA_LOK_EXT, 0x0);
        self.rf(p, c::RR_LUTWE, c::RR_LUTWE_LOK, 0x1);
        self.rf(p, c::RR_MOD, c::RFREG_MASK, 0x403e0 | 0x1);
        self.prog.push(Act::Sleep(TXK_SETTLE_US));
        self.rf(p, c::RR_TXIG, c::RR_TXIG_GR0, 0x0);
        self.rf(p, c::RR_TXIG, c::RR_TXIG_GR1, 0x6);
    }

    /// _iqk_lok, then _lok_finetune_check's two reads.
    fn lok_list(&mut self, p: u8) {
        let iqp = c::R_KIP_IQP + ((p as u32) << 8);
        let two = self.band == Band::G2;
        self.bb(c::R_IQK_DIF4, c::B_IQK_DIF4_TXT, c::IQK_DF4_TXT_8_25MHZ);
        for (tg, iqsw, k) in [
            (0x6, 0x9, if two { Ktype::GFlokCoarse } else { Ktype::AFlokCoarse }),
            (0x12, 0x1b, Ktype::FlokVbuffer),
            (0x6, 0x9, if two { Ktype::GFlokFine } else { Ktype::AFlokFine }),
            (0x12, 0x1b, Ktype::FlokVbuffer),
        ] {
            self.rf(p, c::RR_TXIG, c::RR_TXIG_TG, tg);
            self.bb(iqp, c::B_KIP_IQP_IQSW, iqsw);
            self.one_shot(p, k);
        }
        self.prog.push(Act::RfRead(PATHS[p as usize], c::RR_TXMO, c::RFREG_MASK));
        self.prog.push(Act::RfRead(PATHS[p as usize], c::RR_LOKVB, c::RFREG_MASK));
    }

    /// _txk_group_sel.
    fn txk_list(&mut self, p: u8) {
        let b = self.band_idx();
        let o = (p as u32) << 8;
        for gp in 0..3 {
            self.rf(p, c::RR_TXIG, c::RR_TXIG_GR0, TXK_POWER_RANGE[b][gp]);
            self.rf(p, c::RR_TXIG, c::RR_TXIG_GR1, TXK_TRACK_RANGE[b][gp]);
            self.rf(p, c::RR_TXIG, c::RR_TXIG_TG, TXK_GAIN_BB[b][gp]);
            self.bb(c::R_KIP_IQP + o, c::MASKDWORD, TXK_ITQT[b][gp]);
            self.bb(c::R_CFIR_LUT + o, c::B_CFIR_LUT_SEL, 0x1);
            self.bb(c::R_CFIR_LUT + o, c::B_CFIR_LUT_SET, 0x1);
            self.bb(c::R_CFIR_LUT + o, c::B_CFIR_LUT_G2, 0x0);
            self.bb(c::R_CFIR_LUT + o, c::B_CFIR_LUT_GP, gp as u32 + 1);
            self.bb(c::R_IQK_DIF4, c::B_IQK_DIF4_TXT, 0x00b);
            self.bb(c::R_NCTL_N1, c::B_NCTL_N1_CIP, 0x00);
            self.one_shot(p, Ktype::Txk);
        }
    }

    /// _iqk_rxk_setting.
    fn rxk_setting_list(&mut self, p: u8) {
        let pp = p as u32;
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_RXK, if p == 0 { 0x0101 } else { 0x0202 });
        let (ck, ack) = match self.bw { 0 | 1 => (ADC_480M, 0x0), 2 => (ADC_960M, 0x1), _ => (ADC_1920M, 0x2) };
        self.bb(c::R_UPD_CLK + (pp << 13), c::B_DPD_GDIS, 0x1);
        self.rxck_force(p, ck);
        self.bb(c::R_UPD_CLK + (pp << 13), c::B_ACK_VAL, ack);
        self.rf(p, c::RR_RXBB2, c::RR_RXBB2_CKT, 0x1);
        self.bb(c::R_P0_NRBW + (pp << 13), c::B_P0_NRBW_DBG, 0x1);
        self.prog.push(Act::Table(&t::IQK_RXK_CFG_DEFS));
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_RXK, if p == 0 { 0x1101 } else { 0x2202 });
    }

    /// _rxk_group_sel.
    fn rxk_list(&mut self, p: u8) {
        let path = PATHS[p as usize];
        let b = self.band_idx();
        let o = (p as u32) << 8;
        // bkrf0: kept 0.
        self.prog.push(Act::RfRead(path, c::RR_MOD, c::RR_MOD_NBW));
        if path == RfPath::B {
            self.rf(p, c::RR_IQKPLL, c::RR_IQKPLL_MOD, 0x3);
            self.prog.push(Act::RfRead(path, c::RR_CHTR, c::RR_CHTR_MOD));
            self.prog.push(Act::RfKept { path, addr: c::RR_RSV4, mask: c::RR_RSV4_AGH, idx: 1, clear: 0, set: 0 });
            self.prog.push(Act::RfRead(path, c::RR_CHTR, c::RR_CHTR_TXRX));
            self.prog.push(Act::RfKept { path, addr: c::RR_RSV4, mask: c::RR_RSV4_PLLCH, idx: 2, clear: 0, set: 0 });
        }
        self.rf(p, c::RR_MOD, c::RR_MOD_MASK, 0xc);
        self.rf(p, c::RR_MOD, c::RR_MOD_NBW, 0x0);
        match self.band {
            Band::G2 => self.rf(p, c::RR_RXG, c::RR_RXG_IQKMOD, 0x9),
            Band::G5 => self.rf(p, c::RR_RXAE, c::RR_RXAE_IQKMOD, 0x8),
            Band::G6 => self.rf(p, c::RR_RXAE, c::RR_RXAE_IQKMOD, 0x9),
        }
        self.prog.push(Act::Sleep(RXK_SETTLE_US));
        for gp in 0..4 {
            self.rf(p, c::RR_MOD, c::RR_MOD_M_RXG, RXK_GAIN[b][gp]);
            if self.band == Band::G2 {
                self.rf(p, c::RR_RXBB, c::RR_RXBB_VOBUF, RXK_ATTC2[b][gp]);
            } else {
                self.rf(p, c::RR_RXA2, c::RR_RXA2_IATT, RXK_ATTC2[b][gp]);
            }
            self.bb(c::R_CFIR_LUT + o, c::B_CFIR_LUT_SEL, 0x1);
            self.bb(c::R_CFIR_LUT + o, c::B_CFIR_LUT_SET, 0x0);
            self.bb(c::R_CFIR_LUT + o, c::B_CFIR_LUT_GP_V1, gp as u32);
            self.one_shot(p, Ktype::Rxk);
        }
        if path == RfPath::B { self.rf(p, c::RR_IQKPLL, c::RR_IQKPLL_MOD, 0x0); }
        self.prog.push(Act::RfKept { path, addr: c::RR_MOD, mask: c::RR_MOD_NBW, idx: 0, clear: 0, set: 0 });
    }

    /// _iqk_info_iqk up to the fail-bit read.
    fn info_list(&mut self, p: u8) {
        let s = self.state;
        let i = p as usize;
        let sh = (p as u32) * 4;
        self.bb(c::R_IQKINF, c::B_IQKINF_FCOR << sh, s.lok_cor_fail[i] as u32);
        self.bb(c::R_IQKINF, c::B_IQKINF_FFIN << sh, s.lok_fin_fail[i] as u32);
        self.bb(c::R_IQKINF, c::B_IQKINF_FTX << sh, s.tx_fail[i] as u32);
        self.bb(c::R_IQKINF, c::B_IQKINF_F_RX << sh, s.rx_fail[i] as u32);
        let o = (p as u32) << 8;
        self.prog.push(Act::BbRead(c::R_IQK_RES + o, c::MASKDWORD));
        self.prog.push(Act::BbRead(c::R_TXIQC + o, c::MASKDWORD));
        self.prog.push(Act::BbRead(c::R_RXIQC + o, c::MASKDWORD));
        self.bb(c::R_IQKINF2, c::B_IQKINF2_KCNT, s.times as u32);
        self.prog.push(Act::BbRead(c::R_IQKINF, c::B_IQKINF_FAIL << sh));
    }

    fn restore_list(&mut self, p: u8) {
        let path = PATHS[p as usize];
        let i = p as usize;
        let o = (p as u32) << 8;
        self.bb(c::R_IQKINF2, c::B_IQKINF2_FCNT << ((p as u32) * 4), self.state.fail_cnt);
        // _iqk_restore.
        self.bb(c::R_TXIQC + o, c::MASKDWORD, self.state.nb_txcfir[i]);
        self.bb(c::R_RXIQC + o, c::MASKDWORD, self.state.nb_rxcfir[i]);
        self.bb(c::R_NCTL_CFG, c::MASKDWORD, 0x00001219 + ((p as u32) << 4));
        self.prog.push(Act::Sleep(RESTORE_SETTLE_US));
        self.prog.push(Act::PollBb(NCTL_DONE_REG, c::MASKBYTE0, Cond::Eq(NCTL_DONE), NCTL_POLL_US, "iqk: nctl restore"));
        self.prog.push(Act::BbClr(c::R_NCTL_N1, c::MASKBYTE0));
        self.prog.push(Act::BbPeek(c::R_NCTL_RPT));
        self.bb(c::R_NCTL_N1, c::B_NCTL_N1_CIP, 0x00);
        self.bb(c::R_NCTL_RPT, c::MASKDWORD, 0x00000000);
        self.bb(c::R_KIP_SYSCFG, c::MASKDWORD, 0x80000000);
        self.rf(p, c::RR_LUTWE, c::RR_LUTWE_LOK, 0x0);
        self.rf(p, c::RR_MOD, c::RR_MOD_MASK, c::RR_MOD_V_RX);
        self.rf(p, c::RR_RSV1, c::RR_RSV1_RST, 0x1);
        // _iqk_afebb_restore.
        self.prog.push(Act::Table(if p == 0 { &t::IQK_AFEBB_RESTORE_DEFS_A } else { &t::IQK_AFEBB_RESTORE_DEFS_B }));
        self.rxagc(p, 0x1);
        // _rfk_restore_bb_reg, _rfk_restore_rf_reg.
        for (n, reg) in BACKUP_BB_REGS.into_iter().enumerate() { self.bb(reg, c::MASKDWORD, self.bb_backup[n]); }
        for (n, addr) in BACKUP_RF_REGS.into_iter().enumerate() {
            self.prog.push(Act::Rf(path, addr, c::RFREG_MASK, self.rf_backup[n]));
        }
    }

    fn next(&mut self) {
        let k = |i: usize| self.prog.kept(i);
        let r0 = k(0);
        let mut bb = [0u32; 8];
        let mut rf = [0u32; 7];
        for (i, v) in bb.iter_mut().enumerate() { *v = k(i); }
        for (i, v) in rf.iter_mut().enumerate() { *v = k(8 + i); }
        let lok = (k(4), k(5));
        let info = [k(0), k(1), k(2), k(3)];
        self.prog.clear();
        self.phase = match self.phase {
            Phase::Start => { self.stop_list(); Phase::Stop }
            Phase::Stop => {
                self.tx_en = r0;
                if !self.state.is_init {
                    let fail_cnt = self.state.fail_cnt;
                    self.state = IqkState { is_init: true, fail_cnt, ..IqkState::new() };
                }
                self.start_path(0)
            }
            Phase::Backup(p) => {
                self.bb_backup = bb;
                self.rf_backup = rf;
                self.setting_list(p);
                Phase::Setting(p)
            }
            Phase::Setting(p) => { self.lok_list(p); Phase::Lok(p) }
            Phase::Lok(p) => {
                // The four one-shots kept their poll results first.
                let i = p as usize;
                let t = self.table_idx as usize & 1;
                self.state.lok_cor_fail[i] = false;
                self.state.lok_fin_fail[i] = false;
                self.state.lok_idac[t][i] = lok.0;
                self.state.lok_vbuf[t][i] = lok.1;
                self.state.lok_fail[i] = lok_fail(lok.0, lok.1);
                self.txk_list(p);
                Phase::Txk(p)
            }
            Phase::Txk(p) => {
                // _iqk_check_cal never fails: wideband TX IQK good.
                let i = p as usize;
                self.state.nb_txcfir[i] = CFIR_WB_OK;
                self.state.is_wb_txiqk[i] = true;
                self.state.tx_fail[i] = false;
                self.rxk_setting_list(p);
                Phase::RxkSetting(p)
            }
            Phase::RxkSetting(p) => { self.rxk_list(p); Phase::Rxk(p) }
            Phase::Rxk(p) => {
                let i = p as usize;
                self.state.nb_rxcfir[i] = CFIR_WB_OK;
                self.state.is_wb_rxiqk[i] = true;
                self.state.rx_fail[i] = false;
                self.info_list(p);
                Phase::Info(p)
            }
            Phase::Info(p) => {
                let i = p as usize;
                self.state.bp_iqkenable[i] = info[0];
                self.state.bp_txkresult[i] = info[1];
                self.state.bp_rxkresult[i] = info[2];
                if info[3] != 0 { self.state.fail_cnt = self.state.fail_cnt.wrapping_add(1); }
                self.restore_list(p);
                Phase::Restore(p)
            }
            Phase::Restore(0) => self.start_path(1),
            Phase::Restore(_) => {
                // rtw89_mac_resume_sch_tx_v1.
                self.prog.push(Act::CmacGuard(1));
                self.prog.push(Act::Mac(c::R_AX_CTN_DRV_TXEN, c::B_AX_CTN_TXEN_ALL_MASK_V1, self.tx_en));
                Phase::Resume
            }
            Phase::Resume | Phase::Done => Phase::Done,
        };
    }

    /// _doiqk for a path: count, note the channel, save the registers.
    fn start_path(&mut self, p: u8) -> Phase {
        let i = p as usize;
        self.state.times = self.state.times.wrapping_add(1);
        self.state.band[i] = self.band as u8;
        self.state.bw[i] = self.bw as u8;
        self.state.ch[i] = self.channel;
        self.backup_list(p);
        Phase::Backup(p)
    }

    pub fn advance(&mut self, m: &mut impl Mmio, now_us: u64) -> IqkStep {
        if self.phase == Phase::Done { return IqkStep::Done; }
        if self.phase != Phase::Start {
            if let Run::Wait(us) = self.prog.run(m, now_us) { return IqkStep::More { wait_us: us }; }
        }
        self.next();
        if self.phase == Phase::Done { IqkStep::Done } else { IqkStep::More { wait_us: 0 } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_values() {
        // _iqk_one_shot command words, path B, 80 MHz.
        assert_eq!(one_shot_cmd(1, 2, Ktype::Txk), (Some(0), 0x008 | 0x20 | 0xa << 8));
        assert_eq!(one_shot_cmd(0, 0, Ktype::Rxk), (Some(1), 0x008 | 0x10 | 0xc << 8));
        assert_eq!(one_shot_cmd(0, 0, Ktype::GFlokCoarse), (Some(1), 0x118));
        assert_eq!(one_shot_cmd(1, 0, Ktype::FlokVbuffer), (Some(1), 0x328));
        // _lok_finetune_check bounds.
        assert!(!lok_fail(0x2 << 15 | 0x2 << 10, 0x2 << 14 | 0x2 << 8));
        assert!(lok_fail(0x1 << 15 | 0x2 << 10, 0x2 << 14 | 0x2 << 8));
    }
}
