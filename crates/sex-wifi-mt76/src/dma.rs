// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! WFDMA0, the chip's host DMA engine, and the rings the driver gives it.
//!
//! Every ring is an array of 16-byte descriptors (`struct mt76_desc`: buffer
//! address, control word with length / last-segment / done bits, a second
//! buffer address, info) plus four registers at `ring base + 16 * ring`
//! (descriptor base, size, CPU index, DMA index). The host fills
//! descriptors and moves the CPU index; the chip moves the DMA index and sets
//! DMA_DONE. The chip addresses only 32 bits (Linux sets a 32-bit DMA mask),
//! so the whole DMA region must sit below 4 GiB.
//!
//! Ring numbers, sizes and the enable/disable/prefetch sequences are Linux
//! mt76's (mt7921_dma_init, mt7925_dma_layout, mt792x_dma_enable/disable,
//! mt792x_dma_prefetch, mt7925_wfdma_setup); the buffer pools for the command
//! rings are ours (Linux allocates one buffer per message).

use crate::devices::Family;
use crate::regs as r;
use crate::seq::{s, Op, Step};
use crate::Mmio;

/// The leased DMA region, seen as offsets from its start.
pub trait Dma {
    fn write(&mut self, offset: u64, bytes: &[u8]);
    fn read(&mut self, offset: u64, out: &mut [u8]);
}

pub const DESC_BYTES: u64 = 16;
/// RX buffer size (MT_RX_BUF_SIZE).
pub const RX_BUF_BYTES: u32 = 2048; // linux: MT_RX_BUF_SIZE mt76.h
/// Firmware download chunk (__mt76_mcu_send_firmware max_len on PCIe).
pub const FWDL_CHUNK: u32 = 4096;
/// Command buffers: the 64-byte header plus payload.
pub const MCU_BUF_BYTES: u32 = 2048;
const ALIGN: u64 = 4096;

/// What a ring is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// TX ring whose frames the host copies into a pool of `bufs` buffers.
    TxPool { buf: u32, bufs: u16 },
    /// TX ring with descriptors only (data frames come later).
    TxBare,
    /// RX ring with one buffer of `buf` bytes per descriptor.
    Rx { buf: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingSpec {
    pub name: &'static str,
    /// Ring register block base (MT_TX_RING_BASE, MT_RX_EVENT_RING_BASE, ...).
    pub base: u32,
    /// Queue index inside that block.
    pub idx: u8,
    pub ndesc: u16,
    pub kind: Kind,
}

impl RingSpec {
    pub const fn regs(&self) -> u32 { self.base + self.idx as u32 * r::RING_REGS_SIZE }
    /// The hardware ring number (for EXT_CTRL and interrupt bits).
    pub const fn hw(&self) -> u32 { (self.regs() - if self.base >= r::RX_EVENT_RING_BASE { r::RX_EVENT_RING_BASE } else { r::TX_RING_BASE }) / r::RING_REGS_SIZE }
    fn bytes(&self) -> u64 {
        let d = (self.ndesc as u64 * DESC_BYTES).next_multiple_of(ALIGN);
        d + match self.kind {
            Kind::TxPool { buf, bufs } => buf as u64 * bufs as u64,
            Kind::TxBare => 0,
            Kind::Rx { buf } => buf as u64 * self.ndesc as u64,
        }
    }
}

const fn spec(name: &'static str, base: u32, idx: u8, ndesc: u16, kind: Kind) -> RingSpec { RingSpec { name, base, idx, ndesc, kind } }

pub const TX_DATA: usize = 0;
pub const TX_WM: usize = 1;
pub const TX_FWDL: usize = 2;
pub const RX_MCU: usize = 3;
pub const RX_DATA: usize = 4;
/// MT7921 only: the second MCU event ring (MCU_WA).
pub const RX_MCU_WA: usize = 5;

const WM_POOL: Kind = Kind::TxPool { buf: MCU_BUF_BYTES, bufs: 16 };
const FWDL_POOL: Kind = Kind::TxPool { buf: FWDL_CHUNK, bufs: 8 };
const RX: Kind = Kind::Rx { buf: RX_BUF_BYTES };

/// MT7921/MT7922 rings (mt7921_dma_init, general case).
pub const RINGS_7921: &[RingSpec] = &[
    spec("tx data band0", r::TX_RING_BASE, 0, 2048, Kind::TxBare), // MT7921_TX_RING_SIZE
    spec("tx mcu wm", r::TX_RING_BASE, 17, 256, WM_POOL),           // MT7921_TXQ_MCU_WM, MT7921_TX_MCU_RING_SIZE
    spec("tx fwdl", r::TX_RING_BASE, 16, 128, FWDL_POOL),           // MT7921_TXQ_FWDL, MT7921_TX_FWDL_RING_SIZE
    spec("rx mcu", r::RX_EVENT_RING_BASE, 0, 8, RX),               // MT7921_RXQ_MCU_WM, MT7921_RX_MCU_RING_SIZE
    spec("rx data", r::RX_DATA_RING_BASE_7921, 0, 1536, RX),       // MT7921_RXQ_BAND0, MT7921_RX_RING_SIZE
    spec("rx mcu wa", r::WFDMA0_BASE + 0x540, 0, 512, RX),         // MT_WFDMA0(0x540), MT7921_RX_MCU_WA_RING_SIZE
];

/// MT7925 rings (mt7925_dma_layout).
pub const RINGS_7925: &[RingSpec] = &[
    spec("tx data band0", r::TX_RING_BASE, 0, 2048, Kind::TxBare), // MT7925_TX_RING_SIZE
    spec("tx mcu wm", r::TX_RING_BASE, 15, 256, WM_POOL),           // MT7925_TXQ_MCU_WM
    spec("tx fwdl", r::TX_RING_BASE, 16, 128, FWDL_POOL),           // MT7925_TXQ_FWDL
    spec("rx mcu", r::RX_EVENT_RING_BASE, 0, 512, RX),             // MT7925_RXQ_MCU_WM, MT7925_RX_MCU_RING_SIZE
    spec("rx data", r::RX_DATA_RING_BASE_7925, 2, 1536, RX),       // MT7925_RXQ_BAND0
];

pub fn rings(f: Family) -> &'static [RingSpec] {
    match f { Family::Mt7921 => RINGS_7921, Family::Mt7925 => RINGS_7925 }
}

/// Bytes of DMA memory all rings of a family need.
pub fn region_bytes(f: Family) -> u64 { rings(f).iter().map(|s| s.bytes()).sum() }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The region is too small for the rings.
    RegionTooSmall { need: u64, have: u64 },
    /// The chip cannot reach DMA memory at or above 4 GiB.
    AddressTooHigh(u64),
    /// A TX ring (or its buffer pool) is full; clean up and try again.
    Full,
    /// A frame larger than the ring's buffers.
    TooLong(usize),
}

/// One ring placed in the region.
#[derive(Clone, Copy, Debug)]
pub struct Ring {
    pub spec: RingSpec,
    /// Region offsets of the descriptors and the buffers.
    pub desc: u64,
    pub bufs: u64,
    bus_base: u64,
    pub head: u16,
    pub tail: u16,
    pub queued: u16,
}

fn desc_words(ctrl: u32, buf0: u32, buf1: u32, info: u32) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[0..4].copy_from_slice(&buf0.to_le_bytes());
    b[4..8].copy_from_slice(&ctrl.to_le_bytes());
    b[8..12].copy_from_slice(&buf1.to_le_bytes());
    b[12..16].copy_from_slice(&info.to_le_bytes());
    b
}

impl Ring {
    pub fn regs(&self) -> u32 { self.spec.regs() }
    fn desc_at(&self, i: u16) -> u64 { self.desc + i as u64 * DESC_BYTES }
    fn buf_len(&self) -> u32 { match self.spec.kind { Kind::TxPool { buf, .. } | Kind::Rx { buf } => buf, Kind::TxBare => 0 } }
    fn buf_at(&self, slot: u16) -> u64 {
        let i = match self.spec.kind { Kind::TxPool { bufs, .. } => slot % bufs, _ => slot };
        self.bufs + i as u64 * self.buf_len() as u64
    }
    fn bus(&self, off: u64) -> u32 { (self.bus_base + off) as u32 }

    /// mt76_dma_queue_reset with reset_idx: every descriptor marked done,
    /// indexes zeroed, size and base written, head/tail from the DMA index.
    pub fn reset(&mut self, m: &mut impl Mmio, dma: &mut impl Dma) {
        let done = desc_words(r::DMA_CTL_DMA_DONE, 0, 0, 0);
        let mut chunk = [0u8; 16 * 64];
        for c in chunk.chunks_mut(16) { c.copy_from_slice(&done); }
        let mut i = 0u16;
        while i < self.spec.ndesc {
            let n = (self.spec.ndesc - i).min(64);
            dma.write(self.desc_at(i), &chunk[..n as usize * 16]);
            i += n;
        }
        let q = self.regs();
        m.write32(q + 8, 0);
        m.write32(q + 12, 0);
        m.write32(q + 4, self.spec.ndesc as u32);
        m.write32(q, self.bus(self.desc));
        let idx = m.read32(q + 12);
        let idx = if idx < self.spec.ndesc as u32 { idx as u16 } else { 0 };
        self.head = idx;
        self.tail = idx;
        self.queued = 0;
    }

    /// Tells the chip about new descriptors (mt76_dma_kick_queue).
    pub fn kick(&mut self, m: &mut impl Mmio) { m.write32(self.regs() + 8, self.head as u32); }

    /// Whether one more frame fits (mt76_dma_tx_queue_skb_raw's check, and the pool).
    pub fn can_push(&self) -> bool {
        let pool = match self.spec.kind { Kind::TxPool { bufs, .. } => bufs, _ => 0 };
        self.queued + 1 < self.spec.ndesc - 1 && self.queued < pool
    }

    /// Queues one frame made of `parts` (copied into the next pool buffer)
    /// as a single-segment descriptor; call `kick` after.
    pub fn push(&mut self, dma: &mut impl Dma, parts: &[&[u8]]) -> Result<u16, Error> {
        let len: usize = parts.iter().map(|p| p.len()).sum();
        if len > self.buf_len() as usize { return Err(Error::TooLong(len)); }
        if !self.can_push() { return Err(Error::Full); }
        let idx = self.head;
        let buf = self.buf_at(idx);
        let mut at = buf;
        for p in parts { dma.write(at, p); at += p.len() as u64; }
        let ctrl = (len as u32) << r::DMA_CTL_SD_LEN0_SHIFT & r::DMA_CTL_SD_LEN0 | r::DMA_CTL_LAST_SEC0;
        dma.write(self.desc_at(idx), &desc_words(ctrl, self.bus(buf), 0, 0));
        self.head = (self.head + 1) % self.spec.ndesc;
        self.queued += 1;
        Ok(idx)
    }

    /// Frees descriptors the chip has finished (mt76_dma_tx_cleanup, no flush).
    pub fn cleanup(&mut self, m: &mut impl Mmio) -> u16 {
        let last = m.read32(self.regs() + 12);
        if last >= self.spec.ndesc as u32 { return 0; }
        let mut n = 0;
        while self.queued > 0 && self.tail != last as u16 {
            self.tail = (self.tail + 1) % self.spec.ndesc;
            self.queued -= 1;
            n += 1;
        }
        n
    }

    /// Gives the chip empty buffers until one slot is left (mt76_dma_rx_fill), then kicks.
    pub fn fill(&mut self, m: &mut impl Mmio, dma: &mut impl Dma) -> u16 {
        let mut n = 0;
        while self.queued < self.spec.ndesc - 1 {
            let buf = self.buf_at(self.head);
            let ctrl = self.buf_len() << r::DMA_CTL_SD_LEN0_SHIFT & r::DMA_CTL_SD_LEN0;
            dma.write(self.desc_at(self.head), &desc_words(ctrl, self.bus(buf), 0, 0));
            self.head = (self.head + 1) % self.spec.ndesc;
            self.queued += 1;
            n += 1;
        }
        if n > 0 { self.kick(m); }
        n
    }

    /// Takes the next filled RX buffer, if the chip is done with it: copies up
    /// to `out.len()` bytes and returns (length, more segments follow). The
    /// slot is free afterwards; call `fill` to hand it back.
    pub fn take(&mut self, dma: &mut impl Dma, out: &mut [u8]) -> Option<(usize, bool)> {
        if self.queued == 0 { return None; }
        let mut d = [0u8; 16];
        dma.read(self.desc_at(self.tail), &mut d);
        let ctrl = u32::from_le_bytes([d[4], d[5], d[6], d[7]]);
        if ctrl & r::DMA_CTL_DMA_DONE == 0 { return None; }
        let len = ((ctrl & r::DMA_CTL_SD_LEN0) >> r::DMA_CTL_SD_LEN0_SHIFT) as usize;
        let n = len.min(out.len()).min(self.buf_len() as usize);
        dma.read(self.buf_at(self.tail), &mut out[..n]);
        self.tail = (self.tail + 1) % self.spec.ndesc;
        self.queued -= 1;
        Some((len, ctrl & r::DMA_CTL_LAST_SEC0 == 0))
    }
}

/// All rings of one chip.
#[derive(Clone, Copy, Debug)]
pub struct Rings {
    pub family: Family,
    pub ring: [Option<Ring>; 6],
}

impl Rings {
    /// Places the family's rings in a region of `size` bytes at bus address `bus_base`.
    pub fn place(family: Family, bus_base: u64, size: u64) -> Result<Self, Error> {
        let need = region_bytes(family);
        if size < need { return Err(Error::RegionTooSmall { need, have: size }); }
        if bus_base + need > 1 << 32 { return Err(Error::AddressTooHigh(bus_base)); }
        let mut ring = [None; 6];
        let mut at = 0u64;
        for (i, spec) in rings(family).iter().enumerate() {
            let d = (spec.ndesc as u64 * DESC_BYTES).next_multiple_of(ALIGN);
            ring[i] = Some(Ring { spec: *spec, desc: at, bufs: at + d, bus_base, head: 0, tail: 0, queued: 0 });
            at += spec.bytes();
        }
        Ok(Self { family, ring })
    }

    pub fn get(&mut self, i: usize) -> &mut Ring { self.ring[i].as_mut().expect("ring of this family") }

    /// mt792x_dma_alloc_queues after mt792x_dma_disable: every ring reset in
    /// Linux's order (data TX ring 0 gets its prefetch depth of 4 first), then
    /// the RX rings filled (mt76_init_queues).
    pub fn reset_all(&mut self, m: &mut impl Mmio, dma: &mut impl Dma) {
        self.get(TX_DATA).reset(m, dma);
        m.write32(r::WFDMA0_TX_RING0_EXT_CTRL, 0x4);
        self.get(TX_WM).reset(m, dma);
        self.get(TX_FWDL).reset(m, dma);
        if self.family == Family::Mt7921 { self.get(RX_MCU).reset(m, dma); self.get(RX_MCU_WA).reset(m, dma); } else { self.get(RX_MCU).reset(m, dma); }
        self.get(RX_DATA).reset(m, dma);
        for i in [RX_MCU, RX_MCU_WA, RX_DATA] {
            if let Some(ring) = self.ring[i].as_mut() { ring.fill(m, dma); }
        }
    }
}

const fn tx_ext(n: u32) -> u32 { r::WFDMA0_TX_RING0_EXT_CTRL + 4 * n }
const fn rx_ext(n: u32) -> u32 { r::WFDMA0_RX_RING0_EXT_CTRL + 4 * n }
const fn prefetch(base: u32, depth: u32) -> u32 { base << 16 | depth }

/// mt792x_dma_disable: DMA off, wait for idle, DMA scheduler bypassed.
pub const DISABLE: &[Step] = &[
    s("wfdma off", Op::Clear(r::WFDMA0_GLO_CFG, r::GLO_CFG_TX_DMA_EN | r::GLO_CFG_RX_DMA_EN | r::GLO_CFG_CSR_DISP_BASE_PTR_CHAIN_EN
        | r::GLO_CFG_OMIT_TX_INFO | r::GLO_CFG_OMIT_RX_INFO | r::GLO_CFG_OMIT_RX_INFO_PFET2)),
    s("wfdma idle", Op::Poll(r::WFDMA0_GLO_CFG, r::GLO_CFG_TX_DMA_BUSY | r::GLO_CFG_RX_DMA_BUSY, 0, 100_000)),
    s("dmashdl off", Op::Clear(r::WFDMA0_GLO_CFG_EXT0, r::GLO_CFG_EXT0_TX_DMASHDL_EN)),
    s("dmashdl bypass", Op::Set(r::DMASHDL_SW_CONTROL, r::DMASHDL_BYPASS)),
];

const GLO_CFG_ON: u32 = r::GLO_CFG_TX_WB_DDONE | r::GLO_CFG_FIFO_LITTLE_ENDIAN | r::GLO_CFG_CLK_GAT_DIS | r::GLO_CFG_OMIT_TX_INFO
    | 3 << r::GLO_CFG_DMA_SIZE_SHIFT | r::GLO_CFG_FIFO_DIS_CHECK | r::GLO_CFG_RX_WB_DDONE
    | r::GLO_CFG_CSR_DISP_BASE_PTR_CHAIN_EN | r::GLO_CFG_OMIT_RX_INFO_PFET2;

/// Interrupts the driver enables (irq_map tx/rx all_complete_mask | MT_INT_MCU_CMD).
pub const IRQ_7921: u32 = r::HOST_TX_DONE_INT_ENA17 | r::HOST_TX_DONE_INT_ENA0 | r::HOST_TX_DONE_RINGS_0_14
    | r::HOST_RX_DONE_INT_ENA2 | r::HOST_RX_DONE_INT_ENA0 | r::HOST_RX_DONE_INT_ENA4 | r::INT_MCU_CMD;
pub const IRQ_7925: u32 = r::HOST_TX_DONE_INT_ENA15 | r::HOST_TX_DONE_INT_ENA17 | r::HOST_TX_DONE_INT_ENA16
    | r::HOST_TX_DONE_INT_ENA0 | r::HOST_TX_DONE_RINGS_0_14 | r::HOST_RX_DONE_INT_ENA2 | r::HOST_RX_DONE_INT_ENA0 | r::INT_MCU_CMD;

/// mt792x_dma_enable for the MT7921 (the general prefetch table).
pub const ENABLE_7921: &[Step] = &[
    s("prefetch rx0", Op::Write(rx_ext(0), prefetch(0x0, 0x4))),
    s("prefetch rx2", Op::Write(rx_ext(2), prefetch(0x40, 0x4))),
    s("prefetch rx3", Op::Write(rx_ext(3), prefetch(0x80, 0x4))),
    s("prefetch rx4", Op::Write(rx_ext(4), prefetch(0xc0, 0x4))),
    s("prefetch rx5", Op::Write(rx_ext(5), prefetch(0x100, 0x4))),
    s("prefetch tx0", Op::Write(tx_ext(0), prefetch(0x140, 0x4))),
    s("prefetch tx1", Op::Write(tx_ext(1), prefetch(0x180, 0x4))),
    s("prefetch tx2", Op::Write(tx_ext(2), prefetch(0x1c0, 0x4))),
    s("prefetch tx3", Op::Write(tx_ext(3), prefetch(0x200, 0x4))),
    s("prefetch tx4", Op::Write(tx_ext(4), prefetch(0x240, 0x4))),
    s("prefetch tx5", Op::Write(tx_ext(5), prefetch(0x280, 0x4))),
    s("prefetch tx6", Op::Write(tx_ext(6), prefetch(0x2c0, 0x4))),
    s("prefetch tx16", Op::Write(tx_ext(16), prefetch(0x340, 0x4))),
    s("prefetch tx17", Op::Write(tx_ext(17), prefetch(0x380, 0x4))),
    s("reset tx pointers", Op::Write(r::WFDMA0_RST_DTX_PTR, !0)),
    s("no delayed interrupts", Op::Write(r::WFDMA0_PRI_DLY_INT_CFG0, 0)),
    s("wfdma config", Op::Set(r::WFDMA0_GLO_CFG, GLO_CFG_ON)),
    s("wfdma on", Op::Set(r::WFDMA0_GLO_CFG, r::GLO_CFG_TX_DMA_EN | r::GLO_CFG_RX_DMA_EN)),
    s("mark initialised", Op::Set(r::WFDMA_DUMMY_CR, r::WFDMA_NEED_REINIT)),
    s("ring interrupts", Op::Write(r::WFDMA0_HOST_INT_ENA, IRQ_7921)),
    s("mcu wake interrupt", Op::Set(r::MCU2HOST_SW_INT_ENA, r::MCU_CMD_WAKE_RX_PCIE)),
];

/// mt792x_dma_enable for the MT7925 (its prefetch table, both pointer
/// resets, mt7925_wfdma_setup).
pub const ENABLE_7925: &[Step] = &[
    s("prefetch rx0", Op::Write(rx_ext(0), prefetch(0x0000, 0x4))),
    s("prefetch rx1", Op::Write(rx_ext(1), prefetch(0x0040, 0x4))),
    s("prefetch rx2", Op::Write(rx_ext(2), prefetch(0x0080, 0x4))),
    s("prefetch rx3", Op::Write(rx_ext(3), prefetch(0x00c0, 0x4))),
    s("prefetch tx0", Op::Write(tx_ext(0), prefetch(0x0100, 0x10))),
    s("prefetch tx1", Op::Write(tx_ext(1), prefetch(0x0200, 0x10))),
    s("prefetch tx2", Op::Write(tx_ext(2), prefetch(0x0300, 0x10))),
    s("prefetch tx3", Op::Write(tx_ext(3), prefetch(0x0400, 0x10))),
    s("prefetch tx15", Op::Write(tx_ext(15), prefetch(0x0500, 0x4))),
    s("prefetch tx16", Op::Write(tx_ext(16), prefetch(0x0540, 0x4))),
    s("reset tx pointers", Op::Write(r::WFDMA0_RST_DTX_PTR, !0)),
    s("reset rx pointers", Op::Write(r::WFDMA0_RST_DRX_PTR, !0)),
    s("no delayed interrupts", Op::Write(r::WFDMA0_PRI_DLY_INT_CFG0, 0)),
    s("wfdma config", Op::Set(r::WFDMA0_GLO_CFG, GLO_CFG_ON)),
    s("wfdma on", Op::Set(r::WFDMA0_GLO_CFG, r::GLO_CFG_TX_DMA_EN | r::GLO_CFG_RX_DMA_EN)),
    s("wfdma ext1 bit 28", Op::Rmw(r::UWFDMA0_GLO_CFG_EXT1, 1 << 28, 1 << 28)),
    s("rx interrupt priority", Op::Set(r::WFDMA0_INT_RX_PRI, 0x0f00)),
    s("tx interrupt priority", Op::Set(r::WFDMA0_INT_TX_PRI, 0x7f00)),
    s("mark initialised", Op::Set(r::WFDMA_DUMMY_CR, r::WFDMA_NEED_REINIT)),
    s("ring interrupts", Op::Write(r::WFDMA0_HOST_INT_ENA, IRQ_7925)),
    s("mcu wake interrupt", Op::Set(r::MCU2HOST_SW_INT_ENA, r::MCU_CMD_WAKE_RX_PCIE)),
];

pub fn enable_steps(f: Family) -> &'static [Step] {
    match f { Family::Mt7921 => ENABLE_7921, Family::Mt7925 => ENABLE_7925 }
}
