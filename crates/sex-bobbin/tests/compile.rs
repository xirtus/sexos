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
    // Every kernel that reaches the oracle also has provably safe control bits.
    if let Err(e) = sex_bobbin::sched::verify(&k.code) {
        panic!("{name}: unsafe schedule: {e}");
    }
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
S2R R0, SR_TID.X
S2R R1, SR_CTAID.X
IMAD R0, R1, 0x40, R0
ISETP.GE.U32.AND P0, PT, R0, c[0x0][0x10], PT
@P0 EXIT
MOV R1, 0x4
IMAD.WIDE.U32 R2, R0, R1, c[0x0][0x100]
IMAD.WIDE.U32 R4, R0, R1, c[0x0][0x108]
IMAD.WIDE.U32 R0, R0, R1, c[0x0][0x110]
LDG.E R2, [R2]
LDG.E R3, [R4]
FADD R2, R2, R3
STG.E [R0], R2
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
S2R R0, SR_TID.X
S2R R1, SR_CTAID.X
IMAD R0, R1, 0x80, R0
ISETP.GE.U32.AND P0, PT, R0, c[0x0][0x10], PT
@P0 EXIT
MOV R1, 0x4
IMAD.WIDE.U32 R2, R0, R1, c[0x0][0x100]
IMAD.WIDE.U32 R0, R0, R1, c[0x0][0x108]
LDG.E R2, [R2]
LDG.E R3, [R0]
FFMA R2, R2, c[0x0][0x14], R3
STG.E [R0], R2
EXIT
";
    assert_eq!(listing_body(&k), want);
    save("saxpy", &k);
}


#[test]
fn int_mix_listing() {
    let k = compile(&int_mix()).unwrap();
    let want = "\
S2R R0, SR_TID.X
S2R R1, SR_CTAID.X
MOV R2, 0x4
IMAD R0, R1, 0x20, R0
IMAD.WIDE.U32 R4, R0, R2, c[0x0][0x100]
IMAD.WIDE.U32 R0, R0, R2, c[0x0][0x108]
LDG.E R2, [R4]
SHF.L.U32 R3, R2, 0x3, RZ
SHF.R.U32.HI R4, RZ, 0x1, R2
IMAD R2, R2, 0x7, RZ
LOP3.LUT R3, R3, R4, RZ, 0x3c, !PT
IADD3 R2, R2, -0x5, RZ
LOP3.LUT R3, R3, 0xff, RZ, 0xc0, !PT
LOP3.LUT R2, R3, R2, RZ, 0xfc, !PT
STG.E [R0], R2
EXIT
";
    assert_eq!(listing_body(&k), want);
    save("int_mix", &k);
}

#[test]
fn scheduling_waits_for_memory() {
    let k = compile(&vector_add()).unwrap();
    // The two loads count on different scoreboards; the FADD waits on both.
    let ldg: Vec<_> = k.code.iter().filter(|i| matches!(i.op, sm86::Op::Ldg { .. })).collect();
    assert_eq!(ldg.len(), 2);
    assert_ne!(ldg[0].ctl.wr, ldg[1].ctl.wr);
    assert!(ldg.iter().all(|i| i.ctl.wr < 4 && i.ctl.rd >= 4 && i.ctl.rd < 6));
    let fadd = k.code.iter().position(|i| matches!(i.op, sm86::Op::Fadd { .. })).unwrap();
    let both = (1 << ldg[0].ctl.wr) | (1 << ldg[1].ctl.wr);
    assert_eq!(k.code[fadd].ctl.wait & both, both);
    // Fixed-latency instructions never set a scoreboard, and most issue back to back
    // instead of stalling 15 cycles each.
    assert!(k.code.iter().filter(|i| !i.op.variable_latency()).all(|i| i.ctl.wr == 7 && i.ctl.rd == 7));
    let body = k.code.iter().rposition(|i| matches!(i.op, sm86::Op::Exit)).unwrap();
    assert!(k.code[..body].iter().all(|i| i.ctl.stall <= 13));
    sex_bobbin::sched::verify(&k.code).unwrap();
}

#[test]
fn the_schedule_checker_catches_short_stalls_and_missing_waits() {
    let k = compile(&saxpy()).unwrap();
    // Find a fixed-latency result read by the very next instruction and cut the stall.
    let mut bad = k.code.clone();
    let n = (0..bad.len() - 1)
        .find(|&n| !bad[n].op.variable_latency() && bad[n].op.writes_reg() && bad[n].ctl.stall >= 4)
        .unwrap();
    bad[n].ctl.stall = 1;
    assert!(sex_bobbin::sched::verify(&bad).is_err());
    // Drop every wait mask.
    let mut bad = k.code.clone();
    for i in bad.iter_mut() {
        i.ctl.wait = 0;
    }
    assert!(sex_bobbin::sched::verify(&bad).is_err());
}

#[test]
fn rejects_what_bobbin_cannot_run() {
    // No compute entry point.
    let mut b = Builder::new();
    b.head(op::CAPABILITY, &[1]);
    assert_eq!(compile(&b.finish()).err(), Some(Error::NoComputeEntry));
    // Not SPIR-V.
    assert_eq!(compile(&[1, 2, 3, 4, 5]).err(), Some(Error::BadMagic));
    // A back edge without OpLoopMerge is not structured control flow.
    let mut c = common(1);
    begin(&mut c);
    let l = c.b.id();
    c.b.code(op::BRANCH, &[l]);
    c.b.code(op::LABEL, &[l]);
    c.b.code(op::BRANCH, &[l]);
    let after = c.b.id();
    c.b.code(op::LABEL, &[after]);
    assert!(matches!(compile(&end(c)), Err(Error::Shape(_))));
}

#[test]
fn subgroup_add_needs_every_lane_of_the_warp() {
    // `subgroupAdd(1.0)`: the butterfly reads all 32 lanes, so a 16-lane workgroup would
    // read lanes that do not exist. Bobbin refuses it instead of returning garbage.
    let add = |lx: u32| {
        let mut c = common(lx);
        let (uint, float) = (c.uint, c.float);
        let one = c.b.constant(float, 1.0f32.to_bits());
        let scope = c.b.constant(uint, 3);
        begin(&mut c);
        c.b.val(op::GROUP_NON_UNIFORM_F_ADD, float, &[scope, 0, one]);
        compile(&end(c))
    };
    assert!(matches!(add(16), Err(Error::Shape(_))));
    assert!(add(32).is_ok());
    assert!(add(64).is_ok());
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
    // COS, SIN, and the division's reciprocal.
    let mufu: Vec<_> = k.code.iter().filter(|i| matches!(i.op, sm86::Op::Mufu { .. })).collect();
    assert_eq!(mufu.len(), 3);
    save("zebra_rope", &k);
}

#[test]
fn division_by_a_power_of_two_is_a_shift_and_the_rest_a_reciprocal() {
    let k = compile(&udiv_umod()).unwrap();
    // Two divisions the way ptxas does them: a reciprocal estimate, the quotient from
    // its high word, two corrections each.
    let setp = k.code.iter().filter(|i| matches!(i.op, sm86::Op::Isetp { .. })).count();
    assert_eq!(setp, 2 * 2);
    assert_eq!(k.code.iter().filter(|i| matches!(i.op, sm86::Op::I2fRp { .. })).count(), 2);
    assert!(k.code.len() < 80, "{} instructions", k.code.len());
    // The division's own predicates are P4..P6; the shader's conditions keep P0..P3.
    let own = k.code.iter().filter(|i| matches!(i.op, sm86::Op::Isetp { p: 4..=6, .. })).count();
    assert_eq!(own, setp);
    save("udiv_umod", &k);
}

/// Zebra's V2 kernels (xirtus/zebra b921c906): loops, shared memory, barrier() and
/// subgroupAdd. Results are checked on Satin's simulated GPU; here they compile and go
/// to the nvdisasm oracle.
#[test]
fn zebra_v2_kernels_compile() {
    let k = |b: &[u8]| compile(&sex_bobbin::spirv::words_from_bytes(b).unwrap()).unwrap();
    let rms = k(include_bytes!("../../sex-satin/tests/zebra/rms_norm.spv"));
    let soft = k(include_bytes!("../../sex-satin/tests/zebra/softmax.spv"));
    let mv = k(include_bytes!("../../sex-satin/tests/zebra/matvec_q4k.spv"));
    for (name, kern, loops) in [("zebra_rms_norm", &rms, 3), ("zebra_softmax", &soft, 5), ("zebra_matvec_q4k", &mv, 1)] {
        let bssy = kern.code.iter().filter(|i| matches!(i.op, sm86::Op::Bssy { .. })).count();
        let bsync = kern.code.iter().filter(|i| matches!(i.op, sm86::Op::Bsync { .. })).count();
        assert_eq!((bssy, bsync), (loops, loops), "{name}: one convergence barrier per loop");
        save(name, kern);
    }
    assert_eq!((rms.shared_bytes, rms.barriers), (1024, 1));
    assert_eq!((mv.shared_bytes, mv.barriers), (0, 0));
    let shfl = mv.code.iter().filter(|i| matches!(i.op, sm86::Op::ShflBfly { .. })).count();
    assert_eq!(shfl, 5, "subgroupAdd over 32 lanes is five butterfly steps");
    // matvec's inner loop (k < 4) is unrolled: its eight x loads, x[xb .. xb + 8], are
    // two 16-byte loads from one address (xb is a multiple of 8).
    let quads: Vec<(u8, i32)> = mv.code.iter().filter_map(|i| match i.op { sm86::Op::Ldg { addr, off, mem: sm86::Mem::B128, .. } => Some((addr, off)), _ => None }).collect();
    assert_eq!(quads.len(), 2, "{quads:?}");
    assert_eq!(quads[0].0, quads[1].0, "one address");
    let mut offs: Vec<i32> = quads.iter().map(|q| q.1).collect();
    offs.sort();
    assert_eq!(offs, [0, 16]);
}

/// IMAD.WIDE with the buffer base as a constant operand, word for word as ptxas 13.5
/// emits `IMAD.WIDE.U32 R2, R3, R34, c[0x0][0x160]` (control bits aside).
#[test]
fn imad_wide_from_the_constant_bank_matches_ptxas() {
    let i = sm86::Instr::new(sm86::Op::ImadWideCb { d: 2, a: 3, b: 34, off: 0x160, signed: false });
    let ptxas: u128 = 0x000fcc00078e0022 << 64 | 0x0000580003027625;
    let mask = (1u128 << 105) - 1;
    assert_eq!(sm86::encode(&i) & mask, ptxas & mask, "{:#034x}", sm86::encode(&i));
}
