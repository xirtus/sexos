# Wave 23, Lane 4 — Creative Studio Splicy/Polyamour/Moan Release Benchmarks

- **Branch**: `next-wave/w23-l4-bench-creative-studio`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Write Scope**: `apps/splicy/tests/bench_studio.rs`, `docs/handoff/ledger/2026-12-02-w23-l4-bench-creative-studio.md`

## Summary of Changes

Added `apps/splicy/tests/bench_studio.rs`, a standalone release-mode integration benchmark suite exercising the Splicy/Polyamour/Moan creative studio pipeline end-to-end:

1. **`bench_splicy_timeline_and_keyframes`**:
   - Runs **10,000** alternating `MagneticTimeline` `TrimMode::Ripple` (out-edge) and `TrimMode::Roll` (in-edge) edits across 16 linked A/V clips (V1 + A1 magnetic tracks), asserting every edit applies cleanly and verifying `< 20 µs/edit`.
   - Runs **100,000** `O(log N)` subframe evaluations over a 256-keyframe `KeyframeTrack` (`AnimProperty::PosX`) mixing custom `BezierHandles` (including overshoot), `EaseInOut`, and `EaseOut` curves.

2. **`bench_splicy_optical_retime_and_motion_track`**:
   - Generates **200** synthetic `128x96` luma frame pairs with a textured moving planar target following a smooth sub-pixel trajectory.
   - Measures `OpticalFlowRetimer::interpolate_frame_detailed` (`block_size = 8`, `search_radius = 6`, `spatial_smooth = true`, `alpha = 0.5`) across all 200 pairs, verifying zero false scene-cut fallbacks.
   - Measures `PlanarTracker::track_frame` (2D coarse-to-fine SAD+ZNCC + parabolic sub-pixel refinement) across all 200 frames, verifying `200/200` `TrackStatus::Tracked` locks and `< 1.5 px` max error.

3. **`bench_splicy_full_studio_delivery`**:
   - Runs **500** full `SplicyStudioSession` end-to-end projects:
     - `ingest_asset` (SHA-256 dedup, `SmartBin`, Sony FX3 S-Log3 LUT, 4K proxy job)
     - `place_and_trim` (linked V1/A1 placement, incoming + outgoing `TrimMode::Ripple`, `SpeedRampCurve` binding)
     - `attach_motion_overlay` (Polyamour `SXMG` v1 3D lower-third package with live text and color slot overrides)
     - `export_stems_for_moan` + `relink_mastered_stems_from_sxst` (Moan `SXST` v1 wire encode/decode + SHA-256 verification + non-destructive relink)
     - `prepare_delivery` (`ProjectHealthChecker` audit -> `HealthStatus::Green`, YouTube chapter validation, `AiModelRouter` resolution, `DeliveryPreset::YouTube4K60Hdr` local render-DAG plan across 900 frames / 4 workers).

## Measured Release Benchmark Results

Command:
```sh
cargo test --release --locked --no-default-features -p splicy --test bench_studio -- --nocapture
```

Result: **PASS** (`3 passed; 0 failed; 0 ignored`; `0 warnings` in `bench_studio.rs`; note 1 pre-existing `unused_imports` warning in `apps/splicy/src/dub_lipsync.rs:20`).

| Benchmark | Workload | Measured Result (Run 2 / Verification) | Run 1 Reference | Status |
| :--- | :--- | :--- | :--- | :--- |
| `bench_splicy_timeline_and_keyframes` (Edits) | 10,000 magnetic ripple/roll edits | **0.811 µs/edit** (`8.111 ms` total) | `0.643 µs/edit` | PASS (`< 20 µs/edit`) |
| `bench_splicy_timeline_and_keyframes` (Keyframes) | 100,000 `O(log N)` cubic Bezier evals | **13.610 M evals/s** (`7.348 ms` total) | `9.308 M evals/s` | PASS |
| `bench_splicy_optical_retime_and_motion_track` (Retime) | 200 frames (`128x96`) `OpticalFlowRetimer` | **52.427 ms/frame** | `44.920 ms/frame` | PASS |
| `bench_splicy_optical_retime_and_motion_track` (Track) | 200 frames (`128x96`) `PlanarTracker` | **0.172 ms/frame** (`200/200` locked, `0.626 px` max err) | `0.396 ms/frame` | PASS |
| `bench_splicy_optical_retime_and_motion_track` (Combined) | 200 frames optical retime + planar track | **52.598 ms/frame** | `45.316 ms/frame` | PASS |
| `bench_splicy_full_studio_delivery` | 500 end-to-end `SplicyStudioSession` projects | **475.70 µs/project** (`237.848 ms` total, `450,000` frames) | `454.91 µs/project` | PASS |
