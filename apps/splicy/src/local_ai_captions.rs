// SPDX-License-Identifier: GPL-3.0-only
//! On-device Local AI Captions & Auto-Chapter Segmentation for Splicy.
//!
//! Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]`, zero-cloud caption and
//! chapter generation:
//! - [`LocalCaptionEngine`]: consumes timestamped STT [`TimedWord`]s with
//!   speaker IDs and generates reading-speed-safe (CPS-capped), speaker-colored
//!   [`StyledCaptionCue`]s with per-word [`ActiveWordSpan`] highlights bound to
//!   Scarlet [`BrandStyle`] presets.
//! - Three layout modes ([`CaptionLayoutStyle`]):
//!   - [`CaptionLayoutStyle::WordHighlightKaraoke`]
//!   - [`CaptionLayoutStyle::TwoLineBroadcastSafe`]
//!   - [`CaptionLayoutStyle::VerticalShorts9x16`]
//! - Optional filler-word stripping (`"um"`, `"uh"`, `"like"`, etc.) that
//!   preserves exact timeline synchronization for every kept word.
//! - On-device lexical-cohesion TextTiling topic-boundary detector
//!   ([`detect_auto_chapters`]) producing YouTube-valid [`AutoChapter`]s
//!   (`00:00` start, `>= 10 s` spacing, TF-IDF-style concise title extraction).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::brand_style::{BrandStyle, CaptionPosition, RgbaColor};
use crate::editorial::{
    format_chapter_timestamp, generate_youtube_chapters, ChapterMarker, YouTubeChapterError,
    YOUTUBE_MIN_CHAPTER_GAP_MS,
};
use crate::subtitles::{SubtitleCue, SubtitleTrack, DEFAULT_MAX_CPS};

/// Default maximum pause (ms) between consecutive words before forcing a new cue.
pub const DEFAULT_MAX_PAUSE_MS: u64 = 750;
/// Default minimum TextTiling lexical depth score required to open a new chapter.
pub const DEFAULT_MIN_DEPTH_SCORE: f64 = 0.25;
/// Default TextTiling block size in words.
pub const DEFAULT_TILING_BLOCK_WORDS: usize = 12;

/// Built-in high-contrast speaker color palette (used when multiple speakers are present).
const DEFAULT_SPEAKER_PALETTE: [RgbaColor; 6] = [
    RgbaColor::rgb(248, 249, 252), // Speaker 0: crisp white
    RgbaColor::rgb(255, 204, 51),  // Speaker 1: Scarlet gold
    RgbaColor::rgb(0, 224, 255),   // Speaker 2: electric cyan
    RgbaColor::rgb(255, 110, 148), // Speaker 3: coral rose
    RgbaColor::rgb(122, 245, 152), // Speaker 4: mint green
    RgbaColor::rgb(196, 154, 255), // Speaker 5: soft violet
];

/// Single-word disfluencies eligible for optional filler stripping.
const FILLER_WORDS: &[&str] = &[
    "um", "umm", "uh", "uhh", "er", "erm", "ah", "ahh", "hmm", "like",
];

/// Common English stopwords ignored during TextTiling lexical cohesion and title extraction.
const STOPWORDS: &[&str] = &[
    "a", "about", "above", "after", "again", "against", "all", "am", "an", "and", "any", "are",
    "as", "at", "be", "because", "been", "before", "being", "below", "between", "both", "but",
    "by", "can", "could", "did", "do", "does", "doing", "down", "during", "each", "few", "for",
    "from", "further", "get", "got", "had", "has", "have", "having", "he", "her", "here", "hers",
    "herself", "him", "himself", "his", "how", "i", "if", "in", "into", "is", "it", "its",
    "itself", "just", "know", "let", "like", "make", "may", "me", "more", "most", "much", "my",
    "myself", "no", "nor", "not", "now", "of", "off", "on", "once", "one", "only", "or", "other",
    "our", "ours", "ourselves", "out", "over", "own", "really", "right", "same", "say", "see",
    "she", "should", "so", "some", "such", "take", "than", "that", "the", "their", "theirs",
    "them", "themselves", "then", "there", "these", "they", "thing", "things", "think", "this",
    "those", "through", "to", "too", "uh", "um", "under", "until", "up", "use", "very", "want",
    "was", "way", "we", "well", "were", "what", "when", "where", "which", "while", "who", "whom",
    "why", "will", "with", "would", "yeah", "yes", "you", "your", "yours", "yourself",
];

// ---------------------------------------------------------------------------
// Core Data Types
// ---------------------------------------------------------------------------

/// A single timestamped STT word with speaker diarization ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimedWord {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker_id: u32,
}

impl TimedWord {
    /// Creates a new [`TimedWord`], guaranteeing `end_ms >= start_ms`.
    pub fn new(text: impl Into<String>, start_ms: u64, end_ms: u64, speaker_id: u32) -> Self {
        Self {
            text: text.into(),
            start_ms,
            end_ms: end_ms.max(start_ms),
            speaker_id,
        }
    }

    /// Word duration in milliseconds.
    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

/// Caption layout preset controlling line wrapping, max lines, CPS, and speaker breaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptionLayoutStyle {
    /// Punchy active-word highlight karaoke captions (short single/dual-line bursts).
    WordHighlightKaraoke,
    /// Broadcast-safe 2-line captions (up to 42 chars/line, EBU/Netflix style).
    TwoLineBroadcastSafe,
    /// Tight 9:16 vertical shorts safe-zone captions (<= 16 chars/line, bold pop).
    VerticalShorts9x16,
}

/// How speaker transitions are formatted inside captions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeakerChangeBehavior {
    /// Always start a new cue when the speaker changes.
    NewCue,
    /// Put the new speaker on a fresh line prefixed with `"- "` when within the line
    /// budget and pause window; otherwise start a new cue. Never shares a line.
    DialogueLineBreak,
}

/// Configuration for [`LocalCaptionEngine`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptionEngineConfig {
    pub layout: CaptionLayoutStyle,
    pub max_chars_per_line: usize,
    pub max_lines: usize,
    pub max_words_per_cue: usize,
    pub max_cps: u32,
    pub min_cue_duration_ms: u64,
    pub max_pause_ms: u64,
    pub strip_filler_words: bool,
    pub speaker_change: SpeakerChangeBehavior,
    pub highlight_active_word: bool,
}

impl CaptionEngineConfig {
    /// Returns layout-appropriate defaults tuned for `layout` and `brand`.
    pub fn for_layout(layout: CaptionLayoutStyle, brand: &BrandStyle) -> Self {
        let brand_chars = (brand.captions.max_chars_per_line as usize).max(10);
        match layout {
            CaptionLayoutStyle::WordHighlightKaraoke => Self {
                layout,
                max_chars_per_line: brand_chars.min(26),
                max_lines: 1,
                max_words_per_cue: 5,
                max_cps: DEFAULT_MAX_CPS,
                min_cue_duration_ms: 300,
                max_pause_ms: 650,
                strip_filler_words: false,
                speaker_change: SpeakerChangeBehavior::NewCue,
                highlight_active_word: true,
            },
            CaptionLayoutStyle::TwoLineBroadcastSafe => Self {
                layout,
                max_chars_per_line: brand_chars.clamp(32, 42),
                max_lines: 2,
                max_words_per_cue: 16,
                max_cps: 17,
                min_cue_duration_ms: 700,
                max_pause_ms: DEFAULT_MAX_PAUSE_MS,
                strip_filler_words: false,
                speaker_change: SpeakerChangeBehavior::DialogueLineBreak,
                highlight_active_word: brand.captions.highlight_active_word,
            },
            CaptionLayoutStyle::VerticalShorts9x16 => Self {
                layout,
                max_chars_per_line: brand_chars.min(16),
                max_lines: 2,
                max_words_per_cue: 4,
                max_cps: DEFAULT_MAX_CPS,
                min_cue_duration_ms: 250,
                max_pause_ms: 550,
                strip_filler_words: false,
                speaker_change: SpeakerChangeBehavior::NewCue,
                highlight_active_word: true,
            },
        }
    }
}

/// Active-word highlight span within a [`StyledCaptionCue`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveWordSpan {
    /// Original word text as rendered in the cue.
    pub text: String,
    /// Zero-based line index inside [`StyledCaptionCue::lines`].
    pub line_index: usize,
    /// Character start offset within [`StyledCaptionCue::text`].
    pub char_start: usize,
    /// Exclusive character end offset within [`StyledCaptionCue::text`].
    pub char_end: usize,
    /// Inclusive word start time on the timeline (ms).
    pub start_ms: u64,
    /// Exclusive word end time on the timeline (ms).
    pub end_ms: u64,
    /// Diarized speaker ID for this word.
    pub speaker_id: u32,
    /// Resolved color for this speaker.
    pub speaker_color: RgbaColor,
    /// Active highlight color (from Scarlet [`BrandStyle`]).
    pub highlight_color: RgbaColor,
}

/// A formatted, speaker-colored, reading-speed-safe caption cue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyledCaptionCue {
    pub index: usize,
    pub start_ms: u64,
    pub end_ms: u64,
    pub lines: Vec<String>,
    pub text: String,
    pub speaker_id: u32,
    pub speaker_color: RgbaColor,
    pub highlight_color: RgbaColor,
    pub position: CaptionPosition,
    pub font_size_px: u16,
    pub layout: CaptionLayoutStyle,
    pub highlight_active_word: bool,
    pub word_spans: Vec<ActiveWordSpan>,
}

impl StyledCaptionCue {
    /// Cue duration in milliseconds.
    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    /// Visible character count (excluding `\n` and `\r`).
    pub fn visible_char_count(&self) -> usize {
        self.text
            .chars()
            .filter(|&c| c != '\n' && c != '\r')
            .count()
    }

    /// Reading speed in hundredths of a character per second (CPS × 100).
    pub fn cps_x100(&self) -> Option<u64> {
        let dur = self.duration_ms();
        if dur == 0 {
            return None;
        }
        let chars = self.visible_char_count() as u128;
        let scaled = (chars * 100_000 + (dur as u128) / 2) / (dur as u128);
        Some(scaled.min(u64::MAX as u128) as u64)
    }

    /// Returns `true` if this cue exceeds `max_cps`.
    pub fn exceeds_cps(&self, max_cps: u32) -> bool {
        let dur = self.duration_ms();
        if dur == 0 {
            return self.visible_char_count() > 0;
        }
        (self.visible_char_count() as u128) * 1000 > (max_cps as u128) * (dur as u128)
    }

    /// Returns the active word span at timeline `time_ms` (`[start_ms, end_ms)`),
    /// or the nearest preceding word inside the cue if `time_ms` falls in an
    /// inter-word gap while the cue is still on screen.
    pub fn active_word_at(&self, time_ms: u64) -> Option<&ActiveWordSpan> {
        if time_ms < self.start_ms || time_ms >= self.end_ms || self.word_spans.is_empty() {
            return None;
        }
        if let Some(exact) = self
            .word_spans
            .iter()
            .find(|w| w.start_ms <= time_ms && time_ms < w.end_ms)
        {
            return Some(exact);
        }
        self.word_spans
            .iter()
            .rev()
            .find(|w| w.start_ms <= time_ms)
            .or_else(|| self.word_spans.first())
    }

    /// Converts this styled cue into a standard [`SubtitleCue`] for SRT/VTT export.
    pub fn to_subtitle_cue(&self) -> SubtitleCue {
        SubtitleCue::new(self.start_ms, self.end_ms, self.text.clone())
    }
}

/// Report returned by [`LocalCaptionEngine::generate_captions`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptionGenerationOutput {
    pub cues: Vec<StyledCaptionCue>,
    pub input_word_count: usize,
    pub kept_word_count: usize,
    pub stripped_filler_count: usize,
}

impl CaptionGenerationOutput {
    /// Converts all generated cues into a [`SubtitleTrack`] (for `.srt`/`.vtt` export & QA).
    pub fn to_subtitle_track(&self) -> SubtitleTrack {
        SubtitleTrack::from_cues(self.cues.iter().map(StyledCaptionCue::to_subtitle_cue).collect())
    }
}

// ---------------------------------------------------------------------------
// Auto-Chapter Types & TextTiling Configuration
// ---------------------------------------------------------------------------

/// Configuration for the on-device TextTiling topic-boundary detector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextTilingConfig {
    /// Number of words per pseudo-sentence block.
    pub block_words: usize,
    /// Number of blocks per left/right comparison window (`k`).
    pub window_blocks: usize,
    /// Minimum depth score floor to accept a topic boundary.
    pub min_depth_score: f64,
    /// Standard-deviation multiplier above mean depth score (`mean + sigma * std`).
    pub threshold_sigma: f64,
    /// Minimum spacing between consecutive chapters (YouTube requires >= 10_000 ms).
    pub min_chapter_gap_ms: u64,
    /// Maximum number of chapters to emit (`0` = unlimited).
    pub max_chapters: usize,
    /// Maximum number of salient keywords to join in a chapter title.
    pub max_title_words: usize,
}

impl Default for TextTilingConfig {
    fn default() -> Self {
        Self {
            block_words: DEFAULT_TILING_BLOCK_WORDS,
            window_blocks: 1,
            min_depth_score: DEFAULT_MIN_DEPTH_SCORE,
            threshold_sigma: 0.35,
            min_chapter_gap_ms: YOUTUBE_MIN_CHAPTER_GAP_MS,
            max_chapters: 24,
            max_title_words: 3,
        }
    }
}

/// An automatically segmented YouTube-valid chapter.
#[derive(Clone, Debug, PartialEq)]
pub struct AutoChapter {
    /// Inclusive chapter start timestamp in milliseconds (first chapter is always `0`).
    pub start_ms: u64,
    /// Exclusive chapter end timestamp in milliseconds.
    pub end_ms: u64,
    /// Concise extracted chapter title.
    pub title: String,
    /// Top salient keywords extracted from the chapter segment.
    pub keywords: Vec<String>,
    /// TextTiling lexical depth score at this boundary (`0.0` for the opening `00:00` chapter).
    pub boundary_depth: f64,
}

impl AutoChapter {
    /// Converts to an editorial [`ChapterMarker`].
    pub fn to_chapter_marker(&self) -> ChapterMarker {
        ChapterMarker {
            timestamp_ms: self.start_ms,
            title: self.title.clone(),
        }
    }

    /// Formats this chapter's timestamp (`MM:SS` or `H:MM:SS`).
    pub fn formatted_timestamp(&self, force_hours: bool) -> String {
        format_chapter_timestamp(self.start_ms, force_hours)
    }
}

// ---------------------------------------------------------------------------
// LocalCaptionEngine
// ---------------------------------------------------------------------------

/// Zero-cloud on-device caption & auto-chapter generator bound to a Scarlet [`BrandStyle`].
#[derive(Clone, Debug)]
pub struct LocalCaptionEngine {
    pub brand: BrandStyle,
    pub config: CaptionEngineConfig,
    pub speaker_palette: Vec<RgbaColor>,
}

impl LocalCaptionEngine {
    /// Creates an engine for the requested [`CaptionLayoutStyle`] using `brand`.
    pub fn new(layout: CaptionLayoutStyle, brand: BrandStyle) -> Self {
        let config = CaptionEngineConfig::for_layout(layout, &brand);
        let mut speaker_palette = Vec::with_capacity(DEFAULT_SPEAKER_PALETTE.len());
        speaker_palette.push(brand.palette.text);
        speaker_palette.push(brand.palette.accent);
        speaker_palette.push(brand.palette.primary);
        for &c in &DEFAULT_SPEAKER_PALETTE[3..] {
            speaker_palette.push(c);
        }
        Self {
            brand,
            config,
            speaker_palette,
        }
    }

    /// Creates an engine with default Scarlet [`BrandStyle`] for `layout`.
    pub fn with_layout(layout: CaptionLayoutStyle) -> Self {
        Self::new(layout, BrandStyle::default())
    }

    /// Enables or disables automatic filler-word stripping (`"um"`, `"uh"`, `"like"`, etc.).
    pub fn with_strip_fillers(mut self, strip: bool) -> Self {
        self.config.strip_filler_words = strip;
        self
    }

    /// Overrides the maximum characters-per-second (CPS) reading-speed cap.
    pub fn with_max_cps(mut self, max_cps: u32) -> Self {
        self.config.max_cps = max_cps.max(1);
        self
    }

    /// Overrides the speaker-change formatting behavior.
    pub fn with_speaker_change(mut self, behavior: SpeakerChangeBehavior) -> Self {
        self.config.speaker_change = behavior;
        self
    }

    /// Resolves a deterministic color for `speaker_id`.
    pub fn color_for_speaker(&self, speaker_id: u32) -> RgbaColor {
        if self.speaker_palette.is_empty() {
            return self.brand.palette.text;
        }
        self.speaker_palette[(speaker_id as usize) % self.speaker_palette.len()]
    }

    /// Generates styled, CPS-safe caption cues from timestamped STT words.
    pub fn generate_captions(&self, words: &[TimedWord]) -> CaptionGenerationOutput {
        let input_word_count = words.len();
        let mut filtered: Vec<TimedWord> = Vec::with_capacity(words.len());
        let mut stripped_filler_count = 0usize;

        for w in words {
            let trimmed = w.text.trim();
            if trimmed.is_empty() {
                continue;
            }
            if self.config.strip_filler_words && is_filler_word(trimmed) {
                stripped_filler_count += 1;
                continue;
            }
            filtered.push(TimedWord::new(
                trimmed,
                w.start_ms,
                w.end_ms,
                w.speaker_id,
            ));
        }

        // Sort defensively by start_ms while preserving original order on ties.
        filtered.sort_by_key(|w| w.start_ms);

        let kept_word_count = filtered.len();
        if filtered.is_empty() {
            return CaptionGenerationOutput {
                cues: Vec::new(),
                input_word_count,
                kept_word_count: 0,
                stripped_filler_count,
            };
        }

        let raw_groups = self.partition_words_into_cues(&filtered);
        let mut cues: Vec<StyledCaptionCue> = raw_groups
            .into_iter()
            .enumerate()
            .map(|(idx, group)| self.build_styled_cue(idx, &group))
            .collect();

        // Enforce reading-speed CPS & minimum cue duration by extending into trailing
        // silence gaps without ever overlapping the following cue.
        self.enforce_reading_speed_and_non_overlap(&mut cues);

        CaptionGenerationOutput {
            cues,
            input_word_count,
            kept_word_count,
            stripped_filler_count,
        }
    }

    /// Convenience wrapper around [`detect_auto_chapters`] using default [`TextTilingConfig`].
    pub fn detect_chapters(&self, words: &[TimedWord]) -> Vec<AutoChapter> {
        detect_auto_chapters(words, &TextTilingConfig::default())
    }

    /// Convenience wrapper around [`detect_auto_chapters`] with custom [`TextTilingConfig`].
    pub fn detect_chapters_with_config(
        &self,
        words: &[TimedWord],
        config: &TextTilingConfig,
    ) -> Vec<AutoChapter> {
        detect_auto_chapters(words, config)
    }

    fn partition_words_into_cues<'a>(&self, words: &'a [TimedWord]) -> Vec<Vec<&'a TimedWord>> {
        let mut groups: Vec<Vec<&'a TimedWord>> = Vec::new();
        let mut current: Vec<&'a TimedWord> = Vec::new();
        let max_chars_total = self.config.max_chars_per_line * self.config.max_lines;

        for w in words {
            if current.is_empty() {
                current.push(w);
                continue;
            }

            let prev = *current.last().unwrap();
            let gap_ms = w.start_ms.saturating_sub(prev.end_ms);
            let speaker_changed = w.speaker_id != prev.speaker_id;

            let must_break_for_pause = gap_ms > self.config.max_pause_ms;
            let must_break_for_words = current.len() >= self.config.max_words_per_cue;
            let must_break_for_speaker = match self.config.speaker_change {
                SpeakerChangeBehavior::NewCue => speaker_changed,
                SpeakerChangeBehavior::DialogueLineBreak => {
                    if !speaker_changed {
                        false
                    } else {
                        // Allow a dialogue line break only if we still have room for another line
                        // (i.e. currently only 1 speaker in this cue and max_lines >= 2).
                        let distinct_speakers = count_speaker_runs(&current);
                        distinct_speakers >= self.config.max_lines
                    }
                }
            };

            let mut candidate = current.clone();
            candidate.push(w);
            let layout_fits = self.fits_layout_limits(&candidate, max_chars_total);

            // Allow rapid speaker-change replies to share a 2-line dialogue cue even
            // when the first speaker ended with '?' / '.' / '!'.
            let allow_dialogue_reply = speaker_changed
                && self.config.speaker_change == SpeakerChangeBehavior::DialogueLineBreak
                && !must_break_for_speaker
                && !must_break_for_pause;

            // Prefer breaking right after terminal sentence punctuation when cue is already
            // reasonably populated (unless pairing a rapid dialogue reply on line 2).
            let prev_ends_sentence = !allow_dialogue_reply
                && ends_sentence(&prev.text)
                && (current.len() >= 3
                    || estimate_visible_chars(&current) >= self.config.max_chars_per_line);

            if must_break_for_pause
                || must_break_for_words
                || must_break_for_speaker
                || !layout_fits
                || prev_ends_sentence
            {
                groups.push(current);
                current = vec![w];
            } else {
                current.push(w);
            }
        }

        if !current.is_empty() {
            groups.push(current);
        }
        groups
    }

    fn fits_layout_limits(&self, words: &[&TimedWord], max_chars_total: usize) -> bool {
        let lines = self.wrap_words_into_lines(words);
        if lines.len() > self.config.max_lines {
            return false;
        }
        let mut total_chars = 0usize;
        for line in &lines {
            let line_len = line.text.chars().count();
            // Allow a single word longer than max_chars_per_line on its own line so we
            // never get stuck in an infinite split, otherwise enforce strict line width.
            if line_len > self.config.max_chars_per_line && line.words.len() > 1 {
                return false;
            }
            total_chars += line_len;
        }
        total_chars <= max_chars_total || words.len() == 1
    }

    fn wrap_words_into_lines<'a>(&self, words: &[&'a TimedWord]) -> Vec<WrappedLine<'a>> {
        if words.is_empty() {
            return Vec::new();
        }
        let has_dialogue_switch = self.config.speaker_change == SpeakerChangeBehavior::DialogueLineBreak
            && count_speaker_runs(words) > 1;

        let mut lines: Vec<WrappedLine<'a>> = Vec::new();
        let mut cur_text = String::new();
        let mut cur_words: Vec<&'a TimedWord> = Vec::new();
        let mut cur_speaker = words[0].speaker_id;

        if has_dialogue_switch {
            cur_text.push_str("- ");
        }

        for &w in words {
            let speaker_switched = w.speaker_id != cur_speaker && !cur_words.is_empty();
            if speaker_switched {
                lines.push(WrappedLine {
                    text: cur_text,
                    words: cur_words,
                });
                cur_text = if has_dialogue_switch {
                    String::from("- ")
                } else {
                    String::new()
                };
                cur_words = Vec::new();
                cur_speaker = w.speaker_id;
            }

            let word_len = w.text.chars().count();
            let cur_len = cur_text.chars().count();
            let needs_space = !cur_words.is_empty();
            let projected = cur_len + usize::from(needs_space) + word_len;

            if !cur_words.is_empty() && projected > self.config.max_chars_per_line {
                lines.push(WrappedLine {
                    text: cur_text,
                    words: cur_words,
                });
                cur_text = String::new();
                cur_words = Vec::new();
            }

            if !cur_words.is_empty() {
                cur_text.push(' ');
            }
            cur_text.push_str(&w.text);
            cur_words.push(w);
        }

        if !cur_words.is_empty() {
            lines.push(WrappedLine {
                text: cur_text,
                words: cur_words,
            });
        }

        lines
    }

    fn build_styled_cue(&self, index: usize, words: &[&TimedWord]) -> StyledCaptionCue {
        let wrapped = self.wrap_words_into_lines(words);
        let start_ms = words.first().map(|w| w.start_ms).unwrap_or(0);
        let end_ms = words.last().map(|w| w.end_ms).unwrap_or(start_ms);
        let primary_speaker = words.first().map(|w| w.speaker_id).unwrap_or(0);
        let speaker_color = self.color_for_speaker(primary_speaker);
        let highlight_color = self.brand.captions.highlight_color;

        let mut lines_str: Vec<String> = Vec::with_capacity(wrapped.len());
        let mut full_text = String::new();
        let mut word_spans: Vec<ActiveWordSpan> = Vec::with_capacity(words.len());
        let mut char_cursor = 0usize;

        for (line_idx, line) in wrapped.iter().enumerate() {
            if line_idx > 0 {
                full_text.push('\n');
                char_cursor += 1;
            }
            lines_str.push(line.text.clone());
            full_text.push_str(&line.text);

            // Track character positions of each word inside this line.
            let mut line_char_offset = 0usize;
            if line.text.starts_with("- ") {
                line_char_offset = 2;
            }
            for (wi, &w) in line.words.iter().enumerate() {
                if wi > 0 {
                    line_char_offset += 1; // space separator
                }
                let w_chars = w.text.chars().count();
                let w_start = char_cursor + line_char_offset;
                let w_end = w_start + w_chars;
                word_spans.push(ActiveWordSpan {
                    text: w.text.clone(),
                    line_index: line_idx,
                    char_start: w_start,
                    char_end: w_end,
                    start_ms: w.start_ms,
                    end_ms: w.end_ms,
                    speaker_id: w.speaker_id,
                    speaker_color: self.color_for_speaker(w.speaker_id),
                    highlight_color,
                });
                line_char_offset += w_chars;
            }
            char_cursor += line.text.chars().count();
        }

        let position = match self.config.layout {
            CaptionLayoutStyle::VerticalShorts9x16 => CaptionPosition::Center,
            CaptionLayoutStyle::TwoLineBroadcastSafe => CaptionPosition::Bottom,
            CaptionLayoutStyle::WordHighlightKaraoke => self.brand.captions.position,
        };

        let font_size_px = match self.config.layout {
            CaptionLayoutStyle::VerticalShorts9x16 => self.brand.captions.font_size_px.max(56),
            CaptionLayoutStyle::WordHighlightKaraoke => self.brand.captions.font_size_px,
            CaptionLayoutStyle::TwoLineBroadcastSafe => self.brand.captions.font_size_px.min(44),
        };

        StyledCaptionCue {
            index,
            start_ms,
            end_ms: end_ms.max(start_ms),
            lines: lines_str,
            text: full_text,
            speaker_id: primary_speaker,
            speaker_color,
            highlight_color,
            position,
            font_size_px,
            layout: self.config.layout,
            highlight_active_word: self.config.highlight_active_word,
            word_spans,
        }
    }

    fn enforce_reading_speed_and_non_overlap(&self, cues: &mut [StyledCaptionCue]) {
        let max_cps = self.config.max_cps.max(1) as u64;
        for i in 0..cues.len() {
            let next_start = cues.get(i + 1).map(|c| c.start_ms);
            let chars = cues[i].visible_char_count() as u64;
            // Minimum ms needed so chars * 1000 <= max_cps * dur_ms (ceiling division).
            let cps_min_dur_ms = (chars * 1000 + max_cps - 1) / max_cps;
            let desired_dur_ms = cps_min_dur_ms.max(self.config.min_cue_duration_ms);
            let desired_end = cues[i].start_ms.saturating_add(desired_dur_ms);

            if cues[i].end_ms < desired_end {
                cues[i].end_ms = match next_start {
                    Some(ns) => desired_end.min(ns).max(cues[i].end_ms),
                    None => desired_end,
                };
            }

            // Guarantee strict non-overlap with the following cue.
            if let Some(ns) = next_start {
                if cues[i].end_ms > ns {
                    cues[i].end_ms = ns.max(cues[i].start_ms);
                }
            }
        }
    }
}

struct WrappedLine<'a> {
    text: String,
    words: Vec<&'a TimedWord>,
}

// ---------------------------------------------------------------------------
// TextTiling Lexical-Cohesion Auto-Chapter Segmentation
// ---------------------------------------------------------------------------

/// Detects topic boundaries from timestamped STT words using on-device
/// TextTiling lexical cohesion (cosine similarity across adjacent word blocks +
/// valley depth scoring), emitting YouTube-valid [`AutoChapter`]s:
/// - Always begins at `00:00` (`start_ms == 0`).
/// - Enforces `>= config.min_chapter_gap_ms` (default `10_000 ms`, YouTube's 10 s rule).
/// - Extracts concise TF-IDF-weighted titles with zero cloud API calls.
pub fn detect_auto_chapters(words: &[TimedWord], config: &TextTilingConfig) -> Vec<AutoChapter> {
    if words.is_empty() {
        return Vec::new();
    }

    let mut sorted: Vec<&TimedWord> = words.iter().collect();
    sorted.sort_by_key(|w| w.start_ms);

    let total_end_ms = sorted.last().map(|w| w.end_ms).unwrap_or(0);
    let block_words = config.block_words.max(4);
    let min_gap_ms = config.min_chapter_gap_ms.max(YOUTUBE_MIN_CHAPTER_GAP_MS);

    // Partition words into sequential blocks.
    let mut blocks: Vec<&[&TimedWord]> = Vec::new();
    let mut offset = 0usize;
    while offset < sorted.len() {
        let end = (offset + block_words).min(sorted.len());
        blocks.push(&sorted[offset..end]);
        offset = end;
    }

    // Build term-frequency bags per block.
    let block_bags: Vec<BTreeMap<String, u32>> = blocks
        .iter()
        .map(|b| build_term_bag(b))
        .collect();

    let mut accepted_boundaries: Vec<(usize, u64, f64)> = Vec::new(); // (word_index, start_ms, depth)

    if blocks.len() >= 2 {
        let k = config.window_blocks.max(1);
        let gap_count = blocks.len() - 1;
        let mut raw_sim: Vec<f64> = Vec::with_capacity(gap_count);

        for g in 0..gap_count {
            let left_lo = g.saturating_sub(k - 1);
            let left_hi = g + 1;
            let right_lo = g + 1;
            let right_hi = (g + 1 + k).min(blocks.len());

            let left_bag = merge_bags(&block_bags[left_lo..left_hi]);
            let right_bag = merge_bags(&block_bags[right_lo..right_hi]);
            raw_sim.push(cosine_similarity(&left_bag, &right_bag));
        }

        // Compute TextTiling depth score for each gap.
        let mut depths: Vec<f64> = Vec::with_capacity(gap_count);
        for i in 0..gap_count {
            let mut left_peak = raw_sim[i];
            let mut l = i;
            while l > 0 && raw_sim[l - 1] >= raw_sim[l] {
                l -= 1;
                if raw_sim[l] > left_peak {
                    left_peak = raw_sim[l];
                }
            }

            let mut right_peak = raw_sim[i];
            let mut r = i;
            while r + 1 < gap_count && raw_sim[r + 1] >= raw_sim[r] {
                r += 1;
                if raw_sim[r] > right_peak {
                    right_peak = raw_sim[r];
                }
            }

            let depth = (left_peak - raw_sim[i]) + (right_peak - raw_sim[i]);
            depths.push(depth);
        }

        // Adaptive threshold over positive depth scores.
        let positive: Vec<f64> = depths.iter().copied().filter(|&d| d > 0.0).collect();
        let adaptive_threshold = if positive.is_empty() {
            config.min_depth_score
        } else {
            let mean = positive.iter().sum::<f64>() / (positive.len() as f64);
            let var = positive
                .iter()
                .map(|&d| {
                    let diff = d - mean;
                    diff * diff
                })
                .sum::<f64>()
                / (positive.len() as f64);
            let std = sqrt_f64(var);
            let dyn_th = mean + config.threshold_sigma * std;
            if dyn_th > config.min_depth_score {
                dyn_th
            } else {
                config.min_depth_score
            }
        };

        // Collect local maxima exceeding the threshold, sorted by depth descending so
        // stronger topic boundaries win when two candidates fall within min_gap_ms.
        let mut candidates: Vec<(usize, u64, f64)> = Vec::new();
        for i in 0..gap_count {
            let d = depths[i];
            let is_local_max = (i == 0 || d >= depths[i - 1])
                && (i + 1 == gap_count || d >= depths[i + 1]);
            if is_local_max && d >= adaptive_threshold {
                let raw_word_idx = (i + 1) * block_words;
                let snapped_idx = snap_to_sentence_start(&sorted, raw_word_idx, 3);
                let ts = sorted[snapped_idx].start_ms;
                if ts >= min_gap_ms {
                    candidates.push((snapped_idx, ts, d));
                }
            }
        }

        candidates.sort_by(|a, b| {
            b.2.partial_cmp(&a.2)
                .unwrap_or(core::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });

        let max_extra = if config.max_chapters == 0 {
            usize::MAX
        } else {
            config.max_chapters.saturating_sub(1)
        };

        for cand in candidates {
            if accepted_boundaries.len() >= max_extra {
                break;
            }
            let too_close = accepted_boundaries
                .iter()
                .any(|existing| abs_diff_u64(existing.1, cand.1) < min_gap_ms);
            if !too_close {
                accepted_boundaries.push(cand);
            }
        }

        accepted_boundaries.sort_by_key(|b| b.1);
    }

    // Build segment slices: chapter 0 always starts at word 0 with start_ms = 0.
    let mut segment_starts: Vec<(usize, u64, f64)> = Vec::with_capacity(accepted_boundaries.len() + 1);
    segment_starts.push((0, 0, 0.0));
    for b in accepted_boundaries {
        if b.0 > 0 && b.0 < sorted.len() {
            segment_starts.push(b);
        }
    }

    let mut segments: Vec<&[&TimedWord]> = Vec::with_capacity(segment_starts.len());
    for i in 0..segment_starts.len() {
        let lo = segment_starts[i].0;
        let hi = segment_starts
            .get(i + 1)
            .map(|s| s.0)
            .unwrap_or(sorted.len());
        segments.push(&sorted[lo..hi]);
    }

    // Compute document frequency (in how many chapters each normalized term appears)
    // to weight chapter-specific keywords above globally repeated terms.
    let mut doc_freq: BTreeMap<String, usize> = BTreeMap::new();
    for seg in &segments {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for &w in *seg {
            if let Some(stem) = content_stem(&w.text) {
                seen.insert(stem);
            }
        }
        for stem in seen {
            *doc_freq.entry(stem).or_insert(0) += 1;
        }
    }

    let num_chapters = segments.len();
    let max_title_words = config.max_title_words.max(1);
    let mut chapters: Vec<AutoChapter> = Vec::with_capacity(num_chapters);

    for (idx, seg) in segments.iter().enumerate() {
        let start_ms = segment_starts[idx].1;
        let end_ms = segment_starts
            .get(idx + 1)
            .map(|s| s.1)
            .unwrap_or(total_end_ms)
            .max(start_ms);
        let boundary_depth = segment_starts[idx].2;

        let keywords = extract_chapter_keywords(seg, &doc_freq, num_chapters, max_title_words);
        let title = if keywords.is_empty() {
            if idx == 0 {
                "Intro".to_string()
            } else {
                format!("Chapter {}", idx + 1)
            }
        } else {
            keywords
                .iter()
                .map(|k| title_case_ascii(k))
                .collect::<Vec<_>>()
                .join(" ")
        };

        chapters.push(AutoChapter {
            start_ms,
            end_ms,
            title,
            keywords,
            boundary_depth,
        });
    }

    chapters
}

/// Formats detected [`AutoChapter`]s into a YouTube description block (`00:00 ...`)
/// using [`crate::editorial::generate_youtube_chapters`].
pub fn format_auto_chapters_youtube(chapters: &[AutoChapter]) -> Result<String, YouTubeChapterError> {
    let markers: Vec<ChapterMarker> = chapters.iter().map(AutoChapter::to_chapter_marker).collect();
    generate_youtube_chapters(&markers, false)
}

// ---------------------------------------------------------------------------
// Text / Math Helpers (pure `no_std`)
// ---------------------------------------------------------------------------

/// Returns `true` if `raw` (ignoring surrounding punctuation and ASCII case) is a filler word.
pub fn is_filler_word(raw: &str) -> bool {
    let cleaned = normalize_word_ascii(raw);
    if cleaned.is_empty() {
        return false;
    }
    FILLER_WORDS.contains(&cleaned.as_str())
}

fn normalize_word_ascii(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}

fn is_stopword(norm: &str) -> bool {
    STOPWORDS.binary_search(&norm).is_ok()
}

fn content_stem(raw: &str) -> Option<String> {
    let norm = normalize_word_ascii(raw);
    if norm.len() < 3 || is_stopword(&norm) {
        return None;
    }
    Some(light_stem(&norm))
}

/// Lightweight deterministic suffix stemmer so inflected forms match lexically.
fn light_stem(word: &str) -> String {
    if word.len() > 5 && word.ends_with("ing") {
        return word[..word.len() - 3].to_string();
    }
    if word.len() > 4 && word.ends_with("ed") {
        return word[..word.len() - 2].to_string();
    }
    if word.len() > 4 && word.ends_with("es") {
        return word[..word.len() - 2].to_string();
    }
    if word.len() > 3 && word.ends_with('s') && !word.ends_with("ss") {
        return word[..word.len() - 1].to_string();
    }
    word.to_string()
}

fn build_term_bag(words: &[&TimedWord]) -> BTreeMap<String, u32> {
    let mut bag: BTreeMap<String, u32> = BTreeMap::new();
    for &w in words {
        if let Some(stem) = content_stem(&w.text) {
            *bag.entry(stem).or_insert(0) += 1;
        }
    }
    bag
}

fn merge_bags(bags: &[BTreeMap<String, u32>]) -> BTreeMap<String, u32> {
    let mut merged: BTreeMap<String, u32> = BTreeMap::new();
    for b in bags {
        for (k, &v) in b {
            *merged.entry(k.clone()).or_insert(0) += v;
        }
    }
    merged
}

fn cosine_similarity(a: &BTreeMap<String, u32>, b: &BTreeMap<String, u32>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;

    for (k, &va) in a {
        let fa = va as f64;
        norm_a += fa * fa;
        if let Some(&vb) = b.get(k) {
            dot += fa * (vb as f64);
        }
    }
    for &vb in b.values() {
        let fb = vb as f64;
        norm_b += fb * fb;
    }

    let denom = sqrt_f64(norm_a) * sqrt_f64(norm_b);
    if denom <= 0.0 {
        0.0
    } else {
        (dot / denom).clamp(0.0, 1.0)
    }
}

fn extract_chapter_keywords(
    seg: &[&TimedWord],
    doc_freq: &BTreeMap<String, usize>,
    num_chapters: usize,
    max_words: usize,
) -> Vec<String> {
    // Map stem -> (tf, first_seen_index, best_display_surface_form)
    let mut stats: BTreeMap<String, (u32, usize, String)> = BTreeMap::new();
    for (pos, &w) in seg.iter().enumerate() {
        let norm = normalize_word_ascii(&w.text);
        if norm.len() < 3 || is_stopword(&norm) {
            continue;
        }
        let stem = light_stem(&norm);
        stats
            .entry(stem)
            .and_modify(|e| e.0 += 1)
            .or_insert((1, pos, norm));
    }

    let mut scored: Vec<(f64, usize, String)> = stats
        .into_iter()
        .map(|(stem, (tf, first_pos, surface))| {
            let df = doc_freq.get(&stem).copied().unwrap_or(1) as f64;
            let idf_weight = 1.0 + ((num_chapters as f64) / df);
            let score = (tf as f64) * idf_weight;
            (score, first_pos, surface)
        })
        .collect();

    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(core::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    let mut top: Vec<(usize, String)> = scored
        .into_iter()
        .take(max_words)
        .map(|(_, pos, surface)| (pos, surface))
        .collect();
    // Order title keywords in natural speech appearance order.
    top.sort_by_key(|(pos, _)| *pos);
    top.into_iter().map(|(_, s)| s).collect()
}

fn snap_to_sentence_start(words: &[&TimedWord], idx: usize, radius: usize) -> usize {
    let clamped = idx.min(words.len().saturating_sub(1));
    if clamped == 0 {
        return 0;
    }
    let lo = clamped.saturating_sub(radius).max(1);
    let hi = (clamped + radius).min(words.len().saturating_sub(1));
    let mut best = clamped;
    let mut best_dist = usize::MAX;
    for candidate in lo..=hi {
        if ends_sentence(&words[candidate - 1].text) {
            let dist = candidate.abs_diff(clamped);
            if dist < best_dist {
                best_dist = dist;
                best = candidate;
            }
        }
    }
    best
}

fn ends_sentence(text: &str) -> bool {
    text.trim_end_matches(['"', '\'', ')', ']'])
        .ends_with(['.', '?', '!'])
}

fn count_speaker_runs(words: &[&TimedWord]) -> usize {
    if words.is_empty() {
        return 0;
    }
    let mut runs = 1usize;
    for pair in words.windows(2) {
        if pair[0].speaker_id != pair[1].speaker_id {
            runs += 1;
        }
    }
    runs
}

fn estimate_visible_chars(words: &[&TimedWord]) -> usize {
    let mut total = 0usize;
    for (i, w) in words.iter().enumerate() {
        if i > 0 {
            total += 1;
        }
        total += w.text.chars().count();
    }
    total
}

fn title_case_ascii(s: &str) -> String {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(s.len());
    out.push(first.to_ascii_uppercase());
    for c in chars {
        out.push(c.to_ascii_lowercase());
    }
    out
}

fn abs_diff_u64(a: u64, b: u64) -> u64 {
    a.abs_diff(b)
}

#[inline]
fn sqrt_f64(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    let mut guess = x * 0.5;
    if guess == 0.0 {
        guess = 1.0;
    }
    for _ in 0..24 {
        guess = 0.5 * (guess + x / guess);
    }
    guess
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn make_words(tokens: &[&str], start_ms: u64, step_ms: u64, speaker_id: u32) -> Vec<TimedWord> {
        let mut out = Vec::with_capacity(tokens.len());
        let mut t = start_ms;
        for &tok in tokens {
            out.push(TimedWord::new(tok, t, t + step_ms.saturating_sub(40).max(80), speaker_id));
            t += step_ms;
        }
        out
    }

    #[test]
    fn karaoke_layout_wraps_short_bursts_tracks_active_word_and_respects_cps() {
        let mut brand = BrandStyle::default();
        brand.captions.highlight_color = RgbaColor::rgb(255, 72, 136);
        let engine = LocalCaptionEngine::new(CaptionLayoutStyle::WordHighlightKaraoke, brand);

        let words = make_words(
            &[
                "Welcome", "to", "Splicy", "local", "AI", "captions", "running", "zero", "cloud",
                "today.",
            ],
            1_000,
            260,
            0,
        );

        let out = engine.generate_captions(&words);
        assert!(out.cues.len() >= 2, "expected multiple short karaoke cues");
        assert_eq!(out.stripped_filler_count, 0);

        for cue in &out.cues {
            assert_eq!(cue.layout, CaptionLayoutStyle::WordHighlightKaraoke);
            assert!(cue.highlight_active_word);
            assert_eq!(cue.lines.len(), 1, "karaoke cues should stay single-line");
            assert!(
                cue.lines[0].chars().count() <= engine.config.max_chars_per_line,
                "karaoke line exceeded max_chars_per_line: {:?}",
                cue.lines[0]
            );
            assert_eq!(cue.highlight_color, RgbaColor::rgb(255, 72, 136));
            assert!(!cue.word_spans.is_empty());

            // Verify active_word_at maps timestamps to exact character spans inside cue.text.
            for span in &cue.word_spans {
                let slice: String = cue
                    .text
                    .chars()
                    .skip(span.char_start)
                    .take(span.char_end - span.char_start)
                    .collect();
                assert_eq!(slice, span.text);
                let active = cue.active_word_at(span.start_ms).expect("active word at start");
                assert_eq!(active.text, span.text);
            }
        }

        // Last cue has open trailing silence so it must strictly meet max_cps.
        let last = out.cues.last().unwrap();
        assert!(!last.exceeds_cps(engine.config.max_cps));

        // Ensure zero overlapping cues when exported to SubtitleTrack.
        let track = out.to_subtitle_track();
        let overlaps = track
            .qa_check()
            .into_iter()
            .filter(|q| matches!(q.kind, crate::subtitles::QaIssueKind::OverlappingCue { .. }))
            .count();
        assert_eq!(overlaps, 0);
    }

    #[test]
    fn broadcast_safe_enforces_two_lines_width_and_cps_extension() {
        let engine = LocalCaptionEngine::with_layout(CaptionLayoutStyle::TwoLineBroadcastSafe);

        // Rapid 2-line burst (~52 chars in ~1000 ms = ~52 raw CPS) followed by a generous
        // pause until 8_000 ms so CPS extension stretches cue 0 cleanly to <= 17 CPS.
        let mut words = make_words(
            &[
                "Local", "captions", "keep", "broadcast", "timing", "safe", "for", "every",
                "viewer.",
            ],
            0,
            120,
            0,
        );
        // Second sentence starts much later (at 8_000 ms).
        words.extend(make_words(
            &["Nothing", "leaves", "your", "workstation", "ever."],
            8_000,
            250,
            0,
        ));

        let out = engine.generate_captions(&words);
        assert_eq!(out.cues.len(), 2);
        // Cue 0 must have been extended past its raw 1040ms end to satisfy <= 17 CPS.
        assert!(out.cues[0].end_ms >= 3_000);
        for cue in &out.cues {
            assert!(cue.lines.len() <= 2, "broadcast-safe must stay <= 2 lines");
            for line in &cue.lines {
                assert!(
                    line.chars().count() <= engine.config.max_chars_per_line,
                    "broadcast line too wide: {}",
                    line
                );
            }
            assert!(
                !cue.exceeds_cps(engine.config.max_cps),
                "cue {:?} exceeded {} CPS (actual {:?})",
                cue.text,
                engine.config.max_cps,
                cue.cps_x100()
            );
        }

        // Verify SubtitleTrack QA reports zero issues (no overlaps, no >20 CPS).
        let track = out.to_subtitle_track();
        assert!(track.qa_check().is_empty());
    }

    #[test]
    fn vertical_shorts_9x16_wraps_tight_safe_zone_width() {
        let engine = LocalCaptionEngine::with_layout(CaptionLayoutStyle::VerticalShorts9x16);

        let words = make_words(
            &[
                "Stop", "paying", "cloud", "fees", "for", "vertical", "shorts", "captions!",
            ],
            500,
            320,
            0,
        );

        let out = engine.generate_captions(&words);
        assert!(out.cues.len() >= 2);
        for cue in &out.cues {
            assert_eq!(cue.position, CaptionPosition::Center);
            assert!(cue.lines.len() <= 2);
            for line in &cue.lines {
                assert!(
                    line.chars().count() <= 16,
                    "9:16 shorts line exceeded 16 chars: {}",
                    line
                );
            }
        }
    }

    #[test]
    fn speaker_change_creates_dialogue_line_breaks_and_distinct_colors() {
        let engine = LocalCaptionEngine::with_layout(CaptionLayoutStyle::TwoLineBroadcastSafe);

        let mut words = Vec::new();
        words.push(TimedWord::new("Ready", 1_000, 1_300, 0));
        words.push(TimedWord::new("for", 1_320, 1_500, 0));
        words.push(TimedWord::new("take", 1_520, 1_800, 0));
        words.push(TimedWord::new("two?", 1_820, 2_100, 0));
        // Rapid reply from speaker 1 within pause window -> line 2 with "- " prefix!
        words.push(TimedWord::new("Rolling", 2_250, 2_600, 1));
        words.push(TimedWord::new("now.", 2_620, 2_950, 1));

        let out = engine.generate_captions(&words);
        assert_eq!(out.cues.len(), 1);
        let cue = &out.cues[0];
        assert_eq!(cue.lines.len(), 2);
        assert_eq!(cue.lines[0], "- Ready for take two?");
        assert_eq!(cue.lines[1], "- Rolling now.");

        let s0_color = engine.color_for_speaker(0);
        let s1_color = engine.color_for_speaker(1);
        assert_ne!(s0_color, s1_color);

        // Verify per-word spans carry each speaker's own ID and color.
        assert_eq!(cue.word_spans[0].speaker_id, 0);
        assert_eq!(cue.word_spans[0].speaker_color, s0_color);
        assert_eq!(cue.word_spans[0].line_index, 0);

        let last_span = cue.word_spans.last().unwrap();
        assert_eq!(last_span.speaker_id, 1);
        assert_eq!(last_span.speaker_color, s1_color);
        assert_eq!(last_span.line_index, 1);

        // Also verify NewCue mode splits speakers into separate cues.
        let new_cue_engine = engine.with_speaker_change(SpeakerChangeBehavior::NewCue);
        let split_out = new_cue_engine.generate_captions(&words);
        assert_eq!(split_out.cues.len(), 2);
        assert_eq!(split_out.cues[0].speaker_id, 0);
        assert_eq!(split_out.cues[1].speaker_id, 1);
        assert_ne!(split_out.cues[0].speaker_color, split_out.cues[1].speaker_color);
    }

    #[test]
    fn filler_word_stripping_removes_disfluencies_and_keeps_exact_timeline_sync() {
        let words = vec![
            TimedWord::new("Um,", 1_000, 1_200, 0),
            TimedWord::new("hello", 1_250, 1_600, 0),
            TimedWord::new("uh", 1_650, 1_850, 0),
            TimedWord::new("everyone,", 1_900, 2_400, 0),
            TimedWord::new("like", 2_450, 2_700, 0),
            TimedWord::new("welcome", 2_750, 3_200, 0),
            TimedWord::new("back.", 3_250, 3_700, 0),
        ];

        let engine = LocalCaptionEngine::with_layout(CaptionLayoutStyle::TwoLineBroadcastSafe)
            .with_strip_fillers(true);
        let out = engine.generate_captions(&words);

        assert_eq!(out.input_word_count, 7);
        assert_eq!(out.stripped_filler_count, 3);
        assert_eq!(out.kept_word_count, 4);
        assert_eq!(out.cues.len(), 1);

        let cue = &out.cues[0];
        assert_eq!(cue.text, "hello everyone, welcome back.");
        // Exact original timestamps preserved (no timeline drift).
        assert_eq!(cue.start_ms, 1_250);
        assert_eq!(cue.word_spans.len(), 4);
        assert_eq!(cue.word_spans[0].start_ms, 1_250);
        assert_eq!(cue.word_spans[0].end_ms, 1_600);
        assert_eq!(cue.word_spans[1].start_ms, 1_900);
        assert_eq!(cue.word_spans[2].start_ms, 2_750);
        assert_eq!(cue.word_spans[3].start_ms, 3_250);
    }

    #[test]
    fn texttiling_detects_topic_boundaries_and_formats_youtube_valid_chapters() {
        // Three distinct topics, each ~18 seconds long (24 words * 750ms = 18_000ms).
        let topic1 = [
            "Camera", "lens", "aperture", "focus", "lighting", "exposure", "cinema", "sensor",
            "frame", "shutter", "camera", "lens", "aperture", "focus", "lighting", "exposure",
            "cinema", "sensor", "frame", "shutter", "camera", "lens", "exposure", "setup.",
        ];
        let topic2 = [
            "Audio", "microphone", "preamp", "compression", "equalizer", "loudness", "dialogue",
            "mixing", "reverb", "noise", "audio", "microphone", "preamp", "compression",
            "equalizer", "loudness", "dialogue", "mixing", "reverb", "noise", "audio",
            "microphone", "loudness", "mastering.",
        ];
        let topic3 = [
            "Export", "codec", "bitrate", "render", "delivery", "youtube", "container", "encode",
            "hardware", "pipeline", "export", "codec", "bitrate", "render", "delivery", "youtube",
            "container", "encode", "hardware", "pipeline", "export", "codec", "bitrate", "upload.",
        ];

        let mut words = Vec::new();
        words.extend(make_words(&topic1, 0, 750, 0));
        words.extend(make_words(&topic2, 18_000, 750, 0));
        words.extend(make_words(&topic3, 36_000, 750, 0));

        let chapters = detect_auto_chapters(&words, &TextTilingConfig::default());
        assert_eq!(
            chapters.len(),
            3,
            "expected 3 distinct chapters, got: {:?}",
            chapters
        );

        // YouTube rule 1: starts at 00:00.
        assert_eq!(chapters[0].start_ms, 0);
        // YouTube rule 2: >= 10 s spacing between consecutive chapters.
        for pair in chapters.windows(2) {
            assert!(
                pair[1].start_ms.saturating_sub(pair[0].start_ms) >= YOUTUBE_MIN_CHAPTER_GAP_MS,
                "chapter gap < 10s: {:?} -> {:?}",
                pair[0],
                pair[1]
            );
        }

        // Verify chapter boundaries landed right around the 18s and 36s topic shifts.
        assert!(chapters[1].start_ms >= 15_000 && chapters[1].start_ms <= 21_000);
        assert!(chapters[2].start_ms >= 33_000 && chapters[2].start_ms <= 39_000);

        // Verify titles extracted topic-specific keywords (zero cloud calls).
        assert!(!chapters[0].title.is_empty());
        assert!(!chapters[1].title.is_empty());
        assert!(!chapters[2].title.is_empty());
        assert_ne!(chapters[0].title, chapters[1].title);
        assert_ne!(chapters[1].title, chapters[2].title);

        // Verify strict YouTube formatting passes without needing auto_fix.
        let yt_block = format_auto_chapters_youtube(&chapters).expect("valid YouTube chapters");
        assert!(yt_block.starts_with("00:00 "));
        assert_eq!(yt_block.lines().count(), 3);
    }

    #[test]
    fn texttiling_single_homogeneous_topic_emits_single_zero_chapter() {
        let homogeneous = [
            "Rust", "kernel", "memory", "allocator", "rust", "kernel", "memory", "allocator",
            "rust", "kernel", "memory", "allocator", "rust", "kernel", "memory", "allocator",
            "rust", "kernel", "memory", "allocator", "rust", "kernel", "memory", "allocator",
        ];
        let words = make_words(&homogeneous, 0, 800, 0);
        let chapters = detect_auto_chapters(&words, &TextTilingConfig::default());
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].start_ms, 0);
        assert!(chapters[0].title.contains("Rust") || chapters[0].title.contains("Kernel"));
    }

    #[test]
    fn stopwords_sorted_and_edge_cases_handled_safely() {
        assert!(
            STOPWORDS.windows(2).all(|w| w[0] < w[1]),
            "STOPWORDS must remain strictly sorted for binary_search"
        );

        let engine = LocalCaptionEngine::with_layout(CaptionLayoutStyle::WordHighlightKaraoke)
            .with_strip_fillers(true);
        let empty = engine.generate_captions(&[]);
        assert!(empty.cues.is_empty());
        assert!(engine.detect_chapters(&[]).is_empty());

        // All-filler input yields 0 cues and accurate stripped count.
        let fillers = make_words(&["Um,", "uh...", "like", "hmm"], 0, 200, 0);
        let filler_out = engine.generate_captions(&fillers);
        assert!(filler_out.cues.is_empty());
        assert_eq!(filler_out.stripped_filler_count, 4);
        assert_eq!(filler_out.kept_word_count, 0);

        // Rapid topic shifts shorter than 10 seconds must still enforce YouTube's >= 10 s rule.
        let mut fast_topics = Vec::new();
        fast_topics.extend(make_words(
            &[
                "Camera", "lens", "aperture", "focus", "camera", "lens", "aperture", "focus",
                "camera", "lens", "aperture", "focus",
            ],
            0,
            250,
            0,
        ));
        fast_topics.extend(make_words(
            &[
                "Audio", "preamp", "mixing", "reverb", "audio", "preamp", "mixing", "reverb",
                "audio", "preamp", "mixing", "reverb",
            ],
            3_000,
            250,
            0,
        ));
        fast_topics.extend(make_words(
            &[
                "Export", "codec", "bitrate", "upload", "export", "codec", "bitrate", "upload",
                "export", "codec", "bitrate", "upload",
            ],
            6_000,
            250,
            0,
        ));
        let chapters = detect_auto_chapters(&fast_topics, &TextTilingConfig::default());
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].start_ms, 0);
        assert!(format_auto_chapters_youtube(&chapters).is_ok());
    }
}
