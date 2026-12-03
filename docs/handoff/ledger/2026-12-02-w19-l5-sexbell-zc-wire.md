# Wave 19, Lane 5 — SexBell Zero-Copy Ring & Unified Audio Pipeline Wiring

- **Branch**: `next-wave/w19-l5-sexbell-zc-wire`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `servers/sexbell/src/audio_pipeline.rs`, `servers/sexbell/src/main.rs`, `docs/handoff/ledger/2026-12-02-w19-l5-sexbell-zc-wire.md`

## Summary of Changes

1. **Unified Zero-Copy Audio Pipeline (`servers/sexbell/src/audio_pipeline.rs`)**:
   - `#![no_std]`, zero-heap, zero-float integer Q15 (`32768 == 1.0`) pipeline wired into `servers/sexbell/src/main.rs` (`mod audio_pipeline;`).
   - **Zero-Copy SPSC Ingress Slots (`ZcAudioStream<const N>`)**:
     - Lock-free single-producer / single-consumer stereo S16 PCM ring buffer with 64-byte cache-line-aligned `head` and `tail` indices (`CacheAlignedAtomicUsize`, `#[repr(align(64))]`) eliminating false sharing.
     - Direct zero-copy producer write (`write_zero_copy` / split-slice `push_frames`) and direct zero-copy consumer mix into accumulator with per-stream smoothed Q15 gain/mute ramping (`STREAM_GAIN_RAMP_SAMPLES = 64`), priority classes (`StreamPriority::{Media, Notification, Voice}`), and mid-period underrun de-click fade (`dsp::fade_out_underrun`).
   - **Automatic Click-Free Sidechain Ducking (`DuckingPolicy`)**:
     - Separates `Media` vs `Voice`/`Notification` ingress buses so active `Voice` or `Notification` streams smoothly duck `Media` (configurable depth, trigger threshold, attack/hold/release ramp) without attenuating the triggering voice/notification stream or introducing step clicks.
   - **Master Bus Chain & Output Failover Router (`SexBellPipeline`, `OutputSinkState`)**:
     - `Mix (Media + Ducked/Priority) -> optional Q15 FirConvolver -> 2-band MasterBusCompressor -> OutputSinkState (AudioRouter failover + per-device volume/mute + glitch-free fade-in) -> dsp::soft_limit ceiling limiter`.
     - Supports direct `[[i16; 2]]` output (`process_frames`) and zero-alloc S16LE byte packing (`process_s16le_bytes`).
   - **Real-Time Telemetry (`AudioPipelineStats`)**:
     - Reports `frames_processed`, cumulative `total_overruns` / `total_underruns`, `active_streams`, exponentially decayed stereo `peak_l`/`peak_r` and `rms_l`/`rms_r` meters, live `duck_gain_q15` / `duck_active`, compressor low/high gain reduction (`low_gr_db_q8`, `high_gr_db_q8`), `active_output`, `failover_count`, and `failover_fading`.

2. **Unit Tests**:
   - Added 7 targeted host unit tests in `audio_pipeline.rs` covering 64-byte `head`/`tail` cache-line alignment & separation, bit-exact multi-stream zero-copy mixing, smooth notification sidechain ducking & recovery, hot convolver+compressor chain saturation safety, output failover continuity & glitch-free fade-in, zero-underrun ring wraparound across 16 wrap cycles with non-power-of-two chunk sizes, and S16LE byte packing + overrun/underrun telemetry (plus 23 integrated tests from `convolver`, `compressor_bus`, `dsp`, and `routing`).

## Verification Results

- `rustc --edition=2021 --test servers/sexbell/src/audio_pipeline.rs`: **PASS** (30 passed, 0 failed; 7 new pipeline tests + 23 submodule tests)
- `cargo check -p sexbell --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 errors, 0 warnings in `audio_pipeline.rs`)
