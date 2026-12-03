// SPDX-License-Identifier: GPL-3.0-only
//! Git-native diff engine, formatters, and interactive hunk-staging model for Spindle.
//!
//! Features:
//! - Pure-Rust Myers shortest-edit-script line diff (`diff_lines`) with common
//!   prefix/suffix trimming and a deterministic bounded fallback for huge inputs.
//! - Unified diff (`@@ -a,b +c,d @@`) formatter (`format_unified`) and
//!   side-by-side column formatter (`format_side_by_side`) with configurable
//!   context lines.
//! - Interactive hunk-staging model (`HunkStager`) supporting per-hunk
//!   staging/unstaging and clean staged-buffer reconstruction.

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write;

/// Default maximum edit distance `D` explored by Myers before falling back to
/// the linear bounded diff to keep latency and memory strictly bounded.
pub const DEFAULT_MAX_MYERS_D: usize = 2048;

/// A single line-level edit operation borrowing from the input slices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditOp<'a> {
    Equal(&'a str),
    Delete(&'a str),
    Insert(&'a str),
}

/// Owned counterpart of `EditOp` used by `HunkStager` so interactive UI state
/// can outlive temporary file slices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnedEditOp {
    Equal(String),
    Delete(String),
    Insert(String),
}

impl<'a> From<EditOp<'a>> for OwnedEditOp {
    fn from(op: EditOp<'a>) -> Self {
        match op {
            EditOp::Equal(s) => OwnedEditOp::Equal(String::from(s)),
            EditOp::Delete(s) => OwnedEditOp::Delete(String::from(s)),
            EditOp::Insert(s) => OwnedEditOp::Insert(String::from(s)),
        }
    }
}

/// A grouped diff hunk with both 1-based unified-diff header coordinates and
/// 0-based slice indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffHunk<'a> {
    /// 1-based start line in `old` (or 0-based anchor when `old_count == 0`).
    pub old_start: usize,
    pub old_count: usize,
    /// 1-based start line in `new` (or 0-based anchor when `new_count == 0`).
    pub new_start: usize,
    pub new_count: usize,
    /// 0-based start index in `old`.
    pub old_start_idx: usize,
    /// 0-based start index in `new`.
    pub new_start_idx: usize,
    pub ops: Vec<EditOp<'a>>,
}

/// Computes the shortest edit script between `old` and `new` using Myers'
/// O(ND) algorithm with `DEFAULT_MAX_MYERS_D` as the edit-distance bound.
pub fn diff_lines<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<EditOp<'a>> {
    diff_lines_with_limit(old, new, DEFAULT_MAX_MYERS_D)
}

/// Computes a line diff using Myers' O(ND) algorithm up to `max_d` edits.
///
/// If the shortest edit distance exceeds `max_d`, falls back deterministically
/// to emitting deletes then inserts for the unmatched middle region so time
/// and memory remain strictly bounded on huge inputs.
pub fn diff_lines_with_limit<'a>(
    old: &[&'a str],
    new: &[&'a str],
    max_d: usize,
) -> Vec<EditOp<'a>> {
    let mut prefix = 0usize;
    let min_len = old.len().min(new.len());
    while prefix < min_len && old[prefix] == new[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < (old.len() - prefix).min(new.len() - prefix)
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let a = &old[prefix..old.len() - suffix];
    let b = &new[prefix..new.len() - suffix];

    let mut result = Vec::with_capacity(old.len().max(new.len()));
    for &line in &old[..prefix] {
        result.push(EditOp::Equal(line));
    }

    if a.is_empty() {
        for &line in b {
            result.push(EditOp::Insert(line));
        }
    } else if b.is_empty() {
        for &line in a {
            result.push(EditOp::Delete(line));
        }
    } else if let Some(mid) = myers_ses(a, b, max_d) {
        result.extend(mid);
    } else {
        // Bounded fallback for huge inputs whose edit distance exceeds max_d.
        for &line in a {
            result.push(EditOp::Delete(line));
        }
        for &line in b {
            result.push(EditOp::Insert(line));
        }
    }

    for &line in &old[old.len() - suffix..] {
        result.push(EditOp::Equal(line));
    }
    result
}

/// Core Myers O(ND) forward search + O(D^2) compact-trace backtrack.
/// Returns `None` if no edit script of length `<= max_d` exists.
fn myers_ses<'a>(a: &[&'a str], b: &[&'a str], max_d: usize) -> Option<Vec<EditOp<'a>>> {
    let n = a.len();
    let m = b.len();
    let limit = max_d.min(n + m);
    let offset = limit as isize;

    let mut v = vec![0usize; 2 * limit + 1];
    // trace[d] stores the compact slice of `v` for k in -d..=d after step d.
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let mut found_d: Option<usize> = None;

    'outer: for d in 0..=limit {
        let d_isize = d as isize;
        let mut k = -d_isize;
        while k <= d_isize {
            let ki = (k + offset) as usize;
            let mut x = if d == 0 {
                0
            } else if k == -d_isize || (k != d_isize && v[ki - 1] < v[ki + 1]) {
                v[ki + 1]
            } else {
                v[ki - 1] + 1
            };
            let mut y = (x as isize - k) as usize;

            while x < n && y < m && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            v[ki] = x;

            if x >= n && y >= m {
                trace.push(v[(limit - d)..=(limit + d)].to_vec());
                found_d = Some(d);
                break 'outer;
            }
            k += 2;
        }
        trace.push(v[(limit - d)..=(limit + d)].to_vec());
    }

    let final_d = found_d?;
    let mut rev_ops: Vec<EditOp<'a>> = Vec::with_capacity(n + m);
    let mut x = n;
    let mut y = m;

    for d in (1..=final_d).rev() {
        let v_prev = &trace[d - 1];
        let prev_offset = (d - 1) as isize;
        let k = x as isize - y as isize;
        let d_isize = d as isize;

        let prev_k = if k == -d_isize
            || (k != d_isize
                && v_prev[(k - 1 + prev_offset) as usize]
                    < v_prev[(k + 1 + prev_offset) as usize])
        {
            k + 1
        } else {
            k - 1
        };

        let prev_x = v_prev[(prev_k + prev_offset) as usize];
        let prev_y = (prev_x as isize - prev_k) as usize;

        while x > prev_x && y > prev_y {
            rev_ops.push(EditOp::Equal(a[x - 1]));
            x -= 1;
            y -= 1;
        }

        if x == prev_x {
            rev_ops.push(EditOp::Insert(b[prev_y]));
        } else {
            rev_ops.push(EditOp::Delete(a[prev_x]));
        }
        x = prev_x;
        y = prev_y;
    }

    while x > 0 && y > 0 {
        rev_ops.push(EditOp::Equal(a[x - 1]));
        x -= 1;
        y -= 1;
    }

    rev_ops.reverse();
    Some(rev_ops)
}

/// Groups a flat edit script into hunks with `context` surrounding unchanged lines,
/// merging adjacent hunks whose context windows overlap or touch.
pub fn build_hunks<'a>(ops: &[EditOp<'a>], context: usize) -> Vec<DiffHunk<'a>> {
    if ops.is_empty() {
        return Vec::new();
    }

    // Precompute (old_idx, new_idx) before each op.
    let mut coords: Vec<(usize, usize)> = Vec::with_capacity(ops.len());
    let mut old_i = 0usize;
    let mut new_i = 0usize;
    for op in ops {
        coords.push((old_i, new_i));
        match op {
            EditOp::Equal(_) => {
                old_i += 1;
                new_i += 1;
            }
            EditOp::Delete(_) => {
                old_i += 1;
            }
            EditOp::Insert(_) => {
                new_i += 1;
            }
        }
    }

    // Collect merged [start..end) ranges in `ops`.
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (idx, op) in ops.iter().enumerate() {
        if matches!(op, EditOp::Equal(_)) {
            continue;
        }
        let win_start = idx.saturating_sub(context);
        let win_end = (idx + 1 + context).min(ops.len());
        if let Some(last) = ranges.last_mut() {
            if win_start <= last.1 {
                if win_end > last.1 {
                    last.1 = win_end;
                }
                continue;
            }
        }
        ranges.push((win_start, win_end));
    }

    let mut hunks = Vec::with_capacity(ranges.len());
    for (s, e) in ranges {
        let (old_start_idx, new_start_idx) = coords[s];
        let slice = &ops[s..e];
        let mut old_count = 0usize;
        let mut new_count = 0usize;
        for op in slice {
            match op {
                EditOp::Equal(_) => {
                    old_count += 1;
                    new_count += 1;
                }
                EditOp::Delete(_) => old_count += 1,
                EditOp::Insert(_) => new_count += 1,
            }
        }
        let old_start = if old_count == 0 {
            old_start_idx
        } else {
            old_start_idx + 1
        };
        let new_start = if new_count == 0 {
            new_start_idx
        } else {
            new_start_idx + 1
        };
        hunks.push(DiffHunk {
            old_start,
            old_count,
            new_start,
            new_count,
            old_start_idx,
            new_start_idx,
            ops: slice.to_vec(),
        });
    }

    hunks
}

/// Formats a git-style unified diff (`---`, `+++`, `@@ -a,b +c,d @@`) with
/// `context` lines of surrounding context. Returns an empty string if identical.
pub fn format_unified(
    old_label: &str,
    new_label: &str,
    old: &[&str],
    new: &[&str],
    context: usize,
) -> String {
    let ops = diff_lines(old, new);
    let hunks = build_hunks(&ops, context);
    if hunks.is_empty() {
        return String::new();
    }

    let mut out = String::new();
    let _ = writeln!(out, "--- {}", old_label);
    let _ = writeln!(out, "+++ {}", new_label);

    for hunk in &hunks {
        let _ = writeln!(
            out,
            "@@ -{},{} +{},{} @@",
            hunk.old_start, hunk.old_count, hunk.new_start, hunk.new_count
        );
        for op in &hunk.ops {
            match op {
                EditOp::Equal(line) => {
                    let _ = writeln!(out, " {}", line);
                }
                EditOp::Delete(line) => {
                    let _ = writeln!(out, "-{}", line);
                }
                EditOp::Insert(line) => {
                    let _ = writeln!(out, "+{}", line);
                }
            }
        }
    }
    out
}

/// Formats a side-by-side column diff suitable for Spindle's terminal surface.
///
/// Each column has width `col_width.max(12)` including a 4-char line number
/// prefix, separated by a 3-char gutter (`   `, ` | `, ` < `, or ` > `).
/// Returns an empty string if `old` and `new` are identical.
pub fn format_side_by_side(
    old: &[&str],
    new: &[&str],
    context: usize,
    col_width: usize,
) -> String {
    let ops = diff_lines(old, new);
    let hunks = build_hunks(&ops, context);
    if hunks.is_empty() {
        return String::new();
    }

    let col_w = col_width.max(12);
    // Prefix is "1234 " (5 chars), remainder is text width.
    let text_w = col_w.saturating_sub(5);
    let mut out = String::new();

    for hunk in &hunks {
        let _ = writeln!(
            out,
            "@@ -{},{} +{},{} @@",
            hunk.old_start, hunk.old_count, hunk.new_start, hunk.new_count
        );

        let mut old_ln = hunk.old_start_idx + 1;
        let mut new_ln = hunk.new_start_idx + 1;
        let mut i = 0usize;

        while i < hunk.ops.len() {
            match hunk.ops[i] {
                EditOp::Equal(line) => {
                    let left = format_sbs_cell(Some(old_ln), line, text_w);
                    let right = format_sbs_cell(Some(new_ln), line, text_w);
                    let _ = writeln!(out, "{}   {}", left, right);
                    old_ln += 1;
                    new_ln += 1;
                    i += 1;
                }
                EditOp::Delete(_) | EditOp::Insert(_) => {
                    // Collect contiguous delete/insert block and pair them row-by-row.
                    let mut dels: Vec<&str> = Vec::new();
                    let mut ins: Vec<&str> = Vec::new();
                    while i < hunk.ops.len() {
                        match hunk.ops[i] {
                            EditOp::Delete(s) => {
                                dels.push(s);
                                i += 1;
                            }
                            EditOp::Insert(s) => {
                                ins.push(s);
                                i += 1;
                            }
                            EditOp::Equal(_) => break,
                        }
                    }
                    let rows = dels.len().max(ins.len());
                    for r in 0..rows {
                        let d = dels.get(r).copied();
                        let n = ins.get(r).copied();
                        let (left, marker, right) = match (d, n) {
                            (Some(dl), Some(nl)) => {
                                let l = format_sbs_cell(Some(old_ln), dl, text_w);
                                let r_cell = format_sbs_cell(Some(new_ln), nl, text_w);
                                old_ln += 1;
                                new_ln += 1;
                                (l, '|', r_cell)
                            }
                            (Some(dl), None) => {
                                let l = format_sbs_cell(Some(old_ln), dl, text_w);
                                let r_cell = format_sbs_cell(None, "", text_w);
                                old_ln += 1;
                                (l, '<', r_cell)
                            }
                            (None, Some(nl)) => {
                                let l = format_sbs_cell(None, "", text_w);
                                let r_cell = format_sbs_cell(Some(new_ln), nl, text_w);
                                new_ln += 1;
                                (l, '>', r_cell)
                            }
                            (None, None) => unreachable!(),
                        };
                        let _ = writeln!(out, "{} {} {}", left, marker, right);
                    }
                }
            }
        }
    }

    out
}

fn format_sbs_cell(line_no: Option<usize>, text: &str, text_w: usize) -> String {
    let mut out = String::with_capacity(5 + text_w);
    match line_no {
        Some(n) => {
            let _ = write!(out, "{:>4} ", n);
        }
        None => {
            out.push_str("     ");
        }
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= text_w {
        for ch in chars {
            out.push(ch);
        }
        for _ in 0..(text_w - text.chars().count()) {
            out.push(' ');
        }
    } else if text_w > 0 {
        for ch in chars.into_iter().take(text_w - 1) {
            out.push(ch);
        }
        out.push('~');
    }
    out
}

/// Owned hunk entry managed by `HunkStager`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedHunk {
    pub id: usize,
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub old_start_idx: usize,
    pub new_start_idx: usize,
    pub ops: Vec<OwnedEditOp>,
    pub staged: bool,
}

impl StagedHunk {
    /// Renders this hunk's header with its current staging badge (`[STAGED]` / `[      ]`).
    pub fn header_line(&self) -> String {
        let badge = if self.staged { "[STAGED]" } else { "[      ]" };
        format!(
            "{} #{} @@ -{},{} +{},{} @@",
            badge, self.id, self.old_start, self.old_count, self.new_start, self.new_count
        )
    }
}

/// Interactive hunk-staging state machine (like `git add -p`).
///
/// Tracks the base file lines and every diff hunk with an independent `staged`
/// boolean, allowing the user to navigate hunks, toggle individual hunks, and
/// reconstruct the exact staged file buffer at any time.
#[derive(Clone, Debug)]
pub struct HunkStager {
    old_lines: Vec<String>,
    hunks: Vec<StagedHunk>,
    cursor: usize,
}

impl HunkStager {
    /// Builds a `HunkStager` from slices of old and new lines. All hunks start unstaged.
    pub fn new(old: &[&str], new: &[&str], context: usize) -> Self {
        let ops = diff_lines(old, new);
        let raw_hunks = build_hunks(&ops, context);
        let hunks = raw_hunks
            .into_iter()
            .enumerate()
            .map(|(id, h)| StagedHunk {
                id,
                old_start: h.old_start,
                old_count: h.old_count,
                new_start: h.new_start,
                new_count: h.new_count,
                old_start_idx: h.old_start_idx,
                new_start_idx: h.new_start_idx,
                ops: h.ops.into_iter().map(OwnedEditOp::from).collect(),
                staged: false,
            })
            .collect();

        Self {
            old_lines: old.iter().map(|&s| String::from(s)).collect(),
            hunks,
            cursor: 0,
        }
    }

    /// Convenience constructor from full multi-line text strings.
    pub fn from_text(old: &str, new: &str, context: usize) -> Self {
        let old_lines: Vec<&str> = old.lines().collect();
        let new_lines: Vec<&str> = new.lines().collect();
        Self::new(&old_lines, &new_lines, context)
    }

    pub fn hunk_count(&self) -> usize {
        self.hunks.len()
    }

    pub fn hunks(&self) -> &[StagedHunk] {
        &self.hunks
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Moves the interactive cursor to the next hunk (clamped).
    pub fn next_hunk(&mut self) -> Option<usize> {
        if self.hunks.is_empty() {
            return None;
        }
        if self.cursor + 1 < self.hunks.len() {
            self.cursor += 1;
        }
        Some(self.cursor)
    }

    /// Moves the interactive cursor to the previous hunk (clamped).
    pub fn prev_hunk(&mut self) -> Option<usize> {
        if self.hunks.is_empty() {
            return None;
        }
        self.cursor = self.cursor.saturating_sub(1);
        Some(self.cursor)
    }

    /// Explicitly sets a hunk's staged flag. Returns `false` if out of bounds.
    pub fn set_staged(&mut self, hunk_idx: usize, staged: bool) -> bool {
        if let Some(h) = self.hunks.get_mut(hunk_idx) {
            h.staged = staged;
            true
        } else {
            false
        }
    }

    /// Toggles the staged state of `hunk_idx` and returns the new state.
    pub fn toggle_hunk(&mut self, hunk_idx: usize) -> Option<bool> {
        let h = self.hunks.get_mut(hunk_idx)?;
        h.staged = !h.staged;
        Some(h.staged)
    }

    /// Toggles the staged state of the hunk at the current cursor.
    pub fn toggle_current(&mut self) -> Option<bool> {
        self.toggle_hunk(self.cursor)
    }

    /// Stages every hunk.
    pub fn stage_all(&mut self) {
        for h in &mut self.hunks {
            h.staged = true;
        }
    }

    /// Unstages every hunk.
    pub fn unstage_all(&mut self) {
        for h in &mut self.hunks {
            h.staged = false;
        }
    }

    /// Returns the number of currently staged hunks.
    pub fn staged_count(&self) -> usize {
        self.hunks.iter().filter(|h| h.staged).count()
    }

    /// Reconstructs the resulting staged file as a vector of lines.
    ///
    /// - When no hunks are staged, equals the original `old` lines.
    /// - When all hunks are staged, equals the `new` lines.
    /// - When a subset of hunks is staged, applies only the staged hunks cleanly.
    pub fn reconstruct_staged_lines(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.old_lines.len());
        let mut old_pos = 0usize;

        for hunk in &self.hunks {
            // Emit untouched base lines preceding this hunk.
            if hunk.old_start_idx > old_pos {
                let end = hunk.old_start_idx.min(self.old_lines.len());
                out.extend_from_slice(&self.old_lines[old_pos..end]);
            }

            if hunk.staged {
                for op in &hunk.ops {
                    match op {
                        OwnedEditOp::Equal(s) | OwnedEditOp::Insert(s) => out.push(s.clone()),
                        OwnedEditOp::Delete(_) => {}
                    }
                }
            } else {
                for op in &hunk.ops {
                    match op {
                        OwnedEditOp::Equal(s) | OwnedEditOp::Delete(s) => out.push(s.clone()),
                        OwnedEditOp::Insert(_) => {}
                    }
                }
            }

            old_pos = hunk.old_start_idx + hunk.old_count;
        }

        if old_pos < self.old_lines.len() {
            out.extend_from_slice(&self.old_lines[old_pos..]);
        }

        out
    }

    /// Reconstructs the staged file buffer joined with `'\n'`.
    pub fn reconstruct_staged_buffer(&self) -> String {
        self.reconstruct_staged_lines().join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_ops<'a>(ops: &[EditOp<'a>]) -> (Vec<&'a str>, Vec<&'a str>) {
        let mut old_reconstructed = Vec::new();
        let mut new_reconstructed = Vec::new();
        for &op in ops {
            match op {
                EditOp::Equal(s) => {
                    old_reconstructed.push(s);
                    new_reconstructed.push(s);
                }
                EditOp::Delete(s) => old_reconstructed.push(s),
                EditOp::Insert(s) => new_reconstructed.push(s),
            }
        }
        (old_reconstructed, new_reconstructed)
    }

    fn edit_distance(ops: &[EditOp<'_>]) -> usize {
        ops.iter()
            .filter(|op| !matches!(op, EditOp::Equal(_)))
            .count()
    }

    #[test]
    fn myers_optimal_on_insertions_deletions_and_modifications() {
        // Classic Myers example: ABCABBA -> CBABAC (optimal edit distance = 5)
        let old = ["A", "B", "C", "A", "B", "B", "A"];
        let new = ["C", "B", "A", "B", "A", "C"];
        let ops = diff_lines(&old, &new);
        let (rec_old, rec_new) = apply_ops(&ops);
        assert_eq!(rec_old, old);
        assert_eq!(rec_new, new);
        assert_eq!(edit_distance(&ops), 5, "Myers must find shortest edit script");

        // Pure insertions
        let ops_ins = diff_lines(&["a", "d"], &["a", "b", "c", "d"]);
        assert_eq!(
            ops_ins,
            vec![
                EditOp::Equal("a"),
                EditOp::Insert("b"),
                EditOp::Insert("c"),
                EditOp::Equal("d"),
            ]
        );

        // Pure deletions
        let ops_del = diff_lines(&["a", "b", "c", "d"], &["a", "d"]);
        assert_eq!(
            ops_del,
            vec![
                EditOp::Equal("a"),
                EditOp::Delete("b"),
                EditOp::Delete("c"),
                EditOp::Equal("d"),
            ]
        );

        // Modification in the middle
        let ops_mod = diff_lines(&["fn a()", "  x = 1", "}"], &["fn a()", "  x = 2", "}"]);
        assert_eq!(edit_distance(&ops_mod), 2);
        let (ro, rn) = apply_ops(&ops_mod);
        assert_eq!(ro, ["fn a()", "  x = 1", "}"]);
        assert_eq!(rn, ["fn a()", "  x = 2", "}"]);
    }

    #[test]
    fn bounded_fallback_preserves_correctness_on_low_limit() {
        let old = ["hdr", "a1", "a2", "a3", "a4", "a5", "ftr"];
        let new = ["hdr", "b1", "b2", "b3", "b4", "b5", "ftr"];
        // True edit distance is 10; limit = 2 forces bounded fallback.
        let ops = diff_lines_with_limit(&old, &new, 2);
        let (rec_old, rec_new) = apply_ops(&ops);
        assert_eq!(rec_old, old);
        assert_eq!(rec_new, new);
        // Prefix & suffix are still preserved as Equal even in fallback.
        assert_eq!(ops.first(), Some(&EditOp::Equal("hdr")));
        assert_eq!(ops.last(), Some(&EditOp::Equal("ftr")));
    }

    #[test]
    fn unified_diff_formatting_and_context_merging() {
        let old = ["l1", "l2", "l3", "l4", "l5", "l6", "l7", "l8"];
        let new = ["l1", "L2", "l3", "l4", "l5", "l6", "L7", "l8"];

        // Context = 1 produces two separate hunks.
        let u1 = format_unified("a/file.rs", "b/file.rs", &old, &new, 1);
        assert!(u1.contains("--- a/file.rs\n+++ b/file.rs\n"));
        assert!(u1.contains("@@ -1,3 +1,3 @@\n l1\n-l2\n+L2\n l3\n"));
        assert!(u1.contains("@@ -6,3 +6,3 @@\n l6\n-l7\n+L7\n l8\n"));

        // Context = 3 merges both into a single hunk covering all 8 lines.
        let u3 = format_unified("a/file.rs", "b/file.rs", &old, &new, 3);
        assert_eq!(u3.matches("@@ ").count(), 1);
        assert!(u3.contains("@@ -1,8 +1,8 @@"));

        // Identical files produce empty unified diff.
        assert!(format_unified("a", "b", &old, &old, 3).is_empty());
    }

    #[test]
    fn side_by_side_formatting_shows_modifications_deletions_and_insertions() {
        let old = ["keep", "old_line", "deleted", "tail"];
        let new = ["keep", "new_line", "tail", "added"];

        let sbs = format_side_by_side(&old, &new, 1, 20);
        assert!(sbs.contains("@@ -1,4 +1,4 @@"));
        // Modified line uses '|'
        assert!(sbs.contains("old_line") && sbs.contains(" | ") && sbs.contains("new_line"));
        // Pure deletion uses '<'
        assert!(sbs.contains("deleted") && sbs.contains(" < "));
        // Pure insertion uses '>'
        assert!(sbs.contains(" > ") && sbs.contains("added"));
    }

    #[test]
    fn hunk_stager_selective_staging_reconstructs_cleanly() {
        let old = [
            "line 1", "line 2", "line 3", "line 4", "line 5", "line 6", "line 7", "line 8",
            "line 9", "line 10",
        ];
        let new = [
            "line 1",
            "LINE 2 MOD",
            "line 3",
            "line 4",
            "line 5",
            "line 6",
            "line 7",
            "line 8",
            "LINE 9 MOD",
            "LINE 9.5 ADDED",
            "line 10",
        ];

        let mut stager = HunkStager::new(&old, &new, 1);
        assert_eq!(stager.hunk_count(), 2);
        assert_eq!(stager.staged_count(), 0);

        // All unstaged == old
        let unstaged = stager.reconstruct_staged_lines();
        assert_eq!(unstaged, old.iter().map(|s| s.to_string()).collect::<Vec<_>>());

        // Stage only hunk 0 (via cursor)
        assert_eq!(stager.toggle_current(), Some(true));
        assert_eq!(stager.staged_count(), 1);
        assert!(stager.hunks()[0].header_line().starts_with("[STAGED]"));
        assert!(stager.hunks()[1].header_line().starts_with("[      ]"));

        let only_hunk0 = stager.reconstruct_staged_lines();
        assert_eq!(
            only_hunk0,
            vec![
                "line 1",
                "LINE 2 MOD",
                "line 3",
                "line 4",
                "line 5",
                "line 6",
                "line 7",
                "line 8",
                "line 9",
                "line 10",
            ]
        );

        // Unstage hunk 0, navigate to hunk 1 and stage only hunk 1
        assert_eq!(stager.toggle_hunk(0), Some(false));
        assert_eq!(stager.next_hunk(), Some(1));
        assert_eq!(stager.toggle_current(), Some(true));
        let only_hunk1 = stager.reconstruct_staged_lines();
        assert_eq!(
            only_hunk1,
            vec![
                "line 1",
                "line 2",
                "line 3",
                "line 4",
                "line 5",
                "line 6",
                "line 7",
                "line 8",
                "LINE 9 MOD",
                "LINE 9.5 ADDED",
                "line 10",
            ]
        );

        // Stage all == new
        stager.stage_all();
        assert_eq!(stager.staged_count(), 2);
        assert_eq!(
            stager.reconstruct_staged_buffer(),
            new.join("\n")
        );

        // Unstage all == old
        stager.unstage_all();
        assert_eq!(stager.staged_count(), 0);
        assert_eq!(
            stager.reconstruct_staged_buffer(),
            old.join("\n")
        );
    }

    #[test]
    fn hunk_stager_handles_pure_insertion_at_start_and_empty_old() {
        let mut stager = HunkStager::from_text("", "first\nsecond", 2);
        assert_eq!(stager.hunk_count(), 1);
        assert_eq!(stager.reconstruct_staged_buffer(), "");
        stager.stage_all();
        assert_eq!(stager.reconstruct_staged_buffer(), "first\nsecond");
    }
}
