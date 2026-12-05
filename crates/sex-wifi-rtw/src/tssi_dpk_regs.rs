// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Registers of the TSSI and DPK channel calibrations (`tssi`, `dpk`) and
//! the TX power tracking element. Every name is the exact Linux rtw89 name
//! (reg.h, core.h, fw.h at 007722b8211f), so `scripts/check_rtw_dm_regs.py`
//! compares each value with the pinned headers. Names an earlier stage
//! already defines come from `channel_regs` (re-exported below). `R_*` are
//! BB registers relative to the BB window (`phy::CR_BASE`), `RR_*` RF
//! registers of one path.

const fn bit(n: u32) -> u32 { 1 << n }
const fn genmask(h: u32, l: u32) -> u32 { (u32::MAX >> (31 - h)) & (u32::MAX << l) }

pub use crate::channel_regs::*;

// ---- TSSI (rtw8852c_tssi: _tssi_set_sys, _tssi_set_tmeter_tbl) ----
pub const R_P0_TSSI_ADC_CLK: u32 = 0x566c;
pub const B_P0_TSSI_ADC_CLK: u32 = genmask(17, 16);
pub const R_P1_TSSI_ADC_CLK: u32 = 0x766c;
pub const B_P1_TSSI_ADC_CLK: u32 = genmask(17, 16);
pub const R_P0_TMETER: u32 = 0x5810;
pub const B_P0_TMETER_DIS: u32 = bit(16);
pub const B_P0_TMETER_TRK: u32 = bit(24);
pub const B_P0_TMETER: u32 = genmask(15, 10);
pub const R_P0_RFCTM: u32 = 0x5864;
pub const B_P0_RFCTM_VAL: u32 = genmask(25, 20);
pub const R_P0_RFCTM_RDY: u32 = bit(26);
pub const R_P0_TSSI_BASE: u32 = 0x5c00;
pub const R_P1_TMETER: u32 = 0x7810;
pub const B_P1_TMETER_DIS: u32 = bit(16);
pub const B_P1_TMETER_TRK: u32 = bit(24);
pub const B_P1_TMETER: u32 = genmask(15, 10);
pub const R_P1_RFCTM: u32 = 0x7864;
pub const B_P1_RFCTM_VAL: u32 = genmask(25, 20);
pub const R_P1_RFCTM_RDY: u32 = bit(26);
pub const R_TSSI_THOF: u32 = 0x7c00;

// ---- DPK (rtw8852c_dpk) ----
pub const MASKBYTE2: u32 = 0xff0000;
pub const MASKBYTE3: u32 = 0xff000000;
pub const MASKHWORD: u32 = 0xffff0000;
pub const MASKLWORD: u32 = 0xffff;
pub const B_P0_TXCK_ALL: u32 = genmask(19, 12);
pub const B_IQK_RFC_ON: u32 = bit(1);
pub const B_TXPWRB_ON: u32 = bit(28);
pub const R_TXPWRB_H: u32 = 0x580c;
pub const B_TXPWRB_RDY: u32 = bit(15);
pub const B_TXPWRB_VAL: u32 = genmask(27, 19);
pub const R_DPD_V1: u32 = 0x81a0;
pub const B_DPD_LBK: u32 = bit(7);
pub const R_MDPK_RX_DCK: u32 = 0x8074;
pub const B_MDPK_RX_DCK_EN: u32 = bit(31);
pub const RR_MOD_M_RXBB: u32 = genmask(9, 5);
pub const B_KIP_IQP_SW: u32 = genmask(13, 12);
pub const R_KPATH_CFG: u32 = 0x80d0;
pub const B_KPATH_CFG_ED: u32 = genmask(21, 20);
pub const R_LOAD_COEF: u32 = 0x81dc;
pub const B_LOAD_COEF_DI: u32 = bit(1);
pub const B_LOAD_COEF_MDPD: u32 = bit(16);
pub const RR_MOD_V1: u32 = 0x10000;
pub const RR_RXBB_ATTC: u32 = genmask(2, 0);
pub const RR_RXBB_ATTR: u32 = genmask(7, 4);
pub const RR_LUTDBG: u32 = 0xdf;
pub const RR_LUTDBG_TIA: u32 = bit(12);
pub const RR_TIA: u32 = 0x9e;
pub const RR_TIA_N6: u32 = bit(8);
pub const RR_BTC: u32 = 0x1a;
pub const RR_IQGEN: u32 = 0x97;
pub const RR_IQGEN_BIAS: u32 = genmask(11, 8);
pub const RR_LOGEN: u32 = 0xa3;
pub const RR_LOGEN_RPT: u32 = genmask(19, 16);
pub const RR_TXAC: u32 = 0x5f;
pub const RR_TXAC_IQG: u32 = genmask(3, 0);
pub const RR_RXA2_ATT: u32 = genmask(3, 0);
pub const RR_TXIQK: u32 = 0x98;
pub const RR_TXIQK_ATT2: u32 = genmask(15, 12);
pub const R_TPG_MOD: u32 = 0x806c;
pub const B_TPG_MOD_F: u32 = genmask(2, 1);
pub const R_TPG_SEL: u32 = 0x8068;
pub const R_KIP_RPT1: u32 = 0x80d4;
pub const B_KIP_RPT1_SEL: u32 = genmask(21, 16);
pub const R_RPT_COM: u32 = 0x80fc;
pub const B_PRT_COM_CORI: u32 = genmask(7, 0);
pub const B_PRT_COM_CORV: u32 = genmask(15, 8);
pub const B_PRT_COM_DCI: u32 = genmask(27, 16);
pub const B_PRT_COM_DCQ: u32 = genmask(11, 0);
pub const B_PRT_COM_RXBB: u32 = genmask(5, 0);
pub const B_PRT_COM_RXOV: u32 = bit(8);
pub const B_PRT_COM_DONE: u32 = bit(0);
pub const B_PRT_COM_GL: u32 = genmask(7, 4);
pub const B_PRT_COM_SYNERR: u32 = bit(30);
pub const R_DPK_CFG2: u32 = 0x80bc;
pub const B_DPK_CFG2_ST: u32 = bit(14);
pub const R_DPK_CFG3: u32 = 0x80c0;
pub const R_KIP_RPT: u32 = 0x81d4;
pub const B_KIP_RPT_SEL: u32 = genmask(21, 16);
pub const R_RPT_PER: u32 = 0x81fc;
pub const R_DPK_GL: u32 = 0x81f0;
pub const B_DPK_GL_A1: u32 = genmask(17, 0);
pub const B_DPK_GL_A0: u32 = genmask(31, 28);
pub const R_KIP_MOD: u32 = 0x8078;
pub const B_KIP_MOD: u32 = genmask(19, 0);
pub const R_LDL_NORM: u32 = 0x80a0;
pub const B_LDL_NORM_MA: u32 = bit(16);
pub const B_LDL_NORM_OP: u32 = genmask(1, 0);
pub const R_DPK_MPA: u32 = 0x80ec;
pub const B_DPK_MPA_T0: u32 = bit(10);
pub const B_DPK_MPA_T1: u32 = bit(9);
pub const B_DPK_MPA_T2: u32 = bit(8);
pub const R_DPK_IDL: u32 = 0x809c;
pub const B_DPK_IDL: u32 = bit(8);
pub const B_COEF_SEL_MDPD: u32 = bit(8);
pub const R_DPD_CH0A: u32 = 0x81bc;
pub const B_DPD_SEL: u32 = genmask(13, 8);
pub const B_DPD_ORDER: u32 = genmask(26, 24);
pub const B_DPD_MEN: u32 = genmask(31, 28);
pub const R_DPK_GN: u32 = 0x819c;
pub const B_DPK_GN_AG: u32 = genmask(9, 0);
pub const B_DPK_GN_EN: u32 = genmask(17, 16);

// ---- TX power tracking (fw.h enum rtw89_fw_txpwr_trk_type, core.h) ----
pub const RTW89_FW_TXPWR_TRK_TYPE_6GB_N: usize = 0x0;
pub const RTW89_FW_TXPWR_TRK_TYPE_6GB_P: usize = 0x1;
pub const RTW89_FW_TXPWR_TRK_TYPE_6GA_N: usize = 0x2;
pub const RTW89_FW_TXPWR_TRK_TYPE_6GA_P: usize = 0x3;
pub const RTW89_FW_TXPWR_TRK_TYPE_5GB_N: usize = 0x4;
pub const RTW89_FW_TXPWR_TRK_TYPE_5GB_P: usize = 0x5;
pub const RTW89_FW_TXPWR_TRK_TYPE_5GA_N: usize = 0x6;
pub const RTW89_FW_TXPWR_TRK_TYPE_5GA_P: usize = 0x7;
pub const RTW89_FW_TXPWR_TRK_TYPE_2GB_N: usize = 0x8;
pub const RTW89_FW_TXPWR_TRK_TYPE_2GB_P: usize = 0x9;
pub const RTW89_FW_TXPWR_TRK_TYPE_2GA_N: usize = 0xa;
pub const RTW89_FW_TXPWR_TRK_TYPE_2GA_P: usize = 0xb;
pub const RTW89_FW_TXPWR_TRK_TYPE_2G_CCK_B_N: usize = 0xc;
pub const RTW89_FW_TXPWR_TRK_TYPE_2G_CCK_B_P: usize = 0xd;
pub const RTW89_FW_TXPWR_TRK_TYPE_2G_CCK_A_N: usize = 0xe;
pub const RTW89_FW_TXPWR_TRK_TYPE_2G_CCK_A_P: usize = 0xf;
pub const __RTW89_FW_TXPWR_TRK_TYPE_6GHZ_START: usize = 0x0;
pub const __RTW89_FW_TXPWR_TRK_TYPE_6GHZ_MAX: usize = 0x3;
pub const __RTW89_FW_TXPWR_TRK_TYPE_5GHZ_START: usize = 0x4;
pub const __RTW89_FW_TXPWR_TRK_TYPE_5GHZ_MAX: usize = 0x7;
pub const __RTW89_FW_TXPWR_TRK_TYPE_2GHZ_START: usize = 0x8;
pub const __RTW89_FW_TXPWR_TRK_TYPE_2GHZ_MAX: usize = 0xf;
pub const DELTA_SWINGIDX_SIZE: usize = 30;
pub const RTW89_FW_ELEMENT_ID_TXPWR_TRK: u32 = 0x12;
