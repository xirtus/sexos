// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Registers of the RF calibrations at init (`rfk`: RCK, DACK, RX DCK) and
//! of the TX/RX path setup (`dm::cfg_txrx_path`). Every name here is the
//! exact Linux rtw89 name (reg.h, core.h), so `scripts/check_rtw_dm_regs.py`
//! can compare each value with the pinned headers. `R_*` are BB registers,
//! relative to the BB window (`phy::CR_BASE`); `RR_*` are RF registers of
//! one path.

const fn bit(n: u32) -> u32 { 1 << n }
const fn genmask(h: u32, l: u32) -> u32 { (u32::MAX >> (31 - h)) & (u32::MAX << l) }

// ---- RF registers of the calibrations ----
pub const RR_MOD: u32 = 0x00;
pub const RR_MOD_MASK: u32 = genmask(19, 16);
pub const RR_MOD_V_RX: u32 = 0x3;
pub const RR_MOD_DCK: u32 = genmask(14, 10);
pub const RR_MOD_LO_SEL: u32 = bit(1);
pub const RR_RSV1: u32 = 0x05;
pub const RR_RSV1_RST: u32 = bit(0);
pub const RR_RCKC: u32 = 0x1b;
pub const RR_RCKC_CA: u32 = genmask(14, 10);
pub const RR_RCKS: u32 = 0x1c;
pub const RR_MODOPT: u32 = 0x01;
pub const RR_DCK: u32 = 0x92;
pub const RR_DCK_FINE: u32 = bit(1);
pub const RR_DCK_LV: u32 = bit(0);
pub const RR_DCK_DONE: u32 = genmask(7, 5);
pub const RR_DCK_TIA: u32 = genmask(15, 9);
pub const RR_DCK1: u32 = 0x93;
pub const RR_DCK1_CLR: u32 = genmask(3, 0);
pub const RR_DCK1_DONE: u32 = bit(5);
pub const RR_DCK1_TIA: u32 = genmask(15, 9);
pub const RR_DCKC: u32 = 0x95;
pub const RR_DCKC_CHK: u32 = bit(3);
pub const RR_RXBB2: u32 = 0x8f;
pub const RR_RXBB2_IDAC: u32 = genmask(11, 9);
pub const RR_LUTPLL: u32 = 0xec;
pub const RR_CAL_RW: u32 = bit(19);
pub const RR_RFC: u32 = 0xf0;
pub const RR_WCAL: u32 = bit(16);
pub const RR_LUTWA: u32 = 0x33;
pub const RR_LUTWD0: u32 = 0x3f;
pub const RR_LUTWD0_MB: u32 = genmask(11, 6);
pub const RR_LUTWD0_LB: u32 = genmask(5, 0);
pub const MASKBYTE0: u32 = 0xff;
pub const MASKDWORD: u32 = 0xffffffff;
pub const RFREG_MASK: u32 = 0xfffff;

// ---- DRCK (_drck) ----
pub const R_DRCK: u32 = 0xC0C4;
pub const B_DRCK_EN: u32 = bit(6);
pub const B_DRCK_IDLE: u32 = bit(9);
pub const B_DRCK_VAL: u32 = genmask(4, 0);
pub const R_DRCK_RES: u32 = 0xC0C8;
pub const B_DRCK_RES: u32 = genmask(19, 15);

// ---- ADC DC calibration (_addck, _addck_backup, _addck_reload) ----
pub const R_ADDCK0: u32 = 0xC0F4;
pub const B_ADDCK0_RST: u32 = bit(2);
pub const B_ADDCK0_EN: u32 = bit(4);
pub const B_ADDCK0: u32 = genmask(9, 8);
pub const R_ADDCK1: u32 = 0xC1F4;
pub const B_ADDCK1_RST: u32 = bit(2);
pub const B_ADDCK1_EN: u32 = bit(4);
pub const B_ADDCK1: u32 = genmask(9, 8);
pub const R_ADDCKR0: u32 = 0xC0FC;
pub const B_ADDCKR0_A0: u32 = genmask(19, 10);
pub const B_ADDCKR0_A1: u32 = genmask(9, 0);
pub const R_ADDCKR1: u32 = 0xC1fC;
pub const B_ADDCKR1_A0: u32 = genmask(19, 10);
pub const B_ADDCKR1_A1: u32 = genmask(9, 0);
pub const R_ADDCK0_RL: u32 = 0xC0F8;
pub const B_ADDCK0_RL1: u32 = genmask(27, 18);
pub const B_ADDCK0_RL0: u32 = genmask(17, 8);
pub const B_ADDCK0_RLS: u32 = genmask(29, 28);
pub const R_ADDCK1_RL: u32 = 0xC1F8;
pub const B_ADDCK1_RL1: u32 = genmask(27, 18);
pub const B_ADDCK1_RL0: u32 = genmask(17, 8);
pub const B_ADDCK1_RLS: u32 = genmask(29, 28);

// ---- DAC calibration (_dack_s0, _dack_s1, backup) ----
pub const R_P0_RXCK: u32 = 0x12A0;
pub const B_P0_TXCK_ON: u32 = bit(15);
pub const B_P0_TXCK_VAL: u32 = genmask(14, 12);
pub const R_DCOF1: u32 = 0xC004;
pub const B_DCOF1_S: u32 = bit(0);
pub const R_DACK1_K: u32 = 0xc104;
pub const B_DACK1_EN: u32 = bit(0);
pub const R_DACK_S0P0: u32 = 0xC040;
pub const B_DACK_S0P0_OK: u32 = bit(31);
pub const R_DACK_S0P1: u32 = 0xC064;
pub const B_DACK_S0P1_OK: u32 = bit(31);
pub const R_DACK_S0P2: u32 = 0xC05C;
pub const B_DACK_S0P2_OK: u32 = bit(2);
pub const B_DACK_S0M0: u32 = genmask(31, 24);
pub const R_DACK_S0P3: u32 = 0xC080;
pub const B_DACK_S0P3_OK: u32 = bit(2);
pub const B_DACK_S0M1: u32 = genmask(31, 24);
pub const R_DACK_S1P0: u32 = 0xC140;
pub const B_DACK_S1P0_OK: u32 = bit(31);
pub const R_DACK_S1P1: u32 = 0xC164;
pub const B_DACK_S1P1_OK: u32 = bit(31);
pub const R_DACK_S1P2: u32 = 0xC15C;
pub const B_DACK_S1P2_OK: u32 = bit(2);
pub const R_DACK_S1P3: u32 = 0xC180;
pub const B_DACK_S1P3_OK: u32 = bit(2);
pub const R_P0_NRBW: u32 = 0x12B8;
pub const B_P0_NRBW_DBG: u32 = bit(30);
pub const R_DCOF0: u32 = 0xC000;
pub const B_DCOF0_V: u32 = genmask(4, 1);
pub const R_DCOF8: u32 = 0xC020;
pub const B_DCOF8_V: u32 = genmask(4, 1);
pub const R_DACK_BIAS00: u32 = 0xc048;
pub const B_DACK_BIAS00: u32 = genmask(11, 2);
pub const R_DACK_BIAS01: u32 = 0xC06C;
pub const B_DACK_BIAS01: u32 = genmask(11, 2);
pub const R_DACK_DADCK00: u32 = 0xC060;
pub const B_DACK_DADCK00: u32 = genmask(31, 24);
pub const R_DACK_DADCK01: u32 = 0xC084;
pub const B_DACK_DADCK01: u32 = genmask(31, 24);
pub const R_P1_DBGMOD: u32 = 0x32B8;
pub const B_P1_DBGMOD_ON: u32 = bit(30);
pub const R_DACK10: u32 = 0xC100;
pub const B_DACK10: u32 = genmask(4, 1);
pub const R_DACK10S: u32 = 0xC15C;
pub const B_DACK10S: u32 = genmask(31, 24);
pub const R_DACK11: u32 = 0xC120;
pub const B_DACK11: u32 = genmask(4, 1);
pub const R_DACK11S: u32 = 0xC180;
pub const B_DACK11S: u32 = genmask(31, 24);
pub const R_DACK_BIAS10: u32 = 0xC148;
pub const B_DACK_BIAS10: u32 = genmask(11, 2);
pub const R_DACK_BIAS11: u32 = 0xC16C;
pub const B_DACK_BIAS11: u32 = genmask(11, 2);
pub const R_DACK_DADCK10: u32 = 0xC160;
pub const B_DACK_DADCK10: u32 = genmask(31, 24);
pub const R_DACK_DADCK11: u32 = 0xC184;
pub const B_DACK_DADCK11: u32 = genmask(31, 24);

// ---- rtw8852c_bb_cfg_txrx_path, rtw8852c_bb_cfg_rx_path ----
pub const R_CHBW_MOD: u32 = 0x4978;
pub const B_ANT_RX_SEG0: u32 = genmask(3, 0);
pub const B_BT_SHARE: u32 = bit(14);
pub const R_FC0_BW: u32 = 0x4974;
pub const B_ANT_RX_1RCCA_SEG0: u32 = genmask(17, 14);
pub const B_ANT_RX_1RCCA_SEG1: u32 = genmask(21, 18);
pub const B_ANT_RX_BT_SEG0: u32 = genmask(25, 22);
pub const R_RXHT_MCS_LIMIT: u32 = 0x0D18;
pub const B_RXHT_MCS_LIMIT: u32 = genmask(9, 8);
pub const R_RXVHT_MCS_LIMIT: u32 = 0x0D18;
pub const B_RXVHT_MCS_LIMIT: u32 = genmask(22, 21);
pub const R_RXHE: u32 = 0x0D80;
pub const B_RXHE_MAX_NSS: u32 = genmask(16, 14);
pub const B_RXHETB_MAX_NSS: u32 = genmask(25, 23);
pub const B_RXHE_USER_MAX: u32 = genmask(13, 6);
pub const R_P0_TXPW_RSTB: u32 = 0x58DC;
pub const B_P0_TXPW_RSTB_MANON: u32 = bit(30);
pub const B_P0_TXPW_RSTB_TSSI: u32 = bit(31);
pub const R_P1_TXPW_RSTB: u32 = 0x78DC;
pub const B_P1_TXPW_RSTB_MANON: u32 = bit(30);
pub const B_P1_TXPW_RSTB_TSSI: u32 = bit(31);

// ---- rtw8852c_ctrl_btg_bt_rx ----
pub const R_PATH0_BT_SHARE_V1: u32 = 0x4738;
pub const B_PATH0_BT_SHARE_V1: u32 = bit(19);
pub const R_PATH0_BTG_PATH_V1: u32 = 0x4738;
pub const B_PATH0_BTG_PATH_V1: u32 = bit(22);
pub const R_PATH1_G_LNA6_OP1DB_V1: u32 = 0x476C;
pub const B_PATH1_G_LNA6_OP1DB_V1: u32 = genmask(31, 24);
pub const R_PATH1_G_TIA0_LNA6_OP1DB_V1: u32 = 0x4778;
pub const B_PATH1_G_TIA0_LNA6_OP1DB_V1: u32 = genmask(7, 0);
pub const R_PATH1_BT_SHARE_V1: u32 = 0x4AA4;
pub const B_PATH1_BT_SHARE_V1: u32 = bit(19);
pub const R_PATH1_BTG_PATH_V1: u32 = 0x4AA4;
pub const B_PATH1_BTG_PATH_V1: u32 = bit(22);
pub const R_PMAC_GNT: u32 = 0x0980;
pub const B_PMAC_GNT_P1: u32 = genmask(20, 17);
pub const B_PMAC_GNT_P2: u32 = genmask(29, 26);
pub const R_BT_DYN_DC_EST_EN: u32 = 0x441C;
pub const B_BT_DYN_DC_EST_EN_MSK: u32 = bit(31);
pub const R_GNT_BT_WGT_EN: u32 = 0x0C6C;
pub const B_GNT_BT_WGT_EN: u32 = bit(21);
pub const R_P0_TSSI_TRK: u32 = 0x5818;
pub const B_P0_TSSI_TRK_EN: u32 = bit(30);
