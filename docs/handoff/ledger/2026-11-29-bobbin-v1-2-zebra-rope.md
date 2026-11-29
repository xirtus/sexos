# 2026-11-29 Bobbin V1.2: division, sin/cos, Zebra's RoPE

- Bobbin lowers `OpUDiv`/`OpUMod` as 32 unrolled restoring steps (no divide unit on
  Ampere). Divisors of 2^31 and up are fixed up after the loop with an accumulating
  ISETP. Powers of two become a shift or a mask. The expansion uses P4..P6; SPIR-V
  conditions are now limited to P0..P3 until predicates are reused (stage V2).
- GLSL `sin`/`cos` become `FMUL x, 1/(2 pi)` then `MUFU.SIN`/`MUFU.COS`, as CUDA's fast path does.
- New sm86 ops: `Mufu` (variable latency, scoreboarded) and the ISETP accumulate predicate.
- Satin's simulated GPU runs MUFU (ideal value) and the accumulate predicate.
- Tests: Zebra's `rope.comp` (xirtus/zebra ca56499 fixtures in
  `crates/sex-satin/tests/zebra/`) matches the CPU reference within 1e-5 for mode 0 and
  mode 1; `udiv_umod` sample checks 64 dividend/divisor pairs including 0, 2^31,
  0xffffffff. Both kernels go to the nvdisasm oracle in CI.
- A later V3 scheduler and an I2F/MUFU.RCP division replace the slow loop.
