// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Digital microphones on the ACP's PDM inputs: 48 kHz, two channels, 32-bit
//! samples, recorded by the WOV block's DMA into a ring of whole 4 KiB pages in
//! system memory.
//!
//! The ACP reaches system memory through its address translator: the ring appears
//! at [`regs::PDM_MEM_WINDOW`] and each 4 KiB page of it is one entry of a page
//! table kept in ACP SRAM (the scratch registers). Bell's ring need not be
//! physically contiguous, only page aligned.
use crate::{poll, regs, Acp, Error, Mmio};

pub const RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;
/// Bytes per frame: two 32-bit samples.
pub const FRAME_BYTES: u32 = 8;
pub const PAGE: u64 = 4096;

/// A capture ring: its pages' bus addresses and how many bytes make a period.
pub struct Ring<'a> {
    pub pages: &'a [u64],
    pub period_bytes: u32,
}

impl Ring<'_> {
    pub fn bytes(&self) -> u32 { self.pages.len() as u32 * PAGE as u32 }
    fn check(&self) -> Result<(), Error> {
        let n = self.pages.len() as u32;
        let ok = n != 0 && n <= regs::PDM_PTE_PAGES
            && self.pages.iter().all(|p| p % PAGE == 0)
            && self.period_bytes != 0 && self.period_bytes % FRAME_BYTES == 0
            && self.bytes() % self.period_bytes == 0;
        if ok { Ok(()) } else { Err(Error::Ring) }
    }
}

/// The capture side of the microphones, once [`Acp::init`] found PDM pins.
pub struct Capture {
    ring_bytes: u32,
    /// The byte counter when this capture started, so positions start at 0.
    start: u64,
    running: bool,
}

/// Gain step 0..=3 (`WOV_MISC_CTRL` bits 4:3); 3 is what most laptops need.
pub const DEFAULT_GAIN: u32 = 3;

impl Capture {
    /// Loads the page table and points the WOV DMA at the ring.
    pub fn new<M: Mmio>(acp: &mut Acp<M>, ring: &Ring) -> Result<Capture, Error> {
        ring.check()?;
        let m = &mut acp.mmio;
        m.write(regs::ATU_BASE_ADDR_GRP_1, regs::SRAM_PTE_BASE | regs::ATU_GROUP_ENABLE);
        m.write(regs::ATU_PAGE_SIZE_GRP_1, regs::PAGE_SIZE_4K);
        for (i, &page) in ring.pages.iter().enumerate() {
            let at = regs::SCRATCH_REG_0 + regs::PDM_PTE_OFFSET + i as u32 * 8;
            m.write(at, page as u32);
            m.write(at + 4, (page >> 32) as u32 | regs::PTE_VALID);
        }
        m.write(regs::WOV_RX_RINGBUFADDR, regs::PDM_MEM_WINDOW);
        m.write(regs::WOV_RX_RINGBUFSIZE, ring.bytes());
        m.write(regs::WOV_RX_INTR_WATERMARK_SIZE, ring.period_bytes);
        m.write(regs::ATU_CTRL, 1);
        Ok(Capture { ring_bytes: ring.bytes(), start: 0, running: false })
    }

    /// Bytes recorded since the DMA was set up (the 64-bit linear counter).
    pub fn counter<M: Mmio>(acp: &mut Acp<M>) -> u64 {
        let high = acp.mmio.read(regs::WOV_RX_LINEARPOSITIONCNTR_HIGH) as u64;
        let low = acp.mmio.read(regs::WOV_RX_LINEARPOSITIONCNTR_LOW) as u64;
        high << 32 | low
    }

    /// Starts recording two channels at 48 kHz with `gain` (0..=3), period
    /// interrupts on. Already running is fine.
    pub fn start<M: Mmio>(&mut self, acp: &mut Acp<M>, gain: u32) -> Result<(), Error> {
        let m = &mut acp.mmio;
        m.write(regs::WOV_PDM_NO_OF_CHANNELS, 0);
        m.write(regs::WOV_PDM_DECIMATION_FACTOR, regs::PDM_DECIMATION_48K);
        self.start = Self::counter(acp);
        let m = &mut acp.mmio;
        let v = m.read(regs::EXTERNAL_INTR_CNTL);
        m.write(regs::EXTERNAL_INTR_CNTL, v | regs::INTR_PDM_DMA);
        if Self::running(acp) { self.running = true; return Ok(()); }
        let m = &mut acp.mmio;
        m.write(regs::WOV_CLK_CTRL, regs::PDM_CLK_48K);
        let misc = m.read(regs::WOV_MISC_CTRL) & !regs::WOV_GAIN_MASK;
        m.write(regs::WOV_MISC_CTRL, misc | (gain.min(3) << regs::WOV_GAIN_SHIFT));
        m.write(regs::WOV_PDM_ENABLE, 1);
        m.write(regs::WOV_PDM_DMA_ENABLE, regs::PDM_DMA_RUN);
        poll(m, regs::WOV_PDM_DMA_ENABLE, 20_000, 5, |v| v & regs::PDM_DMA_RUNNING != 0)?;
        self.running = true;
        Ok(())
    }

    /// Whether the microphones and their DMA both run.
    pub fn running<M: Mmio>(acp: &mut Acp<M>) -> bool {
        acp.mmio.read(regs::WOV_PDM_ENABLE) & 1 != 0 && acp.mmio.read(regs::WOV_PDM_DMA_ENABLE) & regs::PDM_DMA_RUNNING != 0
    }

    /// Stops the DMA (and waits until it has), then the microphones, then flushes
    /// the FIFO. Period interrupts go off.
    pub fn stop<M: Mmio>(&mut self, acp: &mut Acp<M>) -> Result<(), Error> {
        let m = &mut acp.mmio;
        let v = m.read(regs::EXTERNAL_INTR_CNTL);
        m.write(regs::EXTERNAL_INTR_CNTL, v & !regs::INTR_PDM_DMA);
        if m.read(regs::WOV_PDM_DMA_ENABLE) & regs::PDM_DMA_RUN != 0 {
            m.write(regs::WOV_PDM_DMA_ENABLE, regs::PDM_DMA_RUNNING);
            poll(m, regs::WOV_PDM_DMA_ENABLE, 20_000, 5, |v| v & regs::PDM_DMA_RUNNING == 0)?;
        }
        if m.read(regs::WOV_PDM_ENABLE) == 1 { m.write(regs::WOV_PDM_ENABLE, 0); }
        m.write(regs::WOV_PDM_FIFO_FLUSH, 1);
        self.running = false;
        Ok(())
    }

    /// Bytes recorded since [`Capture::start`].
    pub fn recorded<M: Mmio>(&self, acp: &mut Acp<M>) -> u64 { Self::counter(acp).saturating_sub(self.start) }

    /// Where in the ring the DMA writes next (bytes from its start).
    pub fn position<M: Mmio>(&self, acp: &mut Acp<M>) -> u32 { (self.recorded(acp) % self.ring_bytes as u64) as u32 }

    pub fn is_running(&self) -> bool { self.running }
}

/// One recorded frame (two 32-bit samples) as Bell's 16-bit stereo: the top half
/// of each sample.
pub fn to_s16(frame: [u8; 8]) -> [i16; 2] {
    let l = i32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
    let r = i32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
    [(l >> 16) as i16, (r >> 16) as i16]
}
