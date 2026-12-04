# Wave 36 Lane 5 — Live `SexBell` Low-Latency Browser AudioWorklet & WebRTC Duplex Voice Bridge

- **Date:** 2026-12-03
- **Lane:** W36-L5
- **Branch:** `next-wave/w36-l5-sexbell-webrtc-audio-pipe`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Scope:** `servers/sexbell/src/webrtc_voice_bridge.rs`, `servers/sexbell/src/audio_pipeline.rs`, `docs/handoff/ledger/2026-12-03-w36-l5-sexbell-webrtc-audio-pipe.md`

## Summary

Implemented the **`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`**, pure integer / Q15 fixed-point Live `SexBell` Low-Latency Browser `AudioWorklet` & WebRTC Duplex Voice Bridge in `servers/sexbell/src/webrtc_voice_bridge.rs` and wired `pub mod webrtc_voice_bridge;` into `servers/sexbell/src/audio_pipeline.rs`:

1. **Core Exported Types:** `WebRtcVoiceBridge`, `VoiceStreamSlot`, `HardwareMicShutter`, and `Q15DuplexRing` (alongside `ShutterState`, `DuplexRingStats`, `AecDuplexQuantum`, `DuplexMixResult`, `VoiceBridgeStats`, `VoiceBridgeError`, and `Q15Quantum`).
2. **48 kHz 128-Sample (`2.67 ms`) Full-Duplex Q15 Rings (`Q15DuplexRing`):** Power-of-two wrapping ring buffers for both `tab -> SexBell` render and `SexBell -> tab` capture directions with deterministic overrun/underrun counters and bit-exact zero-silence underrun concealment.
3. **Per-Tab Volume, Mute & Overflow-Safe Soft-Clipping Q15 Mix (`VoiceStreamSlot` / `WebRtcVoiceBridge`):** Scales each active unmuted tab by its clamped Q15 `volume_q15` (`0..=32768`), accumulates into overflow-safe `i32` headroom (`±262_144`), and applies `soft_clip_q15` (bit-exact pass-through below `±28_672`, smooth rational saturation asymptotically approaching `±32_767` with zero wrap-around). Includes `process_duplex_into_stereo` for direct `SexBell` stereo master bus integration.
4. **Hardware Collar Mic Shutter Enforcement (`HardwareMicShutter`):** When closed (via software or physical Collar lock `set_collar_hardware_lock(true)`), unconditionally overwrites mic capture quanta with bit-exact `0` silence before they can ever leave `SexBell`, purges any pre-shutter queued capture buffers across all tabs, enforces defense-in-depth zeroing on pop, and rejects software reopen attempts while hardware-locked.
5. **Acoustic Echo Cancellation Reference Tap (`far_end_ref_q15`):** Latches the exact post-mix, post-soft-clip master render quantum (including optional external `SexBell` master mix) with monotonic sequence IDs and delivers time-aligned `(near_end_mic_q15, far_end_ref_q15)` pairs (`AecDuplexQuantum`) back to WebRTC AEC.

## Verification

- `rustc --edition=2021 --test -D warnings servers/sexbell/src/webrtc_voice_bridge.rs -o /tmp/w36_l5_test && /tmp/w36_l5_test`: **0 warnings, 9/9 passed** (duplex 128-sample wraparound, multi-tab saturating Q15 mix without wrap-around, hardware Collar mic shutter bit-exact zeroing & lock enforcement, sequence-aligned `far_end_ref_q15` AEC reference tap, render/capture underrun silence concealment, per-tab Q15 volume/mute controls, overrun counters, stereo mixer output & tab lifecycle, soft-clip knee accuracy).
- `rustc --edition=2021 --test -D warnings servers/sexbell/src/audio_pipeline.rs -o /tmp/w36_l5_pipe_test && /tmp/w36_l5_pipe_test`: **0 warnings, 39/39 passed**.
- `cargo check -p sexbell --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (`0` warnings in `webrtc_voice_bridge.rs` and `audio_pipeline.rs`).

## Files Touched

- `servers/sexbell/src/webrtc_voice_bridge.rs` (created)
- `servers/sexbell/src/audio_pipeline.rs` (wired `#[path = "webrtc_voice_bridge.rs"] pub mod webrtc_voice_bridge;`)
- `docs/handoff/ledger/2026-12-03-w36-l5-sexbell-webrtc-audio-pipe.md` (created)
