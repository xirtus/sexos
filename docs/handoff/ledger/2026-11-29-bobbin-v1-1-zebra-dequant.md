# 2026-11-29: Bobbin V1.1, Zebra's Q4_K dequant kernel runs on Satin's simulated GPU

Follows `2026-11-29-satin-vulkan-compute-v1.md`. Zebra (thread "Build our own pure-Rust
LLM engine", repo xirtus/zebra) sent its first GPU kernels; `dequant_q4k` is vendored from
xirtus/zebra 92714cc into `crates/sex-satin/tests/zebra/` (GLSL, glslang SPIR-V with no
optimizer, two Q4_K blocks and the CPU reference output).

- Bobbin: function calls inlined (single-block callees, run under the caller's predicate,
  `OpReturnValue`), function-local variables (scalar and vector, one register per
  component; stores predicated, loads copy), `OpConvertUToF` (exact 16-bit halves +
  one FFMA, correctly rounded), GLSL `UnpackHalf2x16` (shift + 2^112 scale + sign; half
  Inf/NaN not special-cased until F2F in V3), debug instructions skipped.
- Register allocation counts defs in a value's live range (locals are written again
  after their last read).
- Test `zebra_dequant_q4k_matches_the_cpu_reference`: all 512 outputs bit for bit equal
  to Zebra's quant.rs (itself checked against gguf-py). The kernel's code also goes to
  the nvdisasm oracle.
- Next for Zebra: `rope` (integer division, MUFU.SIN/COS), then V2 (loops, shared
  memory, barriers) for `rms_norm`/`softmax`, subgroups for `matvec_q4k`.
