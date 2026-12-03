# Wave 24 Lane 10 — WebAudio/CanvasGL & Splicy/Moan Studio Fuzz Targets (55 CI Fuzz Bins)

- **Date**: 2026-12-02
- **Branch**: `next-wave/w24-l10-fuzz-web-conquest`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`
- **Scope**: `fuzz/fuzz_targets/fuzz_webaudio_canvas_gl.rs`, `fuzz/fuzz_targets/fuzz_splicy_polyamour_studio.rs`, `fuzz/Cargo.toml`, `fuzz/Cargo.lock`, `.github/workflows/assurance.yml`, `fuzz/seeds/fuzz_webaudio_canvas_gl/*`, `fuzz/seeds/fuzz_splicy_polyamour_studio/*`

## Summary

Added two new libFuzzer targets, bringing CI fuzz bins from 53 to **55** and total seeded fuzz targets to **81/81**:

1. **`fuzz/fuzz_targets/fuzz_webaudio_canvas_gl.rs`** (4 seeds under `fuzz/seeds/fuzz_webaudio_canvas_gl/`):
   - Fuzzes `sex_webaudio::{audio_worklet,spatial_panner}`: `AudioWorkletNode`, `AudioParam` (`ARate`/`KRate` set/linear/exponential ramps & cancel), lock-free SPSC `MessagePort`/`WorkletMessage`, `AnalyserNode` (valid & invalid FFT sizes, smoothing, dB range, float/byte frequency & time-domain reads), and `PannerNode`/`AudioListener` (3D basis, `Linear`/`Inverse`/`Exponential` rolloff, sound cone, `EqualPower`/`Hrtf` ITD/ILD rendering).
   - Fuzzes `sex_gl::canvas_gl_bridge`: `CanvasContextKind::from_context_id`, `Canvas3dContext` Three.js shading pass (including shadow maps & OOB indices), WebGPU `ComputePass` + `RenderBundle` dispatch (and mismatched descriptor rejection), WebXR stereo pair rendering with `FoveationGrid` & all `ProjectionZMode`s, swapchain resize (valid/invalid), and `lose_context`/`restore_context`/`drain_events` recovery.
   - Fuzzes `sex_canvas::text_canvas`: `measure_text`, `compute_text_anchor`, `compute_text_anchor_with_direction`, `fill_text` on transformed `Canvas2DFast`, and `blit_coverage_glyph`.
2. **`fuzz/fuzz_targets/fuzz_splicy_polyamour_studio.rs`** (4 seeds under `fuzz/seeds/fuzz_splicy_polyamour_studio/`):
   - Fuzzes `splicy::{export_presets,project_health,studio_pipeline}`: built-in & custom `DeliveryPreset`/`ExportSpec` validation, file-size estimation, YouTube chapter validation, `ProjectHealthChecker` PCM true-peak & snapshot auditing, `SplicyStudioSession` ingest/dedup, `place_and_trim`, raw `SXST` v1 relink decode, and Local/X9 delivery planning.
   - Fuzzes `moan::{mastering_chain,project_template,studio_pipeline}`: `MasteringChain` (all 5 presets + arbitrary `TiltEq`/`GlueCompressor`/`MidSideImager`/`LookaheadLimiter`/`TpdfDither` configs), `SessionTemplate` across all `TemplateKind::ALL` + invalid mutation validation, and `MoanStudioSession` block rendering, SMPTE chase, raw `SXST` stem import, and mastered stem export.
3. **CI & Cargo Registration**:
   - Added `sex-webaudio` dependency (already present in `fuzz/Cargo.lock`) and both `[[bin]]` targets in `fuzz/Cargo.toml`, syncing `fuzz/Cargo.lock`.
   - Added `crates/sex-webaudio/**` path triggers and registered both targets in `cargo check --locked` and the fuzz smoke loop in `.github/workflows/assurance.yml`.

## Verification

- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings on both new targets)
- `ruby -ryaml -e "YAML.safe_load(File.read('.github/workflows/assurance.yml'))"`: **PASS** (`YAML OK`)
- `python3 scripts/tests/test_competitive_matrix.py`: **PASS** (7/7 tests OK; `ci_fuzz_bin_count=55`, `total_fuzz_targets=81`, `seeded_fuzz_targets=81`)
