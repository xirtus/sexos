// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! A command ring in GPU memory, the way every GFX 11 engine reads one: a
//! power-of-two circle of dwords, a write pointer the driver publishes
//! (register or doorbell plus a shadow copy in memory) and a read pointer the
//! engine writes back to memory.
//!
//! Behaviour follows Linux `amdgpu_ring.c` / `amdgpu_ring.h`: the write
//! pointer counts dwords and only grows (`wptr & buf_mask` is the slot);
//! every commit is padded with the engine's NOPs up to `align_mask + 1`
//! dwords (`amdgpu_ring_pad_to_align`), and a submission is first rounded up
//! to that size (`amdgpu_ring_alloc`). Unlike Linux, which trusts its fences,
//! [`Ring::begin`] also refuses to overwrite dwords the engine has not read.

use crate::{Error, GpuMem};

/// Doorbell BAR (BAR 2) writes. `index` is the doorbell in dwords, as Linux
/// keeps it in `ring->doorbell_index` (a 64-bit doorbell uses `index` and
/// `index + 1`); `WDOORBELL64(index, v)` writes the 64 bits at byte
/// `index * 4`.
pub trait Doorbells {
    fn write64(&mut self, index: u32, value: u64);
}

/// How an engine pads its ring (Linux `amdgpu_ring_funcs`: `align_mask`,
/// `nop`, `insert_nop`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// GFX, compute and KIQ rings: `align_mask` 0xff, NOP =
    /// `PACKET3(NOP, 0x3FFF)`; padding is one NOP packet whose body fills
    /// the gap (`gfx_v11_ring_insert_nop`; the KIQ ring uses plain
    /// `amdgpu_ring_insert_nop`, which is the same dword repeated).
    Pm4,
    /// SDMA 6: `align_mask` 0xf, NOP = `SDMA_OP_NOP` (0), one per dword
    /// (`sdma_v6_0_ring_insert_nop` without burst NOPs).
    Sdma,
    /// MES scheduler ring: `align_mask` 1, NOP = 0.
    Mes,
}

impl Kind {
    pub const fn align_mask(self) -> u32 {
        match self {
            Kind::Pm4 => 0xff,
            Kind::Sdma => 0xf,
            Kind::Mes => 1,
        }
    }
    const fn nop(self) -> u32 {
        match self {
            Kind::Pm4 => crate::pm4::NOP_FILL,
            Kind::Sdma | Kind::Mes => 0,
        }
    }
}

/// Where a ring and its pointers live, all GPU (MC) addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingMem {
    /// Ring buffer, 256-byte aligned (the base registers take `addr >> 8`).
    pub base: u64,
    /// Ring size in bytes, a power of two, at least 4 KiB.
    pub bytes: u32,
    /// The engine writes its read pointer here (dword aligned).
    pub rptr: u64,
    /// Shadow of the write pointer the engine polls (qword aligned).
    pub wptr: u64,
}

#[derive(Debug)]
pub struct Ring {
    pub mem: RingMem,
    pub kind: Kind,
    /// Dwords written so far (Linux `ring->wptr`).
    wptr: u64,
    /// Start of the current submission and its rounded size.
    start: u64,
    budget: u32,
}

impl Ring {
    pub fn new(mem: RingMem, kind: Kind) -> Result<Ring, Error> {
        if !mem.bytes.is_power_of_two() || mem.bytes < 4096 {
            return Err(Error::BadArgument);
        }
        if mem.base % 256 != 0 || mem.rptr % 4 != 0 || mem.wptr % 8 != 0 {
            return Err(Error::Align);
        }
        Ok(Ring { mem, kind, wptr: 0, start: 0, budget: 0 })
    }

    pub fn dwords(&self) -> u32 {
        self.mem.bytes / 4
    }
    fn mask(&self) -> u64 {
        self.dwords() as u64 - 1
    }
    /// Dwords written so far (never wraps).
    pub fn wptr(&self) -> u64 {
        self.wptr
    }
    /// `order_base_2(size / 4)`, the RB_SIZE / QUEUE_SIZE field input.
    pub fn log2_dwords(&self) -> u32 {
        self.dwords().trailing_zeros()
    }

    /// The engine's read pointer, in dwords, from its writeback slot. GFX 11
    /// CP rings write a 32-bit dword count; SDMA writes a 64-bit byte count
    /// (`sdma_v6_0_ring_get_rptr` shifts it right by 2).
    pub fn rptr(&self, mem: &mut impl GpuMem) -> u64 {
        mem.invalidate();
        match self.kind {
            Kind::Sdma => {
                let lo = mem.read_u32(self.mem.rptr) as u64;
                let hi = mem.read_u32(self.mem.rptr + 4) as u64;
                (lo | hi << 32) >> 2
            }
            _ => mem.read_u32(self.mem.rptr) as u64,
        }
    }

    /// Dwords the engine has not consumed yet.
    pub fn pending(&self, mem: &mut impl GpuMem) -> u32 {
        ((self.wptr.wrapping_sub(self.rptr(mem))) & self.mask()) as u32
    }

    /// Start a submission of up to `ndw` dwords: rounds it up to the
    /// engine's fetch size (`amdgpu_ring_alloc`) and checks the engine has
    /// read far enough that nothing unread is overwritten.
    pub fn begin(&mut self, mem: &mut impl GpuMem, ndw: u32) -> Result<(), Error> {
        let am = self.kind.align_mask();
        let ndw = ndw.checked_add(am).ok_or(Error::BadArgument)? & !am;
        // Padding at commit can add up to align_mask dwords more.
        let need = ndw as u64 + am as u64;
        let free = self.dwords() as u64 - 1 - self.pending(mem) as u64;
        if need > free {
            return Err(Error::RingFull);
        }
        self.start = self.wptr;
        self.budget = ndw + am;
        Ok(())
    }

    /// Append dwords (Linux `amdgpu_ring_write_multiple`), wrapping at the end.
    pub fn write(&mut self, mem: &mut impl GpuMem, dw: &[u32]) -> Result<(), Error> {
        let used = (self.wptr - self.start) as u32;
        if used as usize + dw.len() > self.budget as usize {
            return Err(Error::RingFull);
        }
        for &v in dw {
            let slot = self.wptr & self.mask();
            mem.write_u32(self.mem.base + slot * 4, v);
            self.wptr += 1;
        }
        Ok(())
    }

    /// Pad to the engine's fetch size (`amdgpu_ring_pad_to_align`) and make
    /// the dwords visible to the GPU. The caller then publishes the new write
    /// pointer the way its engine wants.
    pub fn finish(&mut self, mem: &mut impl GpuMem) -> Result<(), Error> {
        let am = self.kind.align_mask() as u64;
        let count = ((am + 1) - (self.wptr & am)) & am;
        if count > 0 {
            let mut pad = [self.kind.nop(); 256];
            if self.kind == Kind::Pm4 && count > 1 {
                // gfx_v11_ring_insert_nop: one NOP header whose body covers
                // the rest (count field = body dwords - 1, at most 0x3ffe).
                pad[0] = crate::pm4::header(crate::pm4::op::NOP, (count as u32 - 2).min(0x3ffe));
            }
            self.write(mem, &pad[..count as usize])?;
        }
        mem.flush();
        Ok(())
    }

    /// Publish the write pointer through a doorbell: the shadow copy first,
    /// then the doorbell (Linux `set_wptr` with `use_doorbell`). `shift` is 2
    /// for SDMA, whose pointers count bytes.
    pub fn ring_doorbell(&self, mem: &mut impl GpuMem, db: &mut impl Doorbells, index: u32, shift: u32) {
        let v = self.wptr << shift;
        mem.write(self.mem.wptr, &v.to_le_bytes());
        mem.flush();
        db.write64(index, v);
    }

    /// Restart from an empty ring (after the engine was reset).
    pub fn reset(&mut self, mem: &mut impl GpuMem) {
        self.wptr = 0;
        self.start = 0;
        self.budget = 0;
        mem.write(self.mem.wptr, &[0u8; 8]);
        mem.write(self.mem.rptr, &[0u8; 8]);
    }
}
