# Wave 18, Lane 4 — Splicy Export Delivery Presets & Project Health Checker

- **Branch**: `next-wave/w18-l4-splicy-scarlet-export-pro`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Write Scope**: `apps/splicy/src/{export_presets.rs,project_health.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w18-l4-splicy-scarlet-export-pro.md`

## Summary of Changes

Both new modules are `#![no_std]` + `alloc` compatible and strictly `#![forbid(unsafe_code)]`, exported and re-exported from `apps/splicy/src/lib.rs`:

1. **`apps/splicy/src/export_presets.rs` — 1-Click Delivery Presets, File-Size Estimator & YouTube Chapter Validator**:
   - `DeliveryPreset::{YouTube4K60Hdr, ShortsVertical1080p, ProResMaster, PodcastAudioOnly, WebAv1Compact, Custom}` resolving into `ExportSpec` with `Resolution`, rational `FrameRate`, `VideoCodec`, `AudioCodec`, `ContainerFormat`, target/max bitrates, `ColorTransfer::{Rec709, PqHdr10, Hlg, None}`, and `DeliveryLoudness` (`-14 / -16 / -23 LUFS` + custom).
   - `ExportSpec::validate` catching invalid custom specs (missing video resolution/fps, zero bitrate, `max_bitrate < target_bitrate`, invalid loudness/audio parameters).
   - `estimate_output_file_size` (`FileSizeEstimate`) using overflow-safe `u128` arithmetic for target and peak bitrates plus container muxing overhead, paired with `format_bytes_human`.
   - `validate_youtube_chapters` (`ValidatedYouTubeChapters`, `ChapterValidationError`) enforcing YouTube's official rules: `00:00` start, `>= 3` chapters, strictly ascending timestamps, `>= 10 s` between consecutive chapters and final chapter span, and non-empty titles.

2. **`apps/splicy/src/project_health.rs` — Pre-Export Project Health Checker**:
   - `ProjectHealthChecker::inspect` auditing a `ProjectSnapshot` into a deterministically severity-sorted `HealthReport` (`HealthStatus::{Green, Yellow, Red}`, `IssueSeverity::{Blocker, Warning, Info}`).
   - Detects offline or missing media assets (`Blocker`), zero-length or negative-duration clips (`Blocker`), audio true-peak clipping `> -1.0 dBTP` on unmuted tracks/clips (`Blocker`, with `measure_pcm_true_peak_dbtp` helper), accidental `1..=3` frame black-flash gaps between adjacent video clips (`Warning`), mixed frame-rate clips (`Warning`), unrendered heavy effects (`Warning`), and active proxy playback (`Info`), each paired with a human-readable `auto_fix_suggestion` and structured `AutoFixAction`.

## Verification Results

- `cargo test --locked --no-default-features -p splicy --lib`: **PASS** (110 passed, 0 failed, 0 warnings in `splicy` — includes 8 new unit tests across `export_presets` and `project_health`).
