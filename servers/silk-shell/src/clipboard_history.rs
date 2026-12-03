// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Clipboard History Manager for Silk Shell.
//!
//! Features:
//! - Bounded history (default capacity 64 entries)
//! - Deduplication: re-copying an existing item moves it to the top (index 0)
//! - Pinning (`toggle_pin`): pinned items survive capacity eviction and `clear()`
//! - Sensitive / password auto-expiry (`sensitive: bool`, expires after `30_000 ms`,
//!   with volatile zeroization of sensitive payloads on expiry, removal, or drop)
//! - Fuzzy search (`filter(query)`): case-insensitive subsequence scoring with
//!   prefix, word-boundary, consecutive-run, and recency preference
//!
//! Host-testable directly with:
//! `rustc --edition 2021 --test servers/silk-shell/src/clipboard_history.rs -o /tmp/clipboard_history_test && /tmp/clipboard_history_test`

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// Default maximum number of entries retained in clipboard history.
pub const DEFAULT_CAPACITY: usize = 64;

/// Auto-expiry duration for sensitive/password clipboard entries (30 seconds).
pub const SENSITIVE_TTL_MS: u64 = 30_000;

/// FNV-1a 64-bit hash for fast deduplication checks.
#[inline]
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Volatile-zeroize a byte slice so sensitive clipboard contents do not linger in heap memory.
#[inline]
fn zeroize_bytes(bytes: &mut [u8]) {
    for b in bytes {
        unsafe {
            core::ptr::write_volatile(b, 0);
        }
    }
}

/// Volatile-zeroize a `String`'s backing buffer before dropping.
#[inline]
fn zeroize_string(s: &mut String) {
    // SAFETY: writing all-zero bytes (ASCII NUL) preserves valid UTF-8.
    let buf = unsafe { s.as_bytes_mut() };
    zeroize_bytes(buf);
    s.clear();
}

/// A single entry in the clipboard history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardEntry {
    /// Monotonic unique identifier (never 0).
    pub id: u64,
    /// UTF-8 clipboard text payload.
    pub text: String,
    /// 64-bit content hash for fast deduplication.
    pub hash: u64,
    /// Optional source application or owner tag (e.g. `"Spindle"`, `"Quil"`, or PD tag).
    pub source_app: String,
    /// Pinned entries survive capacity eviction and `clear()`.
    pub pinned: bool,
    /// Sensitive/password entries auto-expire after `SENSITIVE_TTL_MS` and are zeroized.
    pub sensitive: bool,
    /// Monotonic timestamp (ms) when this entry was copied or promoted.
    pub copied_at_ms: u64,
    /// Optional expiry deadline (ms) for sensitive entries.
    pub expires_at_ms: Option<u64>,
}

impl ClipboardEntry {
    /// Returns `true` if this entry has expired at `now_ms`.
    #[inline]
    pub fn is_expired(&self, now_ms: u64) -> bool {
        self.expires_at_ms.is_some_and(|exp| now_ms >= exp)
    }

    /// Remaining milliseconds before expiry, or `None` if non-expiring.
    #[inline]
    pub fn remaining_ms(&self, now_ms: u64) -> Option<u64> {
        self.expires_at_ms.map(|exp| exp.saturating_sub(now_ms))
    }
}

impl Drop for ClipboardEntry {
    fn drop(&mut self) {
        if self.sensitive {
            zeroize_string(&mut self.text);
        }
    }
}

/// Pure `#![no_std]` + `alloc` clipboard history manager.
///
/// Entries are ordered newest-first (`entries[0]` is the most recently copied item).
pub struct ClipboardHistory {
    entries: Vec<ClipboardEntry>,
    capacity: usize,
    next_id: u64,
}

impl ClipboardHistory {
    /// Create a new `ClipboardHistory` with the default capacity (64 entries).
    /// `const fn` so it can live directly in Silk Shell's static `Broker`.
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            capacity: DEFAULT_CAPACITY,
            next_id: 1,
        }
    }

    /// Create a new `ClipboardHistory` with a custom capacity (clamped to >= 1).
    pub const fn with_capacity(capacity: usize) -> Self {
        let cap = if capacity == 0 { 1 } else { capacity };
        Self {
            entries: Vec::new(),
            capacity: cap,
            next_id: 1,
        }
    }

    /// Configured maximum number of entries.
    #[inline]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Current number of stored entries.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if there are no stored entries.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Slice of all entries, newest first.
    #[inline]
    pub fn entries(&self) -> &[ClipboardEntry] {
        &self.entries
    }

    /// Look up an entry by its unique `id`.
    pub fn get(&self, id: u64) -> Option<&ClipboardEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Count of currently pinned entries.
    pub fn pinned_count(&self) -> usize {
        self.entries.iter().filter(|e| e.pinned).count()
    }

    /// Earliest upcoming expiry timestamp among sensitive entries, if any.
    pub fn next_expiry_ms(&self) -> Option<u64> {
        self.entries.iter().filter_map(|e| e.expires_at_ms).min()
    }

    /// Expire and zeroize all sensitive entries whose deadline has elapsed at `now_ms`.
    /// Returns the number of expired entries removed.
    pub fn expire(&mut self, now_ms: u64) -> usize {
        let mut removed = 0usize;
        let mut i = 0usize;
        while i < self.entries.len() {
            if self.entries[i].is_expired(now_ms) {
                let mut entry = self.entries.remove(i);
                zeroize_string(&mut entry.text);
                removed += 1;
            } else {
                i += 1;
            }
        }
        removed
    }

    /// Push a UTF-8 text item into clipboard history.
    ///
    /// - First expires any overdue sensitive items at `now_ms`.
    /// - Ignores empty strings (returns `None`).
    /// - Deduplicates: if identical text already exists, promotes it to index 0,
    ///   preserving its `pinned` flag and refreshing timestamp/sensitivity, returning its `id`.
    /// - Evicts the oldest *unpinned* entry when at capacity. If all slots are pinned,
    ///   preserves pinned items and returns `None`.
    pub fn push(
        &mut self,
        text: &str,
        source_app: &str,
        sensitive: bool,
        now_ms: u64,
    ) -> Option<u64> {
        self.expire(now_ms);
        if text.is_empty() {
            return None;
        }
        let h = fnv1a_64(text.as_bytes());

        // Deduplicate: move matching entry to top (index 0).
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.hash == h && e.text == text)
        {
            let mut existing = self.entries.remove(pos);
            existing.copied_at_ms = now_ms;
            if !source_app.is_empty() {
                existing.source_app.clear();
                existing.source_app.push_str(source_app);
            }
            if sensitive {
                existing.sensitive = true;
                existing.expires_at_ms = Some(now_ms.saturating_add(SENSITIVE_TTL_MS));
            }
            let id = existing.id;
            self.entries.insert(0, existing);
            return Some(id);
        }

        // Evict oldest unpinned entry if at capacity.
        while self.entries.len() >= self.capacity {
            match self.entries.iter().rposition(|e| !e.pinned) {
                Some(evict_idx) => {
                    let mut evicted = self.entries.remove(evict_idx);
                    if evicted.sensitive {
                        zeroize_string(&mut evicted.text);
                    }
                }
                None => {
                    // All entries are pinned; never evict pinned entries.
                    return None;
                }
            }
        }

        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let expires_at_ms = if sensitive {
            Some(now_ms.saturating_add(SENSITIVE_TTL_MS))
        } else {
            None
        };
        self.entries.insert(
            0,
            ClipboardEntry {
                id,
                text: String::from(text),
                hash: h,
                source_app: String::from(source_app),
                pinned: false,
                sensitive,
                copied_at_ms: now_ms,
                expires_at_ms,
            },
        );
        Some(id)
    }

    /// Push raw UTF-8 bytes (convenience for `clipboard.rs` broker).
    /// Non-UTF-8 payloads are ignored and return `None`.
    pub fn push_bytes(
        &mut self,
        bytes: &[u8],
        source_app: &str,
        sensitive: bool,
        now_ms: u64,
    ) -> Option<u64> {
        let s = core::str::from_utf8(bytes).ok()?;
        self.push(s, source_app, sensitive, now_ms)
    }

    /// Toggle the pinned state of entry `id`. Returns the new pinned state, or `None` if not found.
    pub fn toggle_pin(&mut self, id: u64) -> Option<bool> {
        let entry = self.entries.iter_mut().find(|e| e.id == id)?;
        entry.pinned = !entry.pinned;
        Some(entry.pinned)
    }

    /// Explicitly set the pinned state of entry `id`. Returns `true` if found.
    pub fn set_pin(&mut self, id: u64, pinned: bool) -> bool {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
            entry.pinned = pinned;
            true
        } else {
            false
        }
    }

    /// Remove a single entry by `id` (zeroizing if sensitive). Returns `true` if removed.
    pub fn remove(&mut self, id: u64) -> bool {
        if let Some(pos) = self.entries.iter().position(|e| e.id == id) {
            let mut entry = self.entries.remove(pos);
            if entry.sensitive {
                zeroize_string(&mut entry.text);
            }
            true
        } else {
            false
        }
    }

    /// Remove all entries originating from `source_app` (e.g. when a participant retires).
    /// Note: erases even pinned entries from a retired owner to preserve custody invariants.
    pub fn remove_by_source(&mut self, source_app: &str) -> usize {
        let mut removed = 0usize;
        let mut i = 0usize;
        while i < self.entries.len() {
            if self.entries[i].source_app == source_app {
                let mut entry = self.entries.remove(i);
                if entry.sensitive {
                    zeroize_string(&mut entry.text);
                }
                removed += 1;
            } else {
                i += 1;
            }
        }
        removed
    }

    /// Clear all *unpinned* entries; pinned entries survive.
    /// Returns the number of entries cleared.
    pub fn clear(&mut self) -> usize {
        let mut removed = 0usize;
        let mut i = 0usize;
        while i < self.entries.len() {
            if !self.entries[i].pinned {
                let mut entry = self.entries.remove(i);
                if entry.sensitive {
                    zeroize_string(&mut entry.text);
                }
                removed += 1;
            } else {
                i += 1;
            }
        }
        removed
    }

    /// Clear *every* entry, including pinned entries.
    pub fn clear_all(&mut self) {
        for entry in &mut self.entries {
            if entry.sensitive {
                zeroize_string(&mut entry.text);
            }
        }
        self.entries.clear();
    }

    /// Fuzzy-filter history entries by `query`.
    ///
    /// - An empty/whitespace-only query returns all entries in recency order (newest first).
    /// - A non-empty query matches case-insensitively as a subsequence against `entry.text`
    ///   (and `entry.source_app`), returning matches sorted by descending fuzzy score,
    ///   breaking ties by recency (original index).
    pub fn filter(&self, query: &str) -> Vec<&ClipboardEntry> {
        if query.bytes().all(|b| b.is_ascii_whitespace()) {
            return self.entries.iter().collect();
        }
        let mut scored: Vec<(u32, usize, &ClipboardEntry)> = Vec::new();
        for (idx, entry) in self.entries.iter().enumerate() {
            let text_score = fuzzy_score(query, &entry.text);
            let app_score = fuzzy_score(query, &entry.source_app).map(|s| s / 2);
            let best = match (text_score, app_score) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            if let Some(mut score) = best {
                if entry.pinned {
                    score = score.saturating_add(4);
                }
                scored.push((score, idx, entry));
            }
        }
        // Highest score first; ties broken by smaller idx (more recent).
        scored.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, e)| e).collect()
    }

    /// Expire overdue sensitive entries at `now_ms`, then run `filter(query)`.
    pub fn filter_at(&mut self, query: &str, now_ms: u64) -> Vec<&ClipboardEntry> {
        self.expire(now_ms);
        self.filter(query)
    }
}

impl Default for ClipboardHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ClipboardHistory {
    fn drop(&mut self) {
        self.clear_all();
    }
}

#[inline]
fn is_word_boundary(bytes: &[u8], i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let prev = bytes[i - 1];
    let curr = bytes[i];
    !prev.is_ascii_alphanumeric() || (prev.is_ascii_lowercase() && curr.is_ascii_uppercase())
}

fn rest_fits(rest: &[u8], text: &[u8], mut at: usize) -> bool {
    for &q in rest.iter().filter(|b| !b.is_ascii_whitespace()) {
        let ql = q.to_ascii_lowercase();
        match (at..text.len()).find(|&i| text[i].to_ascii_lowercase() == ql) {
            Some(i) => at = i + 1,
            None => return false,
        }
    }
    true
}

/// Case-insensitive subsequence fuzzy scorer.
/// Returns `None` if `query` is not a subsequence of `text`.
pub fn fuzzy_score(query: &str, text: &str) -> Option<u32> {
    let q_raw = query.as_bytes();
    let t = text.as_bytes();
    let non_space = q_raw.iter().filter(|b| !b.is_ascii_whitespace()).count();
    if non_space == 0 {
        return Some(0);
    }
    if t.is_empty() {
        return None;
    }

    let mut score: u32 = 0;
    let mut at = 0usize;
    let mut last: Option<usize> = None;
    let mut first: Option<usize> = None;

    for (k, &q0) in q_raw.iter().enumerate() {
        if q0.is_ascii_whitespace() {
            continue;
        }
        let ql = q0.to_ascii_lowercase();
        let mut found = (at..t.len()).find(|&i| t[i].to_ascii_lowercase() == ql)?;
        if last.map_or(true, |l| l + 1 != found) && !is_word_boundary(t, found) {
            if let Some(wb) = (found..t.len()).find(|&i| {
                is_word_boundary(t, i)
                    && t[i].to_ascii_lowercase() == ql
                    && rest_fits(&q_raw[k + 1..], t, i + 1)
            }) {
                found = wb;
            }
        }
        score += 2;
        if is_word_boundary(t, found) {
            score += 10;
        }
        if let Some(l) = last {
            if found == l + 1 {
                score += 8;
            }
        }
        if first.is_none() {
            first = Some(found);
            if found == 0 {
                score += 16;
            }
        }
        last = Some(found);
        at = found + 1;
    }

    // Exact substring bonus.
    if q_raw.len() <= t.len() && t.windows(q_raw.len()).any(|w| w.eq_ignore_ascii_case(q_raw)) {
        score += 20;
    }
    // Exact prefix bonus.
    if t.len() >= q_raw.len() && t[..q_raw.len()].eq_ignore_ascii_case(q_raw) {
        score += 24;
    }

    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_capacity_is_64_and_evicts_oldest() {
        let mut h = ClipboardHistory::new();
        assert_eq!(h.capacity(), 64);
        assert!(h.is_empty());

        for i in 0..70u64 {
            let s = alloc::format!("item-{i}");
            assert!(h.push(&s, "Spindle", false, i * 10).is_some());
        }
        assert_eq!(h.len(), 64);
        assert_eq!(h.entries()[0].text, "item-69");
        assert_eq!(h.entries()[63].text, "item-6");
    }

    #[test]
    fn deduplication_moves_recopied_item_to_top_preserving_pin() {
        let mut h = ClipboardHistory::new();
        let id_a = h.push("alpha", "Quil", false, 100).unwrap();
        let id_b = h.push("beta", "Quil", false, 200).unwrap();
        let id_c = h.push("gamma", "Quil", false, 300).unwrap();

        assert_eq!(h.toggle_pin(id_a), Some(true));
        assert_eq!(h.entries()[0].id, id_c);

        // Re-copy "alpha" -> moves to index 0, keeps same id and pinned=true.
        let id_a2 = h.push("alpha", "Spindle", false, 400).unwrap();
        assert_eq!(id_a2, id_a);
        assert_eq!(h.len(), 3);
        assert_eq!(h.entries()[0].id, id_a);
        assert!(h.entries()[0].pinned);
        assert_eq!(h.entries()[0].copied_at_ms, 400);
        assert_eq!(h.entries()[0].source_app, "Spindle");
        assert_eq!(h.entries()[1].id, id_c);
        assert_eq!(h.entries()[2].id, id_b);
    }

    #[test]
    fn pinned_items_survive_eviction_and_clear() {
        let mut h = ClipboardHistory::with_capacity(4);
        let id1 = h.push("keep-me", "Jot", false, 10).unwrap();
        h.toggle_pin(id1);
        h.push("two", "Jot", false, 20);
        h.push("three", "Jot", false, 30);
        h.push("four", "Jot", false, 40);
        // Pushing 5th and 6th should evict "two" and "three", NOT "keep-me".
        h.push("five", "Jot", false, 50);
        h.push("six", "Jot", false, 60);

        assert_eq!(h.len(), 4);
        assert!(h.get(id1).is_some());
        assert!(h.entries().iter().any(|e| e.text == "keep-me" && e.pinned));
        assert!(!h.entries().iter().any(|e| e.text == "two"));
        assert!(!h.entries().iter().any(|e| e.text == "three"));

        // Clear removes all unpinned items, keeping pinned ones.
        let cleared = h.clear();
        assert_eq!(cleared, 3);
        assert_eq!(h.len(), 1);
        assert_eq!(h.entries()[0].id, id1);
    }

    #[test]
    fn all_pinned_capacity_never_evicts_pinned() {
        let mut h = ClipboardHistory::with_capacity(2);
        let a = h.push("a", "Jot", false, 1).unwrap();
        let b = h.push("b", "Jot", false, 2).unwrap();
        h.toggle_pin(a);
        h.toggle_pin(b);
        assert_eq!(h.push("c", "Jot", false, 3), None);
        assert_eq!(h.len(), 2);
    }

    #[test]
    fn sensitive_password_auto_expires_after_30s() {
        let mut h = ClipboardHistory::new();
        let pw_id = h.push("s3cr3t-p@ss!", "Kaleidoscope", true, 1_000).unwrap();
        let norm_id = h.push("hello world", "Jot", false, 1_500).unwrap();

        let pw = h.get(pw_id).unwrap();
        assert!(pw.sensitive);
        assert_eq!(pw.expires_at_ms, Some(31_000));
        assert_eq!(pw.remaining_ms(11_000), Some(20_000));
        assert_eq!(h.next_expiry_ms(), Some(31_000));

        // Still alive 1 ms before expiry.
        assert_eq!(h.expire(30_999), 0);
        assert!(h.get(pw_id).is_some());

        // Expires at exact 30_000 ms boundary.
        assert_eq!(h.expire(31_000), 1);
        assert!(h.get(pw_id).is_none());
        assert!(h.get(norm_id).is_some());
        assert_eq!(h.next_expiry_ms(), None);
    }

    #[test]
    fn fuzzy_search_ranks_prefix_and_subsequence() {
        let mut h = ClipboardHistory::new();
        h.push("graft package silk-shell", "Spindle", false, 10);
        h.push("cargo check --target x86_64-sex.json", "Spindle", false, 20);
        h.push("silk_shell_clipboard_history", "Quil", false, 30);
        h.push("unrelated note", "Jot", false, 40);

        // Empty query returns all newest-first.
        let all = h.filter("");
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].text, "unrelated note");

        // Subsequence "ssch" matches "silk_shell_clipboard_history".
        let res = h.filter("ssch");
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].text, "silk_shell_clipboard_history");

        // "silk" matches both silk entries, prefix "silk_shell_clipboard_history" ranks first.
        let res2 = h.filter("silk");
        assert_eq!(res2.len(), 2);
        assert_eq!(res2[0].text, "silk_shell_clipboard_history");
        assert_eq!(res2[1].text, "graft package silk-shell");
    }

    #[test]
    fn filter_at_expires_sensitive_before_returning_results() {
        let mut h = ClipboardHistory::new();
        h.push("secret-token-xyz", "Kaleidoscope", true, 5_000);
        h.push("public-token-abc", "Jot", false, 5_100);

        assert_eq!(h.filter_at("token", 10_000).len(), 2);
        let after = h.filter_at("token", 35_000);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].text, "public-token-abc");
    }
}
