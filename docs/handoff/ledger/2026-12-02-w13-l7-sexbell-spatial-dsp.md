# Wave 13, Lane 7 — SexBell Partitioned FIR Convolver & Master Bus Compressor Handoff Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w13-l7-sexbell-spatial-dsp`
- **Worktree**: `.worktrees/next-wave/l7-browser-creative`
- **Scope**: `servers/sexbell/src/convolver.rs`, `servers/sexbell/src/compressor_bus.rs`, `servers/sexbell/src/main.rs`, `docs/handoff/ledger/2026-12-02-w13-l7-sexbell-spatial-dsp.md`

## Summary of Changes

### 1. Zero-Alloc Overlap-Add FIR Convolver (`servers/sexbell/src/convolver.rs`)
- Implemented zero-heap, zero-float `#![no_std]` fixed-block overlap-add stereo FIR convolution engine `FirConvolver<const TAPS: usize, const BLOCK: usize = 64>`:
  - Independent left/right impulse response banks in Q15 (`32768 == 1.0`, exact unity) with `i64` saturating MAC accumulation and symmetric Q15 rounding, plus loaders for Q15 (`i32`/`i16`), Q31 (`i32`), identity, and integer-sample delay IRs.
  - Impulse normalization (`IrNormalization::{None, Peak, L1, Energy}`) using pure-integer `isqrt_u128` (no floating-point instructions on `x86_64-sex.json` `+soft-float`).
  - Click-free wet/dry mix and bypass crossfade ramping with zero-cost bypass fast-path once settled.
  - Saturation clamping on both `process_i32_stereo` (pre-limiter mix range `±262144`) and `process_i16_stereo` (`i16::MIN..=i16::MAX`) to prevent wraparound.
- Added 6 host unit tests covering bit-exact impulse identity, multi-block overlap-add delay invariance across irregular chunk sizes, stereo HRTF multi-tap convolution, wet/dry mix & monotonic bypass crossfade, `Peak`/`L1`/`Energy` normalization, and overflow saturation safety.

### 2. Zero-Alloc 2-Band Master Bus Compressor (`servers/sexbell/src/compressor_bus.rs`)
- Implemented zero-heap, zero-float `#![no_std]` OS-wide master bus dynamics processor `MasterBusCompressor`:
  - 2-band crossover split (`CrossoverMode::OnePole` 6 dB/oct complementary and `CrossoverMode::LinkwitzRiley2` 12 dB/oct all-pass flat sum) with integer Q15 coefficient synthesis.
  - Per-band stereo-linked `Peak` and `Rms` (via `isqrt_u64`) envelope followers with configurable attack/release (ms).
  - Pure-integer Q8 dB conversion (`lin_to_db_q8`, `db_q8_to_gain_q15` via 16-entry interpolated LUTs) and soft-knee/hard-knee gain reduction (`compute_gain_reduction_db_q8`).
  - Sidechain ducking (`SidechainConfig`, `process_i32_stereo_with_sidechain`, `process_i16_stereo_with_sidechain`) with configurable threshold, ratio, max duck depth, and attack/release for notifications/voice ducking background music.
  - Per-band and master makeup gain plus brickwall output ceiling clamp and per-band/sidechain GR metering getters.
- Added 6 host unit tests covering fixed-point dB conversion accuracy, below-threshold unity vs. above-threshold 4:1 gain reduction, quadratic soft-knee monotonicity, sidechain ducking attack & release recovery, makeup gain + brickwall ceiling clamping, and 2-band LR2 low/high crossover separation.

### 3. Wiring (`servers/sexbell/src/main.rs`)
- Registered `#[allow(dead_code)] mod convolver;` and `#[allow(dead_code)] mod compressor_bus;` in `servers/sexbell/src/main.rs`.

## Verification Results

- `rustc --edition=2021 --test servers/sexbell/src/convolver.rs`: **PASS** (6 passed, 0 failed, 0 warnings)
- `rustc --edition=2021 --test servers/sexbell/src/compressor_bus.rs`: **PASS** (6 passed, 0 failed, 0 warnings)
- `cargo check -p sexbell --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 errors, 0 warnings in `convolver.rs` / `compressor_bus.rs`)
