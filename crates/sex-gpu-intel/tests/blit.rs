// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Drives the copy engine logic against a simulated BCS0: forcewake that
//! acknowledges, an ELSQ load that reads the context image the way the
//! hardware does (LRI layout, ring registers, page table root), a command
//! streamer that walks the 4-level page table for every blit and writes the
//! fence through the GGTT.
use std::collections::HashMap;
use sex_gpu_intel::blit::*;
use sex_gpu_intel::{Error, Mmio};

const GPU: u64 = 0x1000_0000;
const DMA: u64 = 0x4800_0000;
const PAGE: u64 = 4096;

/// The 1920x1080 x17 region: two frames, cursor, engine area (sex-pdx IntelScanout).
const STRIDE: u64 = 7680;
const SPAN: u64 = 7680 * 1080;
const ENGINE: u64 = 2 * SPAN + 256 * 256 * 4;
const ENGINE_BYTES: u64 = (16 + 3 + 9 + 1) * PAGE;
const TOTAL: u64 = ENGINE + ENGINE_BYTES;

struct Mem { words: Vec<u32>, flushes: u32, invalidates: u32 }
impl Memory for Mem {
    fn write(&mut self, o: u64, v: u32) { self.words[(o / 4) as usize] = v; }
    fn read(&mut self, o: u64) -> u32 { self.words[(o / 4) as usize] }
    fn flush(&mut self, _: u64, _: u64) { self.flushes += 1; }
    fn invalidate(&mut self, _: u64, _: u64) { self.invalidates += 1; }
}

#[derive(Default)]
struct Gpu {
    regs: HashMap<u32, u32>,
    loads: Vec<(u32, u32)>,
    head: u64,
    blits: u32,
    hang: bool,
    pending: Option<(u32, u32)>,
}

impl Mmio for Gpu {
    fn read(&mut self, r: u32) -> u32 { *self.regs.get(&r).unwrap_or(&0) }
    fn write(&mut self, r: u32, v: u32) {
        if r == FORCEWAKE_GT {
            let ack = self.read(FORCEWAKE_ACK_GT);
            let mask = v >> 16;
            self.regs.insert(FORCEWAKE_ACK_GT, (ack & !mask) | (v & mask));
        }
        if r == BCS0 + 0x550 && v == 1 {
            let lo = self.read(BCS0 + 0x510);
            let hi = self.read(BCS0 + 0x514);
            self.pending = Some((lo, hi));
        }
        self.regs.insert(r, v);
    }
}

fn lin(gpu: u64) -> u64 { assert!(gpu >= GPU && gpu - GPU < TOTAL, "ggtt address {gpu:#x} outside the window"); gpu - GPU }

impl Gpu {
    /// Translate a GPU address through the context's page table.
    fn walk(&self, mem: &Mem, root: u64, va: u64) -> u64 {
        let mut table = root;
        for (level, shift) in [39u64, 30, 21, 12].iter().enumerate() {
            let e = mem.words[((table - DMA + ((va >> shift) & 511) * 8) / 4) as usize] as u64
                | (mem.words[((table - DMA + ((va >> shift) & 511) * 8) / 4 + 1) as usize] as u64) << 32;
            assert_eq!(e & 3, 3, "level {level} entry for {va:#x} not present+writable");
            if level == 3 { assert_eq!(e >> 3 & 3, 3, "pixel pages must use PAT 3 (uncached)"); }
            table = e & !0xfff & ((1 << 48) - 1);
        }
        let dma = table + (va & 0xfff);
        assert!(dma >= DMA && dma < DMA + TOTAL, "page table reached outside the region");
        dma - DMA
    }

    /// Run the loaded context until its ring tail, like the command streamer.
    fn run(&mut self, mem: &mut Mem) {
        let Some((lo, hi)) = self.pending.take() else { return };
        assert_eq!(lo & 0b1_0000_0001, 0b1_0000_0001, "descriptor must be valid + privileged");
        assert_eq!(lo >> 3 & 3, 3, "4-level addressing");
        assert_eq!(hi >> 29, 3, "copy engine class");
        self.loads.push((lo, hi));
        let ctx = lin((lo & !0xfff) as u64);
        let regs = (ctx + PAGE) / 4;
        let r = |i: usize| mem.words[regs as usize + i];
        assert_eq!(r(1) & 0xff80_0000, 0x22 << 23, "LRI header");
        assert_eq!(r(2), BCS0 + 0x244, "CONTEXT_CONTROL first");
        assert_eq!(r(8), BCS0 + 0x038, "RING_START slot");
        assert_eq!(r(0x32), BCS0 + 0x270, "PDP0 LDW slot");
        if lo & 4 != 0 { self.head = r(5) as u64; assert_eq!(r(3) & 1, 1, "first load inhibits restore"); }
        let ring = lin(r(9) as u64);
        let size = (r(11) & 0x1ff000) as u64 + PAGE;
        let tail = r(7) as u64;
        let root = (r(0x31) as u64) << 32 | r(0x33) as u64;
        let mut guard = 0;
        while self.head != tail {
            guard += 1;
            assert!(guard < 10_000, "runaway ring");
            let at = |o: u64| mem.words[((ring + o % size) / 4) as usize];
            let w = at(self.head);
            let len = match w >> 29 {
                0 => {
                    let op = w >> 23 & 0x3f;
                    match op {
                        0 | 2 | 5 | 8 => 1,
                        0x26 => {
                            let (addr, data) = (at(self.head + 4), at(self.head + 12));
                            if w & (1 << 14) != 0 {
                                if w & (1 << 21) != 0 { mem.words[((ctx + addr as u64) / 4) as usize] = data; }
                                else { assert!(addr & 4 != 0, "fence must go through the GGTT"); mem.words[(lin((addr & !7) as u64) / 4) as usize] = data; }
                            }
                            (w & 0x3f) as u64 + 2
                        }
                        _ => panic!("unknown MI {op:#x}"),
                    }
                }
                2 => {
                    let d: Vec<u32> = (0..(w & 0xff) as u64 + 2).map(|i| at(self.head + i * 4)).collect();
                    if !self.hang { self.blit(mem, root, &d); }
                    d.len() as u64
                }
                c => panic!("unknown client {c}"),
            };
            if self.hang { return; }
            self.head = (self.head + len * 4) % size;
        }
    }

    fn blit(&mut self, mem: &mut Mem, root: u64, d: &[u32]) {
        self.blits += 1;
        let op = d[0] >> 22 & 0x7f;
        let (x1, y1, x2, y2) = (d[2] & 0xffff, d[2] >> 16, d[3] & 0xffff, d[3] >> 16);
        let pitch = (d[1] & 0xffff) as u64;
        assert_eq!(d[1] >> 24 & 7, 3, "32 bpp");
        let dst = d[4] as u64 | (d[5] as u64) << 32;
        for y in y1..y2 {
            for x in x1..x2 {
                let v = match op {
                    0x50 => { assert_eq!(d.len(), 7); d[6] }
                    0x42 => {
                        assert_eq!(d.len(), 10);
                        let src = d[8] as u64 | (d[9] as u64) << 32;
                        let (sx, sy) = (d[6] & 0xffff, d[6] >> 16);
                        let o = self.walk(mem, root, src + (sy + y - y1) as u64 * d[7] as u64 + (sx + x - x1) as u64 * 4);
                        mem.words[(o / 4) as usize]
                    }
                    _ => panic!("unknown blit {op:#x}"),
                };
                let o = self.walk(mem, root, dst + y as u64 * pitch + x as u64 * 4);
                mem.words[(o / 4) as usize] = v;
            }
        }
    }
}

fn setup() -> (Gpu, Mem, Blitter) {
    let mut g = Gpu::default();
    let mut m = Mem { words: vec![0; (TOTAL / 4) as usize], flushes: 0, invalidates: 0 };
    let area = Area::new(GPU, TOTAL, ENGINE, ENGINE_BYTES).expect("area fits");
    let b = Blitter::start(&mut g, &mut m, GPU, DMA, area, 10).expect("start");
    (g, m, b)
}

fn frame(i: u64, w: u32, h: u32) -> Surface { Surface { gpu: GPU + i * SPAN, pitch: STRIDE as u32, width: w, height: h } }
fn px(m: &Mem, f: u64, x: u64, y: u64) -> u32 { m.words[((f * SPAN + y * STRIDE + x * 4) / 4) as usize] }

#[test]
fn area_fits_the_x17_region() {
    let a = Area::new(GPU, TOTAL, ENGINE, ENGINE_BYTES).unwrap();
    assert_eq!(a.hwsp, ENGINE);
    assert_eq!(a.page_tables, 9);
    assert!(a.tables + (3 + a.page_tables) * PAGE <= TOTAL);
    assert!(Area::new(GPU, TOTAL, ENGINE, 20 * PAGE).is_none(), "too small for the page tables");
    assert!(Area::new(GPU + 4096, TOTAL, ENGINE, ENGINE_BYTES).is_none(), "GPU base must be 2 MiB aligned");
}

#[test]
fn start_programs_engine_and_pat() {
    let (mut g, _m, _b) = setup();
    assert_eq!(g.read(FORCEWAKE_ACK_GT) & 1, 1);
    for (i, v) in PAT.iter().enumerate() { assert_eq!(g.read(PAT_INDEX + i as u32 * 4), *v); }
    assert_eq!(g.read(BCS0 + 0x80), (GPU + ENGINE) as u32, "status page address");
    assert_eq!(g.read(BCS0 + 0x29c), 1 << 19 | 1 << 3, "legacy mode off (masked)");
    assert_eq!(g.read(BCS0 + 0x9c), 1 << 24, "STOP_RING cleared (masked)");
}

#[test]
fn fill_then_copy_lands_and_fences() {
    let (mut g, mut m, mut b) = setup();
    b.fill(&frame(0, 1920, 1080), 10, 20, 30, 5, 0x00ff_00ff).unwrap();
    let s = b.submit(&mut g, &mut m).unwrap();
    assert_eq!(b.wait(&mut m, s, 3), Err(Error::Timeout(0x100)), "nothing ran yet");
    g.run(&mut m);
    b.wait(&mut m, s, 3).unwrap();
    assert_eq!(px(&m, 0, 10, 20), 0x00ff_00ff);
    assert_eq!(px(&m, 0, 39, 24), 0x00ff_00ff);
    assert_eq!(px(&m, 0, 40, 24), 0);
    assert_eq!(px(&m, 0, 10, 25), 0);
    assert_eq!(g.loads[0].0 & 4, 4, "first submission forces a restore");
    for y in 0..8u64 { for x in 0..8u64 { m.words[((SPAN * 0 + (100 + y) * STRIDE + (200 + x) * 4) / 4) as usize] = (y << 8 | x) as u32; } }
    b.copy(&frame(1, 1920, 1080), 1, 2, &frame(0, 1920, 1080), 200, 100, 8, 8).unwrap();
    let s2 = b.submit(&mut g, &mut m).unwrap();
    g.run(&mut m);
    b.wait(&mut m, s2, 3).unwrap();
    assert_eq!(s2, s + 1);
    for y in 0..8u64 { for x in 0..8u64 { assert_eq!(px(&m, 1, 1 + x, 2 + y), (y << 8 | x) as u32); } }
    assert_eq!(g.loads[1].0 & 4, 0, "later submissions are lite restores");
    assert!(m.flushes > 0 && m.invalidates > 0);
}

#[test]
fn ring_wraps_many_jobs() {
    let (mut g, mut m, mut b) = setup();
    for i in 0..400u32 {
        for k in 0..6 { b.fill(&frame(0, 1920, 1080), k, i % 1000, 1, 1, i).unwrap(); }
        let s = b.submit(&mut g, &mut m).unwrap();
        g.run(&mut m);
        b.wait(&mut m, s, 2).unwrap();
        assert_eq!(px(&m, 0, 5, (i % 1000) as u64), i);
    }
    assert_eq!(g.blits, 2400);
}

#[test]
fn refuses_bad_rectangles_and_busy_ring() {
    let (mut g, mut m, mut b) = setup();
    let f = frame(0, 1920, 1080);
    assert_eq!(b.fill(&f, 1900, 0, 21, 1, 0), Err(Error::BadArgument));
    assert_eq!(b.fill(&f, 0, 0, 0, 1, 0), Err(Error::BadArgument));
    let outside = Surface { gpu: GPU + ENGINE, pitch: 64, width: 16, height: 1 };
    assert_eq!(b.fill(&outside, 0, 0, 1, 1, 0), Err(Error::BadArgument), "never write the engine area");
    assert_eq!(b.copy(&f, 5, 5, &f, 0, 0, 10, 10), Err(Error::BadArgument), "overlap");
    b.fill(&f, 0, 0, 1, 1, 7).unwrap();
    b.submit(&mut g, &mut m).unwrap();
    b.fill(&f, 0, 0, 1, 1, 8).unwrap();
    assert_eq!(b.submit(&mut g, &mut m), Err(Error::NotSupported), "one job in flight");
    g.run(&mut m);
    b.submit(&mut g, &mut m).unwrap();
    for _ in 0..100 { if b.fill(&f, 0, 0, 1, 1, 0).is_err() { return; } }
    panic!("job buffer must refuse when full");
}

#[test]
fn hung_engine_times_out() {
    let (mut g, mut m, mut b) = setup();
    g.hang = true;
    b.fill(&frame(0, 1920, 1080), 0, 0, 4, 4, 1).unwrap();
    let s = b.submit(&mut g, &mut m).unwrap();
    g.run(&mut m);
    assert!(b.wait(&mut m, s, 50).is_err());
    let st = b.status(&mut g, &mut m);
    assert_eq!(st.seqno, 0);
}
