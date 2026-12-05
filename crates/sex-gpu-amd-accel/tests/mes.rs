// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R5: MES (scheduler + KIQ pipes), MES-mapped kernel compute queues and
//! dispatches, against the simulated GC 11 command side.
mod gpu_sim;
use gpu_sim::*;
use sex_gpu_amd_accel::compute::{self, ComputeQueue, Dispatch};
use sex_gpu_amd_accel::gfx::{self, wait_fence};
use sex_gpu_amd_accel::mes::{self, api, field, mqd, Mes, MesMem, MesResources, QueueProps};
use sex_gpu_amd_accel::pm4::Pm4;
use sex_gpu_amd_accel::ring::RingMem;
use sex_gpu_amd_accel::{Error, GpuMem};

const fn ring(at: u64) -> RingMem { RingMem { base: at, bytes: 4096, rptr: at + 0x1000, wptr: at + 0x1008 } }
const MEM: MesMem = MesMem {
    sched_ring: ring(0xA010_0000),
    kiq_ring: ring(0xA020_0000),
    sched_mqd: 0xA030_0000,
    kiq_mqd: 0xA030_1000,
    sched_eop: 0xA031_0000,
    kiq_eop: 0xA032_0000,
    sched_fence: 0xA000_0000,
    api_status: 0xA000_0010,
    sch_ctx: 0xA000_0020,
    query_status_fence: 0xA000_0030,
    resource_1: 0xA000_0040,
};
const CQ_RING: RingMem = RingMem { base: 0xA040_0000, bytes: 8192, rptr: 0xA041_0000, wptr: 0xA041_0008 };
const CQ_MQD: u64 = 0xA042_0000;
const CQ_EOP: u64 = 0xA043_0000;
const FENCE: u64 = 0xA000_0100;

fn res() -> MesResources { MesResources::linux_gc11_5(GC, MMHUB, OSSSYS, 1) }
fn bring_up(gpu: &mut Gpu) -> Result<Mes, Error> {
    run(gpu, |bar, ram, bell| Mes::bring_up(bar, ram, bell, &mut NoDelay, GC, MES_START, MEM, &res()))
}
fn opcode(f: &[u32; 64]) -> u32 { f[0] >> 4 & 0xff }

#[test]
fn bring_up_maps_the_scheduler_and_sends_linux_hw_resources() {
    let mut gpu = Gpu::new();
    let m = bring_up(&mut gpu).unwrap();
    assert_eq!((m.sched_version, m.kiq_version), (0x80, 0x80));
    assert_eq!(mes::SCHED_DOORBELL, 0x16);
    assert_eq!(mes::KIQ_DOORBELL, 0x18);
    assert_eq!(gpu.kiq.unwrap().doorbell, mes::KIQ_DOORBELL);
    assert_eq!(gpu.sched.unwrap().doorbell, mes::SCHED_DOORBELL);
    assert_eq!(gpu.reg(gc(gfx::reg::SCRATCH_REG0)), 0xDEAD_BEEF, "KIQ ring test ran");
    // Each API call is followed by a QUERY_SCHEDULER_STATUS that moves the fence.
    let ops: Vec<u32> = gpu.mes_frames.iter().map(opcode).collect();
    let q = api::QUERY_SCHEDULER_STATUS;
    assert_eq!(ops, [api::SET_HW_RSRC, q, api::SET_HW_RSRC_1, q, q, q]);
    let f = gpu.mes_frames[0];
    use api::hw_rsrc::*;
    assert_eq!(f[0] >> 12 & 0xff, 64);
    assert_eq!((f[VMID_MASK_MMHUB], f[VMID_MASK_GFXHUB], f[GDS_SIZE], f[PAGING_VMID]), (0xff00, 0xff00, 0x1000, 0));
    assert_eq!(f[COMPUTE_HQD_MASK..COMPUTE_HQD_MASK + 8], [0xc, 0xc, 0xc, 0xc, 0, 0, 0, 0]);
    assert_eq!(f[GFX_HQD_MASK..GFX_HQD_MASK + 2], [2, 2]);
    assert_eq!(f[SDMA_HQD_MASK..SDMA_HQD_MASK + 2], [0xfc, 0]);
    assert_eq!(f[AGGREGATED_DOORBELLS..AGGREGATED_DOORBELLS + 5], [0x800, 0x802, 0x804, 0x806, 0x808]);
    assert_eq!(f[G_SCH_CTX_GPU_MC_PTR], MEM.sch_ctx as u32);
    assert_eq!(f[QUERY_STATUS_FENCE_GPU_MC_PTR], MEM.query_status_fence as u32);
    assert_eq!(f[GC_BASE..GC_BASE + 5], GC.0[..5]);
    assert_eq!(f[MMHUB_BASE..MMHUB_BASE + 5], MMHUB.0[..5]);
    assert_eq!(f[OSSSYS_BASE..OSSSYS_BASE + 5], OSSSYS.0[..5]);
    assert_eq!(f[FLAGS], 0x447);
    assert_eq!(f[API_STATUS], MEM.api_status as u32);
    let f1 = gpu.mes_frames[2];
    assert_eq!(f1[api::hw_rsrc_1::FLAGS], api::hw_rsrc_1::ENABLE_MES_INFO_CTX);
    assert_eq!(f1[api::hw_rsrc_1::CLEANER_SHADER_FENCE_MC_ADDR], MEM.resource_1 as u32);
    assert_eq!(gpu.q64(MEM.sched_fence), 3, "three API calls, three fences");
    assert!(gpu.unknown.is_empty(), "{:?}", gpu.unknown);
}

#[test]
fn mes_pipes_start_at_the_firmware_entry() {
    let mut gpu = Gpu::new();
    bring_up(&mut gpu).unwrap();
    for (pipe, start) in MES_START.iter().enumerate() {
        let lo = gpu.hqd_reg(3, pipe as u32, 0, mes::reg::CP_MES_PRGRM_CNTR_START) as u64;
        let hi = gpu.hqd_reg(3, pipe as u32, 0, mes::reg::CP_MES_PRGRM_CNTR_START_HI) as u64;
        assert_eq!((lo | hi << 32) << 2, *start);
    }
    let c = gpu.reg(gc(mes::reg::CP_MES_CNTL));
    assert_eq!(c, mes::reg::MES_PIPE0_ACTIVE | mes::reg::MES_PIPE1_ACTIVE);
    run(&mut gpu, |bar, _, _| Mes::disable(bar, GC));
    assert_ne!(gpu.reg(gc(mes::reg::CP_MES_CNTL)) & mes::reg::MES_HALT, 0);
}

#[test]
fn old_firmware_without_legacy_queue_map_is_refused() {
    let mut gpu = Gpu::new();
    gpu.mes_version = 0x46;
    assert_eq!(bring_up(&mut gpu).err(), Some(Error::BadFirmware));
    // Between 0x47 and 0x51 there is no SET_HW_RESOURCES_1.
    let mut gpu = Gpu::new();
    gpu.mes_version = 0x51;
    bring_up(&mut gpu).unwrap();
    assert!(gpu.mes_frames.iter().all(|f| opcode(f) != api::SET_HW_RSRC_1));
}

#[test]
fn silent_mes_status_is_an_error() {
    let mut gpu = Gpu::new();
    gpu.mes_silent = Some(api::SET_HW_RSRC);
    assert_eq!(bring_up(&mut gpu).err(), Some(Error::Mes { opcode: api::SET_HW_RSRC }));
}

#[test]
fn bad_layouts_are_refused() {
    let mut gpu = Gpu::new();
    let mut bad = MEM;
    bad.kiq_mqd += 0x40;
    assert_eq!(run(&mut gpu, |b, r, d| Mes::bring_up(b, r, d, &mut NoDelay, GC, MES_START, bad, &res()).err()), Some(Error::Align));
    let mut bad = MEM;
    bad.api_status += 4;
    assert_eq!(run(&mut gpu, |b, r, d| Mes::bring_up(b, r, d, &mut NoDelay, GC, MES_START, bad, &res()).err()), Some(Error::Align));
}

#[test]
fn mqds_match_linux() {
    let p = QueueProps { mqd: CQ_MQD, ring: CQ_RING, eop: CQ_EOP, doorbell: 6 };
    let m = mes::mes_mqd(&p);
    let c = mes::compute_mqd(&p);
    for q in [&m, &c] {
        assert_eq!(q[mqd::HEADER], mqd::MAGIC);
        assert_eq!(q[mqd::CP_MQD_BASE_ADDR_LO], CQ_MQD as u32);
        assert_eq!(q[mqd::CP_HQD_PQ_BASE_LO], (CQ_RING.base >> 8) as u32);
        assert_eq!(q[mqd::CP_HQD_EOP_BASE_ADDR_LO], (CQ_EOP >> 8) as u32);
        assert_eq!(q[mqd::CP_HQD_EOP_CONTROL] & 0x3f, 8, "log2(2048 / 4) - 1");
        assert_eq!(q[mqd::CP_HQD_PQ_CONTROL] & 0x3f, 10, "log2(8 KiB / 4) - 1");
        assert_eq!(q[mqd::CP_HQD_PQ_DOORBELL_CONTROL], 6 << 2 | 1 << 30);
        assert_eq!(q[mqd::CP_HQD_PERSISTENT_STATE] & field::PRELOAD_SIZE.1, 0x55 << 8);
    }
    // mes_v11_0_mqd_init shifts RPTR_BLOCK_SIZE twice, so it ends up 0;
    // the compute MQD has 9 (4 KiB blocks).
    assert_eq!(m[mqd::CP_HQD_PQ_CONTROL] & field::RPTR_BLOCK_SIZE.1, 0);
    assert_eq!(c[mqd::CP_HQD_PQ_CONTROL] & field::RPTR_BLOCK_SIZE.1, 9 << 8);
    assert_ne!(m[mqd::CP_HQD_PQ_CONTROL] & field::NO_UPDATE_RPTR.1, 0);
    assert_eq!(c[mqd::CP_HQD_PQ_CONTROL] & field::NO_UPDATE_RPTR.1, 0);
    assert_eq!((m[mqd::CP_HQD_ACTIVE], c[mqd::CP_HQD_ACTIVE]), (1, 0));
    assert_eq!(c[mqd::CP_HQD_QUANTUM], 1 | 1 << 4 | 1 << 8);
    assert_eq!(c[mqd::CP_HQD_IB_CONTROL] & field::MIN_IB_AVAIL_SIZE.1, 3 << 20);
}

#[test]
fn kernel_compute_slots_follow_linux() {
    let slots: Vec<(u32, u32)> = (0..compute::LINUX_KCQ).map(compute::linux_slot).collect();
    assert_eq!(slots, [(0, 0), (1, 0), (2, 0), (3, 0), (0, 1), (1, 1), (2, 1), (3, 1)]);
    assert_eq!(compute::linux_doorbell(0), 6);
    assert_eq!(compute::linux_doorbell(7), 20);
}

fn compute_up(gpu: &mut Gpu) -> (Mes, ComputeQueue) {
    let mut m = bring_up(gpu).unwrap();
    let q = run(gpu, |bar, ram, bell| compute::first_queue(&mut m, bar, ram, bell, &mut NoDelay, GC, CQ_RING, CQ_MQD, CQ_EOP).unwrap());
    (m, q)
}

#[test]
fn compute_queue_is_mapped_through_mes_and_passes_the_ring_test() {
    let mut gpu = Gpu::new();
    let (_m, q) = compute_up(&mut gpu);
    assert_eq!(gpu.kiq_resources, vec![[0xa << 16, !0, !0, 0, 0, 0, 0]]);
    let add = gpu.mes_frames.iter().find(|f| opcode(f) == api::ADD_QUEUE).unwrap();
    use api::add_queue::*;
    assert_eq!((add[PIPE_ID], add[QUEUE_ID], add[DOORBELL_OFFSET]), (0, 0, 6));
    assert_eq!(add[MQD_ADDR], CQ_MQD as u32);
    assert_eq!(add[WPTR_ADDR], CQ_RING.wptr as u32);
    assert_eq!(add[QUEUE_TYPE], api::QUEUE_TYPE_COMPUTE);
    assert_eq!(add[FLAGS], MAP_LEGACY_KQ);
    assert_eq!((q.pipe, q.queue, q.doorbell), (0, 0, 6));
    assert_eq!(gpu.compute.len(), 1);
    assert_eq!(gpu.reg(gc(gfx::reg::SCRATCH_REG0)), 0xDEAD_BEEF);
    assert!(gpu.unknown.is_empty(), "{:?}", gpu.unknown);
}

#[test]
fn add_one_dispatch_through_an_indirect_buffer() {
    let mut gpu = Gpu::new();
    let (_m, mut q) = compute_up(&mut gpu);
    const CODE: u64 = 0xA100_0000;
    const BUF: u64 = 0xA200_0000;
    const IB: u64 = 0xA300_0000;
    run(&mut gpu, |_, ram, bell| {
        ram.write_u32(CODE, ADD_ONE);
        for k in 0..256u64 { ram.write_u32(BUF + k * 4, k as u32 * 10); }
        let ud = [BUF as u32, (BUF >> 32) as u32];
        let mut ib = [0u32; 64];
        let n = {
            let mut p = Pm4::new(&mut ib);
            let k = Dispatch { code: CODE, rsrc: [0x60af_0000, 0x9c, 0], threads: [64, 1, 1], groups: [4, 1, 1], user_data: &ud, wave32: true };
            compute::emit_dispatch(&mut p, GC, &k).unwrap();
            p.len()
        };
        for (i, w) in ib[..n].iter().enumerate() { ram.write_u32(IB + i as u64 * 4, *w); }
        q.run_ib(ram, bell, IB, n as u32, FENCE, 42).unwrap();
        wait_fence(ram, &mut NoDelay, FENCE, 42, 10, 1).unwrap();
        for k in 0..256u64 { assert_eq!(ram.read_u32(BUF + k * 4), k as u32 * 10 + 1); }
        assert_eq!(ram.read_u32(BUF + 256 * 4), 0, "only 4 x 64 threads ran");
    });
    assert_eq!(gpu.dispatches, vec![(CODE, [4, 1, 1], [64, 1, 1], [BUF as u32, 0], true)]);
    assert_eq!(gpu.acquires, 1, "emit_mem_sync before the IB");
    let a = |r: (usize, u32)| GC.abs(r.0, r.1);
    assert_eq!(gpu.sh.get(&a(compute::reg::COMPUTE_PGM_RSRC1)), Some(&0x60af_0000));
    assert_eq!(gpu.sh.get(&a(compute::reg::COMPUTE_RESOURCE_LIMITS)), Some(&0));
}

#[test]
fn dispatch_arguments_are_checked() {
    let mut buf = [0u32; 64];
    let mut p = Pm4::new(&mut buf);
    let k = Dispatch { code: 0x100, rsrc: [0; 3], threads: [64, 1, 1], groups: [1, 1, 1], user_data: &[], wave32: false };
    assert_eq!(compute::emit_dispatch(&mut p, GC, &Dispatch { code: 0x180, ..k }), Err(Error::Align));
    assert_eq!(compute::emit_dispatch(&mut p, GC, &Dispatch { threads: [0, 1, 1], ..k }), Err(Error::BadArgument));
    assert_eq!(compute::emit_dispatch(&mut p, GC, &Dispatch { user_data: &[0; 17], ..k }), Err(Error::BadArgument));
}
