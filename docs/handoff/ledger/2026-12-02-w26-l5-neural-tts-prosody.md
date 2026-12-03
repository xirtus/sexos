# Wave 26, Lane 5 — On-Device Text-to-Speech G2P, Prosody & Formant Synthesizer

- **Branch**: `next-wave/w26-l5-neural-tts-prosody`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `crates/sex-voice/src/{phoneme_g2p.rs,tts_synthesizer.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w26-l5-neural-tts-prosody.md`

## Summary of Changes

1. **Deterministic Text Normalizer & English G2P (`crates/sex-voice/src/phoneme_g2p.rs`)**:
   - `#![no_std]` + `alloc`, zero new crate dependencies.
   - Implemented `normalize_text_for_tts` and `expand_integer` supporting integers `0..=999_999` (with comma grouping and decimal expansion), `$` currency (`$42.50`, `$1`), `%` percentages (`12.5%`, `100%`), and common abbreviations/units (`Dr.`, `St.`, `Mr.`, `Mrs.`, `Ms.`, `Prof.`, `Ave.`, `ms`, `Hz`, `kHz`, `MHz`, `GHz`, `dB`, plus attached forms like `16ms`, `440Hz`).
   - Implemented `text_to_phonemes` emitting 39-phoneme ARPAbet `Phoneme` tokens (`PhonemeToken`) with lexical stress (`0` none, `1` primary, `2` secondary) and clause-aware punctuation pause markers (`PauseKind::{Short, Period, Question, Exclamation}`), combining a compile-time `const LEXICON` with a rule-based English letter-to-sound fallback (digraphs/trigraphs, silent-`e` lengthening, soft `c`/`g`, suffixes).
   - Added 3 unit tests covering `0..=999_999` integer expansion, currency/percent/abbreviation normalization, and lexicon + rule G2P with stress and pause markers.

2. **Prosody Predictor & 24 kHz Klatt Formant PCM Synthesizer (`crates/sex-voice/src/tts_synthesizer.rs`)**:
   - `#![no_std]` + `alloc` with pure-`core` math (`sin_f32`, `cos_f32`, `exp_f32`, `tanh_f32`) and zero external dependencies.
   - Implemented `VoiceProfile` (with `default()`, `warm_baritone()`, `bright_soprano()`, and `sanitized()` clamping for non-finite/out-of-range parameters), `ProsodyFrame`, and `TtsEngine`.
   - `plan_prosody` predicts clause-level F0 contours (declarative fall, question rise, exclamation, comma continuation), stressed-syllable pitch/duration boosts, phrase-final lengthening, and speaking-rate scaling across `0.5×..=2.5×`.
   - `synthesize_prosody` / `synthesize_text` / `synthesize_text_i16` generate click-free 24 kHz mono PCM via a Klatt-style parallel 3-formant (`F1`/`F2`/`F3`) unity-peak-normalized 2-pole resonator bank, continuous-phase $C^1$-smooth Rosenberg glottal pulse + deterministic xorshift32 fricative noise excitation, 6 ms exponential coarticulation smoothing, DC blocker, raised-cosine utterance fades, and soft `tanh` limiting in `[-1.0, 1.0]`.
   - Added 4 unit tests covering question-vs-statement F0 contours and stress boost, speaking-rate duration scaling & clamping, bounded finite click-free 24 kHz `f32`/`i16` PCM synthesis, and `VoiceProfile` sanitization.

3. **Crate Exports (`crates/sex-voice/src/lib.rs`)**:
   - Added `extern crate alloc;` and exported `pub mod phoneme_g2p;` and `pub mod tts_synthesizer;`.

## Verification Results

- `cargo test --locked -p sex-voice`: **PASS**
  - **11/11 passed**, 0 failed, 0 ignored (7 new tests: 3 in `phoneme_g2p`, 4 in `tts_synthesizer`; 4 existing codec tests retained), 0 warnings in `sex-voice`.
