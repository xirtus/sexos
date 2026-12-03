# Wave 9, Lane 5 — Splicy × Scarlet Core AI Brain & Editorial Engine

- **Branch**: `next-wave/w9-l5-splicy-scarlet-ai`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `apps/splicy/src/{ai_index.rs,ai_router.rs,brand_style.rs,shorts.rs,editorial.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w9-l5-splicy-scarlet-ai.md`

## Summary of Changes

All five new modules are `no_std` + `alloc` compatible and strictly `#![forbid(unsafe_code)]`, mounted and re-exported from `apps/splicy/src/lib.rs`:

1. **`apps/splicy/src/ai_index.rs` — Multimodal 30–120 Min Video/Audio Indexer**:
   - `LumaHistogram` (64-bin Rec.709 integer luma histogram with normalized L1 distance) and `detect_scene_cuts` with configurable threshold and minimum shot-length debounce.
   - `IndexedWord` & `TranscriptSegment` supporting word-timed speech transcripts and bridging directly to `sex_splice::transcript::Transcript`.
   - `detect_silence_spans` & `detect_silence_from_rms_db` (`SilenceDetectorConfig { min_silence_ms, threshold_db, frame_ms, keep_margin_ms }`) for automatic dead-air detection.
   - `detect_filler_words` (single-word `um`/`uh`/`like` and multi-word `you know`/`i mean`/`sort of`/`kind of`) and `detect_retakes` (repeated opening phrase / false-start detector).
   - `EditCutList` & `MultimodalIndex` (up to `MAX_INDEX_DURATION_MS = 120 min`) emitting sorted, merged non-destructive deletions convertible to `sex_splice::transcript::SourceCut`.

2. **`apps/splicy/src/ai_router.rs` — Mix-and-Match AI Model Router & Markdown Skills**:
   - `AiModelRouter` mapping `EditJob::{Transcribe, RoughCut, ColorLook, ShortsExtract, MotionGfx, Chapters}` to local (`Zebra`, `WhisperLocal`, `Ollama`) or remote (`Claude`, `Gemini`, `OpenAI`) `ModelEndpoint`s with ordered fallback chains and `local_only` offline enforcement.
   - `parse_markdown_skill` & `SkillRegistry` parsing `.md` frontmatter (`name`, `trigger`, `model`, optional `job`, `description`) and ordered prompt steps, bundled with built-in `/dialogue-pass` and `/shorts-pack` skills.
   - `AiJobSession` & `RedirectDirective` mid-edit steering queue allowing interruption/steering of running AI jobs and optional provider switching without losing already committed non-destructive `EditCutList` cuts.

3. **`apps/splicy/src/brand_style.rs` — Reusable Brand Styles**:
   - `BrandStyle` bundling `BrandPalette` (`RgbaColor` with `#RRGGBB`/`#RRGGBBAA` hex codec), `FontSpec`, `TransitionSpec`, `CaptionStyle` (`CaptionPosition`, `font_size_px`, `highlight_active_word`, `highlight_color`), `SfxStingerRef`s, and `ColorGrade`.
   - Deterministic dependency-free `BrandStyle::serialize` / `BrandStyle::deserialize` using IEEE-754 hex floats for exact round-tripping.
   - One-click `BrandStyle::apply_to_project(&mut ProjectStyleState)` returning a `BrandApplicationReport`.

4. **`apps/splicy/src/shorts.rs` — Auto Vertical 9:16 Shorts & Smart Reframer**:
   - `extract_top_shorts(words, energy_frames_db, frame_ms, ShortsConfig { min_s: 15, max_s: 60, count, min_gap_s })` scoring sentence-aligned highlight windows by opening hook cues, audio energy, and speaking cadence with greedy non-maximum suppression.
   - `SmartReframer` computing even-aligned 9:16 `CropRect`s across 16:9 frames via an analytical critically-damped 1D spring tracker (zero overshoot, deadzone jitter suppression, strict frame-bounds clamping).

5. **`apps/splicy/src/editorial.rs` — Footage Notes, Split-Screen B-Roll, Motion Graphics, YouTube Chapters & X9 Remote Edit**:
   - `FootageNote` & `FootageNoteBook` for timestamped, categorized, resolvable pre-edit raw footage annotations.
   - `generate_split_screen_layout` supporting 50/50 side-by-side, 50/50 top/bottom, 70/30 split, and 4-corner PiP B-roll layouts.
   - `MotionGraphicSpec`, `TitleKeyframe`, `Easing::{Linear, EaseIn, EaseOut, EaseInOut}`, and `lower_third_preset` with timestamp interpolation (`sample_at`).
   - `generate_youtube_chapters` formatting `00:00 Intro\n...` (and `H:MM:SS` for >=1h videos) while enforcing YouTube's `00:00` start and `>= 10s` chapter span rules in both strict and `auto_fix` modes.
   - `X9EditDeltaPacket` binary `SXP9` remote laptop-to-desktop edit delta wire codec (`CutRange`, `ApplyBrandStyle`, `AddNote`, `SetChapter`, `UpdateCrop`) protected by IEEE 802.3 CRC32 checksum verification.

## Verification Results

- `cargo test --locked --no-default-features --lib -p splicy`: **PASS** (58 passed, 0 failed, 0 warnings in `splicy` — includes 14 new unit tests across `ai_index`, `ai_router`, `brand_style`, `shorts`, and `editorial`).
