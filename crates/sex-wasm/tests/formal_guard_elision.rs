// SPDX-License-Identifier: GPL-3.0-only
//! Formal verification and property-based soundness proofs for `sex-wasm`:
//!
//! 1. **Peephole Optimizer Semantic Equivalence Proof**:
//!    Builds a clean reference stack-machine interpreter for `WasmIrOp`, generates
//!    500 randomized well-typed IR programs (constants, arithmetic, bitwise, shifts,
//!    locals, drops, `LocalSet`/`LocalGet` pairs, chained adds, self-cancellations,
//!    zero-annihilations, nops, and barriers), and proves:
//!    `eval(program, locals) == eval(optimize_peephole(program), locals)`
//!    for EVERY program across multiple random & boundary initial local states.
//!
//! 2. **4 GiB Guard-Page Bounds-Check Elision Soundness Proof**:
//!    Exhaustively probes boundary values (`base` in `{0, 1, 0xFFFF_FFFE, 0xFFFF_FFFF}`,
//!    `static_offset` across `0..=4 GiB + 64 KiB`, `width` in `{1, 2, 4, 8, 16}`,
//!    `memory64` true/false, guard sizes `{0, 64 KiB, 2 GiB, 4 GiB}`) and proves
//!    `classify_access` NEVER elides a bounds check if there exists ANY `base: u32`
//!    such that `(base as u64) + static_offset + width > reservation_bytes + guard_bytes`
//!    (total virtual span, which equals `reservation_bytes` when `guard_bytes == 0`),
//!    and never allows `RuntimeAccessOutcome::EscapesGuardRegion`.
//!
//! 3. **Wasm SIMD128 & Atomics Safety Proof**:
//!    Verifies `V128` lane-wise algebraic identities (commutativity, zero/identity,
//!    shift periodicity, saturation, NaN-safe canonicalization, signed-zero tie-breaking)
//!    and `AtomicWaitTable` unaligned/OOB memory rejection invariants.

use std::sync::atomic::AtomicU32;

use sex_wasm::linear_mem_guard::{
    classify_access, evaluate_access_in_region, max_elidable_static_offset, BoundsCheckReason,
    GuardPagePolicy, MemAccessPlan, RuntimeAccessOutcome, EIGHT_GIB, FOUR_GIB, WASM_PAGE_BYTES,
};
use sex_wasm::peephole_opt::{optimize_peephole, PeepholeStats, WasmIrOp};
use sex_wasm::simd_threads::{
    f32_fma, f32_sqrt, wasm_f32_max, wasm_f32_min, AtomicError, AtomicWaitTable,
    CANONICAL_F32_NAN_BITS, V128, WaitBegin, WaitResult,
};

// ============================================================================
// Deterministic PRNG (SplitMix64) for reproducible formal property proofs
// ============================================================================

#[derive(Clone, Copy)]
struct SplitMix64(u64);

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_u32(&mut self) -> u32 {
        self.next_u64() as u32
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }

    fn next_i32_interesting(&mut self) -> i32 {
        match self.next_usize(12) {
            0 => 0,
            1 => 1,
            2 => -1,
            3 => 32,
            4 => 31,
            5 => -32,
            6 => i32::MIN,
            7 => i32::MAX,
            8 => 2,
            9 => -2,
            _ => self.next_u32() as i32,
        }
    }

    fn next_i64_interesting(&mut self) -> i64 {
        match self.next_usize(10) {
            0 => 0,
            1 => 1,
            2 => -1,
            3 => i64::MIN,
            4 => i64::MAX,
            5 => 42,
            6 => -42,
            _ => self.next_u64() as i64,
        }
    }
}

// ============================================================================
// 1. Peephole Optimizer Semantic Equivalence Proof
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ValType {
    I32,
    I64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Val {
    I32(i32),
    I64(i64),
}

impl Val {
    fn as_i32(self) -> i32 {
        match self {
            Val::I32(v) => v,
            Val::I64(_) => panic!("type error in reference interpreter: expected i32, got i64"),
        }
    }

    fn as_i64(self) -> i64 {
        match self {
            Val::I64(v) => v,
            Val::I32(_) => panic!("type error in reference interpreter: expected i64, got i32"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MachineState {
    stack: Vec<Val>,
    locals: Vec<Val>,
    barriers: Vec<u32>,
}

/// Clean reference stack-machine interpreter for [`WasmIrOp`].
fn eval_wasm_ir(ops: &[WasmIrOp], init_locals: &[Val]) -> MachineState {
    use WasmIrOp::*;

    let mut stack: Vec<Val> = Vec::new();
    let mut locals = init_locals.to_vec();
    let mut barriers = Vec::new();

    for &op in ops {
        match op {
            Nop => {}
            I32Const(v) => stack.push(Val::I32(v)),
            I64Const(v) => stack.push(Val::I64(v)),
            I32Add => {
                let b = stack.pop().expect("stack underflow on I32Add rhs").as_i32();
                let a = stack.pop().expect("stack underflow on I32Add lhs").as_i32();
                stack.push(Val::I32(a.wrapping_add(b)));
            }
            I32Sub => {
                let b = stack.pop().expect("stack underflow on I32Sub rhs").as_i32();
                let a = stack.pop().expect("stack underflow on I32Sub lhs").as_i32();
                stack.push(Val::I32(a.wrapping_sub(b)));
            }
            I32Mul => {
                let b = stack.pop().expect("stack underflow on I32Mul rhs").as_i32();
                let a = stack.pop().expect("stack underflow on I32Mul lhs").as_i32();
                stack.push(Val::I32(a.wrapping_mul(b)));
            }
            I32And => {
                let b = stack.pop().expect("stack underflow on I32And rhs").as_i32();
                let a = stack.pop().expect("stack underflow on I32And lhs").as_i32();
                stack.push(Val::I32(a & b));
            }
            I32Or => {
                let b = stack.pop().expect("stack underflow on I32Or rhs").as_i32();
                let a = stack.pop().expect("stack underflow on I32Or lhs").as_i32();
                stack.push(Val::I32(a | b));
            }
            I32Xor => {
                let b = stack.pop().expect("stack underflow on I32Xor rhs").as_i32();
                let a = stack.pop().expect("stack underflow on I32Xor lhs").as_i32();
                stack.push(Val::I32(a ^ b));
            }
            I32Shl => {
                let b = stack.pop().expect("stack underflow on I32Shl rhs").as_i32();
                let a = stack.pop().expect("stack underflow on I32Shl lhs").as_i32();
                stack.push(Val::I32(a.wrapping_shl((b as u32) & 31)));
            }
            I32ShrS => {
                let b = stack.pop().expect("stack underflow on I32ShrS rhs").as_i32();
                let a = stack.pop().expect("stack underflow on I32ShrS lhs").as_i32();
                stack.push(Val::I32(a.wrapping_shr((b as u32) & 31)));
            }
            I32ShrU => {
                let b = stack.pop().expect("stack underflow on I32ShrU rhs").as_i32();
                let a = stack.pop().expect("stack underflow on I32ShrU lhs").as_i32();
                stack.push(Val::I32(((a as u32).wrapping_shr((b as u32) & 31)) as i32));
            }
            I64Add => {
                let b = stack.pop().expect("stack underflow on I64Add rhs").as_i64();
                let a = stack.pop().expect("stack underflow on I64Add lhs").as_i64();
                stack.push(Val::I64(a.wrapping_add(b)));
            }
            I64Sub => {
                let b = stack.pop().expect("stack underflow on I64Sub rhs").as_i64();
                let a = stack.pop().expect("stack underflow on I64Sub lhs").as_i64();
                stack.push(Val::I64(a.wrapping_sub(b)));
            }
            I64Mul => {
                let b = stack.pop().expect("stack underflow on I64Mul rhs").as_i64();
                let a = stack.pop().expect("stack underflow on I64Mul lhs").as_i64();
                stack.push(Val::I64(a.wrapping_mul(b)));
            }
            I64And => {
                let b = stack.pop().expect("stack underflow on I64And rhs").as_i64();
                let a = stack.pop().expect("stack underflow on I64And lhs").as_i64();
                stack.push(Val::I64(a & b));
            }
            I64Or => {
                let b = stack.pop().expect("stack underflow on I64Or rhs").as_i64();
                let a = stack.pop().expect("stack underflow on I64Or lhs").as_i64();
                stack.push(Val::I64(a | b));
            }
            I64Xor => {
                let b = stack.pop().expect("stack underflow on I64Xor rhs").as_i64();
                let a = stack.pop().expect("stack underflow on I64Xor lhs").as_i64();
                stack.push(Val::I64(a ^ b));
            }
            Drop => {
                stack.pop().expect("stack underflow on Drop");
            }
            LocalGet(i) => stack.push(locals[i as usize]),
            LocalSet(i) => {
                locals[i as usize] = stack.pop().expect("stack underflow on LocalSet");
            }
            LocalTee(i) => {
                let v = *stack.last().expect("stack underflow on LocalTee");
                locals[i as usize] = v;
            }
            LocalAddConst { local, imm } => {
                let v = locals[local as usize].as_i32();
                stack.push(Val::I32(v.wrapping_add(imm)));
            }
            LocalSubConst { local, imm } => {
                let v = locals[local as usize].as_i32();
                stack.push(Val::I32(v.wrapping_sub(imm)));
            }
            LocalMulConst { local, imm } => {
                let v = locals[local as usize].as_i32();
                stack.push(Val::I32(v.wrapping_mul(imm)));
            }
            Barrier(id) => barriers.push(id),
        }
    }

    MachineState {
        stack,
        locals,
        barriers,
    }
}

/// Locals layout for randomized well-typed IR generation:
/// indices `0..4` are `i32`, indices `4..6` are `i64`.
const NUM_I32_LOCALS: u32 = 4;
const NUM_I64_LOCALS: u32 = 2;

fn generate_random_program(rng: &mut SplitMix64, target_steps: usize) -> Vec<WasmIrOp> {
    use WasmIrOp::*;

    let mut ops = Vec::with_capacity(target_steps * 2);
    let mut ty_stack: Vec<ValType> = Vec::new();
    let mut barrier_id = 0u32;

    for _ in 0..target_steps {
        let top2 = if ty_stack.len() >= 2 {
            Some((ty_stack[ty_stack.len() - 2], ty_stack[ty_stack.len() - 1]))
        } else {
            None
        };
        let top1 = ty_stack.last().copied();

        match rng.next_usize(20) {
            // Push i32 constant
            0 | 1 => {
                ops.push(I32Const(rng.next_i32_interesting()));
                ty_stack.push(ValType::I32);
            }
            // Push i64 constant
            2 => {
                ops.push(I64Const(rng.next_i64_interesting()));
                ty_stack.push(ValType::I64);
            }
            // LocalGet (i32 or i64)
            3 | 4 => {
                if rng.next_usize(3) != 0 {
                    let idx = rng.next_usize(NUM_I32_LOCALS as usize) as u32;
                    ops.push(LocalGet(idx));
                    ty_stack.push(ValType::I32);
                } else {
                    let idx = NUM_I32_LOCALS + rng.next_usize(NUM_I64_LOCALS as usize) as u32;
                    ops.push(LocalGet(idx));
                    ty_stack.push(ValType::I64);
                }
            }
            // i32 binary op (or push operands if needed)
            5 | 6 | 7 => {
                if top2 == Some((ValType::I32, ValType::I32)) {
                    let binop = match rng.next_usize(9) {
                        0 => I32Add,
                        1 => I32Sub,
                        2 => I32Mul,
                        3 => I32And,
                        4 => I32Or,
                        5 => I32Xor,
                        6 => I32Shl,
                        7 => I32ShrS,
                        _ => I32ShrU,
                    };
                    ops.push(binop);
                    ty_stack.pop();
                } else {
                    ops.push(I32Const(rng.next_i32_interesting()));
                    ty_stack.push(ValType::I32);
                }
            }
            // i64 binary op
            8 | 9 => {
                if top2 == Some((ValType::I64, ValType::I64)) {
                    let binop = match rng.next_usize(6) {
                        0 => I64Add,
                        1 => I64Sub,
                        2 => I64Mul,
                        3 => I64And,
                        4 => I64Or,
                        _ => I64Xor,
                    };
                    ops.push(binop);
                    ty_stack.pop();
                } else {
                    ops.push(I64Const(rng.next_i64_interesting()));
                    ty_stack.push(ValType::I64);
                }
            }
            // Drop
            10 => {
                if ty_stack.pop().is_some() {
                    ops.push(Drop);
                }
            }
            // LocalSet + optional immediate LocalGet (same or different local)
            11 | 12 => {
                if let Some(ty) = ty_stack.pop() {
                    let idx = match ty {
                        ValType::I32 => rng.next_usize(NUM_I32_LOCALS as usize) as u32,
                        ValType::I64 => {
                            NUM_I32_LOCALS + rng.next_usize(NUM_I64_LOCALS as usize) as u32
                        }
                    };
                    ops.push(LocalSet(idx));
                    if rng.next_usize(2) == 0 {
                        // Matching LocalGet(idx) -> triggers LocalTee fusion
                        ops.push(LocalGet(idx));
                        ty_stack.push(ty);
                    }
                }
            }
            // LocalTee (+ optional Drop)
            13 => {
                if let Some(ty) = top1 {
                    let idx = match ty {
                        ValType::I32 => rng.next_usize(NUM_I32_LOCALS as usize) as u32,
                        ValType::I64 => {
                            NUM_I32_LOCALS + rng.next_usize(NUM_I64_LOCALS as usize) as u32
                        }
                    };
                    ops.push(LocalTee(idx));
                    if rng.next_usize(3) == 0 {
                        ops.push(Drop);
                        ty_stack.pop();
                    }
                }
            }
            // Chained constant adds on a local: (local + c1) + c2 (including c2 = -c1 cancellation)
            14 => {
                let idx = rng.next_usize(NUM_I32_LOCALS as usize) as u32;
                let c1 = rng.next_i32_interesting();
                let c2 = if rng.next_usize(3) == 0 {
                    c1.wrapping_neg()
                } else {
                    rng.next_i32_interesting()
                };
                ops.push(LocalGet(idx));
                ops.push(I32Const(c1));
                ops.push(I32Add);
                ops.push(I32Const(c2));
                ops.push(I32Add);
                ty_stack.push(ValType::I32);
            }
            // Self-cancellation motif: LocalGet(i); LocalGet(i); I32Sub | I32Xor
            15 => {
                let idx = rng.next_usize(NUM_I32_LOCALS as usize) as u32;
                ops.push(LocalGet(idx));
                ops.push(LocalGet(idx));
                ops.push(if rng.next_usize(2) == 0 { I32Sub } else { I32Xor });
                ty_stack.push(ValType::I32);
            }
            // Left-hand commutative identity/annihilation motif: Const(c); LocalGet(i); BinOp
            16 => {
                if rng.next_usize(2) == 0 {
                    let idx = rng.next_usize(NUM_I32_LOCALS as usize) as u32;
                    let c = match rng.next_usize(4) {
                        0 => 0,
                        1 => 1,
                        2 => -1,
                        _ => rng.next_i32_interesting(),
                    };
                    let op = match rng.next_usize(5) {
                        0 => I32Add,
                        1 => I32Mul,
                        2 => I32And,
                        3 => I32Or,
                        _ => I32Xor,
                    };
                    ops.push(I32Const(c));
                    ops.push(LocalGet(idx));
                    ops.push(op);
                    ty_stack.push(ValType::I32);
                } else {
                    let idx = NUM_I32_LOCALS + rng.next_usize(NUM_I64_LOCALS as usize) as u32;
                    let c = match rng.next_usize(3) {
                        0 => 0,
                        1 => 1,
                        _ => -1,
                    };
                    let op = match rng.next_usize(5) {
                        0 => I64Add,
                        1 => I64Mul,
                        2 => I64And,
                        3 => I64Or,
                        _ => I64Xor,
                    };
                    ops.push(I64Const(c));
                    ops.push(LocalGet(idx));
                    ops.push(op);
                    ty_stack.push(ValType::I64);
                }
            }
            // Zero annihilation on arbitrary stack value: x * 0 or x & 0
            17 => {
                if let Some(ty) = top1 {
                    match ty {
                        ValType::I32 => {
                            ops.push(I32Const(0));
                            ops.push(if rng.next_usize(2) == 0 { I32Mul } else { I32And });
                        }
                        ValType::I64 => {
                            ops.push(I64Const(0));
                            ops.push(if rng.next_usize(2) == 0 { I64Mul } else { I64And });
                        }
                    }
                }
            }
            // Nop
            18 => {
                ops.push(Nop);
            }
            // Control/effect barrier
            _ => {
                barrier_id = barrier_id.wrapping_add(1);
                ops.push(Barrier(barrier_id));
            }
        }
    }

    ops
}

fn generate_random_locals(rng: &mut SplitMix64) -> Vec<Val> {
    let mut locals = Vec::with_capacity((NUM_I32_LOCALS + NUM_I64_LOCALS) as usize);
    for _ in 0..NUM_I32_LOCALS {
        locals.push(Val::I32(rng.next_i32_interesting()));
    }
    for _ in 0..NUM_I64_LOCALS {
        locals.push(Val::I64(rng.next_i64_interesting()));
    }
    locals
}

#[test]
fn peephole_semantic_equivalence_500_randomized_programs() {
    let mut rng = SplitMix64::new(0x5E50_57A5_2026_1202);
    let mut total_stats = PeepholeStats::default();

    // Fixed boundary local state tested on every single program in addition to random states.
    let boundary_locals = vec![
        Val::I32(0),
        Val::I32(-1),
        Val::I32(i32::MIN),
        Val::I32(i32::MAX),
        Val::I64(i64::MIN),
        Val::I64(i64::MAX),
    ];

    for prog_idx in 0..500usize {
        let len = 8 + rng.next_usize(48);
        let program = generate_random_program(&mut rng, len);
        let optimized = optimize_peephole(&program);

        // Strict length monotonicity: peephole never expands the instruction stream.
        assert!(
            optimized.ops.len() <= program.len(),
            "program #{prog_idx}: optimizer expanded IR from {} to {}",
            program.len(),
            optimized.ops.len()
        );
        assert_eq!(optimized.stats.input_ops, program.len());
        assert_eq!(optimized.stats.output_ops, optimized.ops.len());

        // Idempotence: a second pass over the optimized stream must be a fixed point.
        let second_pass = optimize_peephole(&optimized.ops);
        assert_eq!(
            second_pass.ops, optimized.ops,
            "program #{prog_idx}: peephole optimizer is not idempotent"
        );

        // Semantic equivalence on boundary initial locals.
        let expected_boundary = eval_wasm_ir(&program, &boundary_locals);
        let actual_boundary = eval_wasm_ir(&optimized.ops, &boundary_locals);
        assert_eq!(
            expected_boundary, actual_boundary,
            "program #{prog_idx}: semantic mismatch on boundary locals\norig: {program:?}\nopt:  {:?}",
            optimized.ops
        );

        // Semantic equivalence across 4 distinct random initial local states per program.
        for state_idx in 0..4usize {
            let init_locals = generate_random_locals(&mut rng);
            let expected = eval_wasm_ir(&program, &init_locals);
            let actual = eval_wasm_ir(&optimized.ops, &init_locals);
            assert_eq!(
                expected, actual,
                "program #{prog_idx} state #{state_idx}: semantic mismatch\nlocals: {init_locals:?}\norig:   {program:?}\nopt:    {:?}",
                optimized.ops
            );
        }

        total_stats.input_ops += optimized.stats.input_ops;
        total_stats.output_ops += optimized.stats.output_ops;
        total_stats.folded_consts += optimized.stats.folded_consts;
        total_stats.identity_simplifications += optimized.stats.identity_simplifications;
        total_stats.eliminated_drops += optimized.stats.eliminated_drops;
        total_stats.fused_superops += optimized.stats.fused_superops;
        total_stats.fused_local_tees += optimized.stats.fused_local_tees;
        total_stats.eliminated_nops += optimized.stats.eliminated_nops;
    }

    // Non-vacuity check: verify every peephole rewrite family actually fired across the corpus.
    assert!(total_stats.output_ops < total_stats.input_ops);
    assert!(total_stats.folded_consts > 0, "constant folding never fired");
    assert!(
        total_stats.identity_simplifications > 0,
        "identity simplification never fired"
    );
    assert!(total_stats.eliminated_drops > 0, "drop elimination never fired");
    assert!(total_stats.fused_superops > 0, "superop fusion never fired");
    assert!(
        total_stats.fused_local_tees > 0,
        "local-tee fusion never fired"
    );
    assert!(total_stats.eliminated_nops > 0, "nop elimination never fired");
}

// ============================================================================
// 2. 4 GiB Guard-Page Bounds-Check Elision Soundness Proof
// ============================================================================

/// Builds a dense set of boundary & strided `static_offset` values covering
/// `0..=4 GiB + 64 KiB` plus `u64::MAX` overflow boundaries.
fn build_offset_probe_set(guard_size: u64) -> Vec<u64> {
    let upper = FOUR_GIB + WASM_PAGE_BYTES;
    let mut offsets = Vec::with_capacity(512);

    // Exact low offsets
    for o in 0u64..=32 {
        offsets.push(o);
    }
    // Around 64 KiB page boundary
    for delta in 0u64..=8 {
        offsets.push(WASM_PAGE_BYTES - delta);
        offsets.push(WASM_PAGE_BYTES + delta);
    }
    // Around guard_size (exact transition zone for 4 GiB reservation + guard_size)
    for delta in 0u64..=32 {
        if guard_size >= delta {
            offsets.push(guard_size - delta);
        }
        if let Some(o) = guard_size.checked_add(delta) {
            if o <= upper {
                offsets.push(o);
            }
        }
    }
    // Around 2 GiB
    let two_gib = 2u64 * 1024 * 1024 * 1024;
    for delta in 0u64..=20 {
        offsets.push(two_gib - delta);
        offsets.push(two_gib + delta);
    }
    // Around 4 GiB (u32::MAX + 1)
    for delta in 0u64..=32 {
        offsets.push(FOUR_GIB - delta);
        offsets.push(FOUR_GIB + delta);
    }
    // Around 4 GiB + 64 KiB
    for delta in 0u64..=16 {
        offsets.push(upper - delta);
    }
    // Uniform stride across 0..=4 GiB + 64 KiB (every 64 MiB)
    let mut cursor = 0u64;
    while cursor <= upper {
        offsets.push(cursor);
        cursor += 64 * 1024 * 1024;
    }
    // u64 overflow boundary
    offsets.push(u64::MAX - (u32::MAX as u64));
    offsets.push(u64::MAX - 16);
    offsets.push(u64::MAX - 1);
    offsets.push(u64::MAX);

    offsets.sort_unstable();
    offsets.dedup();
    offsets
}

#[test]
fn guard_page_elision_soundness_exhaustive_boundary_proof() {
    let bases: [u32; 6] = [0, 1, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFE, 0xFFFF_FFFF];
    let widths: [u32; 5] = [1, 2, 4, 8, 16];
    let guard_sizes: [u64; 4] = [0, WASM_PAGE_BYTES, 2u64 * 1024 * 1024 * 1024, FOUR_GIB];
    let live_mem_sizes: [u64; 4] = [0, WASM_PAGE_BYTES, 16 * 1024 * 1024, FOUR_GIB];

    for &guard_size in &guard_sizes {
        let offsets = build_offset_probe_set(guard_size);

        for memory64 in [false, true] {
            let policy = GuardPagePolicy {
                reservation_bytes: FOUR_GIB,
                guard_bytes: guard_size,
                max_memory_bytes: FOUR_GIB,
                is_memory64: memory64,
                guard_pages_enabled: true,
                zero_extend_index: true,
            };
            let total_virtual_span = policy.total_virtual_span().unwrap();
            assert_eq!(total_virtual_span, FOUR_GIB + guard_size);

            for &width in &widths {
                for &static_offset in &offsets {
                    let plan = classify_access(&policy, static_offset, width);

                    // Check whether ANY base in our boundary set (notably u32::MAX, which is
                    // the global maximum of u32) exceeds the total virtual span.
                    let mut any_base_exceeds_span = false;
                    for &base in &bases {
                        let end = (base as u64)
                            .checked_add(static_offset)
                            .and_then(|ea| ea.checked_add(width as u64));
                        if end.map_or(true, |e| e > total_virtual_span) {
                            any_base_exceeds_span = true;
                        }
                    }

                    // Core soundness theorem (contrapositive):
                    // 1. memory64 must NEVER elide bounds checks.
                    if memory64 {
                        assert_eq!(
                            plan,
                            MemAccessPlan::ExplicitBoundsCheck {
                                reason: BoundsCheckReason::Memory64,
                            },
                            "memory64 must never elide (offset={static_offset:#x}, width={width})"
                        );
                        continue;
                    }

                    // 2. If ANY base: u32 can cause (base as u64) + static_offset + width > total_virtual_span
                    //    (which equals reservation_bytes when guard_size == 0), classify_access MUST NOT elide!
                    if any_base_exceeds_span {
                        assert!(
                            plan.requires_explicit_check(),
                            "SOUNDNESS VIOLATION: elided bounds check when a base escapes span! \
                             guard={guard_size:#x}, offset={static_offset:#x}, width={width}, plan={plan:?}"
                        );
                    }

                    // 3. Conversely, whenever classify_access DOES elide, EVERY base and EVERY
                    //    valid live_memory_bytes must either land InBounds or trap cleanly in
                    //    HardwareGuardTrap — NEVER EscapesGuardRegion.
                    if let MemAccessPlan::ElidedGuardPage {
                        max_effective_end,
                        guard_headroom,
                    } = plan
                    {
                        assert_eq!(max_effective_end + guard_headroom, total_virtual_span);
                        assert!(max_effective_end <= total_virtual_span);

                        for &live_mem in &live_mem_sizes {
                            for &base in &bases {
                                let outcome = evaluate_access_in_region(
                                    &policy,
                                    live_mem,
                                    base,
                                    static_offset,
                                    width,
                                );
                                assert_ne!(
                                    outcome,
                                    RuntimeAccessOutcome::EscapesGuardRegion,
                                    "SOUNDNESS VIOLATION: elided access escaped guard region! \
                                     guard={guard_size:#x}, live_mem={live_mem:#x}, base={base:#x}, \
                                     offset={static_offset:#x}, width={width}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn guard_page_zero_guard_strict_reservation_boundary() {
    // When guard_bytes == 0, total_virtual_span == reservation_bytes == 4 GiB.
    // For any width >= 2 (e.g. 2, 4, 8, 16), even static_offset == 0 has
    // (u32::MAX as u64) + 0 + width = 4 GiB - 1 + width > 4 GiB == reservation_bytes,
    // so classify_access MUST NEVER elide!
    let zero_guard = GuardPagePolicy::with_guard_size(FOUR_GIB, 0, FOUR_GIB);
    assert_eq!(zero_guard.total_virtual_span(), Some(FOUR_GIB));

    // width == 1, offset == 0: u32::MAX + 0 + 1 == 4 GiB == reservation_bytes -> elidable with 0 headroom.
    assert_eq!(max_elidable_static_offset(&zero_guard, 1), Some(0));
    assert_eq!(
        classify_access(&zero_guard, 0, 1),
        MemAccessPlan::ElidedGuardPage {
            max_effective_end: FOUR_GIB,
            guard_headroom: 0,
        }
    );
    // width == 1, offset == 1: u32::MAX + 1 + 1 == 4 GiB + 1 > reservation_bytes -> MUST NOT elide!
    assert_eq!(
        classify_access(&zero_guard, 1, 1),
        MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::OversizedStaticOffset,
        }
    );

    // width in {2, 4, 8, 16}: no static_offset can ever be elided with 0 guard bytes.
    for width in [2u32, 4, 8, 16] {
        assert_eq!(max_elidable_static_offset(&zero_guard, width), None);
        for offset in [0u64, 1, 16, WASM_PAGE_BYTES, FOUR_GIB] {
            assert_eq!(
                classify_access(&zero_guard, offset, width),
                MemAccessPlan::ExplicitBoundsCheck {
                    reason: BoundsCheckReason::OversizedStaticOffset,
                }
            );
        }
    }
}

#[test]
fn guard_page_exact_tightness_and_policy_failure_modes() {
    let guard_sizes: [u64; 3] = [WASM_PAGE_BYTES, 2u64 * 1024 * 1024 * 1024, FOUR_GIB];

    // Exact tightness: max_elidable_static_offset(w) has guard_headroom == 0,
    // and max_elidable_static_offset(w) + 1 strictly requires ExplicitBoundsCheck.
    for &guard_size in &guard_sizes {
        let policy = GuardPagePolicy::with_guard_size(FOUR_GIB, guard_size, FOUR_GIB);
        let total = FOUR_GIB + guard_size;
        for width in [1u32, 2, 4, 8, 16] {
            let max_off = max_elidable_static_offset(&policy, width)
                .expect("policy with >= 64 KiB guard must elide widths 1..=16");
            assert_eq!(
                classify_access(&policy, max_off, width),
                MemAccessPlan::ElidedGuardPage {
                    max_effective_end: total,
                    guard_headroom: 0,
                }
            );
            assert_eq!(
                classify_access(&policy, max_off + 1, width),
                MemAccessPlan::ExplicitBoundsCheck {
                    reason: BoundsCheckReason::OversizedStaticOffset,
                }
            );
            // Confirm u32::MAX at max_off + 1 truly escapes the guard region.
            assert_eq!(
                evaluate_access_in_region(&policy, WASM_PAGE_BYTES, u32::MAX, max_off + 1, width),
                RuntimeAccessOutcome::EscapesGuardRegion
            );
        }
    }

    // Standard 4 GiB + 4 GiB span check.
    let std_policy = GuardPagePolicy::standard_4gib_plus_4gib();
    assert_eq!(std_policy.total_virtual_span(), Some(EIGHT_GIB));

    // All policy-level refusal invariants.
    assert_eq!(
        classify_access(&std_policy, 0, 0),
        MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::ZeroWidthAccess,
        }
    );

    let mut no_zext = std_policy;
    no_zext.zero_extend_index = false;
    assert_eq!(
        classify_access(&no_zext, 0, 4),
        MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::IndexWraparoundRisk,
        }
    );

    let no_guards = GuardPagePolicy::non_guard_paged(FOUR_GIB);
    assert_eq!(
        classify_access(&no_guards, 0, 1),
        MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::GuardPagesDisabled,
        }
    );

    let overflow_span = GuardPagePolicy {
        reservation_bytes: FOUR_GIB,
        guard_bytes: u64::MAX,
        max_memory_bytes: FOUR_GIB,
        is_memory64: false,
        guard_pages_enabled: true,
        zero_extend_index: true,
    };
    assert_eq!(
        classify_access(&overflow_span, 0, 4),
        MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::InsufficientReservation,
        }
    );
}

// ============================================================================
// 3. Wasm SIMD128 & Atomics Safety Proof
// ============================================================================

#[test]
fn v128_integer_and_bitwise_algebraic_identities() {
    let mut rng = SplitMix64::new(0x51AD_1280_2026_1202);
    let ones_v128 = V128::from_u128(u128::MAX);
    let i32_ones = V128::i32x4_splat(1);
    let u8_max = V128::u8x16_splat(255);
    let swizzle_identity = V128::from_u8x16([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
    let swizzle_oob = V128::from_u8x16([
        16, 17, 18, 31, 32, 64, 100, 127, 128, 129, 200, 240, 252, 253, 254, 255,
    ]);

    for _ in 0..256 {
        let a = V128::from_u128(((rng.next_u64() as u128) << 64) | (rng.next_u64() as u128));
        let b = V128::from_u128(((rng.next_u64() as u128) << 64) | (rng.next_u64() as u128));
        let m = V128::from_u128(((rng.next_u64() as u128) << 64) | (rng.next_u64() as u128));

        // v128 bitwise commutativity, identity, zero, involution, complement
        assert_eq!(a.v128_and(b), b.v128_and(a));
        assert_eq!(a.v128_or(b), b.v128_or(a));
        assert_eq!(a.v128_xor(b), b.v128_xor(a));
        assert_eq!(a.v128_and(V128::ZERO), V128::ZERO);
        assert_eq!(a.v128_and(ones_v128), a);
        assert_eq!(a.v128_or(V128::ZERO), a);
        assert_eq!(a.v128_or(ones_v128), ones_v128);
        assert_eq!(a.v128_xor(V128::ZERO), a);
        assert_eq!(a.v128_xor(a), V128::ZERO);
        assert_eq!(a.v128_not().v128_not(), a);
        assert_eq!(a.v128_and(a.v128_not()), V128::ZERO);
        assert_eq!(a.v128_or(a.v128_not()), ones_v128);

        // v128.bitselect identities
        assert_eq!(a.bitselect(b, ones_v128), a);
        assert_eq!(a.bitselect(b, V128::ZERO), b);
        assert_eq!(a.bitselect(a, m), a);
        assert_eq!(a.bitselect(b, m), b.bitselect(a, m.v128_not()));

        // i32x4 commutativity, identity, inverse, zero annihilation, mod-32 shift periodicity
        assert_eq!(a.i32x4_add(b), b.i32x4_add(a));
        assert_eq!(a.i32x4_mul(b), b.i32x4_mul(a));
        assert_eq!(a.i32x4_add(V128::ZERO), a);
        assert_eq!(a.i32x4_sub(V128::ZERO), a);
        assert_eq!(a.i32x4_sub(a), V128::ZERO);
        assert_eq!(a.i32x4_add(b).i32x4_sub(b), a);
        assert_eq!(a.i32x4_mul(i32_ones), a);
        assert_eq!(a.i32x4_mul(V128::ZERO), V128::ZERO);

        let shift = rng.next_u32() & 31;
        assert_eq!(a.i32x4_shl(0), a);
        assert_eq!(a.i32x4_shr_s(0), a);
        assert_eq!(a.i32x4_shr_u(0), a);
        assert_eq!(a.i32x4_shl(shift), a.i32x4_shl(shift + 32));
        assert_eq!(a.i32x4_shr_s(shift), a.i32x4_shr_s(shift + 32));
        assert_eq!(a.i32x4_shr_u(shift), a.i32x4_shr_u(shift + 32));

        // u8x16 commutativity, saturation, identity, swizzle
        assert_eq!(a.u8x16_add_sat(b), b.u8x16_add_sat(a));
        assert_eq!(a.u8x16_avgr(b), b.u8x16_avgr(a));
        assert_eq!(a.u8x16_add_sat(V128::ZERO), a);
        assert_eq!(a.u8x16_add_sat(u8_max), u8_max);
        assert_eq!(a.u8x16_sub_sat(V128::ZERO), a);
        assert_eq!(a.u8x16_sub_sat(a), V128::ZERO);
        assert_eq!(a.u8x16_avgr(a), a);
        assert_eq!(a.u8x16_swizzle(swizzle_identity), a);
        assert_eq!(a.u8x16_swizzle(swizzle_oob), V128::ZERO);

        // i16x8 widening multiply & Q15 commutativity + zero annihilation
        assert_eq!(a.i16x8_extmul_low_s(b), b.i16x8_extmul_low_s(a));
        assert_eq!(a.i16x8_extmul_high_s(b), b.i16x8_extmul_high_s(a));
        assert_eq!(a.i16x8_extmul_low_u(b), b.i16x8_extmul_low_u(a));
        assert_eq!(a.i16x8_extmul_high_u(b), b.i16x8_extmul_high_u(a));
        assert_eq!(a.i16x8_q15mulr_sat(b), b.i16x8_q15mulr_sat(a));
        assert_eq!(a.i16x8_extmul_low_s(V128::ZERO), V128::ZERO);
        assert_eq!(a.i16x8_extmul_high_u(V128::ZERO), V128::ZERO);
        assert_eq!(a.i16x8_q15mulr_sat(V128::ZERO), V128::ZERO);
    }

    // Q15 saturation boundary: (-32768 * -32768) saturates to i16::MAX (32767).
    let min_q15 = V128::i16x8_splat(i16::MIN);
    assert_eq!(min_q15.i16x8_q15mulr_sat(min_q15), V128::i16x8_splat(i16::MAX));
}

#[test]
fn v128_f32x4_nan_safety_signed_zero_and_commutativity() {
    let mut rng = SplitMix64::new(0xF324_5AFE_2026_1202);
    let non_canon_nans: [f32; 4] = [
        f32::from_bits(0x7fc0_1234), // positive qNaN with payload
        f32::from_bits(0xffc0_abcd), // negative qNaN with payload
        f32::from_bits(0x7f80_0001), // signaling NaN
        f32::from_bits(0xffff_ffff), // all-ones NaN
    ];
    let nan_vec = V128::from_f32x4(non_canon_nans);
    let finite_vec = V128::from_f32x4([1.5, -2.25, 0.0, 42.0]);
    let canon_nan_vec = V128::from_u32x4([CANONICAL_F32_NAN_BITS; 4]);

    // Every f32x4 op must canonicalize any NaN payload in any lane to CANONICAL_F32_NAN_BITS.
    assert_eq!(nan_vec.f32x4_add(finite_vec), canon_nan_vec);
    assert_eq!(finite_vec.f32x4_add(nan_vec), canon_nan_vec);
    assert_eq!(nan_vec.f32x4_sub(finite_vec), canon_nan_vec);
    assert_eq!(finite_vec.f32x4_sub(nan_vec), canon_nan_vec);
    assert_eq!(nan_vec.f32x4_mul(finite_vec), canon_nan_vec);
    assert_eq!(finite_vec.f32x4_mul(nan_vec), canon_nan_vec);
    assert_eq!(nan_vec.f32x4_div(finite_vec), canon_nan_vec);
    assert_eq!(finite_vec.f32x4_div(nan_vec), canon_nan_vec);
    assert_eq!(nan_vec.f32x4_min(finite_vec), canon_nan_vec);
    assert_eq!(finite_vec.f32x4_min(nan_vec), canon_nan_vec);
    assert_eq!(nan_vec.f32x4_max(finite_vec), canon_nan_vec);
    assert_eq!(finite_vec.f32x4_max(nan_vec), canon_nan_vec);
    assert_eq!(nan_vec.f32x4_sqrt(), canon_nan_vec);
    assert_eq!(nan_vec.f32x4_fma(finite_vec, finite_vec), canon_nan_vec);
    assert_eq!(finite_vec.f32x4_fma(nan_vec, finite_vec), canon_nan_vec);
    assert_eq!(finite_vec.f32x4_fma(finite_vec, nan_vec), canon_nan_vec);
    assert_eq!(nan_vec.f32x4_dot(finite_vec).to_bits(), CANONICAL_F32_NAN_BITS);

    // Signed-zero tie-breaking & sqrt sign preservation.
    assert_eq!(wasm_f32_min(0.0, -0.0).to_bits(), (-0.0f32).to_bits());
    assert_eq!(wasm_f32_min(-0.0, 0.0).to_bits(), (-0.0f32).to_bits());
    assert_eq!(wasm_f32_max(0.0, -0.0).to_bits(), 0.0f32.to_bits());
    assert_eq!(wasm_f32_max(-0.0, 0.0).to_bits(), 0.0f32.to_bits());
    assert_eq!(f32_sqrt(0.0).to_bits(), 0.0f32.to_bits());
    assert_eq!(f32_sqrt(-0.0).to_bits(), (-0.0f32).to_bits());
    assert_eq!(f32_sqrt(-0.25).to_bits(), CANONICAL_F32_NAN_BITS);

    // Randomized finite f32x4 algebraic identities & exact IEEE-754 parity.
    let neg_zero = V128::f32x4_splat(-0.0);
    let ones = V128::f32x4_splat(1.0);
    for _ in 0..256 {
        let mut fa = [0.0f32; 4];
        let mut fb = [0.0f32; 4];
        let mut fc = [0.0f32; 4];
        for lane in 0..4 {
            // Keep exponents away from inf/NaN (biased exp in 1..254) for finite lane tests.
            let mk_finite = |r: u32| -> f32 {
                let sign = r & 0x8000_0000;
                let exp = ((r >> 23) % 200 + 25) << 23;
                let mant = r & 0x007f_ffff;
                f32::from_bits(sign | exp | mant)
            };
            fa[lane] = mk_finite(rng.next_u32());
            fb[lane] = mk_finite(rng.next_u32());
            fc[lane] = mk_finite(rng.next_u32());
        }
        let va = V128::from_f32x4(fa);
        let vb = V128::from_f32x4(fb);
        let vc = V128::from_f32x4(fc);

        // Bit-exact commutativity (canonical NaN & signed-zero safe)
        assert_eq!(va.f32x4_add(vb), vb.f32x4_add(va));
        assert_eq!(va.f32x4_mul(vb), vb.f32x4_mul(va));
        assert_eq!(va.f32x4_min(vb), vb.f32x4_min(va));
        assert_eq!(va.f32x4_max(vb), vb.f32x4_max(va));
        assert_eq!(va.f32x4_dot(vb).to_bits(), vb.f32x4_dot(va).to_bits());

        // Additive (-0.0) and multiplicative (1.0) identities for finite lanes
        assert_eq!(va.f32x4_add(neg_zero), va);
        assert_eq!(va.f32x4_mul(ones), va);
        assert_eq!(va.f32x4_div(ones), va);
        assert_eq!(va.f32x4_fma(ones, neg_zero), va);

        // Exact IEEE-754 parity for sqrt and single-rounding fma
        for lane in 0..4 {
            let pos = fa[lane].abs();
            assert_eq!(f32_sqrt(pos).to_bits(), pos.sqrt().to_bits());
            let got_fma = f32_fma(fa[lane], fb[lane], fc[lane]);
            let ref_fma = fa[lane].mul_add(fb[lane], fc[lane]);
            if ref_fma.is_nan() {
                assert_eq!(got_fma.to_bits(), CANONICAL_F32_NAN_BITS);
            } else {
                assert_eq!(got_fma.to_bits(), ref_fma.to_bits());
            }
        }
        assert_eq!(
            va.f32x4_fma(vb, vc).to_u32x4(),
            [
                f32_fma(fa[0], fb[0], fc[0]).to_bits(),
                f32_fma(fa[1], fb[1], fc[1]).to_bits(),
                f32_fma(fa[2], fb[2], fc[2]).to_bits(),
                f32_fma(fa[3], fb[3], fc[3]).to_bits(),
            ]
        );
    }
}

#[test]
fn atomic_wait_table_unaligned_and_oob_rejection_safety() {
    let table = AtomicWaitTable::new();

    // 1. Empty memory: all aligned addresses are OOB; all unaligned addresses are Unaligned.
    let empty: [AtomicU32; 0] = [];
    for addr in [0u32, 4, 8, 64, 0xFFFF_FFFC] {
        assert_eq!(
            table.wait32_in_memory(&empty, addr, 0, 0, || 0),
            Err(AtomicError::OutOfBounds)
        );
        assert_eq!(
            table.notify_in_memory(&empty, addr, 1),
            Err(AtomicError::OutOfBounds)
        );
    }
    for addr in [1u32, 2, 3, 5, 0xFFFF_FFFD, 0xFFFF_FFFE, 0xFFFF_FFFF] {
        assert_eq!(
            table.wait32_in_memory(&empty, addr, 0, 0, || 0),
            Err(AtomicError::Unaligned)
        );
        assert_eq!(
            table.notify_in_memory(&empty, addr, 1),
            Err(AtomicError::Unaligned)
        );
    }
    assert_eq!(table.total_waiters(), 0);

    // 2. 16-word (64-byte) shared linear memory: exhaustively probe every byte offset 0..=128
    //    plus u32::MAX boundary addresses.
    let mem: Vec<AtomicU32> = (0..16).map(AtomicU32::new).collect();
    let mem_bytes = (mem.len() * 4) as u32;

    for addr in 0u32..=128 {
        if (addr & 3) != 0 {
            assert_eq!(
                table.wait32_in_memory(&mem, addr, 0, 0, || 0),
                Err(AtomicError::Unaligned),
                "unaligned addr {addr} must be rejected by wait32_in_memory"
            );
            assert_eq!(
                table.notify_in_memory(&mem, addr, 1),
                Err(AtomicError::Unaligned),
                "unaligned addr {addr} must be rejected by notify_in_memory"
            );
        } else if addr >= mem_bytes {
            assert_eq!(
                table.wait32_in_memory(&mem, addr, 0, 0, || 0),
                Err(AtomicError::OutOfBounds),
                "OOB aligned addr {addr} must be rejected by wait32_in_memory"
            );
            assert_eq!(
                table.notify_in_memory(&mem, addr, 1),
                Err(AtomicError::OutOfBounds),
                "OOB aligned addr {addr} must be rejected by notify_in_memory"
            );
        } else {
            let word_idx = (addr >> 2) as i32;
            assert_eq!(
                table.wait32_in_memory(&mem, addr, word_idx + 1, -1, || 0),
                Ok(WaitResult::NotEqual)
            );
            assert_eq!(
                table.wait32_in_memory(&mem, addr, word_idx, 0, || 0),
                Ok(WaitResult::TimedOut)
            );
            assert_eq!(table.notify_in_memory(&mem, addr, 1), Ok(0));
        }
    }

    // High u32 boundary wraparound safety (addr = 0xFFFF_FFFC..=0xFFFF_FFFF)
    assert_eq!(
        table.wait32_in_memory(&mem, 0xFFFF_FFFC, 0, 0, || 0),
        Err(AtomicError::OutOfBounds)
    );
    assert_eq!(
        table.notify_in_memory(&mem, 0xFFFF_FFFC, 1),
        Err(AtomicError::OutOfBounds)
    );
    for unaligned_high in [0xFFFF_FFFDu32, 0xFFFF_FFFE, 0xFFFF_FFFF] {
        assert_eq!(
            table.wait32_in_memory(&mem, unaligned_high, 0, 0, || 0),
            Err(AtomicError::Unaligned)
        );
        assert_eq!(
            table.notify_in_memory(&mem, unaligned_high, 1),
            Err(AtomicError::Unaligned)
        );
    }

    // 3. Verify rejected calls never corrupt active FIFO waiters at valid addresses.
    let token = match table.begin_wait32(16, 4, 4, -1, 0) {
        WaitBegin::Waiting(t) => t,
        other => panic!("expected Waiting, got {other:?}"),
    };
    assert_eq!(table.waiter_count(16), 1);
    assert_eq!(table.notify_in_memory(&mem, 17, 1), Err(AtomicError::Unaligned));
    assert_eq!(table.notify_in_memory(&mem, 64, 1), Err(AtomicError::OutOfBounds));
    assert_eq!(table.poll_wait(&token, 0), None);
    assert_eq!(table.notify_in_memory(&mem, 16, 1), Ok(1));
    assert_eq!(table.poll_wait(&token, 0), Some(WaitResult::Ok));
    assert_eq!(table.total_waiters(), 0);
}
