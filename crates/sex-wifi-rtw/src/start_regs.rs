// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Registers the rest of the start sequence touches (`start`): the PCIe
//! post-init (LTR, TX DMA stops), the PPDU status report, the RTS threshold
//! and the PCIe interrupt masks. Each name is the Linux rtw89 name (reg.h or
//! pci.h) without its `R_AX_`/`B_AX_` prefix. Registers already named in
//! `regs`, `init_regs` or `pcie` are used from there.

// ---- LTR (rtw89_pci_ltr_set_v1) ----
pub const LTR_DEC_CTRL: u32 = 0x1600;
pub const LTR_HW_DEC_EN: u32 = 1 << 2;
pub const LTR_SPACE_IDX_V1_MASK: u32 = 0x3;
/// PCI_LTR_SPC_500US.
pub const PCI_LTR_SPC_500US: u32 = 2;
pub const LTR_LATENCY_IDX0: u32 = 0x1604;
pub const LTR_LATENCY_IDX3: u32 = 0x1610;
pub const LTR_CTRL_0: u32 = 0x8410;
pub const LTR_HW_EN: u32 = 1 << 0;
pub const LTR_WD_NOEMP_CHK_V1: u32 = 1 << 1;
pub const LTR_IDLE_TIMER_IDX_MASK: u32 = 0x7 << 8;
/// PCI_LTR_IDLE_TIMER_3_2MS.
pub const PCI_LTR_IDLE_TIMER_3_2MS: u32 = 7;
pub const LTR_CTRL_1: u32 = 0x8414;
pub const LTR_RX0_TH_MASK: u32 = 0xfff;
pub const LTR_RX1_TH_MASK: u32 = 0xfff << 16;
/// Values written by rtw89_pci_ltr_set_v1: both RX thresholds, and the
/// latency words for index 3 and index 0.
pub const LTR_RX_TH: u32 = 0x28;
pub const LTR_LATENCY_IDX3_VAL: u32 = 0x9003_9003;
pub const LTR_LATENCY_IDX0_VAL: u32 = 0x880b_880b;
/// PCI_EXP_DEVCTL2 (offset in the PCIe capability) and its LTR enable bit:
/// what the service reads from config space for `start::Config::ltr_enabled`.
pub const PCI_EXP_DEVCTL2: u32 = 0x28;
pub const PCI_EXP_DEVCTL2_LTR_EN: u16 = 0x0400;

// ---- TX DMA stops (rtw89_pci_ctrl_txdma_ch_ax, rtw8852c_pci_info) ----
/// B_AX_TX_STOP1_MASK: ACH0-7, CH8, CH9, CH12 (`pcie::HAXI_DMA_STOP1`).
pub const TX_STOP1_MASK: u32 = 0x7ff << 8;
/// B_AX_TX_STOP2_ALL: CH10, CH11 (`pcie::HAXI_DMA_STOP2`).
pub const TX_STOP2_ALL: u32 = 0x3;
pub const STOP_WPDMA: u32 = 1 << 19;
pub const STOP_PCIEIO: u32 = 1 << 20;

// ---- PPDU status (rtw89_mac_cfg_ppdu_status_ax) ----
pub const PPDU_STAT: u32 = 0xce40;
pub const PPDU_STAT_RPT_EN: u32 = 1 << 0;
pub const APP_MAC_INFO_RPT: u32 = 1 << 1;
pub const APP_PLCP_HDR_RPT: u32 = 1 << 3;
pub const PPDU_STAT_RPT_CRC32: u32 = 1 << 5;
pub const HW_RPT_FWD: u32 = 0x9c18;
pub const FWD_PPDU_STAT_MASK: u32 = 0x3;
/// RTW89_PRPT_DEST_HOST.
pub const PRPT_DEST_HOST: u32 = 1;

// ---- RTS threshold (__rtw89_mac_update_rts_threshold) ----
/// R_AX_AGG_LEN_HT_0 (16-bit accesses): length threshold 7:0, TX time 15:8.
pub const AGG_LEN_HT_0: u32 = 0xc614;
pub const RTS_LEN_TH_MASK: u16 = 0xff;
pub const RTS_TXTIME_TH_MASK: u16 = 0xff << 8;
/// MAC_AX_TIME_TH_SH, _LEN_TH_SH, _TIME_TH_MAX, _LEN_TH_MAX, _TIME_TH_DEF, _LEN_TH_DEF.
pub const MAC_AX_TIME_TH_SH: u32 = 5;
pub const MAC_AX_LEN_TH_SH: u32 = 4;
pub const MAC_AX_TIME_TH_MAX: u32 = 255;
pub const MAC_AX_LEN_TH_MAX: u32 = 255;
pub const MAC_AX_TIME_TH_DEF: u32 = 88;
pub const MAC_AX_LEN_TH_DEF: u32 = 4080;

// ---- PCIe interrupt masks (rtw89_pci_enable_intr_v1, rtw89_pci_default_intr_mask_v1) ----
/// R_AX_PCIE_HIMR00_V1: the indirect ("which block raised it") enables.
pub const PCIE_HIMR00_V1: u32 = 0x30b0;
pub const HCI_AXIDMA_INT_EN: u32 = 1 << 29;
pub const HS1ISR_IND_INT_EN: u32 = 1 << 25;
pub const HS0ISR_IND_INT_EN: u32 = 1 << 24;
/// R_AX_HIMR0: firmware halt and watchdog.
pub const HIMR0: u32 = 0x01a0;
pub const WDT_TIMEOUT_INT_EN: u32 = 1 << 22;
pub const HALT_C2H_INT_EN: u32 = 1 << 21;
/// R_AX_HAXI_HIMR00: the DMA interrupts.
pub const HAXI_HIMR00: u32 = 0x10b0;
pub const RPQBD_FULL_INT_EN: u32 = 1 << 20;
pub const RDU_INT_EN: u32 = 1 << 19;
pub const RXDMA_STUCK_INT_EN: u32 = 1 << 18;
pub const TXDMA_STUCK_INT_EN: u32 = 1 << 17;
pub const RPQDMA_INT_EN: u32 = 1 << 2;
pub const RXP1DMA_INT_EN: u32 = 1 << 1;
pub const RXDMA_INT_EN: u32 = 1 << 0;
/// R_AX_HIMR1.
pub const HIMR1: u32 = 0x01a8;
pub const GPIO18_INT_EN: u32 = 1 << 2;
