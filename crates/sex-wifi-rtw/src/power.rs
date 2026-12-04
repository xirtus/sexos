// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Power-on of an RTL8852C on PCIe: from the state the firmware (UEFI) leaves
//! the card in to MAC, DMAC and CMAC0 powered and clocked, ready for the DMA
//! rings and the firmware download. The sequence is a table of register
//! operations run by `seq::Sequence` (`PowerOn` here).

use crate::regs::{self as r, xtal};
pub use crate::seq::{xtal_write, Error, Failure, Op, Progress, Sequence as PowerOn, Step};
use crate::seq::s;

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

