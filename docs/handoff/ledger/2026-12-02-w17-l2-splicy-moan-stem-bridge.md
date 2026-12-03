# Wave 17, Lane 2 — Splicy <-> Moan Audio Stem Round-Trip & Polyamour Motion Import

- **Branch**: `next-wave/w17-l2-splicy-moan-stem-bridge`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Write Scope**: `apps/splicy/src/{stem_roundtrip.rs,motion_import.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w17-l2-splicy-moan-stem-bridge.md`

## Summary of Changes

Both new modules are strictly `#![no_std]` + `alloc` compatible and `#![forbid(unsafe_code)]`, mounted and re-exported from `apps/splicy/src/lib.rs`:

1. **`apps/splicy/src/stem_roundtrip.rs` — `SXST` v1 Multi-Track Audio Stem Exchange & Round-Trip Linker**:
   - `StemPack`, `StemEntry`, `StemTrackKind::{Dialogue, Music, Sfx, Ambience, Voiceover}`, `StemMarker`, `LoudnessTarget::{YouTube (-14 LUFS), Broadcast (-23 LUFS), Custom}`, and sample-accurate `SmpteTimecode` (integer + NTSC fractional drop-frame rates with subframe sample residuals for 0-sample drift).
   - Binary `SXST` v1 manifest codec (`StemPack::encode_sxst` / `StemPack::decode_sxst`) protected by a trailing FIPS 180-4 SHA-256 integrity digest.
   - `export_timeline_stems` exports selected `MagneticTimeline` audio tracks with sample-accurate SMPTE timecodes, SHA-256 PCM fingerprints, markers, and loudness targets.
   - `relink_mastered_stems` & `revert_relink` non-destructively re-link mastered stems returned from Moan onto new active tracks while preserving original clips untouched on muted backup tracks (`BackupClipRecord`), verifying sample-rate and duration match under `RelinkPolicy` guardrails, and reporting warnings/outcomes in `RelinkReport`.

2. **`apps/splicy/src/motion_import.rs` — Polyamour `SXMG` v1 3D Motion-Graphics Importer & Z-Depth Compositor**:
   - Binary `SXMG` v1 header & live-slot codec (`encode_sxmg_package` / `parse_sxmg_header`, `SxmgHeader`, `SxmgTextSlot`, `SxmgColorSlot`, `SxmgPackage::lower_third_preset`) with SHA-256 integrity verification.
   - `MotionOverlayClip`, `TextSlotOverride`, and `ColorSlotOverride` bind live text, color, and scale overrides onto imported 3D lower-thirds and render premultiplied-RGBA8 + Z-depth layers (`MotionRenderLayer`).
   - `ZDepthCompositeOp` (`ZDepthMode::{DepthTested, ForceForeground, ForceBackground, SoftDepthRange}`) composites 3D overlays onto `RgbaFrame`s with premultiplied-alpha Porter-Duff `Src Over Dst` (foreground `overlay_z <= bg_z`) and `Src Under Dst` (background `overlay_z > bg_z`) plus optional Z-buffer writeback.

## Verification Results

- `cargo test --locked --no-default-features -p splicy --lib`: **PASS** (102 passed, 0 failed, 0 warnings in `splicy`; +6 new unit tests covering `SXST` stem export/encode/decode/relink/revert round-trip, sample-accurate SMPTE timecode, duration & sample-rate mismatch guards, `SXMG` header parsing + live text/color overrides, and Z-depth premultiplied-alpha foreground/background + soft-range compositing).
