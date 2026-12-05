// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! A register program runner for the channel stages (`channel`, `iqk`): the
//! same design as `rfk` (a list of register operations with no decision in
//! it, run one bounded step per call; what the list read decides the next
//! one), with what those stages need on top: MAC registers (32-bit and
//! byte), the CMAC-enabled check Linux makes before scheduler and PPDU
//! status writes, RF writes of a value read earlier in the same list,
//! polls for a value (not only "non-zero"), and named soft timeouts.
//!
//! Polls count like Linux's `read_poll_timeout_atomic` (`rfk::poll_tries`):
//! no clock is read, a slow caller cannot shorten them. A poll that never
//! sees its value is not fatal (as in Linux, which logs it and goes on): it
//! is counted, its name kept (`Prog::timeouts`, `Prog::last_timeout`), and
//! its result reads 0.

use crate::dm_regs::INV_RF_DATA;
use crate::hostif_regs as h;
use crate::phy::{RfPath, CR_BASE, RFREG_MASK};
use crate::rf::{RfIo, RfOp, RfPoll};
use crate::rfk::Def;
use crate::Mmio;

/// What a poll waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cond {
    NonZero,
    Eq(u32),
    Ne(u32),
}

impl Cond {
    const fn met(self, v: u32) -> bool {
        match self {
            Cond::NonZero => v != 0,
            Cond::Eq(x) => v == x,
            Cond::Ne(x) => v != x,
        }
    }
}

/// One register operation.
#[derive(Clone, Copy, Debug)]
pub enum Act {
    /// rtw89_phy_write32_mask: (BB register, mask, field value).
    Bb(u32, u32, u32),
    /// rtw89_phy_write32_set / _clr.
    BbSet(u32, u32),
    BbClr(u32, u32),
    /// rtw89_phy_read32_mask; the value is kept.
    BbRead(u32, u32),
    /// rtw89_phy_write32_mask of a value kept earlier in this list:
    /// (register, mask, index of the kept value).
    BbKept(u32, u32, u8),
    /// A BB read Linux makes for a debug line; the value is dropped.
    BbPeek(u32),
    /// rtw89_write32_mask: (MAC register, mask, field value).
    Mac(u32, u32, u32),
    /// rtw89_write32.
    MacWrite(u32, u32),
    /// rtw89_read32; the value is kept.
    MacRead(u32),
    /// Byte read-modify-write (rtw89_write8_mask / _set / _clr): (register,
    /// bits cleared, bits set; both already in place).
    Mac8(u32, u8, u8),
    /// rtw89_write32 of one value to every word from the first register to
    /// the last, inclusive.
    MacFill(u32, u32, u32),
    /// rtw89_mac_check_mac_en_ax(mac 0, CMAC): when CMAC is off (or the
    /// register reads dead) the next `n` operations are skipped, as Linux
    /// returns early, and the skip is counted.
    CmacGuard(u8),
    /// rtw89_write_rf: (path, address, mask, field value).
    Rf(RfPath, u32, u32, u32),
    /// rtw89_read_rf; the value is kept.
    RfRead(RfPath, u32, u32),
    /// A whole-register RF read Linux makes for a debug line.
    RfPeek(RfPath, u32),
    /// rtw89_write_rf of a value kept earlier in this list: the field gets
    /// `(kept[idx] & !clear) | set`.
    RfKept { path: RfPath, addr: u32, mask: u32, idx: u8, clear: u32, set: u32 },
    Sleep(u32),
    /// A calibration table (rtw89_rfk_parser).
    Table(&'static [Def]),
    /// Poll a BB field until `Cond` holds: (register, mask, condition,
    /// (interval, timeout) in microseconds, name). Keeps 1 (met) or 0.
    PollBb(u32, u32, Cond, (u32, u32), &'static str),
    /// Poll an RF field the same way.
    PollRf(RfPath, u32, u32, Cond, (u32, u32), &'static str),
}

/// What `Prog::run` stopped at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Run {
    /// Waiting: call again after this many microseconds.
    Wait(u32),
    /// The list is through.
    Empty,
}

pub const QUEUE: usize = 96;
pub const RESULTS: usize = 24;
/// Operations run in one call when none of them waits.
pub const BUDGET: u32 = 64;

const fn shift_of(mask: u32) -> u32 { if mask == 0 { 0 } else { mask.trailing_zeros() } }
const fn put(mask: u32, value: u32) -> u32 { (value << shift_of(mask)) & mask }
const fn bb(reg: u32) -> u32 { CR_BASE + reg }

pub struct Prog {
    queue: [Act; QUEUE],
    len: usize,
    pos: usize,
    row: usize,
    results: [u32; RESULTS],
    nres: usize,
    skip: u8,
    rf: RfIo,
    sleep_until: Option<u64>,
    poll: Option<i64>,
    /// RF operations dropped because SWSI stayed busy (Linux logs, drops a
    /// write, reads 0xffffffff).
    pub rf_busy_timeouts: u32,
    /// Polls that never saw their value, and the name of the last one.
    pub timeouts: u32,
    pub last_timeout: Option<&'static str>,
    /// Operations skipped because CMAC was off (`Act::CmacGuard`).
    pub cmac_off: u32,
    /// Register operations run (MMIO and RF), for a log line.
    pub ops: u32,
}

impl Default for Prog {
    fn default() -> Self { Self::new() }
}

impl Prog {
    pub const fn new() -> Self {
        Self {
            queue: [Act::Sleep(0); QUEUE], len: 0, pos: 0, row: 0, results: [0; RESULTS], nres: 0, skip: 0,
            rf: RfIo::new(), sleep_until: None, poll: None, rf_busy_timeouts: 0, timeouts: 0, last_timeout: None,
            cmac_off: 0, ops: 0,
        }
    }

    /// Starts a new list (what the last one kept is dropped).
    pub fn clear(&mut self) {
        self.len = 0;
        self.pos = 0;
        self.row = 0;
        self.nres = 0;
        self.skip = 0;
    }

    pub fn push(&mut self, act: Act) {
        assert!(self.len < QUEUE, "prog: list too long");
        self.queue[self.len] = act;
        self.len += 1;
    }

    /// The `i`-th value the list kept (0 when it kept fewer).
    pub fn kept(&self, i: usize) -> u32 { if i < self.nres { self.results[i] } else { 0 } }
    /// How many values the list kept.
    pub fn kept_len(&self) -> usize { self.nres }
    pub fn len(&self) -> usize { self.len }
    pub fn is_empty(&self) -> bool { self.len == 0 }

    fn keep(&mut self, v: u32) {
        assert!(self.nres < RESULTS, "prog: too many kept values");
        self.results[self.nres] = v;
        self.nres += 1;
    }

    fn rf_op(&mut self, m: &mut impl Mmio, now_us: u64, op: RfOp) -> Result<u32, u32> {
        match self.rf.run(m, op, now_us) {
            RfPoll::More { wait_us } => Err(wait_us),
            RfPoll::Done(Some(v)) => { self.ops += 1; Ok(v) }
            RfPoll::Done(None) => {
                self.rf_busy_timeouts += 1;
                Ok(INV_RF_DATA)
            }
        }
    }

    fn polled(&mut self, met: bool, (interval, timeout): (u32, u32), name: &'static str) -> Option<u32> {
        let left = self.poll.get_or_insert(timeout as i64 * 1000);
        if met || *left < 0 {
            self.poll = None;
            if !met {
                self.timeouts += 1;
                self.last_timeout = Some(name);
            }
            self.keep(met as u32);
            return None;
        }
        *left -= interval as i64 * 1000 + 1;
        Some(interval)
    }

    /// One operation; `Some(wait)` when it has to be called again.
    fn step(&mut self, m: &mut impl Mmio, now_us: u64, act: Act) -> Option<u32> {
        match act {
            Act::Bb(reg, mask, value) => {
                let v = m.read32(bb(reg));
                m.write32(bb(reg), (v & !mask) | put(mask, value));
            }
            Act::BbSet(reg, bits) => { let v = m.read32(bb(reg)); m.write32(bb(reg), v | bits); }
            Act::BbClr(reg, bits) => { let v = m.read32(bb(reg)); m.write32(bb(reg), v & !bits); }
            Act::BbRead(reg, mask) => { let v = (m.read32(bb(reg)) & mask) >> shift_of(mask); self.keep(v); }
            Act::BbKept(reg, mask, idx) => {
                let value = self.kept(idx as usize);
                let v = m.read32(bb(reg));
                m.write32(bb(reg), (v & !mask) | put(mask, value));
            }
            Act::BbPeek(reg) => { let _ = m.read32(bb(reg)); }
            Act::Mac(reg, mask, value) => { let v = m.read32(reg); m.write32(reg, (v & !mask) | put(mask, value)); }
            Act::MacWrite(reg, value) => m.write32(reg, value),
            Act::MacRead(reg) => { let v = m.read32(reg); self.keep(v); }
            Act::Mac8(reg, clear, set) => { let v = m.read8(reg); m.write8(reg, (v & !clear) | set); }
            Act::MacFill(first, last, value) => {
                let mut reg = first;
                while reg <= last { m.write32(reg, value); reg += 4; }
            }
            Act::CmacGuard(n) => {
                let v = m.read32(h::R_AX_CMAC_FUNC_EN);
                if v == 0xeaea_eaea || v == 0xdead_beef || v & h::B_AX_CMAC_EN == 0 {
                    self.skip = n;
                    self.cmac_off += 1;
                }
            }
            Act::Rf(path, addr, mask, data) => {
                if let Err(w) = self.rf_op(m, now_us, RfOp::Write { path, addr, mask, data }) { return Some(w); }
            }
            Act::RfRead(path, addr, mask) => match self.rf_op(m, now_us, RfOp::Read { path, addr, mask }) {
                Err(w) => return Some(w),
                Ok(v) => self.keep(v),
            },
            Act::RfPeek(path, addr) => {
                if let Err(w) = self.rf_op(m, now_us, RfOp::Read { path, addr, mask: RFREG_MASK }) { return Some(w); }
            }
            Act::RfKept { path, addr, mask, idx, clear, set } => {
                let data = (self.kept(idx as usize) & !clear) | set;
                if let Err(w) = self.rf_op(m, now_us, RfOp::Write { path, addr, mask, data }) { return Some(w); }
            }
            Act::Sleep(us) => match self.sleep_until {
                None => { self.sleep_until = Some(now_us + us as u64); return Some(us); }
                Some(until) if now_us < until => return Some((until - now_us) as u32),
                Some(_) => self.sleep_until = None,
            },
            Act::PollBb(reg, mask, cond, times, name) => {
                let v = (m.read32(bb(reg)) & mask) >> shift_of(mask);
                return self.polled(cond.met(v), times, name);
            }
            Act::PollRf(path, addr, mask, cond, times, name) => match self.rf_op(m, now_us, RfOp::Read { path, addr, mask }) {
                Err(w) => return Some(w),
                Ok(v) => return self.polled(cond.met(v), times, name),
            },
            Act::Table(_) => {}
        }
        if !matches!(act, Act::Rf(..) | Act::RfRead(..) | Act::RfPeek(..) | Act::RfKept { .. } | Act::Sleep(_) | Act::Table(_)) {
            self.ops += 1;
        }
        None
    }

    /// Runs the list until a wait or its end (at most `BUDGET` operations).
    pub fn run(&mut self, m: &mut impl Mmio, now_us: u64) -> Run {
        let mut budget = BUDGET;
        while self.pos < self.len {
            if budget == 0 { return Run::Wait(0); }
            let act = self.queue[self.pos];
            if self.skip > 0 && !matches!(act, Act::Table(_)) {
                self.skip -= 1;
                self.pos += 1;
                continue;
            }
            let (act, in_table) = match act {
                Act::Table(rows) => match rows.get(self.row) {
                    None => { self.row = 0; self.pos += 1; continue; }
                    Some(&Def::Wrf(path, addr, mask, data)) => (Act::Rf(path, addr, mask, data), true),
                    Some(&Def::Wm(reg, mask, value)) => (Act::Bb(reg, mask, value), true),
                    Some(&Def::Ws(reg, bits)) => (Act::BbSet(reg, bits), true),
                    Some(&Def::Wc(reg, bits)) => (Act::BbClr(reg, bits), true),
                    Some(&Def::Delay(us)) => (Act::Sleep(us), true),
                },
                other => (other, false),
            };
            if let Some(wait) = self.step(m, now_us, act) { return Run::Wait(wait); }
            budget -= 1;
            if in_table { self.row += 1; } else { self.pos += 1; }
        }
        Run::Empty
    }
}
