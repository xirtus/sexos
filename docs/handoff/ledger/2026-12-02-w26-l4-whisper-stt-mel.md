# Wave 26, Lane 4 — On-Device Whisper-Class Log-Mel Spectrogram, STT Decoder & Diarization Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w26-l4-whisper-stt-mel` (base: `2a857c2a2`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Exclusive Scope**: `crates/sex-speech/`, `docs/handoff/ledger/2026-12-02-w26-l4-whisper-stt-mel.md`

## Implemented Changes

### 1. Whisper 16 kHz Log-Mel Spectrogram Front-End (`crates/sex-speech/src/mel_spectrogram.rs`)
- Implemented `#![no_std]` + `alloc` audio front-end (`MelFilterbank`, `LogMelSpectrogram`, `compute_log_mel`, `compute_log_mel_i16`, `fft_radix2_in_place`) with zero external dependencies using pure-Rust IEEE-754 math helpers (`sin_cos_f64`, `ln_f64`, `log10_f32`, `exp_f64`, `sqrt_f32`).
- **STFT & Windowing**: 400-sample (25 ms) periodic Hann window, 160-sample (10 ms) hop, centered zero-padding, and zero-padded 512-point iterative Radix-2 Cooley-Tukey FFT power spectrum (257 bins).
- **Slaney Mel Filterbank**: 80 triangular Slaney-scale filters (`hz_to_mel_slaney` / `mel_to_hz_slaney`, linear `< 1000 Hz`, log `>= 1000 Hz`, Slaney `2 / (f_right - f_left)` area normalization) spanning `0..=8000 Hz`.
- **Dynamic Range & Normalization**: `log10` compression with `1e-10` floor, `max - 8.0` (80 dB) dynamic-range clamping, and linear normalization to `[-1.0, 1.0]` (with pure silence mapping cleanly to `-1.0`).

### 2. Timestamped STT Decoder & Online Speaker Diarizer (`crates/sex-speech/src/whisper_decoder.rs`)
- **`BeamDecoder` (`SttSegment`, `WordTiming`, `DecodedTranscript`, `TokenVocab`, `SliceVocab`)**:
  - Greedy (`beam_size = 1`) and bounded beam-search (`beam_size > 1`) decoding with numerically stable `sparse_log_softmax` and length-normalized scoring.
  - Whisper-style timestamp token handling (`TOKEN_TIMESTAMP_BEGIN..=TOKEN_TIMESTAMP_END`, `<|0.00|>..=<|30.00|>` at 20 ms resolution) with monotonic timestamp enforcement and word-level timing interpolation + geometric-mean confidence scores.
  - 1..=4-gram repetition-loop detector applying soft log-probability penalties and hard loop suppression/termination.
- **`SpeakerDiarizer` (`SpeakerId`, `DiarizerConfig`, `DiarizedTurn`, `cosine_distance`)**:
  - Online cosine-distance clustering of voice-embedding vectors into `SpeakerId(0..N)` with L2-normalized running-mean centroids and configurable distance threshold / speaker cap.
  - Minimum-segment turn smoothing (`smooth_turns`, `diarize_segments`) merging adjacent identical speakers and absorbing short cross-talk glitches (`< min_segment_ms`) into surrounding/longer turns.

### 3. Exports & macOS Host-Test Compatibility
- Exported `pub mod mel_spectrogram;` and `pub mod whisper_decoder;` in `crates/sex-speech/src/lib.rs`.
- Added macOS-only `<endian.h>` compatibility shim (`crates/sex-speech/csrc/macos_compat/endian.h`, included only when `CARGO_CFG_TARGET_OS == "macos"` in `crates/sex-speech/build.rs`) so `cargo test --locked -p sex-speech` builds and passes natively on macOS without affecting Linux or SexOS (`hermit`) targets.

## Verification

| Check | Result |
| --- | --- |
| `cargo check --locked -p sex-speech` (`no_std`) | **PASS** (0 warnings in `sex-speech`) |
| `cargo test --locked -p sex-speech` | **PASS** (7 new unit tests + 6 existing integration tests = 13 passed, 0 failed, 0 new warnings) |
