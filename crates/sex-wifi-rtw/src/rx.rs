// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The receive path above the RX rings: the RX descriptor in front of every
//! packet, packets put together from their ring buffers (RXQ), and the TX
//! release reports (RPQ).
//!
//! An RX buffer starts with the 4-byte info word (`pcie::RxInfo`: bytes
//! written, first / last segment). The first buffer of a packet continues
//! with the RX descriptor (16 bytes, or 32 when its "long" bit is set), then
//! `drv_info_size` * 8 bytes of driver info, then the packet; further
//! buffers carry only packet bytes after their info word. The descriptor
//! says what the packet is (`PktType`): an 802.11 frame, a PPDU status
//! report, a firmware event (C2H), a release report... (Linux pci.c
//! `rtw89_pci_rxbd_deliver_skbs`, `rtw89_pci_release_tx_skbs`; core.c
//! `rtw89_core_query_rxdesc`, `rtw89_core_rx`.)
//!
//! Nothing is allocated: a packet is copied into the caller's buffer and
//! handed to a closure. The 802.11 handling of frames is `sex-wifi`'s.

use crate::hostif_regs as h;
use crate::pcie::{self, Dma, Layout, RxRing, RX_INFO_BYTES};
use crate::Mmio;

/// sizeof(struct rtw89_rxdesc_short) / sizeof(struct rtw89_rxdesc_long).
pub const RXD_SHORT_BYTES: usize = 16;
pub const RXD_LONG_BYTES: usize = 32;

const fn get(word: u32, mask: u32) -> u32 { (word & mask) >> mask.trailing_zeros() }

/// What a received packet is (enum rtw89_core_rx_type).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PktType {
    /// An 802.11 frame.
    Wifi,
    /// PHY / MAC status of the PPDU the preceding frames came in.
    PpduStatus,
    ChanInfo,
    BbScope,
    F2pTxCmd,
    Ss2Fw,
    TxReport,
    /// TX release report to the host (what RPQ carries).
    TxRelHost,
    DfsReport,
    TxRelCpu,
    /// A firmware event (`c2h`).
    C2h,
    Csi,
    Cqi,
    H2c,
    Fwdl,
    /// A value Linux has no name for.
    Unknown(u8),
}

impl PktType {
    pub const fn from_raw(v: u8) -> Self {
        match v as u32 {
            h::RTW89_CORE_RX_TYPE_WIFI => Self::Wifi,
            h::RTW89_CORE_RX_TYPE_PPDU_STAT => Self::PpduStatus,
            h::RTW89_CORE_RX_TYPE_CHAN_INFO => Self::ChanInfo,
            h::RTW89_CORE_RX_TYPE_BB_SCOPE => Self::BbScope,
            h::RTW89_CORE_RX_TYPE_F2P_TXCMD => Self::F2pTxCmd,
            h::RTW89_CORE_RX_TYPE_SS2FW => Self::Ss2Fw,
            h::RTW89_CORE_RX_TYPE_TX_REPORT => Self::TxReport,
            h::RTW89_CORE_RX_TYPE_TX_REL_HOST => Self::TxRelHost,
            h::RTW89_CORE_RX_TYPE_DFS_REPORT => Self::DfsReport,
            h::RTW89_CORE_RX_TYPE_TX_REL_CPU => Self::TxRelCpu,
            h::RTW89_CORE_RX_TYPE_C2H => Self::C2h,
            h::RTW89_CORE_RX_TYPE_CSI => Self::Csi,
            h::RTW89_CORE_RX_TYPE_CQI => Self::Cqi,
            h::RTW89_CORE_RX_TYPE_H2C => Self::H2c,
            h::RTW89_CORE_RX_TYPE_FWDL => Self::Fwdl,
            _ => Self::Unknown(v),
        }
    }
}

/// The RX descriptor as `rtw89_core_query_rxdesc` reads it on the 8852C
/// (`struct rtw89_rx_desc_info`). The last seven fields come from the long
/// descriptor and are zero on a short one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RxDesc {
    /// Bytes of the packet after descriptor and driver info.
    pub pkt_size: u16,
    /// Driver info between descriptor and packet, in 8-byte units.
    pub drv_info_size: u8,
    pub long_rxdesc: bool,
    /// Raw packet type (`pkt_type()` names it).
    pub pkt_type: u8,
    pub mac_info_valid: bool,
    /// Bandwidth (the 8852C's 3-bit field, `AX_RXD_BW_v1_MASK`).
    pub bw: u8,
    pub data_rate: u16,
    pub gi_ltf: u8,
    pub user_id: u8,
    pub sr_en: bool,
    /// Counter tying frames to their PPDU status report.
    pub ppdu_cnt: u8,
    pub ppdu_type: u8,
    pub free_run_cnt: u32,
    pub icv_err: bool,
    pub crc32_err: bool,
    pub hw_dec: bool,
    pub sw_dec: bool,
    pub addr1_match: bool,
    pub ampdu: bool,
    /// 802.11 frame type (management 0, control 1, data 2).
    pub frame_type: u8,
    pub addr_cam_valid: bool,
    pub addr_cam_id: u8,
    pub sec_cam_id: u8,
    pub mac_id: u8,
    pub rx_pl_id: u8,
    pub sec_type: u8,
}

impl RxDesc {
    /// Reads the descriptor at the start of `b` (the bytes after the info
    /// word). `None`: fewer bytes than the descriptor it announces.
    pub fn parse(b: &[u8]) -> Option<Self> {
        let w = |i: usize| b.get(i * 4..i * 4 + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
        let (d0, d1, d2, d3) = (w(0)?, w(1)?, w(2)?, w(3)?);
        let mut d = Self {
            pkt_size: get(d0, h::AX_RXD_RPKT_LEN_MASK) as u16,
            drv_info_size: get(d0, h::AX_RXD_DRV_INFO_SIZE_MASK) as u8,
            long_rxdesc: d0 & h::AX_RXD_LONG_RXD != 0,
            pkt_type: get(d0, h::AX_RXD_RPKT_TYPE_MASK) as u8,
            mac_info_valid: d0 & h::AX_RXD_MAC_INFO_VLD != 0,
            bw: get(d1, h::AX_RXD_BW_v1_MASK) as u8,
            data_rate: get(d1, h::AX_RXD_RX_DATARATE_MASK) as u16,
            gi_ltf: get(d1, h::AX_RXD_RX_GI_LTF_MASK) as u8,
            user_id: get(d1, h::AX_RXD_USER_ID_MASK) as u8,
            sr_en: d1 & h::AX_RXD_SR_EN != 0,
            ppdu_cnt: get(d1, h::AX_RXD_PPDU_CNT_MASK) as u8,
            ppdu_type: get(d1, h::AX_RXD_PPDU_TYPE_MASK) as u8,
            free_run_cnt: get(d2, h::AX_RXD_FREERUN_CNT_MASK),
            icv_err: d3 & h::AX_RXD_ICV_ERR != 0,
            crc32_err: d3 & h::AX_RXD_CRC32_ERR != 0,
            hw_dec: d3 & h::AX_RXD_HW_DEC != 0,
            sw_dec: d3 & h::AX_RXD_SW_DEC != 0,
            addr1_match: d3 & h::AX_RXD_A1_MATCH != 0,
            ampdu: d3 & h::AX_RXD_AMPDU != 0,
            ..Self::default()
        };
        if d.long_rxdesc {
            let (d4, d5, d7) = (w(4)?, w(5)?, w(7)?);
            d.frame_type = get(d4, h::AX_RXD_TYPE_MASK) as u8;
            d.addr_cam_valid = d5 & h::AX_RXD_ADDR_CAM_VLD != 0;
            d.addr_cam_id = get(d5, h::AX_RXD_ADDR_CAM_MASK) as u8;
            d.sec_cam_id = get(d5, h::AX_RXD_SEC_CAM_IDX_MASK) as u8;
            d.mac_id = get(d5, h::AX_RXD_MAC_ID_MASK) as u8;
            d.rx_pl_id = get(d5, h::AX_RXD_RX_PL_ID_MASK) as u8;
            d.sec_type = get(d7, h::AX_RXD_SEC_TYPE_MASK) as u8;
        }
        Some(d)
    }

    pub const fn pkt_type(&self) -> PktType { PktType::from_raw(self.pkt_type) }

    /// Bytes of the descriptor itself.
    pub const fn rxd_len(&self) -> usize { if self.long_rxdesc { RXD_LONG_BYTES } else { RXD_SHORT_BYTES } }

    /// Where the packet starts, counted from the descriptor: behind the
    /// descriptor and the driver info. (Linux also adds a "shift" it never
    /// reads from an 802.11ax descriptor, so it is always 0.)
    pub const fn payload_offset(&self) -> usize { self.rxd_len() + ((self.drv_info_size as usize) << 3) }
}

/// Counters of the receive path, for the log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RxStats {
    /// Whole packets handed to the caller.
    pub packets: u32,
    /// Ring buffers read.
    pub buffers: u32,
    /// A first segment while a packet was open, a continuation with none
    /// open (Linux logs "unexpected" and drops both).
    pub out_of_order: u32,
    /// A buffer too short for its descriptor, or data that does not fit the
    /// packet the descriptor announced (Linux "drop rx data due to invalid
    /// length").
    pub bad_length: u32,
}

/// RXQ: frames and firmware events, put together from their segments.
pub struct RxQueue {
    pub ring: RxRing,
    /// The open packet's descriptor and the bytes of it copied so far.
    open: Option<(RxDesc, usize)>,
    pub stats: RxStats,
}

impl RxQueue {
    pub fn new(l: &Layout) -> Self { Self { ring: RxRing::new(l, pcie::RXQ), open: None, stats: RxStats::default() } }

    /// Reads up to `budget` filled buffers and gives `visit` every packet
    /// they complete: its descriptor and its bytes (in `buf`). Then hands
    /// the buffers back to the chip. Returns the buffers read.
    ///
    /// `buf` holds a packet while its segments arrive, so a caller must
    /// pass the same buffer on every call; `pcie::RX_BUF_BYTES` holds any
    /// packet (a larger one is dropped and counted).
    pub fn poll(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, l: &Layout, buf: &mut [u8], budget: u16,
        mut visit: impl FnMut(&RxDesc, &[u8])) -> u16
    {
        let n = self.ring.ready(m).min(budget);
        for k in 0..n {
            let i = (self.ring.wp + k) % self.ring.len;
            self.take(dma, l, i, buf, &mut visit);
        }
        if n > 0 {
            self.ring.wp = (self.ring.wp + n) % self.ring.len;
            m.write16(pcie::RX_REGS[self.ring.q].idx, self.ring.wp);
        }
        n
    }

    /// One ring buffer (rtw89_pci_rxbd_deliver_skbs).
    fn take(&mut self, dma: &mut impl Dma, l: &Layout, i: u16, buf: &mut [u8], visit: &mut impl FnMut(&RxDesc, &[u8])) {
        let q = self.ring.q;
        let off = l.rx_buffer(q, i);
        let info = read_info(dma, off);
        self.stats.buffers += 1;
        // Bytes the chip wrote, never more than the buffer holds.
        let written = (info.len as usize).min(l.rx_buf_bytes[q] as usize);
        let (desc, have, start) = if info.first {
            if self.open.take().is_some() { self.stats.out_of_order += 1; return; }
            let mut raw = [0u8; RXD_LONG_BYTES];
            let avail = written.saturating_sub(RX_INFO_BYTES).min(RXD_LONG_BYTES);
            dma.read(off + RX_INFO_BYTES as u64, &mut raw[..avail]);
            let Some(desc) = RxDesc::parse(&raw[..avail]) else { self.stats.bad_length += 1; return; };
            (desc, 0, RX_INFO_BYTES + desc.payload_offset())
        } else {
            let Some((desc, have)) = self.open.take() else { self.stats.out_of_order += 1; return; };
            (desc, have, RX_INFO_BYTES)
        };
        if written < start { self.stats.bad_length += 1; return; }
        let mut copy = written - start;
        // The packet's room is what its descriptor announced.
        let room = (desc.pkt_size as usize).min(buf.len()).saturating_sub(have);
        if copy > room {
            // Linux: a single-buffer packet is cut to the announced size,
            // anything else is dropped.
            if info.first && info.last && desc.pkt_size as usize <= buf.len() {
                copy = desc.pkt_size as usize;
            } else {
                self.stats.bad_length += 1;
                return;
            }
        }
        dma.read(off + start as u64, &mut buf[have..have + copy]);
        let have = have + copy;
        if info.last {
            self.stats.packets += 1;
            visit(&desc, &buf[..have]);
        } else {
            self.open = Some((desc, have));
        }
    }
}

fn read_info(dma: &mut impl Dma, off: u64) -> pcie::RxInfo {
    let mut w = [0u8; RX_INFO_BYTES];
    dma.read(off, &mut w);
    pcie::rx_info(u32::from_le_bytes(w))
}

/// sizeof(struct rtw89_pci_rpp_fmt): one release report.
pub const RPP_BYTES: usize = 4;

/// One TX release report (`rtw89_pci_parse_rpp`): the TX descriptor page
/// `seq` of the queue `qsel` is done with status `tx_status` (0 = sent and
/// acknowledged).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReleaseReport {
    pub seq: u16,
    pub qsel: u8,
    pub tx_status: u8,
    pub mac_id: u8,
    pub polluted: bool,
}

impl ReleaseReport {
    pub const fn from_word(w: u32) -> Self {
        Self {
            seq: get(w, h::RTW89_PCI_RPP_SEQ) as u16,
            qsel: get(w, h::RTW89_PCI_RPP_QSEL) as u8,
            tx_status: get(w, h::RTW89_PCI_RPP_TX_STATUS) as u8,
            mac_id: get(w, h::RTW89_PCI_RPP_MACID) as u8,
            polluted: w & h::RTW89_PCI_RPP_POLLUTED != 0,
        }
    }
}

/// RPQ: the chip's TX release reports. Every buffer is one whole packet: a
/// descriptor and then 4-byte reports to the end of what was written.
pub struct ReleaseQueue {
    pub ring: RxRing,
    pub reports: u32,
    /// Buffers that were not a whole packet, or too short for their
    /// descriptor. Linux then gives up on everything pending
    /// ("failed to release TX skbs") and so does `poll`.
    pub bad_buffers: u32,
}

impl ReleaseQueue {
    pub fn new(l: &Layout) -> Self { Self { ring: RxRing::new(l, pcie::RPQ), reports: 0, bad_buffers: 0 } }

    /// Reads every pending buffer and gives `visit` each report
    /// (rtw89_pci_release_tx / rtw89_pci_release_tx_skbs). Returns the
    /// buffers handed back to the chip.
    pub fn poll(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, l: &Layout, mut visit: impl FnMut(ReleaseReport)) -> u16 {
        let q = self.ring.q;
        let n = self.ring.ready(m);
        for k in 0..n {
            let off = l.rx_buffer(q, (self.ring.wp + k) % self.ring.len);
            let info = read_info(dma, off);
            let written = (info.len as usize).min(l.rx_buf_bytes[q] as usize);
            let mut raw = [0u8; RXD_LONG_BYTES];
            let avail = written.saturating_sub(RX_INFO_BYTES).min(RXD_LONG_BYTES);
            dma.read(off + RX_INFO_BYTES as u64, &mut raw[..avail]);
            let desc = if info.first && info.last { RxDesc::parse(&raw[..avail]) } else { None };
            // Linux skips the rest of what is pending on a bad buffer.
            let Some(desc) = desc else { self.bad_buffers += 1; break; };
            let mut at = RX_INFO_BYTES + desc.payload_offset();
            while at + RPP_BYTES <= written {
                let mut w = [0u8; RPP_BYTES];
                dma.read(off + at as u64, &mut w);
                self.reports += 1;
                visit(ReleaseReport::from_word(u32::from_le_bytes(w)));
                at += RPP_BYTES;
            }
        }
        if n > 0 {
            self.ring.wp = (self.ring.wp + n) % self.ring.len;
            m.write16(pcie::RX_REGS[q].idx, self.ring.wp);
        }
        n
    }
}
