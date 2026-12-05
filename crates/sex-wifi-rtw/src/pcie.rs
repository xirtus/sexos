// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The RTL8852C's PCIe host interface: the PHY and power-save settings it
//! needs before DMA, the buffer-descriptor (BD) rings it moves data through,
//! and the firmware-command channel (CH12) the firmware download and every
//! host-to-chip command use.
//!
//! Thirteen TX rings (eight access-category rings ACH0-7, management CH8/CH9,
//! CH10/CH11, firmware commands CH12) and two RX rings (RXQ for frames and
//! firmware events, RPQ for TX release reports). A TX BD is 8 bytes: length,
//! options (last-segment flag, address bits 39:32) and the low 32 address bits.
//! An RX BD is the same shape with the buffer size; the chip writes a 4-byte
//! info word at the start of each buffer.

use crate::regs as r;
use crate::seq::{s, s_cut_a, Op, Step};
use crate::Mmio;

pub const TX_CHANNELS: usize = 13;
pub const CH12: usize = 12;
pub const RXQ: usize = 0;
pub const RPQ: usize = 1;
pub const BD_BYTES: u64 = 8;
/// Every TX ring, CH12 included, has 256 BDs and each RX ring 256 buffers of
/// `RX_BUF_BYTES` (rtw89's RTW89_PCI_TXBD_NUM_MAX / RXBD_NUM_MAX / RX_BUF_SIZE).
pub const TXBD_NUM: u16 = 256;
pub const RXBD_NUM: u16 = 256;
/// Largest frame (A-MSDU) plus the 40-byte long RX descriptor and the 4-byte info word.
pub const RX_BUF_BYTES: u32 = 11454 + 40 + 4;
/// The 16-byte descriptor in front of every firmware command.
pub const FWCMD_DESC_BYTES: usize = 16;
/// One firmware-command buffer: descriptor + 8-byte command header + payload.
pub const FWCMD_BUF_BYTES: u32 = 2048;

/// Registers of one TX ring: BD count (16-bit), index, BD-RAM share, address low/high.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TxRegs { pub num: u32, pub idx: u32, pub bdram: u32, pub desa: u32 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RxRegs { pub num: u32, pub idx: u32, pub desa: u32 }

const fn tx(num: u32, idx: u32, bdram: u32, desa: u32) -> TxRegs { TxRegs { num, idx, bdram, desa } }

/// The 8852C ("v1") ring registers, in channel order ACH0..ACH7, CH8..CH12.
pub const TX_REGS: [TxRegs; TX_CHANNELS] = [
    tx(0x1024, 0x1058, 0x1300, 0x1230), tx(0x1026, 0x105c, 0x1304, 0x1238),
    tx(0x1028, 0x1060, 0x1308, 0x1240), tx(0x102a, 0x1064, 0x130c, 0x1248),
    tx(0x102c, 0x1068, 0x1310, 0x1250), tx(0x102e, 0x106c, 0x1314, 0x1258),
    tx(0x1030, 0x1070, 0x1318, 0x1260), tx(0x1032, 0x1074, 0x131c, 0x1268),
    tx(0x1034, 0x1078, 0x1320, 0x1270), tx(0x1036, 0x107c, 0x1324, 0x1278),
    tx(0x1438, 0x11d0, 0x1420, 0x1458), tx(0x143a, 0x11d4, 0x1424, 0x1460),
    tx(0x1038, 0x1080, 0x1328, 0x1280),
];
pub const RX_REGS: [RxRegs; 2] = [
    RxRegs { num: 0x1210, idx: 0x1218, desa: 0x1220 },
    RxRegs { num: 0x1212, idx: 0x121c, desa: 0x1228 },
];

/// How the chip's on-die BD cache is shared between TX rings: (start, max, min).
pub const BD_RAM: [(u8, u8, u8); TX_CHANNELS] = [
    (0, 5, 2), (5, 5, 2), (10, 5, 2), (15, 5, 2), (20, 5, 2), (25, 5, 2), (30, 5, 2), (35, 5, 2),
    (40, 5, 1), (45, 5, 1), (50, 5, 1), (55, 5, 1), (60, 4, 1),
];

/// The hardware's position in a ring sits in bits 27:16 of the index register.
pub fn hw_index(idx_reg: u32) -> u16 { ((idx_reg >> 16) & 0xfff) as u16 }

// PCIe host-interface registers used here.
pub const HAXI_INIT_CFG1: u32 = 0x1000;
pub const RST_BDRAM: u32 = 1 << 3;
pub const TXHCI_EN: u32 = 1 << 7;
pub const RXHCI_EN: u32 = 1 << 15;
pub const RXBD_MODE_SEP: u32 = 1 << 14;
pub const STOP_AXI_MST: u32 = 1 << 17;
pub const HAXI_DMA_STOP1: u32 = 0x1010;
pub const STOP_TX_ALL1: u32 = 0x7ff << 8; // ACH0-7, CH8, CH9, CH12
pub const STOP_CH12: u32 = 1 << 18;
pub const STOP_WPDMA: u32 = 1 << 19;
pub const TXBD_RWPTR_CLR1: u32 = 0x1014;
pub const HAXI_DMA_BUSY1: u32 = 0x101c;
pub const HAXI_DMA_STOP2: u32 = 0x11c0;
pub const TXBD_RWPTR_CLR2: u32 = 0x11c4;
pub const HAXI_DMA_BUSY2: u32 = 0x11c8;
pub const RXBD_RWPTR_CLR: u32 = 0x1200;
pub const HAXI_EXP_CTRL: u32 = 0x1204;
pub const HAXI_DMA_BUSY3: u32 = 0x1208;
pub const WP_ADDR_H_SEL0_3: u32 = 0x1334;
pub const PCIE_PS_CTRL: u32 = 0x3008;
pub const PCIE_BG_CLR: u32 = 0x303c;
pub const HCI_OPT_CTRL: u32 = 0x0074;
pub const HCI_BG_CTRL: u32 = 0x0078;
pub const RAC_G1: u32 = 0x3800;
pub const RAC_G2: u32 = 0x3880;
/// PCIe I/O recovery watchdog: 6 ms in 12 MHz ticks.
pub const IO_RCY_TICKS: u32 = 72_000;

const POLL_US: u32 = 100;

/// Host-interface setup before the rings are written (rtw89 "mac_pre_init"
/// for the 8852C): PHY deglitch off, L1/L2 power-save behaviour, I/O
/// recovery watchdogs, DMA stopped and idle, ring indexes cleared, DMA modes.
pub const PRE_RINGS: &[Step] = &[
    s("deglitch g1", Op::Clear16(RAC_G1 + 0x24 * 2, 0x0f00)),
    s("deglitch g2", Op::Clear16(RAC_G2 + 0x24 * 2, 0x0f00)),
    s("hci ldo in l2", Op::Clear(r::SYS_SDIO_CTRL, 1 << 15)),
    s("hci wake", Op::Set(HCI_OPT_CTRL, 1 << 5)),
    s("autoload hang set", Op::Set(PCIE_BG_CLR, 1 << 4)),
    s("autoload hang clear", Op::Clear(PCIE_BG_CLR, 1 << 4)),
    s_cut_a("l1/l2 vmain", Op::Set(r::SYS_SDIO_CTRL, 1 << 13)),
    s_cut_a("pmc unmask", Op::Set(r::PMC_DBG_CTRL2, r::SYSON_DIS_PMCR_WRMSK)),
    s_cut_a("gen2 force ib", Op::Set(HCI_BG_CTRL, 1 << 4)),
    s_cut_a("pmc mask", Op::Clear(r::PMC_DBG_CTRL2, r::SYSON_DIS_PMCR_WRMSK)),
    s("l1 entry by request", Op::Clear(PCIE_PS_CTRL, 1 << 2)),
    s("dmac0 exits l1", Op::Set(PCIE_PS_CTRL, 1 << 6)),
    s("io rcy timer m1", Op::Write(0x3104, IO_RCY_TICKS)),
    s("io rcy timer m2", Op::Write(0x3110, IO_RCY_TICKS)),
    s("io rcy timer e0", Op::Write(0x311c, IO_RCY_TICKS)),
    s("io rcy m1", Op::Set(0x3100, 1 << 3)),
    s("io rcy m2", Op::Set(0x310c, 1 << 3)),
    s("io rcy e0", Op::Set(0x3118, 1 << 3)),
    s("io rcy s1 off", Op::Clear(0x3124, 1 << 3)),
    s("stop wpdma", Op::Set(HAXI_DMA_STOP1, STOP_WPDMA)),
    s("stop axi", Op::Set(HAXI_INIT_CFG1, STOP_AXI_MST)),
    s("hci dma off", Op::Clear(HAXI_INIT_CFG1, TXHCI_EN | RXHCI_EN)),
    s("tx dma idle", Op::WaitClear(HAXI_DMA_BUSY1, STOP_TX_ALL1, POLL_US)),
    s("ch10/11 idle", Op::WaitClear(HAXI_DMA_BUSY2, 0x3, POLL_US)),
    s("rx dma idle", Op::WaitClear(HAXI_DMA_BUSY3, 0x3, POLL_US)),
    s("clear tx indexes", Op::Set(TXBD_RWPTR_CLR1, 0x7ff)),
    s("clear ch10/11 indexes", Op::Set(TXBD_RWPTR_CLR2, 0x3)),
    s("clear rx indexes", Op::Set(RXBD_RWPTR_CLR, 0x3)),
    s("rx packet mode", Op::Clear(HAXI_INIT_CFG1, RXBD_MODE_SEP)),
    s("tx burst 256b", Op::Field(HAXI_INIT_CFG1, 0x3, 2)),
    s("rx burst 128b", Op::Field(HAXI_INIT_CFG1, 0x300, 1 << 8)),
    s("8 tags", Op::Field(HAXI_EXP_CTRL, 0x7, 7)),
    s("wd idle 256ns", Op::Field(HAXI_INIT_CFG1, 0xf000_0000, 1 << 28)),
    s("wd active 256ns", Op::Field(HAXI_INIT_CFG1, 0x0f00_0000, 1 << 24)),
    s("8-byte address info", Op::Set(0x8810, 1 << 0)),
    s("wd address length", Op::Clear(0x9a00, 1 << 1)),
];

/// After the rings are written: reset the BD cache, open only the firmware
/// command channel, start DMA.
pub const POST_RINGS: &[Step] = &[
    s("bd ram reset", Op::Set(HAXI_INIT_CFG1, RST_BDRAM)),
    s("bd ram reset done", Op::WaitClear(HAXI_INIT_CFG1, RST_BDRAM, POLL_US)),
    s("stop tx rings", Op::Set(HAXI_DMA_STOP1, STOP_TX_ALL1)),
    s("stop ch10/11", Op::Set(HAXI_DMA_STOP2, 0x3)),
    s("open fw command ring", Op::Clear(HAXI_DMA_STOP1, STOP_CH12)),
    s("start axi", Op::Clear(HAXI_INIT_CFG1, STOP_AXI_MST)),
    s("hci dma on", Op::Set(HAXI_INIT_CFG1, TXHCI_EN | RXHCI_EN)),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutError {
    /// The region is smaller than the rings and buffers need.
    TooSmall { need: u64, have: u64 },
    /// A ring length that is zero or beyond 4095 entries.
    RingLength,
}

/// Where everything lives in the leased DMA region (offsets from its start).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub tx_ring: [u64; TX_CHANNELS],
    pub tx_len: [u16; TX_CHANNELS],
    pub rx_ring: [u64; 2],
    pub rx_len: [u16; 2],
    pub rx_buf: [u64; 2],
    pub rx_buf_bytes: [u32; 2],
    /// One buffer per CH12 BD.
    pub fwcmd_buf: u64,
    pub bytes: u64,
}

const fn align(v: u64, a: u64) -> u64 { (v + a - 1) & !(a - 1) }

impl Layout {
    /// The vendor driver's sizes: 256 BDs per ring, 256 full-size buffers per
    /// RX queue (about 5.9 MiB in all). Use this unless a test needs less.
    pub fn standard(region_bytes: u64) -> Result<Self, LayoutError> {
        Self::plan(TXBD_NUM, RXBD_NUM, RXBD_NUM, RX_BUF_BYTES, region_bytes)
    }

    /// Plans the region: 13 TX rings (CH12 with `fwcmd` entries, the rest
    /// `TXBD_NUM`), RXQ with `rxq` buffers of `RX_BUF_BYTES`, RPQ with `rpq`
    /// buffers of `rpq_bytes`, and the firmware-command buffers.
    pub fn plan(fwcmd: u16, rxq: u16, rpq: u16, rpq_bytes: u32, region_bytes: u64) -> Result<Self, LayoutError> {
        for n in [fwcmd, rxq, rpq] { if n == 0 || n > 0xfff { return Err(LayoutError::RingLength); } }
        let mut at = 0u64;
        let mut tx_ring = [0; TX_CHANNELS];
        let mut tx_len = [TXBD_NUM; TX_CHANNELS];
        tx_len[CH12] = fwcmd;
        for ch in 0..TX_CHANNELS {
            tx_ring[ch] = at;
            at = align(at + tx_len[ch] as u64 * BD_BYTES, 256);
        }
        let rx_len = [rxq, rpq];
        let mut rx_ring = [0; 2];
        for q in 0..2 { rx_ring[q] = at; at = align(at + rx_len[q] as u64 * BD_BYTES, 256); }
        let rx_buf_bytes = [RX_BUF_BYTES, rpq_bytes];
        let mut rx_buf = [0; 2];
        for q in 0..2 {
            at = align(at, 4096);
            rx_buf[q] = at;
            at += rx_len[q] as u64 * align(rx_buf_bytes[q] as u64, 64);
        }
        at = align(at, 4096);
        let fwcmd_buf = at;
        at += fwcmd as u64 * FWCMD_BUF_BYTES as u64;
        if at > region_bytes { return Err(LayoutError::TooSmall { need: at, have: region_bytes }); }
        Ok(Self { tx_ring, tx_len, rx_ring, rx_len, rx_buf, rx_buf_bytes, fwcmd_buf, bytes: at })
    }

    /// Offset of RX buffer `i` of queue `q`.
    pub fn rx_buffer(&self, q: usize, i: u16) -> u64 { self.rx_buf[q] + i as u64 * align(self.rx_buf_bytes[q] as u64, 64) }
    pub fn fwcmd_buffer(&self, i: u16) -> u64 { self.fwcmd_buf + i as u64 * FWCMD_BUF_BYTES as u64 }
}

/// The DMA region as the driver sees it (offsets from its start).
pub trait Dma {
    fn write(&mut self, offset: u64, bytes: &[u8]);
    fn read(&mut self, offset: u64, out: &mut [u8]);
}

/// One 8-byte BD: 16-bit length, options (bits 13:6 = address bits 39:32,
/// `last` sets bit 14 on TX), 32-bit address low.
pub fn bd(len: u16, bus: u64, last: bool) -> [u8; 8] {
    let opt = (((bus >> 32) as u16 & 0xff) << 6) | if last { 1 << 14 } else { 0 };
    let mut b = [0u8; 8];
    b[0..2].copy_from_slice(&len.to_le_bytes());
    b[2..4].copy_from_slice(&opt.to_le_bytes());
    b[4..8].copy_from_slice(&(bus as u32).to_le_bytes());
    b
}

/// Writes every RX BD (each pointing at its buffer). Done before the rings are
/// handed to the chip; `base` is the region's bus address.
pub fn post_rx_buffers(dma: &mut impl Dma, l: &Layout, base: u64) {
    for q in 0..2 {
        for i in 0..l.rx_len[q] {
            let b = bd(l.rx_buf_bytes[q] as u16, base + l.rx_buffer(q, i), false);
            dma.write(l.rx_ring[q] + i as u64 * BD_BYTES, &b);
        }
    }
}

/// Tells the chip where every ring is and how long, and how the BD cache is
/// shared. Straight-line writes; runs between `PRE_RINGS` and `POST_RINGS`.
pub fn program_rings(m: &mut impl Mmio, l: &Layout, base: u64) {
    for ch in 0..TX_CHANNELS {
        let t = TX_REGS[ch];
        let (start, max, min) = BD_RAM[ch];
        m.write16(t.num, l.tx_len[ch]);
        m.write32(t.bdram, start as u32 | (max as u32) << 8 | (min as u32) << 16);
        let bus = base + l.tx_ring[ch];
        m.write32(t.desa, bus as u32);
        m.write32(t.desa + 4, (bus >> 32) as u32);
    }
    for q in 0..2 {
        let x = RX_REGS[q];
        m.write16(x.num, l.rx_len[q]);
        let bus = base + l.rx_ring[q];
        m.write32(x.desa, bus as u32);
        m.write32(x.desa + 4, (bus >> 32) as u32);
    }
    // Write-pointer address selectors 0..15 map to themselves.
    for i in (0..16u32).step_by(4) {
        m.write32(WP_ADDR_H_SEL0_3 + i, i | (i + 1) << 8 | (i + 2) << 16 | (i + 3) << 24);
    }
}

/// The 16-byte descriptor in front of a firmware command: payload length and
/// whether it is a firmware-download packet (type 14) or a command (type 13).
pub fn fwcmd_desc(payload_len: usize, fw_download: bool) -> [u8; FWCMD_DESC_BYTES] {
    let kind: u32 = if fw_download { 14 } else { 13 };
    let w0 = (payload_len as u32 & 0x3fff) | kind << 24;
    let mut d = [0u8; FWCMD_DESC_BYTES];
    d[..4].copy_from_slice(&w0.to_le_bytes());
    d
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxError {
    /// Every BD is still owned by the chip.
    Full,
    /// Larger than one command buffer.
    TooLong(usize),
}

/// The firmware-command ring (CH12): one buffer per BD, filled, posted and
/// kicked by writing the host index; reclaimed by reading the chip's index.
pub struct FwCmdRing {
    pub len: u16,
    /// Next BD the host fills.
    pub wp: u16,
    /// Oldest BD the chip has not finished.
    pub rp: u16,
    pub sent: u32,
}

impl FwCmdRing {
    pub fn new(l: &Layout) -> Self { Self { len: l.tx_len[CH12], wp: 0, rp: 0, sent: 0 } }

    /// BDs the chip still owns.
    pub fn in_flight(&self) -> u16 { (self.wp + self.len - self.rp) % self.len }

    /// Takes back every BD the chip has finished; returns how many.
    pub fn reclaim(&mut self, m: &mut impl Mmio) -> u16 {
        let hw = hw_index(m.read32(TX_REGS[CH12].idx)) % self.len;
        let done = (hw + self.len - self.rp) % self.len;
        self.rp = hw;
        done
    }

    /// Queues one command (`payload` already carries any 8-byte command header)
    /// and kicks the ring. One BD is always left empty so full != empty.
    pub fn send(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, l: &Layout, base: u64, payload: &[u8], fw_download: bool)
        -> Result<(), TxError>
    {
        let total = FWCMD_DESC_BYTES + payload.len();
        if total > FWCMD_BUF_BYTES as usize { return Err(TxError::TooLong(payload.len())); }
        if self.in_flight() + 1 >= self.len {
            self.reclaim(m);
            if self.in_flight() + 1 >= self.len { return Err(TxError::Full); }
        }
        let buf = l.fwcmd_buffer(self.wp);
        dma.write(buf, &fwcmd_desc(payload.len(), fw_download));
        dma.write(buf + FWCMD_DESC_BYTES as u64, payload);
        dma.write(l.tx_ring[CH12] + self.wp as u64 * BD_BYTES, &bd(total as u16, base + buf, true));
        self.wp = (self.wp + 1) % self.len;
        m.write16(TX_REGS[CH12].idx, self.wp);
        self.sent += 1;
        Ok(())
    }
}

/// One RX ring (RXQ or RPQ): the chip fills buffers from the host's position;
/// the driver reads them and hands them back by advancing the host index.
pub struct RxRing {
    pub q: usize,
    pub len: u16,
    pub wp: u16,
}

/// What the chip wrote at the start of an RX buffer (Linux
/// `rtw89_pci_rxbd_info`): `len` is everything the chip wrote into the
/// buffer, these four bytes included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RxInfo {
    pub len: u16,
    pub first: bool,
    pub last: bool,
    pub tag: u16,
}

pub fn rx_info(word: u32) -> RxInfo {
    RxInfo { len: (word & 0x3fff) as u16, first: word & (1 << 15) != 0, last: word & (1 << 14) != 0, tag: ((word >> 16) & 0x1fff) as u16 }
}

/// The 4-byte info word in front of everything in an RX buffer.
pub const RX_INFO_BYTES: usize = 4;

impl RxRing {
    pub fn new(l: &Layout, q: usize) -> Self { Self { q, len: l.rx_len[q], wp: 0 } }

    /// Buffers the chip has filled and the driver has not read.
    pub fn ready(&self, m: &mut impl Mmio) -> u16 {
        let hw = hw_index(m.read32(RX_REGS[self.q].idx)) % self.len;
        (hw + self.len - self.wp) % self.len
    }

    /// Reads up to `max` filled buffers, giving `visit` each one's info word and
    /// contents (after the 4-byte info word, which the info word's length
    /// counts), then returns them to the chip. Raw buffers: `rx::RxQueue`
    /// puts packets together and reads their descriptors.
    pub fn drain(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, l: &Layout, scratch: &mut [u8], max: u16,
        mut visit: impl FnMut(RxInfo, &[u8])) -> u16
    {
        let n = self.ready(m).min(max);
        for k in 0..n {
            let i = (self.wp + k) % self.len;
            let off = l.rx_buffer(self.q, i);
            let mut w = [0u8; 4];
            dma.read(off, &mut w);
            let info = rx_info(u32::from_le_bytes(w));
            let len = (info.len as usize).saturating_sub(RX_INFO_BYTES).min(scratch.len())
                .min(l.rx_buf_bytes[self.q] as usize - RX_INFO_BYTES);
            dma.read(off + 4, &mut scratch[..len]);
            visit(info, &scratch[..len]);
        }
        if n > 0 {
            self.wp = (self.wp + n) % self.len;
            m.write16(RX_REGS[self.q].idx, self.wp);
        }
        n
    }
}
