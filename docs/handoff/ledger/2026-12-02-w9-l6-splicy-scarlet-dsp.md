# Wave 9, Lane 6 — Splicy × Scarlet Multi-Cam, Beat-Cut/Voice-Cleanup & iPhone HDR/Pro-Log DSP

- **Branch**: `next-wave/w9-l6-splicy-scarlet-dsp`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Write Scope**: `apps/splicy/src/{multicam.rs,beat_voice.rs,hdr_log.rs}`, `docs/handoff/ledger/2026-12-02-w9-l6-splicy-scarlet-dsp.md` (`apps/splicy/src/lib.rs` left untouched for Wave 9 integration)

## Summary of Changes

1. **Auto Multi-Camera Podcast & Interview Switcher (`apps/splicy/src/multicam.rs`)**:
   - Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` switcher supporting `2..=8` synchronized camera tracks (`CameraTrack`, `FrameEnergy`, `MultiCamConfig`, `CameraCut`, `SwitchReason`, `MultiCamError`).
   - Implements hysteresis-guarded active-speaker switching (`margin_db`, default `4.5 dB`), minimum shot hold (`min_hold_ms`, default `2000 ms`), automatic wide-shot cuts (`wide_camera_id`) on sustained simultaneous crosstalk (`crosstalk_margin_db`, `crosstalk_trigger_ms`), and natural round-robin reaction-shot cadence on long continuous monologues (`monologue_max_ms = 15_000`, `reaction_shot_ms = 2_500`).
   - Includes `analyze_pcm_frames` helper to derive per-frame RMS/VAD timelines from mono `f32` PCM.
   - Added 5 host unit tests covering track validation, hysteresis & `min_hold_ms` gating, simultaneous crosstalk wide-shot cuts, `> 15 s` monologue reaction shots, and PCM frame energy analysis.

2. **Beat-Synced Cutting & One-Click Voice Cleanup (`apps/splicy/src/beat_voice.rs`)**:
   - Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` rhythmic analysis and 5-stage vocal cleanup DSP:
     - **Beat Detector**: half-wave rectified energy-flux onset detector (`detect_beats`), harmonic-reinforced autocorrelation BPM estimator with parabolic sub-frame refinement, phase-aligned beat grid generator (`BeatAnalysis`), and `snap_cut_to_beat(time_ms, beats, tolerance_ms)` with deterministic tie-breaking.
     - **One-Click Voice Cleanup Chain (`VoiceCleanupChain`, `cleanup_voice_one_click`, `VoiceCleanupConfig`)**: 80 Hz 2nd-order Butterworth high-pass rumble filter, smooth soft-knee noise gate (`threshold_db`, `attack_ms`, `release_ms`, `floor_db`), split-band 5–9 kHz sibilance de-esser (7 kHz center, `Q = 1.75`), soft-knee vocal dynamics compressor with makeup gain, and brickwall peak limiter (`-1.0 dBFS` ceiling).
   - Added 3 host unit tests verifying 120 BPM click-track detection + `snap_cut_to_beat`, 80 Hz Butterworth rumble attenuation vs. 400 Hz voice preservation, and end-to-end noise gating, 7 kHz sibilance taming, and `-1.0 dBFS` peak limiting.

3. **Auto iPhone HDR & Pro Log Color Normalization (`apps/splicy/src/hdr_log.rs`)**:
   - Pure `no_std`, `#![forbid(unsafe_code)]` wide-gamut HDR/Log -> Rec.709 SDR color pipeline:
     - Exact inverse transfer functions (`decode_transfer`) and D65-preserving 3×3 gamut matrices (`gamut_matrix_to_rec709`) for `ColorProfile::{IphoneHlg, DolbyPq, AppleLog, SonySLog3, CanonCLog3, PanasonicVLog}`.
     - Smooth highlight rolloff via `ToneMapper::{AcesFilmic, Reinhard}` + Rec.709 OETF encoding (`encode_rec709_oetf`).
     - 5 curated cinematic looks (`CinematicLook::{TealOrange, CleanDocumentary, WarmFilm, NoirMono, VibrantSocial}`) with blendable `look_intensity`, plus `normalize_hdr_log_rgb` and `normalize_rgba8_in_place`.
   - Added 5 host unit tests verifying exact D65 white preservation across all gamut matrices, monotonic decoding & neutral gray fidelity, PQ/HLG diffuse-white anchoring & HDR highlight rolloff, Pro Log 18% middle-gray accuracy, and per-look color signatures + alpha preservation.

## Verification Results

- `rustc --edition=2021 --test apps/splicy/src/multicam.rs`: **PASS** (5 passed, 0 failed)
- `rustc --edition=2021 --test apps/splicy/src/beat_voice.rs`: **PASS** (3 passed, 0 failed)
- `rustc --edition=2021 --test apps/splicy/src/hdr_log.rs`: **PASS** (5 passed, 0 failed)
- `#![no_std]` + `#![forbid(unsafe_code)]` submodule check (`rustc --edition=2021 --crate-type=lib -D warnings`): **PASS** (0 warnings, 0 errors)
