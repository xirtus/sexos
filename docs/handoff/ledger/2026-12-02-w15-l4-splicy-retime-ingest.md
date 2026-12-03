# Wave 15, Lane 4 — Splicy Optical-Flow Retiming & Smart Media Ingest

- **Branch**: `next-wave/w15-l4-splicy-retime-ingest`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Write Scope**: `apps/splicy/src/{optical_retime.rs,smart_ingest.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w15-l4-splicy-retime-ingest.md`

## Summary of Changes

1. **Speed-Ramp & Optical-Flow Frame-Interpolation Retimer (`apps/splicy/src/optical_retime.rs`)**:
   - Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` retiming engine (`SpeedRampCurve`, `SpeedKeyframe`, `SpeedRampEasing`, `RetimeSample`, `OpticalFlowRetimer`, `OpticalFlowConfig`, `FrameBuffer`, `MotionField`, `MotionVector`, `SceneCutAnalysis`, `InterpolatedFrame`, `RetimeError`).
   - `SpeedRampCurve` enforces `0.25×..=4.0×` bounds with exact closed-form analytical source-time integration for both `Linear` and `Smoothstep` ramps, guaranteeing strict monotonicity (`source_time(t2) > source_time(t1)` for `t2 > t1`) and exact binary-search inversion (`timeline_time_for_source`).
   - `OpticalFlowRetimer` implements block-matching dense motion-vector field estimation with parabolic sub-pixel refinement, photometrically-guided 3×3 spatial regularization, and bidirectional motion-compensated frame warping (`interpolate_frame(frame_a, frame_b, alpha)`) with boundary-aware residual selection.
   - Automatic scene-cut detector (`detect_scene_cut`) combines 32-bin luma histogram L1 divergence and normalized luma MAD, falling back to the nearest source frame (`frame_a` for `alpha < 0.5`, `frame_b` otherwise) across hard cuts to prevent ghosting.
   - Added 4 unit tests covering speed-ramp clamping/strict monotonicity/inversion, translating-block optical-flow estimation and interpolation accuracy vs. linear cross-dissolve, scene-cut ghosting guard fallback, and end-to-end slow-motion sequence retiming.

2. **Smart Media Ingest & Bin Organizer (`apps/splicy/src/smart_ingest.rs`)**:
   - Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` ingest pipeline (`IngestPipeline`, `IngestConfig`, `MediaAssetMeta`, `IngestDecision`, `IngestStatus`, `IngestSummary`, `CameraColorSpace`, `LutRecommendation`, `SmartBin`, `ProxyTranscodeJob`, `ProxyPriority`, `Sha256Hasher`, `sha256`, `format_sha256_hex`).
   - Pure-Rust FIPS 180-4 SHA-256 content-hash deduplication skips duplicate media before proxy scheduling or bin insertion.
   - Automatic camera color-space & Rec.709 LUT recommendation covering iPhone HDR Dolby Vision, Sony S-Log3, Canon C-Log3, and standard Rec.709 (linked to `hdr_log::ColorProfile`).
   - Automatic proxy-transcode job scheduling for 4K+ (`>= 3840x2160`) and high-bitrate (`>= 100 Mbps`) video clips using `crate::proxy` macroblock-16 aligned dimensions and bitrate/storage estimators.
   - Rule-based smart bin classification routing assets into `A-Roll`, `B-Roll`, `Audio`, `Graphics`, and `Multicam`.
   - Added 3 unit tests covering FIPS 180-4 SHA-256 test vectors + ingest deduplication, camera LUT auto-detection across all 4 color spaces, and smart-bin routing + proxy scheduling across all 5 bins.

3. **Library Exports (`apps/splicy/src/lib.rs`)**:
   - Exported `pub mod optical_retime;` and `pub mod smart_ingest;` with top-level `pub use` re-exports matching existing Splicy crate conventions.

## Verification Results

- `cargo test --locked --no-default-features -p splicy --lib`: **PASS** (`96 passed; 0 failed; 0 ignored`, `+7` new unit tests, `0` new compiler warnings).
