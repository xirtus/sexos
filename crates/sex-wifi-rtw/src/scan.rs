// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The firmware-offloaded scan of the RTL8852C, as Linux rtw89 runs it for
//! mac80211's `hw_scan` (mac80211.c `rtw89_ops_hw_scan`; fw.c
//! `rtw89_hw_scan_start`, `rtw89_hw_scan_offload`, `rtw89_hw_scan_complete`,
//! `rtw89_hw_scan_abort`; mac.c `rtw89_mac_c2h_scanofld_rsp`). Every 8852C
//! firmware (0.27.56.14, 0.27.122.0, 0.27.138.1) has `SCAN_OFFLOAD`
//! (>= 0.27.36) and none has `SCAN_OFFLOAD_EXTRA_OP`, `CH_INFO_BE_V0` or the
//! BE scan layouts, so the 802.11ax commands are used and there is never an
//! "extra operating channel".
//!
//! The order (`HwScan`):
//!
//! 1. Probe request templates (`rtw89_hw_scan_update_probe_req`): for each
//!    band the chip supports (2.4, 5, 6 GHz) a wildcard probe request, then
//!    for each SSID of the request one per band; each goes to the firmware
//!    with `H2C_FUNC_PACKET_OFLD` (add) and is waited for (the firmware's
//!    packet offload response, 100 ms). A failed add is deleted and tried
//!    once more (`rtw89_fw_h2c_add_pkt_offload`).
//! 2. The channel list (`rtw89_hw_scan_prep_chan_list_ax` /
//!    `rtw89_hw_scan_add_chan_ax`), with the operating channel inserted
//!    every 100 TU off channel while connected.
//! 3. The chip prepared: port RX sync off (`B_AX_TSF_UDT_EN`),
//!    `rtw89_core_scan_start` (TSSI default TX AGC kept
//!    (`rtw8852c_wifi_scan_notify`), RX interrupt mitigation off, EDCCA
//!    levels kept and set to `EDCCA_MAX`, address CAM with the scan
//!    address), the RX filter without beacon check / broadcast / A1 match,
//!    DIG suspended.
//! 4. `rtw89_hw_scan_offload(true)`: up to `SCAN_LIST_LIMIT_AX` channels
//!    (`H2C_FUNC_ADD_SCANOFLD_CH`, done ack waited), then the start command
//!    (`H2C_FUNC_SCANOFLD`, done ack waited).
//! 5. The firmware hops; its events (`Reason`) say which channel it is on,
//!    which tags the frames received; the end of a batch starts the next
//!    one, the end of the last completes the scan.
//! 6. Completion (`rtw89_chanctx_proceed`): the operating channel is set
//!    again (`Step::SetChannel`, the caller runs `channel::SetChannel`),
//!    then the RX filter, address CAM, TSSI offsets, EDCCA levels are
//!    restored, port RX sync on, DIG resumed, the templates deleted.
//!
//! Abort (`HwScan::abort`): the stop command, waited for by the firmware's
//! end-of-scan event (100 ms), then the same completion.

use crate::c2h::{self, Event};
use crate::chan::{Band, Bw, Chan};
use crate::h2c::{self, Header, HEADER_BYTES};
use crate::hostif_regs as h;
use crate::link::{Link, LinkError, Rx, RING_POLL_US};
use crate::pcie::{Dma, FWCMD_BUF_BYTES, FWCMD_DESC_BYTES};
use crate::phy::CR_BASE;
use crate::ppdu::{self, Signal};
use crate::rx::RxDesc;
use crate::scan_regs as s;
use crate::vif::{self, Vif};
use crate::Mmio;

const fn get(word: u32, mask: u32) -> u32 { (word & mask) >> mask.trailing_zeros() }
const fn put(value: u32, mask: u32) -> u32 { (value << mask.trailing_zeros()) & mask }

/// enum rtw89_pkt_offload_op (implicit in Linux fw.h: ADD 0, DEL 1, READ 2).
pub const PKT_OFLD_OP_ADD: u8 = 0;
pub const PKT_OFLD_OP_DEL: u8 = 1;
/// enum rtw89_mac_c2h_ofld_func (implicit in Linux mac.h: EFUSE_DUMP 0,
/// READ_RSP 1, PKT_OFLD_RSP 2).
pub const FUNC_PKT_OFLD_RSP: u8 = 2;
/// H2C_LEN_PKT_OFLD (fw.c).
pub const H2C_LEN_PKT_OFLD: usize = 4;
/// RTW89_SCAN_LIST_LIMIT_AX: 2048 / 28 - 4.
pub const SCAN_LIST_LIMIT_AX: usize = (s::RTW89_H2C_MAX_SIZE / s::RTW89_MAC_CHINFO_SIZE - s::RTW89_SCAN_LIST_GUARD) as usize;
pub const CHINFO_SIZE: usize = s::RTW89_MAC_CHINFO_SIZE as usize;
/// sizeof(struct rtw89_h2c_chinfo) without its elements, and
/// sizeof(struct rtw89_h2c_scanofld).
pub const CHINFO_HDR_LEN: usize = 4;
pub const SCANOFLD_LEN: usize = 28;
/// RTW89_WAIT_FOR_COND_TIMEOUT (100 ms): how long a command waits for its
/// answer (`rtw89_h2c_tx_and_wait`).
pub const WAIT_COND_TIMEOUT_US: u64 = 100_000;
/// How soon to come back while waiting for the firmware (our own pace;
/// Linux sleeps on a completion).
pub const POLL_US: u32 = 1000;
/// RX buffers read per call.
pub const RX_BUDGET: u16 = 64;
pub const MAX_SSID_LEN: usize = 32;
/// sizeof(struct ieee80211_hdr_3addr).
pub const PROBE_REQ_HDR_LEN: usize = 24;
/// The largest probe request template that fits one host command.
pub const MAX_TEMPLATE: usize = FWCMD_BUF_BYTES as usize - FWCMD_DESC_BYTES - HEADER_BYTES - H2C_LEN_PKT_OFLD;
/// Channels the scan list holds (every 2.4/5/6 GHz channel of the 8852C,
/// with room for the operating channel between them while connected).
pub const MAX_LIST: usize = 224;
/// Bands of `chip->support_bands` on the 8852C (2.4, 5 and 6 GHz).
pub const BANDS: usize = 3;
/// enum rtw89_wifi_role: P2P_CLIENT (implicit in core.h: NONE 0,
/// STATION 1, AP 2, AP_VLAN 3, ADHOC 4, ADHOC_MASTER 5, MESH_POINT 6,
/// MONITOR 7, P2P_DEVICE 8, P2P_CLIENT 9).
pub const WIFI_ROLE_P2P_CLIENT: u8 = 9;
/// Largest frame kept while it waits for its PPDU status report.
pub const PENDING_FRAME: usize = 4096;
/// Scan events kept while a start command is in flight (Linux queues
/// them on its C2H work until the command returns).
pub const QUEUED_EVENTS: usize = 16;

// ---- host commands ----

/// One probe request as `ieee80211_probereq_get` builds it (probe request,
/// broadcast DA and BSSID, `src` as SA, sequence 0, the SSID element),
/// followed by the IEs rtw89 appends (`ies` in order: the band's, then the
/// common ones). `None` when it does not fit `out`.
pub fn probe_req(src: &[u8; 6], ssid: &[u8], ies: &[&[u8]], out: &mut [u8]) -> Option<usize> {
    let n = PROBE_REQ_HDR_LEN + 2 + ssid.len() + ies.iter().map(|x| x.len()).sum::<usize>();
    if ssid.len() > MAX_SSID_LEN || n > out.len() { return None; }
    let o = &mut out[..n];
    o[..PROBE_REQ_HDR_LEN].fill(0);
    o[0] = 0x40; // IEEE80211_FTYPE_MGMT | IEEE80211_STYPE_PROBE_REQ
    o[4..10].fill(0xff);
    o[10..16].copy_from_slice(src);
    o[16..22].fill(0xff);
    o[24] = 0; // WLAN_EID_SSID
    o[25] = ssid.len() as u8;
    let mut at = 26;
    o[at..at + ssid.len()].copy_from_slice(ssid);
    at += ssid.len();
    for ie in ies { o[at..at + ie.len()].copy_from_slice(ie); at += ie.len(); }
    Some(n)
}

/// The packet offload command word (`RTW89_SET_FWCMD_PACKET_OFLD_*`):
/// index 7:0, operation 10:8, length 31:16.
pub const fn pkt_ofld_word(id: u8, op: u8, len: u16) -> u32 {
    id as u32 | (op as u32 & 0x7) << 8 | (len as u32) << 16
}

fn pkt_ofld_header(len: usize, seq: u8) -> [u8; HEADER_BYTES] {
    Header::command(h::H2C_CAT_MAC as u8, h::H2C_CL_MAC_FW_OFLD as u8, s::H2C_FUNC_PACKET_OFLD as u8, seq, true, true)
        .encode(len)
}

/// `__rtw89_fw_h2c_add_pkt_offload`: MAC / FW_OFLD / PACKET_OFLD, receive
/// and done ack, the word then the packet. Returns the command's length;
/// `None` when the packet does not fit.
pub fn pkt_offload_add_packet(id: u8, pkt: &[u8], seq: u8, out: &mut [u8]) -> Option<usize> {
    let n = HEADER_BYTES + H2C_LEN_PKT_OFLD + pkt.len();
    if n > out.len() || pkt.len() > u16::MAX as usize { return None; }
    out[..HEADER_BYTES].copy_from_slice(&pkt_ofld_header(H2C_LEN_PKT_OFLD + pkt.len(), seq));
    out[HEADER_BYTES..HEADER_BYTES + 4].copy_from_slice(&pkt_ofld_word(id, PKT_OFLD_OP_ADD, pkt.len() as u16).to_le_bytes());
    out[HEADER_BYTES + 4..n].copy_from_slice(pkt);
    Some(n)
}

/// `rtw89_fw_h2c_del_pkt_offload`: the word with only index and DEL.
pub fn pkt_offload_del_packet(id: u8, seq: u8) -> [u8; HEADER_BYTES + H2C_LEN_PKT_OFLD] {
    h2c::packet(Header::command(h::H2C_CAT_MAC as u8, h::H2C_CL_MAC_FW_OFLD as u8, s::H2C_FUNC_PACKET_OFLD as u8, seq, true, true),
        pkt_ofld_word(id, PKT_OFLD_OP_DEL, 0).to_le_bytes())
}

/// enum rtw89_chan_type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChanType {
    Operate = 0,
    Active = 1,
    Dfs = 2,
}

/// `struct rtw89_mac_chinfo_ax` (the fields the 802.11ax list command
/// carries).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChInfo {
    /// Time on the channel (TU).
    pub period: u8,
    pub dwell_time: u8,
    pub central_ch: u8,
    pub pri_ch: u8,
    pub bw: u8,
    pub notify_action: u8,
    pub num_pkt: u8,
    /// Send the probe requests (active scan).
    pub tx_pkt: bool,
    pub pause_data: bool,
    /// enum rtw89_band.
    pub ch_band: u8,
    pub probe_id: u8,
    pub dfs_ch: bool,
    pub tx_null: bool,
    pub rand_seq_num: bool,
    pub cfg_tx_pwr: bool,
    pub macid_tx: bool,
    pub pkt_id: [u8; 8],
    pub tx_pwr_idx: u16,
    pub is_psc: bool,
}

/// One `struct rtw89_h2c_chinfo_elem` as `rtw89_fw_h2c_scan_list_offload_ax`
/// fills it (words 0-3; 4-6 stay 0: `cfg_tx_pwr` is never set, so neither
/// is the power index). `extra_op`: `scan_info->extra_op.set` (never on the
/// 8852C), which adds the MAC id TX bit.
pub fn chinfo_elem(c: &ChInfo, extra_op: bool) -> [u8; CHINFO_SIZE] {
    let mut w = [0u32; 7];
    w[0] = put(c.period as u32, s::RTW89_H2C_CHINFO_W0_PERIOD) | put(c.dwell_time as u32, s::RTW89_H2C_CHINFO_W0_DWELL)
        | put(c.central_ch as u32, s::RTW89_H2C_CHINFO_W0_CENTER_CH) | put(c.pri_ch as u32, s::RTW89_H2C_CHINFO_W0_PRI_CH);
    w[1] = put(c.bw as u32, s::RTW89_H2C_CHINFO_W1_BW) | put(c.notify_action as u32, s::RTW89_H2C_CHINFO_W1_ACTION)
        | put(c.num_pkt as u32, s::RTW89_H2C_CHINFO_W1_NUM_PKT) | put(c.tx_pkt as u32, s::RTW89_H2C_CHINFO_W1_TX)
        | put(c.pause_data as u32, s::RTW89_H2C_CHINFO_W1_PAUSE_DATA) | put(c.ch_band as u32, s::RTW89_H2C_CHINFO_W1_BAND)
        | put(c.probe_id as u32, s::RTW89_H2C_CHINFO_W1_PKT_ID) | put(c.dfs_ch as u32, s::RTW89_H2C_CHINFO_W1_DFS)
        | put(c.tx_null as u32, s::RTW89_H2C_CHINFO_W1_TX_NULL) | put(c.rand_seq_num as u32, s::RTW89_H2C_CHINFO_W1_RANDOM);
    if extra_op { w[1] |= put(c.macid_tx as u32, s::RTW89_H2C_CHINFO_W1_MACID_TX); }
    let p = &c.pkt_id;
    w[2] = put(p[0] as u32, s::RTW89_H2C_CHINFO_W2_PKT0) | put(p[1] as u32, s::RTW89_H2C_CHINFO_W2_PKT1)
        | put(p[2] as u32, s::RTW89_H2C_CHINFO_W2_PKT2) | put(p[3] as u32, s::RTW89_H2C_CHINFO_W2_PKT3);
    w[3] = put(p[4] as u32, s::RTW89_H2C_CHINFO_W3_PKT4) | put(p[5] as u32, s::RTW89_H2C_CHINFO_W3_PKT5)
        | put(p[6] as u32, s::RTW89_H2C_CHINFO_W3_PKT6) | put(p[7] as u32, s::RTW89_H2C_CHINFO_W3_PKT7);
    let mut b = [0u8; CHINFO_SIZE];
    for (i, x) in w.iter().enumerate() { b[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes()); }
    b
}

/// `rtw89_fw_h2c_scan_list_offload_ax`: MAC / FW_OFLD / ADD_SCANOFLD_CH,
/// receive and done ack; `struct rtw89_h2c_chinfo` (count, element size in
/// words = 7, arg 0) then the elements. `None`: does not fit `out` or more
/// than `SCAN_LIST_LIMIT_AX` channels.
pub fn scan_list_packet(list: &[ChInfo], seq: u8, out: &mut [u8]) -> Option<usize> {
    let len = CHINFO_HDR_LEN + list.len() * CHINFO_SIZE;
    if list.len() > SCAN_LIST_LIMIT_AX || HEADER_BYTES + len > out.len() { return None; }
    out[..HEADER_BYTES].copy_from_slice(&Header::command(h::H2C_CAT_MAC as u8, h::H2C_CL_MAC_FW_OFLD as u8,
        s::H2C_FUNC_ADD_SCANOFLD_CH as u8, seq, true, true).encode(len));
    let p = &mut out[HEADER_BYTES..HEADER_BYTES + len];
    p[..4].copy_from_slice(&[list.len() as u8, (CHINFO_SIZE / 4) as u8, 0, 0]);
    for (i, c) in list.iter().enumerate() {
        p[4 + i * CHINFO_SIZE..4 + (i + 1) * CHINFO_SIZE].copy_from_slice(&chinfo_elem(c, false));
    }
    Some(HEADER_BYTES + len)
}

/// `struct rtw89_scan_option`, the fields the 802.11ax command reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanOption {
    pub enable: bool,
    /// Come back to the operating channel (`scan_info->connected`).
    pub target_ch_mode: bool,
    /// enum rtw89_scan_type (`RTW89_SCAN_ONCE` = 0 for hw_scan).
    pub repeat: u8,
    pub norm_pd: u16,
    pub slow_pd: u8,
}

/// `struct rtw89_h2c_scanofld` as `rtw89_fw_h2c_scan_offload_ax` fills it
/// for an immediate start (`option->delay` is 0 for hw_scan, so no TSF is
/// read and words 3/4 are 0). `op`: the operating channel the scan returns
/// to when `target_ch_mode`.
pub fn scan_offload_payload(v: &Vif, opt: &ScanOption, op: &Chan) -> [u8; SCANOFLD_LEN] {
    let mut w = [0u32; 7];
    w[0] = put(v.mac_id as u32, s::RTW89_H2C_SCANOFLD_W0_MACID) | put(v.port as u32, s::RTW89_H2C_SCANOFLD_W0_PORT_ID)
        | put(v.mac_idx as u32, s::RTW89_H2C_SCANOFLD_W0_BAND) | put(opt.enable as u32, s::RTW89_H2C_SCANOFLD_W0_OPERATION);
    // RTW89_SCAN_IMMEDIATE = 0 in START_MODE.
    w[1] = put(1, s::RTW89_H2C_SCANOFLD_W1_NOTIFY_END) | put(opt.target_ch_mode as u32, s::RTW89_H2C_SCANOFLD_W1_TARGET_CH_MODE)
        | put(0, s::RTW89_H2C_SCANOFLD_W1_START_MODE) | put(opt.repeat as u32, s::RTW89_H2C_SCANOFLD_W1_SCAN_TYPE);
    w[2] = put(opt.norm_pd as u32, s::RTW89_H2C_SCANOFLD_W2_NORM_PD) | put(opt.slow_pd as u32, s::RTW89_H2C_SCANOFLD_W2_SLOW_PD);
    if opt.target_ch_mode {
        w[1] |= put(op.bw as u32, s::RTW89_H2C_SCANOFLD_W1_TARGET_CH_BW) | put(op.primary_channel as u32, s::RTW89_H2C_SCANOFLD_W1_TARGET_PRI_CH)
            | put(op.channel as u32, s::RTW89_H2C_SCANOFLD_W1_TARGET_CENTRAL_CH);
        w[0] |= put(op.band as u32, s::RTW89_H2C_SCANOFLD_W0_TARGET_CH_BAND);
    }
    let mut b = [0u8; SCANOFLD_LEN];
    for (i, x) in w.iter().enumerate() { b[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes()); }
    b
}

/// MAC / FW_OFLD / SCANOFLD, receive and done ack.
pub fn scan_offload_packet(v: &Vif, opt: &ScanOption, op: &Chan, seq: u8) -> [u8; HEADER_BYTES + SCANOFLD_LEN] {
    h2c::packet(Header::command(h::H2C_CAT_MAC as u8, h::H2C_CL_MAC_FW_OFLD as u8, s::H2C_FUNC_SCANOFLD as u8, seq, true, true),
        scan_offload_payload(v, opt, op))
}

// ---- firmware events ----

/// enum rtw89_scanofld_notify_reason (implicit in Linux fw.h, 0..9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Dwell,
    PreTx,
    PostTx,
    EnterCh,
    LeaveCh,
    EndScan,
    Report,
    Chkpt,
    EnterOp,
    LeaveOp,
    Other(u8),
}

impl Reason {
    pub const fn from_raw(v: u8) -> Self {
        match v {
            0 => Self::Dwell,
            1 => Self::PreTx,
            2 => Self::PostTx,
            3 => Self::EnterCh,
            4 => Self::LeaveCh,
            5 => Self::EndScan,
            6 => Self::Report,
            7 => Self::Chkpt,
            8 => Self::EnterOp,
            9 => Self::LeaveOp,
            x => Self::Other(x),
        }
    }
    pub const fn raw(self) -> u8 {
        match self {
            Self::Dwell => 0, Self::PreTx => 1, Self::PostTx => 2, Self::EnterCh => 3, Self::LeaveCh => 4,
            Self::EndScan => 5, Self::Report => 6, Self::Chkpt => 7, Self::EnterOp => 8, Self::LeaveOp => 9,
            Self::Other(x) => x,
        }
    }
}

/// enum rtw89_scanofld_status (implicit in fw.h: NOTIFY 0, SUCCESS 1, FAIL 2).
pub const SCAN_STATUS_NOTIFY: u8 = 0;
pub const SCAN_STATUS_SUCCESS: u8 = 1;
pub const SCAN_STATUS_FAIL: u8 = 2;

/// `struct rtw89_c2h_scanofld`, the fields an 802.11ax chip reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanNotify {
    pub pri_ch: u8,
    pub reason: Reason,
    pub status: u8,
    /// Time actually spent (TU).
    pub period: u8,
    pub tx_fail: u8,
    pub air_density: u8,
    /// enum rtw89_band (the 8852C supports 6 GHz, so Linux takes it from
    /// the event rather than from the channel number).
    pub band: u8,
    pub mac_idx: u8,
}

/// `struct rtw89_c2h_pkt_ofld_rsp`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PktOfldRsp {
    pub id: u8,
    pub op: u8,
    /// 0 means the firmware refused it (`data.err = !pkt_len`).
    pub len: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ofld {
    Scan(ScanNotify),
    PktOfld(PktOfldRsp),
}

fn body_word(b: &[u8], i: usize) -> Option<u32> {
    b.get(i * 4..i * 4 + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
}

/// The packet offload response and the scan event (MAC / OFLD / 2 and 9).
/// Word numbers count from the C2H header (word 2 is the first after it).
/// A scan event too short for word 5 reads it as 0 (Linux reads the
/// buffer regardless).
pub fn parse_ofld(ev: &Event<'_>) -> Option<Ofld> {
    let Event::Other(hdr, body) = *ev else { return None };
    if hdr.category != c2h::CAT_MAC || hdr.class as u32 != s::RTW89_MAC_C2H_CLASS_OFLD { return None; }
    match hdr.func {
        f if f as u32 == s::RTW89_MAC_C2H_FUNC_SCANOFLD_RSP => {
            let w2 = body_word(body, 0)?;
            let w5 = body_word(body, 3).unwrap_or(0);
            Some(Ofld::Scan(ScanNotify {
                pri_ch: get(w2, s::RTW89_C2H_SCANOFLD_W2_PRI_CH) as u8,
                reason: Reason::from_raw(get(w2, s::RTW89_C2H_SCANOFLD_W2_RSN) as u8),
                status: get(w2, s::RTW89_C2H_SCANOFLD_W2_STATUS) as u8,
                period: get(w2, s::RTW89_C2H_SCANOFLD_W2_PERIOD) as u8,
                tx_fail: get(w5, s::RTW89_C2H_SCANOFLD_W5_TX_FAIL) as u8,
                air_density: get(w5, s::RTW89_C2H_SCANOFLD_W5_AIR_DENSITY) as u8,
                band: get(w5, s::RTW89_C2H_SCANOFLD_W5_BAND) as u8,
                mac_idx: get(w5, s::RTW89_C2H_SCANOFLD_W5_MAC_IDX) as u8,
            }))
        }
        FUNC_PKT_OFLD_RSP => {
            let w2 = body_word(body, 0)?;
            Some(Ofld::PktOfld(PktOfldRsp {
                id: get(w2, s::RTW89_C2H_PKT_OFLD_RSP_W2_PTK_ID) as u8,
                op: get(w2, s::RTW89_C2H_PKT_OFLD_RSP_W2_PTK_OP) as u8,
                len: get(w2, s::RTW89_C2H_PKT_OFLD_RSP_W2_PTK_LEN) as u16,
            }))
        }
        _ => None,
    }
}

/// A scan event as the firmware sends it (36 bytes: header, w2..w8).
pub fn scan_notify_c2h(n: &ScanNotify) -> [u8; 36] {
    let mut b = [0u8; 36];
    b[..8].copy_from_slice(&c2h::Header { category: c2h::CAT_MAC, class: s::RTW89_MAC_C2H_CLASS_OFLD as u8,
        func: s::RTW89_MAC_C2H_FUNC_SCANOFLD_RSP as u8, len: 36 }.encode());
    let w2 = put(n.pri_ch as u32, s::RTW89_C2H_SCANOFLD_W2_PRI_CH) | put(n.reason.raw() as u32, s::RTW89_C2H_SCANOFLD_W2_RSN)
        | put(n.status as u32, s::RTW89_C2H_SCANOFLD_W2_STATUS) | put(n.period as u32, s::RTW89_C2H_SCANOFLD_W2_PERIOD);
    let w5 = put(n.tx_fail as u32, s::RTW89_C2H_SCANOFLD_W5_TX_FAIL) | put(n.air_density as u32, s::RTW89_C2H_SCANOFLD_W5_AIR_DENSITY)
        | put(n.band as u32, s::RTW89_C2H_SCANOFLD_W5_BAND) | put(n.mac_idx as u32, s::RTW89_C2H_SCANOFLD_W5_MAC_IDX);
    b[8..12].copy_from_slice(&w2.to_le_bytes());
    b[20..24].copy_from_slice(&w5.to_le_bytes());
    b
}

/// A packet offload response as the firmware sends it (12 bytes).
pub fn pkt_ofld_rsp_c2h(r: &PktOfldRsp) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[..8].copy_from_slice(&c2h::Header { category: c2h::CAT_MAC, class: s::RTW89_MAC_C2H_CLASS_OFLD as u8,
        func: FUNC_PKT_OFLD_RSP, len: 12 }.encode());
    let w2 = put(r.id as u32, s::RTW89_C2H_PKT_OFLD_RSP_W2_PTK_ID) | put(r.op as u32, s::RTW89_C2H_PKT_OFLD_RSP_W2_PTK_OP)
        | put(r.len as u32, s::RTW89_C2H_PKT_OFLD_RSP_W2_PTK_LEN);
    b[8..].copy_from_slice(&w2.to_le_bytes());
    b
}

// ---- the request and the channel list ----

/// One channel of the request (`struct ieee80211_channel`: band, number,
/// the regulatory flags rtw89 looks at).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanChannel {
    pub band: Band,
    pub ch: u8,
    /// IEEE80211_CHAN_NO_IR (passive only).
    pub no_ir: bool,
    /// IEEE80211_CHAN_RADAR.
    pub radar: bool,
}

/// cfg80211_channel_is_psc: a 6 GHz channel whose number is 5 mod 16.
pub const fn is_psc(band: Band, ch: u8) -> bool { matches!(band, Band::G6) && ch % 16 == 5 }

/// What mac80211 / cfg80211 hand the driver (`struct cfg80211_scan_request`
/// and `struct ieee80211_scan_ies`), as bytes the caller builds.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    pub channels: &'a [ScanChannel],
    /// `req->ssids` (an empty SSID is the wildcard; mac80211's default
    /// scan has one).
    pub ssids: &'a [&'a [u8]],
    /// `ies->ies[band]` for 2.4, 5 and 6 GHz, and `ies->common_ies`.
    pub band_ies: [&'a [u8]; BANDS],
    pub common_ies: &'a [u8],
    /// The address the probe requests carry: the interface's, or the
    /// random one for NL80211_SCAN_FLAG_RANDOM_ADDR (already masked).
    pub mac_addr: Option<[u8; 6]>,
    /// NL80211_SCAN_FLAG_RANDOM_SN.
    pub random_sn: bool,
    /// `req->duration` (TU) and `req->duration_mandatory`.
    pub duration: u16,
    pub duration_mandatory: bool,
}

impl<'a> Request<'a> {
    /// A request as mac80211 sends it for a plain `iw scan`: one wildcard
    /// SSID, no duration.
    pub const fn wildcard(channels: &'a [ScanChannel], band_ies: [&'a [u8]; BANDS], common_ies: &'a [u8]) -> Self {
        const WILD: &[&[u8]] = &[&[]];
        Self { channels, ssids: WILD, band_ies, common_ies, mac_addr: None, random_sn: false, duration: 0,
            duration_mandatory: false }
    }
}

/// The probe request templates the firmware holds, per band
/// (`scan_info->pkt_list[band]`, `wildcard_pkt_id[band]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PktLists {
    pub wildcard: [u8; BANDS],
    /// Per band, in SSID order: (id, `wildcard_6ghz`).
    pub list: [[(u8, bool); 8]; BANDS],
    pub len: [u8; BANDS],
}

impl Default for PktLists {
    fn default() -> Self { Self::new() }
}

impl PktLists {
    pub const fn new() -> Self {
        Self { wildcard: [s::RTW89_SCANOFLD_PKT_NONE as u8; BANDS], list: [[(0, false); 8]; BANDS], len: [0; BANDS] }
    }
    pub fn band(&self, b: usize) -> &[(u8, bool)] { &self.list[b][..self.len[b] as usize] }
}

/// The scan list's inputs beyond the request.
#[derive(Clone, Copy, Debug)]
pub struct ListInputs<'a> {
    /// `scan_info->connected`: an interface has a BSSID.
    pub connected: bool,
    /// The scanning interface's wifi role (`rtwvif_link->wifi_role`).
    pub wifi_role: u8,
    /// The interface has a BSSID and is not an AP (`tx_null` of the
    /// operating channel entry).
    pub op_tx_null: bool,
    pub op: &'a Chan,
}

/// rtw89_hw_scan_add_chan_ax (no RNR parameters, no extra operating
/// channel).
fn add_chan(req: &Request<'_>, li: &ListInputs<'_>, pkts: &PktLists, ty: ChanType, ssid_num: usize, c: &mut ChInfo) {
    c.notify_action = s::RTW89_SCANOFLD_DEBUG_MASK as u8;
    c.dfs_ch = ty == ChanType::Dfs;
    c.bw = s::RTW89_SCAN_WIDTH as u8;
    c.tx_pkt = true;
    c.cfg_tx_pwr = false;
    c.tx_pwr_idx = 0;
    c.tx_null = false;
    c.pause_data = false;
    c.probe_id = s::RTW89_SCANOFLD_PKT_NONE as u8;
    if c.ch_band == Band::G6 as u8 {
        let wildcard_only = ssid_num == 1 && req.ssids.first().is_some_and(|x| x.is_empty());
        if wildcard_only || !c.is_psc {
            c.tx_pkt = false;
            if !req.duration_mandatory { c.period = c.period.wrapping_sub(s::RTW89_DWELL_TIME_6G as u8); }
        }
    }
    if ssid_num != 0 {
        let mut n = 0usize;
        for &(id, wildcard_6ghz) in pkts.band(c.ch_band as usize) {
            if wildcard_6ghz { continue; }
            c.pkt_id[n] = id;
            n += 1;
            if n >= s::RTW89_SCANOFLD_MAX_SSID as usize { break; }
        }
        c.num_pkt = n as u8;
    }
    match ty {
        ChanType::Operate => {
            c.central_ch = li.op.channel;
            c.pri_ch = li.op.primary_channel;
            c.ch_band = li.op.band as u8;
            c.bw = li.op.bw as u8;
            c.tx_null = li.op_tx_null;
            c.num_pkt = 0;
        }
        ChanType::Dfs => {
            if c.ch_band != Band::G6 as u8 { c.period = c.period.max(s::RTW89_DFS_CHAN_TIME as u8); }
            c.dwell_time = s::RTW89_DWELL_TIME as u8;
            c.pause_data = true;
        }
        ChanType::Active => c.pause_data = true,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListError {
    /// More entries than `out` holds.
    TooLong,
}

/// rtw89_hw_scan_prep_chan_list_ax: the whole scan list, in order.
pub fn prep_chan_list(req: &Request<'_>, li: &ListInputs<'_>, pkts: &PktLists, out: &mut [ChInfo]) -> Result<usize, ListError> {
    let mut n = 0usize;
    let mut off_chan_time: u32 = 0;
    let mut push = |c: ChInfo, n: &mut usize| -> Result<(), ListError> {
        *out.get_mut(*n).ok_or(ListError::TooLong)? = c;
        *n += 1;
        Ok(())
    };
    for ch in req.channels {
        let mut c = ChInfo::default();
        c.period = if req.duration != 0 { req.duration as u8 }
            else if ch.band == Band::G6 { (s::RTW89_CHANNEL_TIME_6G + s::RTW89_DWELL_TIME_6G) as u8 }
            else if li.wifi_role == WIFI_ROLE_P2P_CLIENT { s::RTW89_P2P_CHAN_TIME as u8 }
            else { s::RTW89_CHANNEL_TIME as u8 };
        c.ch_band = ch.band as u8;
        c.central_ch = ch.ch;
        c.pri_ch = ch.ch;
        c.rand_seq_num = req.random_sn;
        c.is_psc = is_psc(ch.band, ch.ch);
        let ty = if ch.no_ir || ch.radar { ChanType::Dfs } else { ChanType::Active };
        add_chan(req, li, pkts, ty, req.ssids.len(), &mut c);
        if li.connected && off_chan_time + c.period as u32 > s::RTW89_OFF_CHAN_TIME {
            // rtw89_hw_scan_add_op_types_ax(RTW89_CHAN_OPERATE).
            let mut op = ChInfo::default();
            op.period = if req.duration_mandatory { req.duration as u8 } else { s::RTW89_CHANNEL_TIME as u8 };
            off_chan_time = 0;
            add_chan(req, li, pkts, ChanType::Operate, 0, &mut op);
            push(op, &mut n)?;
        }
        push(c, &mut n)?;
        off_chan_time += c.period as u32;
    }
    Ok(n)
}

/// rtw89_hw_scan_add_chan_list_ax: how many entries of `rest` the next
/// list command takes (at most `SCAN_LIST_LIMIT_AX`; an operating channel
/// entry is never the last of a full batch).
pub fn next_batch(rest: &[ChInfo]) -> usize {
    let mut n = 0;
    for c in rest {
        if n + 1 == SCAN_LIST_LIMIT_AX && c.tx_null { break; }
        n += 1;
        if n == SCAN_LIST_LIMIT_AX { break; }
    }
    n
}

// ---- the stepper ----

/// The chip state the scan saves, changes and restores, beyond the
/// registers it reads itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChipState {
    /// `rtwdev->is_tssi_mode` (`ChannelState::rfk.is_tssi_mode`).
    pub tssi_mode: [bool; 2],
    /// `tssi_info->default_txagc_offset`, kept across scans.
    pub default_txagc_offset: [u32; 2],
    /// `rtwdev->hal.rx_fltr`: `DEFAULT_AX_RX_FLTR` as mac80211's filter
    /// flags leave it.
    pub rx_fltr: u32,
    /// `dig->bak_dig`, the PD lower bound DIG resumes with.
    pub bak_dig: u8,
    /// `rtwdev->total_sta_assoc > 0` (DIG's spatial reuse on resume).
    pub sta_assoc: bool,
    /// `dig->pause_dig` (false unless something else paused DIG).
    pub dig_paused: bool,
    /// The packet offload ids in use (`rtwdev->pkt_offload`, 255 bits).
    pub pkt_offload: [u32; 8],
}

impl ChipState {
    /// After the start: no TSSI mode, the default RX filter, DIG as its
    /// init leaves it (`bak_dig` 0), no offload ids in use.
    pub const fn initial(rx_fltr: u32) -> Self {
        Self { tssi_mode: [false; 2], default_txagc_offset: [0; 2], rx_fltr, bak_dig: 0, sta_assoc: false, dig_paused: false,
            pkt_offload: [0; 8] }
    }

    fn acquire_id(&mut self) -> Option<u8> {
        let id = (0..s::RTW89_MAX_PKT_OFLD_NUM).find(|&i| self.pkt_offload[i as usize / 32] & (1 << (i % 32)) == 0)?;
        self.pkt_offload[id as usize / 32] |= 1 << (id % 32);
        Some(id as u8)
    }
    fn release_id(&mut self, id: u8) { self.pkt_offload[id as usize / 32] &= !(1 << (id % 32)); }
    pub fn id_in_use(&self, id: u8) -> bool { self.pkt_offload[id as usize / 32] & (1 << (id % 32)) != 0 }
}

/// A frame received during the scan, tagged as Linux tags it
/// (`rtw89_core_update_rx_status` while scanning: the channel the firmware
/// last said it entered).
#[derive(Clone, Copy, Debug)]
pub struct ScanFrame<'a> {
    pub desc: &'a RxDesc,
    /// The 802.11 frame as received (header first, FCS last: rtw89 sets
    /// RX_INCLUDES_FCS).
    pub bytes: &'a [u8],
    pub band: Band,
    /// Primary channel and its frequency (MHz).
    pub channel: u8,
    pub freq: u32,
    /// From the PPDU status report it was matched with; `None` when Linux
    /// gives mac80211 no signal (RX_FLAG_NO_SIGNAL_VAL).
    pub signal: Option<Signal>,
}

impl ScanFrame<'_> {
    /// A beacon or a probe response (what a scan collects).
    pub fn is_bss(&self) -> bool {
        self.bytes.len() >= 2 && self.bytes[0] & 0x0c == 0 && matches!(self.bytes[0] >> 4, 8 | 5)
    }
}

/// What `HwScan::advance` hands the caller.
#[derive(Clone, Copy, Debug)]
pub enum Out<'a> {
    Frame(ScanFrame<'a>),
    /// Every scan event, for the log.
    Notify(ScanNotify),
    /// Any other firmware event (acks are already matched in `Link`).
    C2h(Event<'a>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Call again after this long (or when RX has something).
    More { wait_us: u32 },
    /// `rtw89_chanctx_proceed` -> `rtw89_set_channel`: set this channel
    /// (the operating one) with `channel::SetChannel` (no calibration),
    /// its `ChannelState::band` set to `HwScan::band_before_restore()`,
    /// then call `HwScan::channel_restored` and go on.
    SetChannel(Chan),
    Done(Outcome),
}

/// Why a command's wait ended badly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmdFail {
    /// The firmware answered with an error.
    Rejected,
    /// No answer within 100 ms.
    Timeout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Every channel scanned.
    Completed,
    /// Stopped by `abort` or because the list or start command failed.
    Aborted,
    /// The probe request templates could not be set up; nothing on the chip
    /// was changed but the templates (deleted again).
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Only port 0 / MAC 0 is implemented.
    Unsupported,
    /// More SSIDs than the firmware takes (`max_scan_ssids` = 8), an SSID
    /// over 32 bytes, a template that does not fit a host command, or a
    /// channel list longer than `MAX_LIST`.
    Request,
    /// No packet offload id is free.
    NoId,
    /// A host command could not be sent (the ring stayed full).
    Link(LinkError),
}

/// What Linux waits for after a command (`RTW89_FW_OFLD_WAIT_COND_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cond {
    PktOfld { id: u8, op: u8 },
    AddCh,
    Start,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Wait {
    cond: Cond,
    deadline: u64,
    result: Option<Result<(), CmdFail>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Template `item` (0..3 wildcard per band, then 3 per SSID), attempt
    /// 0 or 1; `del` while the failed one is being deleted.
    Probe { item: u8, attempt: u8, id: Option<u8>, del: bool },
    Prepare,
    Cam,
    AddList,
    Start,
    Running,
    Abort,
    Restore,
    WaitRestore,
    Finish,
    /// Deleting the templates: `item` as in `Probe`, `done` once the
    /// outcome is known.
    Cleanup { item: u8 },
    Done,
}

/// Summary for the log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub h2c_sent: u32,
    pub templates: u32,
    pub template_retries: u32,
    pub batches: u32,
    pub channels_entered: u32,
    pub frames: u32,
    pub frames_with_signal: u32,
    /// Scan events dropped as belonging to an earlier start
    /// (`rtw89_fw_c2h_purge_obsoleted_scan_events`) or arriving outside a scan.
    pub events_dropped: u32,
    /// Commands whose wait failed, and the last.
    pub cmd_failures: u32,
    pub last_failure: Option<(&'static str, CmdFail)>,
    /// Template deletes whose wait failed (the id stays in use, as in Linux).
    pub del_failures: u32,
    /// Frames surfaced without waiting for a report because one was
    /// already held, or because they were longer than `PENDING_FRAME`.
    pub held_overflow: u32,
}

/// The firmware-offloaded scan, one bounded step per call.
pub struct HwScan<'a> {
    vif: Vif,
    op: Chan,
    req: Request<'a>,
    scan_addr: [u8; 6],
    connected: bool,
    pub chip: ChipState,
    pkts: PktLists,
    list: [ChInfo; MAX_LIST],
    list_len: usize,
    list_pos: usize,
    phase: Phase,
    wait: Option<Wait>,
    abort_req: bool,
    aborted: bool,
    outcome: Option<Outcome>,
    /// `scan_info->seq`: bumped by the receive ack of each start command.
    scan_seq: u32,
    queued: [(ScanNotify, u32); QUEUED_EVENTS],
    nqueued: usize,
    /// The channel frames are tagged with (`rtw89_scan_chan_get`).
    cur_band: Band,
    cur_ch: u8,
    /// Band of the last channel Linux assigned to the channel context (the
    /// restore's "band changed" reference).
    last_band: Band,
    /// The EDCCA levels kept at the start.
    edcca_bak: [u32; 3],
    /// `ppdu_sts.curr_rx_ppdu_cnt` (0xff: none yet).
    curr_ppdu: u8,
    held: Option<(RxDesc, usize)>,
    held_buf: [u8; PENDING_FRAME],
    pub report: Report,
}

const SEND_BUF: usize = FWCMD_BUF_BYTES as usize - FWCMD_DESC_BYTES;

fn bb_read(m: &mut impl Mmio, reg: u32, mask: u32) -> u32 { get(m.read32(CR_BASE + reg), mask) }
fn bb_write(m: &mut impl Mmio, reg: u32, mask: u32, v: u32) {
    let x = m.read32(CR_BASE + reg);
    m.write32(CR_BASE + reg, (x & !mask) | put(v, mask));
}

impl<'a> HwScan<'a> {
    /// `vif`: the scanning interface (`Vif::station` after `AddInterface`;
    /// its BSSID says whether it is connected); `op`: the channel it is on
    /// (`scan_info->op_chan`); `chip`: what the start and the last switch
    /// left (`ChipState::initial` first).
    pub fn new(vif: Vif, op: Chan, req: Request<'a>, chip: ChipState) -> Result<Self, Error> {
        if vif.port != 0 || vif.mac_idx != 0 { return Err(Error::Unsupported); }
        if req.ssids.len() > s::RTW89_SCANOFLD_MAX_SSID as usize || req.ssids.iter().any(|x| x.len() > MAX_SSID_LEN) {
            return Err(Error::Request);
        }
        for b in 0..BANDS {
            if PROBE_REQ_HDR_LEN + 2 + MAX_SSID_LEN + req.band_ies[b].len() + req.common_ies.len() > MAX_TEMPLATE {
                return Err(Error::Request);
            }
        }
        let connected = vif.bssid != [0; 6];
        let scan_addr = req.mac_addr.unwrap_or(vif.mac_addr);
        Ok(Self {
            vif, op, req, scan_addr, connected, chip, pkts: PktLists::new(), list: [ChInfo::default(); MAX_LIST], list_len: 0,
            list_pos: 0, phase: Phase::Probe { item: 0, attempt: 0, id: None, del: false }, wait: None, abort_req: false,
            aborted: false, outcome: None, scan_seq: 0, queued: [(Reason::Other(0).notify(), 0); QUEUED_EVENTS], nqueued: 0,
            cur_band: op.band, cur_ch: op.primary_channel, last_band: op.band, edcca_bak: [0; 3], curr_ppdu: 0xff, held: None,
            held_buf: [0; PENDING_FRAME], report: Report::default(),
        })
    }

    /// The scan list as prepared (empty until the templates are set up).
    pub fn list(&self) -> &[ChInfo] { &self.list[..self.list_len] }
    pub fn templates(&self) -> &PktLists { &self.pkts }
    pub fn done(&self) -> bool { self.phase == Phase::Done }
    /// The band the channel context had last before the restore (set
    /// `ChannelState::band` to it for the restoring `SetChannel`).
    pub fn band_before_restore(&self) -> Band { self.last_band }
    /// The channel frames are tagged with now.
    pub fn current_channel(&self) -> (Band, u8) { (self.cur_band, self.cur_ch) }

    /// `rtw89_ops_cancel_hw_scan`: stop at the next step once the scan
    /// runs.
    pub fn abort(&mut self) { self.abort_req = true; }

    /// The caller finished the `Step::SetChannel` switch.
    pub fn channel_restored(&mut self) {
        if self.phase == Phase::WaitRestore { self.phase = Phase::Finish; }
    }

    fn items(&self) -> u8 { (BANDS * (1 + self.req.ssids.len())) as u8 }

    /// Builds template `item` into `out`; returns (band, its length).
    fn template(&self, item: u8, out: &mut [u8]) -> (usize, usize) {
        let band = item as usize % BANDS;
        let ssid: &[u8] = if (item as usize) < BANDS { &[] } else { self.req.ssids[item as usize / BANDS - 1] };
        let n = probe_req(&self.scan_addr, ssid, &[self.req.band_ies[band], self.req.common_ies], out).expect("checked in new");
        (band, n)
    }

    fn send(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, link: &mut Link, now: u64, p: &[u8]) -> Result<bool, Error> {
        let ok = link.send(m, dma, now, p).map_err(Error::Link)?;
        if ok { self.report.h2c_sent += 1; }
        Ok(ok)
    }

    fn arm(&mut self, cond: Cond, now: u64) {
        self.wait = Some(Wait { cond, deadline: now + WAIT_COND_TIMEOUT_US, result: None });
    }

    /// The armed wait's result once it has one (timeout included).
    fn waited(&mut self, now: u64, name: &'static str) -> Option<Result<(), CmdFail>> {
        let w = self.wait?;
        let r = match w.result {
            Some(r) => r,
            None if now >= w.deadline => Err(CmdFail::Timeout),
            None => return None,
        };
        self.wait = None;
        if let Err(e) = r {
            self.report.cmd_failures += 1;
            self.report.last_failure = Some((name, e));
        }
        Some(r)
    }

    fn complete(&mut self, cond: Cond, err: bool) {
        if let Some(w) = self.wait.as_mut() {
            if w.cond == cond && w.result.is_none() { w.result = Some(if err { Err(CmdFail::Rejected) } else { Ok(()) }); }
        }
    }

    /// Runs until the next wait. Reads RXQ itself (`buf` as for
    /// `Link::poll_rx`) and hands frames and events to `on`.
    pub fn advance(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, link: &mut Link, buf: &mut [u8], now: u64,
        mut on: impl FnMut(Out<'_>)) -> Result<Step, Error>
    {
        link.poll_rx(m, dma, buf, RX_BUDGET, |rx| self.on_rx(rx, &mut on));
        let mut out = [0u8; SEND_BUF];
        loop {
            match self.phase {
                Phase::Probe { item, attempt, id, del } => {
                    if item >= self.items() { self.phase = Phase::Prepare; continue; }
                    match (id, del, self.wait.is_some()) {
                        (None, _, _) => {
                            let Some(nid) = self.chip.acquire_id() else { return Err(Error::NoId) };
                            self.phase = Phase::Probe { item, attempt, id: Some(nid), del: false };
                        }
                        (Some(i), false, false) => {
                            let mut tmpl = [0u8; MAX_TEMPLATE];
                            let (_, n) = self.template(item, &mut tmpl);
                            let len = pkt_offload_add_packet(i, &tmpl[..n], link.seq, &mut out).ok_or(Error::Request)?;
                            if !self.send(m, dma, link, now, &out[..len])? { return Ok(Step::More { wait_us: RING_POLL_US }); }
                            self.arm(Cond::PktOfld { id: i, op: PKT_OFLD_OP_ADD }, now);
                        }
                        (Some(i), false, true) => match self.waited(now, "add pkt offload") {
                            None => return Ok(Step::More { wait_us: POLL_US }),
                            Some(Ok(())) => {
                                self.record_template(item, i);
                                self.report.templates += 1;
                                self.phase = Phase::Probe { item: item + 1, attempt: 0, id: None, del: false };
                            }
                            // Delete what the firmware may have kept, then try once more.
                            Some(Err(_)) => self.phase = Phase::Probe { item, attempt, id: Some(i), del: true },
                        },
                        (Some(i), true, false) => {
                            if !self.send(m, dma, link, now, &pkt_offload_del_packet(i, link.seq))? {
                                return Ok(Step::More { wait_us: RING_POLL_US });
                            }
                            self.arm(Cond::PktOfld { id: i, op: PKT_OFLD_OP_DEL }, now);
                        }
                        (Some(i), true, true) => match self.waited(now, "del pkt offload") {
                            None => return Ok(Step::More { wait_us: POLL_US }),
                            Some(_) => {
                                self.chip.release_id(i);
                                if attempt == 0 {
                                    self.report.template_retries += 1;
                                    self.phase = Phase::Probe { item, attempt: 1, id: None, del: false };
                                } else {
                                    self.outcome = Some(Outcome::Failed);
                                    self.phase = Phase::Cleanup { item: 0 };
                                }
                            }
                        },
                    }
                }
                Phase::Prepare => {
                    let li = ListInputs { connected: self.connected, wifi_role: self.vif.wifi_role, op_tx_null: self.connected,
                        op: &self.op };
                    self.list_len = prep_chan_list(&self.req, &li, &self.pkts, &mut self.list).map_err(|_| Error::Request)?;
                    self.list_pos = 0;
                    self.scan_start_regs(m);
                    self.phase = Phase::Cam;
                }
                Phase::Cam => {
                    // rtw89_core_scan_start: the address CAM with the scan address.
                    let mut v = self.vif;
                    v.mac_addr = self.scan_addr;
                    if !self.send(m, dma, link, now, &vif::addr_cam_packet(&v, link.seq))? {
                        return Ok(Step::More { wait_us: RING_POLL_US });
                    }
                    self.scan_start_regs_after(m);
                    self.phase = Phase::AddList;
                }
                Phase::AddList => {
                    if self.wait.is_none() {
                        let n = next_batch(&self.list[self.list_pos..self.list_len]);
                        let len = scan_list_packet(&self.list[self.list_pos..self.list_pos + n], link.seq, &mut out)
                            .ok_or(Error::Request)?;
                        if !self.send(m, dma, link, now, &out[..len])? { return Ok(Step::More { wait_us: RING_POLL_US }); }
                        self.list_pos += n;
                        self.report.batches += 1;
                        self.arm(Cond::AddCh, now);
                    }
                    match self.waited(now, "add scan channels") {
                        None => return Ok(Step::More { wait_us: POLL_US }),
                        Some(Ok(())) => self.phase = Phase::Start,
                        Some(Err(_)) => { self.aborted = true; self.phase = Phase::Abort; }
                    }
                }
                Phase::Start => {
                    if self.wait.is_none() {
                        let opt = ScanOption { enable: true, target_ch_mode: self.connected, ..ScanOption::default() };
                        if !self.send(m, dma, link, now, &scan_offload_packet(&self.vif, &opt, &self.op, link.seq))? {
                            return Ok(Step::More { wait_us: RING_POLL_US });
                        }
                        self.arm(Cond::Start, now);
                    }
                    match self.waited(now, "scan offload start") {
                        None => return Ok(Step::More { wait_us: POLL_US }),
                        Some(Ok(())) => {
                            self.phase = Phase::Running;
                            self.run_queued(&mut on);
                        }
                        Some(Err(_)) => { self.aborted = true; self.phase = Phase::Abort; }
                    }
                }
                Phase::Running => {
                    if self.abort_req { self.aborted = true; self.phase = Phase::Abort; continue; }
                    return Ok(Step::More { wait_us: POLL_US });
                }
                Phase::Abort => {
                    if self.wait.is_none() {
                        let opt = ScanOption { enable: false, target_ch_mode: self.connected, ..ScanOption::default() };
                        if !self.send(m, dma, link, now, &scan_offload_packet(&self.vif, &opt, &self.op, link.seq))? {
                            return Ok(Step::More { wait_us: RING_POLL_US });
                        }
                        self.arm(Cond::Stop, now);
                    }
                    match self.waited(now, "scan offload stop") {
                        None => return Ok(Step::More { wait_us: POLL_US }),
                        Some(_) => self.phase = Phase::Restore,
                    }
                }
                Phase::Restore => {
                    self.flush_held(&mut on);
                    self.phase = Phase::WaitRestore;
                    return Ok(Step::SetChannel(self.op));
                }
                Phase::WaitRestore => return Ok(Step::SetChannel(self.op)),
                Phase::Finish => {
                    // rtw89_hw_scan_complete_cb.
                    self.set_rx_fltr(m, self.chip.rx_fltr);
                    if !self.send(m, dma, link, now, &vif::addr_cam_packet(&self.vif, link.seq))? {
                        return Ok(Step::More { wait_us: RING_POLL_US });
                    }
                    self.scan_complete_regs(m);
                    self.outcome = Some(if self.aborted { Outcome::Aborted } else { Outcome::Completed });
                    self.phase = Phase::Cleanup { item: 0 };
                }
                Phase::Cleanup { item } => {
                    // rtw89_hw_scan_release_pkt_list: per band, the wildcard
                    // template, then the SSID ones still in use.
                    let total = BANDS as u8 * (1 + 8);
                    if item >= total {
                        self.flush_held(&mut on);
                        self.phase = Phase::Done;
                        continue;
                    }
                    let (band, k) = (item as usize / 9, item as usize % 9);
                    let id = if k == 0 {
                        let w = self.pkts.wildcard[band];
                        (w != s::RTW89_SCANOFLD_PKT_NONE as u8).then_some(w)
                    } else {
                        self.pkts.band(band).get(k - 1).map(|x| x.0).filter(|&i| self.chip.id_in_use(i))
                    };
                    let Some(id) = id else { self.phase = Phase::Cleanup { item: item + 1 }; continue; };
                    if self.wait.is_none() {
                        if !self.send(m, dma, link, now, &pkt_offload_del_packet(id, link.seq))? {
                            return Ok(Step::More { wait_us: RING_POLL_US });
                        }
                        self.arm(Cond::PktOfld { id, op: PKT_OFLD_OP_DEL }, now);
                    }
                    match self.waited(now, "del pkt offload") {
                        None => return Ok(Step::More { wait_us: POLL_US }),
                        Some(Ok(())) => self.chip.release_id(id),
                        Some(Err(_)) => self.report.del_failures += 1,
                    }
                    if k == 0 { self.pkts.wildcard[band] = s::RTW89_SCANOFLD_PKT_NONE as u8; }
                    self.phase = Phase::Cleanup { item: item + 1 };
                }
                Phase::Done => return Ok(Step::Done(self.outcome.unwrap_or(Outcome::Completed))),
            }
        }
    }

    fn record_template(&mut self, item: u8, id: u8) {
        let band = item as usize % BANDS;
        if (item as usize) < BANDS {
            self.pkts.wildcard[band] = id;
        } else {
            let ssid = self.req.ssids[item as usize / BANDS - 1];
            // rtw89_is_6ghz_wildcard_probe_req.
            let wild6 = band == Band::G6 as usize && ssid.is_empty();
            let n = self.pkts.len[band] as usize;
            self.pkts.list[band][n] = (id, wild6);
            self.pkts.len[band] += 1;
        }
    }

    /// rtw89_hw_scan_start from `rtw89_mac_port_cfg_rx_sync(false)` through
    /// `rtw89_core_scan_start` up to its address CAM command.
    fn scan_start_regs(&mut self, m: &mut impl Mmio) {
        let v = m.read32(h::R_AX_PORT_CFG_P0);
        m.write32(h::R_AX_PORT_CFG_P0, v & !h::B_AX_TSF_UDT_EN);
        // rtw89_chip_rfk_scan(true) = rtw8852c_tssi_default_txagc(true).
        if self.chip.tssi_mode[0] || self.chip.tssi_mode[1] {
            let oft = bb_read(m, s::R_TXAGC_BB, s::B_TXAGC_BB_OFT);
            if oft != 0xc000 && oft != 0 {
                for _ in 0..6 {
                    self.chip.default_txagc_offset[0] = bb_read(m, s::R_TXAGC_BB, s::B_TXAGC_BB);
                    if self.chip.default_txagc_offset[0] != 0 { break; }
                }
            }
            let oft = bb_read(m, s::R_TXAGC_BB_S1, s::B_TXAGC_BB_S1_OFT);
            if oft != 0xc000 && oft != 0 {
                for _ in 0..6 {
                    self.chip.default_txagc_offset[1] = bb_read(m, s::R_TXAGC_BB_S1, s::B_TXAGC_BB_S1);
                    if self.chip.default_txagc_offset[1] != 0 { break; }
                }
            }
        }
        // rtw89_hci_recalc_int_mit while scanning: 0.
        m.write32(s::R_AX_INT_MIT_RX_V1, 0);
        // rtw89_phy_config_edcca(scan = true).
        self.edcca_bak = [
            bb_read(m, s::R_SEG0R_EDCCA_LVL, s::B_EDCCA_LVL_MSK0),
            bb_read(m, s::R_SEG0R_EDCCA_LVL, s::B_EDCCA_LVL_MSK1),
            bb_read(m, s::R_SEG0R_EDCCA_LVL, s::B_EDCCA_LVL_MSK3),
        ];
        bb_write(m, s::R_SEG0R_EDCCA_LVL, s::B_EDCCA_LVL_MSK0, s::EDCCA_MAX);
        bb_write(m, s::R_SEG0R_EDCCA_LVL, s::B_EDCCA_LVL_MSK1, s::EDCCA_MAX);
        bb_write(m, s::R_SEG0R_EDCCA_LVL, s::B_EDCCA_LVL_MSK3, s::EDCCA_MAX);
    }

    /// The rest of rtw89_hw_scan_start: RX filter, DIG suspended.
    fn scan_start_regs_after(&mut self, m: &mut impl Mmio) {
        let f = self.chip.rx_fltr & !s::B_AX_A_BCN_CHK_EN & !s::B_AX_A_BC & !s::B_AX_A_A1_MATCH;
        self.set_rx_fltr(m, f);
        self.dig_ctrl(m, true, false);
    }

    /// rtw89_hw_scan_complete_cb after the RX filter and the address CAM:
    /// the rest of `rtw89_core_scan_complete` (TSSI offsets, EDCCA), port
    /// RX sync on, DIG resumed.
    fn scan_complete_regs(&mut self, m: &mut impl Mmio) {
        if self.chip.tssi_mode[0] || self.chip.tssi_mode[1] {
            bb_write(m, s::R_P0_TSSI_TRK, s::B_P0_TSSI_OFT, self.chip.default_txagc_offset[0]);
            bb_write(m, s::R_P1_TSSI_TRK, s::B_P1_TSSI_OFT, self.chip.default_txagc_offset[1]);
            bb_write(m, s::R_P0_TSSI_TRK, s::B_P0_TSSI_OFT_EN, 0);
            bb_write(m, s::R_P0_TSSI_TRK, s::B_P0_TSSI_OFT_EN, 1);
            bb_write(m, s::R_P1_TSSI_TRK, s::B_P1_TSSI_OFT_EN, 0);
            bb_write(m, s::R_P1_TSSI_TRK, s::B_P1_TSSI_OFT_EN, 1);
        }
        bb_write(m, s::R_SEG0R_EDCCA_LVL, s::B_EDCCA_LVL_MSK0, self.edcca_bak[0]);
        bb_write(m, s::R_SEG0R_EDCCA_LVL, s::B_EDCCA_LVL_MSK1, self.edcca_bak[1]);
        bb_write(m, s::R_SEG0R_EDCCA_LVL, s::B_EDCCA_LVL_MSK3, self.edcca_bak[2]);
        let v = m.read32(h::R_AX_PORT_CFG_P0);
        m.write32(h::R_AX_PORT_CFG_P0, v | h::B_AX_TSF_UDT_EN);
        self.dig_ctrl(m, false, true);
    }

    /// rtw89_mac_set_rx_fltr for MAC 0.
    fn set_rx_fltr(&self, m: &mut impl Mmio, f: u32) {
        let v = m.read32(s::R_AX_RX_FLTR_OPT);
        m.write32(s::R_AX_RX_FLTR_OPT, (v & !s::B_AX_RX_FLTR_CFG_MASK) | (f & s::B_AX_RX_FLTR_CFG_MASK));
    }

    /// rtw89_phy_dig_ctrl for PHY 0 (no fixed PD threshold).
    fn dig_ctrl(&mut self, m: &mut impl Mmio, pause: bool, restore: bool) {
        if self.chip.dig_paused == pause { return; }
        let (en, pd) = if pause { (false, 0) } else { (self.chip.sta_assoc, if restore { self.chip.bak_dig as u32 } else { 0 }) };
        bb_write(m, s::R_SEG0R_PD, s::B_SEG0R_PD_LOWER_BOUND_MSK, pd);
        bb_write(m, s::R_SEG0R_PD, s::B_SEG0R_PD_SPATIAL_REUSE_EN_MSK, en as u32);
        self.chip.dig_paused = pause;
    }

    fn on_rx(&mut self, rx: Rx<'_>, on: &mut impl FnMut(Out<'_>)) {
        match rx {
            Rx::Frame(desc, bytes) => self.on_frame(desc, bytes, on),
            Rx::PpduStatus(desc, bytes) => self.on_ppdu(desc, bytes, on),
            Rx::C2h(ev) => {
                match ev {
                    Event::RecAck(c) if c.cat as u32 == h::H2C_CAT_MAC && c.class as u32 == h::H2C_CL_MAC_FW_OFLD
                        && c.func as u32 == s::H2C_FUNC_SCANOFLD => self.scan_seq += 1,
                    Event::DoneAck { cmd, ret } if cmd.cat as u32 == h::H2C_CAT_MAC && cmd.class as u32 == h::H2C_CL_MAC_FW_OFLD => {
                        match cmd.func as u32 {
                            s::H2C_FUNC_ADD_SCANOFLD_CH => self.complete(Cond::AddCh, ret as u32 & s::RTW89_C2H_SCAN_DONE_ACK_RETURN != 0),
                            s::H2C_FUNC_SCANOFLD => {
                                self.complete(Cond::Start, ret != 0);
                                // The start returned: run the events queued
                                // behind it now, so frames later in this RX
                                // batch see the channel they were heard on.
                                if self.phase == Phase::Start && ret == 0 && self.waited(0, "scan offload start") == Some(Ok(())) {
                                    self.phase = Phase::Running;
                                    self.run_queued(on);
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
                match parse_ofld(&ev) {
                    Some(Ofld::PktOfld(r)) => self.complete(Cond::PktOfld { id: r.id, op: r.op }, r.len == 0),
                    Some(Ofld::Scan(n)) => {
                        on(Out::Notify(n));
                        // rtw89_mac_c2h_scanofld_rsp_atomic.
                        if n.reason == Reason::EndScan { self.complete(Cond::Stop, n.status != SCAN_STATUS_SUCCESS); }
                        match self.phase {
                            Phase::Running => self.on_notify(n, on),
                            Phase::AddList | Phase::Start if self.nqueued < QUEUED_EVENTS => {
                                self.queued[self.nqueued] = (n, self.scan_seq);
                                self.nqueued += 1;
                            }
                            _ => self.report.events_dropped += 1,
                        }
                    }
                    None => if !matches!(ev, Event::RecAck(_) | Event::DoneAck { .. }) { on(Out::C2h(ev)); },
                }
            }
            Rx::Unhandled(_) => {}
        }
    }

    /// After a start command returned: drop the queued events of an
    /// earlier start, run the others.
    fn run_queued(&mut self, on: &mut impl FnMut(Out<'_>)) {
        let n = core::mem::replace(&mut self.nqueued, 0);
        for i in 0..n {
            let (ev, seq) = self.queued[i];
            if seq != self.scan_seq { self.report.events_dropped += 1; continue; }
            if self.phase == Phase::Running { self.on_notify(ev, on); }
        }
    }

    /// rtw89_mac_c2h_scanofld_rsp (the work-queue half).
    fn on_notify(&mut self, n: ScanNotify, _on: &mut impl FnMut(Out<'_>)) {
        let band = match n.band { 0 => Band::G2, 1 => Band::G5, _ => Band::G6 };
        match n.reason {
            Reason::EnterCh | Reason::EnterOp => {
                // rtw89_hw_scan_search_op_chan, then rtw89_assign_entity_chan.
                if band == self.op.band && n.pri_ch == self.op.primary_channel {
                    self.cur_band = self.op.band;
                    self.cur_ch = self.op.primary_channel;
                } else {
                    self.cur_band = band;
                    self.cur_ch = n.pri_ch;
                }
                self.last_band = self.cur_band;
                self.report.channels_entered += 1;
            }
            Reason::EndScan => {
                if self.abort_req || self.aborted { return; }
                if self.list_pos < self.list_len { self.phase = Phase::AddList; } else { self.phase = Phase::Restore; }
            }
            _ => {}
        }
    }

    fn frame_out<'b>(&self, desc: &'b RxDesc, bytes: &'b [u8], signal: Option<Signal>) -> ScanFrame<'b> {
        ScanFrame { desc, bytes, band: self.cur_band, channel: self.cur_ch,
            freq: crate::chan::channel_to_freq(self.cur_ch, self.cur_band), signal }
    }

    fn emit(&mut self, desc: &RxDesc, bytes: &[u8], signal: Option<Signal>, on: &mut impl FnMut(Out<'_>)) {
        self.report.frames += 1;
        if signal.is_some() { self.report.frames_with_signal += 1; }
        on(Out::Frame(self.frame_out(desc, bytes, signal)));
    }

    fn flush_held(&mut self, on: &mut impl FnMut(Out<'_>)) {
        if let Some((d, n)) = self.held.take() {
            let mut tmp = [0u8; PENDING_FRAME];
            tmp[..n].copy_from_slice(&self.held_buf[..n]);
            self.emit(&d, &tmp[..n], None, on);
        }
    }

    /// rtw89_core_rx for an 802.11 frame.
    fn on_frame(&mut self, desc: &RxDesc, bytes: &[u8], on: &mut impl FnMut(Out<'_>)) {
        if self.curr_ppdu != desc.ppdu_cnt {
            self.flush_held(on);
            self.curr_ppdu = desc.ppdu_cnt;
        }
        if ppdu::waits_for_report(desc) && bytes.len() <= PENDING_FRAME && self.held.is_none() {
            self.held_buf[..bytes.len()].copy_from_slice(bytes);
            self.held = Some((*desc, bytes.len()));
            return;
        }
        if ppdu::waits_for_report(desc) { self.report.held_overflow += 1; }
        self.emit(desc, bytes, None, on);
    }

    /// rtw89_core_rx_process_ppdu_sts and rtw89_core_rx_pending_skb.
    fn on_ppdu(&mut self, desc: &RxDesc, bytes: &[u8], on: &mut impl FnMut(Out<'_>)) {
        let p = ppdu::parse(desc, bytes);
        if self.curr_ppdu as u32 > s::RTW89_MAX_PPDU_CNT { return; }
        if let Some((d, n)) = self.held.take() {
            let sig = ppdu::matches(self.curr_ppdu, desc, &d).then(|| Signal::of(&p));
            let mut tmp = [0u8; PENDING_FRAME];
            tmp[..n].copy_from_slice(&self.held_buf[..n]);
            self.emit(&d, &tmp[..n], sig, on);
        }
    }
}

impl Reason {
    const fn notify(self) -> ScanNotify {
        ScanNotify { pri_ch: 0, reason: self, status: 0, period: 0, tx_fail: 0, air_density: 0, band: 0, mac_idx: 0 }
    }
}

/// `Bw` as `enum rtw89_bandwidth` (what the commands carry).
pub const fn bw_raw(bw: Bw) -> u8 { bw as u8 }
