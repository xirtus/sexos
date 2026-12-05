// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R4: SDMA 6.1.1 instance 0 against the simulated engine.
mod gpu_sim;
use gpu_sim::*;
use sex_gpu_amd_accel::gfx::wait_fence;
use sex_gpu_amd_accel::ring::RingMem;
use sex_gpu_amd_accel::sdma::{self, emit, pkt, reg, SdmaRing};
use sex_gpu_amd_accel::{Error, GpuMem};

const MEM: RingMem = RingMem { base: 0x9010_0000, bytes: 16 * 1024, rptr: 0x9000_0000, wptr: 0x9000_0008 };
const FENCE: u64 = 0x9000_0100;
const SLOT: u64 = 0x9000_0200;

fn up(gpu: &mut Gpu) -> SdmaRing {
    run(gpu, |bar, ram, _| {
        sdma::enable(bar, GC, 1, true);
        sdma::ctxempty_int_enable(bar, GC, 1, true);
        SdmaRing::resume(bar, ram, GC, 0, MEM, SdmaRing::default_doorbell(0)).unwrap()
    })
}

#[test]
fn resume_programs_the_queue_like_linux() {
    let mut gpu = Gpu::new();
    let r = up(&mut gpu);
    assert_eq!(r.doorbell, 0x200);
    assert_eq!(SdmaRing::default_doorbell(1), 0x214);
    let rb = gpu.reg(gc(reg::RB_CNTL));
    assert_eq!(rb & reg::RB_ENABLE, reg::RB_ENABLE);
    assert_eq!((rb & reg::RB_SIZE_MASK) >> reg::RB_SIZE_SHIFT, 12, "log2(16 KiB / 4)");
    assert_eq!(rb & (reg::RPTR_WRITEBACK_ENABLE | reg::F32_WPTR_POLL_ENABLE | reg::RB_PRIV), reg::RPTR_WRITEBACK_ENABLE | reg::F32_WPTR_POLL_ENABLE | reg::RB_PRIV);
    assert_eq!(rb & reg::WPTR_POLL_ENABLE, 0);
    assert_eq!(gpu.reg(gc(reg::RB_BASE)), (MEM.base >> 8) as u32);
    assert_eq!(gpu.reg(gc(reg::RB_WPTR_POLL_ADDR_LO)), MEM.wptr as u32);
    assert_eq!(gpu.reg(gc(reg::DOORBELL)) & reg::DOORBELL_ENABLE, reg::DOORBELL_ENABLE);
    assert_eq!(gpu.reg(gc(reg::DOORBELL_OFFSET)) & reg::DOORBELL_OFFSET_MASK, 0x200 << 2);
    assert_eq!(gpu.reg(gc(reg::MINOR_PTR_UPDATE)), 0);
    assert_eq!(gpu.reg(gc(reg::WATCHDOG_CNTL)) & reg::QUEUE_HANG_COUNT_MASK, 1);
    assert_eq!(gpu.reg(gc(reg::UTCL1_CNTL)) & (reg::RESP_MODE_MASK | reg::REDO_DELAY_MASK), 3 << 9 | 9);
    assert_eq!(gpu.reg(gc(reg::F32_CNTL)) & (reg::HALT | reg::TH1_RESET), 0);
    assert_eq!(gpu.reg(gc(reg::IB_CNTL)) & reg::IB_ENABLE, reg::IB_ENABLE);
    assert_eq!(gpu.reg(gc(reg::CNTL)) & reg::CTXEMPTY_INT_ENABLE, reg::CTXEMPTY_INT_ENABLE);
    // Instance 1 registers: F32 block moves by 0x20, the rest by 0x600.
    assert_eq!(sdma::reg_at(GC, 1, reg::F32_CNTL), gc(reg::F32_CNTL) + 0x20 * 4);
    assert_eq!(sdma::reg_at(GC, 1, reg::RB_CNTL), gc(reg::RB_CNTL) + 0x600 * 4);
}

#[test]
fn ring_test_copy_and_fill_with_fences() {
    let mut gpu = Gpu::new();
    let mut r = up(&mut gpu);
    run(&mut gpu, |_, ram, bell| {
        r.test(ram, bell, &mut NoDelay, SLOT).unwrap();
        let src = 0x9100_0000u64;
        let data: Vec<u8> = (0..10_000u32).map(|i| (i * 7) as u8).collect();
        ram.write(src, &data);
        r.copy(ram, bell, src, 0x9200_0003, data.len() as u64, FENCE, 1).unwrap();
        wait_fence(ram, &mut NoDelay, FENCE, 1, 10, 1).unwrap();
        let mut out = vec![0u8; data.len()];
        ram.read(0x9200_0003, &mut out);
        assert_eq!(out, data);
        r.fill(ram, bell, 0x9300_0000, 0xA5A5_5A5A, 4096, FENCE, 0x2_0000_0002).unwrap();
        wait_fence(ram, &mut NoDelay, FENCE, 0x2_0000_0002, 10, 1).unwrap();
        for k in 0..1024 { assert_eq!(ram.read_u32(0x9300_0000 + k * 4), 0xA5A5_5A5A); }
        assert_eq!(ram.read_u32(0x9300_0000 + 4096), 0);
    });
    assert_eq!(gpu.q64(FENCE), 0x2_0000_0002, "wide fence writes both halves");
    // The engine's 64-bit byte read pointer matches the driver's dword view.
    assert_eq!(gpu.q64(MEM.rptr) >> 2, r.ring.wptr());
    assert_eq!(gpu.doorbells.last().copied(), Some((0x200, r.ring.wptr() << 2)), "SDMA doorbells carry bytes");
    assert!(gpu.unknown.is_empty(), "{:?}", gpu.unknown);
}

#[test]
fn indirect_buffer_ends_on_an_8_dword_boundary() {
    let mut gpu = Gpu::new();
    let mut r = up(&mut gpu);
    run(&mut gpu, |_, ram, bell| {
        let ib = emit::write_dword(0x9400_0000, 0x5150_5150);
        for (i, w) in ib.iter().enumerate() { ram.write_u32(0x9500_0000 + i as u64 * 4, *w); }
        // Any starting alignment: odd wptr after a 1-dword NOP.
        r.submit(ram, bell, &[pkt::header(pkt::OP_NOP, 0)]).unwrap();
        r.run_ib(ram, bell, 0x9500_0000, ib.len() as u32, 0, FENCE, 9).unwrap();
        wait_fence(ram, &mut NoDelay, FENCE, 9, 10, 1).unwrap();
        assert_eq!(ram.read_u32(0x9400_0000), 0x5150_5150);
        assert_eq!(r.run_ib(ram, bell, 0x9500_0010, 5, 0, FENCE, 10), Err(Error::Align));
    });
}

#[test]
fn packets_match_linux() {
    assert_eq!(emit::copy(0x1_2345_6780, 0xAB_CDEF_0000, 64).unwrap(), [1, 63, 0, 0x2345_6780, 1, 0xCDEF_0000, 0xAB]);
    assert_eq!(emit::fill(0x1000, 7, 16).unwrap(), [11, 0x1000, 0, 7, 15]);
    assert_eq!(emit::copy(0, 0, 0), Err(Error::BadArgument));
    assert_eq!(emit::copy(0, 0, (1 << 30) + 1), Err(Error::BadArgument));
    let mut f = [0u32; 10];
    assert_eq!(emit::fence(&mut f, 0x100, 0x7_0000_0001, true, true).unwrap(), 10);
    assert_eq!(f, [5 | 3 << 16, 0x100, 0, 1, 5 | 3 << 16, 0x104, 0, 7, 6, 0]);
}

#[test]
fn big_copies_split_at_one_gib() {
    // Only the packet stream is checked: the simulator would copy 1.5 GiB.
    let mut gpu = Gpu::new();
    let mut r = up(&mut gpu);
    sdma::enable(&mut gpu, GC, 1, false);
    assert_eq!(gpu.reg(gc(reg::RB_CNTL)) & reg::RB_ENABLE, 0, "halting stops the ring first");
    run(&mut gpu, |_, ram, bell| r.copy(ram, bell, 0, 1 << 32, 3 << 29, FENCE, 1).unwrap());
    let w: Vec<u32> = (0..14).map(|k| gpu.word(MEM.base + k * 4)).collect();
    assert_eq!(w[1], (1 << 30) - 1);
    assert_eq!(w[8], (1 << 29) - 1);
    assert_eq!((w[10], w[11]), (0x4000_0000, 0), "second chunk src = 1 GiB");
    assert_eq!((w[12], w[13]), (0x4000_0000, 1), "second chunk dst = 4 GiB + 1 GiB");
}
