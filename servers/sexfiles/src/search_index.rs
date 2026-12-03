// SPDX-License-Identifier: GPL-3.0-only
//! Instant incremental trigram file search index for `sexfiles`.
//!
//! `#![no_std]` + `alloc` in-memory inverted index over file metadata
//! `(id, path, size, mtime, is_dir)`:
//! - Extracts unique lowercase ASCII trigrams per indexed path and maintains
//!   sorted `FileId` posting lists for fast shortest-list-first intersection.
//! - Ranks matching paths using deterministic integer scoring favoring exact
//!   full-path matches, exact basename matches, basename prefixes, basename
//!   substrings, path prefixes, segment prefixes, and tighter paths.
//! - Supports incremental `upsert`, `remove`, and `rename` operations with
//!   minimal posting-list diffing and automatic pruning of empty trigram lists.

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

/// Unique file identifier tracked by [`FileSearchIndex`].
pub type FileId = u64;

/// Packed 3-byte lowercase ASCII trigram key.
pub type Trigram = u32;

/// Public file metadata record stored in [`FileSearchIndex`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub id: FileId,
    pub path: String,
    pub size: u64,
    pub mtime: u64,
    pub is_dir: bool,
}

/// Ranked search hit returned by [`FileSearchIndex::search`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub id: FileId,
    pub path: String,
    pub size: u64,
    pub mtime: u64,
    pub is_dir: bool,
    pub score: u32,
}

/// Summary statistics for a [`FileSearchIndex`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IndexStats {
    pub file_count: usize,
    pub trigram_count: usize,
    pub total_postings: usize,
}

#[derive(Clone, Debug)]
struct IndexedRecord {
    path: String,
    lower_path: String,
    basename_start: usize,
    basename_end: usize,
    size: u64,
    mtime: u64,
    is_dir: bool,
    trigrams: Vec<Trigram>,
}

impl IndexedRecord {
    fn new(path: &str, size: u64, mtime: u64, is_dir: bool) -> Self {
        let lower_path = to_ascii_lowercase_string(path);
        let (basename_start, basename_end) = basename_span(&lower_path);
        let trigrams = extract_unique_trigrams(lower_path.as_bytes());
        Self {
            path: String::from(path),
            lower_path,
            basename_start,
            basename_end,
            size,
            mtime,
            is_dir,
            trigrams,
        }
    }

    #[inline]
    fn basename(&self) -> &str {
        &self.lower_path[self.basename_start..self.basename_end]
    }

    fn to_entry(&self, id: FileId) -> FileEntry {
        FileEntry {
            id,
            path: self.path.clone(),
            size: self.size,
            mtime: self.mtime,
            is_dir: self.is_dir,
        }
    }
}

/// Incremental lowercase ASCII trigram inverted index for instant path search.
#[derive(Clone, Debug, Default)]
pub struct FileSearchIndex {
    entries: BTreeMap<FileId, IndexedRecord>,
    postings: BTreeMap<Trigram, Vec<FileId>>,
    total_postings: usize,
}

impl FileSearchIndex {
    /// Creates an empty [`FileSearchIndex`].
    pub const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            postings: BTreeMap::new(),
            total_postings: 0,
        }
    }

    /// Returns the number of indexed files.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no files are indexed.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Clears all indexed files and trigram posting lists.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.postings.clear();
        self.total_postings = 0;
    }

    /// Returns a snapshot of index size and posting-list counts.
    pub fn stats(&self) -> IndexStats {
        IndexStats {
            file_count: self.entries.len(),
            trigram_count: self.postings.len(),
            total_postings: self.total_postings,
        }
    }

    /// Looks up an indexed file by [`FileId`].
    pub fn get(&self, id: FileId) -> Option<FileEntry> {
        self.entries.get(&id).map(|rec| rec.to_entry(id))
    }

    /// Inserts or updates a file in the index.
    ///
    /// If `id` already exists with the exact same `path`, only metadata
    /// (`size`, `mtime`, `is_dir`) is updated in O(log N) without modifying any
    /// posting lists. If `path` changed, only the trigram delta is applied.
    pub fn upsert(&mut self, id: FileId, path: &str, size: u64, mtime: u64, is_dir: bool) {
        if let Some(existing) = self.entries.get_mut(&id) {
            if existing.path == path {
                existing.size = size;
                existing.mtime = mtime;
                existing.is_dir = is_dir;
                return;
            }
        }

        let new_record = IndexedRecord::new(path, size, mtime, is_dir);
        if let Some(old_record) = self.entries.insert(id, new_record) {
            let new_trigrams = self.entries.get(&id).map(|r| r.trigrams.clone()).unwrap_or_default();
            self.apply_trigram_diff(id, &old_record.trigrams, &new_trigrams);
        } else {
            let new_trigrams = self.entries.get(&id).map(|r| r.trigrams.clone()).unwrap_or_default();
            for tri in new_trigrams {
                self.add_posting(tri, id);
            }
        }
    }

    /// Convenience wrapper accepting a [`FileEntry`].
    #[inline]
    pub fn upsert_entry(&mut self, entry: &FileEntry) {
        self.upsert(entry.id, &entry.path, entry.size, entry.mtime, entry.is_dir);
    }

    /// Removes a file from the index and prunes its trigram postings.
    pub fn remove(&mut self, id: FileId) -> Option<FileEntry> {
        let old = self.entries.remove(&id)?;
        for &tri in &old.trigrams {
            self.remove_posting(tri, id);
        }
        Some(old.to_entry(id))
    }

    /// Incrementally renames an existing file, updating its path, `mtime`, and
    /// trigram posting lists while preserving `size` and `is_dir`.
    ///
    /// Returns `true` if `id` existed and was updated, or `false` if not found.
    pub fn rename(&mut self, id: FileId, new_path: &str, new_mtime: u64) -> bool {
        let Some((size, is_dir, same_path)) = self
            .entries
            .get(&id)
            .map(|r| (r.size, r.is_dir, r.path == new_path))
        else {
            return false;
        };

        if same_path {
            if let Some(rec) = self.entries.get_mut(&id) {
                rec.mtime = new_mtime;
            }
            return true;
        }

        self.upsert(id, new_path, size, new_mtime, is_dir);
        true
    }

    /// Searches the index for `query` (case-insensitive ASCII) and returns up
    /// to `limit` highest-ranked [`SearchHit`]s.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        if limit == 0 || self.entries.is_empty() {
            return Vec::new();
        }

        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }

        let lower_query = to_ascii_lowercase_string(trimmed);
        let qbytes = lower_query.as_bytes();

        let mut scored: Vec<(u32, usize, usize, u64, FileId)> = Vec::new();

        if qbytes.len() < 3 {
            // Short query (1-2 bytes): cannot form a trigram; scan entries directly.
            for (&id, rec) in &self.entries {
                if let Some(score) = score_match(rec, &lower_query) {
                    scored.push((
                        score,
                        rec.basename().len(),
                        rec.lower_path.len(),
                        rec.mtime,
                        id,
                    ));
                }
            }
        } else {
            let query_trigrams = extract_unique_trigrams(qbytes);
            if query_trigrams.is_empty() {
                return Vec::new();
            }

            // Fetch posting lists; if any required trigram is absent, no file can match.
            let mut lists: Vec<&[FileId]> = Vec::with_capacity(query_trigrams.len());
            for tri in query_trigrams {
                let Some(list) = self.postings.get(&tri) else {
                    return Vec::new();
                };
                lists.push(list.as_slice());
            }

            // Intersect shortest posting lists first to minimize candidate work.
            lists.sort_unstable_by_key(|l| l.len());
            let candidates = intersect_sorted_lists(&lists);

            for id in candidates {
                if let Some(rec) = self.entries.get(&id) {
                    if let Some(score) = score_match(rec, &lower_query) {
                        scored.push((
                            score,
                            rec.basename().len(),
                            rec.lower_path.len(),
                            rec.mtime,
                            id,
                        ));
                    }
                }
            }
        }

        // Deterministic ranking: score DESC, basename len ASC, path len ASC, mtime DESC, id ASC.
        scored.sort_unstable_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| b.3.cmp(&a.3))
                .then_with(|| a.4.cmp(&b.4))
        });

        let take = scored.len().min(limit);
        let mut results = Vec::with_capacity(take);
        for &(score, _, _, _, id) in &scored[..take] {
            if let Some(rec) = self.entries.get(&id) {
                results.push(SearchHit {
                    id,
                    path: rec.path.clone(),
                    size: rec.size,
                    mtime: rec.mtime,
                    is_dir: rec.is_dir,
                    score,
                });
            }
        }
        results
    }

    fn apply_trigram_diff(&mut self, id: FileId, old_tris: &[Trigram], new_tris: &[Trigram]) {
        let mut i = 0;
        let mut j = 0;
        while i < old_tris.len() && j < new_tris.len() {
            match old_tris[i].cmp(&new_tris[j]) {
                core::cmp::Ordering::Equal => {
                    i += 1;
                    j += 1;
                }
                core::cmp::Ordering::Less => {
                    self.remove_posting(old_tris[i], id);
                    i += 1;
                }
                core::cmp::Ordering::Greater => {
                    self.add_posting(new_tris[j], id);
                    j += 1;
                }
            }
        }
        while i < old_tris.len() {
            self.remove_posting(old_tris[i], id);
            i += 1;
        }
        while j < new_tris.len() {
            self.add_posting(new_tris[j], id);
            j += 1;
        }
    }

    fn add_posting(&mut self, tri: Trigram, id: FileId) {
        let list = self.postings.entry(tri).or_default();
        if let Err(pos) = list.binary_search(&id) {
            list.insert(pos, id);
            self.total_postings += 1;
        }
    }

    fn remove_posting(&mut self, tri: Trigram, id: FileId) {
        let remove_key = if let Some(list) = self.postings.get_mut(&tri) {
            if let Ok(pos) = list.binary_search(&id) {
                list.remove(pos);
                self.total_postings = self.total_postings.saturating_sub(1);
            }
            list.is_empty()
        } else {
            false
        };
        if remove_key {
            self.postings.remove(&tri);
        }
    }
}

/// Computes a deterministic relevance score if `lower_query` matches `rec`.
fn score_match(rec: &IndexedRecord, lower_query: &str) -> Option<u32> {
    let path = rec.lower_path.as_str();
    let full_pos = path.find(lower_query)?;
    let base = rec.basename();

    let mut score: u32 = 0;

    if path == lower_query {
        score += 10_000;
    } else if base == lower_query {
        score += 8_000;
    } else if base.starts_with(lower_query) {
        score += 5_000;
    } else if let Some(base_pos) = base.find(lower_query) {
        score += 3_000u32.saturating_sub(base_pos.min(500) as u32);
    } else if path.starts_with(lower_query) {
        score += 2_000;
    } else if is_segment_prefix_match(path, lower_query) {
        score += 1_500u32.saturating_sub(full_pos.min(400) as u32);
    } else {
        score += 1_000u32.saturating_sub(full_pos.min(500) as u32);
    }

    // Tightness bonus: prefer shorter basenames and shallower paths.
    let base_bonus = 256u32.saturating_sub(base.len().min(256) as u32);
    let path_bonus = 256u32.saturating_sub(path.len().min(256) as u32) / 4;
    score = score.saturating_add(base_bonus).saturating_add(path_bonus);

    Some(score)
}

fn is_segment_prefix_match(lower_path: &str, lower_query: &str) -> bool {
    let bytes = lower_path.as_bytes();
    let qbytes = lower_query.as_bytes();
    if qbytes.is_empty() || bytes.len() < qbytes.len() {
        return false;
    }
    let mut i = 0;
    while i + qbytes.len() <= bytes.len() {
        if (i == 0 || bytes[i - 1] == b'/') && &bytes[i..i + qbytes.len()] == qbytes {
            return true;
        }
        i += 1;
    }
    false
}

/// Intersects one or more sorted `FileId` slices, ordered shortest-first.
fn intersect_sorted_lists(lists: &[&[FileId]]) -> Vec<FileId> {
    if lists.is_empty() {
        return Vec::new();
    }
    let mut acc: Vec<FileId> = lists[0].to_vec();
    if lists.len() == 1 || acc.is_empty() {
        return acc;
    }

    let mut next = Vec::with_capacity(acc.len());
    for &other in &lists[1..] {
        next.clear();
        if acc.len().saturating_mul(8) < other.len() {
            // Galloping / binary search when accumulator is much smaller than posting list.
            let mut start = 0;
            for &id in &acc {
                match other[start..].binary_search(&id) {
                    Ok(rel) => {
                        next.push(id);
                        start += rel + 1;
                    }
                    Err(rel) => {
                        start += rel;
                    }
                }
                if start >= other.len() {
                    break;
                }
            }
        } else {
            // Linear two-pointer merge.
            let mut i = 0;
            let mut j = 0;
            while i < acc.len() && j < other.len() {
                match acc[i].cmp(&other[j]) {
                    core::cmp::Ordering::Equal => {
                        next.push(acc[i]);
                        i += 1;
                        j += 1;
                    }
                    core::cmp::Ordering::Less => i += 1,
                    core::cmp::Ordering::Greater => j += 1,
                }
            }
        }
        core::mem::swap(&mut acc, &mut next);
        if acc.is_empty() {
            break;
        }
    }
    acc
}

/// Extracts sorted, deduplicated lowercase ASCII trigrams from `bytes`.
pub fn extract_unique_trigrams(bytes: &[u8]) -> Vec<Trigram> {
    if bytes.len() < 3 {
        return Vec::new();
    }
    let mut tris = Vec::with_capacity(bytes.len() - 2);
    for w in bytes.windows(3) {
        let tri = pack_trigram(
            w[0].to_ascii_lowercase(),
            w[1].to_ascii_lowercase(),
            w[2].to_ascii_lowercase(),
        );
        tris.push(tri);
    }
    tris.sort_unstable();
    tris.dedup();
    tris
}

#[inline]
pub const fn pack_trigram(b0: u8, b1: u8, b2: u8) -> Trigram {
    ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32)
}

fn to_ascii_lowercase_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        out.push(ch.to_ascii_lowercase());
    }
    out
}

fn basename_span(path: &str) -> (usize, usize) {
    let bytes = path.as_bytes();
    let mut end = bytes.len();
    while end > 1 && bytes[end - 1] == b'/' {
        end -= 1;
    }
    let trimmed = &path[..end];
    match trimmed.rfind('/') {
        Some(slash) => {
            if slash + 1 < end {
                (slash + 1, end)
            } else {
                (0, end)
            }
        }
        None => (0, end),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn exact_basename_prefix_and_substring_ranking() {
        let mut idx = FileSearchIndex::new();
        idx.upsert(1, "/home/alice/notes/budget.txt", 1200, 100, false);
        idx.upsert(2, "/home/alice/budget", 0, 200, true);
        idx.upsert(3, "/home/alice/docs/budget_2026.csv", 4096, 300, false);
        idx.upsert(4, "/home/alice/archive/my_budget_old.txt", 512, 400, false);
        idx.upsert(5, "/budget/summary.md", 256, 500, false);

        // Case-insensitive query "BUDGET":
        // 1) exact basename "/home/alice/budget" (id 2)
        // 2) basename prefix "/home/alice/notes/budget.txt" (id 1) before longer prefix (id 3)
        // 3) basename substring "/home/alice/archive/my_budget_old.txt" (id 4)
        // 4) segment prefix "/budget/summary.md" (id 5)
        let hits = idx.search("BUDGET", 10);
        let ids: Vec<FileId> = hits.iter().map(|h| h.id).collect();
        assert_eq!(ids, alloc::vec![2, 1, 3, 4, 5]);
        assert!(hits[0].score > hits[1].score);
        assert!(hits[1].score > hits[3].score);
        assert!(hits[3].score > hits[4].score);

        // Exact full-path match beats everything.
        let exact = idx.search("/home/alice/notes/budget.txt", 5);
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].id, 1);
        assert!(exact[0].score >= 10_000);
    }

    #[test]
    fn incremental_upsert_rename_and_remove_keep_postings_consistent() {
        let mut idx = FileSearchIndex::new();
        idx.upsert(10, "/projects/kernel/sched.rs", 8192, 1000, false);
        idx.upsert(11, "/projects/kernel/memory.rs", 4096, 1001, false);

        assert_eq!(idx.len(), 2);
        assert_eq!(idx.search("sched", 5).len(), 1);

        // Metadata-only upsert preserves postings and updates size/mtime.
        idx.upsert(10, "/projects/kernel/sched.rs", 9000, 1050, false);
        let entry = idx.get(10).expect("entry 10 present");
        assert_eq!(entry.size, 9000);
        assert_eq!(entry.mtime, 1050);

        // Rename removes old trigrams and indexes new trigrams.
        assert!(idx.rename(10, "/projects/kernel/scheduler_v2.rs", 2000));
        assert!(idx.search("sched.rs", 5).is_empty());
        let renamed_hits = idx.search("scheduler_v2", 5);
        assert_eq!(renamed_hits.len(), 1);
        assert_eq!(renamed_hits[0].id, 10);
        assert_eq!(renamed_hits[0].size, 9000);
        assert_eq!(renamed_hits[0].mtime, 2000);

        // Renaming a missing ID returns false.
        assert!(!idx.rename(999, "/missing", 0));

        // Remove cleans up all postings when last file is removed.
        assert!(idx.remove(10).is_some());
        assert!(idx.remove(11).is_some());
        assert!(idx.remove(11).is_none());
        let stats = idx.stats();
        assert_eq!(stats.file_count, 0);
        assert_eq!(stats.trigram_count, 0);
        assert_eq!(stats.total_postings, 0);
    }

    #[test]
    fn short_queries_empty_queries_and_false_positive_filtering() {
        let mut idx = FileSearchIndex::new();
        // Contains trigrams "abc" and "bcd" separately, but NOT substring "abcd".
        idx.upsert(1, "/tmp/abc_bcd.txt", 10, 1, false);
        idx.upsert(2, "/tmp/abcd.txt", 20, 2, false);
        idx.upsert(3, "/tmp/z.rs", 30, 3, false);

        assert!(idx.search("", 10).is_empty());
        assert!(idx.search("   ", 10).is_empty());
        assert!(idx.search("abcd", 0).is_empty());

        // False-positive trigram match on id 1 must be filtered out.
        let hits = idx.search("abcd", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, 2);

        // 1-char and 2-char fallback queries still rank properly.
        let short1 = idx.search("z", 5);
        assert_eq!(short1.len(), 1);
        assert_eq!(short1[0].id, 3);

        let short2 = idx.search("ab", 5);
        assert_eq!(short2.len(), 2);
    }

    #[test]
    fn thousands_of_paths_top_k_search_is_fast_and_accurate() {
        let mut idx = FileSearchIndex::new();
        for i in 0..4000u64 {
            let dir = i % 40;
            let path = format!("/vol0/users/dev/workspace_{dir}/module_{i}/src/file_{i}.rs");
            idx.upsert(i + 1, &path, 1024 + i, 10_000 + i, false);
        }
        // Insert a needle with exact basename match.
        idx.upsert(99_999, "/vol0/users/dev/needle_report.pdf", 42_000, 99_999, false);
        idx.upsert(99_998, "/vol0/users/dev/needle_report_draft.pdf", 12_000, 99_998, false);

        assert_eq!(idx.len(), 4002);

        let start = std::time::Instant::now();
        let hits = idx.search("needle_report.pdf", 5);
        let elapsed = start.elapsed();

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, 99_999);
        assert!(
            elapsed.as_millis() < 50,
            "trigram search over 4002 paths took {:?}, expected sub-millisecond/fast",
            elapsed
        );

        let prefix_hits = idx.search("needle_report", 5);
        assert_eq!(prefix_hits.len(), 2);
        assert_eq!(prefix_hits[0].id, 99_999);
        assert_eq!(prefix_hits[1].id, 99_998);
    }
}
