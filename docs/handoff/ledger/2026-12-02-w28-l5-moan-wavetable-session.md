# Wave 28, Lane 5 — Moan Dual-Engine Wavetable + 4-Op FM Synth & Session Clip Launcher

- **Branch**: `next-wave/w28-l5-moan-wavetable-session`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `apps/moan/src/{wavetable_fm.rs,session_launcher.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w28-l5-moan-wavetable-session.md`

## Summary of Changes

1. **Dual-Engine Polyphonic Wavetable + 4-Operator FM Synthesizer (`apps/moan/src/wavetable_fm.rs`)**:
   - Implemented `#![no_std]` + `alloc` band-limited mip-mapped [`WavetableBank`] (`MIP_LEVELS = 10`, `TABLE_SIZE = 256`) with per-octave Fourier harmonic band-limiting across 5 built-in morphable frames (`Sine`, `Triangle`, `Saw`, `Square`, `VocalFormant`), smooth crossfaded mip lookup, linear frame morphing (`0.0..=1.0`), and selectable `InterpolationMode::{Linear, Cubic}` (Catmull-Rom Hermite) phase interpolation.
   - Implemented 4-Operator [`FmEngine`] supporting 8 classic DX-style routing algorithms (`SerialStack`, `DualModToStack`, `BranchToCarrier`, `ThreeModToOne`, `DualTwoOpPairs`, `OneModThreeCarriers`, `SplitStackAndCarrier`, `ParallelCarriers`), per-operator ratio/detune/level/ADSR envelopes, and 2-sample averaged Op4 self-feedback with bounded stability.
   - Implemented 16-voice [`WavetableFmSynth`] with up to 7 unison sub-voices per voice, symmetric cent detune spread, equal-power stereo width panning, per-voice master ADSR envelope, configurable `VoiceStealPolicy::{Oldest, Quietest, OldestOrQuietest}`, and a strictly **zero-allocation** `render_stereo(&mut self, out_l: &mut [f32], out_r: &mut [f32])` hot path.
   - Added 5 unit tests covering wavetable frame morphing accuracy, high-pitch (~12 kHz) band-limited anti-aliasing energy concentration (>99% in fundamental), all 8 FM algorithms under maximum feedback stability, unison stereo decorrelation, and oldest/quietest voice stealing.

2. **Ableton-Style Session View Clip Launcher (`apps/moan/src/session_launcher.rs`)**:
   - Implemented `#![no_std]` + `alloc` [`SessionLauncher`] managing a Tracks × Scenes grid of [`ClipSlot`]s (`Empty`, `Stopped`, `Queued`, `Playing`, `Stopping`), per-track `arm`/`mute`/`solo` (with solo-overrides-mute audibility), and per-scene names with optional tempo (BPM) and time-signature overrides.
   - Implemented global [`LaunchQuantization`] (`None`, `Quarter`, `Half`, `Bar1`, `Bar2`, `Bar4`) synchronized to a beat/tick clock (`advance_ticks`, `DEFAULT_PPQN = 960`) processing queued launches, stops, scene overrides, and follow actions in exact chronological tick order.
   - Implemented per-clip [`FollowAction`] (`None`, `Stop`, `PlayAgain`, `Next`, `Previous`, `First`, `Last`, `Random`, `Other`) with deterministic SplitMix64 PRNG seed and bar-duration trigger.
   - Implemented `trigger_clip`, `trigger_scene`, `stop_track`, and `stop_all_clips` returning structured [`LauncherEvent`]s.
   - Added 3 unit tests covering exact quantized launch/stop boundary timing, multi-track scene launches with tempo/time-signature overrides and empty-slot track stopping, track arm/mute/solo, and chained/deterministic follow actions (`Next`, `Previous`, `PlayAgain`, `Random`, `Other`).

3. **Module Wiring (`apps/moan/src/lib.rs`)**:
   - Exported `pub mod session_launcher;` and `pub mod wavetable_fm;`.

## Verification Results

- `cargo test --no-default-features -p moan --lib`: **PASS**
  - **82/82 passed**, 0 failed, 0 ignored (8 new tests: 5 in `wavetable_fm`, 3 in `session_launcher`), 0 warnings in `moan`.
