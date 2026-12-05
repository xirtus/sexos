// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The GFX 11 graphics block (GC): bring-up after PSP has the firmware.
//!
//! Register offsets are dwords from AMD's MIT-licensed GC 11 headers
//! (`gc_11_5_0_offset.h`, and the GC 11.0.1-family RLC bootload status the
//! APUs use), each with the GC segment it sits in.

use crate::firmware::LoadList;
use crate::pm4::{self, Pm4};
use crate::psp::{Delay, Psp};
use crate::ring::{Doorbells, Kind, Ring, RingMem};
use crate::smu::Smu;
use crate::{Error, GpuMem, Mmio, Segments};

/// GC registers as (segment, dword offset) from `gc_11_5_0_offset.h`. Every
/// one used here has the same value in `gc_11_0_0_offset.h`, the header the
/// Linux gfx_v11_0 / sdma_v6_0 / mes_v11_0 drivers are built with.
pub mod reg {
    /// CP_STAT: 0 once every command-processor block is idle (segment 0).
    pub const CP_STAT: (usize, u32) = (0, 0x0f40);
    pub const CP_ME_CNTL: (usize, u32) = (1, 0x0803);
    pub const ME_HALT: u32 = 1 << 28;
    pub const PFP_HALT: u32 = 1 << 26;
    pub const GRBM_GFX_CNTL: (usize, u32) = (1, 0x0900);
    pub const SCRATCH_REG0: (usize, u32) = (1, 0x2040);
    pub const CP_MAX_CONTEXT: (usize, u32) = (0, 0x1e4e);
    pub const CP_DEVICE_ID: (usize, u32) = (0, 0x1deb);
    pub const CP_RB_WPTR_DELAY: (usize, u32) = (0, 0x0f61);
    pub const CP_RB_VMID: (usize, u32) = (0, 0x1df1);
    pub const CP_RB0_BASE: (usize, u32) = (0, 0x1de0);
    pub const CP_RB0_CNTL: (usize, u32) = (0, 0x1de1);
    pub const CP_RB0_RPTR_ADDR: (usize, u32) = (0, 0x1de3);
    pub const CP_RB0_RPTR_ADDR_HI: (usize, u32) = (0, 0x1de4);
    pub const CP_RB0_WPTR: (usize, u32) = (0, 0x1df4);
    pub const CP_RB0_WPTR_HI: (usize, u32) = (0, 0x1df5);
    pub const CP_RB0_BASE_HI: (usize, u32) = (0, 0x1e51);
    pub const CP_RB_WPTR_POLL_ADDR_LO: (usize, u32) = (0, 0x1e8b);
    pub const CP_RB_WPTR_POLL_ADDR_HI: (usize, u32) = (0, 0x1e8c);
    pub const CP_RB_DOORBELL_CONTROL: (usize, u32) = (0, 0x1e8d);
    pub const CP_RB_DOORBELL_RANGE_LOWER: (usize, u32) = (0, 0x1dfa);
    pub const CP_RB_DOORBELL_RANGE_UPPER: (usize, u32) = (0, 0x1dfb);
    pub const CP_MEC_DOORBELL_RANGE_LOWER: (usize, u32) = (0, 0x1dfc);
    pub const CP_MEC_DOORBELL_RANGE_UPPER: (usize, u32) = (0, 0x1dfd);
    pub const CP_RB_ACTIVE: (usize, u32) = (0, 0x1f40);
    /// PA_SC_TILE_STEERING_OVERRIDE, a context register (absolute 0xa0d7 on
    /// GC 11 where segment 1 starts at 0xa000).
    pub const PA_SC_TILE_STEERING_OVERRIDE: (usize, u32) = (1, 0x00d7);
    /// CP_RB0_CNTL fields: RB_BUFSZ [5:0], RB_BLKSZ [13:8], KMD_QUEUE bit 29.
    pub const RB_KMD_QUEUE: u32 = 1 << 29;
    /// CP_RB_DOORBELL_CONTROL: DOORBELL_OFFSET [27:2], DOORBELL_EN bit 30.
    pub const DOORBELL_EN: u32 = 1 << 30;
    pub const DOORBELL_OFFSET_MASK: u32 = 0x0fff_fffc;
    /// CP_RB_DOORBELL_RANGE_* fields [11:2].
    pub const DOORBELL_RANGE_MASK: u32 = 0x0000_0ffc;
    /// RLC_RLCS_BOOTLOAD_STATUS on GC 11.0.1/11.0.4/11.5.x/11.7.x APUs
    /// (segment 1).
    pub const RLC_BOOTLOAD_STATUS: (usize, u32) = (1, 0x4e7e);
    pub const BOOTLOAD_COMPLETE: u32 = 1 << 31;
    pub const GFX_INIT_DONE: u32 = 1 << 0;
}

/// Wait until the RLC says every graphics firmware is booted and the CP is
/// idle. `budget` polls, `poll_us` apart.
pub fn wait_autoload(m: &mut impl Mmio, gc: Segments, d: &mut impl Delay, budget: u32, poll_us: u32) -> Result<(), Error> {
    let cp = gc.reg(reg::CP_STAT.0, reg::CP_STAT.1);
    let boot = gc.reg(reg::RLC_BOOTLOAD_STATUS.0, reg::RLC_BOOTLOAD_STATUS.1);
    for _ in 0..budget.max(1) {
        if m.read(cp) == 0 && m.read(boot) & reg::BOOTLOAD_COMPLETE != 0 {
            return Ok(());
        }
        d.delay_us(poll_us);
    }
    Err(Error::Timeout(boot))
}

/// Where each image of a [`LoadList`] landed in the TMR, in list order.
pub type Placed = [u64; crate::firmware::MAX_PARTS];

/// Load every image through PSP. Each is copied into `staging` (page aligned,
/// at least [`LoadList::largest`] bytes) first; PSP copies it into the TMR
/// before it answers, so one staging buffer serves them all. Images the
/// platform firmware holds (IFWI) go with address 0.
pub fn load_firmware(psp: &mut Psp, m: &mut impl Mmio, mem: &mut impl GpuMem, d: &mut impl Delay, staging: u64, staging_len: u32, list: &LoadList) -> Result<Placed, Error> {
    if staging % crate::psp::PAGE != 0 {
        return Err(Error::Align);
    }
    if list.largest() > staging_len {
        return Err(Error::BadArgument);
    }
    let mut placed = [0u64; crate::firmware::MAX_PARTS];
    for (i, part) in list.iter().enumerate() {
        let addr = match part.bytes {
            Some(b) => {
                mem.write(staging, b);
                staging
            }
            None => 0,
        };
        placed[i] = psp.load_ip_fw_any(m, mem, d, addr, part.size(), part.fw_type)?;
    }
    Ok(placed)
}

/// The whole GFX power-up on a PSP-loading APU, in the order the hardware
/// wants: firmware through PSP, then PMFW lets the IMU power GFX up, then the
/// RLC boots the command processors.
pub fn power_up(psp: &mut Psp, smu: &mut Smu, m: &mut impl Mmio, mem: &mut impl GpuMem, d: &mut impl Delay, gc: Segments, staging: u64, staging_len: u32, list: &LoadList) -> Result<Placed, Error> {
    let placed = load_firmware(psp, m, mem, d, staging, staging_len, list)?;
    smu.power_up_gfx_by_imu(m, d)?;
    // Linux: usec_timeout (100 ms) polls, 1 us apart.
    wait_autoload(m, gc, d, 100_000, 1)?;
    Ok(placed)
}

/// `soc21_grbm_select`: point the per-queue (HQD/MQD) register window at one
/// ME/pipe/queue/VMID. PIPEID [1:0], MEID [3:2], VMID [7:4], QUEUEID [10:8].
pub fn grbm_select(m: &mut impl Mmio, gc: Segments, me: u32, pipe: u32, queue: u32, vmid: u32) {
    let v = (pipe & 3) | (me & 3) << 2 | (vmid & 0xf) << 4 | (queue & 7) << 8;
    m.write(gc.reg(reg::GRBM_GFX_CNTL.0, reg::GRBM_GFX_CNTL.1), v);
}

/// Halt or run the graphics ME and PFP, then wait for the CP to go idle
/// (`gfx_v11_0_cp_gfx_enable`; Linux only logs the timeout, we return it).
pub fn cp_gfx_enable(m: &mut impl Mmio, gc: Segments, d: &mut impl Delay, enable: bool) -> Result<(), Error> {
    let at = gc.reg(reg::CP_ME_CNTL.0, reg::CP_ME_CNTL.1);
    let mut v = m.read(at) & !(reg::ME_HALT | reg::PFP_HALT);
    if !enable {
        v |= reg::ME_HALT | reg::PFP_HALT;
    }
    m.write(at, v);
    let stat = gc.reg(reg::CP_STAT.0, reg::CP_STAT.1);
    for _ in 0..crate::USEC_TIMEOUT {
        if m.read(stat) == 0 {
            return Ok(());
        }
        d.delay_us(1);
    }
    Err(Error::Timeout(stat))
}

/// Linux's doorbell layout for SOC21 (`soc21_init_doorbell_index`,
/// `AMDGPU_NAVI10_DOORBELL_*`), in 64-bit doorbell units; rings use these
/// shifted left by one (`doorbell_index << 1`).
pub mod doorbell {
    pub const KIQ: u32 = 0x000;
    pub const MEC_RING0: u32 = 0x003;
    pub const MES_RING0: u32 = 0x00b;
    pub const MES_RING1: u32 = 0x00c;
    pub const USERQUEUE_END: u32 = 0x08a;
    pub const GFX_RING0: u32 = 0x08b;
    pub const GFX_USERQUEUE_END: u32 = 0x0ff;
    pub const SDMA_ENGINE0: u32 = 0x100;
    /// `doorbell_index.sdma_doorbell_range`.
    pub const SDMA_RANGE: u32 = 20;
}

/// Tell the CP which doorbells belong to the graphics and the compute engines
/// (`gfx_v11_0_cp_set_doorbell_range`).
pub fn set_doorbell_range(m: &mut impl Mmio, gc: Segments) {
    let w = |m: &mut _, r: (usize, u32), v| Mmio::write(m, gc.reg(r.0, r.1), v);
    w(m, reg::CP_RB_DOORBELL_RANGE_LOWER, (doorbell::GFX_RING0 * 2) << 2);
    w(m, reg::CP_RB_DOORBELL_RANGE_UPPER, (doorbell::GFX_USERQUEUE_END * 2) << 2);
    w(m, reg::CP_MEC_DOORBELL_RANGE_LOWER, (doorbell::KIQ * 2) << 2);
    w(m, reg::CP_MEC_DOORBELL_RANGE_UPPER, (doorbell::USERQUEUE_END * 2) << 2);
}

/// GFX 11 settings the graphics ring start needs (`gfx_v11_0_gpu_early_init`,
/// `gfx_v11_0_constants_init`).
#[derive(Clone, Copy, Debug)]
pub struct GfxConfig {
    /// `max_hw_contexts`: 8 on every GC 11.
    pub max_hw_contexts: u32,
    /// `pa_sc_tile_steering_override`: 0 on GC 11.
    pub tile_steering_override: u32,
}

impl Default for GfxConfig {
    fn default() -> GfxConfig {
        GfxConfig { max_hw_contexts: 8, tile_steering_override: 0 }
    }
}

/// The kernel graphics ring: GFX pipe 0, queue 0, programmed straight into
/// the CP_RB0 registers. This is Linux's `amdgpu_async_gfx_ring=0` path
/// (`gfx_v11_0_cp_gfx_resume` + `gfx_v11_0_cp_gfx_start`); the default async
/// path maps the same ring through MES instead (see [`crate::mes`]).
pub struct GfxRing {
    pub ring: Ring,
    /// Doorbell index (`gfx_ring0 << 1`), or None to publish the write
    /// pointer through CP_RB0_WPTR.
    pub doorbell: Option<u32>,
    gc: Segments,
}

impl GfxRing {
    /// Program CP_RB0 for `mem` (`gfx_v11_0_cp_gfx_resume`, pipe 0). The CP
    /// must have finished its RLC bootload ([`wait_autoload`]).
    pub fn resume(m: &mut impl Mmio, gpu: &mut impl GpuMem, gc: Segments, d: &mut impl Delay, mem: RingMem, doorbell: Option<u32>) -> Result<GfxRing, Error> {
        let mut ring = Ring::new(mem, Kind::Pm4)?;
        ring.reset(gpu);
        let r = |x: (usize, u32)| gc.reg(x.0, x.1);
        m.write(r(reg::CP_RB_WPTR_DELAY), 0);
        m.write(r(reg::CP_RB_VMID), 0);
        grbm_select_pipe(m, gc, 0);
        // RB_BUFSZ = order_base_2(ring_size / 8), RB_BLKSZ = RB_BUFSZ - 2.
        let bufsz = (mem.bytes / 8).trailing_zeros();
        let cntl = bufsz | (bufsz - 2) << 8 | reg::RB_KMD_QUEUE;
        m.write(r(reg::CP_RB0_CNTL), cntl);
        m.write(r(reg::CP_RB0_WPTR), 0);
        m.write(r(reg::CP_RB0_WPTR_HI), 0);
        m.write(r(reg::CP_RB0_RPTR_ADDR), mem.rptr as u32);
        m.write(r(reg::CP_RB0_RPTR_ADDR_HI), (mem.rptr >> 32) as u32 & 0xffff);
        m.write(r(reg::CP_RB_WPTR_POLL_ADDR_LO), mem.wptr as u32);
        m.write(r(reg::CP_RB_WPTR_POLL_ADDR_HI), (mem.wptr >> 32) as u32);
        d.delay_us(1000);
        m.write(r(reg::CP_RB0_CNTL), cntl);
        let base = mem.base >> 8;
        m.write(r(reg::CP_RB0_BASE), base as u32);
        m.write(r(reg::CP_RB0_BASE_HI), (base >> 32) as u32);
        m.write(r(reg::CP_RB_ACTIVE), 1);
        // gfx_v11_0_cp_gfx_set_doorbell
        let db = r(reg::CP_RB_DOORBELL_CONTROL);
        let mut v = m.read(db);
        match doorbell {
            Some(i) => {
                v = (v & !reg::DOORBELL_OFFSET_MASK) | (i << 2 & reg::DOORBELL_OFFSET_MASK) | reg::DOORBELL_EN;
                m.write(db, v);
                m.write(r(reg::CP_RB_DOORBELL_RANGE_LOWER), i << 2 & reg::DOORBELL_RANGE_MASK);
            }
            None => {
                m.write(db, v & !reg::DOORBELL_EN);
                m.write(r(reg::CP_RB_DOORBELL_RANGE_LOWER), 0);
            }
        }
        m.write(r(reg::CP_RB_DOORBELL_RANGE_UPPER), reg::DOORBELL_RANGE_MASK);
        grbm_select_pipe(m, gc, 0);
        Ok(GfxRing { ring, doorbell, gc })
    }

    /// `gfx_v11_0_cp_gfx_start`: set the context count, run the ME/PFP, and
    /// load the clear state (the GFX 11 context-register defaults).
    pub fn start(&mut self, m: &mut impl Mmio, gpu: &mut impl GpuMem, db: &mut impl Doorbells, d: &mut impl Delay, cfg: &GfxConfig) -> Result<(), Error> {
        let gc = self.gc;
        m.write(gc.reg(reg::CP_MAX_CONTEXT.0, reg::CP_MAX_CONTEXT.1), cfg.max_hw_contexts - 1);
        m.write(gc.reg(reg::CP_DEVICE_ID.0, reg::CP_DEVICE_ID.1), 1);
        cp_gfx_enable(m, gc, d, true)?;
        self.ring.begin(gpu, clear_state_dwords())?;
        let mut tmp = [0u32; 8];
        let mut p = Pm4::new(&mut tmp);
        p.push(&[pm4::header(pm4::op::PREAMBLE_CNTL, 0), pm4::PREAMBLE_BEGIN_CLEAR_STATE])?;
        p.push(&[pm4::header(pm4::op::CONTEXT_CONTROL, 1), 0x8000_0000, 0x8000_0000])?;
        self.ring.write(gpu, p.words())?;
        for e in crate::clear_state::CONTEXT {
            let n = e.values.len() as u32;
            self.ring.write(gpu, &[pm4::header(pm4::op::SET_CONTEXT_REG, n), e.reg_index - pm4::CONTEXT_REG_START])?;
            self.ring.write(gpu, e.values)?;
        }
        let steer = gc.abs(reg::PA_SC_TILE_STEERING_OVERRIDE.0, reg::PA_SC_TILE_STEERING_OVERRIDE.1);
        self.ring.write(gpu, &[pm4::header(pm4::op::SET_CONTEXT_REG, 1), steer - pm4::CONTEXT_REG_START, cfg.tile_steering_override])?;
        self.ring.write(gpu, &[pm4::header(pm4::op::PREAMBLE_CNTL, 0), pm4::PREAMBLE_END_CLEAR_STATE])?;
        self.ring.write(gpu, &[pm4::header(pm4::op::CLEAR_STATE, 0), 0])?;
        self.commit(m, gpu, db)
    }

    /// Pad and publish (`amdgpu_ring_commit` + `gfx_v11_0_ring_set_wptr_gfx`).
    pub fn commit(&mut self, m: &mut impl Mmio, gpu: &mut impl GpuMem, db: &mut impl Doorbells) -> Result<(), Error> {
        self.ring.finish(gpu)?;
        match self.doorbell {
            Some(i) => self.ring.ring_doorbell(gpu, db, i, 0),
            None => {
                let w = self.ring.wptr();
                m.write(self.gc.reg(reg::CP_RB0_WPTR.0, reg::CP_RB0_WPTR.1), w as u32);
                m.write(self.gc.reg(reg::CP_RB0_WPTR_HI.0, reg::CP_RB0_WPTR_HI.1), (w >> 32) as u32);
            }
        }
        Ok(())
    }

    /// Submit a PM4 stream already built in `words` and commit it.
    pub fn submit(&mut self, m: &mut impl Mmio, gpu: &mut impl GpuMem, db: &mut impl Doorbells, words: &[u32]) -> Result<(), Error> {
        self.ring.begin(gpu, words.len() as u32)?;
        self.ring.write(gpu, words)?;
        self.commit(m, gpu, db)
    }

    /// `gfx_v11_0_ring_test_ring`: SCRATCH_REG0 = 0xCAFEDEAD, then the ring
    /// writes 0xDEADBEEF there with SET_UCONFIG_REG; poll it for
    /// `usec_timeout` (100 ms) at 1 us.
    pub fn test(&mut self, m: &mut impl Mmio, gpu: &mut impl GpuMem, db: &mut impl Doorbells, d: &mut impl Delay) -> Result<(), Error> {
        let scratch = self.gc.reg(reg::SCRATCH_REG0.0, reg::SCRATCH_REG0.1);
        m.write(scratch, 0xCAFE_DEAD);
        let mut tmp = [0u32; 3];
        let mut p = Pm4::new(&mut tmp);
        p.set_uconfig(self.gc.abs(reg::SCRATCH_REG0.0, reg::SCRATCH_REG0.1), &[0xDEAD_BEEF])?;
        let w: [u32; 3] = tmp;
        self.submit(m, gpu, db, &w)?;
        for _ in 0..crate::USEC_TIMEOUT {
            if m.read(scratch) == 0xDEAD_BEEF {
                return Ok(());
            }
            d.delay_us(1);
        }
        Err(Error::Timeout(scratch))
    }

    /// Run an indirect buffer and fence it: INDIRECT_BUFFER, then the
    /// end-of-pipe fence writing `seq` to `fence` (Linux job order:
    /// `emit_ib`, `emit_fence`).
    pub fn run_ib(&mut self, m: &mut impl Mmio, gpu: &mut impl GpuMem, db: &mut impl Doorbells, ib: u64, ib_dwords: u32, fence: u64, seq: u64) -> Result<(), Error> {
        let mut tmp = [0u32; 12];
        let mut p = Pm4::new(&mut tmp);
        p.indirect_buffer(ib, ib_dwords, 0, false)?.fence(fence, seq, true, false)?;
        let n = p.len();
        self.submit(m, gpu, db, &tmp[..n])
    }
}

fn grbm_select_pipe(m: &mut impl Mmio, gc: Segments, pipe: u32) {
    // gfx_v11_0_cp_gfx_switch_pipe changes only PIPEID.
    let at = gc.reg(reg::GRBM_GFX_CNTL.0, reg::GRBM_GFX_CNTL.1);
    let v = m.read(at);
    m.write(at, (v & !3) | (pipe & 3));
}

/// Dwords `start` writes (Linux `gfx_v11_0_get_csb_size` + preamble).
fn clear_state_dwords() -> u32 {
    let ctx: usize = crate::clear_state::CONTEXT.iter().map(|e| 2 + e.values.len()).sum();
    (2 + 3 + ctx + 3 + 2 + 2) as u32
}

/// Wait until a fence slot holds at least `seq` (Linux
/// `amdgpu_fence_wait_polling`): `budget` polls `poll_us` apart.
pub fn wait_fence(gpu: &mut impl GpuMem, d: &mut impl Delay, addr: u64, seq: u64, budget: u32, poll_us: u32) -> Result<(), Error> {
    for _ in 0..budget.max(1) {
        gpu.invalidate();
        let lo = gpu.read_u32(addr) as u64;
        let hi = gpu.read_u32(addr + 4) as u64;
        // 32-bit wrapping compare like Linux's (seq - last) checks.
        if ((lo | hi << 32).wrapping_sub(seq) as i64) >= 0 {
            return Ok(());
        }
        d.delay_us(poll_us);
    }
    Err(Error::Timeout(addr as u32))
}
