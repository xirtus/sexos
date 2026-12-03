# Wave 9, Lane 8 — Moan Ableton-Class PolyBLEP Synth, Automation & Pro FX

- **Branch**: `next-wave/w9-l8-moan-synth-fx`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Write Scope**: `apps/moan/src/{synth_engine.rs,automation_fx.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w9-l8-moan-synth-fx.md`

## Summary of Changes

1. **16-Voice Polyphonic Bandlimited Synth (`apps/moan/src/synth_engine.rs`)**:
   - Implemented `#![no_std]`, zero-alloc-on-process `PolySynth` (`MAX_VOICES = 16`) with pure-`core` math helpers (`sin_f32`, `exp2_f32`, `exp_f32`, `fast_tanh`, `midi_to_freq`).
   - Added bandlimited **PolyBLEP** oscillators (`PolyBlepOsc`) supporting `Waveform::{Sine, Saw, Square, Triangle, Wavetable}` (with pulse-width modulation, leaky-integrated PolyBLEP triangle, and 256-sample linear-interpolated wavetable).
   - Added per-voice `AdsrEnvelope` (`Idle`, `Attack`, `Decay`, `Sustain`, `Release`) and 2x-oversampled 4-pole 24 dB/oct resonant Moog-style ladder lowpass filter (`MoogLadderFilter`) with smooth `tanh` saturation.
   - Added global `Lfo` pitch (semitones) and filter cutoff (octaves) modulation, velocity sensitivity for both amplitude and cutoff, and configurable voice stealing (`VoiceStealPolicy::{Oldest, Quietest, OldestOrQuietest}`).
   - Added 5 host unit tests covering all 5 waveforms, ADSR stage transitions, 4-pole ladder attenuation & resonance boost, oldest/quietest voice stealing, and velocity/LFO modulation.

2. **Automation Lanes & Pro FX Rack (`apps/moan/src/automation_fx.rs`)**:
   - Implemented `AutomationLane` with sorted `(tick, value, CurveKind::{Step, Linear, EaseInOut})` breakpoints and zero-alloc O(log N) `eval_at(tick)`.
   - Implemented zero-alloc `StereoBusCompressor` with stereo-linked `DetectorMode::{Peak, Rms}`, threshold, ratio, soft knee, attack/release ballistics, makeup gain, parallel mix, and gain-reduction metering.
   - Implemented `PingPongDelay` with tempo-synced `NoteDivision::{Half, Quarter, DottedEighth, Eighth, TripletEighth, Sixteenth}`, pre-allocated ring buffers, cross-channel ping-pong feedback, and one-pole lowpass feedback damping.
   - Implemented `FreeverbStereo` with 4 parallel damped comb filters + 2 series Schroeder allpass filters per channel (`+23`-sample stereo spread at 44.1 kHz), room size, damping, and wet/dry mix, pre-allocated at construction for zero-alloc audio processing.
   - Added 4 host unit tests covering `Step`/`Linear`/`EaseInOut` automation evaluation, compressor soft-knee & Peak/RMS gain reduction, tempo-synced left/right ping-pong echoes, and stereo-decorrelated decaying Freeverb tails.

3. **Module Wiring (`apps/moan/src/lib.rs`)**:
   - Exported `pub mod automation_fx;` and `pub mod synth_engine;`.

## Verification Results

- `cargo test --locked --no-default-features -p moan --lib`: **PASS**
  - **20/20 passed**, 0 failed, 0 ignored (9 new tests: 5 in `synth_engine`, 4 in `automation_fx`), 0 warnings in `moan`.
