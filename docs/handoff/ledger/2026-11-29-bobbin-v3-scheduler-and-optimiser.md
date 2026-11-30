# 2026-11-29 Bobbin V3: scheduler and optimiser

Bobbin's sm_86 code went from fully serialised (stall 15 on every instruction, one
scoreboard pair, no reordering, many copies) to within about 1.0 to 1.6x of ptxas's
cycle estimate on Zebra's kernels at the same loop shape.

- `crates/sex-bobbin/src/sched.rs`: control bits from a latency table calibrated on
  ptxas 13.5 output (FP32 4, integer 5, IMAD.WIDE/IMAD.HI 6, predicates 13; branches,
  EXIT, BSYNC and BAR stall 5; scoreboard setters stall 2). Four result scoreboards and
  two late-read scoreboards, round robin; every branch target waits on all of them.
  `verify` walks every path and proves no register or predicate is read or overwritten
  too early; all compiled kernels pass it in the tests.
- List scheduling in each basic block, both before register allocation (true
  dependences only) and after (physical registers). Loads lead.
- Copy propagation, common subexpressions in a block, accumulator moves coalesced,
  no-op moves dropped after allocation (branch offsets recomputed on the compacted code).
- Division and modulo use ptxas's reciprocal sequence (I2F.U32.RP, MUFU.RCP,
  F2I.FTZ.U32.TRUNC.NTZ, IMAD.HI.U32, two corrections). uint-to-float is I2FP.F32.U32.
  Field values were read off ptxas output; nvdisasm agrees and the simulator checks them.
- Yardstick: `scripts/satin_ptxas_compare.py` with CUDA-C ports of the Zebra kernels in
  `crates/sex-bobbin/bench/` (clang-18 to PTX, ptxas from the `nvidia-cuda-nvcc` wheel).
  Built twice: loop unrolling off (same loop shape as Bobbin, the fair comparison) and
  full -O3. Report only; it never fails the gate.

Caveats: cycle numbers are static estimates (sum of stalls, a single-warp scoreboard
walk), not hardware measurements. The latency table is only proven against ptxas's own
choices until H1 runs on the RTX 3070. Next: V3.1 in the plan.
