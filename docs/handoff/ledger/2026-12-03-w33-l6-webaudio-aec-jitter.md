# Wave 33 Lane 6 — Real-Time Voice DSP: Adaptive Opus Jitter Buffer, NLMS AEC, Noise Suppression & VAD

- **Date**: 2026-12-03
- **Branch**: `next-wave/w33-l6-webaudio-aec-jitter`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Scope**: `crates/sex-webaudio/src/voice_aec_jitter.rs`, `crates/sex-webaudio/src/lib.rs`, `docs/handoff/ledger/2026-12-03-w33-l6-webaudio-aec-jitter.md`

## Summary

Implemented `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` real-time voice DSP components for Discord / Google Meet WebRTC audio paths in `crates/sex-webaudio/src/voice_aec_jitter.rs` and wired `pub mod voice_aec_jitter;` (with public re-exports) into `crates/sex-webaudio/src/lib.rs`:

1. **Adaptive Opus Jitter Buffer (`AdaptiveJitterBuffer`, `AudioPacket`, `PlayoutFrame::{Audio, PlcConcealed, Silence}`, `PushOutcome`, `JitterBufferConfig`, `JitterBufferStats`)**:
   - Reorders out-of-order RTP audio packets via unwrapped 16-bit sequence numbers (RFC 3550 wrap-around safe) in a bounded `BTreeMap`.
   - Tracks RFC 3550 inter-arrival jitter `J = J + (|D| - J) / 16` across accepted packets and dynamically adapts target playout delay within `[min_delay_ms, max_delay_ms]` (fast attack on rising jitter, gentle decay on falling jitter).
   - Discards too-late, duplicate, and overflow packets with telemetry counters.
   - Performs pitch-preserving autocorrelation-based **Packet Loss Concealment (PLC)** with progressive fade-out and boundary crossfading (both on PLC entry and recovery to real audio), transitioning cleanly to `Silence` after `max_plc_frames` without clicks or NaNs.
2. **NLMS Acoustic Echo Canceller (`NlmsEchoCanceller`, `NlmsAecConfig`)**:
   - Normalized Least-Mean-Squares adaptive FIR filter (`y = w^T x`, `e = mic - y`, `w += (mu_eff / (||x||^2 + eps)) * e * x`) with circular reference buffer, weight clamping, and ERLE (dB) reporting.
   - Geigel-style energy-ratio double-talk detector with hold counter that attenuates `mu_eff` during near-end + far-end double-talk so near-end speech is preserved without diverging the filter weights.
3. **Noise Suppressor & Energy/ZCR Voice Activity Detector (`NoiseSuppressor`, `NoiseSuppressorConfig`, `VoiceActivityDetector`, `VadConfig`, `VadDecision::{Speech, Silence}`)**:
   - `VoiceActivityDetector` computes sanitized frame RMS and normalized zero-crossing rate (ZCR), tracks adaptive noise-floor RMS during silence, rejects moderate-SNR high-ZCR hiss, and applies configurable hangover frames to avoid clipping word endings.
   - `NoiseSuppressor` tracks the noise-floor RMS envelope during silence, computes smoothed Wiener-style attenuation gain (fast attack / controlled release), and linearly interpolates gain per sample across each frame for click-free output.
   - All DSP stages sanitize `NaN` / `±Inf` inputs before arithmetic.

## Verification

- `RUSTFLAGS="-D warnings" cargo test -p sex-webaudio --lib voice_aec_jitter`: **11 passed, 0 failed, 0 warnings**
- `RUSTFLAGS="-D warnings" cargo test -p sex-webaudio --lib`: **24 passed, 0 failed, 0 warnings**
