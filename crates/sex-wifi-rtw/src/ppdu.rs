// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Signal strength of received frames, from the PPDU status reports the
//! chip sends after the frames of a PPDU (`rx::PktType::PpduStatus`), as
//! Linux rtw89 attaches it on the 8852C (core.c
//! `rtw89_core_rx_process_ppdu_sts`, `rtw89_core_rx_process_mac_ppdu`,
//! `rtw89_core_rx_process_phy_ppdu`, `rtw89_core_update_phy_ppdu`,
//! `rtw89_core_rx_ppdu_match`, `rtw89_core_rx_pending_skb`; rtw8852c.c
//! `rtw8852c_query_ppdu`):
//!
//! - A report starts with the MAC info when its descriptor says so (8
//!   bytes, then 4 per user, padded to 8, then 96 bytes of RX counters if
//!   valid, then the PLCP), then the PHY status: header word 0 (IE map 4:0,
//!   valid 7, length in 8-byte units 15:8, average RSSI 31:24), word 1 (RSSI
//!   of path A 7:0, B 15:8).
//! - A report that does not parse leaves all RSSI values 0; Linux still
//!   applies it to the frames it matches (signal -110 dBm).
//! - A frame matches the report when the PPDU counter is the current one
//!   and its rate index, guard interval and bandwidth equal the report's.
//! - Signal (dBm) = (max(RSSI A, RSSI B) >> 1) - 110; the chain signals the
//!   same per path.

use crate::rx::RxDesc;
use crate::scan_regs as s;

const fn get(word: u32, mask: u32) -> u32 { (word & mask) >> mask.trailing_zeros() }

fn word(b: &[u8], i: usize) -> Option<u32> {
    b.get(i * 4..i * 4 + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
}

/// The 8852C's `ppdu_max_usr`.
pub const PPDU_MAX_USR: u32 = 8;

/// What a PPDU status report gives (`struct rtw89_rx_phy_ppdu`, the parts
/// read on the 8852C).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhyPpdu {
    /// The PHY status header parsed (valid bit, length match).
    pub valid: bool,
    /// Raw RSSI values (dBm = (raw >> 1) - 110).
    pub rssi_avg: u8,
    pub rssi: [u8; 2],
    /// PHY status IE map.
    pub ie: u8,
    /// From the MAC info's first user with a valid MAC id.
    pub has_data: bool,
    pub has_bcn: bool,
}

/// Parses one PPDU status report (the bytes behind its RX descriptor).
/// Returns what Linux has after `rtw89_core_rx_process_ppdu_sts`'s parse
/// steps: on any failure the RSSI values stay 0 and `valid` is false.
pub fn parse(desc: &RxDesc, b: &[u8]) -> PhyPpdu {
    let mut p = PhyPpdu::default();
    let mut off = 0usize;
    if desc.mac_info_valid {
        let (Some(w0), Some(w1)) = (word(b, 0), word(b, 1)) else { return p };
        let rx_cnt_valid = w0 & s::RTW89_RXINFO_W0_RX_CNT_VLD != 0;
        let plcp = (get(w1, s::RTW89_RXINFO_W1_PLCP_LEN) << 3) as usize;
        let usr_num = get(w0, s::RTW89_RXINFO_W0_USR_NUM);
        if usr_num > PPDU_MAX_USR { return p; }
        for i in 0..usr_num as usize {
            let Some(u) = word(b, 2 + i) else { return p };
            if u & s::RTW89_RXINFO_USER_MAC_ID_VALID == 0 { continue; }
            p.has_data = u & s::RTW89_RXINFO_USER_DATA != 0;
            p.has_bcn = u & s::RTW89_RXINFO_USER_BCN != 0;
            break;
        }
        off = s::RTW89_PPDU_MAC_INFO_SIZE as usize + usr_num as usize * s::RTW89_PPDU_MAC_INFO_USR_SIZE as usize;
        if usr_num & 1 != 0 { off += s::RTW89_PPDU_MAC_INFO_USR_SIZE as usize; }
        if rx_cnt_valid { off += s::RTW89_PPDU_MAC_RX_CNT_SIZE as usize; }
        off += plcp;
        if off > b.len() { return p; }
    }
    let phy = &b[off..];
    let (Some(w0), Some(w1)) = (word(phy, 0), word(phy, 1)) else { return p };
    if w0 & s::RTW89_PHY_STS_HDR_W0_VALID == 0 { return p; }
    if (get(w0, s::RTW89_PHY_STS_HDR_W0_LEN) << 3) as usize != phy.len() { return p; }
    p.valid = true;
    p.ie = get(w0, s::RTW89_PHY_STS_HDR_W0_IE_MAP) as u8;
    p.rssi_avg = get(w0, s::RTW89_PHY_STS_HDR_W0_RSSI_AVG) as u8;
    p.rssi = [get(w1, s::RTW89_PHY_STS_HDR_W1_RSSI_A) as u8, get(w1, s::RTW89_PHY_STS_HDR_W1_RSSI_B) as u8];
    p
}

/// RTW89_RSSI_RAW_TO_DBM.
pub const fn raw_to_dbm(raw: u8) -> i8 { ((raw >> s::RSSI_FACTOR) as i8).wrapping_sub(s::MAX_RSSI as i8) }

/// What `rtw8852c_query_ppdu` puts in the RX status of a matched frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signal {
    /// dBm, from the stronger path.
    pub signal: i8,
    pub chain: [i8; 2],
    /// The report parsed (false: Linux applied all-zero RSSI values).
    pub report_valid: bool,
}

impl Signal {
    pub fn of(p: &PhyPpdu) -> Self {
        Self { signal: raw_to_dbm(p.rssi[0].max(p.rssi[1])), chain: [raw_to_dbm(p.rssi[0]), raw_to_dbm(p.rssi[1])],
            report_valid: p.valid }
    }
}

/// The rate index Linux compares (`rx_status->rate_idx` before the band
/// conversion): legacy index, HT MCS, or VHT/HE MCS by the rate's mode.
pub const fn rate_idx(data_rate: u16) -> u8 {
    let r = data_rate as u32;
    match get(r, s::DATA_RATE_MODE_CTRL_MASK) {
        s::DATA_RATE_MODE_NON_HT => get(r, s::DATA_RATE_NOT_HT_IDX_MASK) as u8,
        s::DATA_RATE_MODE_HT => get(r, s::DATA_RATE_HT_IDX_MASK) as u8,
        _ => get(r, s::DATA_RATE_VHT_HE_IDX_MASK) as u8,
    }
}

/// rtw89_rxdesc_to_nl_he_gi: NL80211_RATE_INFO_HE_GI_0_8 = 0, _1_6 = 1,
/// _3_2 = 2. An unknown value gives 3.2 for a frame (`rx_status` true) and
/// 0xff for a report, so the two never match on it.
pub const fn he_gi(gi_ltf: u8, rx_status: bool) -> u8 {
    match gi_ltf as u32 {
        s::RTW89_GILTF_SGI_4XHE08 | s::RTW89_GILTF_2XHE08 | s::RTW89_GILTF_1XHE08 => 0,
        s::RTW89_GILTF_2XHE16 | s::RTW89_GILTF_1XHE16 => 1,
        s::RTW89_GILTF_LGI_4XHE32 => 2,
        _ => if rx_status { 2 } else { 0xff },
    }
}

/// rtw89_hw_to_rate_info_bw (as a width code: 20, 40, 80, 160 MHz = 0..3).
pub const fn rate_info_bw(hw_bw: u8) -> u8 {
    match hw_bw { 3 => 3, 2 => 2, 1 => 1, _ => 0 }
}

/// rtw89_core_rx_ppdu_match, with `curr` the current PPDU counter.
pub fn matches(curr: u8, report: &RxDesc, frame: &RxDesc) -> bool {
    curr == report.ppdu_cnt
        && rate_idx(frame.data_rate) == rate_idx(report.data_rate)
        && he_gi(frame.gi_ltf, true) == he_gi(report.gi_ltf, false)
        && rate_info_bw(frame.bw) == rate_info_bw(report.bw)
}

/// Linux holds a frame for its PPDU status report when it has a long
/// descriptor and is a management or data frame (`PPDU_FILTER_BITMAP`).
pub const fn waits_for_report(d: &RxDesc) -> bool {
    d.long_rxdesc && (1u32 << (d.frame_type & 0x1f)) & s::PPDU_FILTER_BITMAP != 0
}
