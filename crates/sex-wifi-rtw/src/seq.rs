// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Register sequences run one bounded step at a time. Power-on and the PCIe
//! host-interface setup are tables of these steps; a wait never blocks the
//! service (it returns `More`), and a stuck chip names the step it stuck on.

use crate::regs as r;
use crate::Mmio;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// Refuse to run on a MAC that is already powered on (a warm restart must
    /// power off first, or the chip ends up half-initialised).
    RequireOff,
    /// A combo part strapped for PCIe+USB needs its low regulator powered down.
    ComboRegulator,
    Set(u32, u32),
    Clear(u32, u32),
    /// Replace the bits of `mask` with `value` (already shifted into place).
    Field(u32, u32, u32),
    Set8(u32, u8),
    Clear8(u32, u8),
    Write8(u32, u8),
    Write(u32, u32),
    /// Fail unless all these bits are set / clear.
    RequireSet(u32, u32),
    RequireClear(u32, u32),
    /// Write a word of the chip's own address space through the indirect window.
    IndirectWrite(u32, u32),
    /// Read-modify-write through the indirect window: (address, set, clear).
    IndirectUpdate(u32, u32, u32),
    /// 16-bit read-modify-write (PHY registers sit two bytes apart).
    Clear16(u32, u16),
    /// A real two-byte write.
    Write16(u32, u16),
    /// Byte / halfword read-modify-write of the bits of `mask` (value already shifted).
    Field8(u32, u8, u8),
    Field16(u32, u16, u16),
    /// Wait (up to `.2` microseconds) for bits to be set / cleared.
    WaitSet(u32, u32, u32),
    WaitClear(u32, u32, u32),
    /// Like `WaitClear`, but a timeout is only counted and the sequence goes
    /// on (where rtw89 warns and carries on, e.g. the BA CAM reset).
    WaitClearSoft(u32, u32, u32),
    /// Masked write into the analog block through XTAL SI: (offset, value, mask).
    Xtal(u8, u8, u8),
    Sleep(u32),
}

#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub name: &'static str,
    pub op: Op,
    /// Only on A-cut chips (cut 0).
    pub cut_a_only: bool,
}

pub const fn s(name: &'static str, op: Op) -> Step { Step { name, op, cut_a_only: false } }
pub const fn s_cut_a(name: &'static str, op: Op) -> Step { Step { name, op, cut_a_only: true } }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    AlreadyOn,
    Timeout,
    /// A register did not hold the bits a step requires (`RequireSet`/`RequireClear`).
    State(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    pub step: usize,
    pub name: &'static str,
    pub failure: Failure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    None,
    /// Waiting until this time (microseconds).
    Until(u64),
}

/// Runs a table of steps.
pub struct Sequence {
    steps: &'static [Step],
    next: usize,
    wait: Wait,
    /// The XTAL SI command of the current step has been issued.
    xtal_issued: bool,
    /// Register reads spent polling, for the boot log.
    pub polls: u32,
    /// `WaitClearSoft` steps that ran out of time, and the last one's name.
    pub soft_timeouts: u32,
    pub last_soft_timeout: Option<&'static str>,
    cut: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Call again (after `wait_us` microseconds, or now when 0).
    More { wait_us: u32 },
    Done,
}

impl Sequence {
    pub fn new(steps: &'static [Step]) -> Self { Self::for_cut(steps, 0) }

    /// A sequence for a chip of this cut (steps marked A-cut-only are skipped on others).
    pub fn for_cut(steps: &'static [Step], cut: u8) -> Self {
        Self { steps, next: 0, wait: Wait::None, xtal_issued: false, polls: 0, soft_timeouts: 0, last_soft_timeout: None, cut }
    }

    pub fn done(&self) -> bool { self.next >= self.steps.len() }

    /// The step being run (for a log line when the caller gives up).
    pub fn current(&self) -> Option<&'static str> { self.steps.get(self.next).map(|s| s.name) }

    /// Runs steps until one has to wait. Never spins: a wait returns `More`.
    pub fn advance(&mut self, m: &mut impl Mmio, now_us: u64) -> Result<Progress, Error> {
        while let Some(step) = self.steps.get(self.next) {
            let idx = self.next;
            if step.cut_a_only && self.cut != 0 { self.next += 1; continue; }
            let fail = |failure| Error { step: idx, name: step.name, failure };
            match step.op {
                Op::RequireOff => {
                    let state = (m.read32(r::IC_PWR_STATE) & r::WLMAC_PWR_STE_MASK) >> r::WLMAC_PWR_STE_SHIFT;
                    if state == r::MAC_PWR_ON { return Err(fail(Failure::AlreadyOn)); }
                }
                Op::ComboRegulator => {
                    let sel = (m.read32(r::SYS_STATUS1) & r::PAD_HCI_SEL_MASK) >> r::PAD_HCI_SEL_SHIFT;
                    if sel == r::HCI_SEL_PCIE_USB { set(m, r::LDO_AON_CTRL0, r::PD_REGU_L); }
                }
                Op::Set(reg, bits) => set(m, reg, bits),
                Op::Clear(reg, bits) => { let v = m.read32(reg); m.write32(reg, v & !bits); }
                Op::Field(reg, mask, value) => { let v = m.read32(reg); m.write32(reg, (v & !mask) | (value & mask)); }
                Op::Set8(reg, bits) => { let v = m.read8(reg); m.write8(reg, v | bits); }
                Op::Clear8(reg, bits) => { let v = m.read8(reg); m.write8(reg, v & !bits); }
                Op::Write8(reg, v) => m.write8(reg, v),
                Op::Write(reg, v) => m.write32(reg, v),
                Op::RequireSet(reg, bits) => {
                    let v = m.read32(reg);
                    if v & bits != bits || v == 0xffff_ffff || v == 0xeaea_eaea { return Err(fail(Failure::State(v))); }
                }
                Op::RequireClear(reg, bits) => {
                    let v = m.read32(reg);
                    if v & bits != 0 { return Err(fail(Failure::State(v))); }
                }
                Op::IndirectWrite(addr, v) => { m.write32(r::FILTER_MODEL_ADDR, addr); m.write32(r::INDIR_ACCESS, v); }
                Op::IndirectUpdate(addr, set_bits, clear_bits) => {
                    m.write32(r::FILTER_MODEL_ADDR, addr);
                    let v = m.read32(r::INDIR_ACCESS);
                    m.write32(r::FILTER_MODEL_ADDR, addr);
                    m.write32(r::INDIR_ACCESS, (v | set_bits) & !clear_bits);
                }
                Op::Clear16(reg, bits) => { let v = m.read16(reg); m.write16(reg, v & !bits); }
                Op::Write16(reg, v) => m.write16(reg, v),
                Op::Field8(reg, mask, value) => { let v = m.read8(reg); m.write8(reg, (v & !mask) | (value & mask)); }
                Op::Field16(reg, mask, value) => { let v = m.read16(reg); m.write16(reg, (v & !mask) | (value & mask)); }
                Op::WaitClearSoft(reg, bits, limit) => {
                    self.polls += 1;
                    if m.read32(reg) & bits != 0 {
                        if self.waiting(now_us, limit) { return Ok(Progress::More { wait_us: 1000.min(limit) }); }
                        self.soft_timeouts += 1;
                        self.last_soft_timeout = Some(step.name);
                    }
                }
                Op::WaitSet(reg, bits, limit) | Op::WaitClear(reg, bits, limit) => {
                    let want_set = matches!(step.op, Op::WaitSet(..));
                    self.polls += 1;
                    let v = m.read32(reg);
                    // Set waits for every bit set, clear for every bit clear
                    // (rtw89 polls `(busy & check) == 0`).
                    let done = if want_set { v & bits == bits } else { v & bits == 0 };
                    if !done {
                        if !self.waiting(now_us, limit) { return Err(fail(Failure::Timeout)); }
                        return Ok(Progress::More { wait_us: 1000 });
                    }
                }
                Op::Xtal(offset, value, mask) => {
                    if !self.xtal_issued {
                        m.write32(r::WLAN_XTAL_SI_CTRL, xtal_write(offset, value, mask));
                        self.xtal_issued = true;
                    }
                    self.polls += 1;
                    if m.read32(r::WLAN_XTAL_SI_CTRL) & r::XTAL_SI_CMD_POLL != 0 {
                        if !self.waiting(now_us, crate::power::XTAL_WAIT_US) { return Err(fail(Failure::Timeout)); }
                        return Ok(Progress::More { wait_us: 50 });
                    }
                    self.xtal_issued = false;
                }
                Op::Sleep(us) => {
                    match self.wait {
                        Wait::None => {
                            self.wait = Wait::Until(now_us + us as u64);
                            return Ok(Progress::More { wait_us: us });
                        }
                        Wait::Until(t) if now_us < t => return Ok(Progress::More { wait_us: (t - now_us) as u32 }),
                        Wait::Until(_) => {}
                    }
                }
            }
            self.wait = Wait::None;
            self.next += 1;
        }
        Ok(Progress::Done)
    }

    /// Starts or continues a bounded wait; false once it has run out.
    fn waiting(&mut self, now_us: u64, limit_us: u32) -> bool {
        match self.wait {
            Wait::None => { self.wait = Wait::Until(now_us + limit_us as u64); true }
            Wait::Until(t) => now_us < t,
        }
    }
}

fn set(m: &mut impl Mmio, reg: u32, bits: u32) { let v = m.read32(reg); m.write32(reg, v | bits); }

/// The XTAL SI control word for a masked write.
pub const fn xtal_write(offset: u8, value: u8, mask: u8) -> u32 {
    r::XTAL_SI_CMD_POLL | (0 << r::XTAL_SI_MODE_SHIFT) | ((mask as u32) << r::XTAL_SI_MASK_SHIFT)
        | ((value as u32) << r::XTAL_SI_DATA_SHIFT) | offset as u32
}

/// The XTAL SI control word for a read; the byte comes back in the data field
/// once the poll bit clears.
pub const fn xtal_read(offset: u8) -> u32 {
    r::XTAL_SI_CMD_POLL | (r::XTAL_SI_MODE_READ << r::XTAL_SI_MODE_SHIFT) | offset as u32
}
