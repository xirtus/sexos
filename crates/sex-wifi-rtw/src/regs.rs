// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Register offsets and bits of the 802.11ax ("AX") MAC block that the
//! RTL8852C shares with its rtw89-class siblings. Only what this crate uses.

pub const SYS_ISO_CTRL: u32 = 0x0000;
pub const ISO_EB2CORE: u32 = 1 << 8;
pub const PWC_EV2EF_B14: u32 = 1 << 14;
pub const PWC_EV2EF_B15: u32 = 1 << 15;

pub const SYS_PW_CTRL: u32 = 0x0004;

/// Efuse autoload status, read as 16 bits: AUTOLOAD_SUS set once the chip
/// loaded its efuse at power-up.
pub const SYS_WL_EFUSE_CTRL: u32 = 0x000a;
pub const AUTOLOAD_SUS: u16 = 1 << 5;

/// Direct ("DDV") efuse read: address in 26:16, the chip sets EF_RDY when the
/// byte is in the low bits.
pub const EFUSE_CTRL: u32 = 0x0030;
pub const EF_RDY: u32 = 1 << 29;
pub const EF_ADDR_SHIFT: u32 = 16;
pub const EF_ADDR_MASK: u32 = 0x7ff << EF_ADDR_SHIFT;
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
pub const XTAL_SI_MODE_READ: u32 = 1;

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
    /// The second ("DAV") efuse behind the analog block: low address byte,
    /// control (mode select 7:6, ready 5, high address 2:0), read value.
    pub const EF_LOW_ADDR: u8 = 0x62;
    pub const EF_CTRL: u8 = 0x63;
    pub const EF_MODE_SEL: u8 = 0xc0;
    pub const EF_RDY: u8 = 1 << 5;
    pub const EF_HIGH_ADDR: u8 = 0x07;
    pub const EF_READ_VAL: u8 = 0x7a;
}

/// Indirect window into the chip's own address space: write the address to
/// FILTER_MODEL_ADDR, then read or write INDIR_ACCESS.
pub const FILTER_MODEL_ADDR: u32 = 0x0c04;
pub const INDIR_ACCESS: u32 = 0x4_0000;
/// The Wi-Fi CPU's local registers in that space.
pub const CPU_LOCAL: u32 = 0x1800_3000;

pub const SYS_CLK_CTRL: u32 = 0x0008;
pub const CPU_CLK_EN: u32 = 1 << 14;
pub const HALT_H2C_CTRL: u32 = 0x0160;
pub const HALT_C2H_CTRL: u32 = 0x0164;
pub const HALT_H2C: u32 = 0x0168;
pub const HALT_C2H: u32 = 0x016c;
pub const UDM1: u32 = 0x01f4;
pub const UDM2: u32 = 0x01f8;

/// Firmware download control and status.
pub const WCPU_FW_CTRL: u32 = 0x01e0;
pub const WCPU_FWDL_EN: u32 = 1 << 0;
pub const H2C_PATH_RDY: u32 = 1 << 1;
pub const FWDL_PATH_RDY: u32 = 1 << 2;
pub const FWDL_STS_SHIFT: u32 = 5;
pub const FWDL_STS_MASK: u32 = 0x7 << FWDL_STS_SHIFT;
pub const BOOT_REASON: u32 = 0x01e6;
pub const BOOT_DBG: u32 = 0x83f0;

/// Download states the boot ROM reports in WCPU_FW_CTRL bits 7:5.
pub mod fwdl {
    pub const INITIAL: u32 = 0;
    pub const ONGOING: u32 = 1;
    pub const CHECKSUM_FAIL: u32 = 2;
    pub const SECURITY_FAIL: u32 = 3;
    pub const CUT_MISMATCH: u32 = 4;
    pub const WCPU_FWDL_RDY: u32 = 6;
    pub const WCPU_FW_INIT_RDY: u32 = 7;
}

pub const HCI_FUNC_EN: u32 = 0x7880;
pub const HCI_TXDMA_EN: u32 = 1 << 0;
pub const HCI_RXDMA_EN: u32 = 1 << 1;
pub const DMAC_CLK_EN: u32 = 0x8404;
pub const MAC_FUNC_EN: u32 = 1 << 30;
pub const DMAC_EN: u32 = 1 << 29;
pub const DLE_WDE_EN: u32 = 1 << 26;
pub const DLE_PLE_EN: u32 = 1 << 23;
pub const AXIDMA_EN: u32 = 1 << 3;
pub const DLE_WDE_CLK_EN: u32 = 1 << 26;
pub const DLE_PLE_CLK_EN: u32 = 1 << 23;

/// Data-link engine (the chip's packet memory): WDE holds descriptors, PLE packets.
pub const WDE_PKTBUF_CFG: u32 = 0x8c08;
pub const WDE_QTA_CFG: u32 = 0x8c40;
pub const WDE_INI_STATUS: u32 = 0x8d00;
pub const PLE_PKTBUF_CFG: u32 = 0x9008;
pub const PLE_QTA_CFG: u32 = 0x9040;
pub const PLE_INI_STATUS: u32 = 0x9100;
pub const DLE_INI_RDY: u32 = 0x3;
/// Page select (1:0), start bound in 8 KiB units (13:8), free pages (28:16).
pub const PKTBUF_CFG_MASK: u32 = 0x1fff_3f03;

/// Host flow control.
pub const HCI_FC_CTRL: u32 = 0x1700;
pub const HCI_FC_EN: u32 = 1 << 0;
pub const HCI_FC_CH12_EN: u32 = 1 << 3;
pub const HCI_FC_CH12_FULL_COND_MASK: u32 = 0x3 << 10;
pub const CH_PAGE_CTRL: u32 = 0x1704;
pub const PREC_PAGE_CH12_SHIFT: u32 = 16;
