# Wave 35 Lane 6 Handoff Ledger — Moan Live Wavetable-FM & Session Clip Launcher UI Controller

- **Lane:** W35-L6
- **Branch:** `next-wave/w35-l6-moan-synth-ui`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Date:** 2026-12-03

## Summary

Implemented Moan DAW's `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` Live Wavetable-FM & Session Clip Launcher UI Controller in `apps/moan/src/synth_session_ui.rs` and wired `pub mod synth_session_ui;` into `apps/moan/src/lib.rs`.

## Architecture & Key Types

- **`SynthSessionUi`**: Unified live UI controller owning `wavetable_fm::WavetableFmSynth` and `session_launcher::SessionLauncher`, dispatching `DawUiAction` commands into structured `DawActionOutcome` results (`launcher_events` + `state_changed`).
- **`SynthEngineMode`** (`Wavetable` / `Fm4Op` / `Dual`) & **`SynthPanelState`**:
  - Switches synthesis engine mode while preserving dual-mode WT/FM blend levels.
  - Controls wavetable morph (`0.0..=1.0`), interpolation mode, 4-op FM algorithm (`0..=7`), Op4 self-feedback, per-operator ratio/detune/level, unison voices (`1..=MAX_UNISON`), detune cents, stereo spread (`0.0..=1.0`), master gain, and master ADSR.
  - Routes MIDI `NoteOn` / `NoteOff` / `Panic` and CC macros (`CC1` morph, `CC7` volume, `CC71` FM feedback, `CC74` unison detune, `CC75` stereo spread, `CC76` FM algorithm, `CC120`/`CC123` panic).
  - Renders NaN/Inf-sanitized stereo audio via `render_stereo` / `render_stereo_frames` with live L/R peak metering.
- **`SessionGridViewModel`** (`ClipPadViewModel`, `TrackHeaderViewModel`, `SceneRowViewModel`):
  - Clickable clip pad launch/stop with quantization (`ClickClipSlot` stops an already-playing clip or triggers/stops quantized), full scene launch (`TriggerScene`) with tempo & time-signature overrides, track arm/mute/solo toggles with solo-overrides-mute audibility, live follow-action editing (`EditFollowAction`), and transport clock stepping (`AdvanceTicks`).
  - Emits row-major pad-grid view-model snapshots with bar/beat transport coordinates, active/queued scene counts, and per-pad audibility/selection state.

## Files Changed

- `apps/moan/src/synth_session_ui.rs` (new — 9 unit tests)
- `apps/moan/src/lib.rs` (added `pub mod synth_session_ui;`)
- `docs/handoff/ledger/2026-12-03-w35-l6-moan-synth-ui.md` (new)

## Verification Results

- `cargo test --no-default-features -p moan --lib`: **PASS** — `91 passed; 0 failed; 0 ignored` (including all 9 new `synth_session_ui::tests::*` unit tests).
- `cargo rustc --no-default-features -p moan --lib -- -D warnings`: **PASS** — 0 warnings in `moan`.
