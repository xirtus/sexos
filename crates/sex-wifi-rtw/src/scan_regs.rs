// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Constants of the firmware-offloaded scan (`scan`), the PPDU status
//! decode (`ppdu`) and the chip state a scan changes. Every name is the
//! exact Linux rtw89 name (fw.h, core.h, txrx.h, phy.h, reg.h, mac.h, pci.h
//! at 007722b8211f), so `scripts/check_rtw_dm_regs.py` compares each value
//! with the pinned headers. Values Linux numbers implicitly in an enum, or
//! keeps in a .c file, are in `scan` / `ppdu` with a note instead. `R_*`
//! without `_AX_` are BB registers relative to the BB window
//! (`phy::CR_BASE`).

const fn bit(n: u32) -> u32 { 1 << n }
const fn genmask(h: u32, l: u32) -> u32 { (u32::MAX >> (31 - h)) & (u32::MAX << l) }

// ---- fw.h: scan timing and limits ----
pub const RTW89_H2C_MAX_SIZE: u32 = 2048;
pub const RTW89_CHANNEL_TIME: u32 = 45;
pub const RTW89_CHANNEL_TIME_6G: u32 = 20;
pub const RTW89_CHANNEL_TIME_EXTRA_OP: u32 = 30;
pub const RTW89_DFS_CHAN_TIME: u32 = 105;
pub const RTW89_OFF_CHAN_TIME: u32 = 100;
pub const RTW89_P2P_CHAN_TIME: u32 = 105;
pub const RTW89_DWELL_TIME: u32 = 20;
pub const RTW89_DWELL_TIME_6G: u32 = 10;
pub const RTW89_SCAN_WIDTH: u32 = 0;
pub const RTW89_SCANOFLD_MAX_SSID: u32 = 8;
pub const RTW89_SCANOFLD_MAX_IE_LEN: u32 = 512;
pub const RTW89_SCANOFLD_PKT_NONE: u32 = 0xFF;
pub const RTW89_SCANOFLD_DEBUG_MASK: u32 = 0x1F;
pub const RTW89_CHAN_INVALID: u32 = 0xFF;
pub const RTW89_MAC_CHINFO_SIZE: u32 = 28;
pub const RTW89_SCAN_LIST_GUARD: u32 = 4;

// ---- fw.h: host command classes / functions (explicit enum values) ----
pub const H2C_FUNC_PACKET_OFLD: u32 = 0x1;
pub const H2C_FUNC_ADD_SCANOFLD_CH: u32 = 0x16;
pub const H2C_FUNC_SCANOFLD: u32 = 0x17;

// ---- fw.h: struct rtw89_h2c_chinfo_elem ----
pub const RTW89_H2C_CHINFO_W0_PERIOD: u32 = genmask(7, 0);
pub const RTW89_H2C_CHINFO_W0_DWELL: u32 = genmask(15, 8);
pub const RTW89_H2C_CHINFO_W0_CENTER_CH: u32 = genmask(23, 16);
pub const RTW89_H2C_CHINFO_W0_PRI_CH: u32 = genmask(31, 24);
pub const RTW89_H2C_CHINFO_W1_BW: u32 = genmask(2, 0);
pub const RTW89_H2C_CHINFO_W1_ACTION: u32 = genmask(7, 3);
pub const RTW89_H2C_CHINFO_W1_NUM_PKT: u32 = genmask(11, 8);
pub const RTW89_H2C_CHINFO_W1_TX: u32 = bit(12);
pub const RTW89_H2C_CHINFO_W1_PAUSE_DATA: u32 = bit(13);
pub const RTW89_H2C_CHINFO_W1_BAND: u32 = genmask(15, 14);
pub const RTW89_H2C_CHINFO_W1_PKT_ID: u32 = genmask(23, 16);
pub const RTW89_H2C_CHINFO_W1_DFS: u32 = bit(24);
pub const RTW89_H2C_CHINFO_W1_TX_NULL: u32 = bit(25);
pub const RTW89_H2C_CHINFO_W1_RANDOM: u32 = bit(26);
pub const RTW89_H2C_CHINFO_W1_CFG_TX: u32 = bit(27);
pub const RTW89_H2C_CHINFO_W1_MACID_TX: u32 = bit(29);
pub const RTW89_H2C_CHINFO_W2_PKT0: u32 = genmask(7, 0);
pub const RTW89_H2C_CHINFO_W2_PKT1: u32 = genmask(15, 8);
pub const RTW89_H2C_CHINFO_W2_PKT2: u32 = genmask(23, 16);
pub const RTW89_H2C_CHINFO_W2_PKT3: u32 = genmask(31, 24);
pub const RTW89_H2C_CHINFO_W3_PKT4: u32 = genmask(7, 0);
pub const RTW89_H2C_CHINFO_W3_PKT5: u32 = genmask(15, 8);
pub const RTW89_H2C_CHINFO_W3_PKT6: u32 = genmask(23, 16);
pub const RTW89_H2C_CHINFO_W3_PKT7: u32 = genmask(31, 24);
pub const RTW89_H2C_CHINFO_W4_POWER_IDX: u32 = genmask(15, 0);

// ---- fw.h: struct rtw89_h2c_scanofld ----
pub const RTW89_H2C_SCANOFLD_W0_MACID: u32 = genmask(7, 0);
pub const RTW89_H2C_SCANOFLD_W0_NORM_CY: u32 = genmask(15, 8);
pub const RTW89_H2C_SCANOFLD_W0_PORT_ID: u32 = genmask(18, 16);
pub const RTW89_H2C_SCANOFLD_W0_BAND: u32 = bit(19);
pub const RTW89_H2C_SCANOFLD_W0_OPERATION: u32 = genmask(21, 20);
pub const RTW89_H2C_SCANOFLD_W0_TARGET_CH_BAND: u32 = genmask(23, 22);
pub const RTW89_H2C_SCANOFLD_W1_NOTIFY_END: u32 = bit(0);
pub const RTW89_H2C_SCANOFLD_W1_TARGET_CH_MODE: u32 = bit(1);
pub const RTW89_H2C_SCANOFLD_W1_START_MODE: u32 = bit(2);
pub const RTW89_H2C_SCANOFLD_W1_SCAN_TYPE: u32 = genmask(4, 3);
pub const RTW89_H2C_SCANOFLD_W1_TARGET_CH_BW: u32 = genmask(7, 5);
pub const RTW89_H2C_SCANOFLD_W1_TARGET_PRI_CH: u32 = genmask(15, 8);
pub const RTW89_H2C_SCANOFLD_W1_TARGET_CENTRAL_CH: u32 = genmask(23, 16);
pub const RTW89_H2C_SCANOFLD_W1_PROBE_REQ_PKT_ID: u32 = genmask(31, 24);
pub const RTW89_H2C_SCANOFLD_W2_NORM_PD: u32 = genmask(15, 0);
pub const RTW89_H2C_SCANOFLD_W2_SLOW_PD: u32 = genmask(23, 16);
pub const RTW89_H2C_SCANOFLD_W3_TSF_HIGH: u32 = genmask(31, 0);
pub const RTW89_H2C_SCANOFLD_W4_TSF_LOW: u32 = genmask(31, 0);
pub const RTW89_H2C_SCANOFLD_W6_SECOND_MACID: u32 = genmask(31, 24);

// ---- fw.h / mac.h: the scan and packet offload events ----
pub const RTW89_MAC_C2H_CLASS_OFLD: u32 = 0x1;
pub const RTW89_MAC_C2H_FUNC_SCANOFLD_RSP: u32 = 0x9;
pub const RTW89_C2H_SCAN_DONE_ACK_RETURN: u32 = genmask(5, 0);
pub const RTW89_C2H_SCANOFLD_W2_PRI_CH: u32 = genmask(7, 0);
pub const RTW89_C2H_SCANOFLD_W2_RSN: u32 = genmask(19, 16);
pub const RTW89_C2H_SCANOFLD_W2_STATUS: u32 = genmask(23, 20);
pub const RTW89_C2H_SCANOFLD_W2_PERIOD: u32 = genmask(31, 24);
pub const RTW89_C2H_SCANOFLD_W5_TX_FAIL: u32 = genmask(3, 0);
pub const RTW89_C2H_SCANOFLD_W5_AIR_DENSITY: u32 = genmask(7, 4);
pub const RTW89_C2H_SCANOFLD_W5_BAND: u32 = genmask(25, 24);
pub const RTW89_C2H_SCANOFLD_W5_MAC_IDX: u32 = bit(26);
pub const RTW89_C2H_PKT_OFLD_RSP_W2_PTK_ID: u32 = genmask(7, 0);
pub const RTW89_C2H_PKT_OFLD_RSP_W2_PTK_OP: u32 = genmask(10, 8);
pub const RTW89_C2H_PKT_OFLD_RSP_W2_PTK_LEN: u32 = genmask(31, 16);

// ---- core.h ----
pub const RTW89_MAX_PKT_OFLD_NUM: u32 = 255;
pub const RTW89_PPDU_MAC_INFO_USR_SIZE: u32 = 4;
pub const RTW89_PPDU_MAC_INFO_SIZE: u32 = 8;
pub const RTW89_PPDU_MAC_RX_CNT_SIZE: u32 = 96;
pub const PHY_STS_HDR_LEN: u32 = 8;
pub const RTW89_MAX_PPDU_CNT: u32 = 8;
pub const MAX_RSSI: u32 = 110;
pub const RSSI_FACTOR: u32 = 1;
pub const RTW89_GILTF_LGI_4XHE32: u32 = 0;
pub const RTW89_GILTF_SGI_4XHE08: u32 = 1;
pub const RTW89_GILTF_2XHE16: u32 = 2;
pub const RTW89_GILTF_2XHE08: u32 = 3;
pub const RTW89_GILTF_1XHE16: u32 = 4;
pub const RTW89_GILTF_1XHE08: u32 = 5;
pub const RTW89_RX_TYPE_MGNT: u32 = 0;
pub const RTW89_RX_TYPE_DATA: u32 = 2;

// ---- txrx.h: PPDU status (MAC info, PHY status header), data rate ----
pub const RTW89_RXINFO_USER_MAC_ID_VALID: u32 = bit(0);
pub const RTW89_RXINFO_USER_DATA: u32 = bit(1);
pub const RTW89_RXINFO_USER_BCN: u32 = bit(4);
pub const RTW89_RXINFO_W0_USR_NUM: u32 = genmask(3, 0);
pub const RTW89_RXINFO_W0_RX_CNT_VLD: u32 = bit(29);
pub const RTW89_RXINFO_W1_PLCP_LEN: u32 = genmask(23, 16);
pub const RTW89_PHY_STS_HDR_W0_IE_MAP: u32 = genmask(4, 0);
pub const RTW89_PHY_STS_HDR_W0_HDR_2_EN: u32 = bit(5);
pub const RTW89_PHY_STS_HDR_W0_VALID: u32 = bit(7);
pub const RTW89_PHY_STS_HDR_W0_LEN: u32 = genmask(15, 8);
pub const RTW89_PHY_STS_HDR_W0_RSSI_AVG: u32 = genmask(31, 24);
pub const RTW89_PHY_STS_HDR_W1_RSSI_A: u32 = genmask(7, 0);
pub const RTW89_PHY_STS_HDR_W1_RSSI_B: u32 = genmask(15, 8);
pub const DATA_RATE_MODE_CTRL_MASK: u32 = genmask(8, 7);
pub const DATA_RATE_NOT_HT_IDX_MASK: u32 = genmask(3, 0);
pub const DATA_RATE_HT_IDX_MASK: u32 = genmask(4, 0);
pub const DATA_RATE_VHT_HE_IDX_MASK: u32 = genmask(3, 0);
pub const DATA_RATE_MODE_NON_HT: u32 = 0x0;
pub const DATA_RATE_MODE_HT: u32 = 0x1;
pub const DATA_RATE_MODE_VHT: u32 = 0x2;
pub const DATA_RATE_MODE_HE: u32 = 0x3;

// ---- phy.h ----
/// BIT(RTW89_RX_TYPE_MGNT).
pub const PHYSTS_MGNT: u32 = bit(0);
/// BIT(RTW89_RX_TYPE_DATA).
pub const PHYSTS_DATA: u32 = bit(2);
/// PHYSTS_MGNT | PHYSTS_DATA.
pub const PPDU_FILTER_BITMAP: u32 = 0x5;
pub const EDCCA_MAX: u32 = 249;

// ---- reg.h: RX filter (rtw89_mac_set_rx_fltr, rtw89_ops_configure_filter) ----
pub const R_AX_RX_FLTR_OPT: u32 = 0xCE20;
pub const B_AX_RX_MPDU_MAX_LEN_MASK: u32 = genmask(21, 16);
/// `((u32)~B_AX_RX_MPDU_MAX_LEN_MASK)`.
pub const B_AX_RX_FLTR_CFG_MASK: u32 = 0xFFC0_FFFF;
pub const B_AX_A_BCN_CHK_EN: u32 = bit(7);
pub const B_AX_A_BC: u32 = bit(2);
pub const B_AX_A_A1_MATCH: u32 = bit(1);
pub const B_AX_SNIFFER_MODE: u32 = bit(0);

// ---- reg.h: EDCCA levels (rtw8852c_edcca_regs), TX AGC / TSSI offsets ----
pub const R_SEG0R_EDCCA_LVL: u32 = 0x4840;
pub const B_EDCCA_LVL_MSK0: u32 = genmask(7, 0);
pub const B_EDCCA_LVL_MSK1: u32 = genmask(15, 8);
pub const B_EDCCA_LVL_MSK3: u32 = genmask(31, 24);
pub const R_TXAGC_BB: u32 = 0x1C60;
pub const B_TXAGC_BB_OFT: u32 = genmask(31, 16);
pub const B_TXAGC_BB: u32 = genmask(31, 24);
pub const R_TXAGC_BB_S1: u32 = 0x3C60;
pub const B_TXAGC_BB_S1_OFT: u32 = genmask(31, 16);
pub const B_TXAGC_BB_S1: u32 = genmask(31, 24);
pub const R_P0_TSSI_TRK: u32 = 0x5818;
pub const B_P0_TSSI_OFT_EN: u32 = bit(28);
pub const B_P0_TSSI_OFT: u32 = genmask(7, 0);
pub const R_P1_TSSI_TRK: u32 = 0x7818;
pub const B_P1_TSSI_OFT_EN: u32 = bit(28);
pub const B_P1_TSSI_OFT: u32 = genmask(7, 0);
pub const R_SEG0R_PD: u32 = 0x481C;
pub const B_SEG0R_PD_LOWER_BOUND_MSK: u32 = genmask(10, 6);
pub const B_SEG0R_PD_SPATIAL_REUSE_EN_MSK: u32 = bit(29);

// ---- pci.h (rtw8852ce `mit_addr`) ----
pub const R_AX_INT_MIT_RX_V1: u32 = 0x1184;
