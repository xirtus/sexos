// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! MES 11 (Micro Engine Scheduler): the firmware scheduler every GC 11 part
//! runs. Linux turns it on for GC 11.5.1 (`amdgpu_discovery_set_mes_ip_blocks`:
//! `enable_mes`, `enable_mes_kiq`), and then kernel compute queues are not
//! programmed into HQD registers by the driver: MES maps them
//! (`map_legacy_kq`). MES runs on two pipes of ME 3: pipe 0 the scheduler,
//! pipe 1 the KIQ.
//!
//! Bring-up order is Linux `mes_v11_0_kiq_hw_init` then `mes_v11_0_hw_init`:
//! 1. [`Mes::enable`]: reset both pipes, point each at its firmware start
//!    address (from the MES firmware headers), unhalt.
//! 2. [`kiq_setting`]: tell the RLC which queue is the KIQ.
//! 3. KIQ queue: build its MQD and write it straight into the HQD registers
//!    ([`queue_init_register`]).
//! 4. Scheduler queue: build its MQD and have the KIQ map it (PM4
//!    MAP_QUEUES), proven by a KIQ ring test.
//! 5. API frames on the scheduler ring: SET_HW_RESOURCES, (SET_HW_RESOURCES_1
//!    when the firmware is new enough), QUERY_SCHEDULER_STATUS.
//!
//! Frame layouts: AMD's MIT `mes_v11_api_def.h` (`#pragma pack(4)`; dword
//! offsets below were computed from the header with a C compiler).
//! MQD layout: AMD's MIT `v11_structs.h` (`struct v11_compute_mqd`).

use crate::gfx::{self, grbm_select};
use crate::pm4::{self, map_queues as mq, Pm4};
use crate::psp::Delay;
use crate::ring::{Doorbells, Kind, Ring, RingMem};
use crate::{Error, GpuMem, Mmio, Segments};

pub mod reg {
    pub const CP_MES_CNTL: (usize, u32) = (1, 0x2807);
    pub const CP_MES_PRGRM_CNTR_START: (usize, u32) = (1, 0x2800);
    pub const CP_MES_PRGRM_CNTR_START_HI: (usize, u32) = (1, 0x289d);
    pub const CP_MES_GP3_LO: (usize, u32) = (1, 0x2849);
    pub const RLC_CP_SCHEDULERS: (usize, u32) = (1, 0x098a);
    pub const MES_PIPE0_RESET: u32 = 1 << 16;
    pub const MES_PIPE1_RESET: u32 = 1 << 17;
    pub const MES_PIPE0_ACTIVE: u32 = 1 << 26;
    pub const MES_PIPE1_ACTIVE: u32 = 1 << 27;
    pub const MES_INVALIDATE_ICACHE: u32 = 1 << 4;
    pub const MES_HALT: u32 = 1 << 30;

    // Per-queue (HQD/MQD) window, selected with GRBM_GFX_CNTL.
    pub const CP_MQD_BASE_ADDR: (usize, u32) = (0, 0x1fa9);
    pub const CP_MQD_BASE_ADDR_HI: (usize, u32) = (0, 0x1faa);
    pub const CP_HQD_ACTIVE: (usize, u32) = (0, 0x1fab);
    pub const CP_HQD_VMID: (usize, u32) = (0, 0x1fac);
    pub const CP_HQD_PERSISTENT_STATE: (usize, u32) = (0, 0x1fad);
    pub const CP_HQD_PQ_BASE: (usize, u32) = (0, 0x1fb1);
    pub const CP_HQD_PQ_BASE_HI: (usize, u32) = (0, 0x1fb2);
    pub const CP_HQD_PQ_RPTR_REPORT_ADDR: (usize, u32) = (0, 0x1fb4);
    pub const CP_HQD_PQ_RPTR_REPORT_ADDR_HI: (usize, u32) = (0, 0x1fb5);
    pub const CP_HQD_PQ_WPTR_POLL_ADDR: (usize, u32) = (0, 0x1fb6);
    pub const CP_HQD_PQ_WPTR_POLL_ADDR_HI: (usize, u32) = (0, 0x1fb7);
    pub const CP_HQD_PQ_DOORBELL_CONTROL: (usize, u32) = (0, 0x1fb8);
    pub const CP_HQD_PQ_CONTROL: (usize, u32) = (0, 0x1fba);
    pub const CP_MQD_CONTROL: (usize, u32) = (0, 0x1fcb);
}

/// Register reset values (`gc_11_0_0_default.h`) the MQDs start from.
pub mod default {
    pub const CP_HQD_EOP_CONTROL: u32 = 0x0000_0006;
    pub const CP_MQD_CONTROL: u32 = 0x0000_0100;
    pub const CP_HQD_PQ_CONTROL: u32 = 0x0030_8509;
    pub const CP_HQD_PERSISTENT_STATE: u32 = 0x0be0_5501;
    pub const CP_HQD_IB_CONTROL: u32 = 0x0030_0000;
    pub const CP_HQD_IQ_TIMER: u32 = 0;
    pub const CP_HQD_QUANTUM: u32 = 0;
}

/// `struct v11_compute_mqd` dword indices (512 dwords in all).
pub mod mqd {
    pub const DWORDS: usize = 512;
    pub const BYTES: u32 = 2048;
    pub const HEADER: usize = 0;
    pub const COMPUTE_PIPELINESTAT_ENABLE: usize = 11;
    pub const COMPUTE_STATIC_THREAD_MGMT_SE0: usize = 23;
    pub const COMPUTE_STATIC_THREAD_MGMT_SE1: usize = 24;
    pub const COMPUTE_STATIC_THREAD_MGMT_SE2: usize = 26;
    pub const COMPUTE_STATIC_THREAD_MGMT_SE3: usize = 27;
    pub const COMPUTE_MISC_RESERVED: usize = 32;
    pub const CP_MQD_BASE_ADDR_LO: usize = 128;
    pub const CP_MQD_BASE_ADDR_HI: usize = 129;
    pub const CP_HQD_ACTIVE: usize = 130;
    pub const CP_HQD_VMID: usize = 131;
    pub const CP_HQD_PERSISTENT_STATE: usize = 132;
    pub const CP_HQD_PIPE_PRIORITY: usize = 133;
    pub const CP_HQD_QUEUE_PRIORITY: usize = 134;
    pub const CP_HQD_QUANTUM: usize = 135;
    pub const CP_HQD_PQ_BASE_LO: usize = 136;
    pub const CP_HQD_PQ_BASE_HI: usize = 137;
    pub const CP_HQD_PQ_RPTR: usize = 138;
    pub const CP_HQD_PQ_RPTR_REPORT_ADDR_LO: usize = 139;
    pub const CP_HQD_PQ_RPTR_REPORT_ADDR_HI: usize = 140;
    pub const CP_HQD_PQ_WPTR_POLL_ADDR_LO: usize = 141;
    pub const CP_HQD_PQ_WPTR_POLL_ADDR_HI: usize = 142;
    pub const CP_HQD_PQ_DOORBELL_CONTROL: usize = 143;
    pub const CP_HQD_PQ_CONTROL: usize = 145;
    pub const CP_HQD_IB_CONTROL: usize = 149;
    pub const CP_HQD_IQ_TIMER: usize = 150;
    pub const CP_HQD_DEQUEUE_REQUEST: usize = 152;
    pub const CP_MQD_CONTROL: usize = 162;
    pub const CP_HQD_EOP_BASE_ADDR_LO: usize = 165;
    pub const CP_HQD_EOP_BASE_ADDR_HI: usize = 166;
    pub const CP_HQD_EOP_CONTROL: usize = 167;
    pub const CP_HQD_PQ_WPTR_LO: usize = 182;
    pub const CP_HQD_PQ_WPTR_HI: usize = 183;
    pub const FENCE_ADDRESS_LO: usize = 446;
    pub const FENCE_ADDRESS_HI: usize = 447;

    /// The MQD header every GC 11 queue carries.
    pub const MAGIC: u32 = 0xC031_0800;
}

/// CP_HQD_PQ_CONTROL / doorbell / quantum fields (`gc_11_5_0_sh_mask.h`).
pub mod field {
    pub const QUEUE_SIZE: (u32, u32) = (0, 0x3f);
    pub const RPTR_BLOCK_SIZE: (u32, u32) = (8, 0x3f00);
    pub const NO_UPDATE_RPTR: (u32, u32) = (27, 1 << 27);
    pub const UNORD_DISPATCH: (u32, u32) = (28, 1 << 28);
    pub const TUNNEL_DISPATCH: (u32, u32) = (29, 1 << 29);
    pub const PRIV_STATE: (u32, u32) = (30, 1 << 30);
    pub const KMD_QUEUE: (u32, u32) = (31, 1 << 31);
    pub const EOP_SIZE: (u32, u32) = (0, 0x3f);
    pub const MQD_VMID: (u32, u32) = (0, 0xf);
    pub const DOORBELL_OFFSET: (u32, u32) = (2, 0x0fff_fffc);
    pub const DOORBELL_SOURCE: (u32, u32) = (28, 1 << 28);
    pub const DOORBELL_EN: (u32, u32) = (30, 1 << 30);
    pub const DOORBELL_HIT: (u32, u32) = (31, 1 << 31);
    pub const PRELOAD_SIZE: (u32, u32) = (8, 0x3ff00);
    pub const MIN_IB_AVAIL_SIZE: (u32, u32) = (20, 0x30_0000);
    pub const QUANTUM_EN: (u32, u32) = (0, 1);
    pub const QUANTUM_SCALE: (u32, u32) = (4, 1 << 4);
    pub const QUANTUM_DURATION: (u32, u32) = (8, 0x3f00);
}

/// Linux `REG_SET_FIELD`: shift the value into the field, drop what does
/// not fit.
pub const fn set_field(reg: u32, f: (u32, u32), v: u32) -> u32 {
    (reg & !f.1) | (v.wrapping_shl(f.0) & f.1)
}

/// `order_base_2`, for sizes the callers already require to be powers of two.
const fn log2(x: u32) -> u32 {
    x.trailing_zeros()
}

/// MES end-of-pipe buffer per pipe (`MES_EOP_SIZE`) and the MEC's per queue
/// (`GFX11_MEC_HPD_SIZE`), both 2048 bytes.
pub const EOP_BYTES: u32 = 2048;

/// The inputs of an MQD (Linux `struct amdgpu_mqd_prop` for a kernel queue).
#[derive(Clone, Copy, Debug)]
pub struct QueueProps {
    pub mqd: u64,
    pub ring: RingMem,
    pub eop: u64,
    /// Doorbell index (dwords); kernel queues always use one.
    pub doorbell: u32,
}

/// `mes_v11_0_mqd_init`: the MQD of a MES pipe (scheduler or KIQ).
pub fn mes_mqd(p: &QueueProps) -> [u32; mqd::DWORDS] {
    use field::*;
    let mut q = [0u32; mqd::DWORDS];
    common_header(&mut q);
    let eop = p.eop >> 8;
    q[mqd::CP_HQD_EOP_BASE_ADDR_LO] = eop as u32;
    q[mqd::CP_HQD_EOP_BASE_ADDR_HI] = (eop >> 32) as u32;
    q[mqd::CP_HQD_EOP_CONTROL] = set_field(default::CP_HQD_EOP_CONTROL, EOP_SIZE, log2(EOP_BYTES / 4) - 1);
    q[mqd::CP_MQD_BASE_ADDR_LO] = p.mqd as u32 & 0xffff_fffc;
    q[mqd::CP_MQD_BASE_ADDR_HI] = (p.mqd >> 32) as u32;
    q[mqd::CP_MQD_CONTROL] = set_field(default::CP_MQD_CONTROL, MQD_VMID, 0);
    let base = p.ring.base >> 8;
    q[mqd::CP_HQD_PQ_BASE_LO] = base as u32;
    q[mqd::CP_HQD_PQ_BASE_HI] = (base >> 32) as u32;
    q[mqd::CP_HQD_PQ_RPTR_REPORT_ADDR_LO] = p.ring.rptr as u32 & 0xffff_fffc;
    q[mqd::CP_HQD_PQ_RPTR_REPORT_ADDR_HI] = (p.ring.rptr >> 32) as u32 & 0xffff;
    q[mqd::CP_HQD_PQ_WPTR_POLL_ADDR_LO] = p.ring.wptr as u32 & 0xffff_fff8;
    q[mqd::CP_HQD_PQ_WPTR_POLL_ADDR_HI] = (p.ring.wptr >> 32) as u32 & 0xffff;
    let mut c = set_field(default::CP_HQD_PQ_CONTROL, QUEUE_SIZE, log2(p.ring.bytes / 4) - 1);
    // Linux passes the block size already shifted by 8 here, so REG_SET_FIELD
    // shifts it out of the field and RPTR_BLOCK_SIZE ends up 0. Kept as is:
    // that is what every Linux system runs.
    c = set_field(c, RPTR_BLOCK_SIZE, (log2(4096 / 4) - 1) << 8);
    c = set_field(c, UNORD_DISPATCH, 1);
    c = set_field(c, TUNNEL_DISPATCH, 0);
    c = set_field(c, PRIV_STATE, 1);
    c = set_field(c, KMD_QUEUE, 1);
    c = set_field(c, NO_UPDATE_RPTR, 1);
    q[mqd::CP_HQD_PQ_CONTROL] = c;
    q[mqd::CP_HQD_PQ_DOORBELL_CONTROL] = doorbell_control(0, p.doorbell);
    q[mqd::CP_HQD_VMID] = 0;
    q[mqd::CP_HQD_ACTIVE] = 1;
    q[mqd::CP_HQD_PERSISTENT_STATE] = set_field(default::CP_HQD_PERSISTENT_STATE, PRELOAD_SIZE, 0x55);
    q[mqd::CP_HQD_IB_CONTROL] = default::CP_HQD_IB_CONTROL;
    q[mqd::CP_HQD_IQ_TIMER] = default::CP_HQD_IQ_TIMER;
    q[mqd::CP_HQD_QUANTUM] = default::CP_HQD_QUANTUM;
    q
}

/// `gfx_v11_0_compute_mqd_init` for a normal-priority kernel compute queue
/// (`amdgpu_ring_to_mqd_prop`: kernel_queue, not active, no tunnelling, no
/// CU mask, no fence address).
pub fn compute_mqd(p: &QueueProps) -> [u32; mqd::DWORDS] {
    use field::*;
    let mut q = [0u32; mqd::DWORDS];
    common_header(&mut q);
    let eop = p.eop >> 8;
    q[mqd::CP_HQD_EOP_BASE_ADDR_LO] = eop as u32;
    q[mqd::CP_HQD_EOP_BASE_ADDR_HI] = (eop >> 32) as u32;
    q[mqd::CP_HQD_EOP_CONTROL] = set_field(default::CP_HQD_EOP_CONTROL, EOP_SIZE, log2(EOP_BYTES / 4) - 1);
    q[mqd::CP_HQD_DEQUEUE_REQUEST] = 0;
    q[mqd::CP_MQD_BASE_ADDR_LO] = p.mqd as u32 & 0xffff_fffc;
    q[mqd::CP_MQD_BASE_ADDR_HI] = (p.mqd >> 32) as u32;
    q[mqd::CP_MQD_CONTROL] = set_field(default::CP_MQD_CONTROL, MQD_VMID, 0);
    let base = p.ring.base >> 8;
    q[mqd::CP_HQD_PQ_BASE_LO] = base as u32;
    q[mqd::CP_HQD_PQ_BASE_HI] = (base >> 32) as u32;
    let mut c = set_field(default::CP_HQD_PQ_CONTROL, QUEUE_SIZE, log2(p.ring.bytes / 4) - 1);
    c = set_field(c, RPTR_BLOCK_SIZE, log2(4096 / 4) - 1);
    c = set_field(c, UNORD_DISPATCH, 1);
    c = set_field(c, TUNNEL_DISPATCH, 0);
    c = set_field(c, PRIV_STATE, 1);
    c = set_field(c, KMD_QUEUE, 1);
    q[mqd::CP_HQD_PQ_CONTROL] = c;
    q[mqd::CP_HQD_PQ_RPTR_REPORT_ADDR_LO] = p.ring.rptr as u32 & 0xffff_fffc;
    q[mqd::CP_HQD_PQ_RPTR_REPORT_ADDR_HI] = (p.ring.rptr >> 32) as u32 & 0xffff;
    q[mqd::CP_HQD_PQ_WPTR_POLL_ADDR_LO] = p.ring.wptr as u32 & 0xffff_fffc;
    q[mqd::CP_HQD_PQ_WPTR_POLL_ADDR_HI] = (p.ring.wptr >> 32) as u32 & 0xffff;
    q[mqd::CP_HQD_PQ_DOORBELL_CONTROL] = doorbell_control(0, p.doorbell);
    q[mqd::CP_HQD_PQ_RPTR] = 0;
    q[mqd::CP_HQD_VMID] = 0;
    q[mqd::CP_HQD_PERSISTENT_STATE] = set_field(default::CP_HQD_PERSISTENT_STATE, PRELOAD_SIZE, 0x55);
    q[mqd::CP_HQD_IB_CONTROL] = set_field(default::CP_HQD_IB_CONTROL, MIN_IB_AVAIL_SIZE, 3);
    q[mqd::CP_HQD_PIPE_PRIORITY] = 0;
    q[mqd::CP_HQD_QUEUE_PRIORITY] = 0;
    let mut qu = set_field(0, QUANTUM_EN, 1);
    qu = set_field(qu, QUANTUM_SCALE, 1);
    qu = set_field(qu, QUANTUM_DURATION, 1);
    q[mqd::CP_HQD_QUANTUM] = qu;
    q[mqd::CP_HQD_ACTIVE] = 0;
    q
}

fn common_header(q: &mut [u32; mqd::DWORDS]) {
    q[mqd::HEADER] = mqd::MAGIC;
    q[mqd::COMPUTE_PIPELINESTAT_ENABLE] = 1;
    q[mqd::COMPUTE_STATIC_THREAD_MGMT_SE0] = 0xffff_ffff;
    q[mqd::COMPUTE_STATIC_THREAD_MGMT_SE1] = 0xffff_ffff;
    q[mqd::COMPUTE_STATIC_THREAD_MGMT_SE2] = 0xffff_ffff;
    q[mqd::COMPUTE_STATIC_THREAD_MGMT_SE3] = 0xffff_ffff;
    q[mqd::COMPUTE_MISC_RESERVED] = 7;
}

fn doorbell_control(reg: u32, index: u32) -> u32 {
    use field::*;
    let mut v = set_field(reg, DOORBELL_OFFSET, index);
    v = set_field(v, DOORBELL_EN, 1);
    v = set_field(v, DOORBELL_SOURCE, 0);
    set_field(v, DOORBELL_HIT, 0)
}

fn write_mqd(gpu: &mut impl GpuMem, at: u64, q: &[u32; mqd::DWORDS]) {
    for (i, w) in q.iter().enumerate() {
        gpu.write_u32(at + i as u64 * 4, *w);
    }
    gpu.flush();
}

/// `mes_v11_0_kiq_setting`: tell the RLC the KIQ is ME 3, pipe 1, queue 0.
pub fn kiq_setting(m: &mut impl Mmio, gc: Segments) {
    let at = gc.reg(reg::RLC_CP_SCHEDULERS.0, reg::RLC_CP_SCHEDULERS.1);
    let v = (m.read(at) & 0xffff_ff00) | (3 << 5) | (1 << 3);
    m.write(at, v | 0x80);
}

/// `mes_v11_0_queue_init_register`: write a MES pipe's MQD into its HQD
/// registers (used for the KIQ pipe, which nothing else can map).
pub fn queue_init_register(m: &mut impl Mmio, gc: Segments, pipe: u32, q: &[u32; mqd::DWORDS]) {
    let r = |x: (usize, u32)| gc.reg(x.0, x.1);
    grbm_select(m, gc, 3, pipe, 0, 0);
    let v = m.read(r(reg::CP_HQD_VMID));
    m.write(r(reg::CP_HQD_VMID), v & !0xf);
    let v = m.read(r(reg::CP_HQD_PQ_DOORBELL_CONTROL));
    m.write(r(reg::CP_HQD_PQ_DOORBELL_CONTROL), v & !field::DOORBELL_EN.1);
    m.write(r(reg::CP_MQD_BASE_ADDR), q[mqd::CP_MQD_BASE_ADDR_LO]);
    m.write(r(reg::CP_MQD_BASE_ADDR_HI), q[mqd::CP_MQD_BASE_ADDR_HI]);
    // Linux reads CP_MQD_CONTROL, computes VMID 0 and then writes 0.
    let _ = m.read(r(reg::CP_MQD_CONTROL));
    m.write(r(reg::CP_MQD_CONTROL), 0);
    m.write(r(reg::CP_HQD_PQ_BASE), q[mqd::CP_HQD_PQ_BASE_LO]);
    m.write(r(reg::CP_HQD_PQ_BASE_HI), q[mqd::CP_HQD_PQ_BASE_HI]);
    m.write(r(reg::CP_HQD_PQ_RPTR_REPORT_ADDR), q[mqd::CP_HQD_PQ_RPTR_REPORT_ADDR_LO]);
    m.write(r(reg::CP_HQD_PQ_RPTR_REPORT_ADDR_HI), q[mqd::CP_HQD_PQ_RPTR_REPORT_ADDR_HI]);
    m.write(r(reg::CP_HQD_PQ_CONTROL), q[mqd::CP_HQD_PQ_CONTROL]);
    m.write(r(reg::CP_HQD_PQ_WPTR_POLL_ADDR), q[mqd::CP_HQD_PQ_WPTR_POLL_ADDR_LO]);
    m.write(r(reg::CP_HQD_PQ_WPTR_POLL_ADDR_HI), q[mqd::CP_HQD_PQ_WPTR_POLL_ADDR_HI]);
    m.write(r(reg::CP_HQD_PQ_DOORBELL_CONTROL), q[mqd::CP_HQD_PQ_DOORBELL_CONTROL]);
    m.write(r(reg::CP_HQD_PERSISTENT_STATE), q[mqd::CP_HQD_PERSISTENT_STATE]);
    m.write(r(reg::CP_HQD_ACTIVE), q[mqd::CP_HQD_ACTIVE]);
    grbm_select(m, gc, 0, 0, 0, 0);
}

/// MES API frames (`mes_v11_api_def.h`): 64 dwords each.
pub mod api {
    pub const FRAME_DWORDS: usize = 64;
    pub const TYPE_SCHEDULER: u32 = 1;
    pub const SET_HW_RSRC: u32 = 0;
    pub const ADD_QUEUE: u32 = 2;
    pub const QUERY_SCHEDULER_STATUS: u32 = 11;
    pub const SET_HW_RSRC_1: u32 = 19;
    /// MES_QUEUE_TYPE
    pub const QUEUE_TYPE_GFX: u32 = 0;
    pub const QUEUE_TYPE_COMPUTE: u32 = 1;
    pub const QUEUE_TYPE_SDMA: u32 = 2;

    /// `union MES_API_HEADER`: type [3:0], opcode [11:4], dwsize [19:12].
    pub const fn header(opcode: u32) -> u32 {
        TYPE_SCHEDULER | (opcode & 0xff) << 4 | (FRAME_DWORDS as u32) << 12
    }

    /// Dword offsets inside the frames.
    pub mod hw_rsrc {
        pub const VMID_MASK_MMHUB: usize = 1;
        pub const VMID_MASK_GFXHUB: usize = 2;
        pub const GDS_SIZE: usize = 3;
        pub const PAGING_VMID: usize = 4;
        pub const COMPUTE_HQD_MASK: usize = 5;
        pub const GFX_HQD_MASK: usize = 13;
        pub const SDMA_HQD_MASK: usize = 15;
        pub const AGGREGATED_DOORBELLS: usize = 17;
        pub const G_SCH_CTX_GPU_MC_PTR: usize = 22;
        pub const QUERY_STATUS_FENCE_GPU_MC_PTR: usize = 24;
        pub const GC_BASE: usize = 26;
        pub const MMHUB_BASE: usize = 34;
        pub const OSSSYS_BASE: usize = 42;
        pub const API_STATUS: usize = 50;
        pub const FLAGS: usize = 54;
        /// disable_reset (bit 0) | use_different_vmid_compute (1) |
        /// disable_mes_log (2) | enable_level_process_quantum_check (6) |
        /// enable_reg_active_poll (10), as `mes_v11_0_set_hw_resources` sets.
        pub const LINUX_FLAGS: u32 = 0x447;
    }
    pub mod hw_rsrc_1 {
        pub const API_STATUS: usize = 1;
        pub const FLAGS: usize = 7;
        /// enable_mes_info_ctx
        pub const ENABLE_MES_INFO_CTX: u32 = 1;
        pub const CLEANER_SHADER_FENCE_MC_ADDR: usize = 13;
    }
    pub mod add_queue {
        pub const DOORBELL_OFFSET: usize = 18;
        pub const MQD_ADDR: usize = 19;
        pub const WPTR_ADDR: usize = 21;
        pub const QUEUE_TYPE: usize = 27;
        pub const FLAGS: usize = 36;
        /// map_legacy_kq (bit 13 of the flag word).
        pub const MAP_LEGACY_KQ: u32 = 1 << 13;
        pub const API_STATUS: usize = 37;
        pub const PIPE_ID: usize = 48;
        pub const QUEUE_ID: usize = 49;
    }
    pub mod query_status {
        pub const API_STATUS: usize = 2;
    }
}

/// Values `mes_v11_0_set_hw_resources` sends. [`MesResources::linux_gc11_5`]
/// fills them the way Linux computes them for GC 11.5.x.
#[derive(Clone, Copy, Debug)]
pub struct MesResources {
    pub vmid_mask_mmhub: u32,
    pub vmid_mask_gfxhub: u32,
    pub gds_size: u32,
    pub compute_hqd_mask: [u32; 8],
    pub gfx_hqd_mask: [u32; 2],
    pub sdma_hqd_mask: [u32; 2],
    pub aggregated_doorbells: [u32; 5],
    /// Register segment bases of GC, MMHUB and OSSSYS (first 5 used).
    pub gc_base: [u32; 5],
    pub mmhub_base: [u32; 5],
    pub osssys_base: [u32; 5],
}

impl MesResources {
    /// Linux's numbers for GC 11.5.x with F32 command processors, TMZ off
    /// (the default; `amdgpu_gmc_tmz_set`) and the default 8 kernel compute
    /// queues and 2 graphics queues:
    /// - `gfx_v11_0_sw_init`: ME has 2 pipes x 2 queues, MEC 1 x 4 pipes x 4
    ///   queues;
    /// - `amdgpu_mes_get_hqd_mask`: gfx = 0b11 & !0b1 = 0x2, compute = 0xf &
    ///   !0b11 = 0xc (the low queues stay with the kernel), SDMA 0xfc;
    /// - `amdgpu_vmid_uq_mask_init`: VMIDs 8..15 for both hubs (0xff00);
    /// - `gfx_v11_0_set_gds_init`: GDS 0x1000;
    /// - aggregated doorbells: `db_start_dw_offset + i * 2`, where Linux puts
    ///   MES doorbells after the page-aligned kernel doorbells
    ///   (`(0x190 << 1) + 1 + 0x400` dwords -> 0x800).
    pub fn linux_gc11_5(gc: Segments, mmhub: Segments, osssys: Segments, sdma_instances: u32) -> MesResources {
        let mut sdma = [0u32; 2];
        for (i, s) in sdma.iter_mut().enumerate() {
            if (i as u32) < sdma_instances {
                *s = 0xfc;
            }
        }
        let five = |s: Segments| [s.0[0], s.0[1], s.0[2], s.0[3], s.0[4]];
        let db0 = 0x800;
        MesResources {
            vmid_mask_mmhub: 0xff00,
            vmid_mask_gfxhub: 0xff00,
            gds_size: 0x1000,
            compute_hqd_mask: [0xc, 0xc, 0xc, 0xc, 0, 0, 0, 0],
            gfx_hqd_mask: [0x2, 0x2],
            sdma_hqd_mask: sdma,
            aggregated_doorbells: [db0, db0 + 2, db0 + 4, db0 + 6, db0 + 8],
            gc_base: five(gc),
            mmhub_base: five(mmhub),
            osssys_base: five(osssys),
        }
    }
}

/// GPU memory MES bring-up needs (all GPU addresses).
#[derive(Clone, Copy, Debug)]
pub struct MesMem {
    /// Scheduler pipe ring (`mes_v11_0_ring_init`, 1024 dwords requested).
    pub sched_ring: RingMem,
    /// KIQ pipe ring.
    pub kiq_ring: RingMem,
    /// One MQD each, 256-byte aligned, [`mqd::BYTES`] long.
    pub sched_mqd: u64,
    pub kiq_mqd: u64,
    /// One EOP buffer each, page aligned, [`EOP_BYTES`] long.
    pub sched_eop: u64,
    pub kiq_eop: u64,
    /// 8-byte slots: the scheduler ring's fence, the per-call API status,
    /// the scheduler context and the query-status fence MES keeps.
    pub sched_fence: u64,
    pub api_status: u64,
    pub sch_ctx: u64,
    pub query_status_fence: u64,
    /// SET_HW_RESOURCES_1's cleaner-shader fence (`resource_1_gpu_addr`).
    pub resource_1: u64,
}

/// Linux `mes_v11_0_ring_init` / `mes_v11_0_kiq_ring_init` doorbells.
pub const SCHED_DOORBELL: u32 = gfx::doorbell::MES_RING0 << 1;
pub const KIQ_DOORBELL: u32 = gfx::doorbell::MES_RING1 << 1;

/// The running MES: its two rings and what the firmware said about itself.
pub struct Mes {
    pub sched: Ring,
    pub kiq: Ring,
    pub mem: MesMem,
    /// `CP_MES_GP3_LO` of each pipe (low 12 bits = firmware version).
    pub sched_version: u32,
    pub kiq_version: u32,
    seq: u64,
    gc: Segments,
}

/// Linux's MES API timeout (`mes_v11_0_submit_pkt_and_poll_completion`:
/// 2 100 000 us), as polls of 1 us.
pub const API_TIMEOUT_US: u32 = 2_100_000;

impl Mes {
    /// `mes_v11_0_enable(adev, true)` with the KIQ pipe in use. `start` is
    /// each pipe's code start address from its firmware header
    /// (`mes_uc_start_addr`), pipe 0 = scheduler, pipe 1 = KIQ.
    pub fn enable(m: &mut impl Mmio, gc: Segments, d: &mut impl Delay, start: [u64; 2]) {
        let cntl = gc.reg(reg::CP_MES_CNTL.0, reg::CP_MES_CNTL.1);
        let v = m.read(cntl) | reg::MES_PIPE0_RESET | reg::MES_PIPE1_RESET;
        m.write(cntl, v);
        for (pipe, s) in start.iter().enumerate() {
            grbm_select(m, gc, 3, pipe as u32, 0, 0);
            let pc = s >> 2;
            m.write(gc.reg(reg::CP_MES_PRGRM_CNTR_START.0, reg::CP_MES_PRGRM_CNTR_START.1), pc as u32);
            m.write(gc.reg(reg::CP_MES_PRGRM_CNTR_START_HI.0, reg::CP_MES_PRGRM_CNTR_START_HI.1), (pc >> 32) as u32);
        }
        grbm_select(m, gc, 0, 0, 0, 0);
        m.write(cntl, reg::MES_PIPE0_ACTIVE | reg::MES_PIPE1_ACTIVE);
        d.delay_us(500);
    }

    /// `mes_v11_0_enable(adev, false)`: stop both pipes.
    pub fn disable(m: &mut impl Mmio, gc: Segments) {
        let cntl = gc.reg(reg::CP_MES_CNTL.0, reg::CP_MES_CNTL.1);
        let mut v = m.read(cntl) & !(reg::MES_PIPE0_ACTIVE | reg::MES_PIPE1_ACTIVE);
        v |= reg::MES_INVALIDATE_ICACHE | reg::MES_PIPE0_RESET | reg::MES_PIPE1_RESET | reg::MES_HALT;
        m.write(cntl, v);
    }

    /// The whole of `mes_v11_0_kiq_hw_init` + `mes_v11_0_hw_init` on a
    /// PSP-loaded APU. Returns the running scheduler. Firmware older than
    /// API 0x47 cannot map kernel queues (Linux then leaves
    /// `enable_legacy_queue_map` off and uses the KIQ); that path is not
    /// implemented, so it is refused.
    pub fn bring_up(m: &mut impl Mmio, gpu: &mut impl GpuMem, db: &mut impl Doorbells, d: &mut impl Delay, gc: Segments, start: [u64; 2], mem: MesMem, res: &MesResources) -> Result<Mes, Error> {
        if mem.sched_mqd % 256 != 0 || mem.kiq_mqd % 256 != 0 || mem.sched_eop % 4096 != 0 || mem.kiq_eop % 4096 != 0 {
            return Err(Error::Align);
        }
        for a in [mem.sched_fence, mem.api_status, mem.sch_ctx, mem.query_status_fence] {
            if a % 8 != 0 {
                return Err(Error::Align);
            }
        }
        Mes::enable(m, gc, d, start);
        // mes_v11_0_get_fw_version
        let gp3 = gc.reg(reg::CP_MES_GP3_LO.0, reg::CP_MES_GP3_LO.1);
        grbm_select(m, gc, 3, 0, 0, 0);
        let sched_version = m.read(gp3);
        grbm_select(m, gc, 3, 1, 0, 0);
        let kiq_version = m.read(gp3);
        grbm_select(m, gc, 0, 0, 0, 0);
        kiq_setting(m, gc);

        let mut kiq = Ring::new(mem.kiq_ring, Kind::Pm4)?;
        kiq.reset(gpu);
        for i in 0..EOP_BYTES as u64 / 4 {
            gpu.write_u32(mem.kiq_eop + i * 4, 0);
            gpu.write_u32(mem.sched_eop + i * 4, 0);
        }
        let kq = mes_mqd(&QueueProps { mqd: mem.kiq_mqd, ring: mem.kiq_ring, eop: mem.kiq_eop, doorbell: KIQ_DOORBELL });
        write_mqd(gpu, mem.kiq_mqd, &kq);
        queue_init_register(m, gc, 1, &kq);

        if sched_version & 0xfff < 0x47 {
            return Err(Error::BadFirmware);
        }

        // mes_v11_0_queue_init(SCHED) -> mes_v11_0_kiq_enable_queue
        let mut sched = Ring::new(mem.sched_ring, Kind::Mes)?;
        sched.reset(gpu);
        gpu.write(mem.sched_fence, &[0u8; 8]);
        let sq = mes_mqd(&QueueProps { mqd: mem.sched_mqd, ring: mem.sched_ring, eop: mem.sched_eop, doorbell: SCHED_DOORBELL });
        write_mqd(gpu, mem.sched_mqd, &sq);
        let mut mes = Mes { sched, kiq, mem, sched_version, kiq_version, seq: 0, gc };
        let mut tmp = [0u32; 7];
        let mut p = Pm4::new(&mut tmp);
        // gfx11_kiq_map_queues for a MES ring: ME 2, engine 5, pipe 0, queue 0.
        map_queues(&mut p, 2, 0, 0, 5, SCHED_DOORBELL, mem.sched_mqd, mem.sched_ring.wptr)?;
        let words = tmp;
        mes.kiq_submit_and_test(m, gpu, db, d, &words)?;

        // Scheduler is up: hardware resources, then make sure it answers.
        let mut f = [0u32; api::FRAME_DWORDS];
        mes.fill_hw_resources(&mut f, res);
        mes.submit_api(gpu, db, d, &mut f, api::hw_rsrc::API_STATUS)?;
        if mes.sched_version & 0xfff >= 0x52 {
            let mut f = [0u32; api::FRAME_DWORDS];
            f[0] = api::header(api::SET_HW_RSRC_1);
            f[api::hw_rsrc_1::FLAGS] = api::hw_rsrc_1::ENABLE_MES_INFO_CTX;
            put64(&mut f, api::hw_rsrc_1::CLEANER_SHADER_FENCE_MC_ADDR, mem.resource_1);
            mes.submit_api(gpu, db, d, &mut f, api::hw_rsrc_1::API_STATUS)?;
        }
        mes.query_status(gpu, db, d)?;
        Ok(mes)
    }

    fn fill_hw_resources(&self, f: &mut [u32; api::FRAME_DWORDS], r: &MesResources) {
        use api::hw_rsrc::*;
        f[0] = api::header(api::SET_HW_RSRC);
        f[VMID_MASK_MMHUB] = r.vmid_mask_mmhub;
        f[VMID_MASK_GFXHUB] = r.vmid_mask_gfxhub;
        f[GDS_SIZE] = r.gds_size;
        f[PAGING_VMID] = 0;
        put64(f, G_SCH_CTX_GPU_MC_PTR, self.mem.sch_ctx);
        put64(f, QUERY_STATUS_FENCE_GPU_MC_PTR, self.mem.query_status_fence);
        f[COMPUTE_HQD_MASK..COMPUTE_HQD_MASK + 8].copy_from_slice(&r.compute_hqd_mask);
        f[GFX_HQD_MASK..GFX_HQD_MASK + 2].copy_from_slice(&r.gfx_hqd_mask);
        f[SDMA_HQD_MASK..SDMA_HQD_MASK + 2].copy_from_slice(&r.sdma_hqd_mask);
        f[AGGREGATED_DOORBELLS..AGGREGATED_DOORBELLS + 5].copy_from_slice(&r.aggregated_doorbells);
        f[GC_BASE..GC_BASE + 5].copy_from_slice(&r.gc_base);
        f[MMHUB_BASE..MMHUB_BASE + 5].copy_from_slice(&r.mmhub_base);
        f[OSSSYS_BASE..OSSSYS_BASE + 5].copy_from_slice(&r.osssys_base);
        f[FLAGS] = LINUX_FLAGS;
    }

    /// Write PM4 to the KIQ ring followed by the KIQ ring test (a register
    /// write of SCRATCH_REG0 with `WRITE_DATA`, `1 << 16` = no address
    /// increment, `gfx_v11_0_ring_emit_wreg` for KIQ), commit once and wait
    /// for the scratch value (`amdgpu_ring_test_helper`).
    pub fn kiq_submit_and_test(&mut self, m: &mut impl Mmio, gpu: &mut impl GpuMem, db: &mut impl Doorbells, d: &mut impl Delay, words: &[u32]) -> Result<(), Error> {
        let scratch = self.gc.reg(gfx::reg::SCRATCH_REG0.0, gfx::reg::SCRATCH_REG0.1);
        m.write(scratch, 0xCAFE_DEAD);
        self.kiq.begin(gpu, words.len() as u32 + 5)?;
        self.kiq.write(gpu, words)?;
        let mut t = [0u32; 5];
        Pm4::new(&mut t).write_reg(1 << 16, self.gc.abs(gfx::reg::SCRATCH_REG0.0, gfx::reg::SCRATCH_REG0.1), 0xDEAD_BEEF)?;
        self.kiq.write(gpu, &t)?;
        self.kiq.finish(gpu)?;
        self.kiq.ring_doorbell(gpu, db, KIQ_DOORBELL, 0);
        for _ in 0..crate::USEC_TIMEOUT {
            if m.read(scratch) == 0xDEAD_BEEF {
                return Ok(());
            }
            d.delay_us(1);
        }
        Err(Error::Timeout(scratch))
    }

    /// `gfx11_kiq_set_resources` through the KIQ, as
    /// `amdgpu_gfx_mes_enable_kcq` does before mapping kernel compute queues
    /// (queue mask all ones; `cleaner_shader` = 0 when there is none).
    pub fn kiq_set_resources(&mut self, m: &mut impl Mmio, gpu: &mut impl GpuMem, db: &mut impl Doorbells, d: &mut impl Delay, cleaner_shader: u64) -> Result<(), Error> {
        let mask = u64::MAX;
        let sh = cleaner_shader >> 8;
        let w = [
            pm4::header(pm4::op::SET_RESOURCES, 6),
            (0xa << 16), // VMID_MASK(0) | UNMAP_LATENTY(0xa) | QUEUE_TYPE(0)
            mask as u32,
            (mask >> 32) as u32,
            sh as u32,
            (sh >> 32) as u32,
            0,
            0,
        ];
        self.kiq_submit_and_test(m, gpu, db, d, &w)
    }

    /// `mes_v11_0_submit_pkt_and_poll_completion`: clear the status slot,
    /// point the frame's API status at it, follow the frame with a
    /// QUERY_SCHEDULER_STATUS that writes the ring fence, ring the doorbell,
    /// and wait for the fence and a non-zero status.
    pub fn submit_api(&mut self, gpu: &mut impl GpuMem, db: &mut impl Doorbells, d: &mut impl Delay, frame: &mut [u32; api::FRAME_DWORDS], status_at: usize) -> Result<(), Error> {
        let opcode = frame[0] >> 4 & 0xff;
        gpu.write(self.mem.api_status, &[0u8; 8]);
        put64(frame, status_at, self.mem.api_status);
        put64(frame, status_at + 2, 1);
        self.seq += 1;
        let seq = self.seq;
        let mut q = [0u32; api::FRAME_DWORDS];
        q[0] = api::header(api::QUERY_SCHEDULER_STATUS);
        put64(&mut q, api::query_status::API_STATUS, self.mem.sched_fence);
        put64(&mut q, api::query_status::API_STATUS + 2, seq);
        self.sched.begin(gpu, 2 * api::FRAME_DWORDS as u32)?;
        self.sched.write(gpu, frame)?;
        self.sched.write(gpu, &q)?;
        self.sched.finish(gpu)?;
        self.sched.ring_doorbell(gpu, db, SCHED_DOORBELL, 0);
        gfx::wait_fence(gpu, d, self.mem.sched_fence, seq, API_TIMEOUT_US, 1)?;
        gpu.invalidate();
        let lo = gpu.read_u32(self.mem.api_status);
        let hi = gpu.read_u32(self.mem.api_status + 4);
        if lo | hi == 0 {
            return Err(Error::Mes { opcode });
        }
        Ok(())
    }

    /// `mes_v11_0_query_sched_status`.
    pub fn query_status(&mut self, gpu: &mut impl GpuMem, db: &mut impl Doorbells, d: &mut impl Delay) -> Result<(), Error> {
        let mut f = [0u32; api::FRAME_DWORDS];
        f[0] = api::header(api::QUERY_SCHEDULER_STATUS);
        self.submit_api(gpu, db, d, &mut f, api::query_status::API_STATUS)
    }

    /// `mes_v11_0_map_legacy_queue`: have MES map a kernel queue whose MQD is
    /// already in memory.
    pub fn map_legacy_queue(&mut self, gpu: &mut impl GpuMem, db: &mut impl Doorbells, d: &mut impl Delay, queue_type: u32, pipe: u32, queue: u32, doorbell: u32, mqd: u64, wptr: u64) -> Result<(), Error> {
        use api::add_queue::*;
        let mut f = [0u32; api::FRAME_DWORDS];
        f[0] = api::header(api::ADD_QUEUE);
        f[PIPE_ID] = pipe;
        f[QUEUE_ID] = queue;
        f[DOORBELL_OFFSET] = doorbell;
        put64(&mut f, MQD_ADDR, mqd);
        put64(&mut f, WPTR_ADDR, wptr);
        f[QUEUE_TYPE] = queue_type;
        f[FLAGS] = MAP_LEGACY_KQ;
        self.submit_api(gpu, db, d, &mut f, API_STATUS)
    }
}

/// `gfx11_kiq_map_queues` (7 dwords).
pub fn map_queues(p: &mut Pm4, me: u32, pipe: u32, queue: u32, engine_sel: u32, doorbell: u32, mqd: u64, wptr: u64) -> Result<(), Error> {
    p.push(&[
        pm4::header(pm4::op::MAP_QUEUES, 5),
        mq::queue_sel(0) | mq::vmid(0) | mq::queue(queue) | mq::pipe(pipe) | mq::me(me) | mq::queue_type(0) | mq::alloc_format(0) | mq::engine_sel(engine_sel) | mq::num_queues(1),
        mq::doorbell_offset(doorbell),
        mqd as u32,
        (mqd >> 32) as u32,
        wptr as u32,
        (wptr >> 32) as u32,
    ])?;
    Ok(())
}

fn put64(f: &mut [u32], at: usize, v: u64) {
    f[at] = v as u32;
    f[at + 1] = (v >> 32) as u32;
}
