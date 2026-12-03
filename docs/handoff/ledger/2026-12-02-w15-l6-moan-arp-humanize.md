# Wave 15, Lane 6 — Moan Polyphonic Arpeggiator & Groove MIDI Humanizer

- **Branch**: `next-wave/w15-l6-moan-arp-humanize`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Write Scope**: `apps/moan/src/{arpeggiator.rs,midi_humanize.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w15-l6-moan-arp-humanize.md`

## Summary of Changes

1. **Tempo-Synced Polyphonic Arpeggiator (`apps/moan/src/arpeggiator.rs`)**:
   - Implemented `#![no_std]` + `alloc` `Arpeggiator` with `ArpMode::{Up, Down, UpDown, DownUp, Order, Chord, Random}` (deterministic `XorShift64*` PRNG).
   - Supported straight and triplet note divisions (`ArpRate::{Quarter, Eighth, Sixteenth, ThirtySecond, QuarterTriplet, EighthTriplet, SixteenthTriplet, ThirtySecondTriplet}`), octave span `1..=4`, gate length `5..=100%`, MPC-style pair swing `50..=75%`, per-step ratchet/retrigger `1..=4`, and hardware-style latch/hold mode.
   - Implemented sample-accurate, drift-free block processing via `Arpeggiator::advance(num_samples, bpm, sample_rate) -> &[ArpEvent]`.
   - Added 3 unit tests covering `Up`/`Down`/`UpDown`/`DownUp`/`Order`/`Chord` sequences, octave span + latch + ratchet + immediate unlatch Note-Off, and swing + triplets + gate + deterministic `Random`.

2. **Groove-Template MIDI Humanizer & Scale-Lock Quantizer (`apps/moan/src/midi_humanize.rs`)**:
   - Implemented `GrooveTemplate` with cyclic per-step timing/velocity extraction from reference MIDI clips (`extract_from_clip`), built-in presets (`mpc_16th_swing`, `laid_back`, `push`, `straight`), and strength-scaled application (`0..=100%`).
   - Implemented bounded deterministic micro-timing & velocity humanization (`HumanizeConfig`, `humanize_notes`) supporting both `JitterDistribution::Triangular` and pure `no_std` `JitterDistribution::BoxMuller` (Gaussian scaled by `1/3` and clamped to `[-1.0, 1.0]`).
   - Implemented `ScaleLock` quantizer supporting `MusicalScale::{Major, Minor, Dorian, Phrygian, Pentatonic, Blues, Chromatic}` with nearest-degree snapping across `0..=127`.
   - Added 3 unit tests covering groove extraction/application round-trip & presets, bounded deterministic jitter for both distributions, and exhaustive scale-lock snapping across all 7 scales + end-to-end humanize pipeline.

3. **Module Wiring (`apps/moan/src/lib.rs`)**:
   - Exported `pub mod arpeggiator;` and `pub mod midi_humanize;`.

## Verification Results

- `cargo test --locked --no-default-features -p moan --lib`: **PASS**
  - **51/51 passed**, 0 failed, 0 ignored (6 new tests: 3 in `arpeggiator`, 3 in `midi_humanize`), 0 warnings in `moan`.
