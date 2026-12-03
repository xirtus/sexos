# Wave 15, Lane 7 — Voice Streaming VAD & Spectral Noise Suppressor

- **Branch**: `next-wave/w15-l7-voice-vad-denoise`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Write Scope**: `apps/voice/src/{vad_stream.rs,spectral_denoise.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w15-l7-voice-vad-denoise.md`

## Summary of Changes

1. **Streaming WebRTC-Style Voice Activity Detector (`apps/voice/src/vad_stream.rs`)**:
   - Implemented pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` `StreamVad` with state machine `VadState::{Silence, SpeechStart, Speech, Hangover}`.
   - Added frame-level log-energy (`frame_log_energy_db` in dBFS via pure-Rust IEEE-754 `ln_f32`/`log10_f32`) and zero-crossing rate (`frame_zcr`) rejecting DC rumble and Nyquist hiss.
   - Added adaptive minimum-statistics noise floor tracker (`MinStatsNoiseTracker`) with asymmetric downward/upward smoothing and stationary-noise step-up adaptation.
   - Added configurable `trigger_frames`, `hangover_frames`, and a fixed-capacity `PreRollRing` buffer (`take_pre_roll` / `drain_pre_roll_into`) preserving leading syllables on `SpeechStart` without clipping or duplication.
   - Added 6 unit tests covering silence vs speech onset, hangover tail + mid-pause recovery, pre-roll syllable preservation, noise-floor adaptation, DC/hiss rejection, and reset/empty edge cases.

2. **Overlap-Add Spectral Noise Suppressor (`apps/voice/src/spectral_denoise.rs`)**:
   - Implemented pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` `SpectralDenoiser` with a 256-sample in-place radix-2 Cooley-Tukey FFT/IFFT and 50%-overlap (`HOP_SIZE = 128`) sqrt-Hann analysis/synthesis windowing (exact COLA periodic Hann reconstruction).
   - Added continuous noise-PSD exponential tracking during non-speech frames (`is_speech = false`) with freeze during speech frames.
   - Added Ephraim-Malah decision-directed a-priori SNR estimation (`dd_alpha`) and Wiener spectral gain with musical-noise floor clamping (`min_gain_db`) and zero-clipping `f32`/`i16` overlap-add synthesis.
   - Added 6 unit tests covering FFT roundtrip identity, unity-gain COLA reconstruction, >= 6 dB SNR improvement on synthetic sine-plus-noise audio, `min_gain_db` floor enforcement + zero-clipping `i16` synthesis, noise-PSD tracking/holding, and end-to-end `StreamVad` + `SpectralDenoiser` streaming pipeline.

3. **Library Exports (`apps/voice/src/lib.rs`)**:
   - Exported `pub mod vad_stream;` and `pub mod spectral_denoise;` along with their public types and defaults.

## Verification Results

- `cargo test --locked --no-default-features -p voice --lib`: **PASS**
  - **24/24 passed**, 0 failed, 0 ignored (12 existing `ptt_router` + 6 `vad_stream` + 6 `spectral_denoise`), 0 warnings in `voice`.
- `cargo check --locked -p voice --target x86_64-sex-app.json -Zbuild-std=core,alloc -Zjson-target-spec`: **PASS** (0 warnings in `voice`).
