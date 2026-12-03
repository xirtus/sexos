# Wave 25, Lane 7 — KMS EDID 1.4/CTA-861 Parser & Atomic Modeset Planner

- **Branch**: `next-wave/w25-l7-kms-edid-modeset`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Write Scope**: `crates/sex-kms/src/{edid_parser.rs,atomic_modeset.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w25-l7-kms-edid-modeset.md`

## Summary of Changes

1. **VESA EDID 1.4 & CTA-861-G Parser (`crates/sex-kms/src/edid_parser.rs`)**:
   - Implemented `#![no_std]` + `alloc` parser (`parse_edid`, `EdidInfo`, `DetailedTiming`, `MonitorRangeLimits`, `HdrStaticMetadata`, `VrrCapabilities`, `EdidParseError`).
   - Strictly validates the 8-byte EDID magic header, 128-byte block alignment, declared extension block count, and modulo-256 checksum on every 128-byte block (`verify_block_checksum`).
   - Decodes 3-letter PNP manufacturer ID, product code, numeric serial, manufacture week/year, EDID 1.4 digital color bit depth, physical size (`width_mm`/`height_mm` -> integer `physical_dpi()`), preferred & extension Detailed Timing Descriptors (pixel clock, active/blanking/sync, `refresh_mhz()`/`refresh_hz()`, `to_mode()`), monitor name (`0xFC`), serial string (`0xFF`), alphanumeric text (`0xFE`), and EDID 1.4 Monitor Range Limits (`0xFD`).
   - Parses CTA-861-G extension blocks: Short Video Descriptor VICs, basic audio, BT.2020 colorimetry (`0x05`), HDR Static Metadata (`0x06`: HDR10 SMPTE ST 2084 PQ, HLG, Static Metadata Type 1, integer peak/frame-avg nits conversion), HDMI 1.4/Forum VSDB (including HDMI 2.1 VRR `VRRmin`/`VRRmax`/CinemaVRR/MDelta), AMD FreeSync VSDB (`OUI 0x00001A`), and EDID 1.4 continuous-frequency Adaptive-Sync fallback (`[min_hz..=max_hz]` + LFC detection).

2. **Atomic KMS Modeset Transaction Planner (`crates/sex-kms/src/atomic_modeset.rs`)**:
   - Implemented `#![no_std]` + `alloc` atomic transaction planner (`ModesetPlanner`, `AtomicCommit`, `CrtcState`, `PlaneState`, `ConnectorBinding`, `GammaLut`, `HardwareCaps`, `PlaneCaps`, `ModesetError`, `ValidationPlan`, `CommitOutcome`).
   - Atomically validates CRTC-to-connector routing (`possible_crtcs`, connection status, mode acceptance, modeset permission), per-CRTC and aggregate multi-CRTC pixel-clock bandwidth caps, VRR capability & refresh-rate window compatibility, gamma LUT channel length/size constraints, and plane constraints (active CRTC compatibility, pixel format mask, framebuffer source bounds, scaling capability, CRTC destination viewport bounds, unique primary plane per active CRTC, and per-CRTC Z-order range/uniqueness/primary-lowest ordering).
   - Supports `test_only` dry-run validation (`CommitOutcome::DryRun`) without mutating state and `commit_with_apply` with instantaneous state snapshot rollback on hardware apply failure.

3. **Module Wiring (`crates/sex-kms/src/lib.rs`)**:
   - Exported `pub mod atomic_modeset;` and `pub mod edid_parser;`.

## Verification Results

- `cargo test --locked -p sex-kms`: **PASS** (17 passed, 0 failed — 7 new unit tests in `edid_parser` and `atomic_modeset`, 10 existing integration tests in `tests/kms.rs`, 0 warnings in `sex-kms`).
