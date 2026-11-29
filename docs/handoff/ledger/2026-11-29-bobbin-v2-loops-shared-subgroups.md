# 2026-11-29 Bobbin V2: loops, shared memory, barriers, subgroups

- Bobbin compiles structured loops (`OpLoopMerge`) as real branches. Each loop gets a
  BSSY/BSYNC convergence barrier (B0, B1 when nested). `if` blocks stay predicated.
  Unstructured back edges, nested `if`, break/continue and return inside a loop are
  refused (stage V2.1).
- Predicates are virtual until allocation and share P0..P3 by live range; P4..P6 stay
  reserved for division. The 4-condition limit from V1.2 is gone.
- Register allocation is linear scan over live ranges; a loop widens only what crosses
  its back edge (values made before it, or read before written inside it).
- New instructions: `BRA` to labels, `BSSY`/`BSYNC`, `BAR.SYNC.DEFER_BLOCKING`,
  `LDS`/`STS`, `SHFL.BFLY`, `FMNMX`, `MUFU.EX2/RSQ/RCP`, `S2R SR_LANEID`.
- `Kernel` gains `shared_bytes` and `barriers`; Satin's dispatch puts them in the QMD.
- Satin's simulated GPU now runs a workgroup in lockstep: threads run to a barrier,
  shuffle or exit; barriers release when all live threads arrive, shuffles when the
  live lanes of a warp are at the same one. Shared memory is per workgroup, BSSY must
  point at its BSYNC.
- Zebra's `rms_norm`, `softmax` and `matvec_q4k` (xirtus/zebra b921c906 fixtures in
  `crates/sex-satin/tests/zebra/`) match the CPU reference, worst relative error
  under 1e-6. All three go to the nvdisasm oracle.
