// SPDX-License-Identifier: GPL-3.0-only
//! Multimodal 30–120 minute video/audio indexer for Splicy × Scarlet.
//!
//! Designed for `no_std` + `alloc` + `#![forbid(unsafe_code)]`:
//! - [`LumaHistogram`] & [`detect_scene_cuts`]: 64-bin Rec.709 luma histogram L1 diff
//!   scene-cut detection with minimum shot-length debounce.
//! - [`IndexedWord`] & [`TranscriptSegment`]: word-timed speech transcript segments with
//!   speaker IDs and confidence scores, bridging directly to `sex_splice::transcript`.
//! - [`detect_silence_spans`] & [`detect_silence_from_rms_db`]: dead-air / silence span
//!   detector parameterized by `min_silence_ms` and `threshold_db`.
//! - [`detect_filler_words`] & [`detect_retakes`]: single- and multi-word filler detector
//!   (`um`, `uh`, `like`, `you know`, etc.) and repeated-phrase / false-start retake detector.
//! - [`EditCutList`] & [`MultimodalIndex`]: emits non-destructive sorted, merged deletions
//!   and converts them to [`sex_splice::transcript::SourceCut`] spans.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use sex_splice::transcript::{SourceCut, Transcript, Word};
use sex_splice::Range;

use crate::audio_duck::linear_to_db;

/// Default target indexing horizon: 30 minutes in milliseconds.
pub const DEFAULT_INDEX_WINDOW_MS: u64 = 30 * 60 * 1_000;
/// Maximum supported indexing horizon: 120 minutes in milliseconds.
pub const MAX_INDEX_DURATION_MS: u64 = 120 * 60 * 1_000;
/// Number of luma histogram bins (256 / 4 = 64 bins for fast L1 scene-cut comparison).
pub const LUMA_HIST_BINS: usize = 64;

/// Single-word filler lexicon (normalized lowercase).
pub const SINGLE_WORD_FILLERS: &[&str] = &[
    "um",
    "uh",
    "umm",
    "uhh",
    "er",
    "erm",
    "ah",
    "hmm",
    "mm",
    "like",
    "basically",
    "literally",
];

/// Two-word filler phrases (normalized lowercase).
pub const MULTI_WORD_FILLERS: &[&[&str]] = &[
    &["you", "know"],
    &["i", "mean"],
    &["sort", "of"],
    &["kind", "of"],
];

#[inline]
fn abs_f32(x: f32) -> f32 {
    if x < 0.0 {
        -x
    } else {
        x
    }
}

#[inline]
fn sqrt_f32(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut y = if x > 1.0 { x * 0.5 } else { 1.0 };
    for _ in 0..14 {
        y = 0.5 * (y + x / y);
    }
    y
}

/// Normalize a transcript token to lowercase ASCII alphanumeric + apostrophe.
pub fn normalize_token(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric() || *c == '\'')
        .flat_map(char::to_lowercase)
        .collect()
}

/// 64-bin Rec.709 luma histogram for fast scene-cut detection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LumaHistogram {
    pub bins: [u32; LUMA_HIST_BINS],
    pub total_pixels: u32,
}

impl Default for LumaHistogram {
    fn default() -> Self {
        Self {
            bins: [0u32; LUMA_HIST_BINS],
            total_pixels: 0,
        }
    }
}

impl LumaHistogram {
    /// Build a histogram from 8-bit luma samples (`0..=255`).
    pub fn from_luma_samples(luma: &[u8]) -> Self {
        let mut h = Self::default();
        for &y in luma {
            let bin = (y as usize) >> 2;
            h.bins[bin] = h.bins[bin].saturating_add(1);
            h.total_pixels = h.total_pixels.saturating_add(1);
        }
        h
    }

    /// Build a histogram from packed RGBA8888 pixels using Rec.709 integer luma weights.
    pub fn from_rgba8(rgba: &[u8]) -> Self {
        let mut h = Self::default();
        for px in rgba.chunks_exact(4) {
            let y = ((54u32 * px[0] as u32 + 183u32 * px[1] as u32 + 19u32 * px[2] as u32) >> 8)
                .min(255) as usize;
            let bin = y >> 2;
            h.bins[bin] = h.bins[bin].saturating_add(1);
            h.total_pixels = h.total_pixels.saturating_add(1);
        }
        h
    }

    /// Normalized L1 histogram distance in `[0.0, 1.0]`: `0.5 * sum_i |p_i - q_i|`.
    /// Returns `0.0` for identical distributions and `1.0` for completely disjoint histograms.
    pub fn l1_diff(&self, other: &Self) -> f32 {
        if self.total_pixels == 0 || other.total_pixels == 0 {
            return 0.0;
        }
        let inv_a = 1.0 / (self.total_pixels as f32);
        let inv_b = 1.0 / (other.total_pixels as f32);
        let mut sum = 0.0f32;
        for i in 0..LUMA_HIST_BINS {
            let pa = self.bins[i] as f32 * inv_a;
            let pb = other.bins[i] as f32 * inv_b;
            sum += abs_f32(pa - pb);
        }
        (0.5 * sum).clamp(0.0, 1.0)
    }
}

/// A detected visual scene cut boundary.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneCut {
    pub timestamp_ms: u64,
    pub frame_index: u64,
    /// Normalized L1 luma histogram diff in `[0.0, 1.0]`.
    pub histogram_diff: f32,
}

/// Detect scene cuts from a sequence of `(timestamp_ms, LumaHistogram)` frame samples.
///
/// A cut is emitted whenever `prev.l1_diff(curr) >= threshold` and at least `min_shot_ms`
/// has elapsed since the previous emitted cut.
pub fn detect_scene_cuts(
    frames: &[(u64, LumaHistogram)],
    threshold: f32,
    min_shot_ms: u64,
) -> Vec<SceneCut> {
    if frames.len() < 2 {
        return Vec::new();
    }
    let thresh = threshold.clamp(0.01, 1.0);
    let mut cuts = Vec::new();
    let mut last_cut_ms: Option<u64> = None;

    for idx in 1..frames.len() {
        let (ts, ref curr) = frames[idx];
        let diff = frames[idx - 1].1.l1_diff(curr);
        if diff >= thresh {
            let allow = match last_cut_ms {
                Some(prev_ts) => ts.saturating_sub(prev_ts) >= min_shot_ms,
                None => true,
            };
            if allow {
                cuts.push(SceneCut {
                    timestamp_ms: ts,
                    frame_index: idx as u64,
                    histogram_diff: diff,
                });
                last_cut_ms = Some(ts);
            }
        }
    }
    cuts
}

/// One word-timed speech token in the multimodal index.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexedWord {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub confidence: f32,
    pub speaker_id: u16,
}

impl IndexedWord {
    pub fn new(text: &str, start_ms: u64, end_ms: u64, speaker_id: u16) -> Self {
        Self {
            text: text.to_string(),
            start_ms,
            end_ms: end_ms.max(start_ms),
            confidence: 1.0,
            speaker_id,
        }
    }

    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    pub fn normalized(&self) -> String {
        normalize_token(&self.text)
    }
}

/// A contiguous speech segment (utterance / speaker turn) made of word-timed tokens.
#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker_id: u16,
    pub words: Vec<IndexedWord>,
}

impl TranscriptSegment {
    pub fn from_words(speaker_id: u16, words: Vec<IndexedWord>) -> Self {
        let start_ms = words.first().map(|w| w.start_ms).unwrap_or(0);
        let end_ms = words.last().map(|w| w.end_ms).unwrap_or(start_ms);
        Self {
            start_ms,
            end_ms,
            speaker_id,
            words,
        }
    }

    /// Convert to a `sex_splice::transcript::Transcript` for a given `media_id`.
    pub fn to_splice_transcript(&self, media_id: u32) -> Transcript {
        let words = self
            .words
            .iter()
            .map(|w| Word {
                text: w.text.clone(),
                source: Range::new((w.start_ms * 1000) as i64, (w.end_ms * 1000) as i64),
            })
            .collect();
        Transcript {
            media: media_id,
            words,
        }
    }
}

/// Configuration for the automatic dead-air / silence span detector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SilenceDetectorConfig {
    /// Minimum contiguous silence duration (ms) required to report a dead-air span.
    pub min_silence_ms: u64,
    /// RMS level threshold in dBFS below which audio is considered silent (e.g. `-40.0`).
    pub threshold_db: f32,
    /// Analysis frame hop in milliseconds (e.g. `20` ms).
    pub frame_ms: u64,
    /// Breathing margin kept at each edge when converting silence into a cut (ms).
    pub keep_margin_ms: u64,
}

impl Default for SilenceDetectorConfig {
    fn default() -> Self {
        Self {
            min_silence_ms: 800,
            threshold_db: -40.0,
            frame_ms: 20,
            keep_margin_ms: 150,
        }
    }
}

/// A detected dead-air / silence span.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SilenceSpan {
    pub start_ms: u64,
    pub end_ms: u64,
    pub avg_db: f32,
}

impl SilenceSpan {
    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

/// Detect dead-air silence spans from pre-computed per-frame RMS dB levels.
pub fn detect_silence_from_rms_db(
    frame_db: &[f32],
    cfg: SilenceDetectorConfig,
) -> Vec<SilenceSpan> {
    if frame_db.is_empty() || cfg.frame_ms == 0 {
        return Vec::new();
    }
    let mut spans = Vec::new();
    let mut run_start: Option<usize> = None;
    let mut run_db_sum = 0.0f32;
    let mut run_count = 0usize;

    for (i, &db) in frame_db.iter().enumerate() {
        if db <= cfg.threshold_db {
            if run_start.is_none() {
                run_start = Some(i);
                run_db_sum = 0.0;
                run_count = 0;
            }
            run_db_sum += db;
            run_count += 1;
        } else if let Some(start_idx) = run_start.take() {
            let start_ms = start_idx as u64 * cfg.frame_ms;
            let end_ms = i as u64 * cfg.frame_ms;
            if end_ms.saturating_sub(start_ms) >= cfg.min_silence_ms {
                spans.push(SilenceSpan {
                    start_ms,
                    end_ms,
                    avg_db: run_db_sum / (run_count.max(1) as f32),
                });
            }
        }
    }

    if let Some(start_idx) = run_start {
        let start_ms = start_idx as u64 * cfg.frame_ms;
        let end_ms = frame_db.len() as u64 * cfg.frame_ms;
        if end_ms.saturating_sub(start_ms) >= cfg.min_silence_ms {
            spans.push(SilenceSpan {
                start_ms,
                end_ms,
                avg_db: run_db_sum / (run_count.max(1) as f32),
            });
        }
    }

    spans
}

/// Detect dead-air silence spans directly from mono `f32` PCM samples (`-1.0..=1.0`).
pub fn detect_silence_spans(
    mono_samples: &[f32],
    sample_rate: u32,
    cfg: SilenceDetectorConfig,
) -> Vec<SilenceSpan> {
    if mono_samples.is_empty() || sample_rate == 0 || cfg.frame_ms == 0 {
        return Vec::new();
    }
    let samples_per_frame = ((sample_rate as u64 * cfg.frame_ms) / 1_000).max(1) as usize;
    let mut frame_db = Vec::with_capacity(mono_samples.len().div_ceil(samples_per_frame));

    for chunk in mono_samples.chunks(samples_per_frame) {
        let mut energy = 0.0f32;
        for &s in chunk {
            energy += s * s;
        }
        let rms = sqrt_f32(energy / (chunk.len() as f32));
        let db = if rms <= 1e-9 { -120.0 } else { linear_to_db(rms) };
        frame_db.push(db);
    }

    detect_silence_from_rms_db(&frame_db, cfg)
}

/// A detected filler word or multi-word filler phrase (`um`, `uh`, `like`, `you know`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FillerMatch {
    pub word_indices: Vec<usize>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub phrase: String,
}

/// Detect single-word and multi-word filler phrases across word-timed tokens.
pub fn detect_filler_words(words: &[IndexedWord]) -> Vec<FillerMatch> {
    if words.is_empty() {
        return Vec::new();
    }
    let norms: Vec<String> = words.iter().map(|w| w.normalized()).collect();
    let mut matches = Vec::new();
    let mut i = 0usize;

    while i < words.len() {
        // 1. Check multi-word filler phrases first (longest match).
        let mut matched_multi = false;
        for phrase in MULTI_WORD_FILLERS {
            let plen = phrase.len();
            if i + plen <= norms.len() {
                let mut ok = true;
                for k in 0..plen {
                    if norms[i + k].as_str() != phrase[k] {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    let indices: Vec<usize> = (i..i + plen).collect();
                    let label = phrase.join(" ");
                    matches.push(FillerMatch {
                        word_indices: indices,
                        start_ms: words[i].start_ms,
                        end_ms: words[i + plen - 1].end_ms,
                        phrase: label,
                    });
                    i += plen;
                    matched_multi = true;
                    break;
                }
            }
        }
        if matched_multi {
            continue;
        }

        // 2. Check single-word fillers.
        if SINGLE_WORD_FILLERS.contains(&norms[i].as_str()) {
            matches.push(FillerMatch {
                word_indices: alloc::vec![i],
                start_ms: words[i].start_ms,
                end_ms: words[i].end_ms,
                phrase: norms[i].clone(),
            });
        }
        i += 1;
    }

    matches
}

/// A detected false-start / retake where the speaker restarted the same phrase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetakeMatch {
    /// Inclusive word index range `(first, last)` of the abandoned first take.
    pub first_take_indices: (usize, usize),
    /// Inclusive word index range `(first, last)` of the kept second take prefix.
    pub second_take_indices: (usize, usize),
    /// Non-destructive cut range removing the abandoned first take up to the restart.
    pub cut_start_ms: u64,
    pub cut_end_ms: u64,
    pub repeated_phrase: String,
}

/// Detect false-starts and retakes in a word sequence.
///
/// Looks for a 2+ word opening phrase that repeats within `max_lookahead_words` (e.g.
/// `"Today we are going to..."` followed shortly by `"Today we are going to build..."`)
/// and flags the entire abandoned first take `[i .. j-1]` for removal.
pub fn detect_retakes(
    words: &[IndexedWord],
    min_match_words: usize,
    max_lookahead_words: usize,
) -> Vec<RetakeMatch> {
    let min_n = min_match_words.max(2);
    if words.len() < min_n * 2 {
        return Vec::new();
    }
    let norms: Vec<String> = words.iter().map(|w| w.normalized()).collect();
    let mut retakes = Vec::new();
    let mut i = 0usize;

    while i + min_n < words.len() {
        if norms[i].is_empty() {
            i += 1;
            continue;
        }
        let search_end = (i + max_lookahead_words.max(min_n + 1)).min(words.len());
        let mut found: Option<(usize, usize)> = None;

        // Search for the earliest restart position `j > i` sharing at least `min_n` words.
        for j in (i + min_n)..search_end {
            if norms[j] != norms[i] {
                continue;
            }
            let mut k = 0usize;
            while i + k < j && j + k < words.len() && norms[i + k] == norms[j + k] {
                k += 1;
            }
            if k >= min_n {
                found = Some((j, k));
                break;
            }
        }

        if let Some((j, k)) = found {
            let repeated = norms[i..i + k].join(" ");
            retakes.push(RetakeMatch {
                first_take_indices: (i, j - 1),
                second_take_indices: (j, j + k - 1),
                cut_start_ms: words[i].start_ms,
                cut_end_ms: words[j].start_ms.max(words[j - 1].end_ms),
                repeated_phrase: repeated,
            });
            i = j + k;
        } else {
            i += 1;
        }
    }

    retakes
}

/// Why a non-destructive deletion cut was emitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CutReason {
    DeadAir,
    FillerWord,
    Retake,
    Manual,
    Custom(String),
}

/// A single non-destructive deletion range on a source timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct EditCut {
    pub start_ms: u64,
    pub end_ms: u64,
    pub reason: CutReason,
    pub label: String,
    pub confidence: f32,
}

impl EditCut {
    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

/// Non-destructive list of source deletions emitted by the AI indexer or editor passes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EditCutList {
    pub media_id: u32,
    pub total_duration_ms: u64,
    pub cuts: Vec<EditCut>,
}

impl EditCutList {
    pub fn new(media_id: u32, total_duration_ms: u64) -> Self {
        Self {
            media_id,
            total_duration_ms,
            cuts: Vec::new(),
        }
    }

    pub fn push(&mut self, cut: EditCut) {
        if cut.end_ms > cut.start_ms {
            self.cuts.push(cut);
        }
    }

    /// Sort cuts chronologically, clamp to `total_duration_ms`, and merge overlapping spans.
    pub fn normalize_and_merge(&mut self) {
        if self.cuts.is_empty() {
            return;
        }
        let max_ms = self.total_duration_ms;
        for c in &mut self.cuts {
            if max_ms > 0 {
                c.start_ms = c.start_ms.min(max_ms);
                c.end_ms = c.end_ms.min(max_ms);
            }
        }
        self.cuts.retain(|c| c.end_ms > c.start_ms);
        self.cuts.sort_by_key(|c| (c.start_ms, c.end_ms));

        let mut merged: Vec<EditCut> = Vec::with_capacity(self.cuts.len());
        for cut in self.cuts.drain(..) {
            if let Some(last) = merged.last_mut() {
                if cut.start_ms <= last.end_ms {
                    if cut.end_ms > last.end_ms {
                        last.end_ms = cut.end_ms;
                    }
                    if cut.confidence < last.confidence {
                        last.confidence = cut.confidence;
                    }
                    continue;
                }
            }
            merged.push(cut);
        }
        self.cuts = merged;
    }

    /// Total milliseconds removed (assumes `normalize_and_merge` was called or computes cleanly).
    pub fn total_removed_ms(&self) -> u64 {
        self.cuts.iter().map(|c| c.duration_ms()).sum()
    }

    /// Returns the remaining kept `(start_ms, end_ms)` source spans after applying all cuts.
    pub fn kept_spans(&self) -> Vec<(u64, u64)> {
        let mut copy = self.clone();
        copy.normalize_and_merge();
        let mut kept = Vec::new();
        let mut cursor = 0u64;
        for c in &copy.cuts {
            if c.start_ms > cursor {
                kept.push((cursor, c.start_ms));
            }
            cursor = cursor.max(c.end_ms);
        }
        if self.total_duration_ms > cursor {
            kept.push((cursor, self.total_duration_ms));
        }
        kept
    }

    /// Bridge non-destructive deletions directly to `sex_splice::transcript::SourceCut`s.
    pub fn to_source_cuts(&self) -> Vec<SourceCut> {
        let mut copy = self.clone();
        copy.normalize_and_merge();
        copy.cuts
            .into_iter()
            .map(|c| SourceCut {
                media: self.media_id,
                range: Range::new((c.start_ms * 1000) as i64, (c.end_ms * 1000) as i64),
            })
            .collect()
    }
}

/// Unified multimodal index over a 30–120 minute timeline.
#[derive(Clone, Debug, Default)]
pub struct MultimodalIndex {
    pub media_id: u32,
    pub duration_ms: u64,
    pub scene_cuts: Vec<SceneCut>,
    pub segments: Vec<TranscriptSegment>,
    pub silence_spans: Vec<SilenceSpan>,
    pub fillers: Vec<FillerMatch>,
    pub retakes: Vec<RetakeMatch>,
}

impl MultimodalIndex {
    /// Create a new index clamped to [`MAX_INDEX_DURATION_MS`] (120 minutes).
    pub fn new(media_id: u32, duration_ms: u64) -> Self {
        Self {
            media_id,
            duration_ms: duration_ms.min(MAX_INDEX_DURATION_MS),
            scene_cuts: Vec::new(),
            segments: Vec::new(),
            silence_spans: Vec::new(),
            fillers: Vec::new(),
            retakes: Vec::new(),
        }
    }

    /// Flatten all words across all transcript segments in chronological order.
    pub fn all_words(&self) -> Vec<IndexedWord> {
        let mut out = Vec::new();
        for seg in &self.segments {
            out.extend(seg.words.iter().cloned());
        }
        out.sort_by_key(|w| w.start_ms);
        out
    }

    /// Index scene cuts from luma histograms.
    pub fn index_scene_cuts(
        &mut self,
        frames: &[(u64, LumaHistogram)],
        threshold: f32,
        min_shot_ms: u64,
    ) {
        self.scene_cuts = detect_scene_cuts(frames, threshold, min_shot_ms);
    }

    /// Index silence spans from precomputed frame RMS dB levels.
    pub fn index_silence_from_db(&mut self, frame_db: &[f32], cfg: SilenceDetectorConfig) {
        self.silence_spans = detect_silence_from_rms_db(frame_db, cfg);
    }

    /// Index transcript segments and automatically run filler + retake detection.
    pub fn index_transcript_segments(&mut self, segments: Vec<TranscriptSegment>) {
        self.segments = segments;
        let words = self.all_words();
        self.fillers = detect_filler_words(&words);
        self.retakes = detect_retakes(&words, 2, 16);
    }

    /// Search indexed words by case-insensitive normalized substring.
    pub fn search_words(&self, query: &str) -> Vec<&IndexedWord> {
        let q = normalize_token(query);
        if q.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for seg in &self.segments {
            for w in &seg.words {
                if w.normalized().contains(&q) {
                    hits.push(w);
                }
            }
        }
        hits
    }

    /// Emit a merged, non-destructive [`EditCutList`] for dead-air, filler words, and retakes.
    pub fn build_cleanup_cut_list(
        &self,
        keep_silence_margin_ms: u64,
        include_silence: bool,
        include_fillers: bool,
        include_retakes: bool,
    ) -> EditCutList {
        let mut list = EditCutList::new(self.media_id, self.duration_ms);

        if include_silence {
            for s in &self.silence_spans {
                let start = s.start_ms.saturating_add(keep_silence_margin_ms);
                let end = s.end_ms.saturating_sub(keep_silence_margin_ms);
                if end > start {
                    list.push(EditCut {
                        start_ms: start,
                        end_ms: end,
                        reason: CutReason::DeadAir,
                        label: format!("Dead air ({} ms)", end - start),
                        confidence: 0.95,
                    });
                }
            }
        }

        if include_fillers {
            for f in &self.fillers {
                list.push(EditCut {
                    start_ms: f.start_ms,
                    end_ms: f.end_ms,
                    reason: CutReason::FillerWord,
                    label: format!("Filler \"{}\"", f.phrase),
                    confidence: 0.90,
                });
            }
        }

        if include_retakes {
            for r in &self.retakes {
                list.push(EditCut {
                    start_ms: r.cut_start_ms,
                    end_ms: r.cut_end_ms,
                    reason: CutReason::Retake,
                    label: format!("Retake \"{}\"", r.repeated_phrase),
                    confidence: 0.88,
                });
            }
        }

        list.normalize_and_merge();
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn scene_cut_detector_finds_luma_histogram_transitions_with_debounce() {
        let dark = LumaHistogram::from_luma_samples(&[16u8; 256]);
        let bright = LumaHistogram::from_luma_samples(&[235u8; 256]);
        let mid = LumaHistogram::from_luma_samples(&[128u8; 256]);

        assert!(dark.l1_diff(&dark) < 1e-6);
        assert!((dark.l1_diff(&bright) - 1.0).abs() < 1e-5);

        let frames = vec![
            (0, dark.clone()),
            (33, dark.clone()),
            (1_000, bright.clone()), // cut 1
            (1_100, dark.clone()),   // suppressed by min_shot_ms = 500
            (2_000, mid.clone()),    // cut 2 (1000ms after cut 1)
        ];
        let cuts = detect_scene_cuts(&frames, 0.45, 500);
        assert_eq!(cuts.len(), 2);
        assert_eq!(cuts[0].timestamp_ms, 1_000);
        assert_eq!(cuts[1].timestamp_ms, 2_000);
    }

    #[test]
    fn silence_detector_flags_dead_air_and_respects_min_duration() {
        let sr = 1_000u32; // 1 kHz for concise test buffers
        let mut pcm = Vec::new();
        // 500 ms loud speech (~ -6 dBFS)
        for _ in 0..500 {
            pcm.push(0.5);
        }
        // 1200 ms dead air (~ -90 dBFS)
        for _ in 0..1200 {
            pcm.push(0.00003);
        }
        // 300 ms loud speech
        for _ in 0..300 {
            pcm.push(0.5);
        }
        // 300 ms short pause (below min_silence_ms = 800)
        for _ in 0..300 {
            pcm.push(0.0);
        }
        // 400 ms loud speech
        for _ in 0..400 {
            pcm.push(0.5);
        }

        let cfg = SilenceDetectorConfig {
            min_silence_ms: 800,
            threshold_db: -40.0,
            frame_ms: 50,
            keep_margin_ms: 100,
        };
        let spans = detect_silence_spans(&pcm, sr, cfg);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].start_ms, 500);
        assert_eq!(spans[0].end_ms, 1700);
        assert!(spans[0].avg_db < -40.0);
    }

    #[test]
    fn filler_and_retake_detectors_emit_merged_non_destructive_cut_list() {
        let words = vec![
            IndexedWord::new("Today", 0, 300, 0),
            IndexedWord::new("we", 310, 450, 0),
            IndexedWord::new("build", 460, 700, 0),
            IndexedWord::new("uh,", 750, 950, 0),
            IndexedWord::new("Today", 1_100, 1_400, 0),
            IndexedWord::new("we", 1_410, 1_550, 0),
            IndexedWord::new("build", 1_560, 1_850, 0),
            IndexedWord::new("Splicy,", 1_900, 2_300, 0),
            IndexedWord::new("you", 2_350, 2_500, 0),
            IndexedWord::new("know,", 2_510, 2_750, 0),
            IndexedWord::new("like", 2_800, 3_000, 0),
            IndexedWord::new("fast.", 3_050, 3_400, 0),
        ];

        let mut index = MultimodalIndex::new(7, 30 * 60 * 1_000); // 30-min timeline
        index.index_transcript_segments(vec![TranscriptSegment::from_words(0, words)]);

        assert_eq!(index.fillers.len(), 3); // "uh", "you know", "like"
        assert_eq!(index.fillers[1].phrase, "you know");
        assert_eq!(index.retakes.len(), 1);
        assert_eq!(index.retakes[0].repeated_phrase, "today we build");
        assert_eq!(index.retakes[0].first_take_indices, (0, 3));

        let cut_list = index.build_cleanup_cut_list(100, false, true, true);
        // Retake (0..1100) absorbs "uh" (750..950); "you know" (2350..2750) and "like" (2800..3000) stay separate.
        assert_eq!(cut_list.cuts.len(), 3);
        assert_eq!(cut_list.cuts[0].start_ms, 0);
        assert_eq!(cut_list.cuts[0].end_ms, 1_100);
        assert_eq!(cut_list.to_source_cuts().len(), 3);
        assert_eq!(cut_list.to_source_cuts()[0].range, Range::new(0, 1_100_000));

        let kept = cut_list.kept_spans();
        assert_eq!(kept[0], (1_100, 2_350));
    }
}
