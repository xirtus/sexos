// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! SDMA 6 (SDMA 6.1.1 in Strix Halo): the copy engine. Its registers live in
//! the GC block; its firmware (two threads) is loaded by PSP with the rest of
//! the graphics firmware ([`crate::firmware`]).
//!
//! Register offsets and fields: AMD's MIT `gc_11_5_0_offset.h` /
//! `gc_11_5_0_sh_mask.h` (identical to the `gc_11_0_0` headers Linux uses).
//! Packets: AMD's MIT `sdma_v6_0_0_pkt_open.h`. Order of operations and
//! values: Linux `sdma_v6_0.c` (`sdma_v6_0_gfx_resume_instance`,
//! `sdma_v6_0_ring_emit_fence`, `sdma_v6_0_emit_copy_buffer`, ...).
//!
//! The GC 11.5.0 header defines only SDMA0; how many instances a part has
//! comes from IP discovery. Instance 1 offsets follow Linux
//! `sdma_v6_0_get_reg_offset` should a part have two.

use crate::psp::Delay;
use crate::ring::{Doorbells, Kind, Ring, RingMem};
use crate::{Error, GpuMem, Mmio, Segments};

pub mod reg {
    pub const CNTL: (usize, u32) = (0, 0x001c);
    pub const SEM_WAIT_FAIL_TIMER_CNTL: (usize, u32) = (0, 0x0022);
    pub const WATCHDOG_CNTL: (usize, u32) = (0, 0x002e);
    pub const UTCL1_CNTL: (usize, u32) = (0, 0x003c);
    pub const UTCL1_PAGE: (usize, u32) = (0, 0x003f);
    pub const RB_CNTL: (usize, u32) = (0, 0x0080);
    pub const RB_BASE: (usize, u32) = (0, 0x0081);
    pub const RB_BASE_HI: (usize, u32) = (0, 0x0082);
    pub const RB_RPTR: (usize, u32) = (0, 0x0083);
    pub const RB_RPTR_HI: (usize, u32) = (0, 0x0084);
    pub const RB_WPTR: (usize, u32) = (0, 0x0085);
    pub const RB_WPTR_HI: (usize, u32) = (0, 0x0086);
    pub const RB_RPTR_ADDR_HI: (usize, u32) = (0, 0x0088);
    pub const RB_RPTR_ADDR_LO: (usize, u32) = (0, 0x0089);
    pub const IB_CNTL: (usize, u32) = (0, 0x008a);
    pub const DOORBELL: (usize, u32) = (0, 0x0092);
    pub const DOORBELL_OFFSET: (usize, u32) = (0, 0x00ab);
    pub const RB_WPTR_POLL_ADDR_HI: (usize, u32) = (0, 0x00b2);
    pub const RB_WPTR_POLL_ADDR_LO: (usize, u32) = (0, 0x00b3);
    pub const MINOR_PTR_UPDATE: (usize, u32) = (0, 0x00b5);
    /// In the hypervisor-decoded range (0x5880..=0x589a), segment 1.
    pub const F32_CNTL: (usize, u32) = (1, 0x589a);

    // Fields.
    pub const RB_ENABLE: u32 = 1 << 0;
    pub const RB_SIZE_SHIFT: u32 = 1;
    pub const RB_SIZE_MASK: u32 = 0x3e;
    pub const WPTR_POLL_ENABLE: u32 = 1 << 8;
    pub const F32_WPTR_POLL_ENABLE: u32 = 1 << 11;
    pub const RPTR_WRITEBACK_ENABLE: u32 = 1 << 12;
    pub const RB_PRIV: u32 = 1 << 23;
    pub const IB_ENABLE: u32 = 1 << 0;
    pub const DOORBELL_ENABLE: u32 = 1 << 28;
    pub const DOORBELL_OFFSET_MASK: u32 = 0x0fff_fffc;
    pub const QUEUE_HANG_COUNT_MASK: u32 = 0xff;
    pub const RESP_MODE_SHIFT: u32 = 9;
    pub const RESP_MODE_MASK: u32 = 0x600;
    pub const REDO_DELAY_MASK: u32 = 0x1f;
    pub const LLC_NOALLOC: u32 = 1 << 24;
    pub const HALT: u32 = 1 << 0;
    pub const TH1_RESET: u32 = 1 << 13;
    pub const CTXEMPTY_INT_ENABLE: u32 = 1 << 28;

    /// `sdma_common.h`: read policy NOA (2), write policy BYPASS (3).
    pub const CACHE_READ_POLICY_L2_DEFAULT: u32 = 2;
    pub const CACHE_WRITE_POLICY_L2_DEFAULT: u32 = 3;
}

/// Packet opcodes and fields (`sdma_v6_0_0_pkt_open.h`).
pub mod pkt {
    pub const OP_NOP: u32 = 0;
    pub const OP_COPY: u32 = 1;
    pub const OP_WRITE: u32 = 2;
    pub const OP_INDIRECT: u32 = 4;
    pub const OP_FENCE: u32 = 5;
    pub const OP_TRAP: u32 = 6;
    pub const OP_POLL_REGMEM: u32 = 8;
    pub const OP_CONST_FILL: u32 = 11;
    pub const SUBOP_COPY_LINEAR: u32 = 0;
    pub const SUBOP_WRITE_LINEAR: u32 = 0;
    pub const fn header(op: u32, sub_op: u32) -> u32 { op & 0xff | (sub_op & 0xff) << 8 }
    /// FENCE header MTYPE [18:16]; Linux writes 3 (uncached).
    pub const fn fence_mtype(x: u32) -> u32 { (x & 7) << 16 }
    /// INDIRECT header VMID [19:16].
    pub const fn indirect_vmid(x: u32) -> u32 { (x & 0xf) << 16 }
    /// COPY_LINEAR / CONST_FILL count fields hold bytes - 1; Linux caps one
    /// packet at 1 GiB (`copy_max_bytes`, `fill_max_bytes`). CONST_FILL's
    /// FILLSIZE [31:30] stays 0 as in Linux.
    pub const MAX_BYTES: u32 = 1 << 30;
    /// COPY_LINEAR header TMZ bit 18.
    pub const COPY_TMZ: u32 = 1 << 18;
}

/// Packet builders, dword-exact with Linux.
pub mod emit {
    use super::pkt::*;
    use crate::Error;

    /// `sdma_v6_0_emit_copy_buffer` (7 dwords).
    pub fn copy(src: u64, dst: u64, bytes: u32) -> Result<[u32; 7], Error> {
        if bytes == 0 || bytes > MAX_BYTES {
            return Err(Error::BadArgument);
        }
        Ok([header(OP_COPY, SUBOP_COPY_LINEAR), bytes - 1, 0, src as u32, (src >> 32) as u32, dst as u32, (dst >> 32) as u32])
    }
    /// `sdma_v6_0_emit_fill_buffer` (5 dwords): fill `bytes` with `value`.
    pub fn fill(dst: u64, value: u32, bytes: u32) -> Result<[u32; 5], Error> {
        if bytes == 0 || bytes > MAX_BYTES || dst % 4 != 0 {
            return Err(Error::BadArgument);
        }
        Ok([header(OP_CONST_FILL, 0), dst as u32, (dst >> 32) as u32, value, bytes - 1])
    }
    /// `sdma_v6_0_ring_emit_fence`: the low 32 bits, then (if `wide`) the
    /// high 32 bits at `addr + 4`, then a TRAP if `interrupt`.
    pub fn fence(out: &mut [u32; 10], addr: u64, seq: u64, wide: bool, interrupt: bool) -> Result<usize, Error> {
        if addr % 4 != 0 {
            return Err(Error::Align);
        }
        let mut n = 0;
        let mut put = |v: u32| { out[n] = v; n += 1; };
        let f = header(OP_FENCE, 0) | fence_mtype(3);
        put(f); put(addr as u32); put((addr >> 32) as u32); put(seq as u32);
        if wide {
            let a = addr + 4;
            put(f); put(a as u32); put((a >> 32) as u32); put((seq >> 32) as u32);
        }
        if interrupt {
            put(header(OP_TRAP, 0)); put(0);
        }
        Ok(n)
    }
    /// The ring test write (`sdma_v6_0_ring_test_ring`): WRITE_LINEAR of one
    /// dword.
    pub fn write_dword(addr: u64, value: u32) -> [u32; 5] {
        [header(OP_WRITE, SUBOP_WRITE_LINEAR), addr as u32, (addr >> 32) as u32, 0, value]
    }
}

/// Per-instance register offset (`sdma_v6_0_get_reg_offset`).
pub fn reg_at(gc: Segments, instance: u32, r: (usize, u32)) -> u32 {
    let (mut idx, mut off) = r;
    if (0x5880..=0x589a).contains(&off) {
        idx = 1;
        off += 0x20 * instance;
    } else if instance == 1 {
        off += 0x600;
    }
    gc.reg(idx, off)
}

/// Halt or run every instance's F32 (`sdma_v6_0_enable`, bare metal). When
/// halting, the rings and IBs are switched off first (`sdma_v6_0_gfx_stop`).
pub fn enable(m: &mut impl Mmio, gc: Segments, instances: u32, on: bool) {
    for i in 0..instances {
        if !on {
            let rb = reg_at(gc, i, reg::RB_CNTL);
            let v = m.read(rb);
            m.write(rb, v & !reg::RB_ENABLE);
            let ib = reg_at(gc, i, reg::IB_CNTL);
            let v = m.read(ib);
            m.write(ib, v & !reg::IB_ENABLE);
        }
        let f = reg_at(gc, i, reg::F32_CNTL);
        let v = m.read(f);
        m.write(f, if on { v & !reg::HALT } else { v | reg::HALT });
    }
}

/// Let the engine switch away from an empty queue (`sdma_v6_0_ctxempty_int_enable`).
pub fn ctxempty_int_enable(m: &mut impl Mmio, gc: Segments, instances: u32, on: bool) {
    for i in 0..instances {
        let c = reg_at(gc, i, reg::CNTL);
        let v = m.read(c) & !reg::CTXEMPTY_INT_ENABLE;
        m.write(c, if on { v | reg::CTXEMPTY_INT_ENABLE } else { v });
    }
}

/// One SDMA instance's kernel ring (queue 0).
pub struct SdmaRing {
    pub ring: Ring,
    pub instance: u32,
    /// `sdma_engine[i] << 1` in Linux; SDMA always uses its doorbell.
    pub doorbell: u32,
    gc: Segments,
}

impl SdmaRing {
    /// Linux doorbell for an instance (`doorbell_index.sdma_engine[i] << 1`;
    /// engine 1 is at 0x10a).
    pub const fn default_doorbell(instance: u32) -> u32 {
        (crate::gfx::doorbell::SDMA_ENGINE0 + 0xa * instance) << 1
    }

    /// `sdma_v6_0_gfx_resume_instance(i, restore = false)` on bare metal.
    /// Run [`enable`] (and [`ctxempty_int_enable`]) for all instances first,
    /// as `sdma_v6_0_start` does. The NBIO doorbell range for instance 0
    /// (`nbio_v7_11_sdma_doorbell_range`) is outside the GC block and is the
    /// caller's job.
    pub fn resume(m: &mut impl Mmio, gpu: &mut impl GpuMem, gc: Segments, instance: u32, mem: RingMem, doorbell: u32) -> Result<SdmaRing, Error> {
        let mut ring = Ring::new(mem, Kind::Sdma)?;
        ring.reset(gpu);
        let r = |x| reg_at(gc, instance, x);
        m.write(r(reg::SEM_WAIT_FAIL_TIMER_CNTL), 0);
        let mut rb = m.read(r(reg::RB_CNTL));
        rb = (rb & !reg::RB_SIZE_MASK) | (ring.log2_dwords() << reg::RB_SIZE_SHIFT & reg::RB_SIZE_MASK);
        rb |= reg::RB_PRIV;
        m.write(r(reg::RB_CNTL), rb);
        for x in [reg::RB_RPTR, reg::RB_RPTR_HI, reg::RB_WPTR, reg::RB_WPTR_HI] {
            m.write(r(x), 0);
        }
        m.write(r(reg::RB_WPTR_POLL_ADDR_LO), mem.wptr as u32);
        m.write(r(reg::RB_WPTR_POLL_ADDR_HI), (mem.wptr >> 32) as u32);
        m.write(r(reg::RB_RPTR_ADDR_HI), (mem.rptr >> 32) as u32);
        m.write(r(reg::RB_RPTR_ADDR_LO), mem.rptr as u32 & 0xffff_fffc);
        rb |= reg::RPTR_WRITEBACK_ENABLE | reg::F32_WPTR_POLL_ENABLE;
        rb &= !reg::WPTR_POLL_ENABLE;
        m.write(r(reg::RB_BASE), (mem.base >> 8) as u32);
        m.write(r(reg::RB_BASE_HI), (mem.base >> 40) as u32);
        m.write(r(reg::MINOR_PTR_UPDATE), 1);
        m.write(r(reg::RB_WPTR), 0);
        m.write(r(reg::RB_WPTR_HI), 0);
        let db = m.read(r(reg::DOORBELL)) | reg::DOORBELL_ENABLE;
        let dbo = (m.read(r(reg::DOORBELL_OFFSET)) & !reg::DOORBELL_OFFSET_MASK) | (doorbell << 2 & reg::DOORBELL_OFFSET_MASK);
        m.write(r(reg::DOORBELL), db);
        m.write(r(reg::DOORBELL_OFFSET), dbo);
        m.write(r(reg::MINOR_PTR_UPDATE), 0);
        // Hang watchdog: max(usec_timeout / 100000, 1) units of 100 ms.
        let wd = m.read(r(reg::WATCHDOG_CNTL)) & !reg::QUEUE_HANG_COUNT_MASK;
        m.write(r(reg::WATCHDOG_CNTL), wd | (crate::USEC_TIMEOUT / 100_000).max(1));
        let u = m.read(r(reg::UTCL1_CNTL)) & !(reg::RESP_MODE_MASK | reg::REDO_DELAY_MASK);
        m.write(r(reg::UTCL1_CNTL), u | 3 << reg::RESP_MODE_SHIFT | 9);
        let mut pg = m.read(r(reg::UTCL1_PAGE)) & 0x00ff_0fff;
        pg |= reg::CACHE_READ_POLICY_L2_DEFAULT << 12 | reg::CACHE_WRITE_POLICY_L2_DEFAULT << 14 | reg::LLC_NOALLOC;
        m.write(r(reg::UTCL1_PAGE), pg);
        let f = m.read(r(reg::F32_CNTL)) & !(reg::HALT | reg::TH1_RESET);
        m.write(r(reg::F32_CNTL), f);
        m.write(r(reg::RB_CNTL), rb | reg::RB_ENABLE);
        let ib = m.read(r(reg::IB_CNTL)) | reg::IB_ENABLE;
        m.write(r(reg::IB_CNTL), ib);
        Ok(SdmaRing { ring, instance, doorbell, gc })
    }

    /// Pad and ring the doorbell with the byte write pointer
    /// (`sdma_v6_0_ring_set_wptr`, `wptr << 2`).
    pub fn commit(&mut self, gpu: &mut impl GpuMem, db: &mut impl Doorbells) -> Result<(), Error> {
        self.ring.finish(gpu)?;
        self.ring.ring_doorbell(gpu, db, self.doorbell, 2);
        Ok(())
    }

    pub fn submit(&mut self, gpu: &mut impl GpuMem, db: &mut impl Doorbells, words: &[u32]) -> Result<(), Error> {
        self.ring.begin(gpu, words.len() as u32)?;
        self.ring.write(gpu, words)?;
        self.commit(gpu, db)
    }

    /// `sdma_v6_0_ring_test_ring`: `slot` = 0xCAFEDEAD, the engine writes
    /// 0xDEADBEEF; poll `usec_timeout` at 1 us.
    pub fn test(&mut self, gpu: &mut impl GpuMem, db: &mut impl Doorbells, d: &mut impl Delay, slot: u64) -> Result<(), Error> {
        gpu.write_u32(slot, 0xCAFE_DEAD);
        self.submit(gpu, db, &emit::write_dword(slot, 0xDEAD_BEEF))?;
        for _ in 0..crate::USEC_TIMEOUT {
            gpu.invalidate();
            if gpu.read_u32(slot) == 0xDEAD_BEEF {
                return Ok(());
            }
            d.delay_us(1);
        }
        Err(Error::Timeout(slot as u32))
    }

    /// Copy `bytes` from `src` to `dst`, then fence with `seq`. Large copies
    /// are split at the engine's 1 GiB limit (`copy_max_bytes`).
    pub fn copy(&mut self, gpu: &mut impl GpuMem, db: &mut impl Doorbells, src: u64, dst: u64, bytes: u64, fence: u64, seq: u64) -> Result<(), Error> {
        let chunks = bytes.div_ceil(pkt::MAX_BYTES as u64).max(1);
        self.ring.begin(gpu, (chunks * 7 + 10) as u32)?;
        let mut done = 0u64;
        while done < bytes {
            let n = (bytes - done).min(pkt::MAX_BYTES as u64) as u32;
            self.ring.write(gpu, &emit::copy(src + done, dst + done, n)?)?;
            done += n as u64;
        }
        let mut f = [0u32; 10];
        let n = emit::fence(&mut f, fence, seq, true, false)?;
        self.ring.write(gpu, &f[..n])?;
        self.commit(gpu, db)
    }

    /// Fill `bytes` at `dst` with `value`, then fence with `seq`.
    pub fn fill(&mut self, gpu: &mut impl GpuMem, db: &mut impl Doorbells, dst: u64, value: u32, bytes: u64, fence: u64, seq: u64) -> Result<(), Error> {
        let chunks = bytes.div_ceil(pkt::MAX_BYTES as u64).max(1);
        self.ring.begin(gpu, (chunks * 5 + 10) as u32)?;
        let mut done = 0u64;
        while done < bytes {
            let n = (bytes - done).min(pkt::MAX_BYTES as u64) as u32;
            self.ring.write(gpu, &emit::fill(dst + done, value, n)?)?;
            done += n as u64;
        }
        let mut f = [0u32; 10];
        let n = emit::fence(&mut f, fence, seq, true, false)?;
        self.ring.write(gpu, &f[..n])?;
        self.commit(gpu, db)
    }

    /// `sdma_v6_0_ring_emit_ib`: NOPs so the 6-dword INDIRECT packet ends on
    /// an 8-dword boundary, then the packet (IB base 32-byte aligned).
    pub fn run_ib(&mut self, gpu: &mut impl GpuMem, db: &mut impl Doorbells, ib: u64, ib_dwords: u32, csa: u64, fence: u64, seq: u64) -> Result<(), Error> {
        if ib % 32 != 0 {
            return Err(Error::Align);
        }
        self.ring.begin(gpu, 7 + 6 + 10)?;
        let pad = (2u64.wrapping_sub(self.ring.wptr()) & 7) as usize;
        self.ring.write(gpu, &[0u32; 7][..pad])?;
        self.ring.write(gpu, &[pkt::header(pkt::OP_INDIRECT, 0) | pkt::indirect_vmid(0), ib as u32 & 0xffff_ffe0, (ib >> 32) as u32, ib_dwords, csa as u32, (csa >> 32) as u32])?;
        let mut f = [0u32; 10];
        let n = emit::fence(&mut f, fence, seq, true, false)?;
        self.ring.write(gpu, &f[..n])?;
        self.commit(gpu, db)
    }

    pub fn gc(&self) -> Segments {
        self.gc
    }
}
