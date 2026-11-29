// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Whole compute shaders through Bobbin. Each kernel is written as SPIR-V with the
//! crate's builder (what glslang makes from the GLSL in each comment), compiled, and
//! compared with the listing we expect. When `BOBBIN_OUT` is set, the machine code and
//! the listing are written there and the CI gate disassembles them with nvdisasm.
use sex_bobbin::samples::{common, begin, end, int_mix, saxpy, udiv_umod, vector_add};
use sex_bobbin::spirv::{op, Builder, Error};
use sex_bobbin::{compile, sm86};

fn listing_body(k: &sex_bobbin::Kernel) -> String {
    // Drop the shared tail (self-branch and NOP padding).
    let n = k.code.iter().rposition(|i| matches!(i.op, sm86::Op::Exit)).unwrap() + 1;
    sm86::listing(&k.code[..n])
}

fn save(name: &str, k: &sex_bobbin::Kernel) {
    if let Ok(dir) = std::env::var("BOBBIN_OUT") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(format!("{dir}/{name}.bin"), &k.bytes).unwrap();
        std::fs::write(format!("{dir}/{name}.sass"), sm86::listing(&k.code)).unwrap();
    }
}


#[test]
fn vector_add_listing() {
    let k = compile(&vector_add()).unwrap();
    assert_eq!(k.local_size, [64, 1, 1]);
    assert_eq!(k.bindings, vec![0, 1, 2]);
    assert_eq!(k.push_bytes, 4);
    assert_eq!(k.regs, 16);
    let want = "\
MOV R0, c[0x0][0x100]
MOV R1, c[0x0][0x104]
MOV R2, c[0x0][0x108]
MOV R3, c[0x0][0x10c]
MOV R4, c[0x0][0x110]
MOV R5, c[0x0][0x114]
S2R R6, SR_TID.X
S2R R7, SR_CTAID.X
IMAD R6, R7, 0x40, R6
ISETP.GE.U32.AND P0, PT, R6, c[0x0][0x10], PT
@P0 EXIT
IMAD.WIDE.U32 R0, R6, 0x4, R0
LDG.E R0, [R0.64]
IMAD.WIDE.U32 R2, R6, 0x4, R2
LDG.E R1, [R2.64]
FADD R0, R0, R1
IMAD.WIDE.U32 R2, R6, 0x4, R4
STG.E [R2.64], R0
EXIT
";
    assert_eq!(listing_body(&k), want);
    assert_eq!(k.bytes.len() % 128, 0);
    assert_eq!(k.bytes.len(), k.code.len() * 16);
    save("vector_add", &k);
}


#[test]
fn saxpy_listing() {
    let k = compile(&saxpy()).unwrap();
    assert_eq!(k.push_bytes, 8);
    let want = "\
MOV R0, c[0x0][0x100]
MOV R1, c[0x0][0x104]
MOV R2, c[0x0][0x108]
MOV R3, c[0x0][0x10c]
S2R R4, SR_TID.X
S2R R5, SR_CTAID.X
IMAD R4, R5, 0x80, R4
ISETP.GE.U32.AND P0, PT, R4, c[0x0][0x10], PT
@P0 EXIT
IMAD.WIDE.U32 R0, R4, 0x4, R0
LDG.E R0, [R0.64]
IMAD.WIDE.U32 R6, R4, 0x4, R2
LDG.E R1, [R6.64]
FFMA R0, R0, c[0x0][0x14], R1
IMAD.WIDE.U32 R2, R4, 0x4, R2
STG.E [R2.64], R0
EXIT
";
    assert_eq!(listing_body(&k), want);
    save("saxpy", &k);
}


#[test]
fn int_mix_listing() {
    let k = compile(&int_mix()).unwrap();
    let want = "\
MOV R0, c[0x0][0x100]
MOV R1, c[0x0][0x104]
MOV R2, c[0x0][0x108]
MOV R3, c[0x0][0x10c]
S2R R4, SR_TID.X
S2R R5, SR_CTAID.X
IMAD R4, R5, 0x20, R4
IMAD.WIDE.U32 R0, R4, 0x4, R0
LDG.E R0, [R0.64]
SHF.L.U32 R1, R0, 0x3, RZ
SHF.R.U32.HI R5, RZ, 0x1, R0
LOP3.LUT R1, R1, R5, RZ, 0x3c, !PT
LOP3.LUT R1, R1, 0xff, RZ, 0xc0, !PT
IMAD R0, R0, 0x7, RZ
IADD3 R0, R0, 0xfffffffb, RZ
LOP3.LUT R0, R1, R0, RZ, 0xfc, !PT
IMAD.WIDE.U32 R2, R4, 0x4, R2
STG.E [R2.64], R0
EXIT
";
    assert_eq!(listing_body(&k), want);
    save("int_mix", &k);
}

#[test]
fn scheduling_waits_for_memory() {
    let k = compile(&vector_add()).unwrap();
    // The FADD after two loads waits on the load scoreboard; each LDG sets it.
    let ldg: Vec<_> = k.code.iter().filter(|i| matches!(i.op, sm86::Op::Ldg { .. })).collect();
    assert!(ldg.iter().all(|i| i.ctl.wr == 0 && i.ctl.rd == 1));
    let fadd = k.code.iter().position(|i| matches!(i.op, sm86::Op::Fadd { .. })).unwrap();
    assert_eq!(k.code[fadd].ctl.wait & 1, 1);
    // Fixed-latency instructions never set a scoreboard.
    assert!(k.code.iter().filter(|i| !i.op.variable_latency()).all(|i| i.ctl.wr == 7 && i.ctl.rd == 7));
}

#[test]
fn rejects_what_v1_cannot_run() {
    // No compute entry point.
    let mut b = Builder::new();
    b.head(op::CAPABILITY, &[1]);
    assert_eq!(compile(&b.finish()).err(), Some(Error::NoComputeEntry));
    // Not SPIR-V.
    assert_eq!(compile(&[1, 2, 3, 4, 5]).err(), Some(Error::BadMagic));
    // A loop (back edge to an earlier block) is stage V2.
    let mut c = common(1);
    begin(&mut c);
    let l = c.b.id();
    c.b.code(op::BRANCH, &[l]);
    c.b.code(op::LABEL, &[l]);
    assert!(matches!(compile(&end(c)), Err(Error::Shape(_))));
}

#[test]
fn refuses_member_offsets_past_the_displacement() {
    use sex_bobbin::spirv::{deco, storage};
    let mut c = common(1);
    let uint = c.uint;
    let rta = c.b.ty(op::TYPE_RUNTIME_ARRAY, &[uint]);
    c.b.deco(op::DECORATE, &[rta, deco::ARRAY_STRIDE, 4]);
    let st = c.b.ty(op::TYPE_STRUCT, &[uint, rta]);
    c.b.deco(op::DECORATE, &[st, deco::BLOCK]);
    c.b.deco(op::MEMBER_DECORATE, &[st, 0, deco::OFFSET, 0]);
    c.b.deco(op::MEMBER_DECORATE, &[st, 1, deco::OFFSET, 0x100_0000]);
    let ptr = c.b.ty(op::TYPE_POINTER, &[storage::STORAGE_BUFFER, st]);
    let var = c.b.id();
    c.b.global(op::VARIABLE, &[ptr, var, storage::STORAGE_BUFFER]);
    c.b.deco(op::DECORATE, &[var, deco::BINDING, 0]);
    let k1 = c.b.constant(uint, 1);
    begin(&mut c);
    let sb = c.ptr_sb_scalar[0];
    let c0 = c.c0;
    let p = c.b.val(op::ACCESS_CHAIN, sb, &[var, k1, c0]);
    let v = c.b.val(op::LOAD, uint, &[p]);
    c.b.code(op::STORE, &[p, v]);
    assert!(matches!(compile(&end(c)), Err(Error::Shape(_))));
}

/// Zebra's Q4_K dequant kernel as glslang emits it (no optimizer): calls, local
/// variables, if/else, `uint -> float`, `unpackHalf2x16`. Results are checked on Satin's
/// simulated GPU (`sex-satin/tests/sim.rs`); here it only has to compile, and its machine
/// code goes to the nvdisasm oracle.
#[test]
fn zebra_dequant_q4k_compiles() {
    let spv = sex_bobbin::spirv::words_from_bytes(include_bytes!("../../sex-satin/tests/zebra/dequant_q4k.spv")).unwrap();
    let k = compile(&spv).unwrap();
    assert_eq!(k.local_size, [256, 1, 1]);
    assert_eq!(k.bindings, vec![0, 1]);
    assert_eq!(k.push_bytes, 4);
    save("zebra_dequant_q4k", &k);
}

/// Zebra's RoPE kernel: unsigned division, `?:` as if/else, sin and cos (MUFU).
#[test]
fn zebra_rope_compiles() {
    let spv = sex_bobbin::spirv::words_from_bytes(include_bytes!("../../sex-satin/tests/zebra/rope.spv")).unwrap();
    let k = compile(&spv).unwrap();
    assert_eq!(k.local_size, [64, 1, 1]);
    assert_eq!(k.bindings, vec![0, 1]);
    assert_eq!(k.push_bytes, 20);
    let mufu: Vec<_> = k.code.iter().filter(|i| matches!(i.op, sm86::Op::Mufu { .. })).collect();
    assert_eq!(mufu.len(), 2);
    save("zebra_rope", &k);
}

#[test]
fn division_by_a_power_of_two_is_a_shift_and_the_rest_a_loop() {
    let k = compile(&udiv_umod()).unwrap();
    // Two divisions of 32 restoring steps each, plus the large-divisor fix-up.
    let setp = k.code.iter().filter(|i| matches!(i.op, sm86::Op::Isetp { .. })).count();
    assert_eq!(setp, 2 * (32 + 2));
    // The division's own predicates are P4..P6; the shader's conditions keep P0..P3.
    let own = k.code.iter().filter(|i| matches!(i.op, sm86::Op::Isetp { p: 4..=6, .. })).count();
    assert_eq!(own, setp);
    save("udiv_umod", &k);
}
