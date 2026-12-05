// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! PM4 type-3 packets for the GFX 11 command processors (graphics ME/PFP,
//! compute MEC and the KIQ), built into a caller's dword buffer.
//!
//! Opcodes and field layouts come from AMD's MIT-licensed `nvd.h` (which the
//! Linux gfx_v11_0 driver includes) and `soc15d.h`; each builder says which
//! Linux function emits the same dwords.

use crate::Error;

/// `PACKET3(op, n)`: type 3, opcode, `n` = body dwords - 1.
pub const fn header(op: u32, n: u32) -> u32 {
    (3 << 30) | ((op & 0xff) << 8) | ((n & 0x3fff) << 16)
}

/// The NOP the GFX rings are filled with (`.nop = PACKET3(PACKET3_NOP, 0x3FFF)`).
pub const NOP_FILL: u32 = header(op::NOP, 0x3fff);

pub mod op {
    pub const NOP: u32 = 0x10;
    pub const CLEAR_STATE: u32 = 0x12;
    pub const DISPATCH_DIRECT: u32 = 0x15;
    pub const CONTEXT_CONTROL: u32 = 0x28;
    pub const WRITE_DATA: u32 = 0x37;
    pub const WAIT_REG_MEM: u32 = 0x3c;
    pub const INDIRECT_BUFFER: u32 = 0x3f;
    pub const EVENT_WRITE: u32 = 0x46;
    pub const RELEASE_MEM: u32 = 0x49;
    pub const PREAMBLE_CNTL: u32 = 0x4a;
    pub const ACQUIRE_MEM: u32 = 0x58;
    pub const SET_CONTEXT_REG: u32 = 0x69;
    pub const SET_SH_REG: u32 = 0x76;
    pub const SET_UCONFIG_REG: u32 = 0x79;
    pub const SET_RESOURCES: u32 = 0xa0;
    pub const MAP_QUEUES: u32 = 0xa2;
}

/// Register windows the SET_*_REG packets address relative to (absolute
/// dword offsets, i.e. segment base + register).
pub const CONTEXT_REG_START: u32 = 0xa000;
pub const SH_REG_START: u32 = 0x2c00;
pub const UCONFIG_REG_START: u32 = 0xc000;

pub const PREAMBLE_BEGIN_CLEAR_STATE: u32 = 2 << 28;
pub const PREAMBLE_END_CLEAR_STATE: u32 = 3 << 28;

/// WRITE_DATA control word fields (`soc15d.h`).
pub mod write_data {
    pub const fn dst_sel(x: u32) -> u32 { x << 8 }
    pub const WR_CONFIRM: u32 = 1 << 20;
    pub const fn engine_sel(x: u32) -> u32 { x << 30 }
    /// DST_SEL 0 = register, 5 = memory (async).
    pub const DST_REG: u32 = 0;
    pub const DST_MEM: u32 = 5;
}

/// RELEASE_MEM fields (`nvd.h`).
pub mod release_mem {
    pub const fn event_type(x: u32) -> u32 { x }
    pub const fn event_index(x: u32) -> u32 { x << 8 }
    pub const GCR_GLM_WB: u32 = 1 << 12;
    pub const GCR_GLM_INV: u32 = 1 << 13;
    pub const GCR_GL2_WB: u32 = 1 << 21;
    pub const GCR_SEQ: u32 = 1 << 22;
    pub const fn cache_policy(x: u32) -> u32 { x << 25 }
    pub const fn data_sel(x: u32) -> u32 { x << 29 }
    pub const fn int_sel(x: u32) -> u32 { x << 24 }
    /// `CACHE_FLUSH_AND_INV_TS_EVENT` (navi10_enum.h).
    pub const CACHE_FLUSH_AND_INV_TS_EVENT: u32 = 0x14;
}

/// INDIRECT_BUFFER control: `INDIRECT_BUFFER_VALID` (bit 23), length in dwords
/// in the low 20 bits, VMID in bits 24..27.
pub const INDIRECT_BUFFER_VALID: u32 = 1 << 23;

/// MAP_QUEUES fields (`nvd.h`).
pub mod map_queues {
    pub const fn queue_sel(x: u32) -> u32 { x << 4 }
    pub const fn vmid(x: u32) -> u32 { x << 8 }
    pub const fn queue(x: u32) -> u32 { x << 13 }
    pub const fn pipe(x: u32) -> u32 { x << 16 }
    pub const fn me(x: u32) -> u32 { x << 18 }
    pub const fn queue_type(x: u32) -> u32 { x << 21 }
    pub const fn alloc_format(x: u32) -> u32 { x << 24 }
    pub const fn engine_sel(x: u32) -> u32 { x << 26 }
    pub const fn num_queues(x: u32) -> u32 { x << 29 }
    pub const fn doorbell_offset(x: u32) -> u32 { x << 2 }
}

/// COMPUTE_DISPATCH_INITIATOR fields (`gc_11_5_0_sh_mask.h`).
pub mod dispatch {
    pub const COMPUTE_SHADER_EN: u32 = 1 << 0;
    pub const FORCE_START_AT_000: u32 = 1 << 2;
    pub const ORDER_MODE: u32 = 1 << 6;
    /// Wave32 instead of wave64.
    pub const CS_W32_EN: u32 = 1 << 15;
}

/// A PM4 stream being written into `buf` (an indirect buffer, or staging for
/// a ring write).
pub struct Pm4<'a> {
    buf: &'a mut [u32],
    len: usize,
}

impl<'a> Pm4<'a> {
    pub fn new(buf: &'a mut [u32]) -> Pm4<'a> {
        Pm4 { buf, len: 0 }
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn words(&self) -> &[u32] {
        &self.buf[..self.len]
    }

    pub fn push(&mut self, dw: &[u32]) -> Result<&mut Self, Error> {
        let end = self.len + dw.len();
        if end > self.buf.len() {
            return Err(Error::RingFull);
        }
        self.buf[self.len..end].copy_from_slice(dw);
        self.len = end;
        Ok(self)
    }

    /// WRITE_DATA of `data` to memory with write confirm, engine ME
    /// (`gfx_v11_0_ring_test_ib`, `gfx_v11_0_ring_emit_fence_kiq`).
    pub fn write_mem(&mut self, addr: u64, data: &[u32]) -> Result<&mut Self, Error> {
        if addr % 4 != 0 || data.is_empty() || data.len() > 0x3ffc {
            return Err(Error::BadArgument);
        }
        self.push(&[
            header(op::WRITE_DATA, 2 + data.len() as u32),
            write_data::dst_sel(write_data::DST_MEM) | write_data::WR_CONFIRM,
            addr as u32,
            (addr >> 32) as u32,
        ])?;
        self.push(data)
    }

    /// WRITE_DATA of one register (`gfx_v11_0_ring_emit_wreg`): `ctrl` is
    /// engine/confirm bits for the ring type (GFX: ENGINE_SEL(1)|WR_CONFIRM,
    /// KIQ: 1 << 16 no-increment, compute: WR_CONFIRM). `reg` is the
    /// absolute dword offset.
    pub fn write_reg(&mut self, ctrl: u32, reg: u32, value: u32) -> Result<&mut Self, Error> {
        self.push(&[header(op::WRITE_DATA, 3), ctrl, reg, 0, value])
    }

    /// SET_UCONFIG_REG of consecutive registers from absolute dword `reg`
    /// (`gfx_v11_0_ring_test_ring`).
    pub fn set_uconfig(&mut self, reg: u32, values: &[u32]) -> Result<&mut Self, Error> {
        self.set_reg(op::SET_UCONFIG_REG, UCONFIG_REG_START, 0x400, reg, values)
    }
    /// SET_SH_REG (compute and shader registers).
    pub fn set_sh(&mut self, reg: u32, values: &[u32]) -> Result<&mut Self, Error> {
        self.set_reg(op::SET_SH_REG, SH_REG_START, 0x400, reg, values)
    }
    /// SET_CONTEXT_REG (graphics context registers).
    pub fn set_context(&mut self, reg: u32, values: &[u32]) -> Result<&mut Self, Error> {
        self.set_reg(op::SET_CONTEXT_REG, CONTEXT_REG_START, 0x400, reg, values)
    }
    fn set_reg(&mut self, opc: u32, start: u32, span: u32, reg: u32, values: &[u32]) -> Result<&mut Self, Error> {
        let n = values.len() as u32;
        if n == 0 || reg < start || reg - start + n > span {
            return Err(Error::BadArgument);
        }
        self.push(&[header(opc, n), reg - start])?;
        self.push(values)
    }

    /// The end-of-pipe fence (`gfx_v11_0_ring_emit_fence`): flush and
    /// invalidate caches, then write `seq` (32 or 64 bits) to `addr`, and
    /// raise the EOP interrupt if `interrupt`.
    pub fn fence(&mut self, addr: u64, seq: u64, wide: bool, interrupt: bool) -> Result<&mut Self, Error> {
        if addr % if wide { 8 } else { 4 } != 0 {
            return Err(Error::Align);
        }
        use release_mem::*;
        self.push(&[
            header(op::RELEASE_MEM, 6),
            GCR_SEQ | GCR_GL2_WB | GCR_GLM_INV | GCR_GLM_WB | cache_policy(3) | event_type(CACHE_FLUSH_AND_INV_TS_EVENT) | event_index(5),
            data_sel(if wide { 2 } else { 1 }) | int_sel(if interrupt { 2 } else { 0 }),
            addr as u32,
            (addr >> 32) as u32,
            seq as u32,
            (seq >> 32) as u32,
            0,
        ])
    }

    /// Run an indirect buffer. GFX rings (`gfx_v11_0_ring_emit_ib_gfx`) put
    /// only the length and VMID in the control word; compute rings
    /// (`gfx_v11_0_ring_emit_ib_compute`) also set INDIRECT_BUFFER_VALID.
    pub fn indirect_buffer(&mut self, addr: u64, dwords: u32, vmid: u32, compute: bool) -> Result<&mut Self, Error> {
        if addr % 4 != 0 || dwords == 0 || dwords >= 1 << 20 || vmid > 15 {
            return Err(Error::BadArgument);
        }
        let valid = if compute { INDIRECT_BUFFER_VALID } else { 0 };
        self.push(&[header(op::INDIRECT_BUFFER, 2), addr as u32, (addr >> 32) as u32, valid | dwords | vmid << 24])
    }

    /// Cache invalidate/write-back before work (`gfx_v11_0_emit_mem_sync`).
    pub fn mem_sync(&mut self) -> Result<&mut Self, Error> {
        // GCR_CNTL: GLI_INV(1) | GLM_WB | GLM_INV | GLK_INV | GLV_INV | GL1_INV
        // | GL2_WB | GL2_INV, bit positions from nvd.h.
        const GCR: u32 = 1 | 1 << 4 | 1 << 5 | 1 << 7 | 1 << 8 | 1 << 9 | 1 << 14 | 1 << 15;
        self.push(&[header(op::ACQUIRE_MEM, 6), 0, 0xffff_ffff, 0x00ff_ffff, 0, 0, 0x0a, GCR])
    }

    /// DISPATCH_DIRECT of a `x * y * z` grid of thread groups. Linux emits the
    /// same four dwords for its own shader runs (`gfx_v9_0_do_edc_gpr_workarounds`:
    /// x, y, z, COMPUTE_DISPATCH_INITIATOR with COMPUTE_SHADER_EN).
    pub fn dispatch_direct(&mut self, x: u32, y: u32, z: u32, initiator: u32) -> Result<&mut Self, Error> {
        if x == 0 || y == 0 || z == 0 {
            return Err(Error::BadArgument);
        }
        self.push(&[header(op::DISPATCH_DIRECT, 3), x, y, z, initiator | dispatch::COMPUTE_SHADER_EN])
    }

    /// EVENT_WRITE CS_PARTIAL_FLUSH (`EVENT_TYPE(7) | EVENT_INDEX(4)`, as
    /// after Linux's GPR-init dispatches): wait for earlier dispatches.
    pub fn cs_partial_flush(&mut self) -> Result<&mut Self, Error> {
        self.push(&[header(op::EVENT_WRITE, 0), 7 | 4 << 8])
    }
}
