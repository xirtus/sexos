# Wave 28, Lane 3 — Splicy DaVinci-Style Node Color Grading Graph & Broadcast Video Scopes

- **Branch**: `next-wave/w28-l3-splicy-color-scopes`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Write Scope**: `apps/splicy/src/{node_color_grade.rs,video_scopes.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w28-l3-splicy-color-scopes.md`

## Summary of Changes

1. **DaVinci-Style Node Color Grading Graph (`apps/splicy/src/node_color_grade.rs`)**:
   - Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` DAG color pipeline (`ColorGradeGraph`, `ColorNode`, `NodeTopology`, `GraphError`):
     - Topologies: `Source`, `Serial { input }`, `Parallel { inputs }` (weighted normalized blend), and `Layer { base, top, opacity }` (alpha-matte composite using the top branch's selection matte).
     - Validation via 3-color DFS detecting direct/indirect cycles (`GraphError::CycleDetected`), dangling node references (`GraphError::MissingNode`), duplicate IDs, and empty parallel mixers, returning a deterministic topological evaluation order.
   - Node grading operations:
     - `PrimaryWheels`: 3-way Lift (shadows) / Gamma (midtones) / Gain (highlights) wheels plus exposure (EV), contrast + pivot, Rec.709-luma saturation, and white-balance temperature/tint with NaN/Inf clamping.
     - `HslQualifier`: Hue center/width (with circular 0°/360° wrap), saturation min/max, and luma min/max with smoothstep soft-edge feathering and inversion producing a `[0.0, 1.0]` selection matte.
     - `Lut3d`: Adobe `.cube` 3D LUT parser (`TITLE`, `LUT_3D_SIZE`, `DOMAIN_MIN`, `DOMAIN_MAX`, RGB triplets, malformed/1D error handling) and exact 6-tetrahedra barycentric (tetrahedral) interpolation.
     - `PowerWindow`: Rotatable elliptical vignette mask (`center_x`, `center_y`, `rx`, `ry`, `rotation_deg`, `feather`, `invert`).
   - `evaluate_pixel` and `evaluate_frame_rgba8` evaluate the compiled topological plan cleanly while preserving alpha bytes and clamping non-finite values.

2. **Broadcast Video Scopes (`apps/splicy/src/video_scopes.rs`)**:
   - Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` scope suite supporting both `ColorSpace::Rec709` and `ColorSpace::Rec2020` over `RGBA8888` and floating-point linear RGB frames:
     - `LumaWaveform`: columns × vertical IRE bins (`-10..110 IRE` default headroom covering sub-black `< 0 IRE` and super-white `> 100 IRE`), per-column peak/min/average IRE traces, and sub-black/super-white pixel counters.
     - `RgbParade`: side-by-side R, G, B column histograms (`side_by_side_width`, `sample_parade`) and per-channel peak/average IRE traces.
     - `CbCrVectorscope`: 2D Cb/Cr density plot with standard Rec.709/Rec.2020 75% & 100% color target boxes (`R`, `Mg`, `B`, `Cy`, `G`, `Yl`), broadcast I-line skin-tone indicator (`123.0°`, unit vector & angular error helper), and gamut-violation counter/ratio.

3. **Library Wiring (`apps/splicy/src/lib.rs`)**:
   - Exposed `pub mod node_color_grade;` and `pub mod video_scopes;`.

## Verification Results

- `rustc --edition=2021 --crate-type=lib -D warnings` (`#![no_std]` + `#![forbid(unsafe_code)]` check on both new modules): **PASS** (0 warnings, 0 errors).
- `cargo test --no-default-features -p splicy --lib`: **PASS** (132 passed, 0 failed — includes 6 new tests in `node_color_grade::tests` and 3 new tests in `video_scopes::tests`).
