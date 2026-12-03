# Wave 25, Lane 4 — UVC 1.5 Webcam Pipeline & Software ISP 3A Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w25-l4-uvc-webcam-isp` (base: `2d3e7245f`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Exclusive Scope**: `crates/sex-uvc/`, `docs/handoff/ledger/2026-12-02-w25-l4-uvc-webcam-isp.md`

## Implemented Changes

### 1. UVC 1.5 Payload Pipeline & Integer RGBA8 Converters (`crates/sex-uvc/src/uvc15_pipeline.rs`, re-exported from `crates/sex-uvc/src/lib.rs`)
- Implemented `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` UVC 1.5 streaming pipeline:
  - [`UvcPixelFormat`]: `Mjpeg`, `Yuy2`, `Nv12`, `H264`.
  - [`UvcPacketHeader`] & [`UvcScr`]: Strict parser/encoder for UVC 1.5 `bmHeaderInfo` (`FID`, `EOF`, `PTS`, `SCR`, `STI`, `ERR`, `EOH`) with bounds validation on header length and optional `PTS` (4B) / `SCR` (6B) fields.
  - [`UvcFrameAssembler`]: Multi-packet frame reassembler handling both explicit `EOF` completion and implicit `FID`-toggle completion, bounded `max_frame_size` quota enforcement, and clean `ERR`-bit drop recovery (tainting and discarding all remaining packets of the same `FID` until the next `FID` toggle or `EOF`).
  - [`yuy2_to_rgba8`] & [`nv12_to_rgba8`] (via [`yuv_to_rgba8`] and [`ColorMatrix::{Bt601, Bt709}`]): Fast pure-integer fixed-point BT.601 and BT.709 studio-swing decoders outputting packed RGBA8 with strict dimension and buffer checks.
- Added 7 unit tests covering `PTS`/`SCR` header parsing, malformed header rejection, `FID`/`EOF` multi-packet reassembly, `ERR`-bit drop recovery, bounded max-frame-size guard, and BT.601/BT.709 YUY2/NV12->RGBA8 accuracy.

### 2. Software ISP 3A & Collar Privacy-Shutter Pipeline (`crates/sex-uvc/src/isp_3a.rs`, re-exported from `crates/sex-uvc/src/lib.rs`)
- Implemented `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` software ISP 3A and privacy pipeline:
  - **Auto-Exposure (AE)** ([`ExposureAdvice`]): Pure-integer BT.601 luma metering with dual-threshold hysteresis (`ae_enter_hysteresis` / `ae_exit_hysteresis`), damped proportional exposure/gain convergence (preferring exposure time before raising gain), and monotonic target-luma convergence.
  - **Grey-World Auto-White-Balance (AWB)** ([`WhiteBalanceGains`]): Per-channel R/G/B Q8 gain estimator with IIR temporal smoothing, gain clamping, and fast integer in-place `apply_rgba8`.
  - **Hardware / Collar Privacy-Shutter Override** ([`PrivacyShutterMode::{Live, SolidColor, BlurredMask}`], [`Isp3aController`]): When Collar revokes the camera lease (`revoke_collar_lease` / `set_collar_lease(false)`), `process_rgba8` immediately overwrites every output pixel with `collar_revoked_color` without reading sensor pixels or mutating AE/AWB state, guaranteeing zero pixel or metadata leakage regardless of user shutter mode.
- Added 5 unit tests covering AE dark/bright convergence and hysteresis deadband stability, Grey-World AWB color-cast neutralization, Collar revocation zero-pixel-leakage invariant, user `BlurredMask` obfuscation, and end-to-end UVC 1.5 -> RGBA8 -> ISP 3A -> Collar revocation flow.

## Verification

| Check | Result |
| --- | --- |
| `cargo test --locked -p sex-uvc` | **PASS** (20 unit tests incl. 12 new `uvc15_pipeline` + `isp_3a` + 20 integration tests = 40 passed, 0 failed, 0 new warnings) |
