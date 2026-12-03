# Wave 14, Lane 5 — Splicy 2D Planar Motion Tracker & AI Dubbing / Viseme Lip-Sync

- **Branch**: `next-wave/w14-l5-splicy-track-dub`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `apps/splicy/src/{motion_track.rs,dub_lipsync.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w14-l5-splicy-track-dub.md`

## Summary of Changes

1. **2D Planar Template Motion Tracker (`apps/splicy/src/motion_track.rs`)**:
   - Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` planar template tracker (`PlanarTracker`, `TrackPoint`, `TrackBox`, `TrackerConfig`, `TrackStatus`, `LumaFrame`, `TrackError`).
   - Coarse-to-fine search pyramid: 2× box-downsampled coarse SAD search narrowed to a full-resolution combined ZNCC (`0.75`) + normalized SAD (`0.25`) refinement grid.
   - Parabolic sub-pixel peak refinement (`parabolic_peak_offset`) along X and Y on the 3×3 score neighborhood for `< 0.5 px` tracking accuracy.
   - Confidence scoring with occlusion detection (`TrackStatus::Occluded` with velocity-damped coasting and automatic re-acquisition) and bounded jump clamping (`TrackStatus::DriftFallback`).
   - Track-path smoothing (`smooth_track_path`) via confidence-weighted centered `SmoothingMode::MovingAverage` and constant-velocity `SmoothingMode::Kalman2D`, plus `PinAttachment` for callouts / censor boxes and `compute_stabilization_offsets` (`StabilizationOffset`) for 2D camera stabilization.
   - Added 5 unit tests covering synthetic sub-pixel translating-patch accuracy (`< 0.5 px`), occlusion confidence drop + re-acquisition, drift fallback + exact parabolic peak, moving-average & Kalman stabilization jitter reduction + pinned box clamping, and `rgba8_to_luma` / input validation.

2. **AI Dubbing & Viseme Lip-Sync Aligner (`apps/splicy/src/dub_lipsync.rs`)**:
   - Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` dubbing and lip-sync engine (`DubProject`, `DubTrack`, `DubSegment`, `AlignedSegment`, `PhonemeEvent`, `VisemeId`, `VisemeCurve`, `VisemeSample`, `CoarticulationConfig`, `DubSubtitleCue`, `DubError`).
   - Maps both ARPAbet (with stress-digit stripping) and IPA phoneme symbols to 12 standard Preston-Blair / Oculus visemes (`Sil`, `PP`, `FF`, `TH`, `DD`, `KK`, `CH`, `SS`, `RR`, `AA`, `EE`, `OO`).
   - Synthesizes smooth co-articulated viseme blend curves with anticipatory lead-in, smoothstep envelopes, overlap blending, weight normalization, and `O(log N)` binary-search evaluation (`VisemeCurve::evaluate_at`).
   - Aligns translated dub segments to original speaker cadence slots (`align_dub_segment`) using bounded tempo-stretch ratios (`0.80..=1.25`) with centered silence padding for shorter segments and explicit `overflow_ms` reporting when exceeding `1.25×`.
   - Manages multi-language audio and subtitle track switching (independent audio vs. subtitle selection, paired switching, subtitle disable, and safe source-language fallback on track removal).
   - Added 4 unit tests covering ARPAbet/IPA mapping across all 12 visemes, co-articulated curve smoothness & normalization, bounded `0.80..=1.25` tempo stretching + silence padding + overflow, and multi-language audio/subtitle/viseme switching.

3. **Library Exports (`apps/splicy/src/lib.rs`)**:
   - Exported `pub mod motion_track;` and `pub mod dub_lipsync;` with top-level `pub use` re-exports matching existing Splicy crate conventions.

## Verification Results

- `cargo test --locked --no-default-features -p splicy --lib`: **PASS** (`89 passed; 0 failed; 0 ignored`, `+9` new unit tests, `0` new compiler warnings).
