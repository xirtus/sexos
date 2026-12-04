// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Register offsets and bits of the 802.11ax ("AX") MAC block that the
//! RTL8852C shares with its rtw89-class siblings. Only what this crate uses.

pub const SYS_ISO_CTRL: u32 = 0x0000;
pub const ISO_EB2CORE: u32 = 1 << 8;
pub const PWC_EV2EF_B14: u32 = 1 << 14;
pub const PWC_EV2EF_B15: u32 = 1 << 15;

pub const SYS_PW_CTRL: u32 = 0x0004;
pub const APFN_ONMAC: u32 = 1 << 8;
pub const APFM_SWLPS: u32 = 1 << 10;
pub const AFSM_WLSUS_EN: u32 = 1 << 11;
pub const AFSM_PCIE_SUS_EN: u32 = 1 << 12;
pub const APDM_HPDN: u32 = 1 << 15;
pub const EN_WLON: u32 = 1 << 16;
pub const RDY_SYSPWR: u32 = 1 << 17;
pub const DIS_WLBT_PDNSUSEN_SOPC: u32 = 1 << 18;

pub const SYS_ADIE_PAD_PWR_CTRL: u32 = 0x0018;
pub const SYM_PADPDN_WL_RFC_1P3: u32 = 1 << 5;
pub const SYM_PADPDN_WL_PTA_1P3: u32 = 1 << 6;

pub const AFE_CTRL1: u32 = 0x0024;
/// The five CMAC1 power-control enables (P4..P1 and the block itself).
pub const SYM_WLCMAC1_PC_ALL: u32 = 0x1f;

pub const SYS_SDIO_CTRL: u32 = 0x0070;
pub const PCIE_CALIB_EN_V1: u32 = 1 << 12;

pub const SYS_ISO_CTRL_EXTEND: u32 = 0x0080;
pub const R_SYM_ISO_CMAC12PP: u32 = 1 << 5;
pub const CMAC1_FEN: u32 = 1 << 30;

pub const PLATFORM_ENABLE: u32 = 0x0088;
pub const PLATFORM_EN: u8 = 1 << 0;
pub const WCPU_EN: u32 = 1 << 1;

pub const WLLPS_CTRL: u32 = 0x0090;
pub const DIS_WLBT_LPSEN_LOPC: u32 = 1 << 1;

pub const PMC_DBG_CTRL2: u32 = 0x00cc;
pub const SYSON_DIS_PMCR_WRMSK: u32 = 1 << 2;

/// Chip version (cut) in bits 15:12: 0 = A-cut, 1 = B-cut, ...
pub const SYS_CFG1: u32 = 0x00f0;
pub const CHIP_VER_SHIFT: u32 = 12;
pub const CHIP_VER_MASK: u32 = 0xf << CHIP_VER_SHIFT;

pub const SYS_STATUS1: u32 = 0x00f4;
pub const PAD_HCI_SEL_SHIFT: u32 = 3;
pub const PAD_HCI_SEL_MASK: u32 = 0x7 << PAD_HCI_SEL_SHIFT;
/// Strap value of a combo part wired for both PCIe and USB.
pub const HCI_SEL_PCIE_USB: u32 = 3;

pub const SPS_DIG_ON_CTRL0: u32 = 0x0200;
pub const OCP_L1_SHIFT: u32 = 13;
pub const OCP_L1_MASK: u32 = 0x7 << OCP_L1_SHIFT;

pub const LDO_AON_CTRL0: u32 = 0x0218;
pub const PD_REGU_L: u32 = 1 << 16;

/// Indirect access to the crystal/analog block ("XTAL SI").
pub const WLAN_XTAL_SI_CTRL: u32 = 0x0270;
pub const XTAL_SI_CMD_POLL: u32 = 1 << 31;
pub const XTAL_SI_MODE_SHIFT: u32 = 24; // 0 = write, 1 = read
pub const XTAL_SI_MASK_SHIFT: u32 = 16;
pub const XTAL_SI_DATA_SHIFT: u32 = 8;

pub const LED1_FUNC_SEL: u32 = 0x02dc;
pub const PINMUX_EESK_FUNC_SEL_SHIFT: u32 = 24;
pub const PINMUX_EESK_FUNC_SEL_MASK: u32 = 0xf << PINMUX_EESK_FUNC_SEL_SHIFT;
pub const PINMUX_EESK_BT_LOG: u32 = 1;

pub const GPIO0_15_PULL_LOW_EN: u32 = 0x02e4;
/// EECS, EESK and LED1 pull-low enables.
pub const EECS_EESK_LED1_PULL_LOW: u32 = 0x7 << 16;

pub const IC_PWR_STATE: u32 = 0x03f0;
pub const WLMAC_PWR_STE_SHIFT: u32 = 8;
pub const WLMAC_PWR_STE_MASK: u32 = 0x3 << WLMAC_PWR_STE_SHIFT;
pub const MAC_PWR_ON: u32 = 1;

/// Every DMAC function enable (MAC, DMAC, MPDU processor, WD release, WDE/PLE,
/// TX packet control, station scheduler, packet buffer, tables, packet in,
/// CPU IO, dispatcher, BB report, security, MAC_UN, AXI DMA).
pub const DMAC_FUNC_EN: u32 = 0x8400;
pub const DMAC_FUNC_ALL: u32 = 0x7fff_c000;
/// CMAC0 enables: CMAC, TX, RX, forced register clock, PHY interface, CMAC DMA,
/// protocol top, scheduler, TMAC, RMAC.
pub const CMAC_FUNC_EN: u32 = 0xc000;
pub const CMAC_FUNC_ALL: u32 = 0x7000_803f;

/// XTAL SI offsets and bits in the analog block.
pub mod xtal {
    pub const XMD_2: u8 = 0x24;
    pub const XMD_4: u8 = 0x26;
    pub const ANAPAR_WL: u8 = 0x90;
    pub const PON_WEI: u8 = 1 << 0;
    pub const PON_EI: u8 = 1 << 1;
    pub const OFF_WEI: u8 = 1 << 2;
    pub const OFF_EI: u8 = 1 << 3;
    pub const RFC2RF: u8 = 1 << 4;
    pub const SHDN_WL: u8 = 1 << 5;
    pub const GND_SHDN_WL: u8 = 1 << 6;
    pub const SRAM2RFC: u8 = 1 << 7;
    pub const LDO_LPS: u8 = 0x70;
    pub const LPS_CAP: u8 = 0x0f;
}
