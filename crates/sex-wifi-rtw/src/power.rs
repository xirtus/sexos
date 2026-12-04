// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Power-on of an RTL8852C on PCIe: from the state the firmware (UEFI) leaves
//! the card in to MAC, DMAC and CMAC0 powered and clocked, ready for the DMA
//! rings and the firmware download. The sequence is a table of register
//! operations; `PowerOn::advance` runs them one bounded step per call, so a
//! wait never blocks the service and a stuck chip names the step it stuck on.

use crate::regs::{self as r, xtal};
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
    /// Wait (up to `.2` microseconds) for bits to be set / cleared.
    WaitSet(u32, u32, u32),
    WaitClear(u32, u32, u32),
    /// Masked write into the analog block through XTAL SI: (offset, value, mask).
    Xtal(u8, u8, u8),
    Sleep(u32),
}

#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub name: &'static str,
    pub op: Op,
}

const fn s(name: &'static str, op: Op) -> Step { Step { name, op } }

const WAIT_US: u32 = 20_000;
/// The chip answers XTAL SI requests within 50 ms.
pub const XTAL_WAIT_US: u32 = 50_000;
/// Value the BT coexistence scoreboard gets once Wi-Fi is on (TP major notify).
pub const SCOREBOARD_WIFI_ON: u8 = 0x81;
pub const SCOREBOARD: u32 = 0x00ac;

/// RTL8852C power-on over PCIe.
pub const RTL8852C_PCIE: &[Step] = &[
    s("mac already on", Op::RequireOff),
    s("combo regulator", Op::ComboRegulator),
    s("no suspend fsm", Op::Clear(r::SYS_PW_CTRL, r::AFSM_WLSUS_EN | r::AFSM_PCIE_SUS_EN)),
    s("no wl/bt pdn", Op::Set(r::SYS_PW_CTRL, r::DIS_WLBT_PDNSUSEN_SOPC)),
    s("no wl/bt lps", Op::Set(r::WLLPS_CTRL, r::DIS_WLBT_LPSEN_LOPC)),
    s("no hw pdn", Op::Clear(r::SYS_PW_CTRL, r::APDM_HPDN)),
    s("no sw lps", Op::Clear(r::SYS_PW_CTRL, r::APFM_SWLPS)),
    s("ocp l1", Op::Field(r::SPS_DIG_ON_CTRL0, r::OCP_L1_MASK, 7 << r::OCP_L1_SHIFT)),
    s("wait system power", Op::WaitSet(r::SYS_PW_CTRL, r::RDY_SYSPWR, WAIT_US)),
    s("wlan on", Op::Set(r::SYS_PW_CTRL, r::EN_WLON)),
    s("mac on", Op::Set(r::SYS_PW_CTRL, r::APFN_ONMAC)),
    s("wait mac on", Op::WaitClear(r::SYS_PW_CTRL, r::APFN_ONMAC, WAIT_US)),
    // Two platform resets, then leave it enabled.
    s("platform on", Op::Set8(r::PLATFORM_ENABLE, r::PLATFORM_EN)),
    s("platform off", Op::Clear8(r::PLATFORM_ENABLE, r::PLATFORM_EN)),
    s("platform on", Op::Set8(r::PLATFORM_ENABLE, r::PLATFORM_EN)),
    s("platform off", Op::Clear8(r::PLATFORM_ENABLE, r::PLATFORM_EN)),
    s("platform on", Op::Set8(r::PLATFORM_ENABLE, r::PLATFORM_EN)),
    s("no pcie calibration", Op::Clear(r::SYS_SDIO_CTRL, r::PCIE_CALIB_EN_V1)),
    s("cmac1 off", Op::Clear(r::SYS_ISO_CTRL_EXTEND, r::CMAC1_FEN)),
    s("cmac1 isolated", Op::Set(r::SYS_ISO_CTRL_EXTEND, r::R_SYM_ISO_CMAC12PP)),
    s("cmac1 power", Op::Clear(r::AFE_CTRL1, r::SYM_WLCMAC1_PC_ALL)),
    s("pta pad", Op::Set(r::SYS_ADIE_PAD_PWR_CTRL, r::SYM_PADPDN_WL_PTA_1P3)),
    s("xtal gnd shdn", Op::Xtal(xtal::ANAPAR_WL, xtal::GND_SHDN_WL, xtal::GND_SHDN_WL)),
    s("rfc pad", Op::Set(r::SYS_ADIE_PAD_PWR_CTRL, r::SYM_PADPDN_WL_RFC_1P3)),
    s("xtal shdn", Op::Xtal(xtal::ANAPAR_WL, xtal::SHDN_WL, xtal::SHDN_WL)),
    s("xtal off wei", Op::Xtal(xtal::ANAPAR_WL, xtal::OFF_WEI, xtal::OFF_WEI)),
    s("xtal off ei", Op::Xtal(xtal::ANAPAR_WL, xtal::OFF_EI, xtal::OFF_EI)),
    s("xtal rfc2rf", Op::Xtal(xtal::ANAPAR_WL, 0, xtal::RFC2RF)),
    s("xtal pon wei", Op::Xtal(xtal::ANAPAR_WL, xtal::PON_WEI, xtal::PON_WEI)),
    s("xtal pon ei", Op::Xtal(xtal::ANAPAR_WL, xtal::PON_EI, xtal::PON_EI)),
    s("xtal sram2rfc", Op::Xtal(xtal::ANAPAR_WL, 0, xtal::SRAM2RFC)),
    s("xtal ldo lps", Op::Xtal(xtal::XMD_2, 0x10, xtal::LDO_LPS)),
    s("xtal lps cap", Op::Xtal(xtal::XMD_4, 0, xtal::LPS_CAP)),
    s("pmc unmask", Op::Set(r::PMC_DBG_CTRL2, r::SYSON_DIS_PMCR_WRMSK)),
    s("eb2core", Op::Set(r::SYS_ISO_CTRL, r::ISO_EB2CORE)),
    s("ev2ef b15", Op::Clear(r::SYS_ISO_CTRL, r::PWC_EV2EF_B15)),
    s("settle", Op::Sleep(1000)),
    s("ev2ef b14", Op::Clear(r::SYS_ISO_CTRL, r::PWC_EV2EF_B14)),
    s("pmc mask", Op::Clear(r::PMC_DBG_CTRL2, r::SYSON_DIS_PMCR_WRMSK)),
    s("pull low", Op::Set(r::GPIO0_15_PULL_LOW_EN, r::EECS_EESK_LED1_PULL_LOW)),
    s("dmac on", Op::Set(r::DMAC_FUNC_EN, r::DMAC_FUNC_ALL)),
    s("cmac0 on", Op::Set(r::CMAC_FUNC_EN, r::CMAC_FUNC_ALL)),
    s("eesk bt log", Op::Field(r::LED1_FUNC_SEL, r::PINMUX_EESK_FUNC_SEL_MASK, r::PINMUX_EESK_BT_LOG << r::PINMUX_EESK_FUNC_SEL_SHIFT)),
    s("tell bt", Op::Write8(SCOREBOARD + 3, SCOREBOARD_WIFI_ON)),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    AlreadyOn,
    Timeout,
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

/// The power-on state machine.
pub struct PowerOn {
    steps: &'static [Step],
    next: usize,
    wait: Wait,
    /// The XTAL SI command of the current step has been issued.
    xtal_issued: bool,
    /// Register reads spent polling, for the boot log.
    pub polls: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Call again (after `wait_us` microseconds, or now when 0).
    More { wait_us: u32 },
    Done,
}

impl PowerOn {
    pub fn new(steps: &'static [Step]) -> Self {
        Self { steps, next: 0, wait: Wait::None, xtal_issued: false, polls: 0 }
    }

    pub fn done(&self) -> bool { self.next >= self.steps.len() }

    /// The step being run (for a log line when the caller gives up).
    pub fn current(&self) -> Option<&'static str> { self.steps.get(self.next).map(|s| s.name) }

    /// Runs steps until one has to wait. Never spins: a wait returns `More`.
    pub fn advance(&mut self, m: &mut impl Mmio, now_us: u64) -> Result<Progress, Error> {
        while let Some(step) = self.steps.get(self.next) {
            let idx = self.next;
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
                Op::WaitSet(reg, bits, limit) | Op::WaitClear(reg, bits, limit) => {
                    let want_set = matches!(step.op, Op::WaitSet(..));
                    self.polls += 1;
                    let v = m.read32(reg);
                    if (v & bits == bits) != want_set {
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
                        if !self.waiting(now_us, XTAL_WAIT_US) { return Err(fail(Failure::Timeout)); }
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
