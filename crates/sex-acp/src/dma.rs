// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The ACP's SoundWire audio DMA (ACP 7.x): one ring in system memory per manager
//! data port, fed to (playback) or filled from (capture) the port's FIFO.
//!
//! Like the PDM ring, each ring is reached through the address translator (group
//! 2): its pages are entries of a page table in ACP SRAM, and the DMA sees the
//! ring in a window of its own. Stream ids follow the manager ports: 0..=2 send,
//! 3..=5 receive.
//!
//! Register facts: AMD's register header (`acp63_chip_offset_byte.h`) and the
//! ACP 6.3/7.x common header (`acp63.h`, both AMD, GPL-2.0-or-later); the order
//! of steps was read from Linux `ps-sdw-dma.c`.
use crate::stream::MANAGER_PORTS;
use crate::sdw::manager_base;
use crate::{poll, regs, Acp, Error, Mmio};

pub const PAGE: u64 = 4096;
/// Pages one stream's page table holds: 128 KiB of ring.
pub const MAX_PAGES: usize = 0x100 / 8;
pub const ATU_PAGE_SIZE_GRP_2: u32 = 0x0c08;
pub const ATU_BASE_ADDR_GRP_2: u32 = 0x0c0c;
/// The SoundWire page tables as the ATU sees ACP SRAM.
pub const SRAM_PTE_BASE: u32 = 0x0380_0400;
pub const DMA_SIZE: u32 = 0x40;
pub const FIFO_SIZE: u32 = 0x100;

/// Where a port's FIFO sits in ACP memory: Linux's layout exactly
/// (`ACP_SDW_FIFO_OFFSET(i) + id * SDW_FIFO_OFFSET`, from ACP 6.3, where manager 1
/// had two ports). On ACP 7.x manager 0's port 5 lands on manager 1's port 0, so
/// those two must not run at the same time; [`fifos_overlap`] says so. The A14 uses manager 1 only.
pub const fn fifo_addr(instance: u32, id: u32) -> u32 { 0x100 + instance * 0x500 + id * 0x100 }

/// Two ports' FIFOs share memory.
pub const fn fifos_overlap(a: (u32, u32), b: (u32, u32)) -> bool {
    let (x, y) = (fifo_addr(a.0, a.1), fifo_addr(b.0, b.1));
    (a.0 != b.0 || a.1 != b.1) && x < y + FIFO_SIZE && y < x + FIFO_SIZE
}

/// The register block of one stream's DMA (offsets from BAR0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block { pub ring_addr: u32, pub ring_size: u32, pub fifo_addr: u32, pub fifo_size: u32, pub dma_size: u32, pub pos_high: u32, pub pos_low: u32, pub watermark: u32 }

/// Stream `id` (0..=5) of manager `instance`.
pub fn block(instance: u32, id: u32) -> Block {
    let base = if instance == 0 { 0x2000 } else { 0x3a00 };
    let audio = id % 3;
    let tx = id < 3;
    let b = base + audio * 0x48 + if tx { 0x24 } else { 0 };
    Block { ring_addr: b, ring_size: b + 4, fifo_addr: b + 0xc, fifo_size: b + 0x10, dma_size: b + 0x14, pos_high: b + 0x18, pos_low: b + 0x1c, watermark: b + 0x20 }
}

/// (register, bit) of stream `id`'s period interrupt on ACP 7.x.
pub fn irq(instance: u32, id: u32) -> (u32, u32) {
    let bit = match (instance, id < 3) {
        (0, true) => 0x1c - 2 * id,
        (0, false) => 0x1b - 2 * (id - 3),
        (_, true) => 0x8 - 2 * id,
        (_, false) => 0x7 - 2 * (id - 3),
    };
    (if instance == 0 { regs::EXTERNAL_INTR_CNTL } else { regs::EXTERNAL_INTR_CNTL1 }, 1 << bit)
}

/// One stream's ring.
pub struct Ring { pub instance: u32, pub id: u32, bytes: u32, start: u64 }

impl Ring {
    /// Loads the page table and points the stream's DMA at the ring; `period_bytes`
    /// apart, the stream interrupts.
    pub fn new<M: Mmio>(acp: &mut Acp<M>, instance: u32, id: u32, pages: &[u64], period_bytes: u32) -> Result<Ring, Error> {
        let bytes = pages.len() as u32 * PAGE as u32;
        if instance > 1 || id > 5 || pages.is_empty() || pages.len() > MAX_PAGES || pages.iter().any(|p| p % PAGE != 0)
            || period_bytes == 0 || bytes % period_bytes != 0 {
            return Err(Error::Ring);
        }
        let m = &mut acp.mmio;
        m.write(ATU_BASE_ADDR_GRP_2, SRAM_PTE_BASE | regs::ATU_GROUP_ENABLE);
        m.write(ATU_PAGE_SIZE_GRP_2, regs::PAGE_SIZE_4K);
        let table = 0x400 + instance * 0x600 + id * 0x100;
        for (i, &p) in pages.iter().enumerate() {
            let at = regs::SCRATCH_REG_0 + table + i as u32 * 8;
            m.write(at, p as u32);
            m.write(at + 4, (p >> 32) as u32 | regs::PTE_VALID);
        }
        m.write(regs::ATU_CTRL, 1);
        let b = block(instance, id);
        m.write(b.ring_size, bytes);
        m.write(b.ring_addr, 0x0480_0000 + instance * 0xc_0000 + id * 128 * 1024);
        m.write(b.fifo_addr, fifo_addr(instance, id));
        m.write(b.dma_size, DMA_SIZE);
        m.write(b.fifo_size, FIFO_SIZE);
        m.write(b.watermark, period_bytes);
        let (cntl, bit) = irq(instance, id);
        let v = m.read(cntl);
        m.write(cntl, v | bit);
        Ok(Ring { instance, id, bytes, start: 0 })
    }

    fn en(&self) -> u32 { manager_base(self.instance) + MANAGER_PORTS[self.id as usize].en }

    /// Bytes moved since the ring was set up.
    pub fn counter<M: Mmio>(&self, acp: &mut Acp<M>) -> u64 {
        let b = block(self.instance, self.id);
        let hi = acp.mmio.read(b.pos_high) as u64;
        hi << 32 | acp.mmio.read(b.pos_low) as u64
    }

    /// Starts the DMA (the manager port's enable) and waits for its status.
    pub fn start<M: Mmio>(&mut self, acp: &mut Acp<M>) -> Result<(), Error> {
        self.start = self.counter(acp);
        let en = self.en();
        acp.mmio.write(en, 1);
        poll(&mut acp.mmio, en + 4, 2000, 5, |v| v == 1).map(|_| ())
    }

    pub fn stop<M: Mmio>(&mut self, acp: &mut Acp<M>) -> Result<(), Error> {
        let en = self.en();
        acp.mmio.write(en, 0);
        poll(&mut acp.mmio, en + 4, 2000, 5, |v| v == 0).map(|_| ())
    }

    /// Where in the ring the DMA is (bytes from its start).
    pub fn position<M: Mmio>(&self, acp: &mut Acp<M>) -> u32 { (self.counter(acp).saturating_sub(self.start) % self.bytes as u64) as u32 }

    /// Period interrupt off.
    pub fn close<M: Mmio>(self, acp: &mut Acp<M>) {
        let (cntl, bit) = irq(self.instance, self.id);
        let v = acp.mmio.read(cntl);
        acp.mmio.write(cntl, v & !bit);
    }
}
