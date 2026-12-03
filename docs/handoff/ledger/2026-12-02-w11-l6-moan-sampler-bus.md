# Wave 11, Lane 6 — Moan Sampler Slicer, MIDI CC Learn & Sidechain Routing Matrix

- **Branch**: `next-wave/w11-l6-moan-sampler-bus`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Write Scope**: `apps/moan/src/{sampler_slicer.rs,midi_learn.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w11-l6-moan-sampler-bus.md`

## Summary of Changes

1. **Transient Beat Slicer & Velocity-Layered Multi-Sample Sampler (`apps/moan/src/sampler_slicer.rs`)**:
   - Implemented `#![no_std]` energy-flux transient onset detector (`detect_transients_mono`, `detect_transients_stereo`, `slice_beats_mono`, `slice_beats_stereo`) with configurable `TransientConfig` (window/hop size, sensitivity, adaptive local flux threshold, noise floor, and `min_slice_gap_samples`).
   - Implemented velocity-layered multi-sample `SampleZone` mapping with `root_note`, inclusive `key_low..=key_high` and `vel_low..=vel_high` ranges, semitone/cent/sample-rate pitch-ratio resampling, `LoopMode::{OneShot, Forward}` loop points, and linear sample interpolation.
   - Implemented choke groups (`choke_group: Option<u8>`): triggering a zone in group `G` immediately ramps down and silences all active voices in group `G` over a configurable de-click ramp (`DEFAULT_CHOKE_RAMP_SAMPLES = 64`).
   - Implemented zero-allocation audio-thread `Sampler::render_block` and `Sampler::render_block_additive` over a fixed-capacity 32-voice pool (`MAX_SAMPLER_VOICES = 32`), plus `load_sliced_buffer` chromatic pad mapping.
   - Added 5 unit tests covering transient slicing & min-gap enforcement, velocity-layer selection & octave pitch resampling, forward loop sustain & release, hi-hat choke groups, and end-to-end chromatic sliced pad mapping.

2. **MIDI CC Learn Controller & Sidechain Routing Matrix (`apps/moan/src/midi_learn.rs`)**:
   - Implemented `MidiLearnState` with target `ParamId` arming (`arm`, `arm_with_options`, `cancel_learn`), incoming `(channel, cc)` capture, persisted `MidiCcMapping` with `min`/`max` bounds, bipolar center-detent mode (CC 64 -> midpoint), `MappingCurve::{Linear, Exponential, Logarithmic, SCurve}` scaling, and O(1) zero-allocation lookup table (`16 * 128`).
   - Implemented `SidechainMatrix` for directed `source -> target` compressor key routing with linear gain, per-route 1-pole high-pass filter (`hpf_hz`), strict cycle prevention rejecting both self-loops and transitive cycles (`SidechainError::CycleDetected`), and zero-allocation `process_key_block` key-bus rendering.
   - Added 4 unit tests covering MIDI Learn arm/capture/persist/lookup, S-curve & logarithmic monotonicity, sidechain self-loop & transitive cycle rejection, and 500 Hz HPF attenuation of low-frequency vs high-frequency key signals.

3. **Module Wiring (`apps/moan/src/lib.rs`)**:
   - Exported `pub mod midi_learn;` and `pub mod sampler_slicer;`.

## Verification Results

- `cargo test --locked --no-default-features -p moan --lib`: **PASS**
  - **38/38 passed**, 0 failed, 0 ignored (9 new tests: 5 in `sampler_slicer`, 4 in `midi_learn`), 0 warnings in `moan`.
