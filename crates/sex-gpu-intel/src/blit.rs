// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Gen12 (Tiger Lake) copy engine, BCS0: the first piece of Intel GPU
//! acceleration. It fills rectangles and copies pixels between buffers in the
//! scanout region so the CPU does not have to.
//!
//! Behaviour follows Linux i915, read for how the hardware works (no code is
//! shared): execlists submission through the ELSQ (`enable_execlists`,
//! `execlists_submit_ports`), a logical ring context built from
//! `gen12_xcs_offsets` with restore inhibited on the first load
//! (`__lrc_init_regs`), a 4-level per-process GPU page table (`gen8_ppgtt`,
//! `gen12_pte_encode`), the private PAT table (`tgl_setup_private_ppat`),
//! breadcrumbs written with MI_FLUSH_DW (`gen12_emit_fini_breadcrumb_xcs`)
//! and the blitter commands of `intel_migrate.c` (XY_FAST_COPY_BLT,
//! XY_COLOR_BLT). Provenance per behaviour: docs/INTEL_GPU_ACCEL_PLAN_2026_12_05.md.
//!
//! Memory: everything lives in Display's scanout region, which BOOT maps into
//! the GGTT at `gpu_base` and the IOMMU maps for the GPU (identity, DMA
//! address = `dma_base`). The engine area at its end holds the status page,
//! the context image, the ring and the page tables. The page table maps the
//! region again at the same GPU addresses, so one number names a buffer for
//! both the GGTT (ring, context, status page) and the blitter (pixels).

use crate::{Error, Mmio};

/// MMIO base of the first copy engine.
pub const BCS0: u32 = 0x22000;
const RING_TAIL: u32 = 0x30;
const RING_HEAD: u32 = 0x34;
const RING_ACTHD: u32 = 0x74;
const RING_HWS_PGA: u32 = 0x80;
const RING_HWSTAM: u32 = 0x98;
const RING_MI_MODE: u32 = 0x9c;
const RING_EIR: u32 = 0xb0;
const RING_ESR: u32 = 0xb8;
const RING_EXECLIST_STATUS_LO: u32 = 0x234;
const RING_EXECLIST_STATUS_HI: u32 = 0x238;
const RING_MODE_GEN7: u32 = 0x29c;
const RING_CONTEXT_STATUS_PTR: u32 = 0x3a0;
const RING_EXECLIST_SQ: u32 = 0x510;
const RING_EXECLIST_CONTROL: u32 = 0x550;
const GEN11_GFX_DISABLE_LEGACY_MODE: u32 = 1 << 3;
const STOP_RING: u32 = 1 << 8;
const EL_CTRL_LOAD: u32 = 1;
/// GT forcewake request and its acknowledge (BCS registers are GT domain).
pub const FORCEWAKE_GT: u32 = 0xa188;
pub const FORCEWAKE_ACK_GT: u32 = 0x130044;
const FORCEWAKE_KERNEL: u32 = 1;
pub const PAT_INDEX: u32 = 0x4800;
pub const RING_FAULT: u32 = 0xcec4;
/// PAT entries as i915 programs them on Tiger Lake: 0 WB, 1 WC, 2 WT, 3 UC, 4-7 WB.
pub const PAT: [u32; 8] = [3, 1, 2, 0, 3, 3, 3, 3];
/// Pixels go uncached (PAT index 3): the display engine does not snoop.
const PAT_UC: u64 = 3;

const fn masked_on(bits: u32) -> u32 { bits << 16 | bits }
const fn masked_off(bits: u32) -> u32 { bits << 16 }

// Command streamer instructions.
const fn mi(op: u32, flags: u32) -> u32 { op << 23 | flags }
pub const MI_NOOP: u32 = 0;
const MI_USER_INTERRUPT: u32 = mi(0x02, 0);
const MI_ARB_ON_OFF: u32 = mi(0x08, 0);
const MI_ARB_ENABLE: u32 = 1;
const MI_ARB_CHECK: u32 = mi(0x05, 0);
pub const MI_BATCH_BUFFER_END: u32 = mi(0x0a, 0);
const MI_FLUSH_DW: u32 = mi(0x26, 1);
const MI_FLUSH_DW_STORE_INDEX: u32 = 1 << 21;
const MI_INVALIDATE_TLB: u32 = 1 << 18;
const MI_FLUSH_DW_OP_STOREDW: u32 = 1 << 14;
const MI_FLUSH_DW_USE_GTT: u32 = 1 << 2;
const fn mi_lri(count: u32) -> u32 { mi(0x22, 2 * count - 1) }
const MI_LRI_FORCE_POSTED: u32 = 1 << 12;
const MI_LRI_LRM_CS_MMIO: u32 = 1 << 19;
const fn preparser_disable(on: bool) -> u32 { MI_ARB_CHECK | 1 << 8 | on as u32 }
pub const XY_COLOR_BLT: u32 = 2 << 29 | 0x50 << 22;
pub const XY_FAST_COPY_BLT: u32 = 2 << 29 | 0x42 << 22;
const BLT_WRITE_RGBA: u32 = 3 << 20;
const BLT_DEPTH_32: u32 = 3 << 24;
const BLT_ROP_COLOR_COPY: u32 = 0xf0 << 16;

// Logical ring context (register state page, dword indexes).
const CTX_CONTEXT_CONTROL: usize = 0x03;
const CTX_RING_HEAD: usize = 0x05;
const CTX_RING_TAIL: usize = 0x07;
const CTX_RING_START: usize = 0x09;
const CTX_RING_CTL: usize = 0x0b;
const CTX_PDP0_UDW: usize = 0x31;
const CTX_PDP0_LDW: usize = 0x33;
/// RING_MI_MODE's slot in a Gen12 image (`lrc_ring_mi_mode`).
const CTX_MI_MODE: usize = 0x60;
const CTX_CTRL_ENGINE_CTX_RESTORE_INHIBIT: u32 = 1 << 0;
const CTX_CTRL_INHIBIT_SYN_CTX_SWITCH: u32 = 1 << 3;
/// Registers the context image loads, Gen12 copy/video engines
/// (`gen12_xcs_offsets`): (dwords to skip, posted LRI of these offsets).
const XCS_OFFSETS: [(usize, &[u32]); 2] = [
    (1, &[0x244, 0x034, 0x030, 0x038, 0x03c, 0x168, 0x140, 0x110, 0x1c0, 0x1c4, 0x1c8, 0x180, 0x2b4]),
    (5, &[0x3a8, 0x28c, 0x288, 0x284, 0x280, 0x27c, 0x278, 0x274, 0x270]),
];
/// Context descriptor: valid, privileged, 4-level (legacy 64-bit) addressing.
const CTX_VALID: u32 = 1 << 0;
const CTX_FORCE_RESTORE: u32 = 1 << 2;
const CTX_LEGACY_64B: u32 = 3 << 3;
const CTX_PRIVILEGE: u32 = 1 << 8;
/// Upper descriptor dword: software context id 1, copy engine class 3, instance 0.
const CCID: u32 = 1 << (37 - 32) | 3 << (61 - 32);

/// Status page dwords: context status buffer, its write pointer, our fence.
const HWS_CSB: u64 = 0x10 * 4;
const HWS_CSB_WRITE: u64 = 0x2f * 4;
const CSB_ENTRIES: u32 = 12;
pub const HWS_SEQNO: u64 = 0x40 * 4;
/// Per-context status page scratch dword the invalidating flush writes.
const PPHWSP_SCRATCH: u32 = 0x34 * 4;

const PAGE: u64 = 4096;
const TWO_MIB: u64 = 2 << 20;
pub const RING_BYTES: u64 = 16 * 1024;
pub const CONTEXT_PAGES: u64 = 4;
/// Fixed pages of the engine area: status page, context, ring, scratch.
pub const FIXED_PAGES: u64 = 16;

/// Byte offsets (from the region start) of the engine area's parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub hwsp: u64,
    pub context: u64,
    pub ring: u64,
    pub scratch: u64,
    /// PML4, PDP, PD, then `page_tables` last-level tables.
    pub tables: u64,
    pub page_tables: u64,
    /// Bytes of the region the GPU page table maps.
    pub mapped: u64,
}

impl Area {
    /// The engine area at `offset` (`bytes` long) of a region `region` bytes
    /// long, mapped on the GPU from `gpu_base`. None if it does not fit.
    pub fn new(gpu_base: u64, region: u64, offset: u64, bytes: u64) -> Option<Self> {
        if gpu_base % TWO_MIB != 0 || offset % PAGE != 0 || offset.checked_add(bytes)? > region { return None; }
        // One page directory (1 GiB) covers the whole mapping.
        let first = (gpu_base >> 21) & 511;
        let page_tables = region.div_ceil(TWO_MIB);
        if (gpu_base >> 30) != ((gpu_base + region - 1) >> 30) || first + page_tables > 512 { return None; }
        if bytes < (FIXED_PAGES + 3 + page_tables) * PAGE { return None; }
        let ring = offset + (1 + CONTEXT_PAGES) * PAGE;
        Some(Self { hwsp: offset, context: offset + PAGE, ring, scratch: ring + RING_BYTES,
            tables: offset + FIXED_PAGES * PAGE, page_tables, mapped: region })
    }
}

/// Where the region sits for the CPU's writes and the GPU's reads.
pub trait Memory {
    fn write(&mut self, offset: u64, value: u32);
    fn read(&mut self, offset: u64) -> u32;
    /// Write CPU-cached bytes back so the GPU reads them.
    fn flush(&mut self, offset: u64, bytes: u64);
    /// Drop CPU-cached bytes so the next read sees what the GPU wrote.
    fn invalidate(&mut self, offset: u64, bytes: u64);
    fn write64(&mut self, offset: u64, value: u64) {
        self.write(offset, value as u32);
        self.write(offset + 4, (value >> 32) as u32);
    }
}

/// A linear 32-bit-per-pixel buffer the blitter reads or writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Surface { pub gpu: u64, pub pitch: u32, pub width: u32, pub height: u32 }

/// Engine registers worth a log line when something goes wrong.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status { pub head: u32, pub tail: u32, pub acthd: u32, pub execlist: u64, pub eir: u32, pub esr: u32, pub fault: u32, pub csb_write: u32, pub seqno: u32 }

/// The copy engine, started, with one context and its ring.
pub struct Blitter {
    area: Area,
    gpu_base: u64,
    /// Next free byte of the ring, and the tail last given to the engine.
    write: u64,
    tail: u64,
    /// Commands of the job being built.
    job: [u32; 512],
    len: usize,
    pub seqno: u32,
    pub submitted: u32,
    first: bool,
}

/// Ask for the GT power well and wait for the acknowledge.
pub fn forcewake(m: &mut impl Mmio, on: bool, budget: u32) -> Result<(), Error> {
    m.write(FORCEWAKE_GT, if on { masked_on(FORCEWAKE_KERNEL) } else { masked_off(FORCEWAKE_KERNEL) });
    crate::wait_for(m, FORCEWAKE_ACK_GT, FORCEWAKE_KERNEL, if on { FORCEWAKE_KERNEL } else { 0 }, budget).map(|_| ())
}

/// Fill the four-level page table: GPU address `gpu_base + o` reaches DMA
/// address `dma_base + o` for every page of the region, nothing else.
pub fn write_page_table(mem: &mut impl Memory, a: &Area, gpu_base: u64, dma_base: u64) {
    let present_rw = 0b11u64;
    let (pml4, pdp, pd) = (a.tables, a.tables + PAGE, a.tables + 2 * PAGE);
    for t in 0..3 + a.page_tables { for i in 0..1024 { mem.write(a.tables + t * PAGE + i * 4, 0); } }
    mem.write64(pml4 + ((gpu_base >> 39) & 511) * 8, (dma_base + pdp) | present_rw);
    mem.write64(pdp + ((gpu_base >> 30) & 511) * 8, (dma_base + pd) | present_rw);
    let first = (gpu_base >> 21) & 511;
    for t in 0..a.page_tables {
        let pt = a.tables + (3 + t) * PAGE;
        mem.write64(pd + (first + t) * 8, (dma_base + pt) | present_rw);
        for i in 0..512 {
            let off = t * TWO_MIB + i * PAGE;
            if off >= a.mapped { break; }
            mem.write64(pt + i * 8, (dma_base + off) | present_rw | (PAT_UC & 1) << 3 | (PAT_UC >> 1 & 1) << 4);
        }
    }
    mem.flush(a.tables, (3 + a.page_tables) * PAGE);
}

/// Build the context image: the register state page holds LRI headers and
/// register offsets, the ring registers, the page table root, and restore
/// inhibited so the first load takes nothing else from memory.
pub fn write_context(mem: &mut impl Memory, a: &Area, gpu_base: u64, dma_base: u64) {
    for i in 0..CONTEXT_PAGES * PAGE / 4 { mem.write(a.context + i * 4, 0); }
    let regs = a.context + PAGE;
    let mut i = 0usize;
    for (skip, offsets) in XCS_OFFSETS {
        i += skip;
        mem.write(regs + i as u64 * 4, mi_lri(offsets.len() as u32) | MI_LRI_FORCE_POSTED | MI_LRI_LRM_CS_MMIO);
        i += 1;
        for &o in offsets { mem.write(regs + i as u64 * 4, BCS0 + o); i += 2; }
    }
    mem.write(regs + i as u64 * 4, MI_BATCH_BUFFER_END | 1);
    let root = dma_base + a.tables;
    for (idx, v) in [
        (CTX_CONTEXT_CONTROL, masked_on(CTX_CTRL_INHIBIT_SYN_CTX_SWITCH) | masked_off(CTX_CTRL_ENGINE_CTX_RESTORE_INHIBIT) | CTX_CTRL_ENGINE_CTX_RESTORE_INHIBIT),
        (CTX_RING_START, (gpu_base + a.ring) as u32),
        (CTX_RING_HEAD, 0),
        (CTX_RING_TAIL, 0),
        (CTX_RING_CTL, (RING_BYTES - PAGE) as u32 | 1),
        (CTX_PDP0_UDW, (root >> 32) as u32),
        (CTX_PDP0_LDW, root as u32),
        (CTX_MI_MODE + 1, masked_off(STOP_RING)),
    ] { mem.write(regs + idx as u64 * 4, v); }
    mem.flush(a.context, CONTEXT_PAGES * PAGE);
}

impl Blitter {
    /// Take the copy engine: power, PAT, page table, context, status page,
    /// execlists on. The region must already be in the GGTT at `gpu_base`.
    pub fn start(m: &mut impl Mmio, mem: &mut impl Memory, gpu_base: u64, dma_base: u64, area: Area, budget: u32) -> Result<Self, Error> {
        if gpu_base + area.mapped > 1 << 32 { return Err(Error::BadArgument); }
        forcewake(m, true, budget)?;
        for (i, &v) in PAT.iter().enumerate() { m.write(PAT_INDEX + i as u32 * 4, v); }
        write_page_table(mem, &area, gpu_base, dma_base);
        write_context(mem, &area, gpu_base, dma_base);
        for i in 0..PAGE / 4 { mem.write(area.hwsp + i * 4, 0); }
        for i in 0..CSB_ENTRIES as u64 * 2 { mem.write(area.hwsp + HWS_CSB + i * 4, u32::MAX); }
        mem.write(area.hwsp + HWS_CSB_WRITE, CSB_ENTRIES - 1);
        for i in 0..RING_BYTES / 4 { mem.write(area.ring + i * 4, MI_NOOP); }
        mem.flush(area.hwsp, PAGE);
        mem.flush(area.ring, RING_BYTES);
        let b = BCS0;
        m.write(b + RING_HWSTAM, u32::MAX);
        m.write(b + RING_MODE_GEN7, masked_on(GEN11_GFX_DISABLE_LEGACY_MODE));
        m.write(b + RING_MI_MODE, masked_off(STOP_RING));
        m.write(b + RING_CONTEXT_STATUS_PTR, 0xffff << 16 | (CSB_ENTRIES - 1) << 8 | (CSB_ENTRIES - 1));
        m.write(b + RING_HWS_PGA, (gpu_base + area.hwsp) as u32);
        let _ = m.read(b + RING_HWS_PGA);
        Ok(Self { area, gpu_base, write: 0, tail: 0, job: [0; 512], len: 0, seqno: 0, submitted: 0, first: true })
    }

    pub fn area(&self) -> &Area { &self.area }

    fn emit(&mut self, words: &[u32]) -> Result<(), Error> {
        // Room for the closing flush, breadcrumb and tail (16 dwords).
        if self.len + words.len() + 16 > self.job.len() { return Err(Error::BadArgument); }
        self.job[self.len..self.len + words.len()].copy_from_slice(words);
        self.len += words.len();
        Ok(())
    }

    fn rect_ok(s: &Surface, x: u32, y: u32, w: u32, h: u32) -> bool {
        w > 0 && h > 0 && x.checked_add(w).is_some_and(|r| r <= s.width) && y.checked_add(h).is_some_and(|b| b <= s.height)
            && s.pitch % 4 == 0 && s.pitch >= s.width * 4 && s.pitch < 32768 && s.width < 32768 && s.height < 32768
    }

    fn inside(&self, s: &Surface) -> bool {
        s.gpu >= self.gpu_base && (s.gpu - self.gpu_base) + s.pitch as u64 * s.height as u64 <= self.area.hwsp
    }

    /// Fill `w` x `h` pixels at (`x`, `y`) of `dst` with `color`.
    pub fn fill(&mut self, dst: &Surface, x: u32, y: u32, w: u32, h: u32, color: u32) -> Result<(), Error> {
        if !Self::rect_ok(dst, x, y, w, h) || !self.inside(dst) { return Err(Error::BadArgument); }
        self.emit(&[XY_COLOR_BLT | BLT_WRITE_RGBA | (7 - 2), BLT_DEPTH_32 | BLT_ROP_COLOR_COPY | dst.pitch,
            y << 16 | x, (y + h) << 16 | (x + w), dst.gpu as u32, (dst.gpu >> 32) as u32, color, MI_NOOP])
    }

    /// Copy `w` x `h` pixels from (`sx`, `sy`) of `src` to (`dx`, `dy`) of
    /// `dst`. The two rectangles must not overlap (fast copy has no direction).
    #[allow(clippy::too_many_arguments)]
    pub fn copy(&mut self, dst: &Surface, dx: u32, dy: u32, src: &Surface, sx: u32, sy: u32, w: u32, h: u32) -> Result<(), Error> {
        if !Self::rect_ok(dst, dx, dy, w, h) || !Self::rect_ok(src, sx, sy, w, h) || !self.inside(dst) || !self.inside(src) {
            return Err(Error::BadArgument);
        }
        if dst.gpu == src.gpu && dx < sx + w && sx < dx + w && dy < sy + h && sy < dy + h { return Err(Error::BadArgument); }
        self.emit(&[XY_FAST_COPY_BLT | (10 - 2), BLT_DEPTH_32 | dst.pitch, dy << 16 | dx, (dy + h) << 16 | (dx + w),
            dst.gpu as u32, (dst.gpu >> 32) as u32, sy << 16 | sx, src.pitch, src.gpu as u32, (src.gpu >> 32) as u32])
    }

    /// Commands queued and not yet submitted.
    pub fn pending(&self) -> usize { self.len }

    /// Close the job (flush, fence), copy it into the ring and hand the new
    /// tail to the engine. Returns the job's fence number. The previous job
    /// must be finished (`wait`), so a job never overwrites unread commands.
    pub fn submit(&mut self, m: &mut impl Mmio, mem: &mut impl Memory) -> Result<u32, Error> {
        if self.submitted != self.completed(mem) { return Err(Error::NotSupported); }
        let seqno = self.seqno.wrapping_add(1).max(1);
        let fence = (self.gpu_base + self.area.hwsp + HWS_SEQNO) as u32;
        let mut words = [0u32; 512 + 32];
        let mut n = 0;
        macro_rules! put { ($w:expr) => {{ let w: &[u32] = $w; words[n..n + w.len()].copy_from_slice(w); n += w.len(); }}; }
        // Start: drop stale translations (gen12_emit_flush_xcs, invalidate).
        put!(&[preparser_disable(true), (MI_FLUSH_DW + 1) | MI_FLUSH_DW_STORE_INDEX | MI_FLUSH_DW_OP_STOREDW | MI_INVALIDATE_TLB,
            PPHWSP_SCRATCH, 0, 0, preparser_disable(false)]);
        put!(&self.job[..self.len]);
        // End: stalling flush, then the fence (gen12_emit_fini_breadcrumb_xcs).
        put!(&[MI_FLUSH_DW + 1, 0, 0, 0, (MI_FLUSH_DW + 1) | MI_FLUSH_DW_OP_STOREDW, fence | MI_FLUSH_DW_USE_GTT, 0, seqno,
            MI_USER_INTERRUPT, MI_ARB_ON_OFF | MI_ARB_ENABLE]);
        if n % 2 == 1 { put!(&[MI_NOOP]); }
        let tail_words = n;
        // Two more for WaIdleLiteRestore: the next tail always moves on.
        put!(&[MI_ARB_CHECK, MI_NOOP]);
        self.len = 0;
        let bytes = n as u64 * 4;
        if self.write + bytes > RING_BYTES {
            // Pad to the end; the engine wraps to the ring's start.
            let mut o = self.write;
            while o < RING_BYTES { mem.write(self.area.ring + o, MI_NOOP); o += 4; }
            mem.flush(self.area.ring + self.write, RING_BYTES - self.write);
            self.write = 0;
        }
        for (i, &w) in words[..n].iter().enumerate() { mem.write(self.area.ring + self.write + i as u64 * 4, w); }
        mem.flush(self.area.ring + self.write, bytes);
        self.tail = self.write + tail_words as u64 * 4;
        self.write = (self.write + bytes) % RING_BYTES;
        let regs = self.area.context + PAGE;
        mem.write(regs + CTX_RING_TAIL as u64 * 4, self.tail as u32);
        mem.flush(regs, 64);
        let mut low = (self.gpu_base + self.area.context) as u32 | CTX_LEGACY_64B | CTX_VALID | CTX_PRIVILEGE;
        if self.first { low |= CTX_FORCE_RESTORE; self.first = false; }
        // ELSQ: port 1 empty, port 0 our context, then load.
        m.write(BCS0 + RING_EXECLIST_SQ + 8, 0);
        m.write(BCS0 + RING_EXECLIST_SQ + 12, 0);
        m.write(BCS0 + RING_EXECLIST_SQ, low);
        m.write(BCS0 + RING_EXECLIST_SQ + 4, CCID);
        m.write(BCS0 + RING_EXECLIST_CONTROL, EL_CTRL_LOAD);
        self.seqno = seqno;
        self.submitted = seqno;
        Ok(seqno)
    }

    /// The last fence the engine wrote.
    pub fn completed(&self, mem: &mut impl Memory) -> u32 {
        mem.invalidate(self.area.hwsp + HWS_SEQNO, 4);
        mem.read(self.area.hwsp + HWS_SEQNO)
    }

    /// Wait (bounded by `budget` polls) until fence `seqno` is written.
    pub fn wait(&self, mem: &mut impl Memory, seqno: u32, budget: u32) -> Result<(), Error> {
        for _ in 0..budget.max(1) {
            if self.completed(mem).wrapping_sub(seqno) as i32 >= 0 { return Ok(()); }
            core::hint::spin_loop();
        }
        Err(Error::Timeout(HWS_SEQNO as u32))
    }

    pub fn status(&self, m: &mut impl Mmio, mem: &mut impl Memory) -> Status {
        let b = BCS0;
        mem.invalidate(self.area.hwsp, PAGE);
        Status { head: m.read(b + RING_HEAD), tail: m.read(b + RING_TAIL), acthd: m.read(b + RING_ACTHD),
            execlist: m.read(b + RING_EXECLIST_STATUS_LO) as u64 | (m.read(b + RING_EXECLIST_STATUS_HI) as u64) << 32,
            eir: m.read(b + RING_EIR), esr: m.read(b + RING_ESR), fault: m.read(RING_FAULT),
            csb_write: mem.read(self.area.hwsp + HWS_CSB_WRITE), seqno: mem.read(self.area.hwsp + HWS_SEQNO) }
    }

    /// Context status buffer entry `i` (0..12): what the engine reported.
    pub fn csb(&self, mem: &mut impl Memory, i: u32) -> u64 {
        let o = self.area.hwsp + HWS_CSB + (i % CSB_ENTRIES) as u64 * 8;
        mem.read(o) as u64 | (mem.read(o + 4) as u64) << 32
    }

    /// Let the GT power down again between jobs.
    pub fn release(&self, m: &mut impl Mmio, budget: u32) -> Result<(), Error> { forcewake(m, false, budget) }
}
