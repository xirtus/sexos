// SPDX-License-Identifier: GPL-3.0-only
//! Local zero-cloud AI Writing Assist, Readability/Style Analyzer, Tracked-Change
//! Rewrite Suggester, and Document Outline / Key-Takeaway Extractor for Assuit.
//!
//! Pure Rust with zero network calls and zero platform dependencies so both the
//! SexOS UI and host unit tests can analyze prose, wrap style or AI rewrites into
//! auditable [`RevisionLog`] entries authored by `"local-ai"`, and extract outlines
//! and key-takeaway summary bullets offline.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use crate::comments_track::{
    RevisionId, RevisionLog, RevisionResolution, TextRange, apply_resolution_to_string,
};

/// Author identifier stamped on all tracked-change rewrite suggestions produced by
/// the local writing assistant.
pub const LOCAL_AI_AUTHOR: &str = "local-ai";

// ---------------------------------------------------------------------------
// Style Issues & Readability Report
// ---------------------------------------------------------------------------

/// A localized writing or style issue identified in a document.
///
/// Every `range` is a half-open character offset `[start, end)` matching
/// [`crate::comments_track::TextRange`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StyleIssue {
    /// Passive voice construction (e.g., `"was written"`, `"is being reviewed"`).
    PassiveVoice {
        range: TextRange,
        phrase: String,
        suggestion: Option<String>,
    },
    /// Immediate or nearby repetition of the same word within the configured window.
    WordRepetition {
        range: TextRange,
        word: String,
        /// Distance in words from the previous occurrence (`1` = immediately adjacent).
        distance_words: usize,
    },
    /// Sentence exceeding the analyzer's word-count threshold.
    LongSentence {
        range: TextRange,
        word_count: usize,
        threshold: usize,
    },
    /// Weak qualifier or hedging filler word/phrase (e.g., `"very"`, `"really"`, `"sort of"`).
    WeakQualifier {
        range: TextRange,
        word: String,
        suggestion: Option<String>,
    },
}

impl StyleIssue {
    /// Returns the character-offset [`TextRange`] of this issue in the source document.
    #[inline]
    pub const fn range(&self) -> TextRange {
        match self {
            Self::PassiveVoice { range, .. }
            | Self::WordRepetition { range, .. }
            | Self::LongSentence { range, .. }
            | Self::WeakQualifier { range, .. } => *range,
        }
    }

    /// Returns a concise human-readable diagnostic message for this issue.
    pub fn summary(&self) -> String {
        match self {
            Self::PassiveVoice { phrase, .. } => {
                format!("Passive voice: \"{phrase}\" — consider active voice")
            }
            Self::WordRepetition {
                word,
                distance_words,
                ..
            } => {
                if *distance_words == 1 {
                    format!("Repeated adjacent word: \"{word}\"")
                } else {
                    format!("Word \"{word}\" repeated within {distance_words} words")
                }
            }
            Self::LongSentence {
                word_count,
                threshold,
                ..
            } => {
                format!("Long sentence ({word_count} words; target <= {threshold})")
            }
            Self::WeakQualifier { word, .. } => {
                format!("Weak qualifier: \"{word}\" — consider tightening or removing")
            }
        }
    }
}

/// Complete local readability and style analysis report for a document.
#[derive(Clone, Debug, PartialEq)]
pub struct ReadabilityReport {
    pub word_count: usize,
    pub sentence_count: usize,
    pub syllable_count: usize,
    pub avg_sentence_length: f64,
    pub avg_syllables_per_word: f64,
    /// Flesch Reading Ease score (`206.835 - 1.015 * ASL - 84.6 * ASW`).
    /// Higher is easier to read (~60–70 is standard prose; ~90+ is very easy).
    pub flesch_reading_ease: f64,
    /// Flesch-Kincaid Grade Level (`0.39 * ASL + 11.8 * ASW - 15.59`).
    pub flesch_kincaid_grade: f64,
    pub issues: Vec<StyleIssue>,
}

// ---------------------------------------------------------------------------
// Writing & Style Analyzer
// ---------------------------------------------------------------------------

/// Configurable zero-cloud writing and style analyzer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WritingAnalyzer {
    /// Sentences with strictly more than this many words are flagged as [`StyleIssue::LongSentence`].
    pub long_sentence_threshold: usize,
    /// Maximum word distance for flagging nearby content-word repetition (`>= 1`).
    pub repetition_window: usize,
}

impl Default for WritingAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl WritingAnalyzer {
    /// Creates an analyzer with standard prose defaults (25-word sentence threshold,
    /// 5-word repetition window).
    pub const fn new() -> Self {
        Self {
            long_sentence_threshold: 25,
            repetition_window: 5,
        }
    }

    /// Creates an analyzer with custom sentence-length and repetition-window thresholds.
    pub const fn with_thresholds(long_sentence_threshold: usize, repetition_window: usize) -> Self {
        Self {
            long_sentence_threshold,
            repetition_window,
        }
    }

    /// Analyzes `text` locally and returns a [`ReadabilityReport`] with Flesch-Kincaid
    /// metrics and all detected [`StyleIssue`] spans.
    pub fn analyze(&self, text: &str) -> ReadabilityReport {
        let sentences = split_sentences(text);
        let mut word_count = 0usize;
        let mut syllable_count = 0usize;
        let mut all_words: Vec<WordToken> = Vec::new();
        let mut issues: Vec<StyleIssue> = Vec::new();

        for sentence in &sentences {
            let s_word_count = sentence.words.len();
            word_count += s_word_count;
            for w in &sentence.words {
                syllable_count += count_syllables(&w.lower);
            }
            all_words.extend(sentence.words.iter().cloned());

            if s_word_count > self.long_sentence_threshold {
                issues.push(StyleIssue::LongSentence {
                    range: sentence.range,
                    word_count: s_word_count,
                    threshold: self.long_sentence_threshold,
                });
            }

            detect_passive_voice(text, &sentence.words, &mut issues);
            detect_weak_qualifiers(&sentence.words, &mut issues);
        }

        if self.repetition_window > 0 {
            detect_word_repetitions(&all_words, self.repetition_window, &mut issues);
        }

        // Sort issues deterministically by document offset.
        issues.sort_by_key(|issue| {
            let r = issue.range();
            (r.start, r.end)
        });

        let sentence_count = if word_count == 0 {
            0
        } else {
            sentences.len().max(1)
        };

        let (avg_sentence_length, avg_syllables_per_word, flesch_reading_ease, flesch_kincaid_grade) =
            if word_count == 0 || sentence_count == 0 {
                (0.0, 0.0, 0.0, 0.0)
            } else {
                let asl = word_count as f64 / sentence_count as f64;
                let asw = syllable_count as f64 / word_count as f64;
                let ease = 206.835 - 1.015 * asl - 84.6 * asw;
                let grade = 0.39 * asl + 11.8 * asw - 15.59;
                (asl, asw, ease, grade)
            };

        ReadabilityReport {
            word_count,
            sentence_count,
            syllable_count,
            avg_sentence_length,
            avg_syllables_per_word,
            flesch_reading_ease,
            flesch_kincaid_grade,
            issues,
        }
    }
}

/// Estimates English syllable count for a single word using a fast, deterministic
/// vowel-group heuristic with silent-`e`, `-le`, and `-ed` adjustments.
pub fn count_syllables(word: &str) -> usize {
    let letters: Vec<char> = word
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_lowercase())
        .collect();

    if letters.is_empty() {
        return 0;
    }
    if letters.len() <= 3 {
        return 1;
    }

    let is_vowel = |c: char| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y');

    let mut groups = 0usize;
    let mut prev_vowel = false;
    for &c in &letters {
        let v = is_vowel(c);
        if v && !prev_vowel {
            groups += 1;
        }
        prev_vowel = v;
    }

    let n = letters.len();

    // Common vowel hiatus pairs that form two syllables (e.g. "create", "quiet", "area").
    for pair in letters.windows(2) {
        if matches!(
            (pair[0], pair[1]),
            ('i', 'a') | ('i', 'o') | ('e', 'o') | ('u', 'a') | ('e', 'a') if n >= 5 && letters.ends_with(&['t', 'e'])
        ) {
            groups += 1;
        }
    }

    // Trailing silent 'e' (except consonant + "le" like "table", or double vowel like "tree").
    if letters[n - 1] == 'e' && groups > 1 {
        let ends_consonant_le = n >= 3 && letters[n - 2] == 'l' && !is_vowel(letters[n - 3]);
        let ends_vowel_e = n >= 2 && is_vowel(letters[n - 2]);
        if !ends_consonant_le && !ends_vowel_e {
            groups -= 1;
        }
    }

    // Trailing "-ed" when not preceded by 't' or 'd' (e.g. "walked" -> 1, "wanted" -> 2).
    if n >= 4
        && letters[n - 2] == 'e'
        && letters[n - 1] == 'd'
        && !matches!(letters[n - 3], 't' | 'd')
        && !is_vowel(letters[n - 3])
        && groups > 1
    {
        groups -= 1;
    }

    groups.max(1)
}

// ---------------------------------------------------------------------------
// Tracked-Change Rewrite Suggester
// ---------------------------------------------------------------------------

/// Handle to a single rewrite suggestion recorded in a [`RevisionLog`] under
/// [`LOCAL_AI_AUTHOR`] (`"local-ai"`).
///
/// Replacements are represented as a tracked `Delete` of the original text followed
/// by a tracked `Insert` of the replacement text, matching Assuit's standard
/// [`RevisionLog`] model so users can accept or reject either via this handle or
/// directly through [`RevisionLog::accept`] / [`RevisionLog::reject`] /
/// [`RevisionLog::accept_all`] / [`RevisionLog::reject_all`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackedRewrite {
    pub delete_id: Option<RevisionId>,
    pub insert_id: Option<RevisionId>,
    pub original_text: String,
    pub replacement_text: String,
    pub rationale: String,
}

impl TrackedRewrite {
    /// Returns all [`RevisionId`]s created for this rewrite in application order.
    pub fn revision_ids(&self) -> Vec<RevisionId> {
        let mut ids = Vec::with_capacity(2);
        if let Some(id) = self.delete_id {
            ids.push(id);
        }
        if let Some(id) = self.insert_id {
            ids.push(id);
        }
        ids
    }

    /// Accepts this rewrite suggestion in `log` and applies every resulting
    /// [`RevisionResolution`] to `doc`.
    pub fn accept(&self, doc: &mut String, log: &mut RevisionLog) -> Vec<RevisionResolution> {
        let mut resolutions = Vec::with_capacity(2);
        for id in self.revision_ids() {
            if let Some(res) = log.accept(id) {
                apply_resolution_to_string(doc, &res);
                resolutions.push(res);
            }
        }
        resolutions
    }

    /// Rejects this rewrite suggestion in `log` and applies every resulting
    /// [`RevisionResolution`] to `doc`, restoring the original text.
    pub fn reject(&self, doc: &mut String, log: &mut RevisionLog) -> Vec<RevisionResolution> {
        let mut resolutions = Vec::with_capacity(2);
        for id in self.revision_ids() {
            if let Some(res) = log.reject(id) {
                apply_resolution_to_string(doc, &res);
                resolutions.push(res);
            }
        }
        resolutions
    }
}

/// Wraps a rewrite suggestion over `range` in `doc` directly into `log` as
/// [`RevisionLog`] entries authored by [`LOCAL_AI_AUTHOR`] (`"local-ai"`).
///
/// - If `range` covers non-empty text and `replacement` differs, records a tracked
///   `Delete` over `range` (leaving the original text visible as strikethrough).
/// - If `replacement` is non-empty and differs from the original text, inserts
///   `replacement` into `doc` immediately after `range` and records a tracked `Insert`.
/// - If the replacement is identical to the existing slice at `range`, no revisions
///   are recorded and both `delete_id` and `insert_id` are `None`.
pub fn suggest_rewrite_as_revision(
    doc: &mut String,
    log: &mut RevisionLog,
    range: TextRange,
    replacement: &str,
    rationale: impl Into<String>,
    timestamp: u64,
) -> TrackedRewrite {
    let char_count = doc.chars().count();
    let start = range.start.min(char_count);
    let end = range.end.min(char_count);

    let byte_start = char_to_byte_offset(doc, start);
    let byte_end = char_to_byte_offset(doc, end);
    let original_text = doc[byte_start..byte_end].to_string();
    let rationale = rationale.into();

    if original_text == replacement {
        return TrackedRewrite {
            delete_id: None,
            insert_id: None,
            original_text,
            replacement_text: replacement.to_string(),
            rationale,
        };
    }

    let delete_id = if !original_text.is_empty() {
        Some(log.record_delete(LOCAL_AI_AUTHOR, timestamp, start, &original_text))
    } else {
        None
    };

    let insert_id = if !replacement.is_empty() {
        let insert_char_offset = start + original_text.chars().count();
        let insert_byte_offset = char_to_byte_offset(doc, insert_char_offset);
        doc.insert_str(insert_byte_offset, replacement);
        Some(log.record_insert(LOCAL_AI_AUTHOR, timestamp, insert_char_offset, replacement))
    } else {
        None
    };

    TrackedRewrite {
        delete_id,
        insert_id,
        original_text,
        replacement_text: replacement.to_string(),
        rationale,
    }
}

/// Automatically converts immediately fixable [`StyleIssue`]s (such as adjacent word
/// repetitions like `"the the"`) into `"local-ai"` tracked-change rewrites.
///
/// Applies edits from right to left so earlier character ranges remain valid.
pub fn suggest_style_fixes_as_revisions(
    doc: &mut String,
    log: &mut RevisionLog,
    issues: &[StyleIssue],
    timestamp: u64,
) -> Vec<TrackedRewrite> {
    let mut fixable: Vec<(TextRange, String, String)> = Vec::new();
    for issue in issues {
        if let StyleIssue::WordRepetition {
            range,
            word,
            distance_words: 1,
        } = issue
        {
            // Expand backward by 1 space if preceded by a space so deleting the duplicate
            // doesn't leave a double space.
            let expanded = expand_leading_space(doc, *range);
            fixable.push((
                expanded,
                String::new(),
                format!("Remove duplicate adjacent word \"{word}\""),
            ));
        }
    }

    // Sort right-to-left so earlier char offsets remain valid across edits.
    fixable.sort_by(|a, b| b.0.start.cmp(&a.0.start));

    let mut rewrites = Vec::with_capacity(fixable.len());
    for (range, replacement, rationale) in fixable {
        rewrites.push(suggest_rewrite_as_revision(
            doc,
            log,
            range,
            &replacement,
            rationale,
            timestamp,
        ));
    }
    rewrites.reverse();
    rewrites
}

// ---------------------------------------------------------------------------
// Document Outline & Key-Takeaway Extractor
// ---------------------------------------------------------------------------

/// A single heading entry extracted from a Markdown or structured plain-text document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineNode {
    /// Heading depth (`1` for `#`, `2` for `##`, ..., up to `6`).
    pub level: u8,
    /// Cleaned heading text without leading `#` markers.
    pub title: String,
    /// Zero-based line number in the source document.
    pub line: usize,
    /// Character offset range of the heading line in the source document.
    pub range: TextRange,
}

/// Extracts a structured heading outline from a Markdown document.
pub fn extract_outline(doc: &str) -> Vec<OutlineNode> {
    let mut outline = Vec::new();
    let mut char_offset = 0usize;

    for (line_idx, raw_line) in doc.split('\n').enumerate() {
        let line_char_len = raw_line.chars().count();
        let trimmed = raw_line.trim();
        if let Some((level, title)) = parse_markdown_heading(trimmed) {
            outline.push(OutlineNode {
                level,
                title: title.to_string(),
                line: line_idx,
                range: TextRange::new(char_offset, char_offset + line_char_len),
            });
        }
        char_offset += line_char_len + 1; // +1 for '\n'
    }

    outline
}

/// Extracts up to `max_bullets` key-takeaway summary bullets from `doc` using a
/// deterministic, zero-cloud extractive scoring algorithm (TF weighting + heading
/// topical overlap + lead-sentence & cue-phrase boosts + Jaccard deduplication).
///
/// Selected bullets are returned in their original document order.
pub fn extract_summary_bullets(doc: &str, max_bullets: usize) -> Vec<String> {
    if max_bullets == 0 || doc.trim().is_empty() {
        return Vec::new();
    }

    let outline = extract_outline(doc);
    let mut heading_terms: BTreeSet<String> = BTreeSet::new();
    for node in &outline {
        for tok in tokenize_plain_words(&node.title) {
            if tok.len() >= 3 && !is_stop_word(&tok) {
                heading_terms.insert(tok);
            }
        }
    }

    // Extract candidate body sentences (skipping heading-only lines).
    let candidates = extract_candidate_sentences(doc);
    if candidates.is_empty() {
        // Fallback: document contains only headings.
        return outline
            .into_iter()
            .take(max_bullets)
            .map(|n| n.title)
            .collect();
    }

    // Build global term-frequency map for content words.
    let mut tf: BTreeMap<String, usize> = BTreeMap::new();
    for cand in &candidates {
        for w in &cand.content_words {
            *tf.entry(w.clone()).or_insert(0) += 1;
        }
    }
    let max_tf = tf.values().copied().max().unwrap_or(1) as f64;

    // Score each candidate sentence.
    let mut scored: Vec<(usize, f64)> = candidates
        .iter()
        .enumerate()
        .map(|(idx, cand)| {
            let mut score = 0.0f64;

            if !cand.content_words.is_empty() {
                let tf_sum: f64 = cand
                    .content_words
                    .iter()
                    .map(|w| *tf.get(w).unwrap_or(&0) as f64 / max_tf)
                    .sum();
                score += tf_sum / (cand.content_words.len() as f64).sqrt();
            }

            // Lead sentence boost (first sentence of document or right after a heading).
            if cand.is_lead {
                score += 0.40;
            }

            // Heading topical overlap boost.
            let heading_hits = cand
                .content_words
                .iter()
                .filter(|w| heading_terms.contains(*w))
                .count()
                .min(4);
            score += 0.25 * heading_hits as f64;

            // Cue-phrase boost for takeaway/conclusion language.
            let cue_hits = cand
                .content_words
                .iter()
                .filter(|w| is_takeaway_cue(w))
                .count()
                .min(3);
            score += 0.30 * cue_hits as f64;

            // Penalize tiny fragments (< 4 words) or excessively verbose run-ons (> 45 words).
            if cand.word_count < 4 {
                score *= 0.45;
            } else if cand.word_count > 45 {
                score *= 0.80;
            }

            (idx, score)
        })
        .collect();

    // Sort by descending score, breaking ties by earlier document position.
    scored.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });

    // Greedily select top non-redundant sentences (Jaccard similarity <= 0.65).
    let mut selected_indices: Vec<usize> = Vec::with_capacity(max_bullets);
    for (idx, _) in scored {
        if selected_indices.len() >= max_bullets {
            break;
        }
        let cand_set = &candidates[idx].content_set;
        let redundant = selected_indices
            .iter()
            .any(|&chosen| jaccard_similarity(cand_set, &candidates[chosen].content_set) > 0.65);
        if !redundant {
            selected_indices.push(idx);
        }
    }

    // Restore original document order for natural reading flow.
    selected_indices.sort_unstable();
    selected_indices
        .into_iter()
        .map(|idx| candidates[idx].clean_text.clone())
        .collect()
}

// ---------------------------------------------------------------------------
// Internal Tokenization, Sentence Splitting & Pattern Detectors
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct WordToken {
    text: String,
    lower: String,
    range: TextRange,
}

#[derive(Clone, Debug)]
struct SentenceSpan {
    range: TextRange,
    words: Vec<WordToken>,
}

fn split_sentences(text: &str) -> Vec<SentenceSpan> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let total_chars = chars.len();
    let mut sentences = Vec::new();
    let mut seg_start = 0usize;

    let mut i = 0usize;
    while i < total_chars {
        let (_, ch) = chars[i];
        let mut is_boundary = false;

        if matches!(ch, '.' | '!' | '?') {
            // Avoid splitting decimals like "3.14".
            let prev_digit = i > 0 && chars[i - 1].1.is_ascii_digit();
            let next_digit = i + 1 < total_chars && chars[i + 1].1.is_ascii_digit();
            if !(ch == '.' && prev_digit && next_digit) {
                // Consume trailing closing quotes/parens or consecutive punctuation (e.g. "...").
                let mut end = i + 1;
                while end < total_chars
                    && matches!(chars[end].1, '.' | '!' | '?' | '"' | '\'' | ')' | ']')
                {
                    end += 1;
                }
                if end == total_chars || chars[end].1.is_whitespace() {
                    push_sentence_segment(text, &chars, seg_start, end, &mut sentences);
                    seg_start = end;
                    i = end;
                    is_boundary = true;
                }
            }
        } else if ch == '\n' {
            // Split on blank line (\n\n) or at the end of a markdown heading line.
            let line_slice = slice_chars(text, &chars, seg_start, i);
            let is_heading = parse_markdown_heading(line_slice.trim()).is_some();
            let next_is_newline = i + 1 < total_chars && chars[i + 1].1 == '\n';
            if is_heading || next_is_newline {
                push_sentence_segment(text, &chars, seg_start, i, &mut sentences);
                seg_start = i + 1;
                i += 1;
                is_boundary = true;
            }
        }

        if !is_boundary {
            i += 1;
        }
    }

    if seg_start < total_chars {
        push_sentence_segment(text, &chars, seg_start, total_chars, &mut sentences);
    }

    sentences
}

fn push_sentence_segment(
    text: &str,
    chars: &[(usize, char)],
    mut start: usize,
    mut end: usize,
    out: &mut Vec<SentenceSpan>,
) {
    while start < end && chars[start].1.is_whitespace() {
        start += 1;
    }
    while end > start && chars[end - 1].1.is_whitespace() {
        end -= 1;
    }
    if start >= end {
        return;
    }

    let words = tokenize_range(text, chars, start, end);
    if !words.is_empty() {
        out.push(SentenceSpan {
            range: TextRange::new(start, end),
            words,
        });
    }
}

fn tokenize_range(
    text: &str,
    chars: &[(usize, char)],
    start: usize,
    end: usize,
) -> Vec<WordToken> {
    let mut words = Vec::new();
    let mut i = start;

    while i < end {
        if chars[i].1.is_alphabetic() {
            let w_start = i;
            i += 1;
            while i < end {
                let c = chars[i].1;
                if c.is_alphabetic() {
                    i += 1;
                } else if matches!(c, '\'' | '\u{2019}' | '-')
                    && i + 1 < end
                    && chars[i + 1].1.is_alphabetic()
                {
                    i += 1;
                } else {
                    break;
                }
            }
            let raw = slice_chars(text, chars, w_start, i);
            words.push(WordToken {
                lower: raw.to_lowercase(),
                text: raw.to_string(),
                range: TextRange::new(w_start, i),
            });
        } else {
            i += 1;
        }
    }

    words
}

fn slice_chars<'a>(text: &'a str, chars: &[(usize, char)], start: usize, end: usize) -> &'a str {
    if start >= end || start >= chars.len() {
        return "";
    }
    let byte_start = chars[start].0;
    let byte_end = if end >= chars.len() {
        text.len()
    } else {
        chars[end].0
    };
    &text[byte_start..byte_end]
}

fn char_to_byte_offset(s: &str, char_offset: usize) -> usize {
    s.char_indices()
        .nth(char_offset)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn expand_leading_space(doc: &str, range: TextRange) -> TextRange {
    if range.start > 0 {
        if let Some(prev) = doc.chars().nth(range.start - 1) {
            if prev == ' ' {
                return TextRange::new(range.start - 1, range.end);
            }
        }
    }
    range
}

fn detect_passive_voice(text: &str, words: &[WordToken], issues: &mut Vec<StyleIssue>) {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0usize;
    while i < words.len() {
        if is_be_auxiliary(&words[i].lower) {
            // Allow up to 2 intervening adverbs (e.g. "was quickly written", "is not yet completed").
            let mut j = i + 1;
            let mut skipped = 0usize;
            while j < words.len() && skipped < 2 && is_passive_intervening_adverb(&words[j].lower) {
                j += 1;
                skipped += 1;
            }
            if j < words.len() && is_past_participle(&words[j].lower) {
                let span = TextRange::new(words[i].range.start, words[j].range.end);
                let phrase = slice_chars(text, &chars, span.start, span.end).to_string();
                issues.push(StyleIssue::PassiveVoice {
                    range: span,
                    phrase,
                    suggestion: Some("Rewrite in active voice with an explicit subject".into()),
                });
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
}

fn detect_word_repetitions(
    words: &[WordToken],
    window: usize,
    issues: &mut Vec<StyleIssue>,
) {
    for i in 1..words.len() {
        let cur = &words[i];
        let lookback_start = i.saturating_sub(window);
        // Check nearest match first (from i-1 back to lookback_start).
        for j in (lookback_start..i).rev() {
            if words[j].lower == cur.lower {
                let distance = i - j;
                // Always flag immediately adjacent duplicates (even "the the");
                // for non-adjacent repetition, require content words (len >= 4 and not stop word).
                if distance == 1 || (cur.lower.len() >= 4 && !is_stop_word(&cur.lower)) {
                    issues.push(StyleIssue::WordRepetition {
                        range: cur.range,
                        word: cur.text.clone(),
                        distance_words: distance,
                    });
                }
                break;
            }
        }
    }
}

fn detect_weak_qualifiers(words: &[WordToken], issues: &mut Vec<StyleIssue>) {
    let mut i = 0usize;
    while i < words.len() {
        // Two-word weak qualifiers first.
        if i + 1 < words.len() {
            let pair = (words[i].lower.as_str(), words[i + 1].lower.as_str());
            if matches!(
                pair,
                ("sort", "of") | ("kind", "of") | ("a", "bit") | ("a", "little")
            ) {
                let span = TextRange::new(words[i].range.start, words[i + 1].range.end);
                issues.push(StyleIssue::WeakQualifier {
                    range: span,
                    word: format!("{} {}", words[i].text, words[i + 1].text),
                    suggestion: Some("Remove hedging phrase for clearer prose".into()),
                });
                i += 2;
                continue;
            }
        }

        if is_weak_qualifier(&words[i].lower) {
            issues.push(StyleIssue::WeakQualifier {
                range: words[i].range,
                word: words[i].text.clone(),
                suggestion: Some("Remove qualifier or use a stronger verb/adjective".into()),
            });
        }
        i += 1;
    }
}

fn is_be_auxiliary(w: &str) -> bool {
    matches!(
        w,
        "am" | "is" | "are" | "was" | "were" | "be" | "been" | "being"
    )
}

fn is_passive_intervening_adverb(w: &str) -> bool {
    matches!(
        w,
        "not" | "never" | "always" | "already" | "often" | "just" | "still" | "also" | "yet"
            | "being" | "been"
    ) || (w.len() >= 5 && w.ends_with("ly"))
}

fn is_past_participle(w: &str) -> bool {
    if matches!(
        w,
        "written"
            | "built"
            | "made"
            | "done"
            | "seen"
            | "taken"
            | "given"
            | "known"
            | "shown"
            | "found"
            | "sent"
            | "kept"
            | "held"
            | "left"
            | "met"
            | "paid"
            | "put"
            | "read"
            | "run"
            | "said"
            | "set"
            | "sold"
            | "spent"
            | "told"
            | "thought"
            | "understood"
            | "won"
            | "broken"
            | "chosen"
            | "driven"
            | "eaten"
            | "fallen"
            | "forgotten"
            | "forgiven"
            | "frozen"
            | "gotten"
            | "hidden"
            | "proven"
            | "ridden"
            | "risen"
            | "shaken"
            | "spoken"
            | "stolen"
            | "sworn"
            | "thrown"
            | "torn"
            | "worn"
            | "woven"
            | "begun"
            | "drawn"
            | "drunk"
            | "flown"
            | "grown"
            | "rung"
            | "shrunk"
            | "sung"
            | "sunk"
            | "swum"
            | "brought"
            | "bought"
            | "caught"
            | "fought"
            | "taught"
            | "cut"
            | "hit"
            | "hurt"
            | "shut"
            | "split"
            | "spread"
    ) {
        return true;
    }

    if w.len() >= 4 && w.ends_with("ed") {
        // Exclude common non-participle nouns/adjectives ending in "-ed".
        return !matches!(
            w,
            "red"
                | "bed"
                | "fed"
                | "led"
                | "wed"
                | "shed"
                | "sled"
                | "speed"
                | "need"
                | "seed"
                | "feed"
                | "weed"
                | "deed"
                | "bleed"
                | "breed"
                | "creed"
                | "greed"
                | "steed"
                | "hundred"
                | "sacred"
                | "naked"
                | "wicked"
                | "crooked"
                | "rugged"
                | "ragged"
                | "jagged"
                | "wretched"
                | "aged"
                | "beloved"
                | "tired"
                | "excited"
                | "bored"
                | "interested"
                | "pleased"
                | "surprised"
                | "worried"
                | "scared"
                | "married"
                | "crowded"
        );
    }

    false
}

fn is_weak_qualifier(w: &str) -> bool {
    matches!(
        w,
        "very"
            | "really"
            | "quite"
            | "just"
            | "actually"
            | "basically"
            | "literally"
            | "somewhat"
            | "rather"
            | "fairly"
            | "pretty"
            | "perhaps"
            | "maybe"
            | "possibly"
            | "seemingly"
            | "apparently"
    )
}

fn is_stop_word(w: &str) -> bool {
    matches!(
        w,
        "the"
            | "a"
            | "an"
            | "and"
            | "or"
            | "but"
            | "if"
            | "then"
            | "else"
            | "to"
            | "of"
            | "in"
            | "on"
            | "for"
            | "at"
            | "by"
            | "as"
            | "be"
            | "is"
            | "are"
            | "was"
            | "were"
            | "been"
            | "being"
            | "have"
            | "has"
            | "had"
            | "do"
            | "does"
            | "did"
            | "it"
            | "its"
            | "this"
            | "that"
            | "these"
            | "those"
            | "with"
            | "from"
            | "into"
            | "onto"
            | "about"
            | "above"
            | "after"
            | "before"
            | "under"
            | "over"
            | "between"
            | "through"
            | "during"
            | "without"
            | "within"
            | "they"
            | "them"
            | "their"
            | "there"
            | "here"
            | "we"
            | "us"
            | "our"
            | "you"
            | "your"
            | "he"
            | "him"
            | "his"
            | "she"
            | "her"
            | "who"
            | "whom"
            | "which"
            | "what"
            | "when"
            | "where"
            | "why"
            | "how"
            | "all"
            | "any"
            | "both"
            | "each"
            | "more"
            | "most"
            | "other"
            | "some"
            | "such"
            | "no"
            | "nor"
            | "not"
            | "only"
            | "own"
            | "same"
            | "so"
            | "than"
            | "too"
            | "can"
            | "will"
            | "would"
            | "should"
            | "could"
            | "may"
            | "might"
    )
}

fn is_takeaway_cue(w: &str) -> bool {
    matches!(
        w,
        "key"
            | "important"
            | "summary"
            | "conclusion"
            | "concludes"
            | "result"
            | "results"
            | "therefore"
            | "critical"
            | "primary"
            | "recommend"
            | "recommends"
            | "recommended"
            | "achieved"
            | "achieves"
            | "reduces"
            | "reduced"
            | "improves"
            | "improved"
            | "ensures"
            | "guarantees"
            | "enables"
            | "eliminates"
    )
}

fn parse_markdown_heading(trimmed_line: &str) -> Option<(u8, &str)> {
    let hashes = trimmed_line.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &trimmed_line[hashes..];
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let title = rest.trim().trim_end_matches('#').trim();
    if title.is_empty() {
        None
    } else {
        Some((hashes as u8, title))
    }
}

struct CandidateSentence {
    clean_text: String,
    word_count: usize,
    content_words: Vec<String>,
    content_set: BTreeSet<String>,
    is_lead: bool,
}

fn extract_candidate_sentences(doc: &str) -> Vec<CandidateSentence> {
    let mut candidates = Vec::new();
    let mut para_buf = String::new();
    let mut next_is_lead = true;

    let flush_para = |buf: &mut String, is_lead_flag: &mut bool, out: &mut Vec<CandidateSentence>| {
        let trimmed = buf.trim();
        if trimmed.is_empty() {
            buf.clear();
            return;
        }
        let sentences = split_sentences(trimmed);
        let chars: Vec<(usize, char)> = trimmed.char_indices().collect();
        for (idx, sent) in sentences.iter().enumerate() {
            let raw = slice_chars(trimmed, &chars, sent.range.start, sent.range.end);
            let clean = clean_markdown_inline(raw);
            let plain_words = tokenize_plain_words(&clean);
            let content_words: Vec<String> = plain_words
                .iter()
                .filter(|w| w.len() >= 3 && !is_stop_word(w))
                .cloned()
                .collect();
            let content_set: BTreeSet<String> = content_words.iter().cloned().collect();
            if !clean.is_empty() && !plain_words.is_empty() {
                out.push(CandidateSentence {
                    clean_text: clean,
                    word_count: plain_words.len(),
                    content_words,
                    content_set,
                    is_lead: *is_lead_flag && idx == 0,
                });
            }
        }
        *is_lead_flag = false;
        buf.clear();
    };

    for raw_line in doc.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            flush_para(&mut para_buf, &mut next_is_lead, &mut candidates);
            continue;
        }
        if parse_markdown_heading(trimmed).is_some() {
            flush_para(&mut para_buf, &mut next_is_lead, &mut candidates);
            next_is_lead = true;
            continue;
        }
        // Strip leading markdown bullet / numbered list markers.
        let stripped = strip_list_prefix(trimmed);
        if !para_buf.is_empty() {
            para_buf.push(' ');
        }
        para_buf.push_str(stripped);
        // Treat explicit bullet items as independent sentence candidates.
        if stripped.len() != trimmed.len() {
            flush_para(&mut para_buf, &mut next_is_lead, &mut candidates);
        }
    }
    flush_para(&mut para_buf, &mut next_is_lead, &mut candidates);

    candidates
}

fn strip_list_prefix(trimmed: &str) -> &str {
    for prefix in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return rest.trim_start();
        }
    }
    // Numbered list item like "1. Item" or "12) Item".
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 {
        let rest = &trimmed[digits..];
        if let Some(after) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return after.trim_start();
        }
    }
    trimmed
}

fn clean_markdown_inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if !matches!(ch, '*' | '_' | '`') {
            out.push(ch);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn tokenize_plain_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch.is_alphabetic() {
            for lc in ch.to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

fn jaccard_similarity(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let inter = a.intersection(b).count() as f64;
    let union = a.union(b).count() as f64;
    if union == 0.0 { 0.0 } else { inter / union }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comments_track::{RevisionKind, RevisionStatus};

    #[test]
    fn flesch_kincaid_and_syllable_scoring() {
        // Verify syllable heuristic on representative words.
        assert_eq!(count_syllables("cat"), 1);
        assert_eq!(count_syllables("walked"), 1);
        assert_eq!(count_syllables("table"), 2);
        assert_eq!(count_syllables("wanted"), 2);
        assert_eq!(count_syllables("beautiful"), 3);
        assert_eq!(count_syllables("university"), 5);

        let analyzer = WritingAnalyzer::new();

        // Simple prose: short sentences, 1-syllable words -> high Reading Ease, low Grade Level.
        let simple = "The cat sat on the mat. The dog ran in the sun.";
        let simple_report = analyzer.analyze(simple);
        assert_eq!(simple_report.word_count, 12);
        assert_eq!(simple_report.sentence_count, 2);
        assert_eq!(simple_report.syllable_count, 12);
        assert!((simple_report.avg_sentence_length - 6.0).abs() < 1e-6);
        assert!((simple_report.avg_syllables_per_word - 1.0).abs() < 1e-6);
        // 206.835 - 1.015*6 - 84.6*1 = 116.145
        assert!((simple_report.flesch_reading_ease - 116.145).abs() < 1e-3);
        // 0.39*6 + 11.8*1 - 15.59 = -1.45
        assert!((simple_report.flesch_kincaid_grade - (-1.45)).abs() < 1e-3);

        // Complex academic prose -> much lower Reading Ease and higher Grade Level.
        let complex = "Deterministic cryptographic verification of asynchronous distributed \
                       infrastructure significantly strengthens institutional accountability \
                       across heterogeneous computational environments.";
        let complex_report = analyzer.analyze(complex);
        assert_eq!(complex_report.sentence_count, 1);
        assert!(complex_report.avg_syllables_per_word > 3.0);
        assert!(complex_report.flesch_reading_ease < simple_report.flesch_reading_ease);
        assert!(complex_report.flesch_kincaid_grade > 14.0);

        // Empty input produces zeroed report without NaN.
        let empty_report = analyzer.analyze("   \n\t ");
        assert_eq!(empty_report.word_count, 0);
        assert_eq!(empty_report.sentence_count, 0);
        assert_eq!(empty_report.flesch_reading_ease, 0.0);
        assert_eq!(empty_report.flesch_kincaid_grade, 0.0);
        assert!(empty_report.issues.is_empty());
    }

    #[test]
    fn passive_voice_repetition_long_sentence_and_weak_qualifier_detection() {
        let analyzer = WritingAnalyzer::with_thresholds(12, 5);
        let text = "The report was written by the the team. \
                    The engine really processes engine metrics quickly. \
                    This deliberately extended sentence contains far too many unnecessary words \
                    so that the analyzer flags it as a long sentence immediately.";

        let report = analyzer.analyze(text);

        // 1. Passive voice: "was written"
        let passives: Vec<_> = report
            .issues
            .iter()
            .filter_map(|i| match i {
                StyleIssue::PassiveVoice { range, phrase, .. } => Some((*range, phrase.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(passives.len(), 1);
        assert_eq!(passives[0].1, "was written");
        assert_eq!(&text[passives[0].0.start..passives[0].0.end], "was written");

        // 2. Word repetitions: adjacent "the" (distance 1) and nearby "engine" (distance 3)
        let reps: Vec<_> = report
            .issues
            .iter()
            .filter_map(|i| match i {
                StyleIssue::WordRepetition {
                    range,
                    word,
                    distance_words,
                } => Some((*range, word.as_str(), *distance_words)),
                _ => None,
            })
            .collect();
        assert_eq!(reps.len(), 2);
        assert_eq!(reps[0].1, "the");
        assert_eq!(reps[0].2, 1);
        assert_eq!(&text[reps[0].0.start..reps[0].0.end], "the");
        assert_eq!(reps[1].1, "engine");
        assert_eq!(reps[1].2, 3);
        assert_eq!(&text[reps[1].0.start..reps[1].0.end], "engine");

        // 3. Weak qualifier: "really"
        let qualifiers: Vec<_> = report
            .issues
            .iter()
            .filter_map(|i| match i {
                StyleIssue::WeakQualifier { range, word, .. } => Some((*range, word.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(qualifiers.len(), 1);
        assert_eq!(qualifiers[0].1, "really");
        assert_eq!(&text[qualifiers[0].0.start..qualifiers[0].0.end], "really");

        // 4. Long sentence (> 12 words)
        let long_sentences: Vec<_> = report
            .issues
            .iter()
            .filter(|i| matches!(i, StyleIssue::LongSentence { .. }))
            .collect();
        assert_eq!(long_sentences.len(), 1);
        if let StyleIssue::LongSentence {
            word_count,
            threshold,
            ..
        } = long_sentences[0]
        {
            assert!(*word_count > 12);
            assert_eq!(*threshold, 12);
        }
    }

    #[test]
    fn tracked_change_rewrite_accept_and_reject_with_revision_log() {
        let original_doc = "The patch was written by Alice and is very good.";
        let mut doc_accept = original_doc.to_string();
        let mut log_accept = RevisionLog::new();

        // Suggest replacing "very good" with "reliable".
        let start = doc_accept.find("very good").unwrap();
        let end = start + "very good".len();
        let rw = suggest_rewrite_as_revision(
            &mut doc_accept,
            &mut log_accept,
            TextRange::new(start, end),
            "reliable",
            "Replace weak qualifier with precise adjective",
            1000,
        );

        assert!(rw.delete_id.is_some());
        assert!(rw.insert_id.is_some());
        assert_eq!(rw.original_text, "very good");
        assert_eq!(rw.replacement_text, "reliable");
        assert_eq!(
            doc_accept,
            "The patch was written by Alice and is very goodreliable."
        );

        // Both revisions must be authored by "local-ai" and currently Pending.
        let ai_revs = log_accept.by_author(LOCAL_AI_AUTHOR);
        assert_eq!(ai_revs.len(), 2);
        assert!(ai_revs.iter().all(|r| r.status == RevisionStatus::Pending));
        assert!(matches!(ai_revs[0].kind, RevisionKind::Delete { .. }));
        assert!(matches!(ai_revs[1].kind, RevisionKind::Insert { .. }));

        // Clone state to test Reject path independently from Accept path.
        let mut doc_reject = doc_accept.clone();
        let mut log_reject = log_accept.clone();

        // Accept path -> produces rewritten prose.
        let accepted = rw.accept(&mut doc_accept, &mut log_accept);
        assert_eq!(accepted.len(), 2);
        assert_eq!(
            doc_accept,
            "The patch was written by Alice and is reliable."
        );
        assert!(log_accept.pending().is_empty());

        // Reject path -> restores exact original prose.
        let rejected = rw.reject(&mut doc_reject, &mut log_reject);
        assert_eq!(rejected.len(), 2);
        assert_eq!(doc_reject, original_doc);
        assert!(log_reject.pending().is_empty());

        // No-op rewrite creates zero revisions.
        let noop = suggest_rewrite_as_revision(
            &mut doc_reject,
            &mut log_reject,
            TextRange::new(0, 3),
            "The",
            "Identical text",
            1001,
        );
        assert!(noop.revision_ids().is_empty());
        assert_eq!(log_reject.revisions().len(), 2);
    }

    #[test]
    fn multiple_independent_local_ai_rewrites_selective_accept_reject() {
        let mut doc = String::from("The the system was built quickly.");
        let mut log = RevisionLog::new();

        // Auto-suggest fix for adjacent repetition ("the the").
        let analyzer = WritingAnalyzer::new();
        let report = analyzer.analyze(&doc);
        let auto_rewrites = suggest_style_fixes_as_revisions(&mut doc, &mut log, &report.issues, 10);
        assert_eq!(auto_rewrites.len(), 1);

        // Also suggest replacing "quickly" -> "efficiently".
        let q_start = doc.find("quickly").unwrap();
        let q_end = q_start + "quickly".len();
        let rw_adv = suggest_rewrite_as_revision(
            &mut doc,
            &mut log,
            TextRange::new(q_start, q_end),
            "efficiently",
            "More precise adverb",
            11,
        );

        // Accept the duplicate-word fix, reject the adverb rewrite!
        auto_rewrites[0].accept(&mut doc, &mut log);
        rw_adv.reject(&mut doc, &mut log);

        assert_eq!(doc, "The system was built quickly.");
        assert!(log.pending().is_empty());
        assert_eq!(log.by_author(LOCAL_AI_AUTHOR).len(), 3);
    }

    #[test]
    fn outline_and_extractive_summary_bullets() {
        let markdown = "\
# Assuit Local Architecture

Assuit renders Word-compatible documents entirely offline with zero cloud telemetry.
Minor spacing adjustments happen during layout reflow.

## Tracked Changes & Collaboration

Every local AI rewrite is recorded as an auditable tracked change so authors retain full control.
The CRDT engine guarantees strong eventual consistency across concurrent replicas.
Colors in the margin help visually separate reviewers.

## Key Results

Therefore, Assuit achieves deterministic offline editing and reduces latency to sub-millisecond frames.
";

        let outline = extract_outline(markdown);
        assert_eq!(outline.len(), 3);
        assert_eq!(outline[0].level, 1);
        assert_eq!(outline[0].title, "Assuit Local Architecture");
        assert_eq!(outline[1].level, 2);
        assert_eq!(outline[1].title, "Tracked Changes & Collaboration");
        assert_eq!(outline[2].level, 2);
        assert_eq!(outline[2].title, "Key Results");

        let bullets = extract_summary_bullets(markdown, 3);
        assert_eq!(bullets.len(), 3);
        // Bullets should capture the high-signal lead/takeaway sentences in document order.
        assert!(bullets[0].contains("zero cloud telemetry"));
        assert!(bullets[1].contains("auditable tracked change"));
        assert!(bullets[2].contains("deterministic offline editing"));

        // Requesting 0 bullets returns empty.
        assert!(extract_summary_bullets(markdown, 0).is_empty());

        // Heading-only document falls back gracefully to headings.
        let headings_only = "# Overview\n## Next Steps\n";
        assert_eq!(
            extract_summary_bullets(headings_only, 2),
            vec!["Overview".to_string(), "Next Steps".to_string()]
        );
    }

    #[test]
    fn unicode_offsets_adverbial_passive_and_two_word_qualifiers() {
        let analyzer = WritingAnalyzer::new();
        let text = "Café notes: the draft was quickly written and is sort of vague.";
        let report = analyzer.analyze(text);

        let passives: Vec<_> = report
            .issues
            .iter()
            .filter_map(|i| match i {
                StyleIssue::PassiveVoice { range, phrase, .. } => Some((*range, phrase.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(passives.len(), 1);
        assert_eq!(passives[0].1, "was quickly written");
        // Verify char-offset range slices accurately despite multi-byte 'é'.
        let chars: Vec<char> = text.chars().collect();
        let sliced: String = chars[passives[0].0.start..passives[0].0.end]
            .iter()
            .collect();
        assert_eq!(sliced, "was quickly written");

        let qualifiers: Vec<_> = report
            .issues
            .iter()
            .filter_map(|i| match i {
                StyleIssue::WeakQualifier { range, word, .. } => Some((*range, word.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(qualifiers.len(), 1);
        assert_eq!(qualifiers[0].1, "sort of");

        // Replace "sort of " (char range) via tracked rewrite on UTF-8 document.
        let mut doc = text.to_string();
        let mut log = RevisionLog::new();
        let del_range = TextRange::new(qualifiers[0].0.start, qualifiers[0].0.end + 1);
        let rw = suggest_rewrite_as_revision(
            &mut doc,
            &mut log,
            del_range,
            "",
            "Drop weak hedge",
            200,
        );
        assert!(rw.delete_id.is_some());
        assert!(rw.insert_id.is_none());
        rw.accept(&mut doc, &mut log);
        assert_eq!(
            doc,
            "Café notes: the draft was quickly written and is vague."
        );
    }
}
