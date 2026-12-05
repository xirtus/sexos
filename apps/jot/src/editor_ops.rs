// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` editor operations for Jot (`apps/jot`).
//!
//! Provides:
//! - Case-sensitive and case-insensitive [`find_all`] and [`replace_all`]
//!   returning exact UTF-8 byte [`MatchSpan`]s and replacement counts.
//! - Live [`DocStats`] (`lines`, `words`, `chars`, `bytes`, `reading_time_min`).
//! - [`UndoRedoLog`] with coalesced typing/backspace edits and bounded history.
//! - Atomic crash-recovery draft framing ([`encode_recovery_draft`] and
//!   [`decode_recovery_draft`]) protected by an FNV-1a 64-bit checksum.

#![allow(dead_code)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// Byte range `[start, end)` of a match inside the searched text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchSpan {
    pub start: usize,
    pub end: usize,
}

/// Output of [`replace_all`]: transformed text, original match spans, and count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplaceResult {
    pub text: String,
    pub spans: Vec<MatchSpan>,
    pub replacements: usize,
}

/// Live document metrics for status bar & telemetry display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocStats {
    pub lines: usize,
    pub words: usize,
    pub chars: usize,
    pub bytes: usize,
    /// Estimated reading time in minutes at 200 WPM (0 for empty/whitespace-only).
    pub reading_time_min: usize,
}

impl DocStats {
    /// Compute live statistics from a UTF-8 string slice.
    pub fn compute(text: &str) -> Self {
        let bytes = text.len();
        let lines = text.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1;
        let words = text.split_whitespace().count();
        let chars = text.chars().count();
        let reading_time_min = if words == 0 { 0 } else { (words + 199) / 200 };
        Self {
            lines,
            words,
            chars,
            bytes,
            reading_time_min,
        }
    }

    /// Compute live statistics from raw document bytes (lossy UTF-8 fallback).
    pub fn from_bytes(raw: &[u8]) -> Self {
        match core::str::from_utf8(raw) {
            Ok(s) => Self::compute(s),
            Err(_) => {
                let s = String::from_utf8_lossy(raw);
                let mut st = Self::compute(&s);
                st.bytes = raw.len();
                st
            }
        }
    }
}

/// Convenience wrapper for [`DocStats::compute`].
pub fn doc_stats(text: &str) -> DocStats {
    DocStats::compute(text)
}

/// Match `needle` at the start of `slice` case-insensitively, returning the
/// matched byte length in `slice` on success.
fn match_prefix_ci(slice: &str, needle: &str) -> Option<usize> {
    let mut s_chars = slice.char_indices();
    let mut n_chars = needle.chars();
    let mut matched_end = 0usize;

    while let Some(nc) = n_chars.next() {
        let (idx, sc) = s_chars.next()?;
        if sc.is_ascii() && nc.is_ascii() {
            if !sc.eq_ignore_ascii_case(&nc) {
                return None;
            }
        } else if !sc.to_lowercase().eq(nc.to_lowercase()) {
            return None;
        }
        matched_end = idx + sc.len_utf8();
    }
    Some(matched_end)
}

/// Find all non-overlapping occurrences of `needle` in `haystack`.
///
/// Returns an empty vector if `needle` is empty.
pub fn find_all(haystack: &str, needle: &str, case_sensitive: bool) -> Vec<MatchSpan> {
    let mut out = Vec::new();
    if needle.is_empty() || haystack.is_empty() {
        return out;
    }

    if case_sensitive {
        for (start, m) in haystack.match_indices(needle) {
            out.push(MatchSpan {
                start,
                end: start + m.len(),
            });
        }
        return out;
    }

    let mut pos = 0usize;
    while pos < haystack.len() {
        if let Some(len) = match_prefix_ci(&haystack[pos..], needle) {
            out.push(MatchSpan {
                start: pos,
                end: pos + len,
            });
            pos += len.max(1);
        } else {
            let ch = haystack[pos..].chars().next().unwrap();
            pos += ch.len_utf8();
        }
    }
    out
}

/// Replace all non-overlapping occurrences of `needle` in `haystack` with
/// `replacement`, returning the new string, original match spans, and count.
pub fn replace_all(
    haystack: &str,
    needle: &str,
    replacement: &str,
    case_sensitive: bool,
) -> ReplaceResult {
    let spans = find_all(haystack, needle, case_sensitive);
    if spans.is_empty() {
        return ReplaceResult {
            text: String::from(haystack),
            spans,
            replacements: 0,
        };
    }

    let mut text = String::with_capacity(haystack.len());
    let mut cursor = 0usize;
    for sp in &spans {
        text.push_str(&haystack[cursor..sp.start]);
        text.push_str(replacement);
        cursor = sp.end;
    }
    text.push_str(&haystack[cursor..]);
    let replacements = spans.len();
    ReplaceResult {
        text,
        spans,
        replacements,
    }
}

/// A single (possibly coalesced) edit recorded in [`UndoRedoLog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditOp {
    pub offset: usize,
    pub removed: String,
    pub inserted: String,
    pub tick_ms: u64,
    pub sealed: bool,
}

/// Bounded undo/redo log with automatic coalescing of contiguous typing and
/// backspace edits within a configurable time window.
#[derive(Clone, Debug)]
pub struct UndoRedoLog {
    undo: Vec<EditOp>,
    redo: Vec<EditOp>,
    max_entries: usize,
    coalesce_window_ms: u64,
}

impl Default for UndoRedoLog {
    fn default() -> Self {
        Self::new(256, 1000)
    }
}

impl UndoRedoLog {
    /// Create a new log with maximum undo depth and typing-coalesce window (ms).
    pub fn new(max_entries: usize, coalesce_window_ms: u64) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            max_entries: max_entries.max(1),
            coalesce_window_ms,
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// Prevent the next edit from coalescing with the current top undo entry.
    pub fn seal(&mut self) {
        if let Some(last) = self.undo.last_mut() {
            last.sealed = true;
        }
    }

    fn push_undo(&mut self, op: EditOp) {
        self.redo.clear();
        if self.undo.len() >= self.max_entries {
            self.undo.remove(0);
        }
        self.undo.push(op);
    }

    /// Record an insertion at `offset`. Adjacent non-newline typing within
    /// `coalesce_window_ms` merges into the top undo entry.
    pub fn record_insert(&mut self, offset: usize, text: &str, tick_ms: u64) {
        if text.is_empty() {
            return;
        }
        let has_newline = text.contains('\n');
        if !has_newline {
            if let Some(last) = self.undo.last_mut() {
                let within_window =
                    tick_ms.saturating_sub(last.tick_ms) <= self.coalesce_window_ms;
                let adjacent = offset == last.offset + last.inserted.len();
                if !last.sealed && last.removed.is_empty() && adjacent && within_window {
                    last.inserted.push_str(text);
                    last.tick_ms = tick_ms;
                    self.redo.clear();
                    return;
                }
            }
        }
        self.push_undo(EditOp {
            offset,
            removed: String::new(),
            inserted: String::from(text),
            tick_ms,
            sealed: has_newline,
        });
    }

    /// Record a deletion of `removed` starting at `offset`. Adjacent backward
    /// (backspace) deletes within `coalesce_window_ms` merge into the top entry.
    pub fn record_delete(&mut self, offset: usize, removed: &str, tick_ms: u64) {
        if removed.is_empty() {
            return;
        }
        let has_newline = removed.contains('\n');
        if !has_newline {
            if let Some(last) = self.undo.last_mut() {
                let within_window =
                    tick_ms.saturating_sub(last.tick_ms) <= self.coalesce_window_ms;
                let contiguous_backspace = offset + removed.len() == last.offset;
                if !last.sealed
                    && last.inserted.is_empty()
                    && contiguous_backspace
                    && within_window
                {
                    let mut combined = String::with_capacity(removed.len() + last.removed.len());
                    combined.push_str(removed);
                    combined.push_str(&last.removed);
                    last.offset = offset;
                    last.removed = combined;
                    last.tick_ms = tick_ms;
                    self.redo.clear();
                    return;
                }
            }
        }
        self.push_undo(EditOp {
            offset,
            removed: String::from(removed),
            inserted: String::new(),
            tick_ms,
            sealed: has_newline,
        });
    }

    /// Record an atomic, non-coalesced replacement (e.g. paste or replace-all).
    pub fn record_replace(&mut self, offset: usize, removed: &str, inserted: &str, tick_ms: u64) {
        if removed.is_empty() && inserted.is_empty() {
            return;
        }
        self.push_undo(EditOp {
            offset,
            removed: String::from(removed),
            inserted: String::from(inserted),
            tick_ms,
            sealed: true,
        });
    }

    /// Apply the most recent undo operation to `buf`. Returns `true` if undone.
    pub fn undo(&mut self, buf: &mut String) -> bool {
        let Some(op) = self.undo.pop() else {
            return false;
        };
        let end = op.offset.saturating_add(op.inserted.len());
        if op.offset > buf.len() || end > buf.len() || !buf.is_char_boundary(op.offset) || !buf.is_char_boundary(end) {
            self.undo.push(op);
            return false;
        }
        buf.replace_range(op.offset..end, &op.removed);
        self.redo.push(op);
        true
    }

    /// Re-apply the most recently undone operation to `buf`. Returns `true` if redone.
    pub fn redo(&mut self, buf: &mut String) -> bool {
        let Some(op) = self.redo.pop() else {
            return false;
        };
        let end = op.offset.saturating_add(op.removed.len());
        if op.offset > buf.len() || end > buf.len() || !buf.is_char_boundary(op.offset) || !buf.is_char_boundary(end) {
            self.redo.push(op);
            return false;
        }
        buf.replace_range(op.offset..end, &op.inserted);
        self.undo.push(op);
        true
    }
}

/// Magic header for atomic Jot crash-recovery drafts.
pub const RECOVERY_MAGIC: [u8; 4] = *b"JOTR";
/// Wire format version for crash-recovery drafts.
pub const RECOVERY_VERSION: u16 = 1;
/// Draft flag indicating unsaved modifications.
pub const FLAG_DIRTY: u16 = 1 << 0;

/// Fixed header size: magic(4) + ver(2) + flags(2) + tick(8) + cursor(8) + path_len(4) + content_len(4) = 32 bytes.
const RECOVERY_HEADER_LEN: usize = 32;
/// Trailing FNV-1a 64-bit checksum size.
const RECOVERY_CHECKSUM_LEN: usize = 8;

/// Unsaved draft payload framed for atomic crash recovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryDraft {
    pub path: Vec<u8>,
    pub content: Vec<u8>,
    pub cursor: usize,
    pub saved_tick_ms: u64,
    pub flags: u16,
}

/// Decoding errors for crash-recovery draft frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryError {
    TooShort,
    BadMagic,
    UnsupportedVersion(u16),
    Truncated,
    ChecksumMismatch { expected: u64, actual: u64 },
}

/// Standard 64-bit FNV-1a hash.
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Encode a [`RecoveryDraft`] into a self-describing, checksummed binary frame.
pub fn encode_recovery_draft(draft: &RecoveryDraft) -> Vec<u8> {
    let total = RECOVERY_HEADER_LEN + draft.path.len() + draft.content.len() + RECOVERY_CHECKSUM_LEN;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&RECOVERY_MAGIC);
    out.extend_from_slice(&RECOVERY_VERSION.to_le_bytes());
    out.extend_from_slice(&draft.flags.to_le_bytes());
    out.extend_from_slice(&draft.saved_tick_ms.to_le_bytes());
    out.extend_from_slice(&(draft.cursor as u64).to_le_bytes());
    out.extend_from_slice(&(draft.path.len() as u32).to_le_bytes());
    out.extend_from_slice(&(draft.content.len() as u32).to_le_bytes());
    out.extend_from_slice(&draft.path);
    out.extend_from_slice(&draft.content);
    let checksum = fnv1a_64(&out);
    out.extend_from_slice(&checksum.to_le_bytes());
    out
}

/// Decode and verify a binary crash-recovery draft frame.
pub fn decode_recovery_draft(bytes: &[u8]) -> Result<RecoveryDraft, RecoveryError> {
    if bytes.len() < RECOVERY_HEADER_LEN + RECOVERY_CHECKSUM_LEN {
        return Err(RecoveryError::TooShort);
    }
    if bytes[0..4] != RECOVERY_MAGIC {
        return Err(RecoveryError::BadMagic);
    }
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if version != RECOVERY_VERSION {
        return Err(RecoveryError::UnsupportedVersion(version));
    }
    let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
    let saved_tick_ms = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    let cursor = u64::from_le_bytes(bytes[16..24].try_into().unwrap()) as usize;
    let path_len = u32::from_le_bytes(bytes[24..28].try_into().unwrap()) as usize;
    let content_len = u32::from_le_bytes(bytes[28..32].try_into().unwrap()) as usize;

    let payload_end = RECOVERY_HEADER_LEN
        .checked_add(path_len)
        .and_then(|n| n.checked_add(content_len))
        .ok_or(RecoveryError::Truncated)?;
    let total_len = payload_end
        .checked_add(RECOVERY_CHECKSUM_LEN)
        .ok_or(RecoveryError::Truncated)?;
    if bytes.len() != total_len {
        return Err(RecoveryError::Truncated);
    }

    let expected = u64::from_le_bytes(bytes[payload_end..total_len].try_into().unwrap());
    let actual = fnv1a_64(&bytes[..payload_end]);
    if expected != actual {
        return Err(RecoveryError::ChecksumMismatch { expected, actual });
    }

    let path_start = RECOVERY_HEADER_LEN;
    let path_end = path_start + path_len;
    let path = bytes[path_start..path_end].to_vec();
    let content = bytes[path_end..payload_end].to_vec();

    Ok(RecoveryDraft {
        path,
        content,
        cursor: cursor.min(content_len),
        saved_tick_ms,
        flags,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_all_case_sensitive_and_insensitive() {
        let text = "Silk silk SILK and sIlK";
        let cs = find_all(text, "silk", true);
        assert_eq!(cs, alloc::vec![MatchSpan { start: 5, end: 9 }]);

        let ci = find_all(text, "silk", false);
        assert_eq!(
            ci,
            alloc::vec![
                MatchSpan { start: 0, end: 4 },
                MatchSpan { start: 5, end: 9 },
                MatchSpan { start: 10, end: 14 },
                MatchSpan { start: 19, end: 23 },
            ]
        );

        assert!(find_all(text, "", false).is_empty());
        assert!(find_all("", "silk", true).is_empty());
    }

    #[test]
    fn replace_all_returns_spans_and_count() {
        let src = "Jot edits notes. JOT saves Notes.";
        let res = replace_all(src, "jot", "Quil", false);
        assert_eq!(res.replacements, 2);
        assert_eq!(
            res.spans,
            alloc::vec![
                MatchSpan { start: 0, end: 3 },
                MatchSpan { start: 17, end: 20 },
            ]
        );
        assert_eq!(res.text, "Quil edits notes. Quil saves Notes.");

        let cs = replace_all(src, "JOT", "Quil", true);
        assert_eq!(cs.replacements, 1);
        assert_eq!(cs.text, "Jot edits notes. Quil saves Notes.");
    }

    #[test]
    fn doc_stats_lines_words_chars_bytes_and_reading_time() {
        let empty = doc_stats("");
        assert_eq!(
            empty,
            DocStats {
                lines: 1,
                words: 0,
                chars: 0,
                bytes: 0,
                reading_time_min: 0,
            }
        );

        let sample = "Hello café\nsecond line";
        let st = doc_stats(sample);
        assert_eq!(st.lines, 2);
        assert_eq!(st.words, 4);
        assert_eq!(st.chars, 22);
        assert_eq!(st.bytes, 23); // 'é' is 2 bytes
        assert_eq!(st.reading_time_min, 1);

        // 201 words -> 2 minutes reading time.
        let mut long = String::new();
        for _ in 0..201 {
            long.push_str("word ");
        }
        assert_eq!(doc_stats(&long).reading_time_min, 2);
    }

    #[test]
    fn undo_redo_coalesces_typing_and_respects_seal_and_window() {
        let mut buf = String::new();
        let mut log = UndoRedoLog::new(32, 500);

        // Rapid contiguous typing coalesces into 1 undo entry.
        for (i, ch) in ["h", "i", "!"].iter().enumerate() {
            let off = buf.len();
            buf.push_str(ch);
            log.record_insert(off, ch, 100 + (i as u64) * 50);
        }
        assert_eq!(buf, "hi!");
        assert_eq!(log.undo_len(), 1);

        // Pause beyond coalesce window starts a new entry.
        let off = buf.len();
        buf.push_str(" there");
        log.record_insert(off, " there", 2000);
        assert_eq!(log.undo_len(), 2);

        // Undo second entry, then first entry.
        assert!(log.undo(&mut buf));
        assert_eq!(buf, "hi!");
        assert!(log.undo(&mut buf));
        assert_eq!(buf, "");
        assert!(!log.undo(&mut buf));

        // Redo restores both steps in order.
        assert!(log.redo(&mut buf));
        assert_eq!(buf, "hi!");
        assert!(log.redo(&mut buf));
        assert_eq!(buf, "hi! there");
        assert!(!log.redo(&mut buf));

        // Contiguous backspaces coalesce into a single delete entry.
        let removed1 = buf.pop().unwrap().to_string();
        log.record_delete(buf.len(), &removed1, 3000);
        let removed2 = buf.pop().unwrap().to_string();
        log.record_delete(buf.len(), &removed2, 3100);
        assert_eq!(buf, "hi! the");
        assert_eq!(log.undo_len(), 3);
        assert!(log.undo(&mut buf));
        assert_eq!(buf, "hi! there");
    }

    #[test]
    fn recovery_draft_roundtrip_and_corruption_detection() {
        let draft = RecoveryDraft {
            path: b"@notes.txt".to_vec(),
            content: b"Draft body with UTF-8 \xE2\x9C\x93".to_vec(),
            cursor: 12,
            saved_tick_ms: 42_000,
            flags: FLAG_DIRTY,
        };
        let encoded = encode_recovery_draft(&draft);
        let decoded = decode_recovery_draft(&encoded).expect("valid frame");
        assert_eq!(decoded, draft);

        // Single-bit flip in payload is caught by FNV-1a checksum.
        let mut tampered = encoded.clone();
        let mid = tampered.len() / 2;
        tampered[mid] ^= 0x01;
        assert!(matches!(
            decode_recovery_draft(&tampered),
            Err(RecoveryError::ChecksumMismatch { .. })
        ));

        // Bad magic is rejected.
        let mut bad_magic = encoded.clone();
        bad_magic[0] = b'X';
        assert_eq!(decode_recovery_draft(&bad_magic), Err(RecoveryError::BadMagic));

        // Truncated frame is rejected.
        assert_eq!(
            decode_recovery_draft(&encoded[..encoded.len() - 3]),
            Err(RecoveryError::Truncated)
        );
        assert_eq!(decode_recovery_draft(&[0u8; 8]), Err(RecoveryError::TooShort));
    }
}
