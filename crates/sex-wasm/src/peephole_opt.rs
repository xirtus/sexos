// SPDX-License-Identifier: GPL-3.0-only
//! Linear-time single-pass Wasm Tier-1 IR peephole optimizer (`#![no_std]` + `alloc`).
//!
//! Performs bounded tail-window reductions on a streaming output buffer so every
//! successful rewrite strictly shrinks the emitted IR length (guaranteeing strict
//! $O(N)$ time complexity across an $N$-instruction stream):
//! - **Constant folding**: `Const + Const + BinOp -> Const` (wrapping Wasm i32/i64 arithmetic,
//!   bitwise ops, and mod-32 shifts) with automatic cascading.
//! - **Identity & annihilation rules**: `x + 0 -> x`, `x - 0 -> x`, `x * 1 -> x`, `x * 0 -> 0`,
//!   `x & -1 -> x`, `x & 0 -> 0`, `x | 0 -> x`, `x ^ 0 -> x`, `x << 0 -> x`, `x - x -> 0`,
//!   `x ^ x -> 0`.
//! - **Dead-stack elimination**: `Const; Drop -> nop`, `LocalGet; Drop -> nop`,
//!   pure superinstruction `+ Drop -> nop`, and `LocalTee(i); Drop -> LocalSet(i)`.
//! - **Local-tee fusion**: `LocalSet(i); LocalGet(i) -> LocalTee(i)`.
//! - **Superinstruction fusion**: `LocalGet(i); I32Const(c); I32Add -> LocalAddConst { local: i, imm: c }`
//!   (plus `LocalSubConst`, `LocalMulConst`, and chained constant-offset folding).

use alloc::vec::Vec;

/// Tier-1 Wasm stack-machine IR instruction supported by the peephole optimizer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WasmIrOp {
    Nop,
    I32Const(i32),
    I64Const(i64),
    I32Add,
    I32Sub,
    I32Mul,
    I32And,
    I32Or,
    I32Xor,
    I32Shl,
    I32ShrS,
    I32ShrU,
    I64Add,
    I64Sub,
    I64Mul,
    I64And,
    I64Or,
    I64Xor,
    Drop,
    LocalGet(u32),
    LocalSet(u32),
    LocalTee(u32),
    /// Fused superinstruction: pushes `locals[local].wrapping_add(imm)`.
    LocalAddConst { local: u32, imm: i32 },
    /// Fused superinstruction: pushes `locals[local].wrapping_sub(imm)`.
    LocalSubConst { local: u32, imm: i32 },
    /// Fused superinstruction: pushes `locals[local].wrapping_mul(imm)`.
    LocalMulConst { local: u32, imm: i32 },
    /// Control-flow or side-effect barrier (e.g. call, branch target, memory op).
    /// Prevents peephole rules from folding across basic-block or effect boundaries.
    Barrier(u32),
}

impl WasmIrOp {
    /// Returns `true` if the op is a pure, trap-free, zero-input, single-output push.
    ///
    /// Such ops can be safely elided when immediately followed by `Drop` or absorbed
    /// into a zero-annihilating operand (`x * 0 -> 0`, `x & 0 -> 0`).
    #[inline]
    pub const fn is_pure_single_push(self) -> bool {
        matches!(
            self,
            Self::I32Const(_)
                | Self::I64Const(_)
                | Self::LocalGet(_)
                | Self::LocalAddConst { .. }
                | Self::LocalSubConst { .. }
                | Self::LocalMulConst { .. }
        )
    }
}

/// Counters recorded during a single-pass [`optimize_peephole`] run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PeepholeStats {
    pub input_ops: usize,
    pub output_ops: usize,
    pub folded_consts: usize,
    pub identity_simplifications: usize,
    pub eliminated_drops: usize,
    pub fused_superops: usize,
    pub fused_local_tees: usize,
    pub eliminated_nops: usize,
}

/// Output of [`optimize_peephole`]: optimized IR stream and rewrite counters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeepholeResult {
    pub ops: Vec<WasmIrOp>,
    pub stats: PeepholeStats,
}

/// Runs the linear-time single-pass peephole optimizer over `input`.
pub fn optimize_peephole(input: &[WasmIrOp]) -> PeepholeResult {
    let mut out = Vec::with_capacity(input.len());
    let mut stats = PeepholeStats {
        input_ops: input.len(),
        ..PeepholeStats::default()
    };

    for &op in input {
        if op == WasmIrOp::Nop {
            stats.eliminated_nops += 1;
            continue;
        }
        out.push(op);
        while reduce_tail(&mut out, &mut stats) {}
    }

    stats.output_ops = out.len();
    PeepholeResult { ops: out, stats }
}

/// Attempts one tail-window reduction on `out`.
///
/// Invariant: every `true` return strictly reduces `out.len()` by at least 1,
/// guaranteeing total reduction steps across the whole pass are `< input.len()`.
fn reduce_tail(out: &mut Vec<WasmIrOp>, stats: &mut PeepholeStats) -> bool {
    use WasmIrOp::*;

    let len = out.len();
    if len < 2 {
        return false;
    }

    // 1. Dead-stack elimination on `Drop`.
    if out[len - 1] == Drop {
        match out[len - 2] {
            op if op.is_pure_single_push() => {
                out.truncate(len - 2);
                stats.eliminated_drops += 1;
                return true;
            }
            LocalTee(idx) => {
                out.truncate(len - 2);
                out.push(LocalSet(idx));
                stats.eliminated_drops += 1;
                return true;
            }
            _ => return false,
        }
    }

    // 2. `LocalSet(i); LocalGet(i) -> LocalTee(i)` fusion.
    if let (LocalSet(a), LocalGet(b)) = (out[len - 2], out[len - 1]) {
        if a == b {
            out.truncate(len - 2);
            out.push(LocalTee(a));
            stats.fused_local_tees += 1;
            stats.fused_superops += 1;
            return true;
        }
    }

    // 3. Binary constant folding (`Const; Const; BinOp -> Const`).
    if len >= 3 {
        if let (I32Const(a), I32Const(b), op) = (out[len - 3], out[len - 2], out[len - 1]) {
            if let Some(folded) = fold_i32_binop(a, b, op) {
                out.truncate(len - 3);
                out.push(I32Const(folded));
                stats.folded_consts += 1;
                return true;
            }
        }
        if let (I64Const(a), I64Const(b), op) = (out[len - 3], out[len - 2], out[len - 1]) {
            if let Some(folded) = fold_i64_binop(a, b, op) {
                out.truncate(len - 3);
                out.push(I64Const(folded));
                stats.folded_consts += 1;
                return true;
            }
        }
    }

    // 4. Right-hand algebraic identities (`x + 0 -> x`, `x * 1 -> x`, `x << 0 -> x`, etc.).
    match (out[len - 2], out[len - 1]) {
        (I32Const(0), I32Add | I32Sub | I32Or | I32Xor)
        | (I32Const(1), I32Mul)
        | (I32Const(-1), I32And)
        | (I64Const(0), I64Add | I64Sub | I64Or | I64Xor)
        | (I64Const(1), I64Mul)
        | (I64Const(-1), I64And) => {
            out.truncate(len - 2);
            stats.identity_simplifications += 1;
            stats.folded_consts += 1;
            return true;
        }
        (I32Const(shift), I32Shl | I32ShrS | I32ShrU) if ((shift as u32) & 31) == 0 => {
            out.truncate(len - 2);
            stats.identity_simplifications += 1;
            stats.folded_consts += 1;
            return true;
        }
        // Right-hand zero annihilation (`x * 0 -> 0`, `x & 0 -> 0`).
        (I32Const(0), I32Mul | I32And) => {
            return simplify_zero_annihilation(out, stats, I32Const(0));
        }
        (I64Const(0), I64Mul | I64And) => {
            return simplify_zero_annihilation(out, stats, I64Const(0));
        }
        _ => {}
    }

    // 5. Three-op patterns: left-hand commutative identities, self-cancellation,
    //    and superinstruction fusion.
    if len >= 3 {
        match (out[len - 3], out[len - 2], out[len - 1]) {
            // Left-hand commutative identity on `LocalGet(i)`.
            (I32Const(0), LocalGet(i), I32Add | I32Or | I32Xor)
            | (I32Const(1), LocalGet(i), I32Mul)
            | (I32Const(-1), LocalGet(i), I32And) => {
                out.truncate(len - 3);
                out.push(LocalGet(i));
                stats.identity_simplifications += 1;
                stats.folded_consts += 1;
                return true;
            }
            (I32Const(0), LocalGet(_), I32Mul | I32And) => {
                out.truncate(len - 3);
                out.push(I32Const(0));
                stats.identity_simplifications += 1;
                stats.folded_consts += 1;
                return true;
            }
            (I64Const(0), LocalGet(i), I64Add | I64Or | I64Xor)
            | (I64Const(1), LocalGet(i), I64Mul)
            | (I64Const(-1), LocalGet(i), I64And) => {
                out.truncate(len - 3);
                out.push(LocalGet(i));
                stats.identity_simplifications += 1;
                stats.folded_consts += 1;
                return true;
            }
            (I64Const(0), LocalGet(_), I64Mul | I64And) => {
                out.truncate(len - 3);
                out.push(I64Const(0));
                stats.identity_simplifications += 1;
                stats.folded_consts += 1;
                return true;
            }
            // Self-cancellation: `LocalGet(i); LocalGet(i); I32Sub | I32Xor -> I32Const(0)`.
            (LocalGet(a), LocalGet(b), I32Sub | I32Xor) if a == b => {
                out.truncate(len - 3);
                out.push(I32Const(0));
                stats.identity_simplifications += 1;
                stats.folded_consts += 1;
                return true;
            }
            // Superinstruction fusion: `LocalGet(i); I32Const(c); I32Add -> LocalAddConst(i, c)`.
            (LocalGet(local), I32Const(imm), I32Add)
            | (I32Const(imm), LocalGet(local), I32Add) => {
                out.truncate(len - 3);
                out.push(LocalAddConst { local, imm });
                stats.fused_superops += 1;
                return true;
            }
            // Superinstruction fusion: `LocalGet(i); I32Const(c); I32Sub -> LocalSubConst(i, c)`.
            (LocalGet(local), I32Const(imm), I32Sub) => {
                out.truncate(len - 3);
                out.push(LocalSubConst { local, imm });
                stats.fused_superops += 1;
                return true;
            }
            // Superinstruction fusion: `LocalGet(i); I32Const(c); I32Mul -> LocalMulConst(i, c)`.
            (LocalGet(local), I32Const(imm), I32Mul)
            | (I32Const(imm), LocalGet(local), I32Mul) => {
                out.truncate(len - 3);
                out.push(LocalMulConst { local, imm });
                stats.fused_superops += 1;
                return true;
            }
            // Chained constant add on fused superinstruction:
            // `LocalAddConst(i, c1); I32Const(c2); I32Add -> LocalAddConst(i, c1 + c2)` (or `LocalGet(i)` if 0).
            (LocalAddConst { local, imm: c1 }, I32Const(c2), I32Add) => {
                out.truncate(len - 3);
                let sum = c1.wrapping_add(c2);
                if sum == 0 {
                    out.push(LocalGet(local));
                    stats.identity_simplifications += 1;
                } else {
                    out.push(LocalAddConst { local, imm: sum });
                    stats.fused_superops += 1;
                }
                stats.folded_consts += 1;
                return true;
            }
            _ => {}
        }
    }

    false
}

/// Simplifies `[..., x, Const(0), Mul|And]` while preserving exact stack balance.
fn simplify_zero_annihilation(
    out: &mut Vec<WasmIrOp>,
    stats: &mut PeepholeStats,
    zero_op: WasmIrOp,
) -> bool {
    let len = out.len();
    if len >= 3 {
        match out[len - 3] {
            op if op.is_pure_single_push() => {
                out.truncate(len - 3);
                out.push(zero_op);
                stats.identity_simplifications += 1;
                stats.folded_consts += 1;
                return true;
            }
            WasmIrOp::LocalTee(idx) => {
                out.truncate(len - 3);
                out.push(WasmIrOp::LocalSet(idx));
                out.push(zero_op);
                stats.identity_simplifications += 1;
                stats.folded_consts += 1;
                stats.eliminated_drops += 1;
                return true;
            }
            _ => {}
        }
    }
    // Non-pure producer on stack: replace `Const(0); Mul|And` with `Drop; Const(0)`.
    // Returns `false` because `out.len()` is unchanged and `Drop` cannot cancel a non-pure op.
    out.truncate(len - 2);
    out.push(WasmIrOp::Drop);
    out.push(zero_op);
    stats.identity_simplifications += 1;
    stats.folded_consts += 1;
    false
}

#[inline]
fn fold_i32_binop(a: i32, b: i32, op: WasmIrOp) -> Option<i32> {
    use WasmIrOp::*;
    Some(match op {
        I32Add => a.wrapping_add(b),
        I32Sub => a.wrapping_sub(b),
        I32Mul => a.wrapping_mul(b),
        I32And => a & b,
        I32Or => a | b,
        I32Xor => a ^ b,
        I32Shl => a.wrapping_shl((b as u32) & 31),
        I32ShrS => a.wrapping_shr((b as u32) & 31),
        I32ShrU => ((a as u32).wrapping_shr((b as u32) & 31)) as i32,
        _ => return None,
    })
}

#[inline]
fn fold_i64_binop(a: i64, b: i64, op: WasmIrOp) -> Option<i64> {
    use WasmIrOp::*;
    Some(match op {
        I64Add => a.wrapping_add(b),
        I64Sub => a.wrapping_sub(b),
        I64Mul => a.wrapping_mul(b),
        I64And => a & b,
        I64Or => a | b,
        I64Xor => a ^ b,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Val {
        I32(i32),
        I64(i64),
    }

    impl Val {
        fn as_i32(self) -> i32 {
            match self {
                Val::I32(v) => v,
                Val::I64(_) => panic!("expected i32 on stack"),
            }
        }
        fn as_i64(self) -> i64 {
            match self {
                Val::I64(v) => v,
                Val::I32(_) => panic!("expected i64 on stack"),
            }
        }
    }

    /// Reference stack-machine interpreter used to prove semantic equivalence
    /// between unoptimized and peephole-optimized IR sequences.
    fn eval_ir(ops: &[WasmIrOp], init_locals: &[Val]) -> (Vec<Val>, Vec<Val>, Vec<u32>) {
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
                    let b = stack.pop().unwrap().as_i32();
                    let a = stack.pop().unwrap().as_i32();
                    stack.push(Val::I32(a.wrapping_add(b)));
                }
                I32Sub => {
                    let b = stack.pop().unwrap().as_i32();
                    let a = stack.pop().unwrap().as_i32();
                    stack.push(Val::I32(a.wrapping_sub(b)));
                }
                I32Mul => {
                    let b = stack.pop().unwrap().as_i32();
                    let a = stack.pop().unwrap().as_i32();
                    stack.push(Val::I32(a.wrapping_mul(b)));
                }
                I32And => {
                    let b = stack.pop().unwrap().as_i32();
                    let a = stack.pop().unwrap().as_i32();
                    stack.push(Val::I32(a & b));
                }
                I32Or => {
                    let b = stack.pop().unwrap().as_i32();
                    let a = stack.pop().unwrap().as_i32();
                    stack.push(Val::I32(a | b));
                }
                I32Xor => {
                    let b = stack.pop().unwrap().as_i32();
                    let a = stack.pop().unwrap().as_i32();
                    stack.push(Val::I32(a ^ b));
                }
                I32Shl => {
                    let b = stack.pop().unwrap().as_i32();
                    let a = stack.pop().unwrap().as_i32();
                    stack.push(Val::I32(a.wrapping_shl((b as u32) & 31)));
                }
                I32ShrS => {
                    let b = stack.pop().unwrap().as_i32();
                    let a = stack.pop().unwrap().as_i32();
                    stack.push(Val::I32(a.wrapping_shr((b as u32) & 31)));
                }
                I32ShrU => {
                    let b = stack.pop().unwrap().as_i32();
                    let a = stack.pop().unwrap().as_i32();
                    stack.push(Val::I32(((a as u32).wrapping_shr((b as u32) & 31)) as i32));
                }
                I64Add => {
                    let b = stack.pop().unwrap().as_i64();
                    let a = stack.pop().unwrap().as_i64();
                    stack.push(Val::I64(a.wrapping_add(b)));
                }
                I64Sub => {
                    let b = stack.pop().unwrap().as_i64();
                    let a = stack.pop().unwrap().as_i64();
                    stack.push(Val::I64(a.wrapping_sub(b)));
                }
                I64Mul => {
                    let b = stack.pop().unwrap().as_i64();
                    let a = stack.pop().unwrap().as_i64();
                    stack.push(Val::I64(a.wrapping_mul(b)));
                }
                I64And => {
                    let b = stack.pop().unwrap().as_i64();
                    let a = stack.pop().unwrap().as_i64();
                    stack.push(Val::I64(a & b));
                }
                I64Or => {
                    let b = stack.pop().unwrap().as_i64();
                    let a = stack.pop().unwrap().as_i64();
                    stack.push(Val::I64(a | b));
                }
                I64Xor => {
                    let b = stack.pop().unwrap().as_i64();
                    let a = stack.pop().unwrap().as_i64();
                    stack.push(Val::I64(a ^ b));
                }
                Drop => {
                    stack.pop().unwrap();
                }
                LocalGet(i) => stack.push(locals[i as usize]),
                LocalSet(i) => {
                    locals[i as usize] = stack.pop().unwrap();
                }
                LocalTee(i) => {
                    let v = *stack.last().unwrap();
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
        (stack, locals, barriers)
    }

    fn assert_equiv(ops: &[WasmIrOp], locals: &[Val]) -> PeepholeResult {
        let res = optimize_peephole(ops);
        assert_eq!(eval_ir(ops, locals), eval_ir(&res.ops, locals));
        res
    }

    #[test]
    fn constant_folding_cascades_and_wraps_like_wasm() {
        use WasmIrOp::*;
        // ((i32::MAX + 1) ^ 0x00FF_00FF) & 0x0F0F_0F0F, plus shift masking mod 32.
        let ir = [
            I32Const(i32::MAX),
            I32Const(1),
            I32Add,
            I32Const(0x00FF_00FF),
            I32Xor,
            I32Const(0x0F0F_0F0F),
            I32And,
            I32Const(34), // shift by 34 == shift by 2
            I32ShrU,
        ];
        let res = assert_equiv(&ir, &[]);
        let expected = ((((i32::MAX.wrapping_add(1)) ^ 0x00FF_00FF) & 0x0F0F_0F0F) as u32 >> 2) as i32;
        assert_eq!(res.ops, vec![I32Const(expected)]);
        assert_eq!(res.stats.folded_consts, 4);
        assert_eq!(res.stats.output_ops, 1);

        // i64 constant folding cascade.
        let ir64 = [
            I64Const(100),
            I64Const(25),
            I64Sub,
            I64Const(4),
            I64Mul,
            I64Const(0x0F),
            I64Or,
        ];
        let res64 = assert_equiv(&ir64, &[]);
        assert_eq!(res64.ops, vec![I64Const(((100 - 25) * 4) | 0x0F)]);
        assert_eq!(res64.stats.folded_consts, 3);
    }

    #[test]
    fn identity_and_zero_annihilation_rules() {
        use WasmIrOp::*;
        let locals = [Val::I32(42), Val::I32(-7), Val::I64(999)];

        // x + 0 -> x, x - 0 -> x, x * 1 -> x, x | 0 -> x, x ^ 0 -> x, x & -1 -> x, x << 32 -> x
        let ir = [
            LocalGet(0),
            I32Const(0),
            I32Add,
            I32Const(0),
            I32Sub,
            I32Const(1),
            I32Mul,
            I32Const(0),
            I32Or,
            I32Const(0),
            I32Xor,
            I32Const(-1),
            I32And,
            I32Const(32),
            I32Shl,
        ];
        let res = assert_equiv(&ir, &locals);
        assert_eq!(res.ops, vec![LocalGet(0)]);
        assert_eq!(res.stats.identity_simplifications, 7);

        // x * 0 -> 0 on pure LocalGet
        let mul_zero_pure = [LocalGet(1), I32Const(0), I32Mul];
        let res_z = assert_equiv(&mul_zero_pure, &locals);
        assert_eq!(res_z.ops, vec![I32Const(0)]);
        assert_eq!(res_z.stats.identity_simplifications, 1);

        // x * 0 -> 0 on non-pure stack producer preserves stack balance via Drop; Const(0)
        let mul_zero_expr = [LocalGet(0), LocalGet(1), I32Add, I32Const(0), I32Mul];
        let res_expr = assert_equiv(&mul_zero_expr, &locals);
        assert_eq!(
            res_expr.ops,
            vec![LocalGet(0), LocalGet(1), I32Add, Drop, I32Const(0)]
        );

        // Left-hand commutative identity: 0 + x -> x, 1 * x -> x, 0 * x -> 0
        let left_comm = [
            I32Const(0),
            LocalGet(0),
            I32Add,
            I32Const(1),
            LocalGet(1),
            I32Mul,
            I32Add,
        ];
        let res_left = assert_equiv(&left_comm, &locals);
        assert_eq!(res_left.ops, vec![LocalGet(0), LocalGet(1), I32Add]);

        // i64 identity & zero annihilation
        let ir64 = [LocalGet(2), I64Const(0), I64Add, I64Const(1), I64Mul];
        let res64 = assert_equiv(&ir64, &locals);
        assert_eq!(res64.ops, vec![LocalGet(2)]);
    }

    #[test]
    fn dead_stack_elimination_and_nop_stripping() {
        use WasmIrOp::*;
        let locals = [Val::I32(11), Val::I32(22)];
        let ir = [
            Nop,
            I32Const(999),
            Drop,
            LocalGet(0),
            Drop,
            // Superinstruction immediately dropped is also dead!
            LocalGet(0),
            I32Const(5),
            I32Add,
            Drop,
            // LocalTee followed by Drop simplifies to LocalSet.
            I32Const(77),
            LocalTee(1),
            Drop,
            LocalGet(1),
        ];
        let res = assert_equiv(&ir, &locals);
        assert_eq!(res.ops, vec![I32Const(77), LocalTee(1)]);
        // Note: `LocalTee(1); Drop` became `LocalSet(1)`, which then fused with
        // trailing `LocalGet(1)` into `LocalTee(1)`!
        assert_eq!(res.stats.eliminated_nops, 1);
        assert_eq!(res.stats.eliminated_drops, 4);
        assert_eq!(res.stats.fused_local_tees, 1);
    }

    #[test]
    fn local_tee_fusion_and_barrier_isolation() {
        use WasmIrOp::*;
        let locals = [Val::I32(0), Val::I32(5)];

        // Matching local indices fuse into LocalTee.
        let ir_fuse = [I32Const(123), LocalSet(0), LocalGet(0)];
        let res = assert_equiv(&ir_fuse, &locals);
        assert_eq!(res.ops, vec![I32Const(123), LocalTee(0)]);
        assert_eq!(res.stats.fused_local_tees, 1);
        assert_eq!(res.stats.fused_superops, 1);

        // Mismatched local indices must NOT fuse.
        let ir_mismatch = [I32Const(123), LocalSet(0), LocalGet(1)];
        let res_m = assert_equiv(&ir_mismatch, &locals);
        assert_eq!(res_m.ops, ir_mismatch.to_vec());
        assert_eq!(res_m.stats.fused_local_tees, 0);

        // Barrier between LocalSet and LocalGet must prevent fusion.
        let ir_barrier = [I32Const(123), LocalSet(0), Barrier(1), LocalGet(0)];
        let res_b = assert_equiv(&ir_barrier, &locals);
        assert_eq!(res_b.ops, ir_barrier.to_vec());
        assert_eq!(res_b.stats.fused_local_tees, 0);
    }

    #[test]
    fn superinstruction_fusion_and_chained_offset_folding() {
        use WasmIrOp::*;
        let locals = [Val::I32(100), Val::I32(-12)];

        // LocalGet(0); Const(8); I32Add -> LocalAddConst(0, 8)
        let ir_add = [LocalGet(0), I32Const(8), I32Add];
        let res = assert_equiv(&ir_add, &locals);
        assert_eq!(res.ops, vec![LocalAddConst { local: 0, imm: 8 }]);
        assert_eq!(res.stats.fused_superops, 1);

        // Chained constant adds fold into a single LocalAddConst: (x + 8) + 12 -> x + 20.
        let ir_chain = [LocalGet(0), I32Const(8), I32Add, I32Const(12), I32Add];
        let res_chain = assert_equiv(&ir_chain, &locals);
        assert_eq!(res_chain.ops, vec![LocalAddConst { local: 0, imm: 20 }]);

        // Cancelling chained adds collapse back to bare LocalGet(0): (x + 8) + (-8) -> x.
        let ir_cancel = [LocalGet(0), I32Const(8), I32Add, I32Const(-8), I32Add];
        let res_cancel = assert_equiv(&ir_cancel, &locals);
        assert_eq!(res_cancel.ops, vec![LocalGet(0)]);

        // LocalSubConst and LocalMulConst fusion.
        let ir_sub_mul = [
            LocalGet(0),
            I32Const(3),
            I32Sub,
            LocalGet(1),
            I32Const(5),
            I32Mul,
            I32Add,
        ];
        let res_sm = assert_equiv(&ir_sub_mul, &locals);
        assert_eq!(
            res_sm.ops,
            vec![
                LocalSubConst { local: 0, imm: 3 },
                LocalMulConst { local: 1, imm: 5 },
                I32Add,
            ]
        );
        assert_eq!(res_sm.stats.fused_superops, 2);
    }

    #[test]
    fn mixed_realistic_basic_block_semantic_equivalence() {
        use WasmIrOp::*;
        // Simulates a loop-index update + dead temporary + constant-folded stride:
        // local0 = (local0 + (4 * 2)) + 0; dead = local1 - local1; return local0 + 1
        let ir = [
            LocalGet(0),
            I32Const(4),
            I32Const(2),
            I32Mul,
            I32Add,
            I32Const(0),
            I32Add,
            LocalSet(0),
            LocalGet(0),
            LocalGet(1),
            LocalGet(1),
            I32Sub,
            Drop,
            I32Const(1),
            I32Add,
        ];
        for seed in [-1_000_000i32, -1, 0, 1, 42, i32::MAX - 5] {
            let res = assert_equiv(&ir, &[Val::I32(seed), Val::I32(99)]);
            assert!(res.ops.len() < ir.len());
            assert!(res.stats.folded_consts >= 3);
            assert!(res.stats.eliminated_drops >= 1);
            assert!(res.stats.fused_superops >= 2);
        }
    }
}
