# Wave 21, Lane 3 — Polyamour 3D Studio Live Pipeline Orchestrator

- **Branch**: `next-wave/w21-l3-polyamour-studio-pipeline`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Write Scope**: `apps/polyamour/src/{studio_pipeline.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w21-l3-polyamour-studio-pipeline.md`

## Summary of Changes

1. **Unified Studio Pipeline Orchestrator (`apps/polyamour/src/studio_pipeline.rs`)**:
   - Implemented `PolyamourStudioSession` orchestrating Polyamour's end-to-end 3D production workflow:
     - **Scene assembly & animation (`evaluate_frame`)**: Evaluates standalone `FCurve`s and `NlaStack` tracks, applies animated camera channel overrides (`cam.pos.{x,y,z}`, `cam.look.{x,y,z}`, `cam.fov_y_deg`), and solves registered `RigIkChainSpec` 2-bone IK chains via `solve_two_bone_ik` with pre-solve target `ConstraintStack` and post-solve upper/lower bone `ConstraintStack`s.
     - **Path-trace + À-Trous denoise (`render_and_denoise_frame`)**: Runs Cycles-style progressive Monte Carlo path tracing (`PathTracer`, `PtAccumulator`) followed by SVGF-style 5×5 B3-spline edge-avoiding wavelet denoising (`denoise_accumulator`), returning `StudioRenderOutput` with raw/denoised linear radiance, G-buffer (`albedo`, `normal`, `depth`), Welford variance, and ACES sRGB encoding (`denoised_srgb_u32`).
     - **Game / WebGL asset export (`build_lod_and_bake`)**: Generates `LOD0..LOD3` via Garland–Heckbert QEM decimation (`LodChain::generate` / `decimate_qem`) and bakes tangent-space Normal, Ambient Occlusion, and Mean Curvature maps with UV gutter dilation (`TextureBaker`), returning `GameAssetBundle`.
     - **Splicy bridge export (`export_for_splicy`)**: Emits `SplicyExportPackage` containing a validated & serialized `SXMG` v1 `MotionGraphicsBundle` (camera track, lower-thirds, fps, premultiplied alpha) and `SXRP` v1 `RenderPassStack` (Beauty RGBA, Depth Z, World Normal, Cryptomatte ID with registered foreground/background object manifest).
     - **X9 distributed tile-render partitioning (`partition_render_tiles`)**: Deterministically partitions any `(width, height)` frame into non-overlapping `RenderTileChunk` tiles with strict round-robin load balancing across `node_count` X9 cluster workers.
   - Added 6 end-to-end unit tests covering animated F-Curve/NLA + constrained 2-bone IK, path-trace + À-Trous denoise, `LOD0..LOD3` + dilated Normal/AO/Curvature baking, `SXMG` + `SXRP` Splicy round-trip with Cryptomatte matte extraction, X9 tile partitioning coverage/balance, and a full chained studio workflow test.

2. **Module Wiring (`apps/polyamour/src/lib.rs`)**:
   - Exported `pub mod studio_pipeline;`.

## Verification Results

- `cargo test --locked -p polyamour --lib`: **PASS** (278 passed, 0 failed, 1 ignored — 0 warnings in `polyamour`, +6 new tests in `studio_pipeline`).
