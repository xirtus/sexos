// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The RF calibrations of the PHY dm init: what Linux rtw89
//! `rtw8852c_rfk_init` (`rtw89_chip_rfk_init`) does, in its order:
//!
//! 1. state reset: `is_tssi_mode` off, the MCC channel table cleared,
//!    `rtw8852c_lck_init` (the thermal value LCK tracking compares with),
//!    `rtw8852c_dpk_init` (DPK enabled, no reload). No register I/O.
//! 2. `rtw8852c_rck`: the RC calibration of each path.
//! 3. `rtw8852c_dack`: DRCK, the ADC DC calibration of both paths, then the
//!    DAC calibration of path A and of path B (MSBK, bias and DC values
//!    read back and reloaded).
//! 4. `rtw8852c_rx_dck(PHY 0, is_afe = false)`: the RX DC calibration of
//!    each path, one try, then the recovery pass over the four gain entries.
//!
//! None of these reads the channel. The table rows they use come from
//! `rfk_tables_8852c` (generated); `Def` is one row.
//!
//! `Rfk` runs it one bounded step per call. The work is cut into phases:
//! a phase is a short list of register operations (`Act`) with no decision
//! in it; when the list is through, the values it read decide the next
//! phase. A wait returns `RfkStep::More`, and so does the end of a phase.
//!
//! As in Linux nothing here is fatal: a calibration that does not report
//! "done" is flagged in `State` and the sequence goes on.

use crate::dm_regs::INV_RF_DATA;
use crate::phy::{RfPath, CR_BASE};
use crate::rf::{RfIo, RfOp, RfPoll};
use crate::rfk_regs as k;
use crate::rfk_tables_8852c as t;
use crate::Mmio;

/// One row of a calibration table (Linux `struct rtw89_reg5_def`, walked
/// by `rtw89_rfk_parser`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Def {
    /// RTW89_RFK_F_WRF: masked write of an RF register (path, address, mask, value).
    Wrf(RfPath, u32, u32, u32),
    /// RTW89_RFK_F_WM: masked write of a BB register (address, mask, value).
    Wm(u32, u32, u32),
    /// RTW89_RFK_F_WS: set bits of a BB register.
    Ws(u32, u32),
    /// RTW89_RFK_F_WC: clear bits of a BB register.
    Wc(u32, u32),
    /// RTW89_RFK_F_DELAY: wait this many microseconds.
    Delay(u32),
}

// ---- Linux's literals (not named in its headers) ----

/// _rck: the RC calibration trigger written to RR_RCKC, and its "done" bit
/// in RF 0x1c (RR_RCKS).
pub const RCK_TRIGGER: u32 = 0x00240;
pub const RCK_DONE: u32 = 1 << 3;
/// _rck's poll: every 2 us, 20 us.
pub const RCK_POLL_US: (u32, u32) = (2, 20);
/// _drck: "done" is bit 3 of BB 0xc0c8 (R_DRCK_RES).
pub const DRCK_DONE: u32 = 1 << 3;
/// _addck: "done" is bit 0 of BB 0xc0fc / 0xc1fc (R_ADDCKR0 / R_ADDCKR1).
pub const ADDCK_DONE: u32 = 1 << 0;
/// The polls of _drck, _addck and _dack_s0/_s1: every 1 us, 10 ms.
pub const DACK_POLL_US: (u32, u32) = (1, 10_000);
/// _dac_cal: what RR_MOD holds during the calibration.
pub const DACK_RF_MOD: u32 = 0x337e1;
/// enum dac_ck: DAC_160M, the TX clock forced during the DAC calibration.
pub const DAC_160M: u32 = 3;
/// _dack_reload_by_path: the reload words of (path, I/Q index) start at
/// 0xc200 + 0x28 * path + 0x14 * index: four MSBK words, then bias/DC.
pub const DACK_RELOAD_BASE: u32 = 0xc200;
pub const DACK_RELOAD_PATH_OFS: u32 = 0x28;
pub const DACK_RELOAD_IDX_OFS: u32 = 0x14;
pub const DACK_RELOAD_BIAS_SHIFT: u32 = 22;
pub const DACK_RELOAD_DADCK_SHIFT: u32 = 14;
/// RTW89_DACK_MSBK_NR.
pub const DACK_MSBK_NR: usize = 16;
/// _rx_dck_toggle's poll: every 2 us, 2 ms.
pub const RX_DCK_POLL_US: (u32, u32) = (2, 2000);
/// _dck_addr_bs / _dck_addr: the RX DCK gain entries the recovery
/// compares (base entry, calibrated entry), each with its odd neighbour.
pub const DCK_ADDR_BS: [u32; 2] = [0x0, 0x10];
pub const DCK_ADDR: [u32; 2] = [0xc, 0x1c];
/// _rx_dck_fix_if_need: the largest allowed distance from the base entry.
pub const RX_DCK_TH: i32 = 10;

const fn shift_of(mask: u32) -> u32 { if mask == 0 { 0 } else { mask.trailing_zeros() } }

/// How many reads Linux's `read_poll_timeout_atomic(.., delay_us, timeout_us,
/// false, ..)` makes at most (`poll_timeout_us_atomic`, iopoll.h): it does
/// not look at a clock; each round that fails takes its delay plus 1 ns off
/// the budget, and the round that starts with the budget below zero is the
/// last.
pub const fn poll_tries(delay_us: u32, timeout_us: u32) -> u32 {
    let mut left = timeout_us as i64 * 1000;
    let mut tries = 1;
    while left >= 0 {
        left -= delay_us as i64 * 1000 + 1;
        tries += 1;
    }
    tries
}

/// _rx_dck_fix_if_need: the (I, Q) values to rewrite a gain entry with, or
/// `None` when the entry is close enough to its base entry. (The test is
/// Linux's, with its uneven bounds: I must be closer than the threshold, Q
/// may sit on it.)
pub const fn rx_dck_fix(i_bs: u8, q_bs: u8, i: u8, q: u8) -> Option<(u8, u8)> {
    let di = (i_bs as i32 - i as i32).abs();
    let dq = (q_bs as i32 - q as i32).abs();
    if di < RX_DCK_TH && dq <= RX_DCK_TH { return None; }
    Some((if di > RX_DCK_TH { i_bs } else { i }, if dq > RX_DCK_TH { q_bs } else { q }))
}

/// _rx_dck_value_rewrite: the table word for 7-bit (I, Q) values (the
/// table holds 6 bits each: Q in 11:6, I in 5:0).
pub const fn rx_dck_ofst_val(val_i: u8, val_q: u8) -> u32 {
    (((val_q >> 1) as u32) << shift_of(k::RR_LUTWD0_MB)) & k::RR_LUTWD0_MB
        | (((val_i >> 1) as u32) << shift_of(k::RR_LUTWD0_LB)) & k::RR_LUTWD0_LB
}

/// _dack_reload_by_path: reload word `n` (0..4) of an MSBK row: entries
/// 15..12 in word 0 down to 3..0 in word 3, the lowest entry in the low byte.
pub const fn dack_msbk_word(msbk: &[u8; DACK_MSBK_NR], n: usize) -> u32 {
    let first = 12 - 4 * n;
    let mut v = 0;
    let mut i = 0;
    while i < 4 {
        v |= (msbk[first + i] as u32) << (i * 8);
        i += 1;
    }
    v
}

/// The address of reload word `n` (0..=4; 4 is the bias/DC word).
pub const fn dack_reload_addr(path: usize, index: usize, n: usize) -> u32 {
    DACK_RELOAD_BASE + DACK_RELOAD_PATH_OFS * path as u32 + DACK_RELOAD_IDX_OFS * index as u32 + 4 * n as u32
}

/// The DAC calibration's results (Linux `struct rtw89_dack_info`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dack {
    pub done: bool,
    /// Calibrations run since power-on (`dack_cnt`).
    pub cnt: u32,
    /// Per path, per I/Q index.
    pub msbk_d: [[[u8; DACK_MSBK_NR]; 2]; 2],
    pub dadck_d: [[u8; 2]; 2],
    pub addck_d: [[u16; 2]; 2],
    pub biask_d: [[u16; 2]; 2],
    /// The ADC DC calibration / the DAC calibration of this path never
    /// reported done. (Linux sets entry 0 for either path; here each path
    /// has its own.)
    pub addck_timeout: [bool; 2],
    pub msbk_timeout: [bool; 2],
    /// DRCK never reported done (Linux only logs it).
    pub drck_timeout: bool,
}

/// What `rtw8852c_rfk_init` leaves behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// `rtwdev->is_tssi_mode`: off until a channel's TSSI is set up.
    pub is_tssi_mode: [bool; 2],
    /// `lck->thermal`: the averaged thermal value LCK tracking compares with.
    pub lck_thermal: [u8; 2],
    /// `dpk->is_dpk_enable`, `dpk->is_dpk_reload_en`.
    pub dpk_enable: bool,
    pub dpk_reload_en: bool,
    /// The RC calibration code of each path (written back to RR_RCKC;
    /// Linux does not keep it), and "never reported done" (Linux logs it).
    pub rck: [u32; 2],
    pub rck_timeout: [bool; 2],
    pub dack: Dack,
    /// `rx_dck->thermal`: the averaged thermal value at the RX DCK.
    pub rx_dck_thermal: [u8; 2],
    /// An RX DCK toggle of this path never reported done (Linux warns).
    pub rx_dck_timeout: [bool; 2],
    /// Gain entries the RX DCK recovery rewrote, both paths.
    pub rx_dck_rewrites: u32,
    /// RF operations dropped because SWSI stayed busy (Linux logs, drops a
    /// write, takes 0xffffffff for a read).
    pub rf_busy_timeouts: u32,
}

/// Which calibration is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cal {
    Rck,
    Dack,
    RxDck,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RfkStep {
    /// Call again (after `wait_us` microseconds, or now when 0).
    More { wait_us: u32 },
    Done,
}

/// One register operation of a phase.
#[derive(Clone, Copy, Debug)]
enum Act {
    /// Masked BB write (rtw89_phy_write32_mask): (register, mask, value).
    Bb(u32, u32, u32),
    /// Plain BB write.
    BbWrite(u32, u32),
    /// BB bits set.
    BbSet(u32, u32),
    /// BB field read; the value is kept for the phase's end.
    BbRead(u32, u32),
    /// A BB read Linux makes for a debug line; the value is dropped.
    BbPeek(u32),
    /// Masked RF write.
    Rf(RfPath, u32, u32, u32),
    /// RF field read; the value is kept.
    RfRead(RfPath, u32, u32),
    /// An RF read (whole register) Linux makes for a debug line.
    RfPeek(RfPath, u32),
    Sleep(u32),
    Table(&'static [Def]),
    /// Poll a BB field until it is non-zero: (register, mask, (interval,
    /// timeout)). Keeps 1 (done) or 0 (timed out).
    PollBb(u32, u32, (u32, u32)),
    /// Poll _check_dack_done of path A (true) or B.
    PollDack(bool),
    /// Poll an RF field until it is non-zero.
    PollRf(RfPath, u32, u32, (u32, u32)),
}

/// The list being run, named by what it does (its reads decide what
/// comes next).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Init,
    /// _rck of a path: RR_RSV1 saved; triggered, polled, code read; code
    /// written and RR_RSV1 restored.
    RckSave(u8),
    RckTrigger(u8),
    RckRestore(u8),
    /// _dac_cal: RR_MOD of both paths saved and DRCK run.
    DackDrck,
    /// DRCK value written, RF set up, ADDCK of both paths run and read back.
    DackAddck,
    /// _dack_s0 / _dack_s1: clock forced, tables written, started and polled.
    DackKick(u8),
    /// One MSBK entry pair (I, Q) of a path read back.
    DackMsbk(u8, u8),
    /// Bias and DC values read back.
    DackBias(u8),
    /// The reload words of (path, I/Q index) written.
    DackReload(u8, u8),
    /// RF registers restored.
    DackRestore,
    /// `Rfk::rx_dck`: nothing run yet.
    RxStart,
    /// _rx_dck of a path: RR_RSV1 saved.
    RxSave(u8),
    /// _set_rx_dck: toggled, polled, the check bit read.
    RxToggle(u8),
    /// The result code read.
    RxResult(u8),
    /// Toggled again with the result code as IDAC.
    RxRetoggle(u8),
    /// _rx_dck_recover, gain pair `.1`: base entries and the even entry read.
    RxRecoverEven(u8, u8),
    /// The odd entry read.
    RxRecoverOdd(u8, u8),
    /// RR_RSV1 restored.
    RxRestore(u8),
    Done,
}

const PATHS: [RfPath; 2] = [RfPath::A, RfPath::B];
const QUEUE: usize = 32;
const RESULTS: usize = 6;
/// Operations run in one call when none of them waits.
const BUDGET: u32 = 64;

/// The per-path registers of the DAC calibration: start bit, the four
/// "done" flags, debug mode, and the read-back selectors and values.
struct DackRegs {
    start: (u32, u32),
    ok: [(u32, u32); 4],
    dbg: (u32, u32),
    /// (index select register, mask, value register, mask) for I and Q.
    msbk: [(u32, u32, u32, u32); 2],
    bias: [(u32, u32); 2],
    dadck: [(u32, u32); 2],
    defs: &'static [Def],
    reset: &'static [Def],
}

static DACK_REGS: [DackRegs; 2] = [
    DackRegs {
        start: (k::R_DCOF1, k::B_DCOF1_S),
        ok: [(k::R_DACK_S0P0, k::B_DACK_S0P0_OK), (k::R_DACK_S0P1, k::B_DACK_S0P1_OK),
            (k::R_DACK_S0P2, k::B_DACK_S0P2_OK), (k::R_DACK_S0P3, k::B_DACK_S0P3_OK)],
        dbg: (k::R_P0_NRBW, k::B_P0_NRBW_DBG),
        msbk: [(k::R_DCOF0, k::B_DCOF0_V, k::R_DACK_S0P2, k::B_DACK_S0M0),
            (k::R_DCOF8, k::B_DCOF8_V, k::R_DACK_S0P3, k::B_DACK_S0M1)],
        bias: [(k::R_DACK_BIAS00, k::B_DACK_BIAS00), (k::R_DACK_BIAS01, k::B_DACK_BIAS01)],
        dadck: [(k::R_DACK_DADCK00, k::B_DACK_DADCK00), (k::R_DACK_DADCK01, k::B_DACK_DADCK01)],
        defs: &t::DACK_DEFS_S0,
        reset: &t::DACK_RESET_DEFS_A,
    },
    DackRegs {
        start: (k::R_DACK1_K, k::B_DACK1_EN),
        ok: [(k::R_DACK_S1P0, k::B_DACK_S1P0_OK), (k::R_DACK_S1P1, k::B_DACK_S1P1_OK),
            (k::R_DACK_S1P2, k::B_DACK_S1P2_OK), (k::R_DACK_S1P3, k::B_DACK_S1P3_OK)],
        dbg: (k::R_P1_DBGMOD, k::B_P1_DBGMOD_ON),
        msbk: [(k::R_DACK10, k::B_DACK10, k::R_DACK10S, k::B_DACK10S),
            (k::R_DACK11, k::B_DACK11, k::R_DACK11S, k::B_DACK11S)],
        bias: [(k::R_DACK_BIAS10, k::B_DACK_BIAS10), (k::R_DACK_BIAS11, k::B_DACK_BIAS11)],
        dadck: [(k::R_DACK_DADCK10, k::B_DACK_DADCK10), (k::R_DACK_DADCK11, k::B_DACK_DADCK11)],
        defs: &t::DACK_DEFS_S1,
        reset: &t::DACK_RESET_DEFS_B,
    },
];

/// The ADC DC calibration's registers per path: control (reset, enable,
/// start field), result (two fields) and reload (two fields, select).
const ADDCK_REGS: [(u32, u32, u32); 2] = [(k::R_ADDCK0, k::R_ADDCKR0, k::R_ADDCK0_RL), (k::R_ADDCK1, k::R_ADDCKR1, k::R_ADDCK1_RL)];

enum Out {
    Wait(u32),
    /// The operation is through.
    Next,
}

/// Runs `rtw8852c_rfk_init`, one bounded step per call.
pub struct Rfk {
    phase: Phase,
    queue: [Act; QUEUE],
    len: usize,
    pos: usize,
    /// Row inside an `Act::Table`.
    row: usize,
    results: [u32; RESULTS],
    nres: usize,
    rf: RfIo,
    sleep_until: Option<u64>,
    /// The budget (ns) a running poll has left.
    poll: Option<i64>,
    /// The averaged thermal values (`phystat.avg_thermal`).
    avg_thermal: [u8; 2],
    /// RR_RSV1 of the path being calibrated; RR_MOD of both paths (DACK).
    rf_reg5: u32,
    rf_mod: [u32; 2],
    /// _rx_dck_recover: the base entries' odd (I, Q) of the current pair.
    odd_bs: (u8, u8),
    pub state: State,
}

impl Rfk {
    /// `avg_thermal`: the running thermal average of each path
    /// (`dm::State::avg_thermal`, read). The state reset, `lck_init` and
    /// `dpk_init` happen here: they touch no register.
    pub fn new(avg_thermal: [u8; 2]) -> Self {
        Self {
            phase: Phase::Init, queue: [Act::Sleep(0); QUEUE], len: 0, pos: 0, row: 0, results: [0; RESULTS], nres: 0,
            rf: RfIo::new(), sleep_until: None, poll: None, avg_thermal, rf_reg5: 0, rf_mod: [0; 2], odd_bs: (0, 0),
            state: State {
                is_tssi_mode: [false; 2], lck_thermal: avg_thermal, dpk_enable: true, dpk_reload_en: false,
                rck: [0; 2], rck_timeout: [false; 2],
                dack: Dack {
                    done: false, cnt: 0, msbk_d: [[[0; DACK_MSBK_NR]; 2]; 2], dadck_d: [[0; 2]; 2], addck_d: [[0; 2]; 2],
                    biask_d: [[0; 2]; 2], addck_timeout: [false; 2], msbk_timeout: [false; 2], drck_timeout: false,
                },
                rx_dck_thermal: [0; 2], rx_dck_timeout: [false; 2], rx_dck_rewrites: 0, rf_busy_timeouts: 0,
            },
        }
    }

    /// `rtw8852c_rx_dck(PHY 0, is_afe = false)` alone, as the channel
    /// calibrations run it (`rtw8852c_rfk_channel`), on what the init
    /// calibrations (and earlier channels) left: `state` comes back in
    /// `self.state` with the RX DCK fields updated. Where `is_tssi_mode` is
    /// set for a path, its TSSI tracking is held during the calibration
    /// (R_P0_TSSI_TRK + path * 0x2000, B_P0_TSSI_TRK_EN = 1, then 0).
    pub fn rx_dck(avg_thermal: [u8; 2], state: State) -> Self {
        let mut me = Self::new(avg_thermal);
        me.state = state;
        me.phase = Phase::RxStart;
        me
    }

    pub fn cal(&self) -> Cal {
        match self.phase {
            Phase::Init | Phase::RckSave(_) | Phase::RckTrigger(_) | Phase::RckRestore(_) => Cal::Rck,
            Phase::DackDrck | Phase::DackAddck | Phase::DackKick(_) | Phase::DackMsbk(..) | Phase::DackBias(_)
            | Phase::DackReload(..) | Phase::DackRestore => Cal::Dack,
            Phase::Done => Cal::Done,
            _ => Cal::RxDck,
        }
    }

    pub fn done(&self) -> bool { self.phase == Phase::Done }

    /// The phase being run, for a log line.
    pub fn current(&self) -> Option<&'static str> {
        Some(match self.phase {
            Phase::Init | Phase::RckSave(_) => "rck: save rf 0x05",
            Phase::RckTrigger(_) => "rck: trigger and wait",
            Phase::RckRestore(_) => "rck: write code, restore",
            Phase::DackDrck => "dack: drck",
            Phase::DackAddck => "dack: adc dc calibration",
            Phase::DackKick(_) => "dack: dac calibration",
            Phase::DackMsbk(..) | Phase::DackBias(_) => "dack: read back",
            Phase::DackReload(..) => "dack: reload",
            Phase::DackRestore => "dack: restore rf",
            Phase::RxStart | Phase::RxSave(_) => "rx dck: save rf 0x05",
            Phase::RxToggle(_) | Phase::RxResult(_) | Phase::RxRetoggle(_) => "rx dck: toggle and wait",
            Phase::RxRecoverEven(..) | Phase::RxRecoverOdd(..) => "rx dck: recovery",
            Phase::RxRestore(_) => "rx dck: restore rf",
            Phase::Done => return None,
        })
    }

    // ---- phase lists ----

    fn push(&mut self, act: Act) {
        self.queue[self.len] = act;
        self.len += 1;
    }

    fn rck_save(&mut self, p: u8) {
        self.push(Act::RfRead(PATHS[p as usize], k::RR_RSV1, k::RFREG_MASK));
        self.phase = Phase::RckSave(p);
    }

    /// _addck of one path: reset on, enable pulsed, 1 us, start, poll, reset off.
    fn addck(&mut self, p: usize) {
        // The bit names of path A; path B's are the same bits (checked in the tests).
        let (ctl, res, _) = ADDCK_REGS[p];
        self.push(Act::Bb(ctl, k::B_ADDCK0_RST, 1));
        self.push(Act::Bb(ctl, k::B_ADDCK0_EN, 1));
        self.push(Act::Bb(ctl, k::B_ADDCK0_EN, 0));
        self.push(Act::Sleep(1));
        self.push(Act::Bb(ctl, k::B_ADDCK0, 1));
        self.push(Act::PollBb(res, ADDCK_DONE, DACK_POLL_US));
        self.push(Act::Bb(ctl, k::B_ADDCK0_RST, 0));
    }

    /// _dack_s0 / _dack_s1 up to the poll: TX clock forced to 160M, the
    /// path's table, the reset pulse, start.
    fn dack_kick(&mut self, p: u8) {
        let g = &DACK_REGS[p as usize];
        let ck = k::R_P0_RXCK | (p as u32) << 13;
        self.push(Act::Bb(ck, k::B_P0_TXCK_ON, 0));
        self.push(Act::Bb(ck, k::B_P0_TXCK_VAL, DAC_160M));
        self.push(Act::Bb(ck, k::B_P0_TXCK_ON, 1));
        self.push(Act::Table(g.defs));
        self.push(Act::Table(g.reset));
        self.push(Act::Bb(g.start.0, g.start.1, 1));
        self.push(Act::PollDack(p == 0));
        self.phase = Phase::DackKick(p);
    }

    /// _dack_backup_s0/_s1: select MSBK entry `i` and read it, I then Q.
    fn dack_msbk(&mut self, p: u8, i: u8) {
        for (sel, sel_mask, val, val_mask) in DACK_REGS[p as usize].msbk {
            self.push(Act::Bb(sel, sel_mask, i as u32));
            self.push(Act::BbRead(val, val_mask));
        }
        self.phase = Phase::DackMsbk(p, i);
    }

    /// _dack_reload_by_path.
    fn dack_reload(&mut self, p: u8, index: u8) {
        let (pi, ii) = (p as usize, index as usize);
        self.push(Act::Table(&t::DACK_RELOAD_DEFS));
        for n in 0..4 {
            let addr = dack_reload_addr(pi, ii, n);
            self.push(Act::BbWrite(addr, dack_msbk_word(&self.state.dack.msbk_d[pi][ii], n)));
            self.push(Act::BbPeek(addr));
        }
        let addr = dack_reload_addr(pi, ii, 4);
        let d = &self.state.dack;
        self.push(Act::BbWrite(addr, (d.biask_d[pi][ii] as u32) << DACK_RELOAD_BIAS_SHIFT | (d.dadck_d[pi][ii] as u32) << DACK_RELOAD_DADCK_SHIFT));
        self.push(Act::BbSet(addr, 1 << 0));
        self.phase = Phase::DackReload(p, index);
    }

    fn rx_save(&mut self, p: u8) {
        self.push(Act::RfRead(PATHS[p as usize], k::RR_RSV1, k::RFREG_MASK));
        self.phase = Phase::RxSave(p);
    }

    /// _rx_dck_toggle.
    fn rx_toggle(&mut self, path: RfPath) {
        self.push(Act::Rf(path, k::RR_DCK, k::RR_DCK_LV, 0));
        self.push(Act::Rf(path, k::RR_DCK, k::RR_DCK_LV, 1));
        self.push(Act::PollRf(path, k::RR_DCK1, k::RR_DCK1_DONE, RX_DCK_POLL_US));
        self.push(Act::Rf(path, k::RR_DCK, k::RR_DCK_LV, 0));
    }

    fn rx_read_gain(&mut self, path: RfPath, gain: u32) {
        self.push(Act::Rf(path, k::RR_MOD, k::RR_MOD_DCK, gain));
        self.push(Act::RfRead(path, k::RR_DCK, k::RR_DCK_TIA));
        self.push(Act::RfRead(path, k::RR_DCK1, k::RR_DCK1_TIA));
    }

    /// _rx_dck_recover, gain pair `i`: the base entry, its odd neighbour,
    /// then the calibrated even entry.
    fn rx_recover(&mut self, p: u8, i: u8) {
        let path = PATHS[p as usize];
        self.rx_read_gain(path, DCK_ADDR_BS[i as usize]);
        self.rx_read_gain(path, DCK_ADDR_BS[i as usize] + 1);
        self.rx_read_gain(path, DCK_ADDR[i as usize]);
        self.phase = Phase::RxRecoverEven(p, i);
    }

    /// _rx_dck_fix_if_need with _rx_dck_value_rewrite.
    fn rx_fix(&mut self, path: RfPath, addr: u32, bs: (u8, u8), val: (u8, u8)) {
        let Some((i, q)) = rx_dck_fix(bs.0, bs.1, val.0, val.1) else { return };
        let word = rx_dck_ofst_val(i, q);
        self.state.rx_dck_rewrites += 1;
        self.push(Act::Rf(path, k::RR_LUTPLL, k::RR_CAL_RW, 1));
        self.push(Act::Rf(path, k::RR_RFC, k::RR_WCAL, 1));
        self.push(Act::Rf(path, k::RR_DCK, k::RR_DCK_FINE, 1));
        self.push(Act::Rf(path, k::RR_LUTWA, k::MASKBYTE0, addr));
        self.push(Act::Rf(path, k::RR_LUTWD0, k::RFREG_MASK, word));
        self.push(Act::Rf(path, k::RR_LUTWD0, k::RFREG_MASK, word));
        self.push(Act::Rf(path, k::RR_DCK, k::RR_DCK_FINE, 0));
        self.push(Act::Rf(path, k::RR_RFC, k::RR_WCAL, 0));
        self.push(Act::Rf(path, k::RR_LUTPLL, k::RR_CAL_RW, 0));
    }

    /// The list is through: take what it read and queue the next one.
    fn next(&mut self) {
        let r = self.results;
        self.len = 0;
        self.pos = 0;
        self.nres = 0;
        match self.phase {
            Phase::Init => self.rck_save(0),
            Phase::RckSave(p) => {
                let path = PATHS[p as usize];
                self.rf_reg5 = r[0];
                self.push(Act::Rf(path, k::RR_RSV1, k::RR_RSV1_RST, 0));
                self.push(Act::Rf(path, k::RR_MOD, k::RR_MOD_MASK, k::RR_MOD_V_RX));
                self.push(Act::RfPeek(path, k::RR_MOD));
                self.push(Act::Rf(path, k::RR_RCKC, k::RFREG_MASK, RCK_TRIGGER));
                self.push(Act::PollRf(path, k::RR_RCKS, RCK_DONE, RCK_POLL_US));
                self.push(Act::RfRead(path, k::RR_RCKC, k::RR_RCKC_CA));
                self.phase = Phase::RckTrigger(p);
            }
            Phase::RckTrigger(p) => {
                let path = PATHS[p as usize];
                self.state.rck_timeout[p as usize] = r[0] == 0;
                self.state.rck[p as usize] = r[1];
                self.push(Act::Rf(path, k::RR_RCKC, k::RFREG_MASK, r[1]));
                self.push(Act::Rf(path, k::RR_RSV1, k::RFREG_MASK, self.rf_reg5));
                self.push(Act::RfPeek(path, k::RR_RCKC));
                self.push(Act::RfPeek(path, k::RR_RCKS));
                self.phase = Phase::RckRestore(p);
            }
            Phase::RckRestore(0) => self.rck_save(1),
            Phase::RckRestore(_) => {
                // _dac_cal: RR_MOD of both paths, then _drck up to its result.
                self.state.dack.done = false;
                self.push(Act::RfRead(RfPath::A, k::RR_MOD, k::RFREG_MASK));
                self.push(Act::RfRead(RfPath::B, k::RR_MOD, k::RFREG_MASK));
                self.push(Act::Bb(k::R_DRCK, k::B_DRCK_EN, 1));
                self.push(Act::PollBb(k::R_DRCK_RES, DRCK_DONE, DACK_POLL_US));
                self.push(Act::Table(&t::DRCK_DEFS));
                self.push(Act::BbRead(k::R_DRCK_RES, k::B_DRCK_RES));
                self.phase = Phase::DackDrck;
            }
            Phase::DackDrck => {
                self.rf_mod = [r[0], r[1]];
                self.state.dack.drck_timeout = r[2] == 0;
                self.push(Act::Bb(k::R_DRCK, k::B_DRCK_IDLE, 0));
                self.push(Act::Bb(k::R_DRCK, k::B_DRCK_VAL, r[3]));
                self.push(Act::BbPeek(k::R_DRCK));
                for path in PATHS { self.push(Act::Rf(path, k::RR_RSV1, k::RR_RSV1_RST, 0)); }
                for path in PATHS { self.push(Act::Rf(path, k::RR_MOD, k::RFREG_MASK, DACK_RF_MOD)); }
                self.addck(0);
                self.addck(1);
                // _addck_backup: start field cleared, the two results read.
                for (ctl, res, _) in ADDCK_REGS {
                    self.push(Act::Bb(ctl, k::B_ADDCK0, 0));
                    self.push(Act::BbRead(res, k::B_ADDCKR0_A0));
                    self.push(Act::BbRead(res, k::B_ADDCKR0_A1));
                }
                self.phase = Phase::DackAddck;
            }
            Phase::DackAddck => {
                let d = &mut self.state.dack;
                d.addck_timeout = [r[0] == 0, r[1] == 0];
                d.addck_d = [[r[2] as u16, r[3] as u16], [r[4] as u16, r[5] as u16]];
                let vals = d.addck_d;
                // _addck_reload.
                for (p, (_, _, rl)) in ADDCK_REGS.into_iter().enumerate() {
                    self.push(Act::Bb(rl, k::B_ADDCK0_RL1, vals[p][0] as u32));
                    self.push(Act::Bb(rl, k::B_ADDCK0_RL0, vals[p][1] as u32));
                    self.push(Act::Bb(rl, k::B_ADDCK0_RLS, 0x3));
                }
                for path in PATHS { self.push(Act::Rf(path, k::RR_MODOPT, k::RFREG_MASK, 0)); }
                self.dack_kick(0);
            }
            Phase::DackKick(p) => {
                let g = &DACK_REGS[p as usize];
                self.state.dack.msbk_timeout[p as usize] = r[0] == 0;
                self.push(Act::Bb(g.start.0, g.start.1, 0));
                // rtw8852c_txck_force(path, false).
                self.push(Act::Bb(k::R_P0_RXCK | (p as u32) << 13, k::B_P0_TXCK_ON, 0));
                self.push(Act::Bb(g.dbg.0, g.dbg.1, 1));
                self.dack_msbk(p, 0);
            }
            Phase::DackMsbk(p, i) => {
                let d = &mut self.state.dack.msbk_d[p as usize];
                d[0][i as usize] = r[0] as u8;
                d[1][i as usize] = r[1] as u8;
                if (i as usize) + 1 < DACK_MSBK_NR {
                    self.dack_msbk(p, i + 1);
                } else {
                    let g = &DACK_REGS[p as usize];
                    for (reg, mask) in g.bias.into_iter().chain(g.dadck) { self.push(Act::BbRead(reg, mask)); }
                    self.phase = Phase::DackBias(p);
                }
            }
            Phase::DackBias(p) => {
                let d = &mut self.state.dack;
                d.biask_d[p as usize] = [r[0] as u16, r[1] as u16];
                d.dadck_d[p as usize] = [r[2] as u8, r[3] as u8];
                self.dack_reload(p, 0);
            }
            Phase::DackReload(p, 0) => self.dack_reload(p, 1),
            Phase::DackReload(p, _) => {
                let g = &DACK_REGS[p as usize];
                self.push(Act::Bb(g.dbg.0, g.dbg.1, 0));
                if p == 0 {
                    self.dack_kick(1);
                } else {
                    for (i, path) in PATHS.into_iter().enumerate() { self.push(Act::Rf(path, k::RR_MOD, k::RFREG_MASK, self.rf_mod[i])); }
                    for path in PATHS { self.push(Act::Rf(path, k::RR_RSV1, k::RR_RSV1_RST, 1)); }
                    self.phase = Phase::DackRestore;
                }
            }
            Phase::DackRestore => {
                self.state.dack.done = true;
                self.state.dack.cnt += 1;
                self.rx_save(0);
            }
            Phase::RxStart => self.rx_save(0),
            Phase::RxSave(p) => {
                let path = PATHS[p as usize];
                self.rf_reg5 = r[0];
                if self.state.is_tssi_mode[p as usize] {
                    self.push(Act::Bb(k::R_P0_TSSI_TRK + ((p as u32) << 13), k::B_P0_TSSI_TRK_EN, 1));
                }
                self.push(Act::Rf(path, k::RR_RSV1, k::RR_RSV1_RST, 0));
                self.push(Act::Rf(path, k::RR_MOD, k::RR_MOD_MASK, k::RR_MOD_V_RX));
                // LO select = dbcc_en, which is off on this chip.
                self.push(Act::Rf(path, k::RR_MOD, k::RR_MOD_LO_SEL, 0));
                // _set_rx_dck.
                self.push(Act::Rf(path, k::RR_DCK1, k::RR_DCK1_CLR, 0));
                self.rx_toggle(path);
                self.push(Act::RfRead(path, k::RR_DCKC, k::RR_DCKC_CHK));
                self.phase = Phase::RxToggle(p);
            }
            Phase::RxToggle(p) => {
                if r[0] == 0 { self.state.rx_dck_timeout[p as usize] = true; }
                if r[1] == 0 {
                    self.rx_recover(p, 0);
                } else {
                    self.push(Act::RfRead(PATHS[p as usize], k::RR_DCK, k::RR_DCK_DONE));
                    self.phase = Phase::RxResult(p);
                }
            }
            Phase::RxResult(p) => {
                let path = PATHS[p as usize];
                let res = r[0] as u8;
                if res > 1 {
                    self.push(Act::Rf(path, k::RR_RXBB2, k::RR_RXBB2_IDAC, res as u32));
                    self.rx_toggle(path);
                    self.push(Act::Rf(path, k::RR_RXBB2, k::RR_RXBB2_IDAC, 0x1));
                    self.phase = Phase::RxRetoggle(p);
                } else {
                    self.rx_recover(p, 0);
                }
            }
            Phase::RxRetoggle(p) => {
                if r[0] == 0 { self.state.rx_dck_timeout[p as usize] = true; }
                // One try (retry_limit 1): the last try is always followed
                // by the recovery, without the re-calibration check.
                self.rx_recover(p, 0);
            }
            Phase::RxRecoverEven(p, i) => {
                let path = PATHS[p as usize];
                self.odd_bs = (r[2] as u8, r[3] as u8);
                self.rx_fix(path, DCK_ADDR[i as usize], (r[0] as u8, r[1] as u8), (r[4] as u8, r[5] as u8));
                self.rx_read_gain(path, DCK_ADDR[i as usize] + 1);
                self.phase = Phase::RxRecoverOdd(p, i);
            }
            Phase::RxRecoverOdd(p, i) => {
                let path = PATHS[p as usize];
                self.rx_fix(path, DCK_ADDR[i as usize] + 1, self.odd_bs, (r[0] as u8, r[1] as u8));
                if (i as usize) + 1 < DCK_ADDR.len() {
                    self.rx_recover(p, i + 1);
                } else {
                    self.state.rx_dck_thermal[p as usize] = self.avg_thermal[p as usize];
                    self.push(Act::Rf(path, k::RR_RSV1, k::RFREG_MASK, self.rf_reg5));
                    if self.state.is_tssi_mode[p as usize] {
                        self.push(Act::Bb(k::R_P0_TSSI_TRK + ((p as u32) << 13), k::B_P0_TSSI_TRK_EN, 0));
                    }
                    self.phase = Phase::RxRestore(p);
                }
            }
            Phase::RxRestore(0) => self.rx_save(1),
            Phase::RxRestore(_) | Phase::Done => self.phase = Phase::Done,
        }
    }

    // ---- running one operation ----

    fn keep(&mut self, v: u32) {
        self.results[self.nres] = v;
        self.nres += 1;
    }

    fn rf_op(&mut self, m: &mut impl Mmio, now_us: u64, op: RfOp) -> Result<u32, u32> {
        match self.rf.run(m, op, now_us) {
            RfPoll::More { wait_us } => Err(wait_us),
            RfPoll::Done(Some(v)) => Ok(v),
            RfPoll::Done(None) => {
                self.state.rf_busy_timeouts += 1;
                Ok(INV_RF_DATA)
            }
        }
    }

    /// One round of a poll whose condition read `met`. The round that
    /// starts with the budget used up is the last.
    fn polled(&mut self, met: bool, (interval, timeout): (u32, u32)) -> Out {
        let left = self.poll.get_or_insert(timeout as i64 * 1000);
        if met || *left < 0 {
            self.poll = None;
            self.keep(met as u32);
            return Out::Next;
        }
        *left -= interval as i64 * 1000 + 1;
        Out::Wait(interval)
    }

    fn run(&mut self, m: &mut impl Mmio, now_us: u64, act: Act) -> Out {
        let bb = |reg: u32| CR_BASE + reg;
        match act {
            Act::Bb(reg, mask, value) => {
                let v = m.read32(bb(reg));
                m.write32(bb(reg), (v & !mask) | ((value << shift_of(mask)) & mask));
            }
            Act::BbWrite(reg, value) => m.write32(bb(reg), value),
            Act::BbSet(reg, bits) => {
                let v = m.read32(bb(reg));
                m.write32(bb(reg), v | bits);
            }
            Act::BbRead(reg, mask) => {
                let v = (m.read32(bb(reg)) & mask) >> shift_of(mask);
                self.keep(v);
            }
            Act::BbPeek(reg) => { let _ = m.read32(bb(reg)); }
            Act::Rf(path, addr, mask, data) => {
                if let Err(wait) = self.rf_op(m, now_us, RfOp::Write { path, addr, mask, data }) { return Out::Wait(wait); }
            }
            Act::RfRead(path, addr, mask) => match self.rf_op(m, now_us, RfOp::Read { path, addr, mask }) {
                Err(wait) => return Out::Wait(wait),
                Ok(v) => self.keep(v),
            },
            Act::RfPeek(path, addr) => {
                if let Err(wait) = self.rf_op(m, now_us, RfOp::Read { path, addr, mask: k::RFREG_MASK }) { return Out::Wait(wait); }
            }
            Act::Sleep(us) => match self.sleep_until {
                None => { self.sleep_until = Some(now_us + us as u64); return Out::Wait(us); }
                Some(until) if now_us < until => return Out::Wait((until - now_us) as u32),
                Some(_) => self.sleep_until = None,
            },
            Act::PollBb(reg, mask, times) => {
                let met = m.read32(bb(reg)) & mask != 0;
                return self.polled(met, times);
            }
            Act::PollDack(s0) => {
                // _check_dack_done: the four flags in turn, stopping at the first that is clear.
                let met = DACK_REGS[!s0 as usize].ok.iter().all(|&(reg, bit)| m.read32(bb(reg)) & bit != 0);
                return self.polled(met, DACK_POLL_US);
            }
            Act::PollRf(path, addr, mask, times) => match self.rf_op(m, now_us, RfOp::Read { path, addr, mask }) {
                Err(wait) => return Out::Wait(wait),
                Ok(v) => return self.polled(v != 0, times),
            },
            // Tables are unrolled row by row in `advance`.
            Act::Table(_) => {}
        }
        Out::Next
    }

    pub fn advance(&mut self, m: &mut impl Mmio, now_us: u64) -> RfkStep {
        let mut budget = BUDGET;
        loop {
            if self.pos >= self.len {
                if self.phase == Phase::Done { return RfkStep::Done; }
                self.next();
                // One phase per call: the caller sees (and can log) each.
                if self.phase == Phase::Done { return RfkStep::Done; }
                return RfkStep::More { wait_us: 0 };
            }
            if budget == 0 { return RfkStep::More { wait_us: 0 }; }
            let act = self.queue[self.pos];
            let (act, in_table) = match act {
                Act::Table(rows) => match rows.get(self.row) {
                    None => { self.row = 0; self.pos += 1; continue; }
                    Some(&Def::Wrf(path, addr, mask, data)) => (Act::Rf(path, addr, mask, data), true),
                    Some(&Def::Wm(reg, mask, value)) => (Act::Bb(reg, mask, value), true),
                    Some(&Def::Ws(reg, bits)) => (Act::BbSet(reg, bits), true),
                    Some(&Def::Wc(reg, bits)) => (Act::Bb(reg, bits, 0), true),
                    Some(&Def::Delay(us)) => (Act::Sleep(us), true),
                },
                other => (other, false),
            };
            match self.run(m, now_us, act) {
                Out::Wait(wait_us) => return RfkStep::More { wait_us },
                Out::Next => {
                    budget -= 1;
                    if in_table { self.row += 1; } else { self.pos += 1; }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_values() {
        // read_poll_timeout_atomic(.., 2, 20, ..): 20000 ns less 2001 per
        // failed round is below zero after 10 delays; the 11th read is the last.
        assert_eq!(poll_tries(2, 20), 11);
        assert_eq!(poll_tries(1, 10_000), 9992);
        assert_eq!(poll_tries(2, 2000), 1001);
        // The same bits on both paths (the lists use path A's names).
        assert_eq!((k::B_ADDCK0_RST, k::B_ADDCK0_EN, k::B_ADDCK0), (k::B_ADDCK1_RST, k::B_ADDCK1_EN, k::B_ADDCK1));
        assert_eq!((k::B_ADDCKR0_A0, k::B_ADDCKR0_A1), (k::B_ADDCKR1_A0, k::B_ADDCKR1_A1));
        assert_eq!((k::B_ADDCK0_RL1, k::B_ADDCK0_RL0, k::B_ADDCK0_RLS), (k::B_ADDCK1_RL1, k::B_ADDCK1_RL0, k::B_ADDCK1_RLS));
        // Linux's literal poll addresses.
        assert_eq!((k::R_DRCK_RES, k::R_ADDCKR0, k::R_ADDCKR1, k::RR_RCKS), (0xc0c8, 0xc0fc, 0xc1fc, 0x1c));
        // _dack_reload_by_path: 0xc200.. for A/I, +0x14 for Q, +0x28 for B.
        assert_eq!(dack_reload_addr(0, 0, 0), 0xc200);
        assert_eq!(dack_reload_addr(0, 0, 4), 0xc210);
        assert_eq!(dack_reload_addr(0, 1, 0), 0xc214);
        assert_eq!(dack_reload_addr(1, 0, 3), 0xc234);
        assert_eq!(dack_reload_addr(1, 1, 4), 0xc24c);
        let mut msbk = [0u8; DACK_MSBK_NR];
        for (i, b) in msbk.iter_mut().enumerate() { *b = 0xa0 + i as u8; }
        assert_eq!(dack_msbk_word(&msbk, 0), 0xafaeadac);
        assert_eq!(dack_msbk_word(&msbk, 3), 0xa3a2a1a0);
        // _rx_dck_fix_if_need: I must be closer than 10, Q may be 10 away.
        assert_eq!(rx_dck_fix(40, 40, 49, 50), None);
        assert_eq!(rx_dck_fix(40, 40, 50, 40), Some((50, 40)), "I exactly 10 away: rewritten with its own value");
        assert_eq!(rx_dck_fix(40, 40, 51, 40), Some((40, 40)));
        assert_eq!(rx_dck_fix(40, 40, 41, 51), Some((41, 40)));
        assert_eq!(rx_dck_fix(40, 60, 20, 30), Some((40, 60)));
        // 7-bit values into the 6-bit fields.
        assert_eq!(rx_dck_ofst_val(0x7f, 0x02), 1 << 6 | 0x3f);
    }
}
