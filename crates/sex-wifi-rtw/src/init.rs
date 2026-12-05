// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! MAC init after firmware ready: what Linux rtw89 `rtw89_mac_init` does for
//! the RTL8852CE over PCIe once its firmware reports "init ready" (where
//! `boot` stops). BB/RF enable (`rtw8852c_mac_enable_bb_rf`), DMAC/CMAC
//! function enables (`sys_init_ax`), then `trx_init_ax` for a single MAC in
//! the normal ("SCC") quota mode: packet memory sized for traffic, TX
//! preload, host flow control for every channel, station scheduler, MPDU
//! processor, security engine, CMAC0 (scheduler, address CAM, RX filter,
//! CCA/NAV, spatial reuse, TMAC, TRX protocol, RMAC, protocol), the DMAC and
//! CMAC0 error interrupt masks, release reports to the host, and the 8852C
//! static-RTS response-check clear.
//!
//! Each part is a `seq` table or, where Linux branches on what it reads, a
//! small function; `Init` runs them one bounded step at a time (waits return
//! `More`), and a stuck wait names its part and step. Not here yet: dual-MAC
//! (DBCC; this plan has no CMAC1 RX quota), and what follows trx_init in
//! `rtw89_mac_init` (feature init's BA CAM H2C, early H2Cs, offload config).

use crate::init_regs as i;
use crate::regs as r;
use crate::seq::{self, s, Op, Progress, Sequence, Step};
use crate::Mmio;

// ---- Normal-mode (RTW89_QTA_SCC) packet memory plan, rtw8852c_dle_mem_pcie ----

/// WDE: 64-byte pages, (linked, unlinked) = rtw89_mac_size.wde_size19.
pub const WDE_PAGES: (u32, u32) = (3328, 0);
pub const WDE_PAGE_BYTES: u32 = 64;
/// PLE: 128-byte pages, rtw89_mac_size.ple_size19.
pub const PLE_PAGES: (u32, u32) = (1904, 16);
pub const PLE_PAGE_BYTES: u32 = 128;
/// WDE quotas (min, max) for HIF, WCPU, packet in, CPU IO: wde_qt18 for both.
pub const WDE_QUOTA: [(u32, u32); 4] = [(3228, 3228), (60, 60), (0, 0), (40, 40)];
/// PLE quotas 0..11 (CMAC0 TX, CMAC1 TX, C2H, H2C, WCPU, MPDU, CMAC0 DMA,
/// CMAC1 DMA, BB report, WD release, CPU IO, TX report): min ple_qt46, max ple_qt47.
pub const PLE_QUOTA_MIN: [u32; 12] = [525, 0, 16, 20, 13, 13, 178, 0, 32, 62, 8, 16];
pub const PLE_QUOTA_MAX: [u32; 12] = [525, 0, 32, 20, 1034, 13, 1199, 0, 1053, 62, 160, 1037];
/// DLE_BOUND_UNIT (mac.h): the PLE starts this many bytes into the FIFO per unit.
pub const DLE_BOUND_UNIT: u32 = 8 * 1024;
const PLE_BOUND: u32 = (WDE_PAGES.0 + WDE_PAGES.1) * WDE_PAGE_BYTES / DLE_BOUND_UNIT;

// rtw89_mac_dle_init refuses a plan that does not fill the FIFO (8852C: no SCC reserve).
const _: () = assert!(
    WDE_PAGE_BYTES * (WDE_PAGES.0 + WDE_PAGES.1) + PLE_PAGE_BYTES * (PLE_PAGES.0 + PLE_PAGES.1) == crate::mac::FIFO_BYTES
);
// No CMAC1 DMA quota: rtw89_mac_is_qta_dbcc is false, DBCC stays off.
const _: () = assert!(PLE_QUOTA_MIN[7] == 0);

const fn quota(min: u32, max: u32) -> u32 {
    (min & i::QTA_MIN_SIZE_MASK) | ((max << 16) & i::QTA_MAX_SIZE_MASK)
}
const fn ple_quota(n: usize) -> u32 { quota(PLE_QUOTA_MIN[n], PLE_QUOTA_MAX[n]) }

// ---- Host flow control, rtw8852c_hfc_param_ini_pcie[RTW89_QTA_SCC] ----

/// Per DMA channel ACH0..7, B0MG, B0HI, B1MG, B1HI: (min pages, max pages, group 1).
pub const HFC_CH: [(u32, u32, bool); 12] = [
    (13, 1614, false), (13, 1614, false), (13, 1614, false), (13, 1614, false),
    (13, 1614, true), (13, 1614, true), (13, 1614, true), (13, 1614, true),
    (13, 1614, false), (13, 1614, false), (13, 1614, true), (13, 1614, true),
];
/// rtw8852c_hfc_pubcfg_pcie: group 0, group 1, public max, WP threshold.
pub const HFC_PUB: (u32, u32, u32, u32) = (1614, 1614, 3228, 0);
/// rtw89_mac_size.hfc_preccfg_pcie: CH0-11 pre-cost, H2C pre-cost, WP CH0-7,
/// WP CH8-11 pre-cost, then the four full conditions in the same order.
pub const HFC_PREC: (u32, u32, u32, u32) = (2, 40, 0, 0);
pub const HFC_FULL_COND: (u32, u32, u32, u32) = (1, 0, 0, 0);
/// RTW89_HCIFC_POH.
pub const HFC_MODE_POH: u32 = 0;

// hfc_ch_cfg_chk / hfc_pub_cfg_chk, checked at build time.
const _: () = {
    let mut ch = 0;
    while ch < 12 {
        assert!(HFC_CH[ch].0 == 0 || HFC_CH[ch].0 >= HFC_PREC.0);
        assert!(HFC_CH[ch].1 <= HFC_PUB.2);
        ch += 1;
    }
    assert!(HFC_PUB.0 + HFC_PUB.1 == HFC_PUB.2);
};

const fn hfc_ch(ch: usize) -> u32 {
    (HFC_CH[ch].0 & i::MIN_PG_MASK) | ((HFC_CH[ch].1 << 16) & i::MAX_PG_MASK) | if HFC_CH[ch].2 { i::GRP } else { 0 }
}

/// RX MPDU max length in 512-byte units (rmac_init_ax): CMAC0 RX quota
/// (PLE min CMAC0 DMA) capped at 127 pages, times the page size, capped at
/// 11454 + 512 bytes.
pub const RX_MPDU_MAX_LEN: u32 = {
    let qta = if PLE_QUOTA_MIN[6] < i::PLD_RLS_MAX_PG { PLE_QUOTA_MIN[6] } else { i::PLD_RLS_MAX_PG };
    let len = qta * PLE_PAGE_BYTES;
    (if len < i::RX_SPEC_MAX_LEN { len } else { i::RX_SPEC_MAX_LEN }) / i::RX_MAX_LEN_UNIT
};

/// rtw89_mac_check_mac_en(MAC_0, DMAC) / (MAC_0, CMAC).
const DMAC_ON: Op = Op::RequireSet(r::DMAC_FUNC_EN, i::MAC_FUNC_EN | i::DMAC_FUNC_EN_BIT);
const CMAC_ON: Op = Op::RequireSet(r::CMAC_FUNC_EN, i::CMAC_EN);

/// The 8852C value of R_AX_DMAC_FUNC_EN after sys_init (dmac_func_en_ax).
pub const DMAC_FUNC_8852C: u32 = i::MAC_FUNC_EN | i::DMAC_FUNC_EN_BIT | i::MAC_SEC_EN | i::DISPATCHER_EN
    | i::DLE_CPUIO_EN | i::PKT_IN_EN | i::DMAC_TBL_EN | i::PKT_BUF_EN | i::STA_SCH_EN | i::TXPKT_CTRL_EN
    | i::WD_RLS_EN | i::MPDU_PROC_EN | i::DMAC_CRPRT | i::H_AXIDMA_EN;
pub const DMAC_CLK_8852C: u32 = i::MAC_SEC_CLK_EN | i::DISPATCHER_CLK_EN | i::DLE_CPUIO_CLK_EN | i::PKT_IN_CLK_EN
    | i::STA_SCH_CLK_EN | i::TXPKT_CTRL_CLK_EN | i::WD_RLS_CLK_EN | i::BBRPT_CLK_EN;
pub const CMAC_FUNC: u32 = i::CMAC_EN | i::CMAC_TXEN | i::CMAC_RXEN | i::PHYINTF_EN | i::CMAC_DMA_EN
    | i::PTCLTOP_EN | i::SCHEDULER_EN | i::TMAC_EN | i::RMAC_EN | i::CMAC_CRPRT;
pub const CMAC_CK: u32 = i::CMAC_CKEN | i::PHYINTF_CKEN | i::CMAC_DMA_CKEN | i::PTCLTOP_CKEN
    | i::SCHEDULER_CKEN | i::TMAC_CKEN | i::RMAC_CKEN;

/// rtw8852c_mac_enable_bb_rf.
pub const ENABLE_BB_RF: &[Step] = &[
    s("bb reset release", Op::Set8(i::SYS_FUNC_EN, i::FEN_BBRSTB | i::FEN_BB_GLB_RSTN)),
    s("afe digital on", Op::Set(i::WLRF_CTRL, i::AFC_AFEDIG)),
    s("afe digital off", Op::Clear(i::WLRF_CTRL, i::AFC_AFEDIG)),
    s("afe digital on again", Op::Set(i::WLRF_CTRL, i::AFC_AFEDIG)),
    s("s0 ldo vsel", Op::Field(i::AFE_OFF_CTRL1, i::S0_LDO_VSEL_F_MASK, 1 << 21)),
    s("s1 ldo vsel", Op::Field(i::AFE_OFF_CTRL1, i::S1_LDO_VSEL_F_MASK, 1 << 24)),
    s("xtal0", Op::Xtal(i::XTAL0, 0x07, 0xff)),
    s("anapar wl", Op::Xtal(r::xtal::ANAPAR_WL, 0x6c, 0xff)),
    s("wl rfc s0", Op::Xtal(i::XTAL_SI_WL_RFC_S0, 0xc7, 0xff)),
    s("wl rfc s1", Op::Xtal(i::XTAL_SI_WL_RFC_S1, 0xc7, 0xff)),
    s("xtal3", Op::Xtal(i::XTAL3, 0x0d, 0xff)),
];

/// sys_init_ax: dmac_func_en_ax, cmac_func_en_ax(MAC_0, on); chip_func_en_ax
/// does nothing on the 8852C.
pub const SYS_INIT: &[Step] = &[
    s("dmac functions", Op::Write(r::DMAC_FUNC_EN, DMAC_FUNC_8852C)),
    s("dmac clocks", Op::Write(r::DMAC_CLK_EN, DMAC_CLK_8852C)),
    s("cmac0 clocks", Op::Set(i::CK_EN, CMAC_CK)),
    s("cmac0 functions", Op::Set(r::CMAC_FUNC_EN, CMAC_FUNC)),
];

/// rtw89_mac_dle_init(SCC): DLE off, clocks on, page plan, quotas, DLE on, ready.
pub const DLE_INIT: &[Step] = &[
    s("dle: dmac on", DMAC_ON),
    s("dle off", Op::Clear(r::DMAC_FUNC_EN, r::DLE_WDE_EN | r::DLE_PLE_EN)),
    s("dle clocks", Op::Set(r::DMAC_CLK_EN, r::DLE_WDE_CLK_EN | r::DLE_PLE_CLK_EN)),
    // Page select 64 B (0) / 128 B (1), start bound, linked page count.
    s("wde pages", Op::Field(r::WDE_PKTBUF_CFG, r::PKTBUF_CFG_MASK, WDE_PAGES.0 << 16)),
    s("ple pages", Op::Field(r::PLE_PKTBUF_CFG, r::PKTBUF_CFG_MASK, PLE_PAGES.0 << 16 | PLE_BOUND << 8 | 1)),
    s("wde quota hif", Op::Write(i::WDE_QTA0_CFG, quota(WDE_QUOTA[0].0, WDE_QUOTA[0].1))),
    s("wde quota wcpu", Op::Write(i::WDE_QTA1_CFG, quota(WDE_QUOTA[1].0, WDE_QUOTA[1].1))),
    s("wde quota pkt in", Op::Write(i::WDE_QTA3_CFG, quota(WDE_QUOTA[2].0, WDE_QUOTA[2].1))),
    s("wde quota cpu io", Op::Write(i::WDE_QTA4_CFG, quota(WDE_QUOTA[3].0, WDE_QUOTA[3].1))),
    s("ple quota cmac0 tx", Op::Write(i::PLE_QTA0_CFG, ple_quota(0))),
    s("ple quota cmac1 tx", Op::Write(i::PLE_QTA0_CFG + 4, ple_quota(1))),
    s("ple quota c2h", Op::Write(i::PLE_QTA0_CFG + 8, ple_quota(2))),
    s("ple quota h2c", Op::Write(i::PLE_QTA0_CFG + 12, ple_quota(3))),
    s("ple quota wcpu", Op::Write(i::PLE_QTA0_CFG + 16, ple_quota(4))),
    s("ple quota mpdu", Op::Write(i::PLE_QTA0_CFG + 20, ple_quota(5))),
    s("ple quota cmac0 dma", Op::Write(i::PLE_QTA0_CFG + 24, ple_quota(6))),
    s("ple quota cmac1 dma", Op::Write(i::PLE_QTA0_CFG + 28, ple_quota(7))),
    s("ple quota bb report", Op::Write(i::PLE_QTA0_CFG + 32, ple_quota(8))),
    s("ple quota wd release", Op::Write(i::PLE_QTA0_CFG + 36, ple_quota(9))),
    s("ple quota cpu io", Op::Write(i::PLE_QTA0_CFG + 40, ple_quota(10))),
    s("ple quota tx report", Op::Write(i::PLE_QTA0_CFG + 44, ple_quota(11))),
    s("dle on", Op::Set(r::DMAC_FUNC_EN, r::DLE_WDE_EN | r::DLE_PLE_EN)),
    s("wde ready", Op::WaitSet(r::WDE_INI_STATUS, r::DLE_INI_RDY, 2000)),
    s("ple ready", Op::WaitSet(r::PLE_INI_STATUS, r::DLE_INI_RDY, 2000)),
];

/// preload_init_set_ax(MAC_0): band-0 TX preload.
pub const PRELOAD_INIT: &[Step] = &[
    s("preload max size", Op::Field(i::TXPKTCTL_B0_PRELD_CFG0, i::B0_PRELD_USEMAXSZ_MASK,
        (i::PRELD_B0_ENT_NUM * i::PRELD_AMSDU_SIZE) << 16)),
    s("preload on", Op::Set(i::TXPKTCTL_B0_PRELD_CFG0, i::B0_PRELD_FEN)),
    s("preload next window", Op::Field(i::TXPKTCTL_B0_PRELD_CFG1, i::B0_PRELD_NXT_TXENDWIN_MASK, i::PRELD_NEXT_WND << 8)),
    s("preload min reserve", Op::Field(i::TXPKTCTL_B0_PRELD_CFG1, i::B0_PRELD_NXT_RSVMINSZ_MASK, i::PRELD_AMSDU_SIZE)),
];

macro_rules! hfc_ch_steps {
    ($($ch:literal $name:literal),*) => { [$(
        s("hfc: dmac on", DMAC_ON),
        s($name, Op::Write(i::ACH0_PAGE_CTRL + 4 * $ch, hfc_ch($ch))),
    )*] };
}
const HFC_CH_STEPS: [Step; 24] = hfc_ch_steps!(
    0 "hfc ach0", 1 "hfc ach1", 2 "hfc ach2", 3 "hfc ach3", 4 "hfc ach4", 5 "hfc ach5", 6 "hfc ach6",
    7 "hfc ach7", 8 "hfc b0mg", 9 "hfc b0hi", 10 "hfc b1mg", 11 "hfc b1hi"
);

/// rtw89_mac_hfc_init(reset, en, h2c_en) in the SCC mode: flow control off,
/// channel 0-11 pages, public pages, pre-costs and full conditions, back on.
pub const HFC_OFF: &[Step] = &[
    s("hfc: dmac on", DMAC_ON),
    s("hfc off", Op::Clear(r::HCI_FC_CTRL, r::HCI_FC_EN | r::HCI_FC_CH12_EN)),
];
pub const HFC_CHANNELS: &[Step] = &HFC_CH_STEPS;
pub const HFC_MIX: &[Step] = &[
    s("hfc pub: dmac on", DMAC_ON),
    s("hfc public groups", Op::Write(i::PUB_PAGE_CTRL1, HFC_PUB.0 | HFC_PUB.1 << 16)),
    s("hfc wp threshold", Op::Write(i::WP_PAGE_CTRL2, HFC_PUB.3)),
    s("hfc pre-cost", Op::Write(r::CH_PAGE_CTRL, (HFC_PREC.0 & i::PREC_PAGE_CH011_MASK) | ((HFC_PREC.1 << 16) & i::PREC_PAGE_CH12_MASK))),
    s("hfc public max", Op::Write(i::PUB_PAGE_CTRL2, HFC_PUB.2)),
    s("hfc wp pre-cost", Op::Write(i::WP_PAGE_CTRL1, HFC_PREC.2 | HFC_PREC.3 << 16)),
    s("hfc mode", Op::Field(r::HCI_FC_CTRL,
        i::HCI_FC_MODE_MASK | i::HCI_FC_WD_FULL_COND_MASK | r::HCI_FC_CH12_FULL_COND_MASK
            | i::HCI_FC_WP_CH07_FULL_COND_MASK | i::HCI_FC_WP_CH811_FULL_COND_MASK,
        HFC_MODE_POH << 1 | HFC_FULL_COND.0 << 4 | HFC_FULL_COND.1 << 10 | HFC_FULL_COND.2 << 6 | HFC_FULL_COND.3 << 8)),
    s("hfc on", Op::Set(r::HCI_FC_CTRL, r::HCI_FC_EN | r::HCI_FC_CH12_EN)),
    s("hfc settle", Op::Sleep(10)),
];

/// hfc_upd_mix_info / hfc_pub_info_chk: with flow control on, the chip's
/// public-page accounting must add up (group 0 used + group 1 used + public
/// available = public max). The error value is the sum it found.
pub fn hfc_pub_check(m: &mut dyn Mmio) -> Result<(), u32> {
    let f = m.read32(r::DMAC_FUNC_EN);
    if f & (i::MAC_FUNC_EN | i::DMAC_FUNC_EN_BIT) != i::MAC_FUNC_EN | i::DMAC_FUNC_EN_BIT { return Err(f); }
    let info1 = m.read32(i::PUB_PAGE_INFO1);
    let info2 = m.read32(i::PUB_PAGE_INFO2);
    let fc = m.read32(r::HCI_FC_CTRL);
    let max = m.read32(i::PUB_PAGE_CTRL2) & i::PG_MASK;
    let sum = (info1 & i::PG_MASK) + ((info1 >> 16) & i::PG_MASK) + (info2 & i::PG_MASK);
    if fc & r::HCI_FC_EN != 0 && sum != max { return Err(sum); }
    Ok(())
}

/// sta_sch_init_ax.
pub const STA_SCH_INIT: &[Step] = &[
    s("sta sch: dmac on", DMAC_ON),
    s("sta sch on", Op::Set8(i::SS_CTRL, i::SS_EN)),
    s("sta sch ready", Op::WaitSet(i::SS_CTRL, i::SS_INIT_DONE_1, i::TRXCFG_WAIT_US)),
    s("sta sch warm init", Op::Set(i::SS_CTRL, i::SS_WARM_INIT_FLG)),
    s("sta sch ss2f info off", Op::Clear(i::SS_CTRL, i::SS_NONEMPTY_SS2FINFO_EN)),
    s("ss2f path to wlcpu", Op::Field(i::SS2FINFO_PATH, i::SS_DEST_QUEUE_MASK, i::SS2F_PATH_WLCPU << 8)),
];

/// mpdu_proc_init_ax.
pub const MPDU_PROC_INIT: &[Step] = &[
    s("mpdu: dmac on", DMAC_ON),
    s("action forward", Op::Write(i::ACTION_FWD0, i::TRXCFG_MPDU_PROC_ACT_FRWD)),
    s("trigger forward", Op::Write(i::TF_FWD, i::TRXCFG_MPDU_PROC_TF_FRWD)),
    s("append fcs, icv err", Op::Set(i::MPDU_PROC, i::APPEND_FCS | i::A_ICV_ERR)),
    s("cut amsdu", Op::Write(i::CUT_AMSDU_CTRL, i::TRXCFG_MPDU_PROC_CUT_CTRL)),
];

/// sec_eng_init_ax (8852C over PCIe keeps TX partial mode as the chip has it).
pub const SEC_ENG_INIT: &[Step] = &[
    s("sec: dmac on", DMAC_ON),
    s("sec engine", Op::Set(i::SEC_ENG_CTRL, i::CLK_EN_CGCMP | i::CLK_EN_WAPI | i::CLK_EN_WEP_TKIP
        | i::SEC_TX_ENC | i::SEC_RX_DEC | i::MC_DEC | i::BC_DEC | i::UC_MGNT_DEC)),
    s("sec append icv mic", Op::Set(i::SEC_MPDU_PROC, i::APPEND_ICV | i::APPEND_MIC)),
    s("sec tx timeout", Op::Field(i::SEC_DEBUG1, i::TX_TIMEOUT_SEL_MASK, i::AX_TX_TO_VAL << 30)),
];

/// scheduler_init_ax(MAC_0), up to the pre-backoff (see `prebkf`).
pub const SCHEDULER_INIT: &[Step] = &[
    s("sch: cmac on", CMAC_ON),
    s("sifs mactxen t1", Op::Field(i::PREBKF_CFG_1, i::SIFS_MACTXEN_T1_MASK, i::SIFS_MACTXEN_T1_V1)),
    s("bt cca off", Op::Clear(i::CCA_CFG_0, i::BTCCA_EN)),
];

/// scheduler_init_ax, 8852C: the 24 us pre-backoff only without TX partial mode.
pub fn prebkf(m: &mut dyn Mmio) -> Result<(), u32> {
    if m.read32(i::SEC_ENG_CTRL) & i::TX_PARTIAL_MODE == 0 {
        let v = m.read32(i::PREBKF_CFG_0);
        m.write32(i::PREBKF_CFG_0, (v & !i::PREBKF_TIME_MASK) | i::SCH_PREBKF_24US);
    }
    Ok(())
}

/// addr_cam_init_ax, rx_fltr_init_ax, cca_ctrl_init_ax (+ _patch_dis_resp_chk),
/// nav_ctrl_init_ax, spatial_reuse_init_ax, tmac_init_ax, trxptcl_init_ax,
/// rmac_init_ax, cmac_com_init_ax, ptcl_init_ax (MAC_0, PCIe). cmac_dma_init_ax
/// does nothing on the 8852C.
pub const CMAC_INIT: &[Step] = &[
    s("addr cam: cmac on", CMAC_ON),
    s("addr cam clear", Op::Set(i::ADDR_CAM_CTRL, (0x7f << i::ADDR_CAM_RANGE_SHIFT) | i::ADDR_CAM_CLR | i::ADDR_CAM_EN)),
    s("addr cam cleared", Op::WaitClear(i::ADDR_CAM_CTRL, i::ADDR_CAM_CLR, i::TRXCFG_WAIT_US)),
    s("rx fltr: cmac on", CMAC_ON),
    s("mgnt to host", Op::Write(i::MGNT_FLTR, i::RX_FLTR_FRAME_TO_HOST)),
    s("ctrl to host", Op::Write(i::CTRL_FLTR, i::RX_FLTR_FRAME_TO_HOST)),
    s("data to host", Op::Write(i::DATA_FLTR, i::RX_FLTR_FRAME_TO_HOST)),
    s("rx filter", Op::Write(i::RX_FLTR_OPT, i::DEFAULT_AX_RX_FLTR)),
    s("plcp filter", Op::Write16(i::PLCP_HDR_FLTR, i::CCK_CRC_CHK | i::CCK_SIG_CHK | i::LSIG_PARITY_CHK_EN
        | i::SIGA_CRC_CHK | i::VHT_SU_SIGB_CRC_CHK | i::VHT_MU_SIGB_CRC_CHK | i::HE_SIGB_CRC_CHK)),
    s("cca: cmac on", CMAC_ON),
    s("cca control", Op::Field(i::CCA_CONTROL, CCA_SET | CCA_CLEAR, CCA_SET)),
    s("rsp chk nav", Op::Set(i::RSP_CHK_SIG, i::RSP_CHK_TXNAV | i::RSP_CHK_INTRA_NAV | i::RSP_CHK_BASIC_NAV)),
    s("rsp chk cca", Op::Set(i::TRXPTCL_RESP_0, i::RSP_CHK_SEC_CCA_80 | i::RSP_CHK_SEC_CCA_40
        | i::RSP_CHK_SEC_CCA_20 | i::RSP_CHK_BTCCA | i::RSP_CHK_EDCCA | i::RSP_CHK_CCA)),
    s("nav updates", Op::Set(i::WMAC_NAV_CTL, i::WMAC_PLCP_UP_NAV_EN | i::WMAC_TF_UP_NAV_EN | i::WMAC_NAV_UPPER_EN)),
    s("nav upper 25 ms", Op::Field(i::WMAC_NAV_CTL, i::WMAC_NAV_UPPER_MASK, i::NAV_25MS << 8)),
    s("sr: cmac on", CMAC_ON),
    s("spatial reuse off", Op::Clear8(i::RX_SR_CTRL, i::SR_EN)),
    s("plcp bssid source", Op::Set8(i::BSSID_SRC_CTRL, i::PLCP_SRC_EN)),
    s("tmac: cmac on", CMAC_ON),
    s("mac loopback off", Op::Clear(i::MAC_LOOPBACK, i::MACLBK_EN)),
    s("tcr underflow", Op::Field(i::TCR0, i::TCR_UDF_THSD_MASK, i::TCR_UDF_THSD << 16)),
    s("txd fifo high mcs", Op::Field(i::TXD_FIFO_CTRL, i::TXDFIFO_HIGH_MCS_THRE_MASK, i::TXDFIFO_HIGH_MCS_THRE << 12)),
    s("txd fifo low mcs", Op::Field(i::TXD_FIFO_CTRL, i::TXDFIFO_LOW_MCS_THRE_MASK, i::TXDFIFO_LOW_MCS_THRE << 8)),
    s("trxptcl: cmac on", CMAC_ON),
    s("spec sifs", Op::Field(i::TRXPTCL_RESP_0, i::WMAC_SPEC_SIFS_CCK_MASK | i::WMAC_SPEC_SIFS_OFDM_MASK,
        i::WMAC_SPEC_SIFS_CCK | i::WMAC_SPEC_SIFS_OFDM_52C << 8)),
    s("rx trigger fcs check", Op::Set(i::RXTRIG_TEST_USER_2, i::RXTRIG_FCSCHK_EN)),
    s("rrsr ref rate", Op::Field(i::TRXPTCL_RRSR_CTL_0, i::WMAC_RESP_REF_RATE_SEL, 0)),
    s("rrsr rsc", Op::Field(i::PTCL_RRSR1, i::RSC_MASK, 2 << 6)),
    s("rmac: cmac on", CMAC_ON),
    s("ba cam reset", Op::Field(i::RESPBA_CAM_CTRL, i::BACAM_RST_MASK, i::S_AX_BACAM_RST_ALL)),
    s("ba cam reset done", Op::WaitClearSoft(i::RESPBA_CAM_CTRL, i::BACAM_RST_MASK, 1000)),
    s("ba ssn select", Op::Set8(i::RESPBA_CAM_CTRL, i::SSN_SEL)),
    s("rx deadlock timeouts", Op::Field16(i::DLK_PROTECT_CTL, i::RX_DLK_DATA_TIME_MASK | i::RX_DLK_CCA_TIME_MASK,
        i::TRXCFG_RMAC_DATA_TO << 4 | i::TRXCFG_RMAC_CCA_TO << 8)),
    s("rx channel", Op::Field8(i::RCR, i::CH_EN_MASK, 0x1)),
    s("rx mpdu max len", Op::Field(i::RX_FLTR_OPT, i::RX_MPDU_MAX_LEN_MASK, RX_MPDU_MAX_LEN << 16)),
    s("vht su sigb check off", Op::Clear8(i::PLCP_HDR_FLTR, i::VHT_SU_SIGB_CRC_CHK as u8)),
    s("cmac com: cmac on", CMAC_ON),
    s("tx sub carrier", Op::Field(i::TX_SUB_CARRIER_VALUE, i::TXSC_ALL_MASK, 0)),
    s("ptcl: cmac on", CMAC_ON),
    s("hw cts2self", Op::Field(i::SIFS_SETTING,
        i::HW_CTS2SELF_PKT_LEN_TH_MASK | i::HW_CTS2SELF_PKT_LEN_TH_TWW_MASK | i::HW_CTS2SELF_EN,
        i::S_AX_CTS2S_TH_1K << 24 | i::S_AX_CTS2S_TH_SEC_256B << 18 | i::HW_CTS2SELF_EN)),
    s("ptcl tx arb timeout", Op::Field(i::PTCL_FSM_MON, i::PTCL_TX_ARB_TO_THR_MASK | i::PTCL_TX_ARB_TO_MODE, i::S_AX_PTCL_TO_2MS)),
    s("cmac tx mode", Op::Set8(i::PTCL_COMMON_SETTING_0, i::CMAC_TX_MODE_0 | i::CMAC_TX_MODE_1)),
    s("ptcl trigger ss off", Op::Clear8(i::PTCL_COMMON_SETTING_0,
        i::PTCL_TRIGGER_SS_EN_0 | i::PTCL_TRIGGER_SS_EN_1 | i::PTCL_TRIGGER_SS_EN_UL)),
    s("ptcl report to wlcpu", Op::Field8(i::PTCLRPT_FULL_HDL, i::SPE_RPT_PATH_MASK, i::FWD_TO_WLCPU << 4)),
];

/// cca_ctrl_init_ax: checks turned on / off in R_AX_CCA_CONTROL.
pub const CCA_SET: u32 = i::TB_CHK_BASIC_NAV | i::TB_CHK_BTCCA | i::TB_CHK_EDCCA | i::TB_CHK_CCA_P20
    | i::SIFS_CHK_BTCCA | i::SIFS_CHK_CCA_P20 | i::CTN_CHK_INTRA_NAV | i::CTN_CHK_BASIC_NAV | i::CTN_CHK_BTCCA
    | i::CTN_CHK_EDCCA | i::CTN_CHK_CCA_S80 | i::CTN_CHK_CCA_S40 | i::CTN_CHK_CCA_S20 | i::CTN_CHK_CCA_P20;
pub const CCA_CLEAR: u32 = i::TB_CHK_TX_NAV | i::TB_CHK_CCA_S80 | i::TB_CHK_CCA_S40 | i::TB_CHK_CCA_S20
    | i::SIFS_CHK_CCA_S80 | i::SIFS_CHK_CCA_S40 | i::SIFS_CHK_CCA_S20 | i::CTN_CHK_TXNAV | i::SIFS_CHK_EDCCA;

/// enable_imr_ax(MAC_0, DMAC) with rtw8852c_imr_info.
pub const DMAC_IMR: &[Step] = &[
    s("dmac imr: dmac on", DMAC_ON),
    s("wdrls imr clear", Op::Clear(i::WDRLS_ERR_IMR, i::WDRLS_IMR_EN_CLR)),
    s("wdrls imr set", Op::Set(i::WDRLS_ERR_IMR, i::WDRLS_IMR_SET_V1)),
    s("wsec imr set", Op::Set(i::SEC_ERROR_FLAG_IMR, i::SEC_HANG_IMR)),
    s("mpdu tx imr clear", Op::Clear(i::MPDU_TX_ERR_IMR, i::MPDU_TX_IMR_CLR)),
    s("mpdu tx imr clear 8852c", Op::Clear(i::MPDU_TX_ERR_IMR, i::MPDU_TX_IMR_CLR_8852C)),
    s("mpdu tx imr set", Op::Set(i::MPDU_TX_ERR_IMR, i::MPDU_TX_IMR_SET_V1)),
    s("mpdu rx imr clear", Op::Clear(i::MPDU_RX_ERR_IMR, i::MPDU_RX_IMR_CLR)),
    s("mpdu rx imr set", Op::Set(i::MPDU_RX_ERR_IMR, i::MPDU_RX_IMR_SET_V1)),
    s("sta sch imr clear", Op::Clear(i::STA_SCHEDULER_ERR_IMR, i::STA_SCHEDULER_IMR_CLR)),
    s("sta sch imr set", Op::Set(i::STA_SCHEDULER_ERR_IMR, i::STA_SCHEDULER_IMR_SET)),
    s("txpktctl b0 imr clear", Op::Clear(i::TXPKTCTL_B0_ERRFLAG_IMR, i::TXPKTCTL_IMR_B0_CLR_V1)),
    s("txpktctl b0 imr set", Op::Set(i::TXPKTCTL_B0_ERRFLAG_IMR, i::TXPKTCTL_IMR_B0_SET_V1)),
    s("txpktctl b1 imr clear", Op::Clear(i::TXPKTCTL_B1_ERRFLAG_IMR, i::TXPKTCTL_IMR_B1_CLR_V1)),
    s("txpktctl b1 imr set", Op::Set(i::TXPKTCTL_B1_ERRFLAG_IMR, i::TXPKTCTL_IMR_B1_SET_V1)),
    s("wde imr clear", Op::Clear(i::WDE_ERR_IMR, i::WDE_IMR_CLR_V1)),
    s("wde imr set", Op::Set(i::WDE_ERR_IMR, i::WDE_IMR_SET_V1)),
    s("ple imr clear", Op::Clear(i::PLE_ERR_IMR, i::PLE_IMR_CLR_V1)),
    s("ple imr set", Op::Set(i::PLE_ERR_IMR, i::PLE_IMR_SET_V1)),
    s("pktin imr set", Op::Set(i::PKTIN_ERR_IMR, i::PKTIN_GETPKTID_ERR_INT_EN)),
    s("host disp imr clear", Op::Clear(i::HOST_DISPATCHER_ERR_IMR, i::HOST_DISP_IMR_CLR_V1)),
    s("host disp imr set", Op::Set(i::HOST_DISPATCHER_ERR_IMR, i::HOST_DISP_IMR_SET_V1)),
    s("cpu disp imr clear", Op::Clear(i::CPU_DISPATCHER_ERR_IMR, i::CPU_DISP_IMR_CLR_V1)),
    s("cpu disp imr set", Op::Set(i::CPU_DISPATCHER_ERR_IMR, i::CPU_DISP_IMR_SET_V1)),
    s("other disp imr clear", Op::Clear(i::OTHER_DISPATCHER_ERR_IMR, i::OTHER_DISP_IMR_CLR_V1)),
    s("other disp imr set", Op::Set(i::OTHER_DISPATCHER_ERR_IMR, i::OTHER_DISP_IMR_SET_V1)),
    s("cpuio imr clear", Op::Clear(i::CPUIO_ERR_IMR, i::CPUIO_IMR_CLR)),
    s("cpuio imr set", Op::Set(i::CPUIO_ERR_IMR, i::CPUIO_IMR_SET)),
    s("bbrpt com imr set", Op::Set(i::BBRPT_COM_ERR_IMR, i::BBRPT_COM_NULL_PLPKTID_ERR_INT_EN)),
    s("bbrpt chinfo imr clear", Op::Clear(i::BBRPT_CHINFO_ERR_IMR, i::BBRPT_CHINFO_IMR_CLR)),
    s("bbrpt chinfo imr set", Op::Set(i::BBRPT_CHINFO_ERR_IMR, i::BBRPT_CHINFO_IMR_SET_V1)),
    s("bbrpt dfs imr set", Op::Set(i::BBRPT_DFS_ERR_IMR, i::BBRPT_DFS_TO_ERR_INT_EN)),
    s("la imr set", Op::Set(i::LA_ERRFLAG, i::LA_IMR_DATA_LOSS_ERR)),
];

/// enable_imr_ax(MAC_0, CMAC) with rtw8852c_imr_info.
pub const CMAC_IMR: &[Step] = &[
    s("cmac imr: cmac on", CMAC_ON),
    s("scheduler imr clear", Op::Clear(i::SCHEDULE_ERR_IMR, i::SORT_NON_IDLE_ERR_INT_EN | i::FSM_TIMEOUT_ERR_INT_EN)),
    s("scheduler imr set", Op::Set(i::SCHEDULE_ERR_IMR, i::FSM_TIMEOUT_ERR_INT_EN)),
    s("ptcl imr clear", Op::Clear(i::PTCL_IMR0, i::PTCL_IMR_CLR_V1)),
    s("ptcl imr set", Op::Set(i::PTCL_IMR0, i::PTCL_IMR_SET_V1)),
    s("cdma rx imr clear", Op::Clear(i::RX_ERR_FLAG_IMR, i::RX_ERR_IMR_CLR_V1)),
    s("cdma rx imr set", Op::Set(i::RX_ERR_FLAG_IMR, i::RX_ERR_IMR_SET_V1)),
    s("cdma tx imr clear", Op::Clear(i::TX_ERR_FLAG_IMR, i::TX_ERR_IMR_CLR_V1)),
    s("cdma tx imr set", Op::Set(i::TX_ERR_FLAG_IMR, i::TX_ERR_IMR_SET_V1)),
    s("phy intf imr clear", Op::Clear(i::PHYINFO_ERR_IMR_V1, i::PHYINFO_IMR_CLR_V1)),
    s("phy intf imr set", Op::Set(i::PHYINFO_ERR_IMR_V1, i::PHYINFO_IMR_SET_V1)),
    s("rmac imr clear", Op::Clear(i::RX_ERR_IMR, i::RMAC_IMR_CLR_V1)),
    s("rmac imr set", Op::Set(i::RX_ERR_IMR, i::RMAC_IMR_SET_V1)),
    s("tmac imr clear", Op::Clear(i::TRXPTCL_ERROR_INDICA_MASK, i::TMAC_IMR_CLR_V1)),
    s("tmac imr set", Op::Set(i::TRXPTCL_ERROR_INDICA_MASK, i::TMAC_IMR_SET_V1)),
];

/// err_imr_ctrl_ax(true) (no CMAC1 RX quota: its mask is left alone),
/// set_host_rpr_ax (PCIe), and the 8852C static-RTS check clear.
pub const TRX_TAIL: &[Step] = &[
    s("dmac err imr", Op::Write(i::DMAC_ERR_IMR, i::DMAC_ERR_IMR_EN)),
    s("cmac0 err imr", Op::Write(i::CMAC_ERR_IMR, i::CMAC0_ERR_IMR_EN)),
    s("release report mode poh", Op::Field(i::WDRLS_CFG, i::WDRLS_MODE_MASK, i::RPR_MODE_POH)),
    s("release report filter", Op::Set(i::RLSRPT0_CFG0, i::RLSRPT0_FLTR_MAP_MASK)),
    s("release report aggregation", Op::Field(i::RLSRPT0_CFG1, i::RLSRPT0_AGGNUM_MASK, 30)),
    s("release report timeout", Op::Field(i::RLSRPT0_CFG1, i::RLSRPT0_TO_MASK, 255 << 16)),
    s("static rts serv bw check off", Op::Clear(i::RSP_CHK_SIG, i::RSP_STATIC_RTS_CHK_SERV_BW_EN)),
];

/// One part of the init: a step table, or a function where Linux decides on
/// what it reads (a function runs in one call and never waits).
#[derive(Clone, Copy)]
pub enum Work {
    Steps(&'static [Step]),
    Run(fn(&mut dyn Mmio) -> Result<(), u32>),
}

#[derive(Clone, Copy)]
pub struct Part {
    pub name: &'static str,
    pub work: Work,
}

const fn part(name: &'static str, steps: &'static [Step]) -> Part { Part { name, work: Work::Steps(steps) } }

/// The whole init, in Linux's order.
pub const PARTS: &[Part] = &[
    part("enable bb rf", ENABLE_BB_RF),
    part("sys init", SYS_INIT),
    part("dle init", DLE_INIT),
    part("preload init", PRELOAD_INIT),
    part("hfc off", HFC_OFF),
    part("hfc channels", HFC_CHANNELS),
    part("hfc mix", HFC_MIX),
    Part { name: "hfc public pages", work: Work::Run(hfc_pub_check) },
    part("sta sch init", STA_SCH_INIT),
    part("mpdu proc init", MPDU_PROC_INIT),
    part("sec eng init", SEC_ENG_INIT),
    part("scheduler init", SCHEDULER_INIT),
    Part { name: "scheduler prebkf", work: Work::Run(prebkf) },
    part("cmac init", CMAC_INIT),
    part("dmac imr", DMAC_IMR),
    part("cmac imr", CMAC_IMR),
    part("trx tail", TRX_TAIL),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A register step failed: the part, and the step with its failure.
    Step(&'static str, seq::Error),
    /// A check function refused what it read (the value it found).
    Check(&'static str, u32),
}

/// Runs `PARTS` against the chip.
pub struct Init {
    part: usize,
    seq: Option<Sequence>,
    pub polls: u32,
    /// Waits Linux only warns about that ran out (e.g. the BA CAM reset).
    pub soft_timeouts: u32,
    pub last_soft_timeout: Option<&'static str>,
}

impl Default for Init {
    fn default() -> Self { Self::new() }
}

impl Init {
    pub fn new() -> Self { Self { part: 0, seq: None, polls: 0, soft_timeouts: 0, last_soft_timeout: None } }

    pub fn done(&self) -> bool { self.part >= PARTS.len() }

    /// The part being run, for a log line.
    pub fn current(&self) -> Option<&'static str> { PARTS.get(self.part).map(|p| p.name) }

    /// Runs until the next wait. `Ok(Progress::Done)` once the MAC is set up.
    pub fn advance(&mut self, m: &mut impl Mmio, now_us: u64) -> Result<Progress, Error> {
        while let Some(p) = PARTS.get(self.part) {
            match p.work {
                Work::Steps(steps) => {
                    let mut seq = self.seq.take().unwrap_or_else(|| Sequence::new(steps));
                    match seq.advance(m, now_us) {
                        Ok(Progress::More { wait_us }) => { self.seq = Some(seq); return Ok(Progress::More { wait_us }); }
                        Ok(Progress::Done) => {
                            self.polls += seq.polls;
                            self.soft_timeouts += seq.soft_timeouts;
                            if seq.last_soft_timeout.is_some() { self.last_soft_timeout = seq.last_soft_timeout; }
                        }
                        Err(e) => { self.seq = Some(seq); return Err(Error::Step(p.name, e)); }
                    }
                }
                Work::Run(f) => f(&mut *m).map_err(|v| Error::Check(p.name, v))?,
            }
            self.part += 1;
        }
        Ok(Progress::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_plan_values() {
        assert_eq!(PLE_BOUND, 26);
        assert_eq!(RX_MPDU_MAX_LEN, 23);
        assert_eq!(DMAC_FUNC_8852C, 0xfb7d_4000);
        assert_eq!(DMAC_CLK_8852C, 0x0b1f_0000);
        assert_eq!(CMAC_FUNC, 0xf000_003f);
        assert_eq!(CMAC_CK, 0x4000_003f);
        assert_eq!(hfc_ch(0), 13 | 1614 << 16);
        assert_eq!(hfc_ch(4), 13 | 1614 << 16 | 1 << 31);
    }
}
