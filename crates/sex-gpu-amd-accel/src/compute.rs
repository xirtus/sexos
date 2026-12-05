// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Kernel compute queues on MEC 1, mapped by MES, and the dispatch packets
//! that run a compute shader on them.
//!
//! Queue setup follows Linux `gfx_v11_0_compute_ring_init`,
//! `gfx_v11_0_kcq_init_queue` and `amdgpu_gfx_mes_enable_kcq` (MES firmware
//! with legacy queue mapping). Dispatch follows the packet sequence Linux
//! itself uses to run a shader (`gfx_v9_0_do_edc_gpr_workarounds`:
//! SET_SH_REG of the COMPUTE_* registers, COMPUTE_PGM_LO/HI = address >> 8,
//! DISPATCH_DIRECT, EVENT_WRITE CS_PARTIAL_FLUSH), with GC 11 register
//! offsets from `gc_11_5_0_offset.h`. What goes into COMPUTE_PGM_RSRC1/2/3
//! comes from the shader's compiler (Bobbin / LLVM `--mcpu=gfx1151`), R6.

use crate::mes::{self, api, Mes, QueueProps};
use crate::pm4::{self, Pm4};
use crate::psp::Delay;
use crate::ring::{Doorbells, Kind, Ring, RingMem};
use crate::{Error, GpuMem, Mmio, Segments};

pub mod reg {
    pub const COMPUTE_DISPATCH_INITIATOR: (usize, u32) = (0, 0x1ba0);
    pub const COMPUTE_START_X: (usize, u32) = (0, 0x1ba4);
    pub const COMPUTE_NUM_THREAD_X: (usize, u32) = (0, 0x1ba7);
    pub const COMPUTE_PGM_LO: (usize, u32) = (0, 0x1bac);
    pub const COMPUTE_PGM_RSRC1: (usize, u32) = (0, 0x1bb2);
    pub const COMPUTE_RESOURCE_LIMITS: (usize, u32) = (0, 0x1bb5);
    pub const COMPUTE_TMPRING_SIZE: (usize, u32) = (0, 0x1bb8);
    pub const COMPUTE_PGM_RSRC3: (usize, u32) = (0, 0x1bc8);
    pub const COMPUTE_USER_DATA_0: (usize, u32) = (0, 0x1be0);
}

/// Linux's default for the number of kernel compute queues
/// (`amdgpu_gfx_get_num_kcq`).
pub const LINUX_KCQ: u32 = 8;

/// Where Linux puts kernel compute ring `ring_id` on MEC 1: spread across
/// the 4 pipes first (`amdgpu_gfx_compute_queue_acquire`, multipipe policy,
/// and the ring loop in `gfx_v11_0_sw_init`).
pub const fn linux_slot(ring_id: u32) -> (u32, u32) {
    (ring_id % 4, ring_id / 4)
}

/// Doorbell of kernel compute ring `ring_id` (`(mec_ring0 + ring_id) << 1`).
pub const fn linux_doorbell(ring_id: u32) -> u32 {
    (crate::gfx::doorbell::MEC_RING0 + ring_id) << 1
}

/// A kernel compute queue: MEC 1 (`me` 1), one pipe/queue slot.
pub struct ComputeQueue {
    pub ring: Ring,
    pub pipe: u32,
    pub queue: u32,
    pub doorbell: u32,
    pub mqd: u64,
}

impl ComputeQueue {
    /// Build the queue's MQD in `mqd` (256-byte aligned, 2 KiB), with its
    /// end-of-pipe buffer at `eop` (page aligned, 2 KiB), and ask MES to map
    /// it. Linux first sends KIQ SET_RESOURCES once for all queues
    /// ([`Mes::kiq_set_resources`]).
    pub fn map(mes: &mut Mes, gpu: &mut impl GpuMem, db: &mut impl Doorbells, d: &mut impl Delay, ring_id: u32, ring: RingMem, mqd: u64, eop: u64) -> Result<ComputeQueue, Error> {
        if mqd % 256 != 0 || eop % 4096 != 0 {
            return Err(Error::Align);
        }
        let (pipe, queue) = linux_slot(ring_id);
        let doorbell = linux_doorbell(ring_id);
        let mut r = Ring::new(ring, Kind::Pm4)?;
        r.reset(gpu);
        for i in 0..mes::EOP_BYTES as u64 / 4 {
            gpu.write_u32(eop + i * 4, 0);
        }
        let q = mes::compute_mqd(&QueueProps { mqd, ring, eop, doorbell });
        for (i, w) in q.iter().enumerate() {
            gpu.write_u32(mqd + i as u64 * 4, *w);
        }
        gpu.flush();
        mes.map_legacy_queue(gpu, db, d, api::QUEUE_TYPE_COMPUTE, pipe, queue, doorbell, mqd, ring.wptr)?;
        Ok(ComputeQueue { ring: r, pipe, queue, doorbell, mqd })
    }

    /// Pad and ring the doorbell (`gfx_v11_0_ring_set_wptr_compute`).
    pub fn submit(&mut self, gpu: &mut impl GpuMem, db: &mut impl Doorbells, words: &[u32]) -> Result<(), Error> {
        self.ring.begin(gpu, words.len() as u32)?;
        self.ring.write(gpu, words)?;
        self.ring.finish(gpu)?;
        self.ring.ring_doorbell(gpu, db, self.doorbell, 0);
        Ok(())
    }

    /// The compute ring test (`gfx_v11_0_ring_test_ring`, non-KIQ path).
    pub fn test(&mut self, m: &mut impl Mmio, gpu: &mut impl GpuMem, db: &mut impl Doorbells, d: &mut impl Delay, gc: Segments) -> Result<(), Error> {
        let (i, o) = crate::gfx::reg::SCRATCH_REG0;
        let scratch = gc.reg(i, o);
        m.write(scratch, 0xCAFE_DEAD);
        let mut t = [0u32; 3];
        Pm4::new(&mut t).set_uconfig(gc.abs(i, o), &[0xDEAD_BEEF])?;
        self.submit(gpu, db, &t)?;
        for _ in 0..crate::USEC_TIMEOUT {
            if m.read(scratch) == 0xDEAD_BEEF {
                return Ok(());
            }
            d.delay_us(1);
        }
        Err(Error::Timeout(scratch))
    }

    /// Run an indirect buffer and fence it (`emit_mem_sync`,
    /// `gfx_v11_0_ring_emit_ib_compute`, `gfx_v11_0_ring_emit_fence`).
    pub fn run_ib(&mut self, gpu: &mut impl GpuMem, db: &mut impl Doorbells, ib: u64, ib_dwords: u32, fence: u64, seq: u64) -> Result<(), Error> {
        let mut t = [0u32; 20];
        let mut p = Pm4::new(&mut t);
        p.mem_sync()?.indirect_buffer(ib, ib_dwords, 0, true)?.fence(fence, seq, true, false)?;
        let n = p.len();
        self.submit(gpu, db, &t[..n])
    }
}

/// One compute dispatch.
#[derive(Clone, Copy, Debug)]
pub struct Dispatch<'a> {
    /// Shader code address (256-byte aligned: COMPUTE_PGM_LO takes `>> 8`).
    pub code: u64,
    /// COMPUTE_PGM_RSRC1, RSRC2 and RSRC3 from the shader's compiler.
    pub rsrc: [u32; 3],
    /// Threads per group in x, y, z (COMPUTE_NUM_THREAD_X/Y/Z).
    pub threads: [u32; 3],
    /// Thread groups in x, y, z.
    pub groups: [u32; 3],
    /// COMPUTE_USER_DATA_0.. (up to 16 SGPRs the shader reads at start).
    pub user_data: &'a [u32],
    /// Wave32 (CS_W32_EN) rather than wave64.
    pub wave32: bool,
}

/// Write the dispatch into a PM4 stream (an IB for [`ComputeQueue::run_ib`]
/// or the ring itself).
pub fn emit_dispatch(p: &mut Pm4, gc: Segments, k: &Dispatch) -> Result<(), Error> {
    if k.code % 256 != 0 {
        return Err(Error::Align);
    }
    if k.user_data.len() > 16 || k.threads.iter().any(|&t| t == 0 || t > 1024) {
        return Err(Error::BadArgument);
    }
    let a = |r: (usize, u32)| gc.abs(r.0, r.1);
    p.set_sh(a(reg::COMPUTE_START_X), &[0, 0, 0])?;
    p.set_sh(a(reg::COMPUTE_NUM_THREAD_X), &k.threads)?;
    let pc = k.code >> 8;
    p.set_sh(a(reg::COMPUTE_PGM_LO), &[pc as u32, (pc >> 32) as u32])?;
    p.set_sh(a(reg::COMPUTE_PGM_RSRC1), &k.rsrc[..2])?;
    p.set_sh(a(reg::COMPUTE_PGM_RSRC3), &k.rsrc[2..])?;
    p.set_sh(a(reg::COMPUTE_RESOURCE_LIMITS), &[0])?;
    p.set_sh(a(reg::COMPUTE_TMPRING_SIZE), &[0])?;
    if !k.user_data.is_empty() {
        p.set_sh(a(reg::COMPUTE_USER_DATA_0), k.user_data)?;
    }
    let init = if k.wave32 { pm4::dispatch::CS_W32_EN } else { 0 };
    p.dispatch_direct(k.groups[0], k.groups[1], k.groups[2], init)?;
    p.cs_partial_flush()?;
    Ok(())
}

/// The R5 path in one call, after [`Mes::bring_up`]: KIQ SET_RESOURCES,
/// then map kernel compute ring 0 and prove it with the ring test.
#[allow(clippy::too_many_arguments)]
pub fn first_queue(mes: &mut Mes, m: &mut impl Mmio, gpu: &mut impl GpuMem, db: &mut impl Doorbells, d: &mut impl Delay, gc: Segments, ring: RingMem, mqd: u64, eop: u64) -> Result<ComputeQueue, Error> {
    mes.kiq_set_resources(m, gpu, db, d, 0)?;
    let mut q = ComputeQueue::map(mes, gpu, db, d, 0, ring, mqd, eop)?;
    q.test(m, gpu, db, d, gc)?;
    Ok(q)
}
