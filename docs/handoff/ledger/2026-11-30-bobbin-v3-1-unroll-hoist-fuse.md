# 2026-11-30 Bobbin V3.1: unrolling, hoisting, fusion

Bobbin now unrolls Zebra matvec's inner loops and does most of what ptxas -O3 does to
them. Against ptxas -O3 with its loop unrolling on, matvec's hot loop issues in 0.90x the
cycles, with 1.06x the latency and 1.17x the instructions. The other kernels are about
level with ptxas.

| Kernel | Issue vs ptxas -O3 | Latency vs ptxas -O3 | Registers (ours vs ptxas) |
|---|---|---|---|
| matvec_q4k | 0.90x | 1.06x | 57 vs 39 |
| dequant_q4k | 0.93x | 0.59x | 26 vs 20 |
| rms_norm | 1.18x (vs not unrolled) | 1.05x | 16 vs 13 |
| rope | 1.04x | 1.02x | 14 vs 14 |
| softmax | 0.83x (vs not unrolled) | 0.98x | 12 vs 16 |

## What changed

All of this is in `crates/sex-bobbin/src/lower.rs` unless noted.

- **Unrolling.** An innermost loop is unrolled when:
  - it has no `if`, return, call or barrier;
  - it counts a scalar local variable from a constant set just before the loop, by a constant step;
  - its test is against a constant;
  - it has 8 trips or fewer.

  The loop is lowered once per trip, plus a final header run for the exit test. Its blocks must run in the order written.
- **Lowering-time facts.** Each of these holds only along straight-line code and is forgotten at every label.
  - Local variables forward the value last stored under the same predicate, so a load needs no copy.
  - Integer ops on constants fold, along with the identities x + 0, x * 1, x * 0, x & 0 and shifts by 0.
  - Float x + 0 and x * 1 are dropped unless the shader sets SignedZeroInfNanPreserve.
  - `buf[r + k]` reuses `buf[r]`'s 64-bit address, with `k * stride` in the load's displacement.
- **Passes on virtual registers.**
  - CSE now covers predicated work under the same predicate, IMAD.WIDE, and loads with no store or barrier in between. It renames readers, so chains go in one pass.
  - FMUL into FADD becomes FFMA. NoContraction (`precise`) results are never fused.
  - IADD3 into IADD3 uses the third operand.
  - Dead code is removed, including writes overwritten before any read.
  - Loop-invariant hoisting lifts pure ALU work, predicated work included, to before the loop's BSSY.
- **HADD2.F32.** `unpackHalf2x16` is now one HADD2.F32 per half, exact for infinities and NaNs too.
  - Encoding read off ptxas 13.5: base 0x030, swizzle at bits 60..61 (2 = H0_H0, 3 = H1_H1), bits 72 and 78 set.
  - Latency 6.
  - The simulator in `crates/sex-satin/tests/sim.rs` decodes and runs it.
- **An `if`'s arms schedule together.** Only branch targets split the pre-allocation scheduling blocks, so loads in both arms issue at once.
- **Resident-warp floor.** Hoisting predicated work and scheduling arms together cost registers. `compile` tries the four combinations and keeps the most aggressive one that leaves at least 24 warps resident on a GA10x SM, or as many as any combination reaches.
- **Allocator fix (latent since V2).** A value written once, under a predicate, inside a loop is live through the whole loop when anything reads it under another predicate, before the write, or after the loop. The lanes that skip the write keep an earlier iteration's value.
  - The PR #937 regression test (`pred_copy_in_loop`) caught this when the scheduler started moving work across arms.
  - CSE also no longer replaces predicated work with unpredicated work.
- **Tests.**
  - `crates/sex-satin/tests/regress/unroll_fold_fuse.comp` covers loops counting up and down, a 12-trip loop that stays a loop, and halves.
  - Every result is checked bit-exact on the simulator.
  - The `precise` multiply-add was checked to fail if fused.
- **Yardstick.** `scripts/satin_ptxas_compare.py` prints ratios against the unrolled -O3 build too. That is the fair column now that Bobbin unrolls.

## Caveats

- All cycle numbers are static estimates (sum of stalls, a single-warp scoreboard walk), not hardware measurements. H1 on the RTX 3070 still waits on the GSP bring-up.
- matvec uses 57 registers (32 resident warps) against ptxas's 39.

Next is V3.2 in the plan:
- constant-bank address operands
- LOP3/LEA/PRMT folding
- strength reduction
- LDG.E.128
- the reuse cache
- fewer registers
