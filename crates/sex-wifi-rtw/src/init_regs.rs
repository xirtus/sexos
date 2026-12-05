// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Registers the MAC init after firmware ready touches (`init`): BB/RF
//! enable, DMAC/CMAC function enables, the packet-memory quotas, host flow
//! control, the DMAC blocks (station scheduler, MPDU processor, security
//! engine) and CMAC0 (scheduler, address CAM, RX filter, CCA/NAV, TMAC, RMAC,
//! protocol), and the error interrupt masks. Each name is the Linux rtw89
//! name (reg.h unless noted) without its `R_AX_`/`B_AX_` prefix; composite
//! masks are the value of the Linux macro, which ORs the named bits.
//! Registers already in `regs` (DMAC_FUNC_EN, DMAC_CLK_EN, CMAC_FUNC_EN, the
//! WDE/PLE configuration) are used from there.

// ---- BB/RF enable (rtw8852c_mac_enable_bb_rf) ----
/// R_AX_SYS_FUNC_EN (byte register).
pub const SYS_FUNC_EN: u32 = 0x0002;
/// B_AX_FEN_BBRSTB | B_AX_FEN_BB_GLB_RSTN.
pub const FEN_BBRSTB: u8 = 1 << 0;
pub const FEN_BB_GLB_RSTN: u8 = 1 << 1;
/// R_AX_WLRF_CTRL, B_AX_AFC_AFEDIG.
pub const WLRF_CTRL: u32 = 0x02f0;
pub const AFC_AFEDIG: u32 = 1 << 17;
/// R_AX_AFE_OFF_CTRL1, B_AX_S0_LDO_VSEL_F_MASK, B_AX_S1_LDO_VSEL_F_MASK.
pub const AFE_OFF_CTRL1: u32 = 0x0444;
pub const S0_LDO_VSEL_F_MASK: u32 = 0x3 << 21;
pub const S1_LDO_VSEL_F_MASK: u32 = 0x3 << 24;
/// XTAL SI offsets (mac.h enum rtw89_xtal_si_offset): XTAL0, XTAL3,
/// XTAL_SI_WL_RFC_S0, XTAL_SI_WL_RFC_S1 (XTAL_SI_ANAPAR_WL is `regs::xtal`).
pub const XTAL0: u8 = 0x00;
pub const XTAL3: u8 = 0x03;
pub const XTAL_SI_WL_RFC_S0: u8 = 0x80;
pub const XTAL_SI_WL_RFC_S1: u8 = 0x81;

// ---- DMAC/CMAC function and clock enables (sys_init_ax) ----
pub const MAC_FUNC_EN: u32 = 1 << 30;
/// B_AX_DMAC_FUNC_EN (same bit as `regs::DMAC_EN`).
pub const DMAC_FUNC_EN_BIT: u32 = 1 << 29;
pub const MAC_SEC_EN: u32 = 1 << 16;
pub const DISPATCHER_EN: u32 = 1 << 18;
pub const DLE_CPUIO_EN: u32 = 1 << 19;
pub const PKT_IN_EN: u32 = 1 << 20;
pub const DMAC_TBL_EN: u32 = 1 << 21;
pub const PKT_BUF_EN: u32 = 1 << 22;
pub const STA_SCH_EN: u32 = 1 << 24;
pub const TXPKT_CTRL_EN: u32 = 1 << 25;
pub const WD_RLS_EN: u32 = 1 << 27;
pub const MPDU_PROC_EN: u32 = 1 << 28;
pub const DMAC_CRPRT: u32 = 1 << 31;
pub const H_AXIDMA_EN: u32 = 1 << 14;
/// DMAC clock enables written by dmac_func_en_ax.
pub const MAC_SEC_CLK_EN: u32 = 1 << 16;
pub const BBRPT_CLK_EN: u32 = 1 << 17;
pub const DISPATCHER_CLK_EN: u32 = 1 << 18;
pub const DLE_CPUIO_CLK_EN: u32 = 1 << 19;
pub const PKT_IN_CLK_EN: u32 = 1 << 20;
pub const STA_SCH_CLK_EN: u32 = 1 << 24;
pub const TXPKT_CTRL_CLK_EN: u32 = 1 << 25;
pub const WD_RLS_CLK_EN: u32 = 1 << 27;
/// R_AX_CMAC_FUNC_EN bits (cmac_func_en_ax).
pub const CMAC_EN: u32 = 1 << 30;
pub const CMAC_TXEN: u32 = 1 << 29;
pub const CMAC_RXEN: u32 = 1 << 28;
pub const PHYINTF_EN: u32 = 1 << 5;
pub const CMAC_DMA_EN: u32 = 1 << 4;
pub const PTCLTOP_EN: u32 = 1 << 3;
pub const SCHEDULER_EN: u32 = 1 << 2;
pub const TMAC_EN: u32 = 1 << 1;
pub const RMAC_EN: u32 = 1 << 0;
pub const CMAC_CRPRT: u32 = 1 << 31;
/// R_AX_CK_EN and its bits.
pub const CK_EN: u32 = 0xc004;
pub const CMAC_CKEN: u32 = 1 << 30;
pub const PHYINTF_CKEN: u32 = 1 << 5;
pub const CMAC_DMA_CKEN: u32 = 1 << 4;
pub const PTCLTOP_CKEN: u32 = 1 << 3;
pub const SCHEDULER_CKEN: u32 = 1 << 2;
pub const TMAC_CKEN: u32 = 1 << 1;
pub const RMAC_CKEN: u32 = 1 << 0;

// ---- DLE quota registers: R_AX_WDE_QTAn_CFG / R_AX_PLE_QTAn_CFG ----
/// R_AX_WDE_QTA0_CFG (HIF), QTA1 (WCPU), QTA3 (packet in), QTA4 (CPU IO).
pub const WDE_QTA0_CFG: u32 = 0x8c40;
pub const WDE_QTA1_CFG: u32 = 0x8c44;
pub const WDE_QTA3_CFG: u32 = 0x8c4c;
pub const WDE_QTA4_CFG: u32 = 0x8c50;
/// R_AX_PLE_QTA0_CFG; QTAn is at + 4 * n (n = 0..11).
pub const PLE_QTA0_CFG: u32 = 0x9040;
/// B_AX_{WDE,PLE}_MIN_SIZE_MASK, _MAX_SIZE_MASK.
pub const QTA_MIN_SIZE_MASK: u32 = 0xfff;
pub const QTA_MAX_SIZE_MASK: u32 = 0xfff << 16;

// ---- TX packet preload (preload_init_set_ax) ----
pub const TXPKTCTL_B0_PRELD_CFG0: u32 = 0x9f48;
pub const B0_PRELD_USEMAXSZ_MASK: u32 = 0x3ff << 16;
pub const B0_PRELD_FEN: u32 = 1 << 31;
pub const TXPKTCTL_B0_PRELD_CFG1: u32 = 0x9f4c;
pub const B0_PRELD_NXT_TXENDWIN_MASK: u32 = 0xf << 8;
pub const B0_PRELD_NXT_RSVMINSZ_MASK: u32 = 0xff;
/// PRELD_B0_ENT_NUM, PRELD_AMSDU_SIZE, PRELD_NEXT_WND.
pub const PRELD_B0_ENT_NUM: u32 = 10;
pub const PRELD_AMSDU_SIZE: u32 = 52;
pub const PRELD_NEXT_WND: u32 = 1;

// ---- Host flow control, 8852C "_V1" page registers (rtw8852c_page_regs) ----
/// R_AX_HCI_FC_CTRL_V1 (= `regs::HCI_FC_CTRL`) fields.
pub const HCI_FC_MODE_MASK: u32 = 0x3 << 1;
pub const HCI_FC_WD_FULL_COND_MASK: u32 = 0x3 << 4;
pub const HCI_FC_WP_CH07_FULL_COND_MASK: u32 = 0x3 << 6;
pub const HCI_FC_WP_CH811_FULL_COND_MASK: u32 = 0x3 << 8;
/// R_AX_CH_PAGE_CTRL_V1 (= `regs::CH_PAGE_CTRL`) fields.
pub const PREC_PAGE_CH011_MASK: u32 = 0x1ff;
pub const PREC_PAGE_CH12_MASK: u32 = 0x1ff << 16;
/// R_AX_ACH0_PAGE_CTRL_V1; channel n (0..11) at + 4 * n. Min pages 12:0,
/// max 28:16, B_AX_GRP (bit 31) selects group 1.
pub const ACH0_PAGE_CTRL: u32 = 0x1710;
pub const MIN_PG_MASK: u32 = 0x1fff;
pub const MAX_PG_MASK: u32 = 0x1fff << 16;
pub const GRP: u32 = 1 << 31;
/// R_AX_PUB_PAGE_CTRL1_V1: group 0 pages 12:0, group 1 28:16.
pub const PUB_PAGE_CTRL1: u32 = 0x1790;
/// R_AX_PUB_PAGE_CTRL2_V1: all public pages 12:0.
pub const PUB_PAGE_CTRL2: u32 = 0x1794;
/// R_AX_PUB_PAGE_INFO1_V1: group 0 used 12:0, group 1 used 28:16.
pub const PUB_PAGE_INFO1: u32 = 0x1798;
/// R_AX_PUB_PAGE_INFO2_V1: public pages available 12:0.
pub const PUB_PAGE_INFO2: u32 = 0x179c;
pub const PG_MASK: u32 = 0x1fff;
/// R_AX_WP_PAGE_CTRL1_V1 (WP CH0-7 pre-cost 8:0, CH8-11 24:16), CTRL2 (threshold 12:0).
pub const WP_PAGE_CTRL1: u32 = 0x17a0;
pub const WP_PAGE_CTRL2: u32 = 0x17a4;

// ---- Station scheduler (sta_sch_init_ax) ----
pub const SS_CTRL: u32 = 0x9e10;
pub const SS_EN: u8 = 1 << 0;
pub const SS_INIT_DONE_1: u32 = 1 << 31;
pub const SS_WARM_INIT_FLG: u32 = 1 << 29;
pub const SS_NONEMPTY_SS2FINFO_EN: u32 = 1 << 28;
pub const SS2FINFO_PATH: u32 = 0x9e50;
pub const SS_DEST_QUEUE_MASK: u32 = 0x3f << 8;
pub const SS2F_PATH_WLCPU: u32 = 0x0a;
/// TRXCFG_WAIT_CNT (mac.h): 2000 polls 1 us apart.
pub const TRXCFG_WAIT_US: u32 = 2000;

// ---- MPDU processor (mpdu_proc_init_ax) ----
pub const MPDU_PROC: u32 = 0x9c00;
pub const APPEND_FCS: u32 = 1 << 0;
pub const A_ICV_ERR: u32 = 1 << 1;
pub const ACTION_FWD0: u32 = 0x9c04;
pub const TRXCFG_MPDU_PROC_ACT_FRWD: u32 = 0x02a9_5a95;
pub const TF_FWD: u32 = 0x9c14;
pub const TRXCFG_MPDU_PROC_TF_FRWD: u32 = 0x0000_aa55;
pub const CUT_AMSDU_CTRL: u32 = 0x9c40;
pub const TRXCFG_MPDU_PROC_CUT_CTRL: u32 = 0x010e_05f0;

// ---- Security engine (sec_eng_init_ax) ----
pub const SEC_ENG_CTRL: u32 = 0x9d00;
pub const SEC_TX_ENC: u32 = 1 << 0;
pub const SEC_RX_DEC: u32 = 1 << 1;
pub const BC_DEC: u32 = 1 << 2;
pub const MC_DEC: u32 = 1 << 3;
pub const UC_MGNT_DEC: u32 = 1 << 4;
pub const CLK_EN_WEP_TKIP: u32 = 1 << 8;
pub const CLK_EN_WAPI: u32 = 1 << 9;
pub const CLK_EN_CGCMP: u32 = 1 << 10;
pub const TX_PARTIAL_MODE: u32 = 1 << 11;
pub const SEC_MPDU_PROC: u32 = 0x9d04;
pub const APPEND_MIC: u32 = 1 << 0;
pub const APPEND_ICV: u32 = 1 << 1;
pub const SEC_DEBUG1: u32 = 0x9d1c;
pub const TX_TIMEOUT_SEL_MASK: u32 = 0x3 << 30;
pub const AX_TX_TO_VAL: u32 = 0x2;

// ---- CMAC0 scheduler (scheduler_init_ax) ----
pub const PREBKF_CFG_0: u32 = 0xc338;
pub const PREBKF_TIME_MASK: u32 = 0x1f;
pub const SCH_PREBKF_24US: u32 = 0x18;
pub const PREBKF_CFG_1: u32 = 0xc33c;
pub const SIFS_MACTXEN_T1_MASK: u32 = 0x7f;
pub const SIFS_MACTXEN_T1_V1: u32 = 0x41;
pub const CCA_CFG_0: u32 = 0xc340;
pub const BTCCA_EN: u32 = 1 << 5;

// ---- Address CAM (addr_cam_init_ax) ----
pub const ADDR_CAM_CTRL: u32 = 0xce34;
pub const ADDR_CAM_EN: u32 = 1 << 0;
pub const ADDR_CAM_CLR: u32 = 1 << 8;
pub const ADDR_CAM_RANGE_SHIFT: u32 = 16;
pub const ADDR_CAM_RANGE_MASK: u32 = 0xff << 16;

// ---- RX filter (rx_fltr_init_ax) ----
pub const RCR: u32 = 0xce00;
pub const CH_EN_MASK: u8 = 0xf;
/// R_AX_DLK_PROTECT_CTL (16-bit): data timeout 7:4, CCA timeout 15:8.
pub const DLK_PROTECT_CTL: u32 = 0xce02;
pub const RX_DLK_DATA_TIME_MASK: u16 = 0xf << 4;
pub const RX_DLK_CCA_TIME_MASK: u16 = 0xff << 8;
/// R_AX_PLCP_HDR_FLTR (16-bit write) and its checks.
pub const PLCP_HDR_FLTR: u32 = 0xce04;
pub const CCK_CRC_CHK: u16 = 1 << 0;
pub const CCK_SIG_CHK: u16 = 1 << 1;
pub const LSIG_PARITY_CHK_EN: u16 = 1 << 2;
pub const SIGA_CRC_CHK: u16 = 1 << 3;
pub const VHT_SU_SIGB_CRC_CHK: u16 = 1 << 4;
pub const VHT_MU_SIGB_CRC_CHK: u16 = 1 << 5;
pub const HE_SIGB_CRC_CHK: u16 = 1 << 6;
pub const RX_FLTR_OPT: u32 = 0xce20;
pub const RX_MPDU_MAX_LEN_MASK: u32 = 0x3f << 16;
/// DEFAULT_AX_RX_FLTR: A1 match, BC, MC, UC/BC CAM match, power management,
/// FTM request, UID filter 3, beacon check.
pub const DEFAULT_AX_RX_FLTR: u32 = 0x0300_44be;
pub const CTRL_FLTR: u32 = 0xce24;
pub const MGNT_FLTR: u32 = 0xce28;
pub const DATA_FLTR: u32 = 0xce2c;
pub const RX_FLTR_FRAME_TO_HOST: u32 = 0x5555_5555;

// ---- CCA, response checks, NAV, spatial reuse ----
pub const CCA_CONTROL: u32 = 0xc390;
pub const CTN_CHK_CCA_P20: u32 = 1 << 0;
pub const CTN_CHK_CCA_S20: u32 = 1 << 1;
pub const CTN_CHK_CCA_S40: u32 = 1 << 2;
pub const CTN_CHK_CCA_S80: u32 = 1 << 3;
pub const CTN_CHK_EDCCA: u32 = 1 << 4;
pub const CTN_CHK_BTCCA: u32 = 1 << 5;
pub const CTN_CHK_BASIC_NAV: u32 = 1 << 6;
pub const CTN_CHK_INTRA_NAV: u32 = 1 << 7;
pub const CTN_CHK_TXNAV: u32 = 1 << 8;
pub const SIFS_CHK_CCA_P20: u32 = 1 << 16;
pub const SIFS_CHK_CCA_S20: u32 = 1 << 17;
pub const SIFS_CHK_CCA_S40: u32 = 1 << 18;
pub const SIFS_CHK_CCA_S80: u32 = 1 << 19;
pub const SIFS_CHK_EDCCA: u32 = 1 << 20;
pub const SIFS_CHK_BTCCA: u32 = 1 << 21;
pub const TB_CHK_CCA_P20: u32 = 1 << 24;
pub const TB_CHK_CCA_S20: u32 = 1 << 25;
pub const TB_CHK_CCA_S40: u32 = 1 << 26;
pub const TB_CHK_CCA_S80: u32 = 1 << 27;
pub const TB_CHK_EDCCA: u32 = 1 << 28;
pub const TB_CHK_BTCCA: u32 = 1 << 29;
pub const TB_CHK_BASIC_NAV: u32 = 1 << 30;
pub const TB_CHK_TX_NAV: u32 = 1 << 31;
pub const RSP_CHK_SIG: u32 = 0xcc00;
pub const RSP_CHK_TXNAV: u32 = 1 << 19;
pub const RSP_CHK_INTRA_NAV: u32 = 1 << 20;
pub const RSP_CHK_BASIC_NAV: u32 = 1 << 21;
pub const RSP_STATIC_RTS_CHK_SERV_BW_EN: u32 = 1 << 30;
pub const TRXPTCL_RESP_0: u32 = 0xcc04;
pub const RSP_CHK_CCA: u32 = 1 << 23;
pub const RSP_CHK_EDCCA: u32 = 1 << 24;
pub const RSP_CHK_BTCCA: u32 = 1 << 25;
pub const RSP_CHK_SEC_CCA_20: u32 = 1 << 26;
pub const RSP_CHK_SEC_CCA_40: u32 = 1 << 27;
pub const RSP_CHK_SEC_CCA_80: u32 = 1 << 28;
pub const WMAC_SPEC_SIFS_CCK_MASK: u32 = 0xff;
pub const WMAC_SPEC_SIFS_CCK: u32 = 0x0a;
pub const WMAC_SPEC_SIFS_OFDM_MASK: u32 = 0xff << 8;
pub const WMAC_SPEC_SIFS_OFDM_52C: u32 = 0x11;
pub const WMAC_NAV_CTL: u32 = 0xcc80;
pub const WMAC_NAV_UPPER_MASK: u32 = 0xff << 8;
pub const WMAC_TF_UP_NAV_EN: u32 = 1 << 16;
pub const WMAC_PLCP_UP_NAV_EN: u32 = 1 << 17;
pub const WMAC_NAV_UPPER_EN: u32 = 1 << 26;
pub const NAV_25MS: u32 = 0xc4;
/// R_AX_RX_SR_CTRL / R_AX_BSSID_SRC_CTRL (byte registers).
pub const RX_SR_CTRL: u32 = 0xce4a;
pub const SR_EN: u8 = 1 << 0;
pub const BSSID_SRC_CTRL: u32 = 0xce4b;
pub const PLCP_SRC_EN: u8 = 1 << 0;

// ---- TMAC, TRX protocol, RMAC ----
pub const TCR0: u32 = 0xca00;
pub const TCR_UDF_THSD_MASK: u32 = 0x7f << 16;
pub const TCR_UDF_THSD: u32 = 0x6;
pub const TXD_FIFO_CTRL: u32 = 0xca1c;
pub const TXDFIFO_HIGH_MCS_THRE_MASK: u32 = 0xf << 12;
pub const TXDFIFO_HIGH_MCS_THRE: u32 = 0x7;
pub const TXDFIFO_LOW_MCS_THRE_MASK: u32 = 0xf << 8;
pub const TXDFIFO_LOW_MCS_THRE: u32 = 0x7;
pub const MAC_LOOPBACK: u32 = 0xcc20;
pub const MACLBK_EN: u32 = 1 << 0;
pub const RXTRIG_TEST_USER_2: u32 = 0xccb0;
pub const RXTRIG_FCSCHK_EN: u32 = 1 << 20;
/// rtw8852c_rrsr_cfgs: ref_rate {R_AX_TRXPTCL_RRSR_CTL_0, B_AX_WMAC_RESP_REF_RATE_SEL, 0},
/// rsc {R_AX_PTCL_RRSR1, B_AX_RSC_MASK, 2}.
pub const TRXPTCL_RRSR_CTL_0: u32 = 0xcc08;
pub const WMAC_RESP_REF_RATE_SEL: u32 = 1 << 9;
pub const PTCL_RRSR1: u32 = 0xc090;
pub const RSC_MASK: u32 = 0x3 << 6;
pub const RESPBA_CAM_CTRL: u32 = 0xce3c;
pub const BACAM_RST_MASK: u32 = 0x3;
pub const S_AX_BACAM_RST_ALL: u32 = 2;
pub const SSN_SEL: u8 = 1 << 2;
/// TRXCFG_RMAC_DATA_TO, TRXCFG_RMAC_CCA_TO (rmac_init_ax).
pub const TRXCFG_RMAC_DATA_TO: u16 = 15;
pub const TRXCFG_RMAC_CCA_TO: u16 = 32;
/// RX_MAX_LEN_UNIT, PLD_RLS_MAX_PG, RX_SPEC_MAX_LEN (rmac_init_ax).
pub const RX_MAX_LEN_UNIT: u32 = 512;
pub const PLD_RLS_MAX_PG: u32 = 127;
pub const RX_SPEC_MAX_LEN: u32 = 11454 + RX_MAX_LEN_UNIT;

// ---- CMAC common, protocol (cmac_com_init_ax, ptcl_init_ax) ----
pub const TX_SUB_CARRIER_VALUE: u32 = 0xc088;
/// B_AX_TXSC_20M_MASK | _40M_MASK | _80M_MASK.
pub const TXSC_ALL_MASK: u32 = 0xfff;
pub const PTCL_COMMON_SETTING_0: u32 = 0xc600;
pub const CMAC_TX_MODE_0: u8 = 1 << 0;
pub const CMAC_TX_MODE_1: u8 = 1 << 1;
pub const PTCL_TRIGGER_SS_EN_0: u8 = 1 << 2;
pub const PTCL_TRIGGER_SS_EN_1: u8 = 1 << 3;
pub const PTCL_TRIGGER_SS_EN_UL: u8 = 1 << 4;
pub const SIFS_SETTING: u32 = 0xc624;
pub const HW_CTS2SELF_EN: u32 = 1 << 16;
pub const HW_CTS2SELF_PKT_LEN_TH_TWW_MASK: u32 = 0x3f << 18;
pub const HW_CTS2SELF_PKT_LEN_TH_MASK: u32 = 0xff << 24;
pub const S_AX_CTS2S_TH_1K: u32 = 4;
pub const S_AX_CTS2S_TH_SEC_256B: u32 = 1;
pub const PTCLRPT_FULL_HDL: u32 = 0xc660;
pub const SPE_RPT_PATH_MASK: u8 = 0x3 << 4;
pub const FWD_TO_WLCPU: u8 = 1;
pub const PTCL_FSM_MON: u32 = 0xc6e8;
pub const PTCL_TX_ARB_TO_THR_MASK: u32 = 0x3f;
pub const PTCL_TX_ARB_TO_MODE: u32 = 1 << 6;
pub const S_AX_PTCL_TO_2MS: u32 = 0x3f;

// ---- DMAC error interrupt masks (enable_imr_ax, DMAC; rtw8852c_imr_info) ----
pub const WDRLS_ERR_IMR: u32 = 0x9430;
pub const WDRLS_IMR_EN_CLR: u32 = 0x3337;
pub const WDRLS_IMR_SET_V1: u32 = 0x3337;
pub const SEC_ERROR_FLAG_IMR: u32 = 0x9d2c;
/// B_AX_TX_HANG_IMR | B_AX_RX_HANG_IMR.
pub const SEC_HANG_IMR: u32 = 0x3;
pub const MPDU_TX_ERR_IMR: u32 = 0x9bf4;
/// B_AX_TX_GET_ERRPKTID_INT_EN | TX_NXT_ERRPKTID | TX_MPDU_SIZE_ZERO | TX_OFFSET_ERR | TX_HDR3_SIZE_ERR.
pub const MPDU_TX_IMR_CLR: u32 = 0x3e;
/// B_AX_TX_ETH_TYPE_ERR_EN | TX_LLC_PRE_ERR | TX_NW_TYPE_ERR | TX_KSRCH_ERR (8852C only).
pub const MPDU_TX_IMR_CLR_8852C: u32 = 0x3c0;
pub const MPDU_TX_IMR_SET_V1: u32 = 0x36e;
pub const MPDU_RX_ERR_IMR: u32 = 0x9cf4;
/// B_AX_GETPKTID_ERR_INT_EN | MHDRLEN_ERR | RPT_ERR.
pub const MPDU_RX_IMR_CLR: u32 = 0xb;
pub const MPDU_RX_IMR_SET_V1: u32 = 0x8;
pub const STA_SCHEDULER_ERR_IMR: u32 = 0x9ef0;
/// B_AX_SEARCH_HANG_TIMEOUT_INT_EN | RPT_HANG_TIMEOUT | PLE_B_PKTID_ERR.
pub const STA_SCHEDULER_IMR_CLR: u32 = 0x7;
pub const STA_SCHEDULER_IMR_SET: u32 = 0x7;
pub const TXPKTCTL_B0_ERRFLAG_IMR: u32 = 0x9f78;
pub const TXPKTCTL_IMR_B0_CLR_V1: u32 = 0x0035_0f0f;
pub const TXPKTCTL_IMR_B0_SET_V1: u32 = 0x0035_0b03;
pub const TXPKTCTL_B1_ERRFLAG_IMR: u32 = 0x9fb8;
pub const TXPKTCTL_IMR_B1_CLR_V1: u32 = 0x0035_0f0f;
pub const TXPKTCTL_IMR_B1_SET_V1: u32 = 0x0035_0f03;
pub const WDE_ERR_IMR: u32 = 0x8c38;
pub const WDE_IMR_CLR_V1: u32 = 0x3f0f_f3ff;
pub const WDE_IMR_SET_V1: u32 = 0x3f0f_f3ff;
pub const PLE_ERR_IMR: u32 = 0x9038;
pub const PLE_IMR_CLR_V1: u32 = 0x3f0f_f3ff;
pub const PLE_IMR_SET_V1: u32 = 0x3f0f_f3ff;
pub const PKTIN_ERR_IMR: u32 = 0x9a20;
pub const PKTIN_GETPKTID_ERR_INT_EN: u32 = 1 << 0;
pub const HOST_DISPATCHER_ERR_IMR: u32 = 0x8850;
pub const HOST_DISP_IMR_CLR_V1: u32 = 0xffd7_ffff;
pub const HOST_DISP_IMR_SET_V1: u32 = 0x0c10_0060;
pub const CPU_DISPATCHER_ERR_IMR: u32 = 0x8854;
pub const CPU_DISP_IMR_CLR_V1: u32 = 0x7f7b_fffd;
pub const CPU_DISP_IMR_SET_V1: u32 = 0x3600_0060;
pub const OTHER_DISPATCHER_ERR_IMR: u32 = 0x8858;
pub const OTHER_DISP_IMR_CLR_V1: u32 = 0xffff_dfdf;
pub const OTHER_DISP_IMR_SET_V1: u32 = 0x303c_c000;
pub const CPUIO_ERR_IMR: u32 = 0x9840;
pub const CPUIO_IMR_CLR: u32 = 0x1111;
pub const CPUIO_IMR_SET: u32 = 0x1111;
pub const BBRPT_COM_ERR_IMR: u32 = 0x9608;
pub const BBRPT_COM_NULL_PLPKTID_ERR_INT_EN: u32 = 1 << 0;
pub const BBRPT_CHINFO_ERR_IMR: u32 = 0x9628;
pub const BBRPT_CHINFO_IMR_CLR: u32 = 0xff;
/// Linux spells this mask R_AX_BBRPT_CHINFO_IMR_SET_V1.
pub const BBRPT_CHINFO_IMR_SET_V1: u32 = 0xff;
pub const BBRPT_DFS_ERR_IMR: u32 = 0x9638;
pub const BBRPT_DFS_TO_ERR_INT_EN: u32 = 1 << 0;
pub const LA_ERRFLAG: u32 = 0x966c;
pub const LA_IMR_DATA_LOSS_ERR: u32 = 1 << 0;

// ---- CMAC0 error interrupt masks (enable_imr_ax, CMAC; rtw8852c_imr_info) ----
pub const SCHEDULE_ERR_IMR: u32 = 0xc3e8;
pub const FSM_TIMEOUT_ERR_INT_EN: u32 = 1 << 0;
pub const SORT_NON_IDLE_ERR_INT_EN: u32 = 1 << 1;
pub const PTCL_IMR0: u32 = 0xc6c0;
pub const PTCL_IMR_CLR_V1: u32 = 0x3;
pub const PTCL_IMR_SET_V1: u32 = 0x3;
pub const RX_ERR_FLAG_IMR: u32 = 0xc804;
pub const RX_ERR_IMR_CLR_V1: u32 = 0x7fff_ff06;
pub const RX_ERR_IMR_SET_V1: u32 = 0x7fff_ff06;
pub const TX_ERR_FLAG_IMR: u32 = 0xc870;
pub const TX_ERR_IMR_CLR_V1: u32 = 0xff00_c000;
pub const TX_ERR_IMR_SET_V1: u32 = 0xff00_c000;
pub const PHYINFO_ERR_IMR_V1: u32 = 0xccf8;
pub const PHYINFO_IMR_CLR_V1: u32 = 0x3f;
pub const PHYINFO_IMR_SET_V1: u32 = 0x3f;
pub const RX_ERR_IMR: u32 = 0xcef8;
pub const RMAC_IMR_CLR_V1: u32 = 0x3ff;
pub const RMAC_IMR_SET_V1: u32 = 0x3ff;
pub const TRXPTCL_ERROR_INDICA_MASK: u32 = 0xccbc;
pub const TMAC_IMR_CLR_V1: u32 = 0x1ff;
pub const TMAC_IMR_SET_V1: u32 = 0x17f;

// ---- Top-level error masks (err_imr_ctrl_ax) and release reports (set_host_rpr_ax) ----
pub const DMAC_ERR_IMR: u32 = 0x8520;
pub const DMAC_ERR_IMR_EN: u32 = 0xffff_ffff;
pub const CMAC_ERR_IMR: u32 = 0xc160;
pub const CMAC0_ERR_IMR_EN: u32 = 0xffff_ffff;
pub const WDRLS_CFG: u32 = 0x9408;
pub const WDRLS_MODE_MASK: u32 = 0x3;
/// RTW89_RPR_MODE_POH (core.h).
pub const RPR_MODE_POH: u32 = 0;
pub const RLSRPT0_CFG0: u32 = 0x9410;
pub const RLSRPT0_FLTR_MAP_MASK: u32 = 0xf << 24;
pub const RLSRPT0_CFG1: u32 = 0x9414;
pub const RLSRPT0_AGGNUM_MASK: u32 = 0xff;
pub const RLSRPT0_TO_MASK: u32 = 0xff << 16;
