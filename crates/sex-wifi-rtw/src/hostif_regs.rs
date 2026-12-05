// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Constants of the host interface above the rings: the RX buffer info word
//! and release reports (pci.h), the RX descriptor (txrx.h), packet types
//! (core.h), C2H headers and acks, the H2C/C2H register messages and the
//! interface host commands (fw.h, cam.h), and the port registers (reg.h,
//! mac.h). Every name here is the exact Linux rtw89 name, so
//! `scripts/check_rtw_dm_regs.py` can compare each value with the pinned
//! headers. (Enum members Linux numbers implicitly are not here; they sit
//! next to their users with a comment.)
#![allow(non_upper_case_globals)]

const fn bit(n: u32) -> u32 { 1 << n }
const fn genmask(h: u32, l: u32) -> u32 { (u32::MAX >> (31 - h)) & (u32::MAX << l) }

// ---- RX buffer info word, release report (pci.h) ----
pub const RTW89_PCI_RXBD_FS: u32 = bit(15);
pub const RTW89_PCI_RXBD_LS: u32 = bit(14);
pub const RTW89_PCI_RXBD_WRITE_SIZE: u32 = genmask(13, 0);
pub const RTW89_PCI_RXBD_TAG: u32 = genmask(28, 16);
pub const RTW89_PCI_RPP_POLLUTED: u32 = bit(31);
pub const RTW89_PCI_RPP_SEQ: u32 = genmask(30, 16);
pub const RTW89_PCI_RPP_TX_STATUS: u32 = genmask(15, 13);
pub const RTW89_PCI_RPP_QSEL: u32 = genmask(12, 8);
pub const RTW89_PCI_RPP_MACID: u32 = genmask(7, 0);

// ---- RX descriptor of 802.11ax chips (txrx.h) ----
pub const AX_RXD_RPKT_LEN_MASK: u32 = genmask(13, 0);
pub const AX_RXD_SHIFT_MASK: u32 = genmask(15, 14);
pub const AX_RXD_MAC_INFO_VLD: u32 = bit(23);
pub const AX_RXD_RPKT_TYPE_MASK: u32 = genmask(27, 24);
pub const AX_RXD_DRV_INFO_SIZE_MASK: u32 = genmask(30, 28);
pub const AX_RXD_LONG_RXD: u32 = bit(31);
pub const AX_RXD_PPDU_TYPE_MASK: u32 = genmask(3, 0);
pub const AX_RXD_PPDU_CNT_MASK: u32 = genmask(6, 4);
pub const AX_RXD_SR_EN: u32 = bit(7);
pub const AX_RXD_USER_ID_MASK: u32 = genmask(15, 8);
pub const AX_RXD_RX_DATARATE_MASK: u32 = genmask(24, 16);
pub const AX_RXD_RX_GI_LTF_MASK: u32 = genmask(27, 25);
pub const AX_RXD_BW_v1_MASK: u32 = genmask(31, 29);
pub const AX_RXD_FREERUN_CNT_MASK: u32 = genmask(31, 0);
pub const AX_RXD_A1_MATCH: u32 = bit(0);
pub const AX_RXD_SW_DEC: u32 = bit(1);
pub const AX_RXD_HW_DEC: u32 = bit(2);
pub const AX_RXD_AMPDU: u32 = bit(3);
pub const AX_RXD_CRC32_ERR: u32 = bit(9);
pub const AX_RXD_ICV_ERR: u32 = bit(10);
pub const AX_RXD_TYPE_MASK: u32 = genmask(1, 0);
pub const AX_RXD_SEC_CAM_IDX_MASK: u32 = genmask(7, 0);
pub const AX_RXD_ADDR_CAM_MASK: u32 = genmask(15, 8);
pub const AX_RXD_MAC_ID_MASK: u32 = genmask(23, 16);
pub const AX_RXD_RX_PL_ID_MASK: u32 = genmask(27, 24);
pub const AX_RXD_ADDR_CAM_VLD: u32 = bit(28);
pub const AX_RXD_SEC_TYPE_MASK: u32 = genmask(20, 17);

// ---- packet types in the RX descriptor (core.h, enum rtw89_core_rx_type) ----
pub const RTW89_CORE_RX_TYPE_WIFI: u32 = 0;
pub const RTW89_CORE_RX_TYPE_PPDU_STAT: u32 = 1;
pub const RTW89_CORE_RX_TYPE_CHAN_INFO: u32 = 2;
pub const RTW89_CORE_RX_TYPE_BB_SCOPE: u32 = 3;
pub const RTW89_CORE_RX_TYPE_F2P_TXCMD: u32 = 4;
pub const RTW89_CORE_RX_TYPE_SS2FW: u32 = 5;
pub const RTW89_CORE_RX_TYPE_TX_REPORT: u32 = 6;
pub const RTW89_CORE_RX_TYPE_TX_REL_HOST: u32 = 7;
pub const RTW89_CORE_RX_TYPE_DFS_REPORT: u32 = 8;
pub const RTW89_CORE_RX_TYPE_TX_REL_CPU: u32 = 9;
pub const RTW89_CORE_RX_TYPE_C2H: u32 = 10;
pub const RTW89_CORE_RX_TYPE_CSI: u32 = 11;
pub const RTW89_CORE_RX_TYPE_CQI: u32 = 12;
pub const RTW89_CORE_RX_TYPE_H2C: u32 = 13;
pub const RTW89_CORE_RX_TYPE_FWDL: u32 = 14;

// ---- C2H header and acks (fw.h, mac.h) ----
pub const RTW89_C2H_HEADER_LEN: u32 = 8;
pub const RTW89_C2H_HDR_W0_CATEGORY: u32 = genmask(1, 0);
pub const RTW89_C2H_HDR_W0_CLASS: u32 = genmask(7, 2);
pub const RTW89_C2H_HDR_W0_FUNC: u32 = genmask(15, 8);
pub const RTW89_C2H_HDR_W1_LEN: u32 = genmask(13, 0);
pub const RTW89_C2H_DONE_ACK_W2_CAT: u32 = genmask(1, 0);
pub const RTW89_C2H_DONE_ACK_W2_CLASS: u32 = genmask(7, 2);
pub const RTW89_C2H_DONE_ACK_W2_FUNC: u32 = genmask(15, 8);
pub const RTW89_C2H_DONE_ACK_W2_H2C_RETURN: u32 = genmask(23, 16);
pub const RTW89_C2H_DONE_ACK_W2_H2C_SEQ: u32 = genmask(31, 24);
pub const RTW89_C2H_REV_ACK_W2_CAT: u32 = genmask(1, 0);
pub const RTW89_C2H_REV_ACK_W2_CLASS: u32 = genmask(7, 2);
pub const RTW89_C2H_REV_ACK_W2_FUNC: u32 = genmask(15, 8);
pub const RTW89_C2H_REV_ACK_W2_H2C_SEQ: u32 = genmask(23, 16);
pub const RTW89_MAC_C2H_CLASS_INFO: u32 = 0x0;
pub const RTW89_MAC_C2H_CLASS_OFLD: u32 = 0x1;

// ---- H2C / C2H register messages (fw.h, reg.h) ----
pub const RTW89_H2CREG_MAX: u32 = 4;
pub const RTW89_C2HREG_MAX: u32 = 4;
pub const RTW89_C2HREG_HDR_LEN: u32 = 2;
pub const RTW89_H2CREG_HDR_LEN: u32 = 2;
pub const RTW89_C2H_TIMEOUT: u32 = 1000000;
pub const RTW89_H2CREG_HDR_FUNC_MASK: u32 = genmask(6, 0);
pub const RTW89_H2CREG_HDR_LEN_MASK: u32 = genmask(11, 8);
pub const RTW89_H2CREG_GET_FEATURE_PART_NUM: u32 = genmask(23, 16);
pub const RTW89_C2HREG_HDR_FUNC_MASK: u32 = genmask(6, 0);
pub const RTW89_C2HREG_HDR_LEN_MASK: u32 = genmask(11, 8);
pub const RTW89_C2HREG_PHYCAP_W0_RX_NSS: u32 = genmask(23, 16);
pub const RTW89_C2HREG_PHYCAP_W1_TX_NSS: u32 = genmask(7, 0);
pub const RTW89_C2HREG_PHYCAP_W1_PROT: u32 = genmask(15, 8);
pub const RTW89_C2HREG_PHYCAP_W1_PROT_11BE: u32 = 4;
pub const RTW89_C2HREG_PHYCAP_W3_ANT_TX_NUM: u32 = genmask(15, 8);
pub const RTW89_C2HREG_PHYCAP_W3_ANT_RX_NUM: u32 = genmask(23, 16);
pub const R_AX_UDM1: u32 = 0x01F4;
pub const B_AX_UDM1_HALMAC_C2H_ENQ_CNT_MASK: u32 = genmask(15, 12);
pub const B_AX_UDM1_HALMAC_H2C_DEQ_CNT_MASK: u32 = genmask(11, 8);
pub const R_AX_H2CREG_DATA0_V1: u32 = 0x7140;
pub const R_AX_H2CREG_DATA1_V1: u32 = 0x7144;
pub const R_AX_H2CREG_DATA2_V1: u32 = 0x7148;
pub const R_AX_H2CREG_DATA3_V1: u32 = 0x714C;
pub const R_AX_C2HREG_DATA0_V1: u32 = 0x7150;
pub const R_AX_C2HREG_DATA1_V1: u32 = 0x7154;
pub const R_AX_C2HREG_DATA2_V1: u32 = 0x7158;
pub const R_AX_C2HREG_DATA3_V1: u32 = 0x715C;
pub const R_AX_H2CREG_CTRL_V1: u32 = 0x7160;
pub const R_AX_C2HREG_CTRL_V1: u32 = 0x7164;
pub const B_AX_H2CREG_TRIGGER: u32 = bit(0);
pub const B_AX_C2HREG_TRIGGER: u32 = bit(0);

// ---- H2C classes and functions of the interface commands (fw.h) ----
pub const H2C_CAT_MAC: u32 = 0x1;
pub const H2C_CL_MAC_FR_EXCHG: u32 = 0x5;
pub const H2C_FUNC_MAC_CCTLINFO_UD: u32 = 0x2;
pub const H2C_FUNC_MAC_CCTLINFO_UD_V1: u32 = 0xa;
pub const H2C_CL_MAC_ADDR_CAM_UPDATE: u32 = 0x6;
pub const H2C_FUNC_MAC_ADDR_CAM_UPD: u32 = 0x0;
pub const H2C_CL_MAC_MEDIA_RPT: u32 = 0x8;
pub const H2C_FUNC_MAC_JOININFO: u32 = 0x0;
pub const H2C_FUNC_MAC_FWROLE_MAINTAIN: u32 = 0x4;
pub const H2C_CL_MAC_FW_OFLD: u32 = 0x9;
pub const H2C_FUNC_MAC_MACID_PAUSE: u32 = 0x8;

// ---- role maintain and join info words (fw.h) ----
pub const RTW89_H2C_ROLE_MAINTAIN_W0_MACID: u32 = genmask(7, 0);
pub const RTW89_H2C_ROLE_MAINTAIN_W0_SELF_ROLE: u32 = genmask(9, 8);
pub const RTW89_H2C_ROLE_MAINTAIN_W0_UPD_MODE: u32 = genmask(12, 10);
pub const RTW89_H2C_ROLE_MAINTAIN_W0_WIFI_ROLE: u32 = genmask(16, 13);
pub const RTW89_H2C_ROLE_MAINTAIN_W0_BAND: u32 = genmask(18, 17);
pub const RTW89_H2C_ROLE_MAINTAIN_W0_PORT: u32 = genmask(21, 19);
pub const RTW89_H2C_JOININFO_W0_MACID: u32 = genmask(7, 0);
pub const RTW89_H2C_JOININFO_W0_OP: u32 = bit(8);
pub const RTW89_H2C_JOININFO_W0_BAND: u32 = bit(9);
pub const RTW89_H2C_JOININFO_W0_WMM: u32 = genmask(11, 10);
pub const RTW89_H2C_JOININFO_W0_TGR: u32 = bit(12);
pub const RTW89_H2C_JOININFO_W0_ISHESTA: u32 = bit(13);
pub const RTW89_H2C_JOININFO_W0_DLBW: u32 = genmask(15, 14);
pub const RTW89_H2C_JOININFO_W0_TF_MAC_PAD: u32 = genmask(17, 16);
pub const RTW89_H2C_JOININFO_W0_DL_T_PE: u32 = genmask(20, 18);
pub const RTW89_H2C_JOININFO_W0_PORT_ID: u32 = genmask(23, 21);
pub const RTW89_H2C_JOININFO_W0_NET_TYPE: u32 = genmask(25, 24);
pub const RTW89_H2C_JOININFO_W0_WIFI_ROLE: u32 = genmask(29, 26);
pub const RTW89_H2C_JOININFO_W0_SELF_ROLE: u32 = genmask(31, 30);

// ---- address CAM command words (cam.h), CAM entry sizes (mac.h) ----
pub const ADDR_CAM_W1_IDX: u32 = genmask(7, 0);
pub const ADDR_CAM_W1_OFFSET: u32 = genmask(15, 8);
pub const ADDR_CAM_W1_LEN: u32 = genmask(23, 16);
pub const ADDR_CAM_W2_VALID: u32 = bit(0);
pub const ADDR_CAM_W2_NET_TYPE: u32 = genmask(2, 1);
pub const ADDR_CAM_W2_BCN_HIT_COND: u32 = genmask(4, 3);
pub const ADDR_CAM_W2_HIT_RULE: u32 = genmask(6, 5);
pub const ADDR_CAM_W2_BB_SEL: u32 = bit(7);
pub const ADDR_CAM_W2_ADDR_MASK: u32 = genmask(13, 8);
pub const ADDR_CAM_W2_MASK_SEL: u32 = genmask(15, 14);
pub const ADDR_CAM_W2_SMA_HASH: u32 = genmask(23, 16);
pub const ADDR_CAM_W2_TMA_HASH: u32 = genmask(31, 24);
pub const ADDR_CAM_W3_BSSID_CAM_IDX: u32 = genmask(5, 0);
pub const ADDR_CAM_W4_SMA0: u32 = genmask(7, 0);
pub const ADDR_CAM_W4_SMA1: u32 = genmask(15, 8);
pub const ADDR_CAM_W4_SMA2: u32 = genmask(23, 16);
pub const ADDR_CAM_W4_SMA3: u32 = genmask(31, 24);
pub const ADDR_CAM_W5_SMA4: u32 = genmask(7, 0);
pub const ADDR_CAM_W5_SMA5: u32 = genmask(15, 8);
pub const ADDR_CAM_W5_TMA0: u32 = genmask(23, 16);
pub const ADDR_CAM_W5_TMA1: u32 = genmask(31, 24);
pub const ADDR_CAM_W6_TMA2: u32 = genmask(7, 0);
pub const ADDR_CAM_W6_TMA3: u32 = genmask(15, 8);
pub const ADDR_CAM_W6_TMA4: u32 = genmask(23, 16);
pub const ADDR_CAM_W6_TMA5: u32 = genmask(31, 24);
pub const ADDR_CAM_W8_MACID: u32 = genmask(7, 0);
pub const ADDR_CAM_W8_PORT_INT: u32 = genmask(10, 8);
pub const ADDR_CAM_W8_TSF_SYNC: u32 = genmask(13, 11);
pub const ADDR_CAM_W8_TF_TRS: u32 = bit(14);
pub const ADDR_CAM_W8_LSIG_TXOP: u32 = bit(15);
pub const ADDR_CAM_W8_TGT_IND: u32 = genmask(26, 24);
pub const ADDR_CAM_W8_FRM_TGT_IND: u32 = genmask(29, 27);
pub const ADDR_CAM_W9_AID12: u32 = genmask(11, 0);
pub const ADDR_CAM_W9_SEC_ENT_MODE: u32 = genmask(17, 16);
pub const ADDR_CAM_W10_SEC_ENT_VALID: u32 = genmask(7, 0);
pub const ADDR_CAM_W12_BSSID_IDX: u32 = genmask(7, 0);
pub const ADDR_CAM_W12_BSSID_OFFSET: u32 = genmask(15, 8);
pub const ADDR_CAM_W12_BSSID_LEN: u32 = genmask(23, 16);
pub const ADDR_CAM_W13_BSSID_VALID: u32 = bit(0);
pub const ADDR_CAM_W13_BSSID_BB_SEL: u32 = bit(1);
pub const ADDR_CAM_W13_BSSID_MASK: u32 = genmask(7, 2);
pub const ADDR_CAM_W13_BSSID_BSS_COLOR: u32 = genmask(13, 8);
pub const ADDR_CAM_W13_BSSID_BSSID0: u32 = genmask(23, 16);
pub const ADDR_CAM_W13_BSSID_BSSID1: u32 = genmask(31, 24);
pub const ADDR_CAM_W14_BSSID_BSSID2: u32 = genmask(7, 0);
pub const ADDR_CAM_W14_BSSID_BSSID3: u32 = genmask(15, 8);
pub const ADDR_CAM_W14_BSSID_BSSID4: u32 = genmask(23, 16);
pub const ADDR_CAM_W14_BSSID_BSSID5: u32 = genmask(31, 24);
pub const RTW89_BSSID_MATCH_ALL: u32 = genmask(5, 0);
pub const ADDR_CAM_ENT_SHORT_SIZE: u32 = 0x20;
pub const BSSID_CAM_ENT_SIZE: u32 = 0x08;

// ---- roles (core.h; the members Linux numbers explicitly) ----
pub const RTW89_NET_TYPE_NO_LINK: u32 = 0;
pub const RTW89_NET_TYPE_AD_HOC: u32 = 1;
pub const RTW89_NET_TYPE_INFRA: u32 = 2;
pub const RTW89_NET_TYPE_AP_MODE: u32 = 3;
pub const RTW89_ADDR_CAM_SEC_NORMAL: u32 = 2;
pub const RTW89_R32_EA: u32 = 0xEAEAEAEA;
pub const RTW89_R32_DEAD: u32 = 0xDEADBEEF;

// ---- DMAC / CMAC control tables through the indirect window (mac.h, reg.h) ----
pub const R_AX_FILTER_MODEL_ADDR: u32 = 0x0C04;
pub const R_AX_INDIR_ACCESS_ENTRY: u32 = 0x40000;
pub const CMAC_TBL_BASE_ADDR: u32 = 0x18840000;
pub const DMAC_TBL_BASE_ADDR: u32 = 0x18800000;
pub const CCTL_INFO_SIZE: u32 = 32;
pub const R_AX_CMAC_FUNC_EN: u32 = 0xC000;
pub const B_AX_CMAC_EN: u32 = bit(30);

// ---- port registers (reg.h; port n is 0x40 * n above port 0) ----
pub const R_AX_PORT_CFG_P0: u32 = 0xC400;
pub const B_AX_BRK_SETUP: u32 = bit(16);
pub const B_AX_TBTT_PROHIB_EN: u32 = bit(13);
pub const B_AX_BCNTX_EN: u32 = bit(12);
pub const B_AX_NET_TYPE_MASK: u32 = genmask(11, 10);
pub const B_AX_TSFTR_RST: u32 = bit(5);
pub const B_AX_RX_BSSID_FIT_EN: u32 = bit(4);
pub const B_AX_TSF_UDT_EN: u32 = bit(3);
pub const B_AX_PORT_FUNC_EN: u32 = bit(2);
pub const B_AX_TXBCN_RPT_EN: u32 = bit(1);
pub const B_AX_RXBCN_RPT_EN: u32 = bit(0);
pub const R_AX_TBTT_PROHIB_P0: u32 = 0xC404;
pub const B_AX_TBTT_HOLD_MASK: u32 = genmask(27, 16);
pub const B_AX_TBTT_SETUP_MASK: u32 = genmask(7, 0);
pub const R_AX_BCN_AREA_P0: u32 = 0xC408;
pub const B_AX_BCN_MSK_AREA_MASK: u32 = genmask(27, 16);
pub const R_AX_BCNERLYINT_CFG_P0: u32 = 0xC40C;
pub const B_AX_BCNERLY_MASK: u32 = genmask(11, 0);
pub const R_AX_TBTTERLYINT_CFG_P0: u32 = 0xC40E;
pub const B_AX_TBTTERLY_MASK: u32 = genmask(11, 0);
pub const R_AX_TBTT_AGG_P0: u32 = 0xC412;
pub const B_AX_TBTT_AGG_NUM_MASK: u32 = genmask(15, 8);
pub const R_AX_BCN_SPACE_CFG_P0: u32 = 0xC414;
pub const B_AX_BCN_SPACE_MASK: u32 = genmask(15, 0);
pub const R_AX_DTIM_CTRL_P0: u32 = 0xC426;
pub const B_AX_DTIM_NUM_MASK: u32 = genmask(15, 8);
pub const R_AX_BCN_CNT_TMR_P0: u32 = 0xC434;
pub const R_AX_MBSSID_CTRL: u32 = 0xC568;
pub const B_AX_P0MB_ALL_MASK: u32 = genmask(23, 1);
pub const R_AX_P0MB_HGQ_WINDOW_CFG_0: u32 = 0xC590;
pub const R_AX_PORT_HGQ_WINDOW_CFG: u32 = 0xC5A0;
pub const R_AX_MBSSID_DROP_0: u32 = 0xC63C;
pub const B_AX_PORT_DROP_4_0_MASK: u32 = genmask(20, 16);
pub const R_AX_PTCL_BSS_COLOR_0: u32 = 0xC6A0;
pub const B_AX_BSS_COLOB_AX_PORT_0_MASK: u32 = genmask(5, 0);
pub const R_AX_MD_TSFT_STMP_CTL: u32 = 0xCA08;
pub const B_AX_UPD_HGQMD: u32 = bit(1);
pub const B_AX_UPD_TIMIE: u32 = bit(0);
pub const R_AX_BCN_PSR_RPT_P0: u32 = 0xCE84;
pub const B_AX_BCAID_P0_MASK: u32 = genmask(10, 0);
