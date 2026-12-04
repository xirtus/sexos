// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` stack-sample flamegraph trie for Mesh (`apps/monitor`).
//!
//! Provides:
//! - [`FlameGraph`]: prefix-trie aggregator for folded stack traces (`&[&str]`
//!   symbol slices, `&[u64]` raw instruction-pointer slices, or Brendan Gregg
//!   folded-stack text lines).
//! - Per-frame inclusive (`total_time`) and exclusive (`self_time`) accounting
//!   with recursion-safe total-time deduplication along each root-to-leaf path.
//! - Top-K hotspot extraction ([`FlameGraph::top_hotspots`] by self-time and
//!   [`FlameGraph::top_total_hotspots`] by total-time).
//! - Differential flamegraph comparison ([`FlameGraph::diff`]) producing
//!   per-stack and per-frame deltas, regressions, improvements, and folded diff
//!   text output.
//! - Deterministic folded-stack text export ([`FlameGraph::export_folded`]).

#![allow(dead_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write;

/// Per-frame self-time and total-time statistics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct FrameStats {
    /// Exclusive samples where this frame was at the top (leaf) of the stack.
    pub self_time: u64,
    /// Inclusive samples where this frame appeared anywhere on the stack
    /// (deduplicated per path so recursive frames are not double-counted).
    pub total_time: u64,
    /// Share of `self_time` relative to total graph samples in basis points (`0..=10_000`).
    pub self_bps: u32,
    /// Share of `total_time` relative to total graph samples in basis points (`0..=10_000`).
    pub total_bps: u32,
}

/// Ranked hotspot entry returned by [`FlameGraph::top_hotspots`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hotspot {
    pub frame: String,
    pub self_time: u64,
    pub total_time: u64,
    pub self_bps: u32,
    pub total_bps: u32,
}

/// Differential comparison entry for a single folded stack path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackDiff {
    pub stack: String,
    pub before: u64,
    pub after: u64,
    pub delta: i64,
}

/// Differential comparison entry for a single symbol frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameDiff {
    pub frame: String,
    pub before_self: u64,
    pub after_self: u64,
    pub delta_self: i64,
    pub before_total: u64,
    pub after_total: u64,
    pub delta_total: i64,
}

/// Result of [`FlameGraph::diff`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlameDiff {
    pub before_total: u64,
    pub after_total: u64,
    pub total_delta: i64,
    /// Per-folded-stack differences, sorted lexicographically by `stack`.
    pub stacks: Vec<StackDiff>,
    /// Per-frame self/total differences, sorted lexicographically by `frame`.
    pub frames: Vec<FrameDiff>,
}

impl FlameDiff {
    /// Top-K frame regressions (`delta_self > 0`), sorted by largest increase first.
    pub fn top_regressions(&self, k: usize) -> Vec<FrameDiff> {
        if k == 0 {
            return Vec::new();
        }
        let mut regs: Vec<FrameDiff> = self
            .frames
            .iter()
            .filter(|f| f.delta_self > 0)
            .cloned()
            .collect();
        regs.sort_by(|a, b| {
            b.delta_self
                .cmp(&a.delta_self)
                .then_with(|| b.delta_total.cmp(&a.delta_total))
                .then_with(|| a.frame.cmp(&b.frame))
        });
        regs.truncate(k);
        regs
    }

    /// Top-K frame improvements (`delta_self < 0`), sorted by largest decrease first.
    pub fn top_improvements(&self, k: usize) -> Vec<FrameDiff> {
        if k == 0 {
            return Vec::new();
        }
        let mut imps: Vec<FrameDiff> = self
            .frames
            .iter()
            .filter(|f| f.delta_self < 0)
            .cloned()
            .collect();
        imps.sort_by(|a, b| {
            a.delta_self
                .cmp(&b.delta_self)
                .then_with(|| a.delta_total.cmp(&b.delta_total))
                .then_with(|| a.frame.cmp(&b.frame))
        });
        imps.truncate(k);
        imps
    }

    /// Export differential folded-stack lines in the form:
    /// `frame1;frame2;leaf before after +delta` (or `-delta` / `0`).
    pub fn export_folded_diff(&self) -> String {
        let mut out = String::new();
        for s in &self.stacks {
            if s.delta > 0 {
                let _ = writeln!(out, "{} {} {} +{}", s.stack, s.before, s.after, s.delta);
            } else {
                let _ = writeln!(out, "{} {} {} {}", s.stack, s.before, s.after, s.delta);
            }
        }
        out
    }
}

#[derive(Clone, Debug)]
struct TrieNode {
    frame: String,
    self_samples: u64,
    total_samples: u64,
    children: BTreeMap<String, usize>,
}

impl TrieNode {
    fn new(frame: String) -> Self {
        Self {
            frame,
            self_samples: 0,
            total_samples: 0,
            children: BTreeMap::new(),
        }
    }
}

/// Prefix-trie flamegraph aggregator for stack samples.
#[derive(Clone, Debug)]
pub struct FlameGraph {
    nodes: Vec<TrieNode>,
    total_samples: u64,
}

impl Default for FlameGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl FlameGraph {
    /// Create an empty flamegraph trie.
    pub fn new() -> Self {
        Self {
            nodes: vec![TrieNode::new(String::new())],
            total_samples: 0,
        }
    }

    /// Reset the flamegraph to empty.
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.nodes.push(TrieNode::new(String::new()));
        self.total_samples = 0;
    }

    /// Total sample weight ingested across all stack traces.
    pub fn total_samples(&self) -> u64 {
        self.total_samples
    }

    /// Number of frame nodes in the trie (excluding the synthetic root).
    pub fn node_count(&self) -> usize {
        self.nodes.len().saturating_sub(1)
    }

    /// Returns `true` if no samples have been ingested.
    pub fn is_empty(&self) -> bool {
        self.total_samples == 0
    }

    /// Ingest a root-to-leaf stack trace of symbol names (`stack[0]` is root,
    /// `stack[stack.len() - 1]` is leaf) with sample count `weight`.
    pub fn ingest_frames(&mut self, stack: &[&str], weight: u64) {
        if stack.is_empty() || weight == 0 {
            return;
        }
        let mut cur = 0usize;
        self.nodes[0].total_samples = self.nodes[0].total_samples.saturating_add(weight);
        for &frame in stack {
            let next = if let Some(&idx) = self.nodes[cur].children.get(frame) {
                idx
            } else {
                let idx = self.nodes.len();
                let owned = frame.to_string();
                self.nodes.push(TrieNode::new(owned.clone()));
                self.nodes[cur].children.insert(owned, idx);
                idx
            };
            self.nodes[next].total_samples = self.nodes[next].total_samples.saturating_add(weight);
            cur = next;
        }
        self.nodes[cur].self_samples = self.nodes[cur].self_samples.saturating_add(weight);
        self.total_samples = self.total_samples.saturating_add(weight);
    }

    /// Ingest a root-to-leaf stack trace of raw instruction-pointer addresses
    /// (`&[u64]`), formatting each address as lowercase hex (`0x...`).
    pub fn ingest_addrs(&mut self, stack: &[u64], weight: u64) {
        if stack.is_empty() || weight == 0 {
            return;
        }
        let formatted: Vec<String> = stack.iter().map(|a| format!("0x{:x}", a)).collect();
        let refs: Vec<&str> = formatted.iter().map(|s| s.as_str()).collect();
        self.ingest_frames(&refs, weight);
    }

    /// Ingest a root-to-leaf stack trace of raw addresses using a caller-supplied
    /// symbolizer closure.
    pub fn ingest_addrs_with<F>(&mut self, stack: &[u64], weight: u64, mut symbolize: F)
    where
        F: FnMut(u64) -> String,
    {
        if stack.is_empty() || weight == 0 {
            return;
        }
        let formatted: Vec<String> = stack.iter().map(|&a| symbolize(a)).collect();
        let refs: Vec<&str> = formatted.iter().map(|s| s.as_str()).collect();
        self.ingest_frames(&refs, weight);
    }

    /// Parse and ingest a single Brendan Gregg folded-stack line (`a;b;c 42`).
    /// Returns `true` if the line was valid and ingested.
    pub fn ingest_folded_line(&mut self, line: &str) -> bool {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            return false;
        }
        let Some((stack_part, count_part)) = trimmed.rsplit_once(' ') else {
            return false;
        };
        let Ok(weight) = count_part.trim().parse::<u64>() else {
            return false;
        };
        if weight == 0 {
            return false;
        }
        let frames: Vec<&str> = stack_part.split(';').filter(|s| !s.is_empty()).collect();
        if frames.is_empty() {
            return false;
        }
        self.ingest_frames(&frames, weight);
        true
    }

    /// Parse and ingest multi-line folded-stack text, returning the count of
    /// valid lines ingested.
    pub fn ingest_folded_text(&mut self, text: &str) -> usize {
        let mut count = 0usize;
        for line in text.lines() {
            if self.ingest_folded_line(line) {
                count += 1;
            }
        }
        count
    }

    /// Compute self-time and recursion-safe total-time for every frame in the graph.
    pub fn frame_stats(&self) -> BTreeMap<String, FrameStats> {
        let mut map: BTreeMap<String, FrameStats> = BTreeMap::new();
        let mut ancestors: Vec<usize> = Vec::new();
        for &child_idx in self.nodes[0].children.values() {
            self.collect_frame_stats(child_idx, &mut ancestors, &mut map);
        }
        let total = self.total_samples;
        if total > 0 {
            for st in map.values_mut() {
                st.self_bps = to_bps(st.self_time, total);
                st.total_bps = to_bps(st.total_time, total);
            }
        }
        map
    }

    fn collect_frame_stats(
        &self,
        node_idx: usize,
        ancestors: &mut Vec<usize>,
        out: &mut BTreeMap<String, FrameStats>,
    ) {
        let node = &self.nodes[node_idx];
        let is_recursive = ancestors
            .iter()
            .any(|&anc| self.nodes[anc].frame == node.frame);

        let entry = out.entry(node.frame.clone()).or_default();
        entry.self_time = entry.self_time.saturating_add(node.self_samples);
        if !is_recursive {
            entry.total_time = entry.total_time.saturating_add(node.total_samples);
        }

        ancestors.push(node_idx);
        for &child_idx in node.children.values() {
            self.collect_frame_stats(child_idx, ancestors, out);
        }
        ancestors.pop();
    }

    /// Exclusive (self) sample count for `frame`.
    pub fn self_time(&self, frame: &str) -> u64 {
        self.frame_stats()
            .get(frame)
            .map_or(0, |st| st.self_time)
    }

    /// Inclusive (total) sample count for `frame`.
    pub fn total_time(&self, frame: &str) -> u64 {
        self.frame_stats()
            .get(frame)
            .map_or(0, |st| st.total_time)
    }

    /// Return the top-`k` hotspot frames ranked by **self-time** descending
    /// (ties broken by total-time descending, then frame name ascending).
    pub fn top_hotspots(&self, k: usize) -> Vec<Hotspot> {
        if k == 0 {
            return Vec::new();
        }
        let mut list = self.all_hotspots();
        list.sort_by(|a, b| {
            b.self_time
                .cmp(&a.self_time)
                .then_with(|| b.total_time.cmp(&a.total_time))
                .then_with(|| a.frame.cmp(&b.frame))
        });
        list.truncate(k);
        list
    }

    /// Return the top-`k` hotspot frames ranked by **total-time** descending
    /// (ties broken by self-time descending, then frame name ascending).
    pub fn top_total_hotspots(&self, k: usize) -> Vec<Hotspot> {
        if k == 0 {
            return Vec::new();
        }
        let mut list = self.all_hotspots();
        list.sort_by(|a, b| {
            b.total_time
                .cmp(&a.total_time)
                .then_with(|| b.self_time.cmp(&a.self_time))
                .then_with(|| a.frame.cmp(&b.frame))
        });
        list.truncate(k);
        list
    }

    fn all_hotspots(&self) -> Vec<Hotspot> {
        self.frame_stats()
            .into_iter()
            .map(|(frame, st)| Hotspot {
                frame,
                self_time: st.self_time,
                total_time: st.total_time,
                self_bps: st.self_bps,
                total_bps: st.total_bps,
            })
            .collect()
    }

    /// Return a deterministic map of folded stack paths (`a;b;c`) to leaf sample counts.
    pub fn folded_map(&self) -> BTreeMap<String, u64> {
        let mut out = BTreeMap::new();
        let mut path: Vec<&str> = Vec::new();
        for &child_idx in self.nodes[0].children.values() {
            self.collect_folded(child_idx, &mut path, &mut out);
        }
        out
    }

    fn collect_folded<'a>(
        &'a self,
        node_idx: usize,
        path: &mut Vec<&'a str>,
        out: &mut BTreeMap<String, u64>,
    ) {
        let node = &self.nodes[node_idx];
        path.push(node.frame.as_str());
        if node.self_samples > 0 {
            let key = path.join(";");
            *out.entry(key).or_insert(0) += node.self_samples;
        }
        for &child_idx in node.children.values() {
            self.collect_folded(child_idx, path, out);
        }
        path.pop();
    }

    /// Export the flamegraph in standard Brendan Gregg folded-stack text format
    /// (`root;child;leaf count\n`), deterministically sorted by stack path.
    pub fn export_folded(&self) -> String {
        let mut out = String::new();
        for (stack, count) in self.folded_map() {
            let _ = writeln!(out, "{} {}", stack, count);
        }
        out
    }

    /// Compute a differential flamegraph comparing `before` against `after`.
    pub fn diff(before: &FlameGraph, after: &FlameGraph) -> FlameDiff {
        let before_stacks = before.folded_map();
        let after_stacks = after.folded_map();

        let mut all_stack_keys: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
        for (k, &v) in &before_stacks {
            all_stack_keys.entry(k.as_str()).or_insert((0, 0)).0 = v;
        }
        for (k, &v) in &after_stacks {
            all_stack_keys.entry(k.as_str()).or_insert((0, 0)).1 = v;
        }

        let stacks: Vec<StackDiff> = all_stack_keys
            .into_iter()
            .map(|(k, (b, a))| StackDiff {
                stack: k.to_string(),
                before: b,
                after: a,
                delta: signed_delta(b, a),
            })
            .collect();

        let before_frames = before.frame_stats();
        let after_frames = after.frame_stats();

        let mut all_frame_keys: BTreeMap<&str, (FrameStats, FrameStats)> = BTreeMap::new();
        for (k, &st) in &before_frames {
            all_frame_keys
                .entry(k.as_str())
                .or_insert((FrameStats::default(), FrameStats::default()))
                .0 = st;
        }
        for (k, &st) in &after_frames {
            all_frame_keys
                .entry(k.as_str())
                .or_insert((FrameStats::default(), FrameStats::default()))
                .1 = st;
        }

        let frames: Vec<FrameDiff> = all_frame_keys
            .into_iter()
            .map(|(k, (b, a))| FrameDiff {
                frame: k.to_string(),
                before_self: b.self_time,
                after_self: a.self_time,
                delta_self: signed_delta(b.self_time, a.self_time),
                before_total: b.total_time,
                after_total: a.total_time,
                delta_total: signed_delta(b.total_time, a.total_time),
            })
            .collect();

        FlameDiff {
            before_total: before.total_samples,
            after_total: after.total_samples,
            total_delta: signed_delta(before.total_samples, after.total_samples),
            stacks,
            frames,
        }
    }
}

fn to_bps(part: u64, total: u64) -> u32 {
    if total == 0 {
        0
    } else {
        ((part.min(total) as u128 * 10_000) / total as u128) as u32
    }
}

fn signed_delta(before: u64, after: u64) -> i64 {
    if after >= before {
        (after - before).min(i64::MAX as u64) as i64
    } else {
        -((before - after).min(i64::MAX as u64) as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flamegraph_aggregation_self_total_and_folded_export() {
        let mut fg = FlameGraph::new();
        assert!(fg.is_empty());

        fg.ingest_frames(&["main", "render", "rasterize"], 50);
        fg.ingest_frames(&["main", "render", "composite"], 30);
        fg.ingest_frames(&["main", "ipc_poll"], 20);
        // Empty stack / zero weight are no-ops.
        fg.ingest_frames(&[], 10);
        fg.ingest_frames(&["main"], 0);

        assert_eq!(fg.total_samples(), 100);
        assert_eq!(fg.node_count(), 5);

        let stats = fg.frame_stats();
        assert_eq!(stats["main"].self_time, 0);
        assert_eq!(stats["main"].total_time, 100);
        assert_eq!(stats["main"].total_bps, 10_000);

        assert_eq!(stats["render"].self_time, 0);
        assert_eq!(stats["render"].total_time, 80);
        assert_eq!(stats["render"].total_bps, 8_000);

        assert_eq!(stats["rasterize"].self_time, 50);
        assert_eq!(stats["rasterize"].total_time, 50);
        assert_eq!(stats["rasterize"].self_bps, 5_000);

        assert_eq!(stats["composite"].self_time, 30);
        assert_eq!(stats["ipc_poll"].self_time, 20);

        let folded = fg.export_folded();
        assert_eq!(
            folded,
            "main;ipc_poll 20\nmain;render;composite 30\nmain;render;rasterize 50\n"
        );

        // Round-trip via ingest_folded_text.
        let mut fg2 = FlameGraph::new();
        assert_eq!(fg2.ingest_folded_text(&folded), 3);
        assert_eq!(fg2.export_folded(), folded);
        assert_eq!(fg2.total_samples(), 100);
    }

    #[test]
    fn flamegraph_u64_addr_ingestion_and_recursion_safe_total_time() {
        let mut fg = FlameGraph::new();
        fg.ingest_addrs(&[0x1000, 0x2000, 0x2000, 0x3000], 15);
        fg.ingest_addrs(&[0x1000, 0x2000], 5);

        assert_eq!(fg.total_samples(), 20);
        // 0x2000 appears twice in the first stack; total_time must not double-count.
        assert_eq!(fg.total_time("0x2000"), 20);
        assert_eq!(fg.self_time("0x2000"), 5);
        assert_eq!(fg.self_time("0x3000"), 15);
        assert_eq!(fg.total_time("0x3000"), 15);
        assert_eq!(
            fg.export_folded(),
            "0x1000;0x2000 5\n0x1000;0x2000;0x2000;0x3000 15\n"
        );
    }

    #[test]
    fn top_k_hotspots_ranking_and_tie_breaking() {
        let mut fg = FlameGraph::new();
        fg.ingest_frames(&["root", "alpha"], 40);
        fg.ingest_frames(&["root", "beta"], 40);
        fg.ingest_frames(&["root", "gamma"], 15);
        fg.ingest_frames(&["root", "delta"], 5);

        let top2 = fg.top_hotspots(2);
        assert_eq!(top2.len(), 2);
        assert_eq!(top2[0].frame, "alpha");
        assert_eq!(top2[0].self_time, 40);
        assert_eq!(top2[1].frame, "beta");
        assert_eq!(top2[1].self_time, 40);

        let top_total = fg.top_total_hotspots(2);
        assert_eq!(top_total[0].frame, "root");
        assert_eq!(top_total[0].total_time, 100);
        assert_eq!(top_total[1].frame, "alpha");

        assert!(fg.top_hotspots(0).is_empty());
    }

    #[test]
    fn differential_flamegraph_regressions_improvements_and_export() {
        let mut before = FlameGraph::new();
        before.ingest_frames(&["main", "parse"], 60);
        before.ingest_frames(&["main", "layout"], 30);
        before.ingest_frames(&["main", "old_pass"], 10);

        let mut after = FlameGraph::new();
        after.ingest_frames(&["main", "parse"], 25); // -35 (improvement)
        after.ingest_frames(&["main", "layout"], 75); // +45 (regression)
        after.ingest_frames(&["main", "new_pass"], 20); // +20 (new regression)

        let diff = FlameGraph::diff(&before, &after);
        assert_eq!(diff.before_total, 100);
        assert_eq!(diff.after_total, 120);
        assert_eq!(diff.total_delta, 20);

        let regs = diff.top_regressions(2);
        assert_eq!(regs.len(), 2);
        assert_eq!(regs[0].frame, "layout");
        assert_eq!(regs[0].delta_self, 45);
        assert_eq!(regs[1].frame, "new_pass");
        assert_eq!(regs[1].delta_self, 20);

        let imps = diff.top_improvements(2);
        assert_eq!(imps.len(), 2);
        assert_eq!(imps[0].frame, "parse");
        assert_eq!(imps[0].delta_self, -35);
        assert_eq!(imps[1].frame, "old_pass");
        assert_eq!(imps[1].delta_self, -10);

        let text = diff.export_folded_diff();
        assert_eq!(
            text,
            "main;layout 30 75 +45\n\
             main;new_pass 0 20 +20\n\
             main;old_pass 10 0 -10\n\
             main;parse 60 25 -35\n"
        );
    }
}
