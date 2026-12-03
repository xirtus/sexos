# Wave 26, Lane 6 — Splicy On-Device Local AI Captions & Auto-Chapter Segmentation

- **Branch**: `next-wave/w26-l6-splicy-local-ai-captions`
- **Exclusive write scope**: `apps/splicy/src/local_ai_captions.rs`, `apps/splicy/src/lib.rs`, `docs/handoff/ledger/2026-12-02-w26-l6-splicy-local-ai-captions.md`
- **Status**: COMPLETE

---

## 1. Zero-Cloud On-Device Caption Engine (`apps/splicy/src/local_ai_captions.rs`)

- Pure `no_std` + `alloc` with `#![forbid(unsafe_code)]`; zero cloud API dependencies.
- **`LocalCaptionEngine`** & **`TimedWord`**:
  - Consumes timestamped STT words + diarized `speaker_id`s and binds directly to Scarlet `BrandStyle` presets (palette, caption position, font size, active-word highlight color).
  - Supports three layout presets via **`CaptionLayoutStyle`**:
    - `WordHighlightKaraoke`: punchy single-line active-word bursts (`<= 26` chars/line, active-word highlight spans).
    - `TwoLineBroadcastSafe`: EBU/Netflix-style 2-line broadcast cues (`32..=42` chars/line, `17` CPS cap, rapid-exchange dialogue line breaks prefixed with `"- "`).
    - `VerticalShorts9x16`: tight 9:16 mobile safe-zone cues (`<= 16` chars/line, centered, bold pop).
  - Emits **`StyledCaptionCue`**s with per-word **`ActiveWordSpan`**s (`line_index`, `char_start..char_end`, `start_ms..end_ms`, `speaker_id`, `speaker_color`, `highlight_color`) and `active_word_at(time_ms)` playhead lookup.
  - Enforces reading-speed CPS caps and minimum cue durations by extending into trailing silence gaps without ever overlapping subsequent cues; converts cleanly to `SubtitleTrack` for `.srt`/`.vtt` export and QA.
  - Speaker-change handling (`SpeakerChangeBehavior::{NewCue, DialogueLineBreak}`) prevents two speakers from sharing a line and assigns deterministic high-contrast speaker colors.
  - Optional filler-word stripping (`"um"`, `"uh"`, `"like"`, `"er"`, `"erm"`, `"ah"`, `"hmm"`, etc., case/punctuation insensitive) while keeping exact original `(start_ms, end_ms)` timeline sync on every kept word.

## 2. On-Device TextTiling Auto-Chapter Segmentation

- **`detect_auto_chapters`** & **`AutoChapter`**:
  - Implements deterministic lexical-cohesion TextTiling (stopword filtering, lightweight suffix stemming, adjacent block-window cosine similarity, valley depth scoring, adaptive `mean + sigma * std` thresholding, and sentence-boundary snapping).
  - Enforces YouTube chapter rules (`00:00` start, `>= 10 s` minimum chapter spacing) and integrates directly with `editorial::generate_youtube_chapters` via `format_auto_chapters_youtube`.
  - Extracts concise TF-IDF-weighted titles from each chapter's most distinctive content keywords with zero cloud calls.

## 3. Exports (`apps/splicy/src/lib.rs`)

- Exported `pub mod local_ai_captions;` and re-exported `LocalCaptionEngine`, `TimedWord`, `CaptionLayoutStyle`, `StyledCaptionCue`, `ActiveWordSpan`, `AutoChapter`, `TextTilingConfig`, `detect_auto_chapters`, `format_auto_chapters_youtube`, and related helpers.

---

## Verification

- `cargo test --locked --no-default-features -p splicy --lib`: **123 passed, 0 failed, 0 new warnings** (including **8** new `local_ai_captions::tests` covering Karaoke/BroadcastSafe/VerticalShorts wrapping & CPS caps, speaker-change dialogue line breaks & colors, filler-word stripping with timeline sync, TextTiling multi-topic & single-topic chaptering, and YouTube `00:00` / `>= 10 s` enforcement).
