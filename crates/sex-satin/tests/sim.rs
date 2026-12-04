// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! A simulated GA104 that reads Satin's push buffers and runs Bobbin's machine code.
//!
//! The front end decodes the GPFIFO method stream (inline uploads, SEND_PCAS_A, report
//! semaphores); the shader core interprets the sm_86 subset Bobbin emits, decoded from
//! the instruction bits. Real kernels compiled from SPIR-V run end to end and are
//! checked against plain Rust. (NVIDIA's nvdisasm checks the bits themselves in CI.)
use sex_bobbin::{compile, samples, Kernel};
use sex_satin::dispatch::{self, Slots};
use sex_satin::heap::{Heap, Kind};
use sex_satin::push::{self, Push};
use sex_satin::qmd::{self, Qmd};
use sex_satin::ring::{self, Channel, Ring, Timeline};
use sex_satin::root::Root;
mod differential;

const VA: u64 = 0x1_0000_0000;
const SIZE: usize = 8 << 20;

struct Gpu {
    mem: Vec<u8>,
    // inline-to-memory state
    line_len: u32,
    dst: u64,
    inline_at: u64,
    inline_left: u32,
    sem: [u32; 3],
    pub launches: u32,
    pub instrs: u64,
}

impl Gpu {
    fn new() -> Gpu {
        Gpu { mem: vec![0; SIZE], line_len: 0, dst: 0, inline_at: 0, inline_left: 0, sem: [0; 3], launches: 0, instrs: 0 }
    }
    fn at(&self, va: u64) -> usize {
        assert!(va >= VA && va < VA + SIZE as u64, "GPU fault at {va:#x}");
        (va - VA) as usize
    }
    fn r32(&self, va: u64) -> u32 {
        let i = self.at(va);
        u32::from_le_bytes(self.mem[i..i + 4].try_into().unwrap())
    }
    fn w32(&mut self, va: u64, v: u32) {
        let i = self.at(va);
        self.mem[i..i + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// Runs a push-buffer segment as the host and compute front end would.
    fn run_push(&mut self, words: &[u32]) {
        let mut i = 0;
        while i < words.len() {
            let h = words[i];
            let sec = h >> 29;
            let count = (h >> 16) & 0x1fff;
            let mut method = (h & 0xfff) << 2;
            i += 1;
            if sec == 4 {
                self.method(method, count);
                continue;
            }
            for n in 0..count as usize {
                let v = words[i + n];
                self.method(method, v);
                match sec {
                    1 => method += 4,
                    5 if n == 0 => method += 4,
                    _ => {}
                }
            }
            i += count as usize;
        }
    }

    fn method(&mut self, m: u32, v: u32) {
        use push::method::*;
        match m {
            LINE_LENGTH_IN => self.line_len = v,
            LINE_COUNT => assert_eq!(v, 1),
            OFFSET_OUT_UPPER => self.dst = (v as u64) << 32 | (self.dst & 0xffff_ffff),
            OFFSET_OUT => self.dst = (self.dst & !0xffff_ffff) | v as u64,
            LAUNCH_DMA => {
                assert_eq!(v & 1, 1, "pitch layout");
                self.inline_at = self.dst;
                self.inline_left = self.line_len;
            }
            LOAD_INLINE_DATA => {
                assert!(self.inline_left >= 4, "inline data past LINE_LENGTH_IN");
                let at = self.inline_at;
                self.w32(at, v);
                self.inline_at += 4;
                self.inline_left -= 4;
            }
            SEND_PCAS_A => self.launch((v as u64) << 8),
            SET_REPORT_SEMAPHORE_A => self.sem[0] = v,
            SET_REPORT_SEMAPHORE_B => self.sem[1] = v,
            SET_REPORT_SEMAPHORE_C => self.sem[2] = v,
            SET_REPORT_SEMAPHORE_D => {
                assert_eq!(v & 3, 0, "release");
                let a = (self.sem[0] as u64) << 32 | self.sem[1] as u64;
                let p = self.sem[2];
                self.w32(a, p);
            }
            _ => {}
        }
    }

    fn launch(&mut self, qmd_va: u64) {
        self.launches += 1;
        let mut q = Qmd::default();
        for w in 0..qmd::QMD_WORDS {
            q.0[w] = self.r32(qmd_va + 4 * w as u64);
        }
        assert_eq!(q.get(qmd::QMD_MAJOR_VERSION), 3);
        assert_eq!(q.get(qmd::cb_valid(0)), 1);
        let prog = q.get(qmd::PROGRAM_ADDRESS_LOWER) | q.get(qmd::PROGRAM_ADDRESS_UPPER) << 32;
        let cb0 = q.get(qmd::cb_addr_lower(0)) | q.get(qmd::cb_addr_upper(0)) << 32;
        let cb0_size = (q.get(qmd::cb_size_shifted4(0)) << 4) as u32;
        let local = [q.get(qmd::CTA_THREAD_DIMENSION0) as u32, q.get(qmd::CTA_THREAD_DIMENSION1) as u32, q.get(qmd::CTA_THREAD_DIMENSION2) as u32];
        let groups = [q.get(qmd::CTA_RASTER_WIDTH) as u32, q.get(qmd::CTA_RASTER_HEIGHT) as u32, q.get(qmd::CTA_RASTER_DEPTH) as u32];
        let regs = q.get(qmd::REGISTER_COUNT_V) as u32;
        let shared_bytes = q.get(qmd::SHARED_MEMORY_SIZE) as usize;
        let uses_bar = q.get(qmd::BARRIER_COUNT) > 0;
        for gz in 0..groups[2] {
            for gy in 0..groups[1] {
                for gx in 0..groups[0] {
                    let env = Env { prog, cb0, cb0_size, regs, ctaid: [gx, gy, gz], uses_bar };
                    self.workgroup(&env, local, shared_bytes);
                }
            }
        }
        if q.get(qmd::RELEASE0_ENABLE) == 1 {
            let a = q.get(qmd::RELEASE0_ADDRESS_LOWER) | q.get(qmd::RELEASE0_ADDRESS_UPPER) << 32;
            let p = q.get(qmd::RELEASE0_PAYLOAD_LOWER) as u32;
            self.w32(a, p);
        }
    }

    /// Runs one workgroup: every thread runs until it exits or reaches BAR.SYNC or a
    /// warp shuffle; barriers release when every live thread has arrived, shuffles when
    /// every live lane of the warp is at the same one. Shared memory lives per workgroup.
    fn workgroup(&mut self, env: &Env, local: [u32; 3], shared_bytes: usize) {
        let mut shared = vec![0u8; shared_bytes];
        let mut ths: Vec<Th> = Vec::new();
        for tz in 0..local[2] {
            for ty in 0..local[1] {
                for tx in 0..local[0] {
                    let n = ths.len() as u32;
                    let mut p = [false; 8];
                    p[7] = true;
                    ths.push(Th { r: [0; 256], p, pc: env.prog, tid: [tx, ty, tz], lane: n % 32, at: None, done: false });
                }
            }
        }
        loop {
            for t in ths.iter_mut().filter(|t| !t.done && t.at.is_none()) {
                match self.step(t, env, &mut shared) {
                    Ev::Exit => t.done = true,
                    ev => t.at = Some(ev),
                }
            }
            if ths.iter().all(|t| t.done) {
                return;
            }
            let mut moved = false;
            // Shuffles, warp by warp.
            for w in 0..ths.len().div_ceil(32) {
                let n = ths.len();
                let warp = &mut ths[w * 32..((w + 1) * 32).min(n)];
                let live: Vec<usize> = (0..warp.len()).filter(|&i| !warp[i].done).collect();
                let Some(&first) = live.first() else { continue };
                let Some(Ev::Shfl { pc, .. }) = warp[first].at else { continue };
                if !live.iter().all(|&i| matches!(warp[i].at, Some(Ev::Shfl { pc: q, .. }) if q == pc)) {
                    continue;
                }
                let vals: Vec<Option<u32>> = warp.iter().map(|t| match t.at {
                    Some(Ev::Shfl { val, .. }) if !t.done => Some(val),
                    _ => None,
                }).collect();
                for &i in &live {
                    let Some(Ev::Shfl { d, lane, .. }) = warp[i].at else { unreachable!() };
                    let src = (i as u32 ^ lane) as usize;
                    let v = vals.get(src).copied().flatten().unwrap_or_else(|| panic!("SHFL from inactive lane {src}"));
                    if d != 255 {
                        warp[i].r[d as usize] = v;
                    }
                    warp[i].at = None;
                }
                moved = true;
            }
            // The workgroup barrier.
            let live: Vec<usize> = (0..ths.len()).filter(|&i| !ths[i].done).collect();
            if !moved && live.iter().all(|&i| matches!(ths[i].at, Some(Ev::Bar))) {
                assert!(env.uses_bar, "BAR.SYNC without BARRIER_COUNT in the QMD");
                for &i in &live {
                    ths[i].at = None;
                }
                moved = true;
            }
            assert!(moved, "workgroup deadlock: threads wait on different barriers or shuffles");
        }
    }

    fn step(&mut self, th: &mut Th, env: &Env, shared: &mut [u8]) -> Ev {
        let (prog, cb0, cb0_size, regs, ctaid, tid) = (env.prog, env.cb0, env.cb0_size, env.regs, env.ctaid, th.tid);
        let _ = prog;
        let mut r = th.r;
        let mut p = th.p;
        let mut pc = th.pc;
        macro_rules! out {
            ($e:expr) => {{
                th.r = r;
                th.p = p;
                th.pc = pc;
                return $e;
            }};
        }
        for _ in 0..2_000_000 {
            let lo = self.r32(pc) as u64 | (self.r32(pc + 4) as u64) << 32;
            let hi = self.r32(pc + 8) as u64 | (self.r32(pc + 12) as u64) << 32;
            let w = (hi as u128) << 64 | lo as u128;
            let f = |lo: u32, n: u32| ((w >> lo) & ((1u128 << n) - 1)) as u64;
            let bit = |b: u32| f(b, 1) == 1;
            pc += 16;
            self.instrs += 1;
            let guard = p[f(12, 3) as usize] != bit(15);
            let opc = f(0, 12) as u32;
            let base = opc & 0x1ff;
            let form = opc >> 9;
            let reg = |r: &[u32; 256], n: u64| if n == 255 { 0 } else { r[n as usize] };
            let cbuf = |gpu: &Gpu| -> u32 {
                let off = f(38, 16) as u32;
                assert_eq!(f(54, 5), 0, "only c[0x0]");
                assert!(off + 4 <= cb0_size, "cbuf read past the root table");
                gpu.r32(cb0 + off as u64)
            };
            let src_b = |r: &[u32; 256], gpu: &Gpu| -> u32 {
                match (form, base == 0x021) {
                    (1, _) => reg(r, f(32, 8)),
                    (4, false) => f(32, 32) as u32,
                    // FADD uses the c-slot forms: immediate 2, constant 3.
                    (2, true) => f(32, 32) as u32,
                    (3, true) | (5, false) => cbuf(gpu),
                    _ => panic!("form {form} of {opc:#x}"),
                }
            };
            let (d, a, c) = (f(16, 8), reg(&r, f(24, 8)), reg(&r, f(64, 8)));
            let set = |r: &mut [u32; 256], n: u64, v: u32| {
                assert!((n as u32) < regs || n == 255, "R{n} beyond REGISTER_COUNT_V {regs}");
                if n != 255 {
                    r[n as usize] = v
                }
            };
            if !guard {
                if opc == 0x947 && f(34, 48) == (1 << 48) - 4 {
                    panic!("ran into the trailing self-branch");
                }
                continue;
            }
            let fl = f32::from_bits;
            match (base, opc) {
                (_, 0x94d) => out!(Ev::Exit),
                (_, 0x918) => {}
                (_, 0x947) => {
                    let rel = ((f(34, 48) as i64) << 16 >> 16) * 4;
                    assert!(rel != -16, "ran into the trailing self-branch");
                    pc = (pc as i64 + rel) as u64;
                }
                (_, 0x945) => {
                    // BSSY: the target must be the matching BSYNC.
                    let rel = ((f(34, 30) as i64) << 34 >> 34) * 4;
                    let t = (pc as i64 + rel) as u64;
                    let tw = self.r32(t) & 0xfff;
                    assert_eq!(tw, 0x941, "BSSY target is not a BSYNC");
                    assert_eq!((self.r32(t) >> 16) & 0xf, f(16, 4) as u32, "BSSY/BSYNC barrier");
                }
                (_, 0x941) => {}
                (_, 0xb1d) => out!(Ev::Bar),
                (_, 0xf89) => {
                    assert_eq!(f(58, 2), 3, "BFLY only");
                    assert_eq!(f(40, 13), 0x1f, "whole-warp clamp");
                    let val = reg(&r, f(24, 8));
                    out!(Ev::Shfl { pc, d, val, lane: f(53, 5) as u32 })
                }
                (_, 0x984) | (_, 0x388) => {
                    assert_eq!(f(73, 3), 4, "32-bit shared access");
                    let off = ((f(40, 24) as i64) << 40 >> 40) as i64;
                    let ad = (reg(&r, f(24, 8)) as i64 + off) as usize;
                    assert!(ad % 4 == 0 && ad + 4 <= shared.len(), "shared access {ad:#x} outside {} bytes", shared.len());
                    if opc == 0x984 {
                        let v = u32::from_le_bytes(shared[ad..ad + 4].try_into().unwrap());
                        set(&mut r, d, v);
                    } else {
                        let v = reg(&r, f(32, 8));
                        shared[ad..ad + 4].copy_from_slice(&v.to_le_bytes());
                    }
                }
                (0x009, _) => {
                    let b = fl(src_b(&r, self));
                    let min = p[f(87, 3) as usize] != bit(90);
                    let v = if min { fl(a).min(b) } else { fl(a).max(b) };
                    set(&mut r, d, v.to_bits());
                }
                (_, 0x919) => {
                    let sr = f(72, 8) as u32;
                    let v = match sr {
                        0x00 => th.lane,
                        0x21..=0x23 => tid[(sr - 0x21) as usize],
                        0x25..=0x27 => ctaid[(sr - 0x25) as usize],
                        _ => panic!("SR {sr:#x}"),
                    };
                    set(&mut r, d, v);
                }
                (0x002, _) => {
                    assert_eq!(f(72, 4), 0xf);
                    let v = src_b(&r, self);
                    set(&mut r, d, v);
                }
                (0x024, _) => {
                    let v = a.wrapping_mul(src_b(&r, self)).wrapping_add(c);
                    set(&mut r, d, v);
                }
                (_, 0x625) => {
                    // IMAD.WIDE, c-slot constant form: a * R[64..] + c[0x0][off]:off+4.
                    let b = reg(&r, f(64, 8));
                    let off = f(38, 16) as u32;
                    assert_eq!(f(54, 5), 0, "only c[0x0]");
                    assert!(off + 8 <= cb0_size, "cbuf read past the root table");
                    let cc = self.r32(cb0 + off as u64) as u64 | (self.r32(cb0 + off as u64 + 4) as u64) << 32;
                    let prod = if bit(73) { (a as i32 as i64 * b as i32 as i64) as u64 } else { a as u64 * b as u64 };
                    let v = prod.wrapping_add(cc);
                    set(&mut r, d, v as u32);
                    set(&mut r, d + 1, (v >> 32) as u32);
                }
                (0x025, _) => {
                    let b = src_b(&r, self);
                    let signed = bit(73);
                    let prod = if signed { (a as i32 as i64 * b as i32 as i64) as u64 } else { a as u64 * b as u64 };
                    let cc = reg(&r, f(64, 8)) as u64 | (reg(&r, f(64, 8) + 1) as u64) << 32;
                    let v = prod.wrapping_add(cc);
                    set(&mut r, d, v as u32);
                    set(&mut r, d + 1, (v >> 32) as u32);
                }
                (0x010, _) => {
                    let mut b = src_b(&r, self);
                    if form != 4 && bit(63) {
                        b = b.wrapping_neg();
                    }
                    set(&mut r, d, a.wrapping_add(b).wrapping_add(c));
                }
                (0x012, _) => {
                    let b = src_b(&r, self);
                    let lut = f(72, 8) as u32;
                    let mut v = 0u32;
                    for i in 0..32 {
                        let idx = ((a >> i & 1) << 2) | ((b >> i & 1) << 1) | (c >> i & 1);
                        v |= (lut >> idx & 1) << i;
                    }
                    set(&mut r, d, v);
                }
                (0x019, _) => {
                    let s = src_b(&r, self) & 31;
                    let ty = f(73, 3);
                    let v = if bit(76) {
                        assert!(bit(80), ".HI");
                        if ty == 2 { ((c as i32) >> s) as u32 } else { c >> s }
                    } else {
                        a << s
                    };
                    set(&mut r, d, v);
                }
                (0x021, _) => {
                    let mut b = fl(src_b(&r, self));
                    if (form == 1 || form == 3) && bit(63) {
                        b = -b;
                    }
                    set(&mut r, d, (fl(a) + b).to_bits());
                }
                (0x020, _) => {
                    assert_eq!(f(84, 3), 4, "FMUL without a scale");
                    let v = fl(a) * fl(src_b(&r, self));
                    set(&mut r, d, v.to_bits());
                }
                (0x023, _) => {
                    let v = fl(a).mul_add(fl(src_b(&r, self)), fl(c));
                    set(&mut r, d, v.to_bits());
                }
                (0x00c, _) | (0x00b, _) => {
                    let b = src_b(&r, self);
                    let float = base == 0x00b;
                    let cmp = if float { f(76, 4) } else { f(76, 3) };
                    let ord = if float {
                        fl(a).partial_cmp(&fl(b))
                    } else if bit(73) {
                        Some((a as i32).cmp(&(b as i32)))
                    } else {
                        Some(a.cmp(&b))
                    };
                    use core::cmp::Ordering::*;
                    let v = match (cmp, ord) {
                        (_, None) => false,
                        (1, Some(o)) => o == Less,
                        (2, Some(o)) => o == Equal,
                        (3, Some(o)) => o != Greater,
                        (4, Some(o)) => o == Greater,
                        (5, Some(o)) => o != Equal,
                        (6, Some(o)) => o != Less,
                        _ => panic!("cmp {cmp}"),
                    };
                    // Combined with the accumulate predicate (`.AND`).
                    let v = v && (p[f(87, 3) as usize] != bit(90));
                    let pd = f(81, 3) as usize;
                    if pd != 7 {
                        p[pd] = v;
                    }
                }
                (0x027, _) => {
                    // IMAD.HI.U32: the high word of a * b + c:c+1.
                    assert!(!bit(73), "signed IMAD.HI");
                    let b = src_b(&r, self) as u64;
                    let cn = f(64, 8);
                    let cc = reg(&r, cn) as u64 | if cn == 255 { 0 } else { (reg(&r, cn + 1) as u64) << 32 };
                    let v = (a as u64 * b).wrapping_add(cc);
                    set(&mut r, d, (v >> 32) as u32);
                }
                (_, 0x230) => {
                    // HADD2.F32 d, -RZ, b.H0_H0 / .H1_H1: one half of b, exactly, as f32.
                    assert_eq!(f(24, 8), 255, "HADD2.F32 a is -RZ");
                    let sw = f(60, 2);
                    assert!(sw == 2 || sw == 3, "HADD2.F32 swizzle");
                    assert!(bit(72) && bit(78), "HADD2.F32 fields");
                    let x = reg(&r, f(32, 8));
                    let h = if sw == 3 { x >> 16 } else { x & 0xffff };
                    set(&mut r, d, half_bits_to_f32(h as u16).to_bits());
                }
                (_, 0x245) => {
                    // I2FP.F32.U32 / .S32, round to nearest.
                    assert_eq!((f(75, 2), f(84, 2)), (2, 2), "I2FP sizes");
                    let x = reg(&r, f(32, 8));
                    let v = if bit(74) { x as i32 as f32 } else { x as f32 };
                    set(&mut r, d, v.to_bits());
                }
                (_, 0x306) => {
                    // I2F.U32.RP: unsigned to f32, rounded up.
                    assert_eq!((f(74, 1), f(75, 2), f(78, 2), f(84, 2)), (0, 2, 2, 2), "I2F.U32.RP fields");
                    let x = reg(&r, f(32, 8));
                    let mut v = x as f32;
                    if (v as f64) < x as f64 {
                        v = f32::from_bits(v.to_bits() + 1);
                    }
                    set(&mut r, d, v.to_bits());
                }
                (_, 0x305) => {
                    // F2I.FTZ.U32.TRUNC.NTZ.
                    assert_eq!((f(76, 2), f(78, 2), f(80, 1), f(84, 2)), (3, 3, 1, 2), "F2I.U32.TRUNC fields");
                    let x = fl(reg(&r, f(32, 8)));
                    let v = if x.is_nan() || x <= 0.0 { 0 } else if x >= 4294967296.0 { u32::MAX } else { x as u32 };
                    set(&mut r, d, v);
                }
                (_, 0x308) => {
                    // MUFU: SIN/COS take revolutions. The hardware is good to about 2^-22;
                    // the simulator computes the ideal value, so tests compare with a tolerance.
                    let x = fl(reg(&r, f(32, 8))) as f64;
                    let tau = core::f64::consts::TAU;
                    let v = match f(74, 4) {
                        0 => (x * tau).cos(),
                        1 => (x * tau).sin(),
                        2 => x.exp2(),
                        3 => x.log2(),
                        4 => 1.0 / x,
                        5 => 1.0 / x.sqrt(),
                        m => panic!("MUFU {m}"),
                    };
                    set(&mut r, d, (v as f32).to_bits());
                }
                (_, 0x381) | (_, 0x386) => {
                    assert!(bit(72), "64-bit address");
                    let words = match f(73, 3) {
                        4 => 1,
                        6 if opc == 0x381 => 4,
                        m => panic!("memory size {m}"),
                    };
                    let an = f(24, 8);
                    let addr = reg(&r, an) as u64 | (reg(&r, an + 1) as u64) << 32;
                    let off = ((f(40, 24) as i64) << 40 >> 40) as i64;
                    let va = (addr as i64 + off) as u64;
                    if opc == 0x381 {
                        assert!(va % (4 * words) == 0, "LDG at {va:#x} not aligned to its size");
                        for k in 0..words {
                            let v = self.r32(va + 4 * k);
                            set(&mut r, d + k, v);
                        }
                    } else {
                        let v = reg(&r, f(32, 8));
                        self.w32(va, v);
                    }
                }
                _ => panic!("unknown instruction {opc:#x} at {:#x}", pc - 16),
            }
        }
        panic!("thread ran 2,000,000 instructions without an event");
    }
}

struct Env {
    prog: u64,
    cb0: u64,
    cb0_size: u32,
    regs: u32,
    ctaid: [u32; 3],
    uses_bar: bool,
}

#[derive(Clone, Copy)]
enum Ev {
    Exit,
    Bar,
    /// At a shuffle: its address, destination register, this lane's value, the lane xor.
    Shfl { pc: u64, d: u64, val: u32, lane: u32 },
}

struct Th {
    r: [u32; 256],
    p: [bool; 8],
    pc: u64,
    tid: [u32; 3],
    lane: u32,
    at: Option<Ev>,
    done: bool,
}

/// The channel memory as the simulated GPU sees it: GPFIFO entries pointing at push
/// buffers in its memory; ringing the doorbell runs everything up to GPPut.
struct SimChannel {
    gpu: Gpu,
    gpfifo: Vec<u64>,
    userd: [u32; 64],
    get: u32,
    doorbells: u32,
}

impl Channel for SimChannel {
    fn barrier(&mut self) {} // Single-threaded coherent simulator.
    fn write_entry(&mut self, slot: u32, entry: u64) {
        self.gpfifo[slot as usize] = entry;
    }
    fn write_userd(&mut self, offset: usize, v: u32) {
        self.userd[offset / 4] = v;
    }
    fn read_userd(&mut self, offset: usize) -> Result<u32, ring::Error> {
        Ok(self.userd[offset / 4])
    }
    fn doorbell(&mut self, token: u32) {
        assert_eq!(token, 0x77);
        self.doorbells += 1;
        let put = self.userd[ring::USERD_GP_PUT / 4];
        while self.get != put {
            let e = self.gpfifo[self.get as usize];
            let addr = (e & 0xffff_fffc) | ((e >> 32) & 0xff) << 32;
            let words = ((e >> 42) & 0x1f_ffff) as usize;
            let seg: Vec<u32> = (0..words).map(|i| self.gpu.r32(addr + 4 * i as u64)).collect();
            self.gpu.run_push(&seg);
            self.get = (self.get + 1) % self.gpfifo.len() as u32;
            self.userd[ring::USERD_GP_GET / 4] = self.get;
        }
    }
}

struct Ctx {
    ch: SimChannel,
    ring: Ring,
    vram: Heap,
    fence: Timeline,
}

impl Ctx {
    fn new() -> Ctx {
        let mut vram = Heap::new(Kind::Vram, VA, SIZE as u64);
        let fence_va = vram.alloc(256, 256).unwrap();
        Ctx {
            ch: SimChannel { gpu: Gpu::new(), gpfifo: vec![0; 64], userd: [0; 64], get: 0, doorbells: 0 },
            ring: Ring::new(64, 0x77).unwrap(),
            vram,
            fence: Timeline::new(fence_va),
        }
    }
    fn buffer_f32(&mut self, data: &[f32]) -> u64 {
        let va = self.vram.alloc((data.len() * 4) as u64, 256).unwrap();
        for (i, v) in data.iter().enumerate() {
            self.ch.gpu.w32(va + 4 * i as u64, v.to_bits());
        }
        va
    }
    fn buffer_u32(&mut self, data: &[u32]) -> u64 {
        let va = self.vram.alloc((data.len() * 4) as u64, 256).unwrap();
        for (i, v) in data.iter().enumerate() {
            self.ch.gpu.w32(va + 4 * i as u64, *v);
        }
        va
    }
    fn read(&self, va: u64, n: usize) -> Vec<u32> {
        (0..n).map(|i| self.ch.gpu.r32(va + 4 * i as u64)).collect()
    }
    /// Records setup + upload + dispatch into one push buffer, submits it, waits on the fence.
    fn run(&mut self, k: &Kernel, root: &mut Root, groups: [u32; 3]) {
        let program = self.vram.alloc(k.bytes.len() as u64, 256).unwrap();
        let root_va = self.vram.alloc(sex_bobbin::abi::ROOT_SIZE as u64, 256).unwrap();
        let qmd_va = self.vram.alloc(256, 256).unwrap();
        let scratch = self.vram.alloc(1 << 16, 1 << 16).unwrap();
        let mut words = vec![0u32; 16384];
        let mut p = Push::new(&mut words);
        push::compute_setup(&mut p, &push::ComputeSetup { local_memory: scratch, local_memory_bytes: 1 << 16, local_per_tpc: 0, max_sm_count: 46 }).unwrap();
        dispatch::upload_program(&mut p, program, k).unwrap();
        let point = self.fence.advance();
        dispatch::record(&mut p, k, root, Slots { program, root: root_va, qmd: qmd_va }, groups, None).unwrap();
        push::release_semaphore(&mut p, self.fence.address, point).unwrap();
        let n = p.len();
        let pb = self.vram.alloc((n * 4) as u64, 256).unwrap();
        for (i, w) in words[..n].iter().enumerate() {
            self.ch.gpu.w32(pb + 4 * i as u64, *w);
        }
        self.ring.submit_push(&mut self.ch, pb, n as u32).unwrap();
        assert!(Timeline::reached(self.ch.gpu.r32(self.fence.address), point), "fence not released");
    }
}

#[test]
fn vector_add_runs() {
    let k = compile(&samples::vector_add()).unwrap();
    let n = 1000usize;
    let a: Vec<f32> = (0..1024).map(|i| i as f32 * 0.5).collect();
    let b: Vec<f32> = (0..1024).map(|i| 3.0 - i as f32).collect();
    let mut cx = Ctx::new();
    let (va, vb) = (cx.buffer_f32(&a), cx.buffer_f32(&b));
    let vc = cx.buffer_u32(&vec![0xdead_beef; 1024]);
    let mut root = Root::default();
    root.set_buffer(0, va, 4096).unwrap();
    root.set_buffer(1, vb, 4096).unwrap();
    root.set_buffer(2, vc, 4096).unwrap();
    root.set_push(0, &[n as u32]).unwrap();
    let groups = [(n as u32).div_ceil(k.local_size[0]), 1, 1];
    cx.run(&k, &mut root, groups);
    let c = cx.read(vc, 1024);
    for i in 0..1024 {
        if i < n {
            assert_eq!(f32::from_bits(c[i]), a[i] + b[i], "c[{i}]");
        } else {
            assert_eq!(c[i], 0xdead_beef, "c[{i}] past n must be untouched");
        }
    }
    assert_eq!(cx.ch.gpu.launches, 1);
    assert_eq!(cx.ch.doorbells, 1);
}

#[test]
fn saxpy_runs() {
    let k = compile(&samples::saxpy()).unwrap();
    let n = 300usize;
    let x: Vec<f32> = (0..384).map(|i| (i as f32).sin()).collect();
    let y: Vec<f32> = (0..384).map(|i| i as f32 / 7.0).collect();
    let alpha = 2.5f32;
    let mut cx = Ctx::new();
    let (vx, vy) = (cx.buffer_f32(&x), cx.buffer_f32(&y));
    let mut root = Root::default();
    root.set_buffer(0, vx, 384 * 4).unwrap();
    root.set_buffer(1, vy, 384 * 4).unwrap();
    root.set_push(0, &[n as u32, alpha.to_bits()]).unwrap();
    cx.run(&k, &mut root, [3, 1, 1]);
    let out = cx.read(vy, 384);
    for i in 0..384 {
        let want = if i < n { alpha.mul_add(x[i], y[i]) } else { y[i] };
        assert_eq!(f32::from_bits(out[i]), want, "y[{i}]");
    }
}

#[test]
fn int_mix_runs() {
    let k = compile(&samples::int_mix()).unwrap();
    let x: Vec<u32> = (0..256u32).map(|i| i.wrapping_mul(2654435761)).collect();
    let mut cx = Ctx::new();
    let (vx, vo) = (cx.buffer_u32(&x), cx.buffer_u32(&[0; 256]));
    let mut root = Root::default();
    root.set_buffer(0, vx, 1024).unwrap();
    root.set_buffer(1, vo, 1024).unwrap();
    cx.run(&k, &mut root, [8, 1, 1]);
    let out = cx.read(vo, 256);
    for i in 0..256 {
        let v = x[i];
        let want = ((v << 3) ^ (v >> 1)) & 0xff | v.wrapping_mul(7).wrapping_sub(5);
        assert_eq!(out[i], want, "o[{i}]");
    }
}

#[test]
fn ring_wraps_and_backs_off() {
    let mut cx = Ctx::new();
    let mut words = vec![0u32; 64];
    let mut p = Push::new(&mut words);
    let pb = cx.vram.alloc(256, 256).unwrap();
    let point = cx.fence.advance();
    push::release_semaphore(&mut p, cx.fence.address, point).unwrap();
    let n = p.len();
    for (i, w) in words[..n].iter().enumerate() {
        cx.ch.gpu.w32(pb + 4 * i as u64, *w);
    }
    // 200 submissions through a 64-entry ring: GPGet keeps up, so none fail.
    for _ in 0..200 {
        cx.ring.submit_push(&mut cx.ch, pb, n as u32).unwrap();
    }
    assert_eq!(cx.ring.put(), 200 % 64);
    assert_eq!(cx.ch.doorbells, 200);
    // A ring whose GPU never advances fills and then refuses.
    struct Stuck([u32; 64]);
    impl Channel for Stuck {
        fn barrier(&mut self) {}
        fn write_entry(&mut self, _: u32, _: u64) {}
        fn write_userd(&mut self, o: usize, v: u32) {
            self.0[o / 4] = v
        }
        fn read_userd(&mut self, o: usize) -> Result<u32, ring::Error> {
            Ok(self.0[o / 4])
        }
        fn doorbell(&mut self, _: u32) {}
    }
    let mut s = Stuck([0; 64]);
    let mut r = Ring::new(8, 1).unwrap();
    for _ in 0..7 {
        r.submit(&mut s, &[0]).unwrap();
    }
    assert_eq!(r.submit(&mut s, &[0]), Err(ring::Error::Full));
    s.0[ring::USERD_GP_GET / 4] = 3;
    r.submit(&mut s, &[0, 0, 0]).unwrap();
}

/// Zebra's first GPU kernel (xirtus/zebra 92714cc, `kernels/vulkan/dequant_q4k.comp`):
/// Q4_K blocks to f32, compiled by glslang with no optimizer, so it brings function
/// calls, local variables, if/else, `uint -> float` and `unpackHalf2x16`. The expected
/// output is Zebra's CPU reference (checked bit for bit against gguf-py).
#[test]
fn zebra_dequant_q4k_matches_the_cpu_reference() {
    let spv = sex_bobbin::spirv::words_from_bytes(include_bytes!("zebra/dequant_q4k.spv")).unwrap();
    let k = compile(&spv).unwrap();
    let input = include_bytes!("zebra/dequant_q4k.in.bin");
    let want: Vec<u32> = include_bytes!("zebra/dequant_q4k.out.bin").chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    let words: Vec<u32> = input.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    let n = want.len();
    let mut cx = Ctx::new();
    let src = cx.buffer_u32(&words);
    let dst = cx.buffer_u32(&vec![0; n]);
    let mut root = Root::default();
    root.set_buffer(0, src, input.len() as u32).unwrap();
    root.set_buffer(1, dst, (n * 4) as u32).unwrap();
    root.set_push(0, &[n as u32]).unwrap();
    cx.run(&k, &mut root, [(n as u32).div_ceil(k.local_size[0]), 1, 1]);
    let got = cx.read(dst, n);
    for i in 0..n {
        assert_eq!(got[i], want[i], "y[{i}]: {} vs {}", f32::from_bits(got[i]), f32::from_bits(want[i]));
    }
}

/// Zebra's rotary position embedding (xirtus/zebra ca56499, `kernels/vulkan/rope.comp`),
/// glslang with no optimizer: unsigned division, `?:` as if/else, sin and cos. Both pair
/// layouts against Zebra's CPU reference; MUFU is approximate, so within 1e-5.
#[test]
fn zebra_rope_matches_the_cpu_reference() {
    let spv = sex_bobbin::spirv::words_from_bytes(include_bytes!("zebra/rope.spv")).unwrap();
    let k = compile(&spv).unwrap();
    assert_eq!(k.push_bytes, 20);
    let le = |b: &[u8]| -> Vec<u32> { b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect() };
    let x = le(include_bytes!("zebra/rope.x.in.bin"));
    let freq = le(include_bytes!("zebra/rope.freq.bin"));
    let (heads, head_dim, rot, pos) = (4u32, 64u32, 64u32, 37u32);
    assert_eq!(x.len() as u32, heads * head_dim);
    for (mode, want) in [(0u32, le(include_bytes!("zebra/rope.mode0.out.bin"))), (1, le(include_bytes!("zebra/rope.mode1.out.bin")))] {
        let mut cx = Ctx::new();
        let vx = cx.buffer_u32(&x);
        let vf = cx.buffer_u32(&freq);
        let mut root = Root::default();
        root.set_buffer(0, vx, (x.len() * 4) as u32).unwrap();
        root.set_buffer(1, vf, (freq.len() * 4) as u32).unwrap();
        root.set_push(0, &[heads, head_dim, rot, pos, mode]).unwrap();
        let threads = heads * rot / 2;
        cx.run(&k, &mut root, [threads.div_ceil(k.local_size[0]), 1, 1]);
        let got = cx.read(vx, x.len());
        for i in 0..x.len() {
            let (g, w) = (f32::from_bits(got[i]), f32::from_bits(want[i]));
            assert!((g - w).abs() <= 1e-5, "mode {mode} x[{i}]: {g} vs {w}");
        }
    }
}

#[test]
fn unsigned_division_covers_the_edges() {
    // o[i] = a[i] / b[i] and o[i + 64] = a[i] % b[i], including divisors of 2^31 and up.
    let k = compile(&samples::udiv_umod()).unwrap();
    let pairs: [(u32, u32); 64] = core::array::from_fn(|i| {
        let i = i as u32;
        let a: u32 = [0, 1, 7, 100, 0xffff_ffff, 0x8000_0000, 0xfffe_0001, 12345678][(i % 8) as usize];
        let b = [1, 2, 3, 7, 0x8000_0000, 0xffff_ffff, 0x8000_0001, 65536][(i / 8) as usize];
        (a, b)
    });
    let mut cx = Ctx::new();
    let va = cx.buffer_u32(&pairs.map(|p| p.0));
    let vb = cx.buffer_u32(&pairs.map(|p| p.1));
    let vo = cx.buffer_u32(&[0; 128]);
    let mut root = Root::default();
    root.set_buffer(0, va, 256).unwrap();
    root.set_buffer(1, vb, 256).unwrap();
    root.set_buffer(2, vo, 512).unwrap();
    cx.run(&k, &mut root, [64u32.div_ceil(k.local_size[0]), 1, 1]);
    let o = cx.read(vo, 128);
    for (i, (a, b)) in pairs.iter().enumerate() {
        assert_eq!(o[i], a / b, "{a:#x} / {b:#x}");
        assert_eq!(o[i + 64], a % b, "{a:#x} % {b:#x}");
    }
}

fn words(b: &[u8]) -> Vec<u32> {
    b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
}

/// Reductions add in a different order than the CPU, and MUFU is approximate.
fn assert_close(name: &str, got: &[u32], want: &[u32]) {
    assert_eq!(got.len(), want.len());
    let mut worst = 0f32;
    for i in 0..got.len() {
        let (g, w) = (f32::from_bits(got[i]), f32::from_bits(want[i]));
        let err = (g - w).abs() / w.abs().max(1e-3);
        worst = worst.max(err);
        assert!(err <= 1e-5, "{name}[{i}]: {g} vs {w} (relative {err:e})");
    }
    println!("{name}: {} values, worst relative error {worst:e}", got.len());
}

fn zebra(k: &[u8]) -> Kernel {
    compile(&sex_bobbin::spirv::words_from_bytes(k).unwrap()).unwrap()
}

/// Zebra's RMS norm (xirtus/zebra b921c906): loops, shared memory and barrier().
#[test]
fn zebra_rms_norm_matches_the_cpu_reference() {
    let k = zebra(include_bytes!("zebra/rms_norm.spv"));
    assert_eq!((k.shared_bytes, k.barriers), (1024, 1));
    let x = words(include_bytes!("zebra/rms_norm.x.in.bin"));
    let w = words(include_bytes!("zebra/rms_norm.w.in.bin"));
    let want = words(include_bytes!("zebra/rms_norm.out.bin"));
    let mut cx = Ctx::new();
    let (vx, vw, vy) = (cx.buffer_u32(&x), cx.buffer_u32(&w), cx.buffer_u32(&vec![0; x.len()]));
    let mut root = Root::default();
    root.set_buffer(0, vx, (x.len() * 4) as u32).unwrap();
    root.set_buffer(1, vw, (w.len() * 4) as u32).unwrap();
    root.set_buffer(2, vy, (x.len() * 4) as u32).unwrap();
    root.set_push(0, &[1000, 1e-5f32.to_bits()]).unwrap();
    cx.run(&k, &mut root, [2, 1, 1]);
    assert_close("rms_norm", &cx.read(vy, x.len()), &want);
}

/// Zebra's softmax: two reductions (max, then sum) through shared memory, exp(), and
/// the row padding past `len` left untouched.
#[test]
fn zebra_softmax_matches_the_cpu_reference() {
    let k = zebra(include_bytes!("zebra/softmax.spv"));
    let s = words(include_bytes!("zebra/softmax.in.bin"));
    let want = words(include_bytes!("zebra/softmax.out.bin"));
    let mut cx = Ctx::new();
    let vs = cx.buffer_u32(&s);
    let mut root = Root::default();
    root.set_buffer(0, vs, (s.len() * 4) as u32).unwrap();
    root.set_push(0, &[700, 768]).unwrap();
    cx.run(&k, &mut root, [3, 1, 1]);
    let got = cx.read(vs, s.len());
    for row in 0..3 {
        assert_eq!(&got[row * 768 + 700..row * 768 + 768], &s[row * 768 + 700..row * 768 + 768], "row {row} padding");
    }
    assert_close("softmax", &got, &want);
}

/// Zebra's Q4_K matrix-vector product: nested loops, if/else with calls inside a loop,
/// a 32 x 4 workgroup, and subgroupAdd as a SHFL.BFLY butterfly.
#[test]
fn zebra_matvec_q4k_matches_the_cpu_reference() {
    let k = zebra(include_bytes!("zebra/matvec_q4k.spv"));
    assert_eq!(k.local_size, [32, 4, 1]);
    let w = words(include_bytes!("zebra/matvec_q4k.w.in.bin"));
    let x = words(include_bytes!("zebra/matvec_q4k.x.in.bin"));
    let want = words(include_bytes!("zebra/matvec_q4k.out.bin"));
    let mut cx = Ctx::new();
    let (vw, vx, vo) = (cx.buffer_u32(&w), cx.buffer_u32(&x), cx.buffer_u32(&[0; 8]));
    let mut root = Root::default();
    root.set_buffer(0, vw, (w.len() * 4) as u32).unwrap();
    root.set_buffer(1, vx, (x.len() * 4) as u32).unwrap();
    root.set_buffer(2, vo, 24).unwrap();
    root.set_push(0, &[512, 6]).unwrap();
    cx.run(&k, &mut root, [2, 1, 1]);
    let got = cx.read(vo, 8);
    assert_close("matvec_q4k", &got[..6], &want);
    assert_eq!(&got[6..], &[0, 0], "rows past 6 untouched");
}

#[test]
fn a_copy_under_an_if_in_a_loop_keeps_its_iteration() {
    let spv = sex_bobbin::spirv::words_from_bytes(include_bytes!("regress/pred_copy_in_loop.spv")).unwrap();
    let k = compile(&spv).unwrap();
    sex_bobbin::sched::verify(&k.code).unwrap();
    let mut cx = Ctx::new();
    let o = cx.buffer_u32(&[0u32; 32 * 4]);
    let mut root = Root::default();
    root.set_buffer(0, o, 32 * 4 * 4).unwrap();
    cx.run(&k, &mut root, [1, 1, 1]);
    let got = cx.read(o, 32 * 4);
    for g in 0..32u32 {
        assert_eq!(got[g as usize], 10 + g, "x for invocation {g}");
        for i in 0..3u32 {
            assert_eq!(got[(32 + g * 3 + i) as usize], i + 10 + g);
        }
    }
}

/// IEEE half to f32, exactly: normals, subnormals, zeros, infinities and NaNs.
fn half_bits_to_f32(h: u16) -> f32 {
    let sign = ((h >> 15) as u32) << 31;
    let exp = ((h >> 10) & 0x1f) as u32;
    let man = (h & 0x3ff) as u32;
    let bits = match (exp, man) {
        (0, 0) => sign,
        (0, m) => {
            // Subnormal: m * 2^-24, exact in f32.
            let v = (m as f32) * f32::from_bits(0x3380_0000);
            return if sign != 0 { -v } else { v };
        }
        (31, 0) => sign | 0x7f80_0000,
        (31, m) => sign | 0x7f80_0000 | (m << 13),
        (e, m) => sign | ((e + 112) << 23) | (m << 13),
    };
    f32::from_bits(bits)
}

#[test]
fn unrolled_loops_fused_math_and_halves_compute_what_the_shader_says() {
    let spv = sex_bobbin::spirv::words_from_bytes(include_bytes!("regress/unroll_fold_fuse.spv")).unwrap();
    let k = compile(&spv).unwrap();
    sex_bobbin::sched::verify(&k.code).unwrap();
    // The 4-trip counting loops are straight-line code; the 12-trip one stays a loop,
    // and so does the one whose step comes before its test.
    let bssy = k.code.iter().filter(|i| matches!(i.op, sex_bobbin::sm86::Op::Bssy { .. })).count();
    assert_eq!(bssy, 2, "the 12-trip loop and the step-before-test loop are left");
    assert!(k.code.iter().any(|i| matches!(i.op, sex_bobbin::sm86::Op::Ffma { .. })), "t * 2 + x fuses");
    assert!(k.code.iter().any(|i| matches!(i.op, sex_bobbin::sm86::Op::Hadd2F32 { .. })));

    let xs: Vec<f32> = (0..128).map(|i| (i % 7) as f32 - 3.0).chain([1.0 + 1.0 / 4096.0, 1.0 + 1.0 / 4096.0, -1.0]).collect();
    let halves = [0x3c00u16, 0x8000, 0x7c00, 0xfc00, 0x0001, 0x03ff, 0x7bff, 0x7e00];
    let hs: Vec<u32> = (0..32).map(|g| halves[g % 8] as u32 | (halves[(g + 3) % 8] as u32) << 16).collect();
    let mut cx = Ctx::new();
    let xb = cx.buffer_u32(&xs.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
    let hb = cx.buffer_u32(&hs);
    let o = cx.buffer_u32(&[0u32; 32 * 7]);
    let mut root = Root::default();
    root.set_buffer(0, xb, xs.len() as u32 * 4).unwrap();
    root.set_buffer(1, hb, 32 * 4).unwrap();
    root.set_buffer(2, o, 32 * 7 * 4).unwrap();
    cx.run(&k, &mut root, [1, 1, 1]);
    let got = cx.read(o, 32 * 7);
    // Small integers: every sum and product is exact, fused or not.
    let p = xs[128] * xs[129] + xs[130];
    assert_ne!(p, xs[128].mul_add(xs[129], xs[130]), "the test needs fusing to show");
    for g in 0..32usize {
        let x = |i: usize| xs[i];
        let s: f32 = (0..4).map(|k| x(g * 4 + k) * (k + 1) as f32).sum();
        let t = (0..4).rev().fold(0.0f32, |t, k| t * 2.0 + x(g * 4 + k));
        let u: f32 = (0..12).map(|k| x((g + k) & 127)).sum();
        let want = [s, t, u, half_bits_to_f32(halves[g % 8]), half_bits_to_f32(halves[(g + 3) % 8]), p, 4.0];
        for (n, w) in want.iter().enumerate() {
            assert_eq!(got[g * 7 + n], w.to_bits(), "invocation {g} output {n}: {} vs {w}", f32::from_bits(got[g * 7 + n]));
        }
    }
}
