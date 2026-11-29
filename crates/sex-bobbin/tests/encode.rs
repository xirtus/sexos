// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Instruction words as CUDA's own compiler (ptxas, sm_86) emits them. Each line here is
//! a whole 128-bit instruction from a CUDA-built kernel, control bits included.
use sex_bobbin::sm86::{encode, Cmp, Ctl, Instr, Op, Src, PT, RZ};

fn ctl(bits: u32) -> Ctl {
    Ctl {
        stall: (bits & 0xf) as u8,
        yield_: bits >> 4 & 1 == 1,
        wr: (bits >> 5 & 7) as u8,
        rd: (bits >> 8 & 7) as u8,
        wait: (bits >> 11 & 0x3f) as u8,
        reuse: (bits >> 17 & 0xf) as u8,
    }
}

fn check(op: Op, lo: u64, hi: u64) {
    let i = Instr { pred: PT, pred_not: false, op, ctl: ctl((hi >> 41) as u32) };
    let got = encode(&i);
    let want = (hi as u128) << 64 | lo as u128;
    assert_eq!(got, want, "{op:?}\n got {:#034x}\nwant {:#034x}", got, want);
}

#[test]
fn cuda_words() {
    check(Op::Mov { d: 1, s: Src::Cbuf { idx: 0, off: 0x28 } }, 0x00000a0000017a02, 0x000fe40000000f00);
    check(Op::S2r { d: 0, sr: 0x21 }, 0x0000000000007919, 0x000e2e0000002100);
    check(Op::Iadd3 { d: 0, a: 0, b: Src::Imm(1), c: RZ, neg_b: false }, 0x0000000100007810, 0x000fe20007ffe0ff);
    check(
        Op::Isetp { p: 0, a: 0, b: Src::Cbuf { idx: 0, off: 0x160 }, cmp: Cmp::Ge, signed: true, acc: PT },
        0x0000580000007a0c,
        0x000fda0003f06270,
    );
    check(Op::ImadWide { d: 2, a: 5, b: Src::Imm(4), c: 2, signed: true }, 0x0000000405027825, 0x000fc800078e0202);
    check(Op::Fadd { d: 9, a: 4, b: Src::Reg(2), neg_b: false }, 0x0000000204097221, 0x004fca0000000000);
    check(Op::Exit, 0x000000000000794d, 0x000fea0003800000);
    check(Op::Bra { rel: -16 }, 0xfffffff000007947, 0x000fc0000383ffff);
    check(Op::Nop, 0x0000000000007918, 0x000fc00000000000);
}

#[test]
fn predicate_guard() {
    let mut i = Instr::new(Op::Exit);
    i.pred = 0;
    let w = encode(&i);
    assert_eq!(w as u64 & 0xffff, 0x094d);
    i.pred_not = true;
    assert_eq!(encode(&i) as u64 & 0xffff, 0x894d);
}

#[test]
fn fadd_immediate_uses_its_own_form() {
    // FADD R0, R0, -8388608: opcode 0x421, the float in bits 32..64 with its sign bit.
    let w = encode(&Instr::new(Op::Fadd { d: 0, a: 0, b: Src::Imm(0xcb00_0000), neg_b: false }));
    assert_eq!(w as u64 & 0xfff, 0x421);
    assert_eq!((w >> 32) as u32, 0xcb00_0000);
}

#[test]
fn float_immediates_print_like_nvdisasm() {
    use sex_bobbin::sm86::text;
    let t = |b: u32| text(&Instr::new(Op::Fmul { d: 1, a: 1, b: Src::Imm(b) }), 0);
    assert_eq!(t(0x3e22_f983), "FMUL R1, R1, 0.15915493667125701904");
    assert_eq!(t(0x7780_0000), "FMUL R1, R1, 5.19229685853482762853e+33");
    assert_eq!(t(0x4780_0000), "FMUL R1, R1, 65536");
}
