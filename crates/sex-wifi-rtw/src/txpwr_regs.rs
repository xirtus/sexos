// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Registers and sizes of the TX power setup (`txpwr`: `rtw8852c_set_txpwr`).
//! Every name here is the exact Linux rtw89 name (reg.h, phy.h, core.h), so
//! `scripts/check_rtw_dm_regs.py` can compare each value with the pinned
//! headers. Names an earlier stage defines are re-exported with `pub use`.
//! `R_AX_*` are MAC registers; the other `R_*` are BB registers, relative to
//! the BB window (`phy::CR_BASE`).

const fn bit(n: u32) -> u32 { 1 << n }
const fn genmask(h: u32, l: u32) -> u32 { (u32::MAX >> (31 - h)) & (u32::MAX << l) }

pub use crate::dm_regs::{B_AX_BANDEDGE_CFG_IDX_MASK, CMAC1_END_ADDR_AX, CMAC1_START_ADDR_AX, R_AX_BANDEDGE_CFG,
    R_AX_PWR_RATE_CTRL};

// ---- MAC TX power tables (rtw89_phy_set_txpwr_*_ax, rtw89_mac_get_txpwr_cr_ax) ----
pub const B_AX_PWR_REF: u32 = genmask(27, 10);
pub const R_AX_PWR_RATE_OFST_CTRL: u32 = 0xD204;
pub const R_AX_PWR_BY_RATE_TABLE0: u32 = 0xD2C0;
pub const R_AX_PWR_BY_RATE_TABLE10: u32 = 0xD2E8;
pub const R_AX_PWR_BY_RATE: u32 = 0xD2C0;
pub const R_AX_PWR_BY_RATE_MAX: u32 = 0xD2E8;
pub const R_AX_PWR_LMT_TABLE0: u32 = 0xD2EC;
pub const R_AX_PWR_LMT_TABLE19: u32 = 0xD338;
pub const R_AX_PWR_LMT: u32 = 0xD2EC;
pub const R_AX_PWR_LMT_MAX: u32 = 0xD338;
pub const R_AX_PWR_RU_LMT_TABLE0: u32 = 0xD33C;
pub const R_AX_PWR_RU_LMT_TABLE11: u32 = 0xD368;
pub const R_AX_PWR_RU_LMT: u32 = 0xD33C;
pub const R_AX_PWR_RU_LMT_MAX: u32 = 0xD368;

// ---- BB (rtw8852c_set_tx_shape, rtw8852c_set_txpwr_sar_diff) ----
pub const R_P0_DAC_COMP_POST_DPD_EN: u32 = 0x58F8;
pub const B_P0_DAC_COMP_POST_DPD_EN: u32 = bit(31);
pub const R_P1_DAC_COMP_POST_DPD_EN: u32 = 0x78F8;
pub const B_P1_DAC_COMP_POST_DPD_EN: u32 = bit(31);
pub const R_TXPWRB: u32 = 0x56CC;
pub const R_P1_TXPWRB: u32 = 0x76CC;
pub const B_TXPWRB_MAX: u32 = genmask(8, 0);

// ---- sizes (phy.h, core.h) ----
pub const RTW89_TXPWR_LMT_PAGE_SIZE_AX: usize = 40;
pub const RTW89_TXPWR_LMT_RU_PAGE_SIZE_AX: usize = 24;
pub const RTW89_RU_SEC_NUM_AX: usize = 8;
pub const RTW89_BW20_SEC_NUM_AX: usize = 8;
pub const RTW89_BW40_SEC_NUM_AX: usize = 4;
pub const RTW89_BW80_SEC_NUM_AX: usize = 2;
pub const RTW89_RATE_CCK_NUM: usize = 4;
pub const RTW89_RATE_OFDM_NUM: usize = 8;
pub const RTW89_RATE_HEDCM_NUM: usize = 4;
pub const RTW89_RATE_MCS_NUM_AX: usize = 12;
pub const __RTW89_RATE_MCS_NUM: usize = 16;

// ---- firmware elements carrying TX power data (fw.h, core.h) ----
pub const RTW89_FW_ELEMENT_ID_TXPWR_BYRATE: u32 = 9;
pub const RTW89_FW_ELEMENT_ID_TXPWR_LMT_2GHZ: u32 = 10;
pub const RTW89_FW_ELEMENT_ID_TXPWR_LMT_5GHZ: u32 = 11;
pub const RTW89_FW_ELEMENT_ID_TXPWR_LMT_6GHZ: u32 = 12;
pub const RTW89_FW_ELEMENT_ID_TXPWR_LMT_RU_2GHZ: u32 = 13;
pub const RTW89_FW_ELEMENT_ID_TXPWR_LMT_RU_5GHZ: u32 = 14;
pub const RTW89_FW_ELEMENT_ID_TXPWR_LMT_RU_6GHZ: u32 = 15;
pub const RTW89_FW_ELEMENT_ID_TX_SHAPE_LMT: u32 = 16;
pub const RTW89_FW_ELEMENT_ID_TX_SHAPE_LMT_RU: u32 = 17;
pub const RTW89_FW_ELEMENT_ID_REGD: u32 = 20;
pub const RTW89_FW_ELEMENT_ID_TXPWR_DA_LMT_2GHZ: u32 = 21;
pub const RTW89_FW_ELEMENT_ID_TXPWR_DA_LMT_5GHZ: u32 = 22;
pub const RTW89_FW_ELEMENT_ID_TXPWR_DA_LMT_6GHZ: u32 = 23;
pub const RTW89_FW_ELEMENT_ID_TXPWR_DA_LMT_RU_2GHZ: u32 = 24;
pub const RTW89_FW_ELEMENT_ID_TXPWR_DA_LMT_RU_5GHZ: u32 = 25;
pub const RTW89_FW_ELEMENT_ID_TXPWR_DA_LMT_RU_6GHZ: u32 = 26;
pub const RTW89_TXPWR_CONF_DFLT_RFE_TYPE: u8 = 0x0;
