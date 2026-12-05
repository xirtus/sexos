// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Register addresses and bits used before the firmware runs. Every value is
//! from Linux mt76 (`mt792x_regs.h`, `mt7921/regs.h`, `mt7925/regs.h`,
//! `dma.h`); the `// linux:` tag names the macro and its header, and
//! `scripts/gen_mt76_tables.py --check` compares each one with the pinned
//! Linux source. Addresses at or above 0x100000 (0x200000 on the MT7925) are
//! chip-bus addresses that `remap::Bus` translates into the BAR.

// Ownership handshake between the host and the chip's firmware.
pub const CONN_ON_LPCTL: u32 = 0x7c06_0010; // linux: MT_CONN_ON_LPCTL mt792x_regs.h
pub const LPCR_HOST_SET_OWN: u32 = 1 << 0; // linux: PCIE_LPCR_HOST_SET_OWN mt792x_regs.h
pub const LPCR_HOST_CLR_OWN: u32 = 1 << 1; // linux: PCIE_LPCR_HOST_CLR_OWN mt792x_regs.h
pub const LPCR_HOST_OWN_SYNC: u32 = 1 << 2; // linux: PCIE_LPCR_HOST_OWN_SYNC mt792x_regs.h
pub const CONN_ON_MISC: u32 = 0x7c06_00f0; // linux: MT_CONN_ON_MISC mt792x_regs.h
pub const TOP_MISC_FW_STATE: u32 = 0x7; // linux: MT_TOP_MISC_FW_STATE mt792x_regs.h
pub const TOP_MISC2_FW_PWR_ON: u32 = 1 << 0; // linux: MT_TOP_MISC2_FW_PWR_ON mt792x_regs.h
pub const TOP_MISC2_FW_N9_RDY: u32 = 0x3; // linux: MT_TOP_MISC2_FW_N9_RDY mt792x_regs.h
/// MT7921 driver own through the WF top block (mt7921e_driver_own).
pub const TOP_LPCR_HOST_BAND0: u32 = 0x1806_0010; // linux: MT_TOP_LPCR_HOST_BAND0 mt792x_regs.h
pub const TOP_LPCR_HOST_FW_OWN: u32 = 1 << 0; // linux: MT_TOP_LPCR_HOST_FW_OWN mt792x_regs.h
pub const TOP_LPCR_HOST_DRV_OWN: u32 = 1 << 1; // linux: MT_TOP_LPCR_HOST_DRV_OWN mt792x_regs.h

// Chip identity.
pub const HW_BOUND: u32 = 0x7001_0020; // linux: MT_HW_BOUND mt792x_regs.h
pub const HW_CHIPID: u32 = 0x7001_0200; // linux: MT_HW_CHIPID mt792x_regs.h
pub const HW_REV: u32 = 0x7001_0204; // linux: MT_HW_REV mt792x_regs.h
/// MT7925: sleep protection on the EMI path before the WF subsystem reset.
pub const HW_EMI_CTL: u32 = 0x1801_1100; // linux: MT_HW_EMI_CTL mt792x_regs.h
pub const HW_EMI_CTL_SLPPROT_EN: u32 = 1 << 1; // linux: MT_HW_EMI_CTL_SLPPROT_EN mt792x_regs.h

// WF subsystem reset (connac2 at 0x18000140, connac3 at 0x7c000140).
pub const WFSYS_SW_RST_B_7921: u32 = 0x1800_0140; // linux: MT_WFSYS_SW_RST_B mt7921/regs.h
pub const WFSYS_SW_RST_B_7925: u32 = 0x7c00_0140; // linux: MT_WFSYS_SW_RST_B mt7925/regs.h
pub const WFSYS_SW_RST_B: u32 = 1 << 0; // linux: WFSYS_SW_RST_B mt792x_regs.h
pub const WFSYS_SW_INIT_DONE: u32 = 1 << 4; // linux: WFSYS_SW_INIT_DONE mt792x_regs.h

/// Firmware operation mode word in MCU SRAM, set to normal before download (MT7921).
pub const SWDEF_MODE: u32 = 0x0041_f23c; // linux: MT_SWDEF_MODE mt792x_regs.h
pub const SWDEF_NORMAL_MODE: u32 = 0; // linux: MT_SWDEF_NORMAL_MODE mt792x_regs.h

// Address remapping windows.
pub const HIF_REMAP_L1_7921: u32 = 0x000f_e24c; // linux: MT_HIF_REMAP_L1 mt7921/regs.h
pub const HIF_REMAP_BASE_L1_7921: u32 = 0x0004_0000; // linux: MT_HIF_REMAP_BASE_L1 mt7921/regs.h
pub const HIF_REMAP_L1_7925: u32 = 0x0015_5024; // linux: MT_HIF_REMAP_L1 mt7925/regs.h
pub const HIF_REMAP_BASE_L1_7925: u32 = 0x0013_0000; // linux: MT_HIF_REMAP_BASE_L1 mt7925/regs.h
pub const HIF_REMAP_L2_7925: u32 = 0x0000_0120; // linux: MT_HIF_REMAP_L2 mt7925/regs.h
pub const HIF_REMAP_BASE_L2_7925: u32 = 0x1850_0000; // linux: MT_HIF_REMAP_BASE_L2 mt7925/regs.h

// PCIe MAC (same offsets on both families).
pub const PCIE_MAC_INT_ENABLE: u32 = 0x0001_0188; // linux: MT_PCIE_MAC_INT_ENABLE mt7921/regs.h
pub const PCIE_MAC_PM: u32 = 0x0001_0194; // linux: MT_PCIE_MAC_PM mt7921/regs.h
pub const PCIE_MAC_INT_ENABLE_7925: u32 = 0x0001_0188; // linux: MT7925_PCIE_MAC_INT_ENABLE mt7925/regs.h
pub const PCIE_MAC_PM_7925: u32 = 0x0001_0194; // linux: MT7925_PCIE_MAC_PM mt7925/regs.h
pub const PCIE_MAC_PM_L0S_DIS: u32 = 1 << 8; // linux: MT_PCIE_MAC_PM_L0S_DIS mt792x_regs.h

// WFDMA0, the host DMA engine.
pub const WFDMA0_BASE: u32 = 0x000d_4000; // linux: MT_WFDMA0_BASE mt792x_regs.h
pub const WFDMA0_HOST_INT_STA: u32 = 0x000d_4200; // linux: MT_WFDMA0_HOST_INT_STA mt792x_regs.h
pub const WFDMA0_HOST_INT_ENA: u32 = 0x000d_4204; // linux: MT_WFDMA0_HOST_INT_ENA mt7921/regs.h
pub const WFDMA0_GLO_CFG: u32 = 0x000d_4208; // linux: MT_WFDMA0_GLO_CFG mt792x_regs.h
pub const GLO_CFG_TX_DMA_EN: u32 = 1 << 0; // linux: MT_WFDMA0_GLO_CFG_TX_DMA_EN mt792x_regs.h
pub const GLO_CFG_TX_DMA_BUSY: u32 = 1 << 1; // linux: MT_WFDMA0_GLO_CFG_TX_DMA_BUSY mt792x_regs.h
pub const GLO_CFG_RX_DMA_EN: u32 = 1 << 2; // linux: MT_WFDMA0_GLO_CFG_RX_DMA_EN mt792x_regs.h
pub const GLO_CFG_RX_DMA_BUSY: u32 = 1 << 3; // linux: MT_WFDMA0_GLO_CFG_RX_DMA_BUSY mt792x_regs.h
pub const GLO_CFG_DMA_SIZE_SHIFT: u32 = 4;
pub const GLO_CFG_DMA_SIZE: u32 = 0x30; // linux: MT_WFDMA0_GLO_CFG_DMA_SIZE mt792x_regs.h
pub const GLO_CFG_TX_WB_DDONE: u32 = 1 << 6; // linux: MT_WFDMA0_GLO_CFG_TX_WB_DDONE mt792x_regs.h
pub const GLO_CFG_FIFO_DIS_CHECK: u32 = 1 << 11; // linux: MT_WFDMA0_GLO_CFG_FIFO_DIS_CHECK mt792x_regs.h
pub const GLO_CFG_FIFO_LITTLE_ENDIAN: u32 = 1 << 12; // linux: MT_WFDMA0_GLO_CFG_FIFO_LITTLE_ENDIAN mt792x_regs.h
pub const GLO_CFG_RX_WB_DDONE: u32 = 1 << 13; // linux: MT_WFDMA0_GLO_CFG_RX_WB_DDONE mt792x_regs.h
pub const GLO_CFG_CSR_DISP_BASE_PTR_CHAIN_EN: u32 = 1 << 15; // linux: MT_WFDMA0_GLO_CFG_CSR_DISP_BASE_PTR_CHAIN_EN mt792x_regs.h
pub const GLO_CFG_OMIT_RX_INFO_PFET2: u32 = 1 << 21; // linux: MT_WFDMA0_GLO_CFG_OMIT_RX_INFO_PFET2 mt792x_regs.h
pub const GLO_CFG_OMIT_RX_INFO: u32 = 1 << 27; // linux: MT_WFDMA0_GLO_CFG_OMIT_RX_INFO mt792x_regs.h
pub const GLO_CFG_OMIT_TX_INFO: u32 = 1 << 28; // linux: MT_WFDMA0_GLO_CFG_OMIT_TX_INFO mt792x_regs.h
pub const GLO_CFG_CLK_GAT_DIS: u32 = 1 << 30; // linux: MT_WFDMA0_GLO_CFG_CLK_GAT_DIS mt792x_regs.h
pub const WFDMA0_RST_DTX_PTR: u32 = 0x000d_420c; // linux: MT_WFDMA0_RST_DTX_PTR mt792x_regs.h
pub const WFDMA0_RST_DRX_PTR: u32 = 0x000d_4280; // linux: MT_WFDMA0_RST_DRX_PTR mt792x_regs.h
pub const WFDMA0_INT_RX_PRI: u32 = 0x000d_4298; // linux: MT_WFDMA0_INT_RX_PRI mt792x_regs.h
pub const WFDMA0_INT_TX_PRI: u32 = 0x000d_429c; // linux: MT_WFDMA0_INT_TX_PRI mt792x_regs.h
pub const WFDMA0_GLO_CFG_EXT0: u32 = 0x000d_42b0; // linux: MT_WFDMA0_GLO_CFG_EXT0 mt792x_regs.h
pub const GLO_CFG_EXT0_TX_DMASHDL_EN: u32 = 1 << 6; // linux: MT_WFDMA0_GLO_CFG_EXT0_CSR_TX_DMASHDL_EN mt792x_regs.h
pub const WFDMA0_PRI_DLY_INT_CFG0: u32 = 0x000d_42f0; // linux: MT_WFDMA0_PRI_DLY_INT_CFG0 mt792x_regs.h
pub const MCU2HOST_SW_INT_ENA: u32 = 0x000d_41f4; // linux: MT_MCU2HOST_SW_INT_ENA mt792x_regs.h
pub const MCU_CMD_WAKE_RX_PCIE: u32 = 1 << 0; // linux: MT_MCU_CMD_WAKE_RX_PCIE mt792x_regs.h
/// Interrupt bit for a firmware-to-host software interrupt (MT_INT_MCU_CMD).
pub const INT_MCU_CMD: u32 = 1 << 29; // linux: MCU2HOST_SW_INT_ENA mt792x_regs.h
pub const WFDMA0_TX_RING0_EXT_CTRL: u32 = 0x000d_4600; // linux: MT_WFDMA0_TX_RING0_EXT_CTRL mt792x_regs.h
pub const WFDMA0_RX_RING0_EXT_CTRL: u32 = 0x000d_4680; // linux: MT_WFDMA0_RX_RING0_EXT_CTRL mt792x_regs.h
pub const TX_RING_BASE: u32 = 0x000d_4300; // linux: MT_TX_RING_BASE mt792x_regs.h
pub const RX_EVENT_RING_BASE: u32 = 0x000d_4500; // linux: MT_RX_EVENT_RING_BASE mt792x_regs.h
pub const RX_DATA_RING_BASE_7921: u32 = 0x000d_4520; // linux: MT_RX_DATA_RING_BASE mt7921/regs.h
pub const RX_DATA_RING_BASE_7925: u32 = 0x000d_4500; // linux: MT_RX_DATA_RING_BASE mt7925/regs.h
/// Registers of one ring: descriptor base, size, CPU index, DMA index.
pub const RING_REGS_SIZE: u32 = 0x10; // linux: MT_RING_SIZE dma.h
/// Driver-written marker the firmware clears when the WFDMA lost its state.
pub const WFDMA_DUMMY_CR: u32 = 0x5400_0120; // linux: MT_WFDMA_DUMMY_CR mt792x_regs.h
pub const WFDMA_NEED_REINIT: u32 = 1 << 1; // linux: MT_WFDMA_NEED_REINIT mt792x_regs.h
pub const UWFDMA0_GLO_CFG_EXT1: u32 = 0x7c02_42b4; // linux: MT_UWFDMA0_GLO_CFG_EXT1 mt792x_regs.h
pub const DMASHDL_SW_CONTROL: u32 = 0x7c02_6004; // linux: MT_DMASHDL_SW_CONTROL mt792x_regs.h
pub const DMASHDL_BYPASS: u32 = 1 << 28; // linux: MT_DMASHDL_DMASHDL_BYPASS mt792x_regs.h

// Interrupt bits (MT_WFDMA0_HOST_INT_ENA / _STA).
pub const HOST_RX_DONE_INT_ENA0: u32 = 1 << 0; // linux: HOST_RX_DONE_INT_ENA0 mt792x_regs.h
pub const HOST_RX_DONE_INT_ENA2: u32 = 1 << 2; // linux: HOST_RX_DONE_INT_ENA2 mt792x_regs.h
pub const HOST_RX_DONE_INT_ENA4: u32 = 1 << 22; // linux: HOST_RX_DONE_INT_ENA4 mt7921/regs.h
pub const HOST_TX_DONE_INT_ENA0: u32 = 1 << 4; // linux: HOST_TX_DONE_INT_ENA0 mt792x_regs.h
pub const HOST_TX_DONE_INT_ENA15: u32 = 1 << 25; // linux: HOST_TX_DONE_INT_ENA15 mt7925/regs.h
pub const HOST_TX_DONE_INT_ENA16: u32 = 1 << 26; // linux: HOST_TX_DONE_INT_ENA16 mt7921/regs.h
pub const HOST_TX_DONE_INT_ENA17: u32 = 1 << 27; // linux: HOST_TX_DONE_INT_ENA17 mt7921/regs.h
/// TX done for rings 0-14 as Linux enables them (GENMASK(18, 4)).
pub const HOST_TX_DONE_RINGS_0_14: u32 = 0x0007_fff0;

// DMA descriptor control word (struct mt76_desc.ctrl).
pub const DMA_CTL_SD_LEN1_MASK: u32 = 0x3fff; // linux: MT_DMA_CTL_SD_LEN1 dma.h
pub const DMA_CTL_LAST_SEC1: u32 = 1 << 14; // linux: MT_DMA_CTL_LAST_SEC1 dma.h
pub const DMA_CTL_SD_LEN0_SHIFT: u32 = 16;
pub const DMA_CTL_SD_LEN0: u32 = 0x3fff_0000; // linux: MT_DMA_CTL_SD_LEN0 dma.h
pub const DMA_CTL_LAST_SEC0: u32 = 1 << 30; // linux: MT_DMA_CTL_LAST_SEC0 dma.h
pub const DMA_CTL_DMA_DONE: u32 = 1 << 31; // linux: MT_DMA_CTL_DMA_DONE dma.h
