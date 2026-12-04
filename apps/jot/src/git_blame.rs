// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` incremental `git blame --porcelain` parser & fast
//! LCS-based inline gutter diff marker calculator for Jot (`apps/jot`).
//!
//! Provides:
//! - [`BlameAnnotation`] and line-indexed [`BlameMap`] with commit short-hash,
//!   author, timestamp, and summary per line.
//! - Streaming [`BlamePorcelainParser`] that parses arbitrary chunks of
//!   `git blame --porcelain` output and caches per-commit metadata across hunks.
//! - [`GutterDiffKind`] (`Added`, `Modified`, `DeletedAbove`), [`GutterMarker`],
//!   and [`compute_gutter_diff`] for editor gutter markers (added, changed, removed lines).

#![allow(dead_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// Git Blame Porcelain Types & Incremental Parser
// ---------------------------------------------------------------------------

/// Per-line blame metadata parsed from `git blame --porcelain`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameAnnotation {
    /// Full hexadecimal commit hash (40-char SHA-1 or 64-char SHA-256).
    pub commit_hash: String,
    /// Abbreviated 8-character commit hash suitable for gutter display.
    pub short_hash: String,
    /// 1-based line number in the original commit.
    pub orig_line: u32,
    /// 1-based line number in the current file.
    pub final_line: u32,
    /// Commit author display name.
    pub author: String,
    /// Optional author email address (without angle brackets if stripped, or raw).
    pub author_mail: Option<String>,
    /// Author Unix timestamp in seconds since epoch.
    pub author_time: i64,
    /// Author timezone offset string (e.g. `"+0000"`, `"-0600"`).
    pub author_tz: String,
    /// First line of the commit message (`summary`).
    pub summary: String,
    /// Original filename reported by `git blame`.
    pub filename: Option<String>,
    /// True when the line is uncommitted (`00000000...`).
    pub is_uncommitted: bool,
}

/// Line-indexed map of [`BlameAnnotation`] entries (keyed by 1-based `final_line`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlameMap {
    lines: BTreeMap<u32, BlameAnnotation>,
}

impl BlameMap {
    /// Create an empty blame map.
    pub fn new() -> Self {
        Self {
            lines: BTreeMap::new(),
        }
    }

    /// Parse a complete `git blame --porcelain` document into a [`BlameMap`].
    pub fn parse_porcelain(input: &str) -> Self {
        let mut parser = BlamePorcelainParser::new();
        parser.feed(input);
        parser.finish();
        parser.into_map()
    }

    /// Insert or replace the annotation for `annotation.final_line`.
    pub fn insert(&mut self, annotation: BlameAnnotation) {
        self.lines.insert(annotation.final_line, annotation);
    }

    /// Look up blame annotation by 1-based line number.
    pub fn get_line(&self, line_1based: u32) -> Option<&BlameAnnotation> {
        self.lines.get(&line_1based)
    }

    /// Look up blame annotation by 0-based editor line index.
    pub fn get_line_zero_based(&self, line_0based: usize) -> Option<&BlameAnnotation> {
        let line_1based = u32::try_from(line_0based.checked_add(1)?).ok()?;
        self.lines.get(&line_1based)
    }

    /// Number of annotated lines stored.
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// Returns `true` if no lines are stored.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Clear all stored annotations.
    pub fn clear(&mut self) {
        self.lines.clear();
    }

    /// Iterate over `(final_line_1based, &BlameAnnotation)` in ascending line order.
    pub fn iter(&self) -> impl Iterator<Item = (u32, &BlameAnnotation)> {
        self.lines.iter().map(|(&k, v)| (k, v))
    }

    /// Format a compact single-line gutter blame label (`"<short_hash> <author>"`).
    pub fn format_gutter_label(&self, line_1based: u32, max_author_chars: usize) -> Option<String> {
        let ann = self.get_line(line_1based)?;
        if ann.is_uncommitted {
            return Some(String::from("uncommitted"));
        }
        let mut author = String::new();
        for (idx, ch) in ann.author.chars().enumerate() {
            if idx >= max_author_chars {
                break;
            }
            author.push(ch);
        }
        Some(format!("{} {}", ann.short_hash, author))
    }
}

#[derive(Clone, Debug, Default)]
struct CommitMeta {
    author: String,
    author_mail: Option<String>,
    author_time: i64,
    author_tz: String,
    summary: String,
    filename: Option<String>,
}

#[derive(Clone, Debug)]
struct ActiveEntry {
    commit_hash: String,
    orig_line: u32,
    final_line: u32,
    filename_override: Option<String>,
}

/// Incremental streaming parser for `git blame --porcelain`.
///
/// Feed arbitrary chunks via [`BlamePorcelainParser::feed`] and call
/// [`BlamePorcelainParser::finish`] at EOF. Completed lines are immediately
/// visible through [`BlamePorcelainParser::map`].
#[derive(Clone, Debug, Default)]
pub struct BlamePorcelainParser {
    line_buf: String,
    commits: BTreeMap<String, CommitMeta>,
    current: Option<ActiveEntry>,
    map: BlameMap,
}

impl BlamePorcelainParser {
    /// Create a new incremental porcelain parser.
    pub fn new() -> Self {
        Self::default()
    }

    /// Borrow the incrementally populated [`BlameMap`].
    pub fn map(&self) -> &BlameMap {
        &self.map
    }

    /// Consume the parser and return the populated [`BlameMap`].
    pub fn into_map(self) -> BlameMap {
        self.map
    }

    /// Feed a chunk of `git blame --porcelain` output.
    pub fn feed(&mut self, chunk: &str) {
        self.line_buf.push_str(chunk);
        while let Some(nl_pos) = self.line_buf.find('\n') {
            let mut line: String = self.line_buf.drain(..=nl_pos).collect();
            if line.ends_with('\n') {
                line.pop();
            }
            if line.ends_with('\r') {
                line.pop();
            }
            self.process_line(&line);
        }
    }

    /// Flush any trailing line that did not end with `\n`.
    pub fn finish(&mut self) {
        if !self.line_buf.is_empty() {
            let mut line = core::mem::take(&mut self.line_buf);
            if line.ends_with('\r') {
                line.pop();
            }
            self.process_line(&line);
        }
    }

    fn process_line(&mut self, line: &str) {
        if line.is_empty() {
            return;
        }

        // Source content line starts with a single tab and finalizes the current entry.
        if line.starts_with('\t') {
            if let Some(entry) = self.current.take() {
                let meta = self
                    .commits
                    .get(&entry.commit_hash)
                    .cloned()
                    .unwrap_or_default();
                let short_hash = short_commit_hash(&entry.commit_hash);
                let is_uncommitted = entry.commit_hash.bytes().all(|b| b == b'0');
                let filename = entry.filename_override.or(meta.filename);
                self.map.insert(BlameAnnotation {
                    commit_hash: entry.commit_hash,
                    short_hash,
                    orig_line: entry.orig_line,
                    final_line: entry.final_line,
                    author: meta.author,
                    author_mail: meta.author_mail,
                    author_time: meta.author_time,
                    author_tz: meta.author_tz,
                    summary: meta.summary,
                    filename,
                    is_uncommitted,
                });
            }
            return;
        }

        if self.current.is_none() {
            if let Some((hash, orig_line, final_line)) = parse_porcelain_header(line) {
                self.commits.entry(hash.clone()).or_default();
                self.current = Some(ActiveEntry {
                    commit_hash: hash,
                    orig_line,
                    final_line,
                    filename_override: None,
                });
            }
            return;
        }

        // Metadata line for the currently open entry.
        let Some(entry) = self.current.as_mut() else {
            return;
        };
        let meta = self.commits.entry(entry.commit_hash.clone()).or_default();

        if let Some(rest) = line.strip_prefix("author ") {
            meta.author = rest.to_string();
        } else if let Some(rest) = line.strip_prefix("author-mail ") {
            meta.author_mail = Some(rest.to_string());
        } else if let Some(rest) = line.strip_prefix("author-time ") {
            if let Ok(ts) = rest.trim().parse::<i64>() {
                meta.author_time = ts;
            }
        } else if let Some(rest) = line.strip_prefix("author-tz ") {
            meta.author_tz = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("summary ") {
            meta.summary = rest.to_string();
        } else if let Some(rest) = line.strip_prefix("filename ") {
            let fname = rest.to_string();
            entry.filename_override = Some(fname.clone());
            meta.filename = Some(fname);
        }
    }
}

fn parse_porcelain_header(line: &str) -> Option<(String, u32, u32)> {
    let mut parts = line.split_ascii_whitespace();
    let hash = parts.next()?;
    if !(hash.len() == 40 || hash.len() == 64) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let orig_line = parts.next()?.parse::<u32>().ok()?;
    let final_line = parts.next()?.parse::<u32>().ok()?;
    Some((hash.to_string(), orig_line, final_line))
}

fn short_commit_hash(full: &str) -> String {
    let n = full.len().min(8);
    full[..n].to_string()
}

// ---------------------------------------------------------------------------
// Fast LCS-Based Inline Gutter Diff Marker Calculator
// ---------------------------------------------------------------------------

/// Classification of a single editor gutter diff marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GutterDiffKind {
    /// Line was newly added relative to the base document.
    Added,
    /// Line replaced one or more lines from the base document.
    Modified,
    /// One or more lines were deleted immediately above this line (or at EOF).
    DeletedAbove,
}

/// A gutter diff decoration anchored to a 0-based line in `current_lines`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GutterMarker {
    /// 0-based line index in `current_lines` (0 if `current_lines` is empty).
    pub line: usize,
    pub kind: GutterDiffKind,
}

/// Maximum DP table cells (`(m + 1) * (n + 1)`) for exact LCS before falling back
/// to a linear-memory heuristic, keeping `#![no_std]` heap usage bounded.
const MAX_LCS_CELLS: usize = 2_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditOp {
    Equal,
    Delete,
    Insert,
}

/// Compute inline gutter diff markers comparing `base_lines` (e.g. git `HEAD`)
/// against `current_lines` (live editor buffer).
///
/// Uses common prefix/suffix trimming followed by exact LCS dynamic programming
/// (with a bounded-memory fallback for very large diverging regions).
///
/// Hunk classification rules:
/// - Pure insertions (`del == 0, ins > 0`): each inserted line is [`GutterDiffKind::Added`].
/// - Pure deletions (`del > 0, ins == 0`): emits [`GutterDiffKind::DeletedAbove`] on the
///   line immediately following the deletion (or the last line if deleted at EOF, or line 0
///   if the current file is empty).
/// - Replacements (`del > 0, ins > 0`): the first `min(del, ins)` lines are
///   [`GutterDiffKind::Modified`], and any additional `ins - del` lines are
///   [`GutterDiffKind::Added`].
pub fn compute_gutter_diff(base_lines: &[&str], current_lines: &[&str]) -> Vec<GutterMarker> {
    // 1. Strip identical prefix.
    let mut prefix = 0usize;
    let min_len = base_lines.len().min(current_lines.len());
    while prefix < min_len && base_lines[prefix] == current_lines[prefix] {
        prefix += 1;
    }

    // 2. Strip identical suffix without overlapping prefix.
    let mut base_end = base_lines.len();
    let mut curr_end = current_lines.len();
    while base_end > prefix
        && curr_end > prefix
        && base_lines[base_end - 1] == current_lines[curr_end - 1]
    {
        base_end -= 1;
        curr_end -= 1;
    }

    let base_mid = &base_lines[prefix..base_end];
    let curr_mid = &current_lines[prefix..curr_end];

    if base_mid.is_empty() && curr_mid.is_empty() {
        return Vec::new();
    }

    let ops = compute_edit_ops(base_mid, curr_mid);
    let mut markers = Vec::new();
    let mut cur_line = prefix;
    let mut i = 0usize;

    while i < ops.len() {
        if ops[i] == EditOp::Equal {
            cur_line += 1;
            i += 1;
            continue;
        }

        let hunk_start = cur_line;
        let mut del_count = 0usize;
        let mut ins_count = 0usize;
        while i < ops.len() && ops[i] != EditOp::Equal {
            match ops[i] {
                EditOp::Delete => del_count += 1,
                EditOp::Insert => {
                    ins_count += 1;
                    cur_line += 1;
                }
                EditOp::Equal => unreachable!(),
            }
            i += 1;
        }

        if del_count == 0 && ins_count > 0 {
            for offset in 0..ins_count {
                markers.push(GutterMarker {
                    line: hunk_start + offset,
                    kind: GutterDiffKind::Added,
                });
            }
        } else if del_count > 0 && ins_count == 0 {
            let anchor = if current_lines.is_empty() {
                0
            } else if hunk_start < current_lines.len() {
                hunk_start
            } else {
                current_lines.len() - 1
            };
            if markers.last().copied()
                != Some(GutterMarker {
                    line: anchor,
                    kind: GutterDiffKind::DeletedAbove,
                })
            {
                markers.push(GutterMarker {
                    line: anchor,
                    kind: GutterDiffKind::DeletedAbove,
                });
            }
        } else {
            let modified = del_count.min(ins_count);
            for offset in 0..modified {
                markers.push(GutterMarker {
                    line: hunk_start + offset,
                    kind: GutterDiffKind::Modified,
                });
            }
            for offset in modified..ins_count {
                markers.push(GutterMarker {
                    line: hunk_start + offset,
                    kind: GutterDiffKind::Added,
                });
            }
        }
    }

    markers
}

/// Convenience wrapper splitting `base` and `current` on line boundaries (`\n` / `\r\n`)
/// before calling [`compute_gutter_diff`].
pub fn compute_gutter_diff_text(base: &str, current: &str) -> Vec<GutterMarker> {
    let base_lines: Vec<&str> = base.lines().collect();
    let curr_lines: Vec<&str> = current.lines().collect();
    compute_gutter_diff(&base_lines, &curr_lines)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn compute_edit_ops(base: &[&str], curr: &[&str]) -> Vec<EditOp> {
    let m = base.len();
    let n = curr.len();
    if m == 0 {
        return vec![EditOp::Insert; n];
    }
    if n == 0 {
        return vec![EditOp::Delete; m];
    }

    let cells = (m + 1).saturating_mul(n + 1);
    if cells > MAX_LCS_CELLS {
        // Bounded-memory fallback for massive diverging blocks.
        let mut ops = Vec::with_capacity(m + n);
        ops.resize(m, EditOp::Delete);
        ops.resize(m + n, EditOp::Insert);
        return ops;
    }

    let base_hashes: Vec<u64> = base.iter().map(|s| fnv1a_64(s.as_bytes())).collect();
    let curr_hashes: Vec<u64> = curr.iter().map(|s| fnv1a_64(s.as_bytes())).collect();

    let cols = n + 1;
    let mut dp = vec![0u32; (m + 1) * cols];

    // Fill LCS length table bottom-up so backtracking prefers early matches cleanly.
    for i in (0..m).rev() {
        let row_offset = i * cols;
        let next_row_offset = (i + 1) * cols;
        for j in (0..n).rev() {
            if base_hashes[i] == curr_hashes[j] && base[i] == curr[j] {
                dp[row_offset + j] = dp[next_row_offset + j + 1] + 1;
            } else {
                let down = dp[next_row_offset + j];
                let right = dp[row_offset + j + 1];
                dp[row_offset + j] = if down >= right { down } else { right };
            }
        }
    }

    // Backtrack from (0, 0) to (m, n) to emit the edit script.
    let mut ops = Vec::with_capacity(m + n);
    let mut i = 0usize;
    let mut j = 0usize;
    while i < m && j < n {
        if base_hashes[i] == curr_hashes[j] && base[i] == curr[j] {
            ops.push(EditOp::Equal);
            i += 1;
            j += 1;
        } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
            ops.push(EditOp::Delete);
            i += 1;
        } else {
            ops.push(EditOp::Insert);
            j += 1;
        }
    }
    while i < m {
        ops.push(EditOp::Delete);
        i += 1;
    }
    while j < n {
        ops.push(EditOp::Insert);
        j += 1;
    }
    ops
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_PORCELAIN: &str = "\
4a8f12c90123456789abcdef0123456789abcdef 1 1 2
author Ada Lovelace
author-mail <ada@analytical.org>
author-time 1700000000
author-tz +0000
committer Ada Lovelace
committer-mail <ada@analytical.org>
committer-time 1700000000
committer-tz +0000
summary feat(jot): initial editor buffer
filename apps/jot/src/main.rs
\tfn main() {
4a8f12c90123456789abcdef0123456789abcdef 2 2
\t    println!(\"hello\");
0000000000000000000000000000000000000000 3 3 1
author Not Committed Yet
author-mail <not.committed.yet>
author-time 1700001234
author-tz -0600
summary Version of apps/jot/src/main.rs from the index
filename apps/jot/src/main.rs
\t    // work in progress
99887766554433221100ffeeddccbbaa99887766 4 4 1
author Grace Hopper
author-mail <grace@navy.mil>
author-time 1700002000
author-tz -0500
summary fix(jot): close brace cleanly
filename apps/jot/src/main.rs
\t}
";

    #[test]
    fn porcelain_parser_extracts_metadata_and_inherits_cached_commits() {
        let map = BlameMap::parse_porcelain(SAMPLE_PORCELAIN);
        assert_eq!(map.len(), 4);

        let l1 = map.get_line(1).unwrap();
        assert_eq!(l1.short_hash, "4a8f12c9");
        assert_eq!(l1.author, "Ada Lovelace");
        assert_eq!(l1.author_mail.as_deref(), Some("<ada@analytical.org>"));
        assert_eq!(l1.author_time, 1700000000);
        assert_eq!(l1.author_tz, "+0000");
        assert_eq!(l1.summary, "feat(jot): initial editor buffer");
        assert_eq!(l1.filename.as_deref(), Some("apps/jot/src/main.rs"));
        assert!(!l1.is_uncommitted);

        // Line 2 omits commit metadata in porcelain output and must inherit from commit cache.
        let l2 = map.get_line_zero_based(1).unwrap();
        assert_eq!(l2.final_line, 2);
        assert_eq!(l2.short_hash, "4a8f12c9");
        assert_eq!(l2.author, "Ada Lovelace");
        assert_eq!(l2.summary, "feat(jot): initial editor buffer");
        assert_eq!(
            map.format_gutter_label(2, 3).as_deref(),
            Some("4a8f12c9 Ada")
        );

        // Line 3 is uncommitted.
        let l3 = map.get_line(3).unwrap();
        assert!(l3.is_uncommitted);
        assert_eq!(l3.short_hash, "00000000");
        assert_eq!(
            map.format_gutter_label(3, 12).as_deref(),
            Some("uncommitted")
        );

        // Line 4 is from Grace Hopper.
        let l4 = map.get_line(4).unwrap();
        assert_eq!(l4.short_hash, "99887766");
        assert_eq!(l4.author, "Grace Hopper");
        assert_eq!(l4.author_time, 1700002000);
        assert_eq!(l4.summary, "fix(jot): close brace cleanly");
    }

    #[test]
    fn porcelain_parser_supports_incremental_chunked_streaming() {
        let mut parser = BlamePorcelainParser::new();
        // Feed 11-byte chunks across line boundaries and verify final map matches one-shot parse.
        let bytes = SAMPLE_PORCELAIN.as_bytes();
        let mut pos = 0;
        while pos < bytes.len() {
            let end = (pos + 11).min(bytes.len());
            parser.feed(core::str::from_utf8(&bytes[pos..end]).unwrap());
            pos = end;
        }
        parser.finish();

        assert_eq!(parser.into_map(), BlameMap::parse_porcelain(SAMPLE_PORCELAIN));
    }

    #[test]
    fn gutter_diff_identical_documents_produce_no_markers() {
        let lines = ["fn main() {", "    let x = 1;", "}"];
        assert!(compute_gutter_diff(&lines, &lines).is_empty());
        assert!(compute_gutter_diff(&[], &[]).is_empty());
    }

    #[test]
    fn gutter_diff_classifies_added_modified_and_deleted_lines() {
        let base = [
            "line 0",
            "line 1 (will be modified)",
            "line 2",
            "line 3 (will be deleted)",
            "line 4 (also deleted)",
            "line 5",
        ];
        let curr = [
            "line 0",
            "line 1 (MODIFIED)",
            "line 2",
            // lines 3 & 4 deleted -> DeletedAbove at line 3 ("line 5")
            "line 5",
            "line 6 (added)",
            "line 7 (added)",
        ];

        let markers = compute_gutter_diff(&base, &curr);
        assert_eq!(
            markers,
            vec![
                GutterMarker {
                    line: 1,
                    kind: GutterDiffKind::Modified
                },
                GutterMarker {
                    line: 3,
                    kind: GutterDiffKind::DeletedAbove
                },
                GutterMarker {
                    line: 4,
                    kind: GutterDiffKind::Added
                },
                GutterMarker {
                    line: 5,
                    kind: GutterDiffKind::Added
                },
            ]
        );
    }

    #[test]
    fn gutter_diff_handles_replace_expansion_and_eof_deletion() {
        // 1 line replaced by 3 lines -> 1 Modified + 2 Added; last line deleted -> DeletedAbove on last remaining line.
        let base = ["a", "old", "b", "tail_removed"];
        let curr = ["a", "new1", "new2", "new3", "b"];

        let markers = compute_gutter_diff(&base, &curr);
        assert_eq!(
            markers,
            vec![
                GutterMarker {
                    line: 1,
                    kind: GutterDiffKind::Modified
                },
                GutterMarker {
                    line: 2,
                    kind: GutterDiffKind::Added
                },
                GutterMarker {
                    line: 3,
                    kind: GutterDiffKind::Added
                },
                GutterMarker {
                    line: 4,
                    kind: GutterDiffKind::DeletedAbove
                },
            ]
        );
    }

    #[test]
    fn gutter_diff_handles_all_added_and_all_deleted_files() {
        let added = compute_gutter_diff(&[], &["first", "second"]);
        assert_eq!(
            added,
            vec![
                GutterMarker {
                    line: 0,
                    kind: GutterDiffKind::Added
                },
                GutterMarker {
                    line: 1,
                    kind: GutterDiffKind::Added
                },
            ]
        );

        let deleted = compute_gutter_diff(&["gone1", "gone2"], &[]);
        assert_eq!(
            deleted,
            vec![GutterMarker {
                line: 0,
                kind: GutterDiffKind::DeletedAbove
            }]
        );

        let text_markers = compute_gutter_diff_text("a\nb\n", "a\nb_mod\nc\n");
        assert_eq!(
            text_markers,
            vec![
                GutterMarker {
                    line: 1,
                    kind: GutterDiffKind::Modified
                },
                GutterMarker {
                    line: 2,
                    kind: GutterDiffKind::Added
                },
            ]
        );
    }
}
