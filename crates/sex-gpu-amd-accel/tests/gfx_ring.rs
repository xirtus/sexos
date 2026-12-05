// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R3: the graphics ring (CP_RB0) against the simulated CP.
mod gpu_sim;
use gpu_sim::*;
use sex_gpu_amd_accel::gfx::{self, reg, GfxConfig, GfxRing};
use sex_gpu_amd_accel::pm4::{self, Pm4};
use sex_gpu_amd_accel::ring::RingMem;
use sex_gpu_amd_accel::{clear_state, Error, GpuMem};

const BIG: RingMem = RingMem { base: 0x8010_0000, bytes: 64 * 1024, rptr: 0x8000_0000, wptr: 0x8000_0008 };
const SMALL: RingMem = RingMem { base: 0x8010_0000, bytes: 4096, rptr: 0x8000_0000, wptr: 0x8000_0008 };
const FENCE: u64 = 0x8000_0100;

fn up(gpu: &mut Gpu, mem: RingMem, db: Option<u32>) -> GfxRing {
    run(gpu, |bar, ram, bell| {
        let mut r = GfxRing::resume(bar, ram, GC, &mut NoDelay, mem, db).unwrap();
        r.start(bar, ram, bell, &mut NoDelay, &GfxConfig::default()).unwrap();
        r
    })
}

#[test]
fn resume_programs_cp_rb0_like_linux() {
    let mut gpu = Gpu::new();
    let _r = up(&mut gpu, BIG, None);
    assert_eq!(gpu.reg(gc(reg::CP_RB0_BASE)), (BIG.base >> 8) as u32);
    // RB_BUFSZ = log2(64 KiB / 8) = 13, RB_BLKSZ = 11, KMD queue.
    assert_eq!(gpu.reg(gc(reg::CP_RB0_CNTL)), 13 | 11 << 8 | reg::RB_KMD_QUEUE);
    assert_eq!(gpu.reg(gc(reg::CP_RB0_RPTR_ADDR)), BIG.rptr as u32);
    assert_eq!(gpu.reg(gc(reg::CP_RB_ACTIVE)), 1);
    assert_eq!(gpu.reg(gc(reg::CP_RB_DOORBELL_CONTROL)) & reg::DOORBELL_EN, 0);
    assert_eq!(gpu.reg(gc(reg::CP_ME_CNTL)) & (reg::ME_HALT | reg::PFP_HALT), 0, "start runs ME and PFP");
    assert_eq!(gpu.reg(gc(reg::CP_MAX_CONTEXT)), 7);
}

#[test]
fn start_loads_the_gfx11_clear_state() {
    let mut gpu = Gpu::new();
    let _r = up(&mut gpu, BIG, None);
    assert_eq!(clear_state::VALUES, 934);
    for e in clear_state::CONTEXT {
        for (k, v) in e.values.iter().enumerate() {
            assert_eq!(gpu.ctx.get(&(e.reg_index + k as u32)), Some(v), "context reg {:#x}", e.reg_index + k as u32);
        }
    }
    let steer = GC.abs(reg::PA_SC_TILE_STEERING_OVERRIDE.0, reg::PA_SC_TILE_STEERING_OVERRIDE.1);
    assert_eq!(gpu.ctx.get(&steer), Some(&0));
    assert_eq!(gpu.preamble, vec![pm4::PREAMBLE_BEGIN_CLEAR_STATE, pm4::PREAMBLE_END_CLEAR_STATE]);
    assert_eq!(gpu.clear_state, 1);
    assert!(gpu.unknown.is_empty(), "{:?}", gpu.unknown);
    // The CP consumed everything; the write pointer sits on a 256-dword fetch.
    assert_eq!(gpu.gfx_rptr % 256, 0);
    assert_eq!(gpu.word(BIG.rptr) as u64, gpu.gfx_rptr % (BIG.bytes as u64 / 4));
}

#[test]
fn ring_test_and_ib_with_fence_through_registers() {
    let mut gpu = Gpu::new();
    let mut r = up(&mut gpu, BIG, None);
    run(&mut gpu, |bar, ram, bell| {
        r.test(bar, ram, bell, &mut NoDelay).unwrap();
        // An IB that writes two dwords to memory.
        let mut ib = [0u32; 16];
        let n = { let mut p = Pm4::new(&mut ib); p.write_mem(0x8020_0000, &[0x1111_2222, 0x3333_4444]).unwrap(); p.len() };
        for (i, w) in ib[..n].iter().enumerate() { ram.write_u32(0x8030_0000 + i as u64 * 4, *w); }
        r.run_ib(bar, ram, bell, 0x8030_0000, n as u32, FENCE, 0x1_0000_0005).unwrap();
        gfx::wait_fence(ram, &mut NoDelay, FENCE, 0x1_0000_0005, 10, 1).unwrap();
        assert_eq!(ram.read_u32(0x8020_0000), 0x1111_2222);
        assert_eq!(ram.read_u32(0x8020_0004), 0x3333_4444);
    });
    assert_eq!(gpu.q64(FENCE), 0x1_0000_0005, "64-bit fence (DATA_SEL 2)");
    assert!(gpu.doorbells.is_empty());
    assert!(gpu.unknown.is_empty(), "{:?}", gpu.unknown);
}

#[test]
fn doorbell_path() {
    let mut gpu = Gpu::new();
    let db = gfx::doorbell::GFX_RING0 << 1;
    let mut r = up(&mut gpu, BIG, Some(db));
    let c = gpu.reg(gc(reg::CP_RB_DOORBELL_CONTROL));
    assert_eq!(c & reg::DOORBELL_EN, reg::DOORBELL_EN);
    assert_eq!(c & reg::DOORBELL_OFFSET_MASK, db << 2);
    run(&mut gpu, |bar, ram, bell| r.test(bar, ram, bell, &mut NoDelay).unwrap());
    assert_eq!(gpu.doorbells.last().unwrap().0, db);
    assert_eq!(gpu.q64(BIG.wptr), r.ring.wptr(), "wptr shadow written before the doorbell");
}

#[test]
fn ring_wraps_and_refuses_to_overrun_a_stalled_cp() {
    let mut gpu = Gpu::new();
    let mut r = run(&mut gpu, |bar, ram, _| GfxRing::resume(bar, ram, GC, &mut NoDelay, SMALL, None).unwrap());
    run(&mut gpu, |bar, ram, bell| {
        sex_gpu_amd_accel::gfx::cp_gfx_enable(bar, GC, &mut NoDelay, true).unwrap();
        for _ in 0..10 { r.test(bar, ram, bell, &mut NoDelay).unwrap(); }
    });
    assert_eq!(r.ring.wptr(), 10 * 256, "each submission pads to 256 dwords");
    gpu.cp_hung = true;
    let res: Vec<Result<(), Error>> = run(&mut gpu, |bar, ram, bell| (0..4).map(|_| r.submit(bar, ram, bell, &[pm4::header(pm4::op::NOP, 0), 0])).collect());
    assert_eq!(res[..3], [Ok(()), Ok(()), Ok(())]);
    assert_eq!(res[3], Err(Error::RingFull));
}

#[test]
fn hung_cp_times_out() {
    let mut gpu = Gpu::new();
    let mut r = up(&mut gpu, BIG, None);
    gpu.cp_hung = true;
    let e = run(&mut gpu, |bar, ram, bell| r.test(bar, ram, bell, &mut NoDelay));
    assert_eq!(e, Err(Error::Timeout(gc(reg::SCRATCH_REG0))));
    let e = run(&mut gpu, |_, ram, _| gfx::wait_fence(ram, &mut NoDelay, FENCE, 1, 5, 1));
    assert_eq!(e, Err(Error::Timeout(FENCE as u32)));
}

#[test]
fn ring_rejects_bad_layouts() {
    let mut gpu = Gpu::new();
    for (mem, e) in [
        (RingMem { bytes: 3000, ..BIG }, Error::BadArgument),
        (RingMem { bytes: 2048, ..BIG }, Error::BadArgument),
        (RingMem { base: BIG.base + 4, ..BIG }, Error::Align),
        (RingMem { wptr: BIG.wptr + 4, ..BIG }, Error::Align),
    ] {
        let r = run(&mut gpu, |bar, ram, _| GfxRing::resume(bar, ram, GC, &mut NoDelay, mem, None).err());
        assert_eq!(r, Some(e));
    }
}
