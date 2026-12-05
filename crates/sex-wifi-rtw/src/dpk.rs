// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The digital pre-distortion calibration of a channel: what Linux rtw89
//! `rtw8852c_dpk` does (rtw8852c_rfk.c) for PHY 0 without DBCC, in its
//! order:
//!
//! 1. TX scheduler stopped (`rtw89_chip_stop_sch_tx`), both paths waited
//!    into RX mode (`_wait_rx_mode`: RF 0x00 bits 19:16 not 2, every 2 us,
//!    5 ms).
//! 2. `_dpk`: `_dpk_bypass_check` (a CAV cut off 2.4 GHz, or an external PA
//!    on the band, which Linux never sets for this chip): then
//!    `_dpk_force_bypass` (DPD off on both paths); else `_dpk_cal_select`:
//!    - the reload check when reload is enabled (`_dpk_reload_check`),
//!      else entry 0 of both paths;
//!    - per path (A, B): the 7 KIP registers and 7 RF registers saved,
//!      `_dpk_information`, `_dpk_init`, TSSI tracking paused when the path
//!      is in TSSI mode;
//!    - per path: RX AGC off, the DRF control, `_dpk_bb_afe_setting`,
//!      `_dpk_main`, then `_dpk_onoff` with its result;
//!    - per path: `_dpk_kip_restore`, the KIP and RF registers back,
//!      `_dpk_bb_afe_restore`, RX AGC on, TSSI tracking resumed;
//!    - the KIP power and clock off.
//!
//!    Then, if RF 0x95 bit 3 of path A reads 1, `rtw8852c_rx_dck` again.
//! 3. TX scheduler restored.
//!
//! `_dpk_main` (gain 1): the RF set-up for DPK mode, `_set_rx_dck`, the
//! KIP preset, the TX AGC forced from BB at 15 dBm, the test pattern for
//! the bandwidth, then `_dpk_agc`, a loop of at most 6 AGC rounds (and 200
//! steps): sync and digital gain (`_dpk_kip_set_rxagc`, `_dpk_sync_check`;
//! a bad sync ends the calibration of the path as failed), the gain loss
//! index and PA scan (`_dpk_gainloss`, `_dpk_pas_read`), TX AGC 3 dB down
//! or 2 dB up within 7..24 dBm, or the RX BB gain adjusted. Then
//! `_dpk_idl_mpa` (the MDPD order, the IDL one-shot, at most 5 re-runs
//! while the sync error bit is set, then order 2 once more),
//! `_dpk_para_query` and `_dpk_on`.
//!
//! Every one-shot (`_dpk_one_shot`) writes its command to R_NCTL_CFG, polls
//! the NCTL report byte (0xbff8) for 0x55 every 10 us for up to 20 ms,
//! waits 10 us and clears R_NCTL_N1. Linux ignores the result everywhere;
//! a poll that times out is counted and named here, and the calibration
//! goes on with whatever the registers hold, as in Linux.
//!
//! BT coex is not told (`rtw89_btc_ntfy_wl_rfk`); see the R6b ledger.

use crate::chan::{Band, Bw, Chan};
use crate::channel_regs as c;
use crate::iqk::{self, BACKUP_RF_REGS, RF_MODE_TX, RX_MODE_POLL_US};
use crate::phy::RfPath;
use crate::prog::{Act, Cond, Prog, Run};
use crate::rfk::{self, Rfk, RfkStep};
use crate::rfk_regs as k;
use crate::rfk_tables_8852c as t;
use crate::tssi_dpk_regs as x;
use crate::txpwr_regs::R_TXPWRB;
use crate::Mmio;

/// RTW8852C_DPK_VER, RTW8852C_RF_REL_VERSION (for a log line).
pub const DPK_VER: u32 = 0xf;
pub const RF_REL_VERSION: u32 = 34;
/// RTW8852C_DPK_RF_PATH, RTW89_DPK_BKUP_NUM.
pub const DPK_RF_PATH: usize = 2;
pub const DPK_BKUP_NUM: usize = 2;

/// enum rtw8852c_dpk_id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DpkId {
    LbkRxiqk = 0x06,
    Sync = 0x10,
    MdpkIdl = 0x11,
    MdpkMpa = 0x12,
    GainLoss = 0x13,
    GainCal = 0x14,
    DpkRxagc = 0x15,
    KipPreset = 0x16,
    KipRestore = 0x17,
    DpkTxagc = 0x19,
    DKipPreset = 0x28,
    DTxagc = 0x29,
    DRxagc = 0x2a,
    DSync = 0x2b,
    DGainLoss = 0x2c,
    DMdpkIdl = 0x2d,
    DGainNorm = 0x2f,
    DKipThermal = 0x30,
    DKipRestore = 0x31,
}

/// _dpk_one_shot's command word: `id << 8 | (0x19 + path * 0x12)`.
pub const fn one_shot_cmd(path: u8, id: DpkId) -> u32 { ((id as u32) << 8) | (0x19 + path as u32 * 0x12) }

/// _dpk_one_shot: the NCTL poll (10 us, 20 ms) and the wait after it.
pub const ONE_SHOT_POLL_US: (u32, u32) = (10, 20_000);
pub const ONE_SHOT_SETTLE_US: u32 = 10;
/// _rx_dck_toggle: RF 0x93 bit 5 every 2 us, 2 ms.
pub const RX_DCK_POLL_US: (u32, u32) = (2, 2000);
/// _dpk_idl_mpa: fsleep(1000) before the IDL one-shot; at most 5 re-runs.
pub const IDL_SETTLE_US: u32 = 1000;
pub const IDL_REK_MAX: u8 = 5;
/// enum rf_mode: RF_RX, RF_DPK.
pub const RF_RX: u32 = 0x3;
pub const RF_DPK: u32 = 0x5;
/// _dpk_main: init_xdbm; _dpk_agc's TX AGC window, round and step limits.
pub const INIT_XDBM: u8 = 15;
pub const TXAGC_MIN_DBM: u8 = 7;
pub const TXAGC_MAX_DBM: u8 = 24;
pub const AGC_ROUNDS: u8 = 6;
pub const AGC_STEP_LIMIT: i32 = 200;
/// _dpk_sync_check thresholds.
pub const SYNC_TH_DC_I: u16 = 200;
pub const SYNC_TH_DC_Q: u16 = 200;
pub const SYNC_TH_CORR: u8 = 170;
/// _dpk_agc: the digital gain window outside which D_SYNC runs again.
pub const DGAIN_MAX: u16 = 0x5fc;
pub const DGAIN_MIN: u16 = 0x556;
/// _dpk_lbk_rxiqk's RX_TONE_IDX (9.25 MHz, Q.2).
pub const RX_TONE_IDX: u32 = 0x00250025;
/// _dpk_cal_select's kip_reg (path B: + 0x100).
pub const KIP_REG: [u32; 7] = [0x813c, 0x8124, 0x8120, 0xc0c4, 0xc0e8, 0xc0d4, 0xc0d8];
/// dpk_par_regs[kidx][k_set] (rtw8852c_rfk.c; path B: + 0x100).
pub const DPK_PAR_REGS: [[u32; 4]; 2] = [[0x8190, 0x8194, 0x8198, 0x81a4], [0x81a8, 0x81c4, 0x81c8, 0x81e8]];
/// _DPK_PARA_TXAGC, _DPK_PARA_THER; the gain scaling field.
pub const DPK_PARA_TXAGC: u32 = 0x0000_fc00;
pub const DPK_PARA_THER: u32 = 0xfc00_0000;
pub const DPK_PARA_GS: u32 = 0x0000_007f;
pub const GS_DEFAULT: u32 = 0x5b;
/// _dpk_kset_query's field of R_RPT_PER.
pub const KSET_FIELD: u32 = 0xe000_0000;
/// _dpk_bypass_rxiqc's value.
pub const RXIQC_BYPASS: u32 = 0x40000002;
/// _dpk_bb_afe_setting's R_UPD_CLK value.
pub const UPD_CLK_DPK: u32 = 0xd801dffd;
/// The wait for RX mode polls RF 0x00 bits 19:16 for "not TX".
const RX_MODE_NAME: &str = "dpk: wait rx mode";

/// _dpk_order_convert.
pub const fn order_convert(op: u32) -> u32 {
    match op { 0 => 0x6, 1 => 0x2, 2 => 0x0, 3 => 0x7, _ => 0xff }
}

/// sign_extend32(v, 11), then abs (_dpk_sync_check, _dpk_pas_read).
pub const fn abs12(v: u32) -> u32 { ((((v << 20) as i32) >> 20).unsigned_abs()) & 0xffff_ffff }

/// enum dpk_pas_result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pas {
    Nor,
    Gt,
    Lt,
}

/// _dpk_pas_read(is_check): (val1 I, val1 Q, val2 I, val2 Q) as read.
pub fn pas_result(v: [u32; 4]) -> Pas {
    let (a, b, cc, d) = (abs12(v[0]), abs12(v[1]), abs12(v[2]), abs12(v[3]));
    let s1 = a.wrapping_mul(a).wrapping_add(b.wrapping_mul(b));
    let s2 = cc.wrapping_mul(cc).wrapping_add(d.wrapping_mul(d));
    if s1 < s2 { Pas::Lt } else if s1 >= s2.wrapping_mul(8) / 5 { Pas::Gt } else { Pas::Nor }
}

/// enum dpk_agc_step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgcStep {
    SyncDgain,
    GainLossIdx,
    GlGtCriterion,
    GlLtCriterion,
    SetTxGain,
}

/// _dpk_agc's choice after the gain loss read.
pub fn gl_step(pas: Pas, gl: u8) -> AgcStep {
    if pas == Pas::Lt && gl > 0 {
        AgcStep::GlLtCriterion
    } else if pas == Pas::Gt && gl == 0 {
        AgcStep::GlGtCriterion
    } else if gl >= 7 {
        AgcStep::GlGtCriterion
    } else if gl == 0 {
        AgcStep::GlLtCriterion
    } else {
        AgcStep::SetTxGain
    }
}

/// `struct rtw89_dpk_bkup_para`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bp {
    /// enum rtw89_band, enum rtw89_bandwidth, the center channel.
    pub band: u8,
    pub bw: u8,
    pub ch: u8,
    pub path_ok: bool,
    pub mdpd_en: u8,
    pub txagc_dpk: u8,
    pub ther_dpk: u8,
    pub gs: u8,
}

/// `struct rtw89_dpk_info` (what the 8852C uses; `is_dpk_enable` and
/// `is_dpk_reload_en` are in `rfk::State`), and what this driver counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DpkState {
    pub bp: [[Bp; DPK_BKUP_NUM]; DPK_RF_PATH],
    pub cur_idx: [u8; DPK_RF_PATH],
    pub cur_k_set: u8,
    pub corr_idx: [[u8; DPK_BKUP_NUM]; DPK_RF_PATH],
    pub corr_val: [[u8; DPK_BKUP_NUM]; DPK_RF_PATH],
    pub dc_i: [[u16; DPK_BKUP_NUM]; DPK_RF_PATH],
    pub dc_q: [[u16; DPK_BKUP_NUM]; DPK_RF_PATH],
    /// Ours, for the log: `_dpk_main`'s result per path ("need check"),
    /// whether the last run was bypassed, AGC rounds and IDL re-runs per
    /// path, "exceed loop limit" warnings, and k-set reads Linux would use
    /// to index past `dpk_par_regs` (see `Dpk`).
    pub fail: [bool; DPK_RF_PATH],
    pub bypassed: bool,
    pub agc_rounds: [u8; DPK_RF_PATH],
    pub idl_rek: [u8; DPK_RF_PATH],
    pub loop_limit: u32,
    pub kset_invalid: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DpkStep {
    More { wait_us: u32 },
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Start,
    Stop,
    Bypass,
    Init(u8),
    /// RX AGC off .. `_set_rx_dck`'s check read.
    Afe(u8),
    /// `_set_rx_dck`: the result read, then the IDAC re-run.
    RxDckRes(u8),
    RxDckFix(u8),
    /// The KIP preset .. the test pattern.
    Preset(u8),
    AgcSync(u8),
    AgcDgain(u8),
    AgcSyncTail(u8),
    AgcGl(u8),
    AgcTxagc(u8),
    AgcRxbb(u8),
    AgcRxbbSet(u8),
    /// `_dpk_idl_mpa`: R_DPK_MPA bit T2 / T1 / T0 read in turn.
    Mpa(u8, u8),
    Idl(u8),
    Rek(u8),
    IdlOv(u8),
    Para(u8),
    On(u8),
    OnTail(u8),
    /// `_dpk_main`'s `_error` tail and `_dpk_onoff`.
    Error(u8),
    Restore(u8),
    /// KIP power and clock off, then RF 0x95 bit 3 of path A.
    ClkOff,
    RxDck,
    Resume,
    Done,
}

const PATHS: [RfPath; 2] = [RfPath::A, RfPath::B];

/// Runs `rtw8852c_dpk(PHY 0)` one bounded step per call.
pub struct Dpk {
    phase: Phase,
    prog: Prog,
    band: Band,
    bw: Bw,
    channel: u8,
    cut: u8,
    avg_thermal: [u8; 2],
    tx_en: u32,
    kip_bkup: [[u32; 7]; 2],
    rf_bkup: [[u32; 7]; 2],
    /// Kept-value slots of the list being run.
    nkeep: usize,
    slot: [usize; 6],
    kset_slot: Option<usize>,
    // _dpk_agc's locals.
    step: AgcStep,
    tmp_dbm: u8,
    gl_idx: u8,
    agc_cnt: u8,
    goout: bool,
    limit: i32,
    is_fail: bool,
    // _dpk_idl_mpa's locals.
    order: u8,
    ov: bool,
    rek: u8,
    rfk: Option<Rfk>,
    pub state: DpkState,
    /// `rtwdev->is_tssi_mode`, `dpk->is_dpk_enable` / `is_dpk_reload_en`,
    /// and the RX DCK state (updated when RX DCK runs again).
    pub rfk_state: rfk::State,
    /// Whether RX DCK ran again after DPK.
    pub rx_dck_ran: bool,
}

const fn one_shot_name(id: DpkId) -> &'static str {
    match id {
        DpkId::LbkRxiqk => "dpk: one-shot LBK_RXIQK",
        DpkId::DKipPreset => "dpk: one-shot D_KIP_PRESET",
        DpkId::DTxagc => "dpk: one-shot D_TXAGC",
        DpkId::DRxagc => "dpk: one-shot D_RXAGC",
        DpkId::DSync => "dpk: one-shot D_SYNC",
        DpkId::DGainLoss => "dpk: one-shot D_GAIN_LOSS",
        DpkId::DMdpkIdl => "dpk: one-shot D_MDPK_IDL",
        DpkId::DGainNorm => "dpk: one-shot D_GAIN_NORM",
        DpkId::DKipRestore => "dpk: one-shot D_KIP_RESTORE",
        _ => "dpk: one-shot",
    }
}

impl Dpk {
    /// `state`: what the last DPK left (`ChannelState::dpk`); `rfk_state`:
    /// TSSI mode, the DPK switches and the RX DCK state; `avg_thermal`: for
    /// the RX DCK that may follow; `cut`: `hal->cv`.
    pub fn new(ch: &Chan, state: DpkState, rfk_state: rfk::State, avg_thermal: [u8; 2], cut: u8) -> Self {
        Self {
            phase: Phase::Start, prog: Prog::new(), band: ch.band, bw: ch.bw, channel: ch.channel, cut, avg_thermal, tx_en: 0,
            kip_bkup: [[0; 7]; 2], rf_bkup: [[0; 7]; 2], nkeep: 0, slot: [0; 6], kset_slot: None, step: AgcStep::SyncDgain,
            tmp_dbm: INIT_XDBM, gl_idx: 0, agc_cnt: 0, goout: false, limit: AGC_STEP_LIMIT, is_fail: false, order: 0, ov: false,
            rek: 0, rfk: None, state, rfk_state, rx_dck_ran: false,
        }
    }

    pub fn done(&self) -> bool { self.phase == Phase::Done }
    pub fn tx_en(&self) -> u32 { self.tx_en }
    /// Polls that never saw their value, and the last one's name. (An RX
    /// DCK run after DPK flags its own in `rfk_state.rx_dck_timeout`.)
    pub fn timeouts(&self) -> (u32, Option<&'static str>) { (self.prog.timeouts, self.prog.last_timeout) }
    pub(crate) fn prog_rf_busy(&self) -> u32 { self.prog.rf_busy_timeouts }

    /// The path being calibrated.
    pub fn path(&self) -> Option<u8> {
        match self.phase {
            Phase::Init(p) | Phase::Afe(p) | Phase::RxDckRes(p) | Phase::RxDckFix(p) | Phase::Preset(p) | Phase::AgcSync(p)
            | Phase::AgcDgain(p) | Phase::AgcSyncTail(p) | Phase::AgcGl(p) | Phase::AgcTxagc(p) | Phase::AgcRxbb(p)
            | Phase::AgcRxbbSet(p) | Phase::Mpa(p, _) | Phase::Idl(p) | Phase::Rek(p) | Phase::IdlOv(p) | Phase::Para(p)
            | Phase::On(p) | Phase::OnTail(p) | Phase::Error(p) | Phase::Restore(p) => Some(p),
            _ => None,
        }
    }

    pub fn current(&self) -> Option<&'static str> {
        Some(match self.phase {
            Phase::Start | Phase::Stop => "dpk: stop tx, wait rx mode",
            Phase::Bypass => "dpk: force bypass",
            Phase::Init(_) => "dpk: backup, init",
            Phase::Afe(_) | Phase::RxDckRes(_) | Phase::RxDckFix(_) => "dpk: bb/afe, rf setting, rx dck",
            Phase::Preset(_) => "dpk: kip preset, txagc",
            Phase::AgcSync(_) | Phase::AgcDgain(_) | Phase::AgcSyncTail(_) => "dpk: agc sync/dgain",
            Phase::AgcGl(_) => "dpk: agc gain loss",
            Phase::AgcTxagc(_) => "dpk: agc txagc",
            Phase::AgcRxbb(_) | Phase::AgcRxbbSet(_) => "dpk: agc rxbb",
            Phase::Mpa(..) | Phase::Idl(_) | Phase::Rek(_) | Phase::IdlOv(_) => "dpk: idl mpa",
            Phase::Para(_) | Phase::On(_) | Phase::OnTail(_) => "dpk: para, on",
            Phase::Error(_) => "dpk: main end, onoff",
            Phase::Restore(_) => "dpk: restore",
            Phase::ClkOff => "dpk: kip clock off",
            Phase::RxDck => return self.rfk.as_ref().and_then(|r| r.current()),
            Phase::Resume => "dpk: resume tx",
            Phase::Done => return None,
        })
    }

    // ---- list helpers ----

    fn bb(&mut self, reg: u32, mask: u32, v: u32) { self.prog.push(Act::Bb(reg, mask, v)); }
    fn rf(&mut self, p: u8, addr: u32, mask: u32, v: u32) { self.prog.push(Act::Rf(PATHS[p as usize], addr, mask, v)); }
    fn keep_bb(&mut self, reg: u32, mask: u32) -> usize {
        self.prog.push(Act::BbRead(reg, mask));
        self.nkeep += 1;
        self.nkeep - 1
    }
    fn keep_rf(&mut self, p: u8, addr: u32, mask: u32) -> usize {
        self.prog.push(Act::RfRead(PATHS[p as usize], addr, mask));
        self.nkeep += 1;
        self.nkeep - 1
    }
    fn kidx(&self, p: u8) -> usize { self.state.cur_idx[p as usize] as usize & 1 }
    fn dpd_ch0a(&self, p: u8) -> u32 { x::R_DPD_CH0A + ((p as u32) << 8) + ((self.kidx(p) as u32) << 2) }

    /// _dpk_one_shot.
    fn one_shot(&mut self, p: u8, id: DpkId) {
        self.bb(c::R_NCTL_CFG, c::MASKDWORD, one_shot_cmd(p, id));
        self.prog.push(Act::PollBb(iqk::NCTL_DONE_REG, c::MASKBYTE0, Cond::Eq(iqk::NCTL_DONE), ONE_SHOT_POLL_US, one_shot_name(id)));
        self.nkeep += 1;
        self.prog.push(Act::Sleep(ONE_SHOT_SETTLE_US));
        self.prog.push(Act::BbClr(c::R_NCTL_N1, c::MASKBYTE0));
    }

    /// _dpk_kip_control_rfc.
    fn rfc(&mut self, p: u8, by_kip: bool) { self.bb(c::R_UPD_CLK + ((p as u32) << 13), x::B_IQK_RFC_ON, by_kip as u32); }

    /// _dpk_txpwr_bb_force.
    fn txpwr_bb_force(&mut self, p: u8, force: bool) {
        self.bb(R_TXPWRB + ((p as u32) << 13), x::B_TXPWRB_ON, force as u32);
        self.bb(x::R_TXPWRB_H + ((p as u32) << 13), x::B_TXPWRB_RDY, force as u32);
    }

    /// _dpk_tssi_pause.
    fn tssi_pause(&mut self, p: u8, pause: bool) {
        self.bb(k::R_P0_TSSI_TRK + ((p as u32) << 13), k::B_P0_TSSI_TRK_EN, pause as u32);
    }

    /// _dpk_kip_set_txagc (with _dpk_kset_query).
    fn set_txagc(&mut self, p: u8, dbm: u8, from_bb: bool) {
        if from_bb {
            let dbm = dbm.clamp(TXAGC_MIN_DBM, TXAGC_MAX_DBM) as u32;
            self.bb(R_TXPWRB + ((p as u32) << 13), x::B_TXPWRB_VAL, dbm << 2);
        }
        self.one_shot(p, DpkId::DTxagc);
        self.bb(x::R_KIP_RPT + ((p as u32) << 8), x::B_KIP_RPT_SEL, 0x10);
        self.kset_slot = Some(self.keep_bb(x::R_RPT_PER + ((p as u32) << 8), KSET_FIELD));
    }

    /// _rx_dck_toggle.
    fn rx_dck_toggle(&mut self, p: u8) {
        self.rf(p, k::RR_DCK, k::RR_DCK_LV, 0x0);
        self.rf(p, k::RR_DCK, k::RR_DCK_LV, 0x1);
        self.prog.push(Act::PollRf(PATHS[p as usize], k::RR_DCK1, k::RR_DCK1_DONE, Cond::NonZero, RX_DCK_POLL_US, "dpk: rx dck toggle"));
        self.nkeep += 1;
        self.rf(p, k::RR_DCK, k::RR_DCK_LV, 0x0);
    }

    /// _dpk_onoff.
    fn onoff(&mut self, p: u8, off: bool) {
        let bp = self.state.bp[p as usize][self.kidx(p)];
        let val = if self.rfk_state.dpk_enable && !off && bp.path_ok { bp.mdpd_en as u32 } else { 0 };
        self.bb(self.dpd_ch0a(p), x::B_DPD_MEN, val);
    }

    /// dpk_par_regs[kidx][cur_k_set] + path; `None` where Linux would index
    /// past the table (k set read as 0, or above 4).
    fn par_reg(&self, p: u8) -> Option<u32> {
        let ks = self.state.cur_k_set as usize;
        if ks >= 4 { return None; }
        Some(DPK_PAR_REGS[self.kidx(p)][ks] + ((p as u32) << 8))
    }

    // ---- lists ----

    fn stop_list(&mut self) {
        self.prog.push(Act::MacRead(c::R_AX_CTN_DRV_TXEN));
        self.prog.push(Act::CmacGuard(1));
        self.prog.push(Act::Mac(c::R_AX_CTN_DRV_TXEN, c::B_AX_CTN_TXEN_ALL_MASK_V1, 0));
        for path in PATHS {
            self.prog.push(Act::PollRf(path, c::RR_MOD, c::RR_MOD_MASK, Cond::Ne(RF_MODE_TX), RX_MODE_POLL_US, RX_MODE_NAME));
        }
    }

    /// _dpk_bypass_check: a CAV cut off 2.4 GHz. (`fem->epa_*` is never
    /// set for the 8852C in Linux.)
    fn bypass(&self) -> bool { self.cut == crate::channel::CHIP_CAV && self.band != Band::G2 }

    /// The reload part of _dpk_cal_select (writes only; the state changes
    /// as Linux's).
    fn reload_list(&mut self) {
        if self.rfk_state.dpk_reload_en {
            for p in 0..2u8 {
                let i = p as usize;
                let mut reloaded = false;
                for idx in 0..DPK_BKUP_NUM {
                    let bp = self.state.bp[i][idx];
                    if self.band as u8 != bp.band || self.channel != bp.ch { continue; }
                    self.bb(c::R_COEF_SEL + ((p as u32) << 8), x::B_COEF_SEL_MDPD, idx as u32);
                    self.state.cur_idx[i] = idx as u8;
                    reloaded = true;
                }
                if !reloaded && self.state.bp[i][0].ch != 0 {
                    self.state.cur_idx[i] = (self.state.cur_idx[i] == 0) as u8;
                } else {
                    self.onoff(p, false);
                }
            }
        } else {
            self.state.cur_idx = [0; 2];
        }
    }

    fn init_list(&mut self, p: u8) {
        let o = (p as u32) << 8;
        for reg in KIP_REG { self.keep_bb(reg + o, c::MASKDWORD); }
        for addr in BACKUP_RF_REGS { self.keep_rf(p, addr, c::RFREG_MASK); }
        // _dpk_information, _dpk_init.
        let ki = self.kidx(p);
        let bp = &mut self.state.bp[p as usize][ki];
        bp.band = self.band as u8;
        bp.ch = self.channel;
        bp.bw = self.bw as u8;
        bp.path_ok = false;
        if self.rfk_state.is_tssi_mode[p as usize] { self.tssi_pause(p, true); }
    }

    /// RX AGC off, the DRF control, _dpk_bb_afe_setting, then _dpk_main up
    /// to _set_rx_dck's check read.
    fn afe_list(&mut self, p: u8) {
        let pp = p as u32;
        iqk::push_disable_rxagc(&mut self.prog, p, 0x0);
        self.rf(p, c::RR_BBDC, c::RR_BBDC_SEL, 0x0);
        // _dpk_bb_afe_setting.
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A0 << pp, 0x1);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A1 << pp, 0x0);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A2 << pp, 0x1);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A3 << pp, 0x0);
        self.bb(c::R_UPD_CLK + (pp << 13), c::MASKDWORD, UPD_CLK_DPK);
        iqk::push_txck_force(&mut self.prog, p, iqk::DAC_960M);
        iqk::push_rxck_force(&mut self.prog, p, iqk::ADC_1920M);
        self.bb(c::R_P0_NRBW + (pp << 13), c::B_P0_NRBW_DBG, 0x1);
        self.bb(c::R_ANAPAR_PW15, x::MASKBYTE3, 0x1f);
        self.bb(c::R_ANAPAR_PW15, x::MASKBYTE3, 0x13);
        self.bb(c::R_ANAPAR, x::MASKHWORD, 0x0001);
        self.bb(c::R_ANAPAR, x::MASKHWORD, 0x0041);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A1 << pp, 0x1);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A3 << pp, 0x1);
        // _dpk_main.
        self.rfc(p, false);
        self.rf(p, c::RR_RSV1, c::RR_RSV1_RST, 0x0);
        self.rf(p, c::RR_BBDC, c::RFREG_MASK, 0x03ffd);
        self.rf_setting(p);
        // _set_rx_dck(is_afe false).
        self.rf(p, k::RR_DCK1, k::RR_DCK1_CLR, 0x0);
        self.rx_dck_toggle(p);
        self.slot[0] = self.keep_rf(p, k::RR_DCKC, k::RR_DCKC_CHK);
    }

    /// _dpk_rf_setting (gain 1; BIT(dbcc_en) is BIT(0)).
    fn rf_setting(&mut self, p: u8) {
        let bp = self.state.bp[p as usize][self.kidx(p)];
        if bp.band == Band::G2 as u8 {
            self.rf(p, c::RR_MOD, c::RFREG_MASK, 0x50121 | 1);
            self.rf(p, x::RR_MOD_V1, c::RR_MOD_MASK, RF_DPK);
            self.rf(p, c::RR_RXBB, x::RR_RXBB_ATTC, 0x2);
            self.rf(p, c::RR_RXBB, x::RR_RXBB_ATTR, 0x4);
            self.rf(p, x::RR_LUTDBG, x::RR_LUTDBG_TIA, 0x1);
            self.rf(p, x::RR_TIA, x::RR_TIA_N6, 0x1);
            for addr in [c::RR_MOD, c::RR_RXBB, x::RR_TIA, x::RR_BTC, x::RR_LUTDBG, 0x1001a] {
                self.prog.push(Act::RfPeek(PATHS[p as usize], addr));
            }
        } else {
            self.rf(p, c::RR_MOD, c::RFREG_MASK, 0x50101 | 1);
            self.rf(p, x::RR_MOD_V1, c::RR_MOD_MASK, RF_DPK);
            if bp.band == Band::G6 as u8 && bp.ch >= 161 { self.rf(p, x::RR_IQGEN, x::RR_IQGEN_BIAS, 0x8); }
            self.rf(p, x::RR_LOGEN, x::RR_LOGEN_RPT, 0xd);
            self.rf(p, x::RR_TXAC, x::RR_TXAC_IQG, 0x8);
            self.rf(p, c::RR_RXA2, x::RR_RXA2_ATT, 0x0);
            self.rf(p, x::RR_TXIQK, x::RR_TXIQK_ATT2, 0x3);
            self.rf(p, x::RR_LUTDBG, x::RR_LUTDBG_TIA, 0x1);
            self.rf(p, x::RR_TIA, x::RR_TIA_N6, 0x1);
            if bp.bw == Bw::B160 as u8 { self.rf(p, c::RR_RXBB2, c::RR_RXBB2_EBW, 0x0); }
        }
    }

    /// _dpk_kip_pwr_clk_onoff(true), _dpk_kip_preset_8852c,
    /// _dpk_txpwr_bb_force(true), _dpk_kip_set_txagc(init), _dpk_tpg_sel.
    fn preset_list(&mut self, p: u8) {
        let ki = self.kidx(p) as u32;
        self.prog.push(Act::Table(&t::DPK_KIP_PWR_CLK_ON_DEFS));
        let m = self.keep_rf(p, c::RR_MOD, c::RFREG_MASK);
        self.prog.push(Act::BbKept(x::R_KIP_MOD, x::B_KIP_MOD, m as u8));
        let sel = if self.cut == crate::channel::CHIP_CAV { 0x01 } else { 0x0c };
        self.bb(self.dpd_ch0a(p), x::B_DPD_SEL, sel);
        self.rfc(p, true);
        self.bb(c::R_COEF_SEL + ((p as u32) << 8), x::B_COEF_SEL_MDPD, ki);
        self.one_shot(p, DpkId::DKipPreset);
        self.txpwr_bb_force(p, true);
        self.set_txagc(p, INIT_XDBM, true);
        let (f, w) = match self.bw {
            Bw::B160 => (0x3, 0x0180ff30),
            Bw::B80 => (0x0, 0xffe0fa00),
            Bw::B40 => (0x2, 0xff4009e0),
            Bw::B20 => (0x1, 0xf9f007d0),
        };
        self.bb(x::R_TPG_MOD, x::B_TPG_MOD_F, f);
        self.bb(x::R_TPG_SEL, c::MASKDWORD, w);
    }

    /// _dpk_kip_set_rxagc, then _dpk_sync_check's reads.
    fn agc_sync_list(&mut self, p: u8) {
        self.rfc(p, false);
        let m = self.keep_rf(p, c::RR_MOD, c::RFREG_MASK);
        self.prog.push(Act::BbKept(x::R_KIP_MOD, x::B_KIP_MOD, m as u8));
        self.rfc(p, true);
        self.one_shot(p, DpkId::DRxagc);
        self.bb(x::R_KIP_RPT1, x::B_KIP_RPT1_SEL, 0x0);
        self.slot[0] = self.keep_bb(x::R_RPT_COM, x::B_PRT_COM_CORI);
        self.slot[1] = self.keep_bb(x::R_RPT_COM, x::B_PRT_COM_CORV);
        self.bb(x::R_KIP_RPT1, x::B_KIP_RPT1_SEL, 0x9);
        self.slot[2] = self.keep_bb(x::R_RPT_COM, x::B_PRT_COM_DCI);
        self.slot[3] = self.keep_bb(x::R_RPT_COM, x::B_PRT_COM_DCQ);
        self.bb(x::R_KIP_RPT1, x::B_KIP_RPT1_SEL, 0x8);
        self.prog.push(Act::BbPeek(x::R_RPT_COM));
        self.bb(x::R_KIP_RPT1, x::B_KIP_RPT1_SEL, 0x31);
        self.prog.push(Act::BbPeek(x::R_RPT_COM));
        self.prog.push(Act::BbPeek(x::R_RPT_COM));
    }

    /// _dpk_dgain_read; `keep`: the value decides (else it is only logged).
    fn dgain_read(&mut self, keep: bool) {
        self.prog.push(Act::BbClr(x::R_KIP_RPT1, x::B_KIP_RPT1_SEL));
        if keep { self.slot[0] = self.keep_bb(x::R_RPT_COM, x::B_PRT_COM_DCI); } else { self.prog.push(Act::BbPeek(x::R_RPT_COM)); }
    }

    /// _dpk_lbk_rxiqk.
    fn lbk_rxiqk(&mut self, p: u8) {
        let o = (p as u32) << 8;
        self.bb(x::R_DPD_V1 + o, x::B_DPD_LBK, 0x1);
        self.bb(x::R_MDPK_RX_DCK, x::B_MDPK_RX_DCK_EN, 0x1);
        self.rfc(p, false);
        let rxbb = self.keep_rf(p, c::RR_MOD, x::RR_MOD_M_RXBB);
        let rf11 = self.keep_rf(p, c::RR_TXIG, c::RFREG_MASK);
        let r81cc = self.keep_bb(c::R_KIP_IQP + o, x::B_KIP_IQP_SW);
        self.rf(p, c::RR_TXIG, c::RR_TXIG_GR0, 0x0);
        self.rf(p, c::RR_TXIG, c::RR_TXIG_GR1, 0x3);
        self.rf(p, c::RR_TXIG, c::RR_TXIG_TG, 0xd);
        self.rf(p, c::RR_MOD, x::RR_MOD_M_RXBB, 0x1f);
        self.bb(c::R_KIP_IQP + o, c::B_KIP_IQP_IQSW, 0x12);
        self.bb(c::R_KIP_IQP + o, x::B_KIP_IQP_SW, 0x3);
        self.rfc(p, true);
        self.bb(c::R_IQK_DIF4, c::MASKDWORD, RX_TONE_IDX);
        self.one_shot(p, DpkId::LbkRxiqk);
        self.prog.push(Act::BbPeek(c::R_RXIQC + o));
        self.rfc(p, false);
        let path = PATHS[p as usize];
        self.prog.push(Act::RfKept { path, addr: c::RR_TXIG, mask: c::RFREG_MASK, idx: rf11 as u8, clear: 0, set: 0 });
        self.prog.push(Act::RfKept { path, addr: c::RR_MOD, mask: x::RR_MOD_M_RXBB, idx: rxbb as u8, clear: 0, set: 0 });
        self.prog.push(Act::BbKept(c::R_KIP_IQP + o, x::B_KIP_IQP_SW, r81cc as u8));
        self.bb(x::R_MDPK_RX_DCK, x::B_MDPK_RX_DCK_EN, 0x0);
        self.bb(x::R_KPATH_CFG, x::B_KPATH_CFG_ED, 0x0);
        self.bb(x::R_LOAD_COEF + o, x::B_LOAD_COEF_DI, 0x1);
        self.rfc(p, true);
    }

    /// _dpk_gainloss, then _dpk_pas_read(true).
    fn agc_gl_list(&mut self, p: u8) {
        let o = (p as u32) << 8;
        self.one_shot(p, DpkId::DGainLoss);
        self.set_txagc(p, 0xff, false);
        self.bb(x::R_DPK_GL + o, x::B_DPK_GL_A1, 0x0);
        self.bb(x::R_DPK_GL + o, x::B_DPK_GL_A0, 0x0);
        self.bb(x::R_KIP_RPT1, x::B_KIP_RPT1_SEL, 0x6);
        self.bb(x::R_DPK_CFG2, x::B_DPK_CFG2_ST, 0x1);
        self.slot[0] = self.keep_bb(x::R_RPT_COM, x::B_PRT_COM_GL);
        self.bb(x::R_KIP_RPT1, x::MASKBYTE2, 0x06);
        self.bb(x::R_DPK_CFG2, x::B_DPK_CFG2_ST, 0x0);
        self.bb(x::R_DPK_CFG3, x::MASKBYTE2, 0x08);
        self.bb(x::R_DPK_CFG3, x::MASKBYTE3, 0x00);
        self.slot[1] = self.keep_bb(x::R_RPT_COM, x::MASKHWORD);
        self.slot[2] = self.keep_bb(x::R_RPT_COM, x::MASKLWORD);
        self.bb(x::R_DPK_CFG3, x::MASKBYTE3, 0x1f);
        self.slot[3] = self.keep_bb(x::R_RPT_COM, x::MASKHWORD);
        self.slot[4] = self.keep_bb(x::R_RPT_COM, x::MASKLWORD);
    }

    /// The start of _dpk_idl_mpa once the order is known, through the
    /// sync error read.
    fn idl_list(&mut self, p: u8) {
        self.prog.push(Act::Table(order_table(self.order)));
        self.bb(x::R_DPK_IDL, x::B_DPK_IDL, 0x0);
        self.prog.push(Act::Sleep(IDL_SETTLE_US));
        self.one_shot(p, DpkId::DMdpkIdl);
        self.bb(x::R_KIP_RPT1, x::B_KIP_RPT1_SEL, 0x0);
        self.prog.push(Act::BbPeek(x::R_RPT_COM));
        self.bb(x::R_KIP_RPT1, x::B_KIP_RPT1_SEL, 0xf);
        self.slot[0] = self.keep_bb(x::R_RPT_COM, x::B_PRT_COM_SYNERR);
    }

    fn rek_list(&mut self, p: u8) {
        self.one_shot(p, DpkId::DMdpkIdl);
        self.bb(x::R_KIP_RPT1, x::B_KIP_RPT1_SEL, 0xf);
        self.slot[0] = self.keep_bb(x::R_RPT_COM, x::B_PRT_COM_SYNERR);
    }

    /// _dpk_main's `_error` tail, then _dpk_onoff(path, is_fail).
    fn error_list(&mut self, p: u8) {
        self.rfc(p, false);
        self.rf(p, c::RR_MOD, c::RR_MOD_MASK, RF_RX);
        self.state.fail[p as usize] = self.is_fail;
        self.onoff(p, self.is_fail);
    }

    fn restore_list(&mut self, p: u8) {
        let pp = p as u32;
        let o = pp << 8;
        // _dpk_kip_restore.
        self.one_shot(p, DpkId::DKipRestore);
        self.rfc(p, false);
        self.txpwr_bb_force(p, false);
        // _dpk_reload_kip, _rfk_restore_rf_reg.
        for (n, reg) in KIP_REG.into_iter().enumerate() { self.bb(reg + o, c::MASKDWORD, self.kip_bkup[p as usize][n]); }
        for (n, addr) in BACKUP_RF_REGS.into_iter().enumerate() { self.rf(p, addr, c::RFREG_MASK, self.rf_bkup[p as usize][n]); }
        // _dpk_bb_afe_restore.
        self.bb(c::R_P0_NRBW + (pp << 13), c::B_P0_NRBW_DBG, 0x0);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A0 << pp, 0x1);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A1 << pp, 0x0);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A2 << pp, 0x1);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A3 << pp, 0x0);
        self.bb(c::R_UPD_CLK + (pp << 13), c::MASKDWORD, 0x00000000);
        self.bb(c::R_P0_RXCK + (pp << 13), x::B_P0_TXCK_ALL, 0x00);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A0 << pp, 0x0);
        self.bb(c::R_ADC_FIFO, c::B_ADC_FIFO_A2 << pp, 0x0);
        iqk::push_disable_rxagc(&mut self.prog, p, 0x1);
        if self.rfk_state.is_tssi_mode[p as usize] { self.tssi_pause(p, false); }
    }

    // ---- decisions ----

    /// The _dpk_agc loop condition: `!goout && agc_cnt < 6 && --limit > 0`.
    fn agc_continue(&mut self) -> bool {
        if self.goout || self.agc_cnt >= AGC_ROUNDS { return false; }
        self.limit -= 1;
        self.limit > 0
    }

    /// Runs the AGC step `self.step` (its list), or leaves the loop.
    fn agc_next(&mut self, p: u8) -> Phase {
        if !self.agc_continue() {
            if self.limit <= 0 { self.state.loop_limit += 1; }
            self.state.agc_rounds[p as usize] = self.agc_cnt;
            return self.agc_done(p);
        }
        self.agc_run(p)
    }

    fn agc_run(&mut self, p: u8) -> Phase {
        match self.step {
            AgcStep::SyncDgain => { self.agc_sync_list(p); Phase::AgcSync(p) }
            AgcStep::GainLossIdx => { self.agc_gl_list(p); Phase::AgcGl(p) }
            AgcStep::GlGtCriterion | AgcStep::GlLtCriterion => {
                let gt = self.step == AgcStep::GlGtCriterion;
                if gt && self.tmp_dbm <= TXAGC_MIN_DBM || !gt && self.tmp_dbm >= TXAGC_MAX_DBM {
                    self.goout = true;
                } else {
                    self.tmp_dbm = if gt { self.tmp_dbm.saturating_sub(3).max(TXAGC_MIN_DBM) } else { (self.tmp_dbm + 2).min(TXAGC_MAX_DBM) };
                    self.set_txagc(p, self.tmp_dbm, true);
                }
                self.step = AgcStep::SyncDgain;
                self.agc_cnt += 1;
                Phase::AgcTxagc(p)
            }
            AgcStep::SetTxGain => {
                self.rfc(p, false);
                self.slot[0] = self.keep_rf(p, c::RR_MOD, x::RR_MOD_M_RXBB);
                Phase::AgcRxbb(p)
            }
        }
    }

    /// After _dpk_agc: `_error` when it failed, else _dpk_idl_mpa.
    fn agc_done(&mut self, p: u8) -> Phase {
        if self.is_fail {
            self.error_list(p);
            return Phase::Error(p);
        }
        self.bb(x::R_LDL_NORM, x::B_LDL_NORM_MA, 0x1);
        self.slot[0] = self.keep_bb(x::R_DPK_MPA, x::B_DPK_MPA_T2);
        Phase::Mpa(p, 0)
    }

    /// The list is through: what it read decides the next one.
    fn next(&mut self) {
        let kept = |s: &Self, i: usize| s.prog.kept(i);
        if let Some(i) = self.kset_slot.take() {
            self.state.cur_k_set = (kept(self, i) as u8).wrapping_sub(1);
            if self.state.cur_k_set >= 4 { self.state.kset_invalid += 1; }
        }
        let s = self.slot.map(|i| kept(self, i));
        let phase = self.phase;
        let first = kept(self, 0);
        let mut kip = [0u32; 7];
        let mut rfv = [0u32; 7];
        if let Phase::Init(_) = phase {
            for n in 0..7 { kip[n] = kept(self, n); rfv[n] = kept(self, 7 + n); }
        }
        self.prog.clear();
        self.nkeep = 0;
        self.phase = match phase {
            Phase::Start => { self.stop_list(); Phase::Stop }
            Phase::Stop => {
                // The stop list kept the TX enables first.
                self.tx_en = first;
                if self.bypass() {
                    self.state.bypassed = true;
                    // _dpk_force_bypass, then the RX DCK check read.
                    for p in 0..2u8 { self.onoff(p, true); }
                    self.slot[0] = self.keep_rf(0, k::RR_DCKC, k::RR_DCKC_CHK);
                    Phase::Bypass
                } else {
                    self.state.bypassed = false;
                    self.reload_list();
                    self.init_list(0);
                    Phase::Init(0)
                }
            }
            Phase::Bypass => self.after_cal(s[0]),
            Phase::Init(p) => {
                self.kip_bkup[p as usize] = kip;
                self.rf_bkup[p as usize] = rfv;
                if p == 0 { self.init_list(1); Phase::Init(1) } else { self.start_path(0) }
            }
            Phase::Afe(p) => {
                if s[0] == 0 { self.preset_list(p); Phase::Preset(p) } else {
                    self.slot[0] = self.keep_rf(p, k::RR_DCK, k::RR_DCK_DONE);
                    Phase::RxDckRes(p)
                }
            }
            Phase::RxDckRes(p) => {
                let res = s[0];
                if res > 1 {
                    self.rf(p, c::RR_RXBB2, k::RR_RXBB2_IDAC, res);
                    self.rx_dck_toggle(p);
                    self.rf(p, c::RR_RXBB2, k::RR_RXBB2_IDAC, 0x1);
                    Phase::RxDckFix(p)
                } else {
                    self.preset_list(p);
                    Phase::Preset(p)
                }
            }
            Phase::RxDckFix(p) => { self.preset_list(p); Phase::Preset(p) }
            Phase::Preset(p) => {
                self.step = AgcStep::SyncDgain;
                self.tmp_dbm = INIT_XDBM;
                self.gl_idx = 0;
                self.agc_cnt = 0;
                self.goout = false;
                self.limit = AGC_STEP_LIMIT;
                self.is_fail = false;
                // The do-while body runs once before the condition.
                self.agc_run(p)
            }
            Phase::AgcSync(p) => {
                let (i, ki) = (p as usize, self.kidx(p));
                let (cori, corv) = (s[0] as u8, s[1] as u8);
                let (dci, dcq) = (abs12(s[2]) as u16, abs12(s[3]) as u16);
                self.state.corr_idx[i][ki] = cori;
                self.state.corr_val[i][ki] = corv;
                self.state.dc_i[i][ki] = dci;
                self.state.dc_q[i][ki] = dcq;
                self.is_fail = dci > SYNC_TH_DC_I || dcq > SYNC_TH_DC_Q || corv < SYNC_TH_CORR;
                if self.is_fail {
                    self.goout = true;
                    self.agc_next(p)
                } else {
                    self.dgain_read(true);
                    Phase::AgcDgain(p)
                }
            }
            Phase::AgcDgain(p) => {
                let dgain = s[0] as u16;
                if dgain > DGAIN_MAX || dgain < DGAIN_MIN {
                    self.one_shot(p, DpkId::DSync);
                    self.dgain_read(false);
                }
                if self.agc_cnt == 0 {
                    if self.state.bp[p as usize][self.kidx(p)].band == Band::G2 as u8 {
                        // _dpk_bypass_rxiqc.
                        let o = (p as u32) << 8;
                        self.bb(x::R_DPD_V1 + o, x::B_DPD_LBK, 0x1);
                        self.bb(c::R_RXIQC + o, c::MASKDWORD, RXIQC_BYPASS);
                    } else {
                        self.lbk_rxiqk(p);
                    }
                }
                self.step = AgcStep::GainLossIdx;
                Phase::AgcSyncTail(p)
            }
            Phase::AgcSyncTail(p) | Phase::AgcTxagc(p) | Phase::AgcRxbbSet(p) => self.agc_next(p),
            Phase::AgcGl(p) => {
                self.gl_idx = s[0] as u8;
                let pas = pas_result([s[1], s[2], s[3], s[4]]);
                self.step = gl_step(pas, self.gl_idx);
                self.agc_next(p)
            }
            Phase::AgcRxbb(p) => {
                let rxbb = s[0] + self.gl_idx as u32;
                let rxbb = if rxbb > 0x1f { 0x1f } else { rxbb };
                self.rf(p, c::RR_MOD, x::RR_MOD_M_RXBB, rxbb);
                self.rfc(p, true);
                self.goout = true;
                Phase::AgcRxbbSet(p)
            }
            Phase::Mpa(p, n) => {
                let bw = self.bw;
                let order = match (n, s[0] == 1) {
                    (0, true) => Some(2),
                    (1, true) => Some(1),
                    (2, true) => Some(0),
                    (2, false) => Some(match bw { Bw::B20 => 2, Bw::B40 | Bw::B80 => 1, Bw::B160 => 0 }),
                    _ => None,
                };
                match order {
                    Some(o) => { self.order = o; self.idl_list(p); Phase::Idl(p) }
                    None => {
                        let mask = if n == 0 { x::B_DPK_MPA_T1 } else { x::B_DPK_MPA_T0 };
                        self.slot[0] = self.keep_bb(x::R_DPK_MPA, mask);
                        Phase::Mpa(p, n + 1)
                    }
                }
            }
            Phase::Idl(p) | Phase::Rek(p) => {
                if phase == Phase::Idl(p) { self.rek = 0; } else { self.rek += 1; }
                self.ov = s[0] == 1;
                if self.rek < IDL_REK_MAX && self.ov {
                    self.rek_list(p);
                    Phase::Rek(p)
                } else {
                    self.state.idl_rek[p as usize] = self.rek;
                    if self.ov {
                        self.prog.push(Act::Table(order_table(2)));
                        self.one_shot(p, DpkId::DMdpkIdl);
                        Phase::IdlOv(p)
                    } else {
                        self.para_list(p)
                    }
                }
            }
            Phase::IdlOv(p) => self.para_list(p),
            Phase::Para(p) => {
                let (i, ki) = (p as usize, self.kidx(p));
                if self.par_reg(p).is_some() {
                    self.state.bp[i][ki].txagc_dpk = ((s[0] & DPK_PARA_TXAGC) >> 10) as u8;
                    self.state.bp[i][ki].ther_dpk = ((s[0] & DPK_PARA_THER) >> 26) as u8;
                }
                // _dpk_on.
                let o = (p as u32) << 8;
                self.bb(x::R_LOAD_COEF + o, x::B_LOAD_COEF_MDPD, 0x1);
                self.bb(x::R_LOAD_COEF + o, x::B_LOAD_COEF_MDPD, 0x0);
                self.slot[0] = self.keep_bb(x::R_LDL_NORM, x::B_LDL_NORM_OP);
                Phase::On(p)
            }
            Phase::On(p) => {
                let (i, ki) = (p as usize, self.kidx(p));
                self.bb(self.dpd_ch0a(p), x::B_DPD_ORDER, order_convert(s[0]));
                let ks = self.state.cur_k_set as u32;
                self.state.bp[i][ki].mdpd_en = 1u32.checked_shl(ks).unwrap_or(0) as u8;
                self.state.bp[i][ki].path_ok = true;
                self.bb(self.dpd_ch0a(p), x::B_DPD_MEN, self.state.bp[i][ki].mdpd_en as u32);
                // _dpk_gain_normalize_8852c(is_execute false).
                if let Some(reg) = self.par_reg(p) {
                    self.bb(reg, DPK_PARA_GS, GS_DEFAULT);
                    self.slot[0] = self.keep_bb(reg, DPK_PARA_GS);
                }
                Phase::OnTail(p)
            }
            Phase::OnTail(p) => {
                if self.par_reg(p).is_some() {
                    let ki = self.kidx(p);
                    self.state.bp[p as usize][ki].gs = s[0] as u8;
                }
                self.error_list(p);
                Phase::Error(p)
            }
            Phase::Error(0) => self.start_path(1),
            Phase::Error(_) => { self.restore_list(0); Phase::Restore(0) }
            Phase::Restore(0) => { self.restore_list(1); Phase::Restore(1) }
            Phase::Restore(_) => {
                self.prog.push(Act::Table(&t::DPK_KIP_PWR_CLK_OFF_DEFS));
                self.slot[0] = self.keep_rf(0, k::RR_DCKC, k::RR_DCKC_CHK);
                Phase::ClkOff
            }
            Phase::ClkOff => self.after_cal(s[0]),
            Phase::RxDck => self.resume_list(),
            Phase::Resume | Phase::Done => Phase::Done,
        };
    }

    fn para_list(&mut self, p: u8) -> Phase {
        match self.par_reg(p) {
            Some(reg) => { self.slot[0] = self.keep_bb(reg, c::MASKDWORD); }
            None => { self.slot[0] = 0; }
        }
        Phase::Para(p)
    }

    fn start_path(&mut self, p: u8) -> Phase {
        self.afe_list(p);
        Phase::Afe(p)
    }

    /// The end of _dpk: RX DCK again when RF 0x95 bit 3 of path A is set.
    fn after_cal(&mut self, dckc: u32) -> Phase {
        if dckc == 1 {
            self.rx_dck_ran = true;
            self.rfk = Some(Rfk::rx_dck(self.avg_thermal, self.rfk_state));
            Phase::RxDck
        } else {
            self.resume_list()
        }
    }

    fn resume_list(&mut self) -> Phase {
        self.prog.push(Act::CmacGuard(1));
        self.prog.push(Act::Mac(c::R_AX_CTN_DRV_TXEN, c::B_AX_CTN_TXEN_ALL_MASK_V1, self.tx_en));
        Phase::Resume
    }

    pub fn advance(&mut self, m: &mut impl Mmio, now_us: u64) -> DpkStep {
        match self.phase {
            Phase::Done => return DpkStep::Done,
            Phase::Start => {}
            Phase::RxDck => {
                let r = self.rfk.as_mut().expect("rx dck running");
                match r.advance(m, now_us) {
                    RfkStep::More { wait_us } => return DpkStep::More { wait_us },
                    RfkStep::Done => {
                        let busy = r.state.rf_busy_timeouts.saturating_sub(self.rfk_state.rf_busy_timeouts);
                        self.rfk_state = r.state;
                        self.prog.rf_busy_timeouts += busy;
                    }
                }
            }
            _ => {
                if let Run::Wait(us) = self.prog.run(m, now_us) { return DpkStep::More { wait_us: us }; }
            }
        }
        self.next();
        if self.phase == Phase::Done { DpkStep::Done } else { DpkStep::More { wait_us: 0 } }
    }
}

/// _dpk_set_mdpd_para's tables.
fn order_table(order: u8) -> &'static [crate::rfk::Def] {
    match order {
        0 => &t::DPK_MDPD_ORDER0_DEFS,
        1 => &t::DPK_MDPD_ORDER1_DEFS,
        2 => &t::DPK_MDPD_ORDER2_DEFS,
        _ => &t::DPK_MDPD_ORDER3_DEFS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_values() {
        assert_eq!(one_shot_cmd(0, DpkId::DKipPreset), 0x2819);
        assert_eq!(one_shot_cmd(1, DpkId::DKipRestore), 0x312b);
        assert_eq!(one_shot_cmd(1, DpkId::LbkRxiqk), 0x062b);
        assert_eq!(abs12(0xfff), 1);
        assert_eq!(abs12(0x800), 2048);
        assert_eq!(abs12(0x07f), 0x7f);
        assert_eq!(order_convert(0), 6);
        assert_eq!(order_convert(3), 7);
        // _dpk_agc's step choice.
        assert_eq!(gl_step(Pas::Lt, 1), AgcStep::GlLtCriterion);
        assert_eq!(gl_step(Pas::Gt, 0), AgcStep::GlGtCriterion);
        assert_eq!(gl_step(Pas::Nor, 7), AgcStep::GlGtCriterion);
        assert_eq!(gl_step(Pas::Nor, 0), AgcStep::GlLtCriterion);
        assert_eq!(gl_step(Pas::Lt, 0), AgcStep::GlLtCriterion);
        assert_eq!(gl_step(Pas::Nor, 3), AgcStep::SetTxGain);
        // val1 >= val2 * 8 / 5 is GT; below val2 is LT.
        assert_eq!(pas_result([16, 0, 10, 0]), Pas::Gt);
        assert_eq!(pas_result([12, 0, 10, 0]), Pas::Nor);
        assert_eq!(pas_result([9, 0, 10, 0]), Pas::Lt);
    }
}
