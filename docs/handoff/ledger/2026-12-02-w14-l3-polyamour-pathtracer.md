# Wave 14, Lane 3 — Polyamour Cycles-Style Path Tracer & À-Trous Denoiser

- **Branch**: `next-wave/w14-l3-polyamour-pathtracer`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Write Scope**: `apps/polyamour/src/{path_tracer.rs,denoise_atrous.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w14-l3-polyamour-pathtracer.md`

## Summary of Changes

1. **Cycles-Style Progressive Monte Carlo Path Tracer (`apps/polyamour/src/path_tracer.rs`)**:
   - Implemented deterministic per-pixel `Pcg32` RNG (SplitMix64-seeded per `(x, y, sample_idx)`) and Cranley-Patterson rotated 2D Halton (bases 2, 3) sub-pixel jitter.
   - Built `PtMaterial` (interoperable with `pbr::PbrMaterial`), `PtLight` (`AreaQuad`, `Sphere`, `Point`, `Directional`), `PtEnvironment` (`Constant`, `Sky`), `PtCamera`, and `PtScene` / `PtSceneBuilder` backed by Polyamour's SAH `Bvh`.
   - Implemented cosine-weighted Lambertian diffuse and Trowbridge-Reitz GGX microfacet specular importance sampling with exact Smith G2 shadowing-masking and mixture PDF evaluation.
   - Combined Next-Event Estimation (direct light sampling with shadow rays) and BSDF sampling via Multiple Importance Sampling Power heuristic (`beta = 2`, `mis_power_heuristic`).
   - Added configurable Russian Roulette path termination (`rr_start_bounce`, `rr_max_prob`), hue-preserving firefly luminance clamping (`clamp_firefly`), progressive Welford running-mean + luminance-variance accumulation (`PtAccumulator`), ACES/sRGB framebuffer export (`to_srgb_u32`), and first-hit G-buffer (`PtGBuffer`: albedo, normal, depth).
   - Added 5 unit tests covering MIS weight unity, white-furnace energy conservation across Lambertian/dielectric/metallic materials, progressive variance reduction across samples, hue-preserving firefly clamping, and deterministic PCG32 + Halton jitter.

2. **Edge-Avoiding À-Trous Wavelet Denoiser (`apps/polyamour/src/denoise_atrous.rs`)**:
   - Implemented `atrous_denoise` and `denoise_accumulator` using a 5×5 B3-spline kernel (`[1/16, 1/4, 3/8, 1/4, 1/16]`) with exponentially increasing step sizes (`1, 2, 4, 8, 16`) and 3×3 SVGF Gaussian variance pre-filtering + variance propagation.
   - Joint bilateral edge-stopping weights driven by filtered color variance (`sigma_color`), world-space normal dot product (`sigma_normal`), and linear depth gradient (`sigma_depth`), with NaN/infinity-safe background handling and local 3×3 variance fallback when no explicit variance buffer is supplied.
   - Added 5 unit tests covering B3-spline unity/step sizes, Monte Carlo noise & firefly suppression, crisp normal+depth edge preservation, depth-only silhouette preservation with slanted-plane smoothing, and end-to-end `PathTracer` + `denoise_accumulator` error reduction.

3. **Module Wiring (`apps/polyamour/src/lib.rs`)**:
   - Exported `pub mod denoise_atrous;` and `pub mod path_tracer;`.

## Verification Results

- `cargo test --locked -p polyamour --lib`: **PASS** (244 passed, 0 failed, 1 ignored — 0 warnings in `polyamour`, +10 new tests across `path_tracer` and `denoise_atrous`).
