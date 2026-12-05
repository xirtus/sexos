// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Registers of the PHY "dm init" (`dm`) and of the RF register access
//! (`rf`). Every name here is the exact Linux rtw89 name (reg.h, mac.h,
//! phy.h), so `scripts/check_rtw_dm_regs.py` can compare each value with the
//! pinned headers. `R_AX_*` are MAC registers (BAR offsets); the other `R_*`
//! are BB registers, relative to the BB window (`phy::CR_BASE`); `RR_*` are
//! RF registers of one path.

const fn bit(n: u32) -> u32 { 1 << n }
const fn genmask(h: u32, l: u32) -> u32 { (u32::MAX >> (31 - h)) & (u32::MAX << l) }

// ---- RF access through SWSI (rtw89_phy_read_rf_v1 / write_rf_v1) ----
pub const R_SWSI_DATA_V1: u32 = 0x0370;
pub const B_SWSI_DATA_VAL_V1: u32 = genmask(19, 0);
pub const B_SWSI_DATA_ADDR_V1: u32 = genmask(27, 20);
pub const B_SWSI_DATA_PATH_V1: u32 = genmask(30, 28);
pub const B_SWSI_DATA_BIT_MASK_EN_V1: u32 = bit(31);
pub const R_SWSI_BIT_MASK_V1: u32 = 0x0374;
pub const B_SWSI_BIT_MASK_V1: u32 = genmask(19, 0);
pub const R_SWSI_READ_ADDR_V1: u32 = 0x0378;
pub const B_SWSI_READ_ADDR_ADDR_V1: u32 = genmask(7, 0);
pub const B_SWSI_READ_ADDR_PATH_V1: u32 = genmask(10, 8);
pub const B_SWSI_READ_ADDR_V1: u32 = genmask(10, 0);
pub const R_SWSI_V1: u32 = 0x174C;
pub const B_SWSI_W_BUSY_V1: u32 = bit(24);
pub const B_SWSI_R_BUSY_V1: u32 = bit(25);
pub const B_SWSI_R_DATA_DONE_V1: u32 = bit(26);
pub const RTW89_RF_ADDR_ADSEL_MASK: u32 = bit(16);
pub const INV_RF_DATA: u32 = 0xffffffff;

// ---- RF registers (thermal meter, thermal trim, PA bias trim) ----
pub const RR_TM: u32 = 0x42;
pub const RR_TM_TRI: u32 = bit(19);
pub const RR_TM_VAL: u32 = genmask(6, 1);
pub const RR_TM2: u32 = 0x43;
pub const RR_TM2_OFF: u32 = genmask(19, 16);
pub const RR_BIASA: u32 = 0x60;
pub const RR_BIASA_TXA: u32 = genmask(19, 16);
pub const RR_BIASA_TXG: u32 = genmask(15, 12);

// ---- rtw8852c_bb_sethw ----
pub const R_DBCC_80P80_SEL_EVM_RPT: u32 = 0x0A10;
pub const B_DBCC_80P80_SEL_EVM_RPT_EN: u32 = bit(0);
pub const R_DBCC_80P80_SEL_EVM_RPT2: u32 = 0x2A10;
pub const B_DBCC_80P80_SEL_EVM_RPT2_EN: u32 = bit(0);
pub const R_AX_PWR_MACID_LMT_TABLE0: u32 = 0xD36C;
pub const R_AX_PWR_MACID_LMT_TABLE127: u32 = 0xD568;
pub const B_P0_TRSW_A: u32 = bit(1);
pub const B_P0_TRSW_B: u32 = bit(0);
pub const B_P0_TRSW_X: u32 = bit(2);
pub const B_P0_TRSW_SO_A2: u32 = genmask(7, 5);
pub const R_RFE_E_A2: u32 = 0x0334;
pub const R_RFE_O_SEL_A2: u32 = 0x0338;
pub const R_RFE_SEL0_A2: u32 = 0x033C;
pub const R_RFE_SEL32_A2: u32 = 0x0340;
pub const B_P0_RFM_DIS_WL: u32 = bit(7);
pub const B_P0_RFM_TX_OPT: u32 = bit(6);
pub const B_P0_RFM_BT_EN: u32 = bit(5);
pub const B_P0_RFM_OUT: u32 = genmask(4, 0);
pub const R_RPL_BIAS_COMP: u32 = 0x4DF0;
pub const B_RPL_BIAS_COMP_MASK: u32 = genmask(7, 0);
pub const R_RPL_BIAS_COMP1: u32 = 0x6DF0;
pub const B_RPL_BIAS_COMP1_MASK: u32 = genmask(7, 0);

// ---- rtw8852c_init_txpwr_unit, rtw8852c_set_txpwr_ref ----
pub const R_AX_PWR_RATE_CTRL: u32 = 0xD200;
pub const CMAC1_START_ADDR_AX: u32 = 0xE000;
pub const CMAC1_END_ADDR_AX: u32 = 0xFFFF;
pub const R_AX_PWR_COEXT_CTRL: u32 = 0xD220;
pub const R_AX_PWR_UL_CTRL0: u32 = 0xD240;
pub const R_AX_PWR_UL_CTRL2: u32 = 0xD248;
pub const B_AX_PWR_UL_CFO_MASK: u32 = genmask(2, 0);
pub const R_AX_PWR_UL_TB_1T: u32 = 0xD28C;
pub const B_AX_PWR_UL_TB_1T_V1_MASK: u32 = genmask(7, 0);
pub const R_AX_PWR_UL_TB_2T: u32 = 0xD290;
pub const B_AX_PWR_UL_TB_2T_V1_MASK: u32 = genmask(7, 0);
pub const R_AX_TSSI_CTRL_HEAD: u32 = 0xD908;
pub const R_AX_TSSI_CTRL_TAIL: u32 = 0xD95C;
pub const R_AX_BANDEDGE_CFG: u32 = 0xD94C;
pub const B_AX_BANDEDGE_CFG_IDX_MASK: u32 = genmask(31, 30);

// ---- rtw89_phy_env_monitor_init (rtw89_ccx_regs_ax) ----
pub const R_CCX: u32 = 0x0C00;
pub const B_CCX_EDCCA_OPT_MSK: u32 = genmask(6, 4);
pub const B_MEASUREMENT_TRIG_MSK: u32 = bit(2);
pub const B_CCX_TRIG_OPT_MSK: u32 = bit(1);
pub const B_CCX_EN_MSK: u32 = bit(0);
pub const R_IFS_COUNTER: u32 = 0x0C28;
pub const B_IFS_COLLECT_EN: u32 = bit(12);
pub const R_IFS_T1: u32 = 0x0C2C;
pub const B_IFS_T1_TH_HIGH_MSK: u32 = genmask(31, 16);
pub const B_IFS_T1_EN_MSK: u32 = bit(15);
pub const B_IFS_T1_TH_LOW_MSK: u32 = genmask(14, 0);
pub const R_IFS_T2: u32 = 0x0C30;
pub const B_IFS_T2_TH_HIGH_MSK: u32 = genmask(31, 16);
pub const B_IFS_T2_EN_MSK: u32 = bit(15);
pub const B_IFS_T2_TH_LOW_MSK: u32 = genmask(14, 0);
pub const R_IFS_T3: u32 = 0x0C34;
pub const B_IFS_T3_TH_HIGH_MSK: u32 = genmask(31, 16);
pub const B_IFS_T3_EN_MSK: u32 = bit(15);
pub const B_IFS_T3_TH_LOW_MSK: u32 = genmask(14, 0);
pub const R_IFS_T4: u32 = 0x0C38;
pub const B_IFS_T4_TH_HIGH_MSK: u32 = genmask(31, 16);
pub const B_IFS_T4_EN_MSK: u32 = bit(15);
pub const B_IFS_T4_TH_LOW_MSK: u32 = genmask(14, 0);
pub const IFS_CLM_TH0_UPPER: u32 = 64;
pub const IFS_CLM_TH_MUL: u32 = 4;
pub const CCX_US_BASE_RATIO: u32 = 4;

// ---- rtw89_physts_parsing_init (rtw89_physts_regs_ax) ----
pub const R_PLCP_HISTOGRAM: u32 = 0x0738;
pub const B_STS_DIS_TRIG_BY_FAIL: u32 = bit(3);
pub const B_STS_DIS_TRIG_BY_BRK: u32 = bit(2);
pub const R_PHY_STS_BITMAP_SEARCH_FAIL: u32 = 0x073C;

// ---- rtw89_phy_dig_init (rtw8852c_dig_regs) ----
pub const R_SEG0R_PD: u32 = 0x481C;
pub const B_SEG0R_PD_LOWER_BOUND_MSK: u32 = genmask(10, 6);
pub const B_SEG0R_PD_SPATIAL_REUSE_EN_MSK: u32 = bit(29);
pub const R_BMODE_PDTH_EN_V1: u32 = 0x4B74;
pub const B_BMODE_PDTH_LIMIT_EN_MSK_V1: u32 = bit(30);
pub const R_BMODE_PDTH_V1: u32 = 0x4B64;
pub const B_BMODE_PDTH_LOWER_BOUND_MSK_V1: u32 = genmask(31, 24);
pub const R_PATH0_P20_FOLLOW_BY_PAGCUGC_V1: u32 = 0x4C24;
pub const B_PATH0_P20_FOLLOW_BY_PAGCUGC_EN_MSK: u32 = bit(5);
pub const R_PATH0_S20_FOLLOW_BY_PAGCUGC_V1: u32 = 0x4C28;
pub const B_PATH0_S20_FOLLOW_BY_PAGCUGC_EN_MSK: u32 = bit(5);
pub const R_PATH1_P20_FOLLOW_BY_PAGCUGC_V1: u32 = 0x4CE8;
pub const B_PATH1_P20_FOLLOW_BY_PAGCUGC_EN_MSK: u32 = bit(5);
pub const R_PATH1_S20_FOLLOW_BY_PAGCUGC_V1: u32 = 0x4CEC;
pub const B_PATH1_S20_FOLLOW_BY_PAGCUGC_EN_MSK: u32 = bit(5);
pub const IGI_RSSI_MAX: i32 = 110;
pub const CCKPD_TH_MIN_RSSI: i32 = -18;
pub const PD_TH_BW160_CMP_VAL: u8 = 9;
pub const PD_TH_BW80_CMP_VAL: u8 = 6;
pub const PD_TH_BW40_CMP_VAL: u8 = 3;
pub const PD_TH_BW20_CMP_VAL: u8 = 0;
pub const PD_TH_SB_FLTR_CMP_VAL: u8 = 7;

// ---- rtw89_phy_cfo_init (rtw89_cfo_regs_ax, XTAL SI) ----
pub const XTAL_SI_XTAL_SC_XI: u8 = 0x04;
pub const XTAL_SC_XI_MASK: u8 = 0xff;
pub const XTAL_SI_XTAL_SC_XO: u8 = 0x05;
pub const XTAL_SC_XO_MASK: u8 = 0xff;
pub const B_AX_XTAL_SC_MASK: u8 = 0x7f;
pub const CFO_BOUND: i32 = 64;
pub const R_DCFO_WEIGHT: u32 = 0x4490;
pub const B_DCFO_WEIGHT_MSK: u32 = genmask(27, 24);
pub const R_DCFO_OPT: u32 = 0x4494;
pub const B_DCFO_OPT_EN: u32 = bit(29);
pub const R_DCFO: u32 = 0x4264;
pub const B_DCFO: u32 = genmask(7, 0);

// ---- rtw89_phy_edcca_init (rtw8852c_edcca_regs) ----
pub const R_TX_COLLISION_T2R_ST: u32 = 0x0C70;
pub const B_TX_COLLISION_T2R_ST_M: u32 = genmask(25, 20);
