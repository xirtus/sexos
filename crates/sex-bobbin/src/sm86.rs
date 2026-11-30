// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Ampere (sm_86, GA10x) machine code: 128-bit instructions, scheduling control bits,
//! and nvdisasm-style text for the same instructions.
//!
//! Field positions follow the Volta-and-later layout as Mesa's NAK documents it (MIT),
//! cross-checked against CUDA-built kernels. Every instruction this module emits is
//! disassembled by NVIDIA's own `nvdisasm` in the CI oracle gate
//! (`scripts/satin_host_gate.sh`), so a wrong bit fails CI before it ever reaches a GPU.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

/// The zero register.
pub const RZ: u8 = 255;
/// The always-true predicate.
pub const PT: u8 = 7;

/// Special registers read by S2R.
pub const SR_LANEID: u8 = 0x00;
pub const SR_TID_X: u8 = 0x21;
pub const SR_CTAID_X: u8 = 0x25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SrcR<R> {
    Reg(R),
    Imm(u32),
    /// `c[idx][off]`, byte offset, 4-aligned.
    Cbuf { idx: u8, off: u16 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmp {
    Lt = 1,
    Eq = 2,
    Le = 3,
    Gt = 4,
    Ne = 5,
    Ge = 6,
}

impl Cmp {
    fn name(self) -> &'static str {
        match self {
            Cmp::Lt => "LT",
            Cmp::Eq => "EQ",
            Cmp::Le => "LE",
            Cmp::Gt => "GT",
            Cmp::Ne => "NE",
            Cmp::Ge => "GE",
        }
    }
}

/// MUFU functions. SIN and COS take their argument in revolutions (x / 2pi).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mufu {
    Cos = 0,
    Sin = 1,
    Ex2 = 2,
    Lg2 = 3,
    Rcp = 4,
    Rsq = 5,
}

impl Mufu {
    fn name(self) -> &'static str {
        match self {
            Mufu::Cos => "COS",
            Mufu::Sin => "SIN",
            Mufu::Ex2 => "EX2",
            Mufu::Lg2 => "LG2",
            Mufu::Rcp => "RCP",
            Mufu::Rsq => "RSQ",
        }
    }
}

/// Memory access width for LDG/STG.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mem {
    B32 = 4,
    B64 = 5,
    B128 = 6,
}

impl Mem {
    pub fn words(self) -> u8 {
        match self {
            Mem::B32 => 1,
            Mem::B64 => 2,
            Mem::B128 => 4,
        }
    }
}

pub type Src = SrcR<u8>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpR<R> {
    Mov { d: R, s: SrcR<R> },
    S2r { d: R, sr: u8 },
    /// `d = a * b + c` (low 32 bits).
    Imad { d: R, a: R, b: SrcR<R>, c: R, signed: bool },
    /// `d:d+1 = a * b + c:c+1` (64-bit result).
    ImadWide { d: R, a: R, b: SrcR<R>, c: R, signed: bool },
    /// `d:d+1 = a * b + c[0x0][off]:off+4`: a buffer element's address straight from
    /// the root table, so no register pair holds the base.
    ImadWideCb { d: R, a: R, b: R, off: u16, signed: bool },
    /// `d = a + b + c`; `neg_b` subtracts b.
    Iadd3 { d: R, a: R, b: SrcR<R>, c: R, neg_b: bool },
    Lop3 { d: R, a: R, b: SrcR<R>, c: R, lut: u8 },
    /// Left: `d = a << s`. Right: `d = a >> s` (logical or arithmetic).
    Shf { d: R, a: R, s: SrcR<R>, right: bool, signed: bool },
    Fadd { d: R, a: R, b: SrcR<R>, neg_b: bool },
    Fmul { d: R, a: R, b: SrcR<R> },
    Ffma { d: R, a: R, b: SrcR<R>, c: R },
    /// `p = (a cmp b) && acc`.
    Isetp { p: u8, a: R, b: SrcR<R>, cmp: Cmp, signed: bool, acc: u8 },
    Fsetp { p: u8, a: R, b: SrcR<R>, cmp: Cmp },
    /// Multi-function unit: `d = f(s)`, about 22 bits of precision.
    Mufu { d: R, s: R, f: Mufu },
    /// `d = hi32(a * b + c:c+1)`, unsigned.
    ImadHi { d: R, a: R, b: SrcR<R>, c: R },
    /// `d = float(s)`, 32-bit integer to f32, round to nearest (fixed latency).
    I2fp { d: R, s: R, signed: bool },
    /// `d = f32(half)`: the low or high 16 bits of `s` as an IEEE half, exactly
    /// (`HADD2.F32 d, -RZ, s.H0_H0` / `.H1_H1`; fixed latency).
    Hadd2F32 { d: R, s: R, high: bool },
    /// `d = float(s)` for an unsigned s, rounded up (the division's reciprocal seed).
    I2fRp { d: R, s: R },
    /// `d = u32(s)`, truncated toward zero, denormals flushed.
    F2iU32 { d: R, s: R },
    /// `d = max(a, b)` or `min`.
    Fmnmx { d: R, a: R, b: SrcR<R>, max: bool },
    /// Butterfly shuffle across the warp: `d = a` from lane `laneid ^ lane`.
    ShflBfly { d: R, a: R, lane: u8 },
    /// Shared memory, 32-bit, byte address `addr + off`.
    Lds { d: R, addr: R, off: i32 },
    Sts { addr: R, data: R, off: i32 },
    /// `barrier()`: every thread of the workgroup, barrier 0.
    BarSync,
    /// Convergence barrier: threads that split after it reconverge at `rel` (BSYNC).
    Bssy { b: u8, rel: i64 },
    Bsync { b: u8 },
    Ldg { d: R, addr: R, off: i32, mem: Mem },
    Stg { addr: R, data: R, off: i32, mem: Mem },
    Exit,
    /// Branch, offset in bytes relative to the next instruction.
    Bra { rel: i64 },
    Nop,
}

pub type Op = OpR<u8>;

impl<R: Copy> OpR<R> {
    /// Results arrive late (memory, special registers): a scoreboard covers them.
    pub fn variable_latency(&self) -> bool {
        matches!(
            self,
            OpR::S2r { .. } | OpR::Mufu { .. } | OpR::I2fRp { .. } | OpR::F2iU32 { .. } | OpR::ShflBfly { .. } | OpR::Lds { .. } | OpR::Sts { .. } | OpR::Ldg { .. } | OpR::Stg { .. }
        )
    }
    pub fn writes_reg(&self) -> bool {
        !matches!(
            self,
            OpR::Stg { .. }
                | OpR::Sts { .. }
                | OpR::BarSync
                | OpR::Bssy { .. }
                | OpR::Bsync { .. }
                | OpR::Exit
                | OpR::Bra { .. }
                | OpR::Nop
                | OpR::Isetp { .. }
                | OpR::Fsetp { .. }
        )
    }

    /// Every register the op names: `(reg, is_def, width_in_registers)`.
    pub fn regs(&self, f: &mut dyn FnMut(R, bool, u8)) {
        let b = |s: &SrcR<R>, f: &mut dyn FnMut(R, bool, u8)| {
            if let SrcR::Reg(r) = s {
                f(*r, false, 1)
            }
        };
        match self {
            OpR::Mov { d, s } => {
                b(s, f);
                f(*d, true, 1)
            }
            OpR::S2r { d, .. } => f(*d, true, 1),
            OpR::Imad { d, a, b: x, c, .. } | OpR::Iadd3 { d, a, b: x, c, .. } | OpR::Lop3 { d, a, b: x, c, .. } | OpR::Ffma { d, a, b: x, c } => {
                f(*a, false, 1);
                b(x, f);
                f(*c, false, 1);
                f(*d, true, 1)
            }
            OpR::ImadWideCb { d, a, b, .. } => {
                f(*a, false, 1);
                f(*b, false, 1);
                f(*d, true, 2)
            }
            OpR::ImadWide { d, a, b: x, c, .. } => {
                f(*a, false, 1);
                b(x, f);
                f(*c, false, 2);
                f(*d, true, 2)
            }
            OpR::Shf { d, a, s, .. } => {
                f(*a, false, 1);
                b(s, f);
                f(*d, true, 1)
            }
            OpR::Fadd { d, a, b: x, .. } | OpR::Fmul { d, a, b: x } => {
                f(*a, false, 1);
                b(x, f);
                f(*d, true, 1)
            }
            OpR::Isetp { a, b: x, .. } | OpR::Fsetp { a, b: x, .. } => {
                f(*a, false, 1);
                b(x, f)
            }
            OpR::ImadHi { d, a, b: x, c } => {
                f(*a, false, 1);
                b(x, f);
                f(*c, false, 2);
                f(*d, true, 1)
            }
            OpR::I2fp { d, s, .. } | OpR::I2fRp { d, s } | OpR::F2iU32 { d, s } | OpR::Hadd2F32 { d, s, .. } => {
                f(*s, false, 1);
                f(*d, true, 1)
            }
            OpR::Mufu { d, s, .. } | OpR::ShflBfly { d, a: s, .. } | OpR::Lds { d, addr: s, .. } => {
                f(*s, false, 1);
                f(*d, true, 1)
            }
            OpR::Fmnmx { d, a, b: x, .. } => {
                f(*a, false, 1);
                b(x, f);
                f(*d, true, 1)
            }
            OpR::Sts { addr, data, .. } => {
                f(*addr, false, 1);
                f(*data, false, 1)
            }
            OpR::BarSync | OpR::Bssy { .. } | OpR::Bsync { .. } => {}
            OpR::Ldg { d, addr, mem, .. } => {
                f(*addr, false, 2);
                f(*d, true, mem.words())
            }
            OpR::Stg { addr, data, mem, .. } => {
                f(*addr, false, 2);
                f(*data, false, mem.words())
            }
            OpR::Exit | OpR::Bra { .. } | OpR::Nop => {}
        }
    }

    /// The same op with every register renamed.
    pub fn map<S: Copy>(self, mut f: impl FnMut(R) -> S) -> OpR<S> {
        let m = |s: SrcR<R>, f: &mut dyn FnMut(R) -> S| match s {
            SrcR::Reg(r) => SrcR::Reg(f(r)),
            SrcR::Imm(i) => SrcR::Imm(i),
            SrcR::Cbuf { idx, off } => SrcR::Cbuf { idx, off },
        };
        match self {
            OpR::Mov { d, s } => OpR::Mov { s: m(s, &mut f), d: f(d) },
            OpR::S2r { d, sr } => OpR::S2r { d: f(d), sr },
            OpR::Imad { d, a, b, c, signed } => OpR::Imad { a: f(a), b: m(b, &mut f), c: f(c), d: f(d), signed },
            OpR::ImadWide { d, a, b, c, signed } => OpR::ImadWide { a: f(a), b: m(b, &mut f), c: f(c), d: f(d), signed },
            OpR::ImadWideCb { d, a, b, off, signed } => OpR::ImadWideCb { a: f(a), b: f(b), d: f(d), off, signed },
            OpR::Iadd3 { d, a, b, c, neg_b } => OpR::Iadd3 { a: f(a), b: m(b, &mut f), c: f(c), d: f(d), neg_b },
            OpR::Lop3 { d, a, b, c, lut } => OpR::Lop3 { a: f(a), b: m(b, &mut f), c: f(c), d: f(d), lut },
            OpR::Shf { d, a, s, right, signed } => OpR::Shf { a: f(a), s: m(s, &mut f), d: f(d), right, signed },
            OpR::Fadd { d, a, b, neg_b } => OpR::Fadd { a: f(a), b: m(b, &mut f), d: f(d), neg_b },
            OpR::Fmul { d, a, b } => OpR::Fmul { a: f(a), b: m(b, &mut f), d: f(d) },
            OpR::Ffma { d, a, b, c } => OpR::Ffma { a: f(a), b: m(b, &mut f), c: f(c), d: f(d) },
            OpR::Isetp { p, a, b, cmp, signed, acc } => OpR::Isetp { p, a: f(a), b: m(b, &mut f), cmp, signed, acc },
            OpR::Mufu { d, s, f: func } => OpR::Mufu { s: f(s), d: f(d), f: func },
            OpR::ImadHi { d, a, b, c } => OpR::ImadHi { a: f(a), b: m(b, &mut f), c: f(c), d: f(d) },
            OpR::I2fp { d, s, signed } => OpR::I2fp { s: f(s), d: f(d), signed },
            OpR::Hadd2F32 { d, s, high } => OpR::Hadd2F32 { s: f(s), d: f(d), high },
            OpR::I2fRp { d, s } => OpR::I2fRp { s: f(s), d: f(d) },
            OpR::F2iU32 { d, s } => OpR::F2iU32 { s: f(s), d: f(d) },
            OpR::Fmnmx { d, a, b, max } => OpR::Fmnmx { a: f(a), b: m(b, &mut f), d: f(d), max },
            OpR::ShflBfly { d, a, lane } => OpR::ShflBfly { a: f(a), d: f(d), lane },
            OpR::Lds { d, addr, off } => OpR::Lds { addr: f(addr), d: f(d), off },
            OpR::Sts { addr, data, off } => OpR::Sts { addr: f(addr), data: f(data), off },
            OpR::BarSync => OpR::BarSync,
            OpR::Bssy { b, rel } => OpR::Bssy { b, rel },
            OpR::Bsync { b } => OpR::Bsync { b },
            OpR::Fsetp { p, a, b, cmp } => OpR::Fsetp { p, a: f(a), b: m(b, &mut f), cmp },
            OpR::Ldg { d, addr, off, mem } => OpR::Ldg { addr: f(addr), d: f(d), off, mem },
            OpR::Stg { addr, data, off, mem } => OpR::Stg { addr: f(addr), data: f(data), off, mem },
            OpR::Exit => OpR::Exit,
            OpR::Bra { rel } => OpR::Bra { rel },
            OpR::Nop => OpR::Nop,
        }
    }
}

/// Scheduling control (bits 105..126 of every instruction).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ctl {
    pub stall: u8,
    pub yield_: bool,
    /// Scoreboard set when the result is written (7 = none).
    pub wr: u8,
    /// Scoreboard set when the sources have been read (7 = none).
    pub rd: u8,
    /// Scoreboards to wait on before issuing.
    pub wait: u8,
    pub reuse: u8,
}

impl Ctl {
    pub const fn fixed(stall: u8) -> Ctl {
        Ctl { stall, yield_: true, wr: 7, rd: 7, wait: 0, reuse: 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instr {
    /// Guard predicate and whether it is negated (`@!P0`).
    pub pred: u8,
    pub pred_not: bool,
    pub op: Op,
    pub ctl: Ctl,
}

impl Instr {
    pub fn new(op: Op) -> Instr {
        Instr { pred: PT, pred_not: false, op, ctl: Ctl::fixed(15) }
    }
}

struct W(u128);

impl W {
    fn set(&mut self, lo: u32, bits: u32, v: u64) {
        let mask: u128 = (1u128 << bits) - 1;
        debug_assert!((v as u128) <= mask, "field {lo}+{bits} overflow {v:#x}");
        self.0 &= !(mask << lo);
        self.0 |= ((v as u128) & mask) << lo;
    }
    fn bit(&mut self, b: u32, on: bool) {
        self.set(b, 1, on as u64)
    }
}

/// Puts operand B (bits 32..63) and returns the opcode form (reg 1, imm 4, cbuf 5).
fn src_b(w: &mut W, s: Src) -> u64 {
    match s {
        Src::Reg(r) => {
            w.set(32, 8, r as u64);
            1
        }
        Src::Imm(i) => {
            w.set(32, 32, i as u64);
            4
        }
        Src::Cbuf { idx, off } => {
            debug_assert!(off % 4 == 0);
            w.set(38, 16, off as u64);
            w.set(54, 5, idx as u64);
            5
        }
    }
}

/// Predicate output fields that must read PT when unused, and the `!PT` carry input.
fn pt_dst(w: &mut W) {
    w.set(81, 3, PT as u64);
}
fn not_pt_src(w: &mut W, at: u32) {
    w.set(at, 3, PT as u64);
    w.bit(at + 3, true);
}

pub fn encode(i: &Instr) -> u128 {
    let mut w = W(0);
    w.set(12, 3, i.pred as u64);
    w.bit(15, i.pred_not);
    let base: u64;
    let form: u64;
    match i.op {
        Op::Mov { d, s } => {
            base = 0x002;
            w.set(16, 8, d as u64);
            form = src_b(&mut w, s);
            w.set(72, 4, 0xf);
        }
        Op::S2r { d, sr } => {
            base = 0x119;
            form = 4;
            w.set(16, 8, d as u64);
            w.set(72, 8, sr as u64);
        }
        // The c-slot constant form (3), as ptxas emits `IMAD.WIDE.U32 R2, R3, R34,
        // c[0x0][0x160]`: the constant in b's field, register b in c's.
        Op::ImadWideCb { d, a, b, off, signed } => {
            base = 0x025;
            w.set(16, 8, d as u64);
            w.set(24, 8, a as u64);
            src_b(&mut w, Src::Cbuf { idx: 0, off });
            form = 3;
            w.set(64, 8, b as u64);
            w.bit(73, signed);
            pt_dst(&mut w);
            not_pt_src(&mut w, 87);
        }
        Op::Imad { d, a, b, c, signed } | Op::ImadWide { d, a, b, c, signed } => {
            base = if matches!(i.op, Op::Imad { .. }) { 0x024 } else { 0x025 };
            w.set(16, 8, d as u64);
            w.set(24, 8, a as u64);
            form = src_b(&mut w, b);
            w.set(64, 8, c as u64);
            w.bit(73, signed);
            pt_dst(&mut w);
            not_pt_src(&mut w, 87);
        }
        Op::Iadd3 { d, a, b, c, neg_b } => {
            base = 0x010;
            w.set(16, 8, d as u64);
            w.set(24, 8, a as u64);
            form = src_b(&mut w, b);
            if !matches!(b, SrcR::Imm(_)) {
                // Bit 63 is the immediate's sign bit in the immediate form: negate the value instead.
                w.bit(63, neg_b);
            } else {
                debug_assert!(!neg_b, "negate immediates before encoding");
            }
            w.set(64, 8, c as u64);
            not_pt_src(&mut w, 77);
            pt_dst(&mut w);
            w.set(84, 3, PT as u64);
            not_pt_src(&mut w, 87);
        }
        Op::Lop3 { d, a, b, c, lut } => {
            base = 0x012;
            w.set(16, 8, d as u64);
            w.set(24, 8, a as u64);
            form = src_b(&mut w, b);
            w.set(64, 8, c as u64);
            w.set(72, 8, lut as u64);
            pt_dst(&mut w);
            not_pt_src(&mut w, 87);
        }
        Op::Shf { d, a, s, right, signed } => {
            base = 0x019;
            w.set(16, 8, d as u64);
            form = src_b(&mut w, s);
            // Funnel shift of {hi:lo}. Left takes lo = a, hi = RZ (low word);
            // right takes lo = RZ, hi = a and keeps the high word.
            if right {
                w.set(24, 8, RZ as u64);
                w.set(64, 8, a as u64);
                w.bit(80, true);
            } else {
                w.set(24, 8, a as u64);
                w.set(64, 8, RZ as u64);
            }
            w.set(73, 3, if signed { 2 } else { 3 });
            w.bit(76, right);
        }
        Op::Fadd { d, a, b, neg_b } => {
            base = 0x021;
            w.set(16, 8, d as u64);
            w.set(24, 8, a as u64);
            // FADD takes its second operand in FFMA's `c` slot, so its forms are the c-slot
            // ones: immediate 0x421 (form 2) and constant 0x621 (form 3), not the 0x8xx/0xaxx
            // the other ALU ops use; nvdisasm rejects 0x821 and 0xa21.
            form = match src_b(&mut w, b) {
                4 => 2,
                5 => 3,
                f => f,
            };
            if !matches!(b, SrcR::Imm(_)) {
                // Bit 63 is the immediate's sign bit in the immediate form: negate the value instead.
                w.bit(63, neg_b);
            } else {
                debug_assert!(!neg_b, "negate immediates before encoding");
            }
        }
        Op::Fmul { d, a, b } => {
            base = 0x020;
            w.set(16, 8, d as u64);
            w.set(24, 8, a as u64);
            form = src_b(&mut w, b);
            // Multiply scale (.D2/.M2/...): 4 = none. Zero is not a valid scale.
            w.set(84, 3, 4);
        }
        Op::Ffma { d, a, b, c } => {
            base = 0x023;
            w.set(16, 8, d as u64);
            w.set(24, 8, a as u64);
            form = src_b(&mut w, b);
            w.set(64, 8, c as u64);
        }
        Op::Isetp { p, a, b, cmp, signed, acc } => {
            base = 0x00c;
            w.set(24, 8, a as u64);
            form = src_b(&mut w, b);
            w.set(68, 3, PT as u64);
            w.bit(73, signed);
            w.set(76, 3, cmp as u64);
            w.set(81, 3, p as u64);
            w.set(84, 3, PT as u64);
            w.set(87, 3, acc as u64);
        }
        Op::ImadHi { d, a, b, c } => {
            base = 0x027;
            w.set(16, 8, d as u64);
            w.set(24, 8, a as u64);
            form = src_b(&mut w, b);
            w.set(64, 8, c as u64);
            pt_dst(&mut w);
            not_pt_src(&mut w, 87);
        }
        // Conversions, field values read off ptxas 13.5 output: source and destination
        // sizes 32-bit (bits 75..76, 84..85), rounding at 78..79, FTZ 80, signed 74.
        Op::I2fp { d, s, signed } => {
            base = 0x045;
            w.set(16, 8, d as u64);
            form = src_b(&mut w, Src::Reg(s));
            w.bit(74, signed);
            w.bit(76, true);
            w.bit(85, true);
        }
        // HADD2.F32 d, -RZ, s.Hx_Hx, as ptxas 13.5 emits it for `cvt.f32.f16`: the
        // b swizzle at 60..61 (2 = H0_H0, 3 = H1_H1); bits 72 and 78 as ptxas sets them.
        Op::Hadd2F32 { d, s, high } => {
            base = 0x030;
            w.set(16, 8, d as u64);
            w.set(24, 8, RZ as u64);
            form = src_b(&mut w, Src::Reg(s));
            w.set(60, 2, if high { 3 } else { 2 });
            w.bit(72, true);
            w.bit(78, true);
        }
        Op::I2fRp { d, s } => {
            base = 0x106;
            w.set(16, 8, d as u64);
            form = src_b(&mut w, Src::Reg(s));
            w.bit(76, true);
            w.set(78, 2, 2);
            w.bit(85, true);
        }
        Op::F2iU32 { d, s } => {
            base = 0x105;
            w.set(16, 8, d as u64);
            form = src_b(&mut w, Src::Reg(s));
            w.set(76, 2, 3);
            w.set(78, 2, 3);
            w.bit(80, true);
            w.bit(85, true);
        }
        Op::Mufu { d, s, f } => {
            base = 0x108;
            w.set(16, 8, d as u64);
            form = src_b(&mut w, Src::Reg(s));
            w.set(74, 4, f as u64);
        }
        Op::Fsetp { p, a, b, cmp } => {
            base = 0x00b;
            w.set(24, 8, a as u64);
            form = src_b(&mut w, b);
            w.set(76, 4, cmp as u64);
            w.set(81, 3, p as u64);
            w.set(84, 3, PT as u64);
            w.set(87, 3, PT as u64);
        }
        Op::Fmnmx { d, a, b, max } => {
            base = 0x009;
            w.set(16, 8, d as u64);
            w.set(24, 8, a as u64);
            form = src_b(&mut w, b);
            // The select predicate: !PT picks the larger value.
            w.set(87, 3, PT as u64);
            w.bit(90, max);
        }
        Op::ShflBfly { d, a, lane } => {
            // Immediate lane and immediate clamp (0x1f: the whole warp).
            base = 0x189;
            form = 7;
            w.set(16, 8, d as u64);
            w.set(24, 8, a as u64);
            w.set(40, 13, 0x1f);
            w.set(53, 5, lane as u64);
            w.set(58, 2, 3);
            w.set(81, 3, PT as u64);
        }
        Op::Lds { d, addr, off } => {
            base = 0x184;
            form = 4;
            w.set(16, 8, d as u64);
            w.set(24, 8, addr as u64);
            w.set(40, 24, (off as u32 & 0xff_ffff) as u64);
            w.set(73, 3, Mem::B32 as u64);
        }
        Op::Sts { addr, data, off } => {
            base = 0x188;
            form = 1;
            w.set(24, 8, addr as u64);
            w.set(32, 8, data as u64);
            w.set(40, 24, (off as u32 & 0xff_ffff) as u64);
            w.set(73, 3, Mem::B32 as u64);
        }
        Op::BarSync => {
            base = 0x11d;
            form = 5;
            w.bit(80, true);
        }
        Op::Bssy { b, rel } => {
            base = 0x145;
            form = 4;
            debug_assert!(rel % 4 == 0);
            w.set(16, 4, b as u64);
            w.set(34, 30, ((rel >> 2) as u64) & ((1u64 << 30) - 1));
            w.set(87, 3, PT as u64);
        }
        Op::Bsync { b } => {
            base = 0x141;
            form = 4;
            w.set(16, 4, b as u64);
            w.set(87, 3, PT as u64);
        }
        Op::Ldg { d, addr, off, mem } => {
            base = 0x181;
            form = 1;
            w.set(16, 8, d as u64);
            w.set(24, 8, addr as u64);
            w.set(40, 24, (off as u32 & 0xff_ffff) as u64);
            w.bit(72, true);
            w.set(73, 3, mem as u64);
            w.bit(76, true);
            w.set(81, 3, PT as u64);
            w.bit(84, true);
        }
        Op::Stg { addr, data, off, mem } => {
            base = 0x186;
            form = 1;
            w.set(24, 8, addr as u64);
            w.set(32, 8, data as u64);
            w.set(40, 24, (off as u32 & 0xff_ffff) as u64);
            w.bit(72, true);
            w.set(73, 3, mem as u64);
            w.bit(76, true);
            w.bit(84, true);
        }
        Op::Exit => {
            base = 0x14d;
            form = 4;
            w.set(87, 3, PT as u64);
        }
        Op::Bra { rel } => {
            base = 0x147;
            form = 4;
            debug_assert!(rel % 4 == 0);
            w.set(34, 48, ((rel >> 2) as u64) & ((1u64 << 48) - 1));
            w.set(87, 3, PT as u64);
        }
        Op::Nop => {
            base = 0x118;
            form = 4;
        }
    }
    w.set(0, 12, (form << 9) | base);
    let c = i.ctl;
    w.set(105, 4, c.stall as u64);
    w.bit(109, c.yield_);
    w.set(110, 3, c.wr as u64);
    w.set(113, 3, c.rd as u64);
    w.set(116, 6, c.wait as u64);
    w.set(122, 4, c.reuse as u64);
    w.0
}

/// Little-endian bytes for a list of instructions (what the GPU fetches).
pub fn assemble(code: &[Instr]) -> Vec<u8> {
    let mut out = Vec::with_capacity(code.len() * 16);
    for i in code {
        out.extend_from_slice(&encode(i).to_le_bytes());
    }
    out
}

fn reg(r: u8) -> String {
    if r == RZ { "RZ".into() } else { alloc::format!("R{r}") }
}

fn src(s: Src) -> String {
    match s {
        Src::Reg(r) => reg(r),
        Src::Imm(i) => alloc::format!("{i:#x}"),
        Src::Cbuf { idx, off } => alloc::format!("c[{idx:#x}][{off:#x}]"),
    }
}

fn fsrc(s: Src) -> String {
    match s {
        // nvdisasm prints float immediates as decimal floats.
        Src::Imm(i) => float_text(f32::from_bits(i)),
        other => src(other),
    }
}

fn float_text(f: f32) -> String {
    if f == f32::INFINITY {
        return "+INF".into();
    }
    if f == f32::NEG_INFINITY {
        return "-INF".into();
    }
    if f == (f as i32) as f32 && f.abs() < 1e7 {
        return alloc::format!("{}", f as i32);
    }
    // nvdisasm 13: 20 decimals (`%.20f`, or `%.20e` for very large or small values),
    // trailing zeros dropped: 0.15915493667125701904, 5.19229685853482762853e+33.
    let x = f as f64;
    let trim = |t: String| -> String {
        if t.contains('.') { t.trim_end_matches('0').trim_end_matches('.').into() } else { t }
    };
    if x.abs() >= 1e-4 && x.abs() < 1e16 {
        // At or above 1 it keeps 20 significant digits: 1.4426950216293334961.
        let whole = if x.abs() >= 1.0 { alloc::format!("{}", x.abs() as u64).len() } else { 0 };
        let places = 20usize.saturating_sub(whole);
        return trim(alloc::format!("{x:.places$}"));
    }
    let e = alloc::format!("{x:.20e}");
    let (m, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    alloc::format!("{}e{}{:02}", trim(m.into()), if exp < 0 { '-' } else { '+' }, exp.abs())
}

fn pred(p: u8) -> String {
    if p == PT { "PT".into() } else { alloc::format!("P{p}") }
}

fn mem_suffix(m: Mem) -> &'static str {
    match m {
        Mem::B32 => "",
        Mem::B64 => ".64",
        Mem::B128 => ".128",
    }
}

/// A 64-bit global address. nvdisasm 13 prints the A64 form as plain `[R2]` (the
/// oracle separately checks that clearing the A64 bit changes the text).
fn addr(r: u8, off: i32) -> String {
    if off == 0 {
        alloc::format!("[{}]", reg(r))
    } else if off > 0 {
        alloc::format!("[{}+{off:#x}]", reg(r))
    } else {
        alloc::format!("[{}-{:#x}]", reg(r), -off)
    }
}

/// A shared-memory address (32-bit): `[R3]`, `[R3+0x400]`, or `[0x400]` from RZ.
fn saddr(r: u8, off: i32) -> String {
    match (r == RZ, off) {
        (true, 0) => "[RZ]".into(),
        (true, o) => alloc::format!("[RZ+{o:#x}]"),
        (false, 0) => alloc::format!("[{}]", reg(r)),
        (false, o) if o > 0 => alloc::format!("[{}+{o:#x}]", reg(r)),
        (false, o) => alloc::format!("[{}-{:#x}]", reg(r), -o),
    }
}

/// IADD3 and ISETP print their 32-bit immediate as signed (`-0x5`, not `0xfffffffb`).
fn ssrc(s: Src) -> String {
    match s {
        Src::Imm(i) if (i as i32) < 0 => alloc::format!("-{:#x}", (i as i32).unsigned_abs()),
        other => src(other),
    }
}

/// nvdisasm's text for one instruction at byte address `pc` (no trailing `;`).
pub fn text(i: &Instr, pc: u64) -> String {
    let mut s = String::new();
    if i.pred != PT || i.pred_not {
        let _ = write!(s, "@{}{} ", if i.pred_not { "!" } else { "" }, pred(i.pred));
    }
    let body = match i.op {
        Op::Mov { d, s } => alloc::format!("MOV {}, {}", reg(d), src(s)),
        Op::S2r { d, sr } => {
            let name = match sr {
                0x00 => "SR_LANEID",
                0x21 => "SR_TID.X",
                0x22 => "SR_TID.Y",
                0x23 => "SR_TID.Z",
                0x25 => "SR_CTAID.X",
                0x26 => "SR_CTAID.Y",
                0x27 => "SR_CTAID.Z",
                _ => "SR_?",
            };
            alloc::format!("S2R {}, {name}", reg(d))
        }
        Op::Imad { d, a, b, c, signed } => {
            // nvdisasm names a multiply by 2^n with no addend IMAD.SHL.
            let shl = matches!(b, SrcR::Imm(k) if k.is_power_of_two() && k > 1) && c == RZ;
            alloc::format!(
                "IMAD{}{} {}, {}, {}, {}",
                if shl { ".SHL" } else { "" },
                if signed { "" } else { ".U32" },
                reg(d),
                reg(a),
                src(b),
                reg(c)
            )
        }
        Op::ImadWideCb { d, a, b, off, signed } => {
            alloc::format!("IMAD.WIDE{} {}, {}, {}, c[0x0][{:#x}]", if signed { "" } else { ".U32" }, reg(d), reg(a), reg(b), off)
        }
        Op::ImadWide { d, a, b, c, signed } => {
            alloc::format!("IMAD.WIDE{} {}, {}, {}, {}", if signed { "" } else { ".U32" }, reg(d), reg(a), src(b), reg(c))
        }
        Op::Iadd3 { d, a, b, c, neg_b } => {
            alloc::format!("IADD3 {}, {}, {}{}, {}", reg(d), reg(a), if neg_b { "-" } else { "" }, ssrc(b), reg(c))
        }
        Op::Lop3 { d, a, b, c, lut } => {
            alloc::format!("LOP3.LUT {}, {}, {}, {}, {lut:#x}, !PT", reg(d), reg(a), src(b), reg(c))
        }
        Op::Shf { d, a, s, right, signed } => {
            let ty = if signed { "S32" } else { "U32" };
            if right {
                alloc::format!("SHF.R.{ty}.HI {}, RZ, {}, {}", reg(d), src(s), reg(a))
            } else {
                alloc::format!("SHF.L.{ty} {}, {}, {}, RZ", reg(d), reg(a), src(s))
            }
        }
        Op::Fadd { d, a, b, neg_b } => {
            alloc::format!("FADD {}, {}, {}{}", reg(d), reg(a), if neg_b { "-" } else { "" }, fsrc(b))
        }
        Op::Fmul { d, a, b } => alloc::format!("FMUL {}, {}, {}", reg(d), reg(a), fsrc(b)),
        Op::Ffma { d, a, b, c } => alloc::format!("FFMA {}, {}, {}, {}", reg(d), reg(a), fsrc(b), reg(c)),
        Op::Isetp { p, a, b, cmp, signed, acc } => alloc::format!(
            "ISETP.{}{}.AND {}, PT, {}, {}, {}",
            cmp.name(),
            if signed { "" } else { ".U32" },
            pred(p),
            reg(a),
            ssrc(b),
            pred(acc)
        ),
        Op::Mufu { d, s, f } => alloc::format!("MUFU.{} {}, {}", f.name(), reg(d), reg(s)),
        Op::ImadHi { d, a, b, c } => alloc::format!("IMAD.HI.U32 {}, {}, {}, {}", reg(d), reg(a), src(b), reg(c)),
        Op::Hadd2F32 { d, s, high } => alloc::format!("HADD2.F32 {}, -RZ, {}.{}", reg(d), reg(s), if high { "H1_H1" } else { "H0_H0" }),
        Op::I2fp { d, s, signed } => alloc::format!("I2FP.F32.{} {}, {}", if signed { "S32" } else { "U32" }, reg(d), reg(s)),
        Op::I2fRp { d, s } => alloc::format!("I2F.U32.RP {}, {}", reg(d), reg(s)),
        Op::F2iU32 { d, s } => alloc::format!("F2I.FTZ.U32.TRUNC.NTZ {}, {}", reg(d), reg(s)),
        Op::Fsetp { p, a, b, cmp } => {
            alloc::format!("FSETP.{}.AND {}, PT, {}, {}, PT", cmp.name(), pred(p), reg(a), fsrc(b))
        }
        Op::Fmnmx { d, a, b, max } => {
            alloc::format!("FMNMX {}, {}, {}, {}PT", reg(d), reg(a), fsrc(b), if max { "!" } else { "" })
        }
        Op::ShflBfly { d, a, lane } => alloc::format!("SHFL.BFLY PT, {}, {}, {lane:#x}, 0x1f", reg(d), reg(a)),
        Op::Lds { d, addr: a, off } => alloc::format!("LDS {}, {}", reg(d), saddr(a, off)),
        Op::Sts { addr: a, data, off } => alloc::format!("STS {}, {}", saddr(a, off), reg(data)),
        Op::BarSync => "BAR.SYNC.DEFER_BLOCKING 0x0".into(),
        Op::Bssy { b, rel } => alloc::format!("BSSY B{b}, {:#x}", (pc as i64 + 16 + rel) as u64),
        Op::Bsync { b } => alloc::format!("BSYNC B{b}"),
        Op::Ldg { d, addr: a, off, mem } => alloc::format!("LDG.E{} {}, {}", mem_suffix(mem), reg(d), addr(a, off)),
        Op::Stg { addr: a, data, off, mem } => alloc::format!("STG.E{} {}, {}", mem_suffix(mem), addr(a, off), reg(data)),
        Op::Exit => "EXIT".into(),
        Op::Bra { rel } => alloc::format!("BRA {:#x}", (pc as i64 + 16 + rel) as u64),
        Op::Nop => "NOP".into(),
    };
    s.push_str(&body);
    s
}

/// The whole listing, one instruction per line, as the oracle gate compares it.
pub fn listing(code: &[Instr]) -> String {
    let mut out = String::new();
    for (n, i) in code.iter().enumerate() {
        out.push_str(&text(i, n as u64 * 16));
        out.push('\n');
    }
    out
}
