# Wave 14, Lane 4 — Moan FFT Spectral Analyzer, LUFS Meter & Convolution Reverb

- **Branch**: `next-wave/w14-l4-moan-spectral-reverb`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Write Scope**: `apps/moan/src/{spectral_fft.rs,conv_reverb.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w14-l4-moan-spectral-reverb.md`

## Summary of Changes

1. **FFT Spectral Analyzer & ITU-R BS.1770-4 LUFS Meter (`apps/moan/src/spectral_fft.rs`)**:
   - Implemented `#![no_std]` + `alloc` in-place Radix-2 Cooley-Tukey FFT & IFFT (`fft_radix2`, `ifft_radix2`) supporting power-of-2 sizes `64..=4096` with `f64` twiddle accumulation (`< 1e-5` round-trip error across all sizes).
   - Implemented periodic window functions (`WindowKind::{Hann, BlackmanHarris, FlatTop}`) with coherent gain normalization, one-sided dBFS magnitude spectrum (`magnitude_spectrum_dbfs`), spectral centroid (`spectral_centroid_hz`), Wiener spectral flatness (`spectral_flatness`), and pre-allocated zero-alloc `SpectralAnalyzer`.
   - Implemented streaming ITU-R BS.1770-4 K-weighted loudness meter (`LufsMeter`) with Stage 1 high-shelf + Stage 2 RLB high-pass biquads (exact 48 kHz coefficients + bilinear transform for arbitrary sample rates), 400 ms momentary LUFS, 3.0 s short-term LUFS, dual-gated (`-70 LUFS` abs / `-10 LU` rel) integrated LUFS, and 4x oversampled 48-tap polyphase FIR true-peak detector (`dBTP`).
   - Added 4 unit tests covering FFT/IFFT round-trip accuracy (`64..=4096`), single-sine peak bin / dBFS / centroid / flatness across all 3 windows + white noise, ITU-R BS.1770 1 kHz 0 dBFS sine calibration (`~-3.01 LUFS`, `~0.0 dBTP`) + inter-sample peak detection, and silence gating stability.

2. **Stereo Partitioned Convolution Reverb (`apps/moan/src/conv_reverb.rs`)**:
   - Implemented synthetic algorithmic stereo impulse response generator (`IrPreset::{ConcertHall, StudioPlate, SmallRoom, Cathedral}`, `IrConfig`, `generate_synthetic_ir`) with configurable RT60 decay, exact pre-delay (ms), progressive high-frequency damping, Mid/Side stereo width, and RMS energy normalization.
   - Implemented zero-latency hybrid partitioned convolution (`ConvReverb`): 256-sample direct time-domain FIR for partition 0 + uniform overlap-add Frequency-Domain Delay Line (FDL) using 512-point Radix-2 FFT for remaining partitions, with zero-alloc `process_block(&mut self, l: &mut [f32], r: &mut [f32])` and linear wet/dry mixing.
   - Added 3 unit tests covering exact multi-partition impulse response equivalence across non-power-of-2 block sizes, impulse decay / pre-delay silence / stereo decorrelation / wet-dry stability, and all 4 IR presets + mono width equivalence.

3. **Module Wiring (`apps/moan/src/lib.rs`)**:
   - Exported `pub mod conv_reverb;` and `pub mod spectral_fft;`.

## Verification Results

- `cargo test --locked --no-default-features -p moan --lib`: **PASS**
  - **45/45 passed**, 0 failed, 0 ignored (7 new tests: 4 in `spectral_fft`, 3 in `conv_reverb`), 0 warnings in `moan`.
