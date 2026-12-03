# Wave 21, Lane 5 — Voice Live Push-to-Talk Dictation Pipeline

- **Branch**: `next-wave/w21-l5-voice-live-dictation`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `apps/voice/src/{live_dictation.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w21-l5-voice-live-dictation.md`

## Summary of Changes

1. **Unified Live Dictation Pipeline (`apps/voice/src/live_dictation.rs`)**:
   - Implemented `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` `VoiceDictationPipeline` wiring `PttController` (`Hold V` / `Super+Space` / `Esc`) → `StreamVad` (adaptive minimum-statistics noise floor + pre-roll syllable capture, locked to 128-sample STFT hops) → `SpectralDenoiser` (256-point 50%-overlap STFT Wiener noise suppression) → `VoiceCommandParser` & `VoiceIntentRouter`.
   - Ambient audio streamed while `Idle` continuously calibrates `StreamVad`'s noise floor, fills the pre-roll ring, and seeds `SpectralDenoiser`'s noise PSD so speech onset rescues leading syllables cleanly while rejecting stationary background noise.
   - Implemented `VoiceCommandParser` recognizing natural spoken punctuation (`period`, `comma`, `new line`, `question mark`, `exclamation mark`/`point`, `colon`, `semicolon`, `new paragraph`) and OS desktop voice-actions (`undo that`, `open spotlight`, `toggle do not disturb`, `mute audio`) while passing normal prose cleanly to the focused app's text input.
   - Implemented `DictationStats` tracking `utterances`, `pre_roll_frames_rescued`, `noise_suppressed_frames`, `commands_executed`, and running `avg_latency_ms`.
   - Added 6 end-to-end unit tests covering `Hold V` press/release with pre-roll + spectral denoising, silence/stationary-noise rejection, natural punctuation expansion, OS desktop voice action extraction, `Super+Space` auto-endpointing & multi-utterance stats accounting, and `Esc` cancel/reset.

2. **Module Export (`apps/voice/src/lib.rs`)**:
   - Exported `pub mod live_dictation;` and re-exported `DesktopVoiceAction`, `DictationEvent`, `DictationOutcome`, `DictationStats`, `ParsedTranscript`, `VoiceCommandParser`, `VoiceDictationConfig`, and `VoiceDictationPipeline`.

## Verification Results

- `cargo test --locked --no-default-features -p voice --lib`: **PASS**
  - **30/30 passed** (6 new tests in `live_dictation::tests`), 0 failed, 0 ignored, 0 warnings in `voice`.
- `cargo check --locked -p voice --target x86_64-sex-app.json -Zbuild-std=core,alloc -Zjson-target-spec`: **PASS**
  - Compiled cleanly for bare-metal SexOS with **0 warnings** in `voice`.
