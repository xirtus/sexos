// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Adding the interface: what Linux rtw89 does in `rtw89_ops_add_interface`
//! (`__rtw89_ops_add_iface_link` -> `rtw89_mac_add_vif` ->
//! `rtw89_mac_vif_init`) for a station on an 802.11ax chip, in its order:
//!
//! 1. `rtw89_mac_port_update`: the port's registers (function switch when
//!    the port was running, reports off, network type, beacon protection,
//!    BSSID filter, TSF update, beacon TX, beacon interval, high-queue
//!    window / DTIM / drop, TBTT setup / hold / mask / early / aggregation,
//!    BSS colour, MBSSID, port on, beacon early, beacon AID).
//! 2. `rtw89_mac_dmac_tbl_init`, `rtw89_mac_cmac_tbl_init`: the MAC id's
//!    DMAC and CMAC control table entries, through the indirect window.
//! 3. Host commands: MAC id unpause, role maintain (create), join info
//!    (disconnected), address CAM (with its BSSID CAM entry), CMAC control
//!    table defaults. (The 8852C has no "default DMAC table" command.)
//!
//! The payloads are built byte for byte as the Linux structs lay them out;
//! `AddInterface` runs it all over a `link::Link` one bounded step per call.

use crate::h2c::{self, Header, HEADER_BYTES};
use crate::hostif_regs as h;
use crate::link::{Link, LinkError, RING_POLL_US};
use crate::pcie::Dma;
use crate::seq::{self, s, Op, Progress, Sequence};
use crate::Mmio;

/// enum rtw89_wifi_role (numbered implicitly in Linux core.h: NONE 0,
/// STATION 1), enum rtw89_self_role (CLIENT 0), enum rtw89_upd_mode
/// (CREATE 0, REMOVE 1), enum rtw89_addr_msk_sel (NO_MSK 0).
pub const WIFI_ROLE_STATION: u8 = 1;
pub const SELF_ROLE_CLIENT: u8 = 0;
pub const ROLE_CREATE: u8 = 0;
pub const ROLE_REMOVE: u8 = 1;
/// Linux mac.c: BCN_INTERVAL, BCN_ERLY_DEF, BCN_SETUP_DEF, BCN_HOLD_DEF,
/// BCN_MASK_DEF, TBTT_ERLY_DEF, TBTT_AGG_DEF, BCN_ERLY_SET_DLY (10 * 2).
pub const BCN_INTERVAL: u32 = 100;
pub const BCN_ERLY_DEF: u32 = 160;
pub const BCN_SETUP_DEF: u32 = 2;
pub const BCN_HOLD_DEF: u32 = 200;
pub const BCN_MASK_DEF: u32 = 0;
pub const TBTT_ERLY_DEF: u16 = 5;
pub const TBTT_AGG_DEF: u16 = 1;
pub const BCN_ERLY_SET_DLY: u32 = 20;
/// Linux fw.c: H2C_CMC_TBL_LEN.
pub const CMC_TBL_LEN: usize = 68;
/// sizeof(struct rtw89_fw_macid_pause_grp), rtw89_h2c_role_maintain,
/// rtw89_h2c_join, rtw89_h2c_addr_cam_v0.
pub const MACID_PAUSE_LEN: usize = 32;
pub const ROLE_MAINTAIN_LEN: usize = 4;
pub const JOIN_INFO_LEN: usize = 4;
pub const ADDR_CAM_LEN: usize = 60;

const fn put(value: u32, mask: u32) -> u32 { (value << mask.trailing_zeros()) & mask }

/// What Linux keeps in `struct rtw89_vif_link` (and its address / BSSID CAM
/// entries) that the interface commands read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vif {
    pub mac_id: u8,
    pub port: u8,
    /// MAC band (`mac_idx`) and PHY (`phy_idx`); 0 without DBCC.
    pub mac_idx: u8,
    pub phy_idx: u8,
    pub mac_addr: [u8; 6],
    /// All zero until an association sets it.
    pub bssid: [u8; 6],
    pub net_type: u8,
    pub self_role: u8,
    pub wifi_role: u8,
    pub wmm: u8,
    /// The AP supports HE trigger frames (set at association).
    pub trigger: bool,
    pub bss_color: u8,
    /// `rtw89_cam_init`: the entries taken from the address and BSSID CAMs.
    pub addr_cam_idx: u8,
    pub bssid_cam_idx: u8,
}

impl Vif {
    /// The first interface, a station that is not associated yet:
    /// `rtw89_ops_add_interface` gives it MAC id 0 and port 0 (the first
    /// free ones), `rtw89_vif_type_mapping(.., false)` the roles,
    /// `rtw89_cam_init` address CAM entry 0 and BSSID CAM entry 0.
    pub const fn station(mac_addr: [u8; 6]) -> Self {
        Self { mac_id: 0, port: 0, mac_idx: 0, phy_idx: 0, mac_addr, bssid: [0; 6],
            net_type: h::RTW89_NET_TYPE_NO_LINK as u8, self_role: SELF_ROLE_CLIENT, wifi_role: WIFI_ROLE_STATION,
            wmm: 0, trigger: false, bss_color: 0, addr_cam_idx: 0, bssid_cam_idx: 0 }
    }
}

fn words<const W: usize, const N: usize>(w: [u32; W]) -> [u8; N] {
    let mut b = [0u8; N];
    for (i, x) in w.iter().enumerate() { b[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes()); }
    b
}

/// struct rtw89_fw_macid_pause_grp for one MAC id
/// (`rtw89_mac_set_macid_pause` -> `rtw89_fw_h2c_macid_pause`; none of the
/// 8852C firmwares has the MACID_PAUSE_SLEEP feature): four words of pause
/// bits, then four words saying which bits to change.
pub fn macid_pause_payload(mac_id: u8, pause: bool) -> [u8; MACID_PAUSE_LEN] {
    let (sh, grp) = (mac_id & 0x1f, (mac_id >> 5) as usize);
    let mut w = [0u32; 8];
    w[4 + grp] = 1 << sh;
    if pause { w[grp] = 1 << sh; }
    words(w)
}

/// MAC / FW_OFLD / MACID_PAUSE, receive ack.
pub fn macid_pause_packet(mac_id: u8, pause: bool, seq: u8) -> [u8; HEADER_BYTES + MACID_PAUSE_LEN] {
    h2c::packet(Header::command(h::H2C_CAT_MAC as u8, h::H2C_CL_MAC_FW_OFLD as u8, h::H2C_FUNC_MAC_MACID_PAUSE as u8, seq, true, false),
        macid_pause_payload(mac_id, pause))
}

/// struct rtw89_h2c_role_maintain (`rtw89_fw_h2c_role_maintain` for the
/// interface itself, not a peer).
pub fn role_maintain_payload(v: &Vif, upd_mode: u8) -> [u8; ROLE_MAINTAIN_LEN] {
    (put(v.mac_id as u32, h::RTW89_H2C_ROLE_MAINTAIN_W0_MACID)
        | put(v.self_role as u32, h::RTW89_H2C_ROLE_MAINTAIN_W0_SELF_ROLE)
        | put(upd_mode as u32, h::RTW89_H2C_ROLE_MAINTAIN_W0_UPD_MODE)
        | put(v.wifi_role as u32, h::RTW89_H2C_ROLE_MAINTAIN_W0_WIFI_ROLE)
        | put(v.mac_idx as u32, h::RTW89_H2C_ROLE_MAINTAIN_W0_BAND)
        | put(v.port as u32, h::RTW89_H2C_ROLE_MAINTAIN_W0_PORT)).to_le_bytes()
}

/// MAC / MEDIA_RPT / FWROLE_MAINTAIN, done ack.
pub fn role_maintain_packet(v: &Vif, upd_mode: u8, seq: u8) -> [u8; HEADER_BYTES + ROLE_MAINTAIN_LEN] {
    h2c::packet(Header::command(h::H2C_CAT_MAC as u8, h::H2C_CL_MAC_MEDIA_RPT as u8, h::H2C_FUNC_MAC_FWROLE_MAINTAIN as u8, seq, false, true),
        role_maintain_payload(v, upd_mode))
}

/// struct rtw89_h2c_join (`rtw89_fw_h2c_join_info` on an 802.11ax chip, for
/// the interface itself). `dis_conn` is the OP bit: 1 = not connected.
pub fn join_info_payload(v: &Vif, dis_conn: bool) -> [u8; JOIN_INFO_LEN] {
    (put(v.mac_id as u32, h::RTW89_H2C_JOININFO_W0_MACID)
        | put(dis_conn as u32, h::RTW89_H2C_JOININFO_W0_OP)
        | put(v.mac_idx as u32, h::RTW89_H2C_JOININFO_W0_BAND)
        | put(v.wmm as u32, h::RTW89_H2C_JOININFO_W0_WMM)
        | put(v.trigger as u32, h::RTW89_H2C_JOININFO_W0_TGR)
        | put(v.port as u32, h::RTW89_H2C_JOININFO_W0_PORT_ID)
        | put(v.net_type as u32, h::RTW89_H2C_JOININFO_W0_NET_TYPE)
        | put(v.wifi_role as u32, h::RTW89_H2C_JOININFO_W0_WIFI_ROLE)
        | put(v.self_role as u32, h::RTW89_H2C_JOININFO_W0_SELF_ROLE)).to_le_bytes()
}

/// MAC / MEDIA_RPT / JOININFO, done ack.
pub fn join_info_packet(v: &Vif, dis_conn: bool, seq: u8) -> [u8; HEADER_BYTES + JOIN_INFO_LEN] {
    h2c::packet(Header::command(h::H2C_CAT_MAC as u8, h::H2C_CL_MAC_MEDIA_RPT as u8, h::H2C_FUNC_MAC_JOININFO as u8, seq, false, true),
        join_info_payload(v, dis_conn))
}

/// rtw89_cam_addr_hash from byte 0: the XOR of the six address bytes.
pub fn addr_hash(a: &[u8; 6]) -> u8 { a.iter().fold(0, |x, b| x ^ b) }

/// struct rtw89_h2c_addr_cam_v0 (`rtw89_fw_h2c_cam` on an 802.11ax chip:
/// `rtw89_cam_fill_addr_cam_info` and `rtw89_cam_fill_bssid_cam_info`) for
/// an interface as `rtw89_cam_init` leaves its entries: a valid short
/// address CAM entry with no address mask, no keys, security mode "normal";
/// a valid BSSID CAM entry matching all six bytes. Without an association:
/// no AID, the peer address is the BSSID.
pub fn addr_cam_payload(v: &Vif) -> [u8; ADDR_CAM_LEN] {
    let (sma, tma) = (&v.mac_addr, &v.bssid);
    let mut w = [0u32; 15];
    w[1] = put(v.addr_cam_idx as u32, h::ADDR_CAM_W1_IDX) | put(0, h::ADDR_CAM_W1_OFFSET)
        | put(h::ADDR_CAM_ENT_SHORT_SIZE, h::ADDR_CAM_W1_LEN);
    w[2] = put(1, h::ADDR_CAM_W2_VALID) | put(v.net_type as u32, h::ADDR_CAM_W2_NET_TYPE)
        | put(0, h::ADDR_CAM_W2_BCN_HIT_COND) | put(0, h::ADDR_CAM_W2_HIT_RULE)
        | put(v.phy_idx as u32, h::ADDR_CAM_W2_BB_SEL) | put(0, h::ADDR_CAM_W2_ADDR_MASK)
        | put(0, h::ADDR_CAM_W2_MASK_SEL) | put(addr_hash(sma) as u32, h::ADDR_CAM_W2_SMA_HASH)
        | put(addr_hash(tma) as u32, h::ADDR_CAM_W2_TMA_HASH);
    w[3] = put(v.bssid_cam_idx as u32, h::ADDR_CAM_W3_BSSID_CAM_IDX);
    w[4] = put(sma[0] as u32, h::ADDR_CAM_W4_SMA0) | put(sma[1] as u32, h::ADDR_CAM_W4_SMA1)
        | put(sma[2] as u32, h::ADDR_CAM_W4_SMA2) | put(sma[3] as u32, h::ADDR_CAM_W4_SMA3);
    w[5] = put(sma[4] as u32, h::ADDR_CAM_W5_SMA4) | put(sma[5] as u32, h::ADDR_CAM_W5_SMA5)
        | put(tma[0] as u32, h::ADDR_CAM_W5_TMA0) | put(tma[1] as u32, h::ADDR_CAM_W5_TMA1);
    w[6] = put(tma[2] as u32, h::ADDR_CAM_W6_TMA2) | put(tma[3] as u32, h::ADDR_CAM_W6_TMA3)
        | put(tma[4] as u32, h::ADDR_CAM_W6_TMA4) | put(tma[5] as u32, h::ADDR_CAM_W6_TMA5);
    w[8] = put(v.port as u32, h::ADDR_CAM_W8_PORT_INT) | put(v.port as u32, h::ADDR_CAM_W8_TSF_SYNC)
        | put(v.trigger as u32, h::ADDR_CAM_W8_TF_TRS) | put(0, h::ADDR_CAM_W8_LSIG_TXOP)
        | put(0, h::ADDR_CAM_W8_TGT_IND) | put(0, h::ADDR_CAM_W8_FRM_TGT_IND)
        | put(v.mac_id as u32, h::ADDR_CAM_W8_MACID);
    w[9] = put(h::RTW89_ADDR_CAM_SEC_NORMAL, h::ADDR_CAM_W9_SEC_ENT_MODE);
    w[12] = put(v.bssid_cam_idx as u32, h::ADDR_CAM_W12_BSSID_IDX) | put(0, h::ADDR_CAM_W12_BSSID_OFFSET)
        | put(h::BSSID_CAM_ENT_SIZE, h::ADDR_CAM_W12_BSSID_LEN);
    w[13] = put(1, h::ADDR_CAM_W13_BSSID_VALID) | put(h::RTW89_BSSID_MATCH_ALL, h::ADDR_CAM_W13_BSSID_MASK)
        | put(v.phy_idx as u32, h::ADDR_CAM_W13_BSSID_BB_SEL) | put(v.bss_color as u32, h::ADDR_CAM_W13_BSSID_BSS_COLOR)
        | put(tma[0] as u32, h::ADDR_CAM_W13_BSSID_BSSID0) | put(tma[1] as u32, h::ADDR_CAM_W13_BSSID_BSSID1);
    w[14] = put(tma[2] as u32, h::ADDR_CAM_W14_BSSID_BSSID2) | put(tma[3] as u32, h::ADDR_CAM_W14_BSSID_BSSID3)
        | put(tma[4] as u32, h::ADDR_CAM_W14_BSSID_BSSID4) | put(tma[5] as u32, h::ADDR_CAM_W14_BSSID_BSSID5);
    words(w)
}

/// MAC / ADDR_CAM_UPDATE / ADDR_CAM_UPD, done ack.
pub fn addr_cam_packet(v: &Vif, seq: u8) -> [u8; HEADER_BYTES + ADDR_CAM_LEN] {
    h2c::packet(Header::command(h::H2C_CAT_MAC as u8, h::H2C_CL_MAC_ADDR_CAM_UPDATE as u8, h::H2C_FUNC_MAC_ADDR_CAM_UPD as u8, seq, false, true),
        addr_cam_payload(v))
}

/// The CMAC control table defaults of `rtw89_fw_h2c_default_cmac_tbl` on
/// the 8852C (function CCTLINFO_UD_V1, so the TX path and antenna fields
/// are not touched; PCIe has no TX reports, so "management queue report"
/// is 0). The table is eight value words and eight mask words: word 0 is
/// the MAC id with the "operation" bit; each field set writes its value in
/// words 1..8 and all ones of its width in the mask word eight further on.
/// Fields set: MGQ_RPT_EN = 0 (word 1 bit 21), DOPPLER_CTRL = 0 (word 7
/// bits 19:18), TXPWR_TOLERENCE = 0 (word 7 bits 27:24).
pub fn default_cmac_tbl_payload(mac_id: u8) -> [u8; CMC_TBL_LEN] {
    let mut w = [0u32; 17];
    w[0] = (mac_id as u32 & 0x7f) | 1 << 7;
    w[9] = 1 << 21;
    w[15] = 0x3 << 18 | 0xf << 24;
    words(w)
}

/// MAC / FR_EXCHG / CCTLINFO_UD_V1, done ack.
pub fn default_cmac_tbl_packet(mac_id: u8, seq: u8) -> [u8; HEADER_BYTES + CMC_TBL_LEN] {
    h2c::packet(Header::command(h::H2C_CAT_MAC as u8, h::H2C_CL_MAC_FR_EXCHG as u8, h::H2C_FUNC_MAC_CCTLINFO_UD_V1 as u8, seq, false, true),
        default_cmac_tbl_payload(mac_id))
}

const PORT_CFG: u32 = h::R_AX_PORT_CFG_P0;

/// rtw89_mac_port_cfg_func_sw on a port that is running (its function bit
/// set): wait a beacon interval + 1 ms (the interval is 0 before an
/// association), port off, TSF reset, beacon counter cleared. (The 8852A
/// lines and the AP beacon drop do not apply.)
pub const PORT_FUNC_SW: &[seq::Step] = &[
    s("port: wait a beacon", Op::Sleep(1000)),
    s("port: function off", Op::Clear(PORT_CFG, h::B_AX_PORT_FUNC_EN | h::B_AX_BRK_SETUP)),
    s("port: tsf reset", Op::Set(PORT_CFG, h::B_AX_TSFTR_RST)),
    s("port: beacon counter", Op::Write(h::R_AX_BCN_CNT_TMR_P0, 0)),
];

/// The rest of rtw89_mac_port_update for port 0 of MAC 0, for a station
/// that is not associated (network type "no link"; beacon interval, DTIM
/// period and BSS colour still 0 in mac80211's BSS configuration).
/// rtw89_mac_port_tsf_resync_all does nothing without an AP interface.
pub const PORT_UPDATE: &[seq::Step] = &[
    s("port: tx beacon report off", Op::Clear(PORT_CFG, h::B_AX_TXBCN_RPT_EN)),
    s("port: rx beacon report off", Op::Clear(PORT_CFG, h::B_AX_RXBCN_RPT_EN)),
    s("port: net type", Op::Field(PORT_CFG, h::B_AX_NET_TYPE_MASK, put(h::RTW89_NET_TYPE_NO_LINK, h::B_AX_NET_TYPE_MASK))),
    s("port: beacon protection off", Op::Clear(PORT_CFG, h::B_AX_TBTT_PROHIB_EN | h::B_AX_BRK_SETUP)),
    s("port: bssid filter off", Op::Clear(PORT_CFG, h::B_AX_RX_BSSID_FIT_EN)),
    s("port: tsf update off", Op::Clear(PORT_CFG, h::B_AX_TSF_UDT_EN)),
    s("port: beacon tx off", Op::Clear(PORT_CFG, h::B_AX_BCNTX_EN)),
    s("port: beacon interval", Op::Field(h::R_AX_BCN_SPACE_CFG_P0, h::B_AX_BCN_SPACE_MASK, BCN_INTERVAL)),
    s("port: hiq window", Op::Write8(h::R_AX_P0MB_HGQ_WINDOW_CFG_0, 0)),
    s("port: hiq dtim update", Op::Set8(h::R_AX_MD_TSFT_STMP_CTL, (h::B_AX_UPD_HGQMD | h::B_AX_UPD_TIMIE) as u8)),
    s("port: dtim period", Op::Field16(h::R_AX_DTIM_CTRL_P0, h::B_AX_DTIM_NUM_MASK as u16, 0)),
    s("port: hiq drop off", Op::Clear(h::R_AX_MBSSID_DROP_0, put(1, h::B_AX_PORT_DROP_4_0_MASK) | 1)),
    s("port: beacon setup time", Op::Field(h::R_AX_TBTT_PROHIB_P0, h::B_AX_TBTT_SETUP_MASK, BCN_SETUP_DEF)),
    s("port: beacon hold time", Op::Field(h::R_AX_TBTT_PROHIB_P0, h::B_AX_TBTT_HOLD_MASK, put(BCN_HOLD_DEF, h::B_AX_TBTT_HOLD_MASK))),
    s("port: beacon mask area", Op::Field(h::R_AX_BCN_AREA_P0, h::B_AX_BCN_MSK_AREA_MASK, put(BCN_MASK_DEF, h::B_AX_BCN_MSK_AREA_MASK))),
    s("port: tbtt early", Op::Field16(h::R_AX_TBTTERLYINT_CFG_P0, h::B_AX_TBTTERLY_MASK as u16, TBTT_ERLY_DEF)),
    s("port: tbtt aggregation", Op::Field16(h::R_AX_TBTT_AGG_P0, h::B_AX_TBTT_AGG_NUM_MASK as u16, TBTT_AGG_DEF << 8)),
    s("port: bss color", Op::Field(h::R_AX_PTCL_BSS_COLOR_0, h::B_AX_BSS_COLOB_AX_PORT_0_MASK, 0)),
    s("port: mbssid off", Op::Clear(h::R_AX_MBSSID_CTRL, h::B_AX_P0MB_ALL_MASK)),
    s("port: function on", Op::Set(PORT_CFG, h::B_AX_PORT_FUNC_EN)),
    s("port: settle", Op::Sleep(BCN_ERLY_SET_DLY)),
    s("port: beacon early", Op::Field(h::R_AX_BCNERLYINT_CFG_P0, h::B_AX_BCNERLY_MASK, BCN_ERLY_DEF)),
    s("port: beacon aid", Op::Field(h::R_AX_BCN_PSR_RPT_P0, h::B_AX_BCAID_P0_MASK, 0)),
];

/// The eight words rtw89_mac_cmac_tbl_init writes into a MAC id's CMAC
/// control table entry.
pub const CMAC_TBL_INIT: [u32; 8] = [0x4, 0x400A_0004, 0, 0, 0, 0x0E43_000B, 0, 0x000B_8109];

/// rtw89_mac_dmac_tbl_init: the MAC id's four DMAC table words cleared.
pub fn dmac_tbl_init(m: &mut impl Mmio, mac_id: u8) {
    for i in 0..4u32 {
        m.write32(h::R_AX_FILTER_MODEL_ADDR, h::DMAC_TBL_BASE_ADDR + ((mac_id as u32) << 4) + (i << 2));
        m.write32(h::R_AX_INDIR_ACCESS_ENTRY, 0);
    }
}

/// rtw89_mac_cmac_tbl_init: the MAC id's CMAC table entry at its defaults.
pub fn cmac_tbl_init(m: &mut impl Mmio, mac_id: u8) {
    m.write32(h::R_AX_FILTER_MODEL_ADDR, h::CMAC_TBL_BASE_ADDR + mac_id as u32 * h::CCTL_INFO_SIZE);
    for (i, w) in CMAC_TBL_INIT.iter().enumerate() { m.write32(h::R_AX_INDIR_ACCESS_ENTRY + 4 * i as u32, *w); }
}

/// The order of `AddInterface`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    PortFuncSw,
    PortUpdate,
    Tables,
    MacidPause,
    RoleMaintain,
    JoinInfo,
    AddrCam,
    CmacTbl,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Only the first station interface is implemented (`Vif::station`).
    Unsupported,
    /// A port register step failed (names it).
    Step(seq::Error),
    /// CMAC 0 is not enabled (rtw89_mac_check_mac_en): R_AX_CMAC_FUNC_EN.
    CmacOff(u32),
    /// A host command could not be sent.
    Link(Stage, LinkError),
}

/// Adds the station interface on a started chip.
pub struct AddInterface {
    pub vif: Vif,
    stage: Stage,
    seq: Sequence,
    /// The firmware's image is a secure-boot one (`fw.sec.secure_boot`):
    /// Linux then leaves the DMAC / CMAC table entries to the firmware.
    secure_boot: bool,
    /// The port was running and went through the function switch first.
    pub port_was_on: bool,
    /// Host commands sent.
    pub h2c_sent: u8,
}

impl AddInterface {
    pub fn new(vif: Vif, secure_boot: bool) -> Result<Self, Error> {
        if vif != Vif::station(vif.mac_addr) { return Err(Error::Unsupported); }
        Ok(Self { vif, stage: Stage::PortFuncSw, seq: Sequence::new(PORT_FUNC_SW), secure_boot, port_was_on: false, h2c_sent: 0 })
    }

    pub fn stage(&self) -> Stage { self.stage }
    pub fn done(&self) -> bool { self.stage == Stage::Done }
    /// The register step being run, for a log line.
    pub fn current(&self) -> Option<&'static str> {
        match self.stage { Stage::PortFuncSw | Stage::PortUpdate => self.seq.current(), _ => None }
    }

    /// Runs until the next wait. `Ok(Progress::Done)` once the interface
    /// is added. The acks of its commands arrive on `link` (`Link::poll_rx`).
    pub fn advance(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, link: &mut Link, now_us: u64) -> Result<Progress, Error> {
        loop {
            let stage = self.stage;
            // One host command per stage; `None` for the register stages.
            let sent = match stage {
                Stage::PortFuncSw => {
                    if !self.port_was_on {
                        if m.read32(PORT_CFG) & h::B_AX_PORT_FUNC_EN == 0 {
                            self.enter_port_update();
                            continue;
                        }
                        self.port_was_on = true;
                    }
                    match self.seq.advance(m, now_us).map_err(Error::Step)? {
                        Progress::More { wait_us } => return Ok(Progress::More { wait_us }),
                        Progress::Done => self.enter_port_update(),
                    }
                    continue;
                }
                Stage::PortUpdate => {
                    match self.seq.advance(m, now_us).map_err(Error::Step)? {
                        Progress::More { wait_us } => return Ok(Progress::More { wait_us }),
                        Progress::Done => self.stage = Stage::Tables,
                    }
                    continue;
                }
                Stage::Tables => {
                    if !self.secure_boot {
                        dmac_tbl_init(m, self.vif.mac_id);
                        cmac_tbl_init(m, self.vif.mac_id);
                    }
                    self.stage = Stage::MacidPause;
                    continue;
                }
                Stage::MacidPause => {
                    let v = m.read32(h::R_AX_CMAC_FUNC_EN);
                    if v == h::RTW89_R32_EA || v == h::RTW89_R32_DEAD || v & h::B_AX_CMAC_EN == 0 { return Err(Error::CmacOff(v)); }
                    link.send(m, dma, now_us, &macid_pause_packet(self.vif.mac_id, false, link.seq))
                }
                Stage::RoleMaintain => link.send(m, dma, now_us, &role_maintain_packet(&self.vif, ROLE_CREATE, link.seq)),
                Stage::JoinInfo => link.send(m, dma, now_us, &join_info_packet(&self.vif, true, link.seq)),
                Stage::AddrCam => link.send(m, dma, now_us, &addr_cam_packet(&self.vif, link.seq)),
                Stage::CmacTbl => link.send(m, dma, now_us, &default_cmac_tbl_packet(self.vif.mac_id, link.seq)),
                Stage::Done => return Ok(Progress::Done),
            };
            if !sent.map_err(|e| Error::Link(stage, e))? { return Ok(Progress::More { wait_us: RING_POLL_US }); }
            self.h2c_sent += 1;
            self.stage = match stage {
                Stage::MacidPause => Stage::RoleMaintain,
                Stage::RoleMaintain => Stage::JoinInfo,
                Stage::JoinInfo => Stage::AddrCam,
                Stage::AddrCam => Stage::CmacTbl,
                _ => Stage::Done,
            };
        }
    }

    fn enter_port_update(&mut self) {
        self.stage = Stage::PortUpdate;
        self.seq = Sequence::new(PORT_UPDATE);
    }
}
