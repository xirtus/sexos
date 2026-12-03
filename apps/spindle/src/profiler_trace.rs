// SPDX-License-Identifier: GPL-3.0-only
//! Pipeline & command execution profiler for Spindle.
//!
//! Records per-stage start/end timestamps, bytes and rows processed, and peak
//! heap watermarks; computes bottleneck stage share and throughput (rows/s and
//! MB/s using pure integer arithmetic for soft-float `#![no_std]` targets);
//! and renders compact ASCII bar and waterfall summaries for Spindle's
//! terminal surface.

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

const NS_PER_SEC: u128 = 1_000_000_000;

/// Recorded execution span for a single pipeline or command stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageSpan {
    pub name: String,
    pub start_ns: u64,
    pub end_ns: u64,
    pub bytes_processed: u64,
    pub rows_processed: u64,
    pub peak_heap_bytes: u64,
    pub closed: bool,
}

impl StageSpan {
    /// Elapsed wall duration of this stage in nanoseconds (0 if still open).
    pub fn duration_ns(&self) -> u64 {
        if self.closed {
            self.end_ns.saturating_sub(self.start_ns)
        } else {
            0
        }
    }

    /// Throughput in rows per second (0 if duration is 0).
    pub fn rows_per_sec(&self) -> u64 {
        calc_rows_per_sec(self.rows_processed, self.duration_ns())
    }

    /// Throughput in decimal MB/s as `(whole, tenths)` without floating point.
    ///
    /// Uses `1 MB = 1_000_000 bytes`. Returns `(0, 0)` if duration is 0.
    pub fn mb_per_sec_tenths(&self) -> (u64, u64) {
        calc_mb_per_sec_tenths(self.bytes_processed, self.duration_ns())
    }
}

/// Identifies the dominant (bottleneck) stage in a trace session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BottleneckSummary {
    pub stage_index: usize,
    pub stage_name: String,
    pub duration_ns: u64,
    /// Share of total stage duration in basis points (`0..=10_000`, where `10_000 = 100.0%`).
    pub share_bps: u32,
}

impl BottleneckSummary {
    /// Returns the bottleneck share as `(whole_pct, tenths_pct)`.
    pub fn share_pct_tenths(&self) -> (u64, u64) {
        bps_to_pct_tenths(self.share_bps)
    }
}

/// Aggregate metrics for a completed or in-progress `TraceSession`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceSummary {
    pub label: String,
    pub wall_duration_ns: u64,
    pub total_stage_ns: u64,
    pub total_bytes: u64,
    pub total_rows: u64,
    pub peak_heap_bytes: u64,
    pub bottleneck: Option<BottleneckSummary>,
    pub throughput_rows_per_sec: u64,
    pub throughput_mb_per_sec_tenths: (u64, u64),
}

/// Profiler session tracking ordered stages of a command or pipeline.
#[derive(Clone, Debug)]
pub struct TraceSession {
    label: String,
    spans: Vec<StageSpan>,
    session_peak_heap_bytes: u64,
}

impl TraceSession {
    /// Creates a new empty trace session with the given command/pipeline label.
    pub fn new(label: &str) -> Self {
        Self {
            label: String::from(label),
            spans: Vec::new(),
            session_peak_heap_bytes: 0,
        }
    }

    /// Returns the session label.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns all recorded stage spans.
    pub fn spans(&self) -> &[StageSpan] {
        &self.spans
    }

    /// Updates the session-wide peak heap watermark.
    pub fn update_heap_watermark(&mut self, heap_bytes: u64) {
        if heap_bytes > self.session_peak_heap_bytes {
            self.session_peak_heap_bytes = heap_bytes;
        }
    }

    /// Starts a new stage span at `start_ns` and returns its handle index.
    pub fn begin_stage(&mut self, name: &str, start_ns: u64) -> usize {
        let id = self.spans.len();
        self.spans.push(StageSpan {
            name: String::from(name),
            start_ns,
            end_ns: start_ns,
            bytes_processed: 0,
            rows_processed: 0,
            peak_heap_bytes: 0,
            closed: false,
        });
        id
    }

    /// Accumulates bytes/rows processed and updates peak heap watermark on an existing stage.
    pub fn record_stage_metrics(
        &mut self,
        id: usize,
        bytes: u64,
        rows: u64,
        heap_watermark_bytes: u64,
    ) {
        if let Some(span) = self.spans.get_mut(id) {
            span.bytes_processed = span.bytes_processed.saturating_add(bytes);
            span.rows_processed = span.rows_processed.saturating_add(rows);
            if heap_watermark_bytes > span.peak_heap_bytes {
                span.peak_heap_bytes = heap_watermark_bytes;
            }
        }
        self.update_heap_watermark(heap_watermark_bytes);
    }

    /// Completes a previously started stage at `end_ns`, accumulating any final metrics.
    pub fn end_stage(
        &mut self,
        id: usize,
        end_ns: u64,
        bytes: u64,
        rows: u64,
        heap_watermark_bytes: u64,
    ) {
        if let Some(span) = self.spans.get_mut(id) {
            span.end_ns = end_ns.max(span.start_ns);
            span.bytes_processed = span.bytes_processed.saturating_add(bytes);
            span.rows_processed = span.rows_processed.saturating_add(rows);
            if heap_watermark_bytes > span.peak_heap_bytes {
                span.peak_heap_bytes = heap_watermark_bytes;
            }
            span.closed = true;
        }
        self.update_heap_watermark(heap_watermark_bytes);
    }

    /// Convenience helper to record a completed stage in one call.
    pub fn record_completed_stage(
        &mut self,
        name: &str,
        start_ns: u64,
        end_ns: u64,
        bytes: u64,
        rows: u64,
        peak_heap_bytes: u64,
    ) -> usize {
        let id = self.begin_stage(name, start_ns);
        self.end_stage(id, end_ns, bytes, rows, peak_heap_bytes);
        id
    }

    /// Total sum of all closed stage durations in nanoseconds.
    pub fn total_stage_ns(&self) -> u64 {
        self.spans
            .iter()
            .filter(|s| s.closed)
            .fold(0u64, |acc, s| acc.saturating_add(s.duration_ns()))
    }

    /// Wall-clock bounds `(min_start_ns, max_end_ns)` across all closed spans.
    pub fn wall_bounds_ns(&self) -> Option<(u64, u64)> {
        let mut min_start = u64::MAX;
        let mut max_end = 0u64;
        let mut any = false;
        for s in self.spans.iter().filter(|s| s.closed) {
            any = true;
            if s.start_ns < min_start {
                min_start = s.start_ns;
            }
            if s.end_ns > max_end {
                max_end = s.end_ns;
            }
        }
        if any {
            Some((min_start, max_end))
        } else {
            None
        }
    }

    /// Computes a stage's share of `total_stage_ns` in basis points (`0..=10_000`).
    pub fn stage_share_bps(&self, id: usize) -> u32 {
        let total = self.total_stage_ns();
        if total == 0 {
            return 0;
        }
        let Some(span) = self.spans.get(id) else {
            return 0;
        };
        if !span.closed {
            return 0;
        }
        ((span.duration_ns() as u128 * 10_000) / total as u128) as u32
    }

    /// Returns the bottleneck stage (largest duration among closed stages; earliest wins ties).
    pub fn bottleneck(&self) -> Option<BottleneckSummary> {
        let total = self.total_stage_ns();
        let mut best_idx: Option<usize> = None;
        let mut best_dur = 0u64;
        for (idx, span) in self.spans.iter().enumerate() {
            if !span.closed {
                continue;
            }
            let dur = span.duration_ns();
            if best_idx.is_none() || dur > best_dur {
                best_idx = Some(idx);
                best_dur = dur;
            }
        }
        let idx = best_idx?;
        let share_bps = if total == 0 {
            0
        } else {
            ((best_dur as u128 * 10_000) / total as u128) as u32
        };
        Some(BottleneckSummary {
            stage_index: idx,
            stage_name: self.spans[idx].name.clone(),
            duration_ns: best_dur,
            share_bps,
        })
    }

    /// Computes aggregate session summary metrics.
    pub fn summary(&self) -> TraceSummary {
        let wall_duration_ns = self
            .wall_bounds_ns()
            .map(|(s, e)| e.saturating_sub(s))
            .unwrap_or(0);
        let total_stage_ns = self.total_stage_ns();
        let mut total_bytes = 0u64;
        let mut total_rows = 0u64;
        let mut peak_heap = self.session_peak_heap_bytes;
        for span in &self.spans {
            total_bytes = total_bytes.saturating_add(span.bytes_processed);
            total_rows = total_rows.saturating_add(span.rows_processed);
            if span.peak_heap_bytes > peak_heap {
                peak_heap = span.peak_heap_bytes;
            }
        }
        let throughput_rows_per_sec = calc_rows_per_sec(total_rows, wall_duration_ns);
        let throughput_mb_per_sec_tenths = calc_mb_per_sec_tenths(total_bytes, wall_duration_ns);

        TraceSummary {
            label: self.label.clone(),
            wall_duration_ns,
            total_stage_ns,
            total_bytes,
            total_rows,
            peak_heap_bytes: peak_heap,
            bottleneck: self.bottleneck(),
            throughput_rows_per_sec,
            throughput_mb_per_sec_tenths,
        }
    }

    /// Renders a compact ASCII bar summary bounded to `max_width` columns (minimum 40).
    pub fn render_bar_summary(&self, max_width: usize) -> String {
        let width = max_width.max(40);
        let sum = self.summary();
        let mut out = String::new();

        let wall_str = format_duration_ns(sum.wall_duration_ns);
        let bytes_str = format_bytes(sum.total_bytes);
        let heap_str = format_bytes(sum.peak_heap_bytes);
        let (mb_w, mb_t) = sum.throughput_mb_per_sec_tenths;

        let header = format!(
            "TRACE {}: {} | {} rows ({} r/s) | {} ({}.{} MB/s) | heap {}",
            sum.label,
            wall_str,
            sum.total_rows,
            sum.throughput_rows_per_sec,
            bytes_str,
            mb_w,
            mb_t,
            heap_str
        );
        push_clamped_line(&mut out, &header, width);

        if let Some(ref bn) = sum.bottleneck {
            let (pw, pt) = bn.share_pct_tenths();
            let bn_line = format!(
                "BOTTLENECK: {} ({}.{}%, {})",
                bn.stage_name,
                pw,
                pt,
                format_duration_ns(bn.duration_ns)
            );
            push_clamped_line(&mut out, &bn_line, width);
        } else {
            push_clamped_line(&mut out, "BOTTLENECK: none (no completed stages)", width);
            return out;
        }

        let name_w = 12usize;
        // Layout: "<name:12> [<bar>] <pct:5>% <dur:7> <r/s> <MB/s><*>"
        // Fixed overhead outside bar: 12 + 2 + 2 + 7 + 8 + 14 + 2 = ~47; keep bar >= 8
        let bar_w = width.saturating_sub(54).clamp(8, 24);
        let bn_idx = sum.bottleneck.as_ref().map(|b| b.stage_index);

        for (idx, span) in self.spans.iter().enumerate() {
            if !span.closed {
                continue;
            }
            let bps = self.stage_share_bps(idx);
            let (pw, pt) = bps_to_pct_tenths(bps);
            let filled = ((bps as usize * bar_w) + 5_000) / 10_000;
            let filled = filled.min(bar_w);
            let mut bar = String::with_capacity(bar_w);
            for i in 0..bar_w {
                bar.push(if i < filled { '#' } else { ' ' });
            }
            let name_col = fit_name(&span.name, name_w);
            let dur_col = format_duration_ns(span.duration_ns());
            let (smb_w, smb_t) = span.mb_per_sec_tenths();
            let star = if bn_idx == Some(idx) { " *" } else { "" };

            let line = format!(
                "{} [{}] {:>3}.{}% {:>7} {:>6}r/s {}.{}MB/s{}",
                name_col,
                bar,
                pw,
                pt,
                dur_col,
                span.rows_per_sec(),
                smb_w,
                smb_t,
                star
            );
            push_clamped_line(&mut out, &line, width);
        }

        out
    }

    /// Renders a compact ASCII waterfall timeline bounded to `max_width` columns (minimum 40).
    pub fn render_waterfall(&self, max_width: usize) -> String {
        let width = max_width.max(40);
        let sum = self.summary();
        let mut out = String::new();

        let Some((origin_ns, end_ns)) = self.wall_bounds_ns() else {
            let line = format!("WATERFALL {}: (no completed stages)", self.label);
            push_clamped_line(&mut out, &line, width);
            return out;
        };

        let wall_ns = end_ns.saturating_sub(origin_ns);
        let header = format!(
            "WATERFALL {} (0 .. {}, peak heap {})",
            self.label,
            format_duration_ns(wall_ns),
            format_bytes(sum.peak_heap_bytes)
        );
        push_clamped_line(&mut out, &header, width);

        let name_w = 12usize;
        // Layout: "<name:12> |<timeline>| <dur:7> (<pct:5>%)<*>"
        let track_w = width.saturating_sub(35).clamp(10, 40);
        let bn_idx = sum.bottleneck.as_ref().map(|b| b.stage_index);

        for (idx, span) in self.spans.iter().enumerate() {
            if !span.closed {
                continue;
            }
            let dur = span.duration_ns();
            let bps = self.stage_share_bps(idx);
            let (pw, pt) = bps_to_pct_tenths(bps);

            let (start_col, span_cols) = if wall_ns == 0 {
                (0usize, if dur > 0 { track_w } else { 1 })
            } else {
                let rel_start = span.start_ns.saturating_sub(origin_ns);
                let sc = ((rel_start as u128 * track_w as u128) / wall_ns as u128) as usize;
                let sc = sc.min(track_w.saturating_sub(1));
                let raw_len = ((dur as u128 * track_w as u128) / wall_ns as u128) as usize;
                let len = raw_len.max(1).min(track_w - sc);
                (sc, len)
            };

            let mut track = String::with_capacity(track_w);
            for col in 0..track_w {
                if col >= start_col && col < start_col + span_cols {
                    track.push('#');
                } else {
                    track.push('.');
                }
            }

            let name_col = fit_name(&span.name, name_w);
            let dur_col = format_duration_ns(dur);
            let star = if bn_idx == Some(idx) { " *" } else { "" };
            let line = format!(
                "{} |{}| {:>7} ({:>3}.{}%){}",
                name_col, track, dur_col, pw, pt, star
            );
            push_clamped_line(&mut out, &line, width);
        }

        out
    }
}

/// Computes rows per second using `u128` intermediate math.
pub fn calc_rows_per_sec(rows: u64, duration_ns: u64) -> u64 {
    if duration_ns == 0 || rows == 0 {
        return 0;
    }
    ((rows as u128 * NS_PER_SEC) / duration_ns as u128) as u64
}

/// Computes decimal MB/s as `(whole, tenths)` using `1 MB = 1_000_000 bytes`.
pub fn calc_mb_per_sec_tenths(bytes: u64, duration_ns: u64) -> (u64, u64) {
    if duration_ns == 0 || bytes == 0 {
        return (0, 0);
    }
    // bytes / 1_000_000 / (duration_ns / 1_000_000_000) * 10 = bytes * 10_000 / duration_ns
    let tenths = ((bytes as u128 * 10_000) / duration_ns as u128) as u64;
    (tenths / 10, tenths % 10)
}

/// Converts basis points (`0..=10_000`) to `(whole_pct, tenths_pct)`.
pub fn bps_to_pct_tenths(bps: u32) -> (u64, u64) {
    let tenths = (bps / 10) as u64;
    (tenths / 10, tenths % 10)
}

/// Formats a nanosecond duration into a compact human-readable string (`ns`/`us`/`ms`/`s`).
pub fn format_duration_ns(ns: u64) -> String {
    if ns < 1_000 {
        format!("{}ns", ns)
    } else if ns < 1_000_000 {
        let tenths = (ns * 10) / 1_000;
        format!("{}.{}us", tenths / 10, tenths % 10)
    } else if ns < 1_000_000_000 {
        let tenths = (ns * 10) / 1_000_000;
        format!("{}.{}ms", tenths / 10, tenths % 10)
    } else {
        let tenths = ((ns as u128 * 10) / 1_000_000_000) as u64;
        format!("{}.{}s", tenths / 10, tenths % 10)
    }
}

/// Formats a byte count into a compact human-readable string (`B`/`KiB`/`MiB`/`GiB`).
pub fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * 1024 * 1024;
    if bytes < KIB {
        format!("{}B", bytes)
    } else if bytes < MIB {
        let tenths = (bytes * 10) / KIB;
        format!("{}.{}KiB", tenths / 10, tenths % 10)
    } else if bytes < GIB {
        let tenths = (bytes * 10) / MIB;
        format!("{}.{}MiB", tenths / 10, tenths % 10)
    } else {
        let tenths = ((bytes as u128 * 10) / GIB as u128) as u64;
        format!("{}.{}GiB", tenths / 10, tenths % 10)
    }
}

fn fit_name(name: &str, width: usize) -> String {
    let mut out = String::with_capacity(width);
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= width {
        for ch in chars {
            out.push(ch);
        }
        while out.len() < width {
            out.push(' ');
        }
    } else {
        for ch in chars.into_iter().take(width.saturating_sub(1)) {
            out.push(ch);
        }
        out.push('~');
    }
    out
}

fn push_clamped_line(out: &mut String, line: &str, max_width: usize) {
    if !out.is_empty() {
        out.push('\n');
    }
    if line.chars().count() <= max_width {
        let _ = out.write_str(line);
    } else {
        for ch in line.chars().take(max_width.saturating_sub(1)) {
            out.push(ch);
        }
        out.push('~');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bottleneck_and_throughput_calculation() {
        let mut sess = TraceSession::new("etl_pipe");
        let s0 = sess.begin_stage("scan", 1_000_000);
        sess.record_stage_metrics(s0, 500_000, 500, 64 * 1024);
        sess.end_stage(s0, 3_000_000, 500_000, 500, 128 * 1024); // 2ms, 1MB, 1000 rows

        let s1 = sess.record_completed_stage(
            "transform",
            3_000_000,
            9_000_000, // 6ms (60%)
            2_000_000,
            1_000,
            512 * 1024,
        );
        let _s2 = sess.record_completed_stage(
            "emit",
            9_000_000,
            11_000_000, // 2ms (20%)
            1_000_000,
            1_000,
            256 * 1024,
        );

        let sum = sess.summary();
        assert_eq!(sum.wall_duration_ns, 10_000_000); // 10ms
        assert_eq!(sum.total_stage_ns, 10_000_000);
        assert_eq!(sum.total_bytes, 4_000_000); // 4 MB
        assert_eq!(sum.total_rows, 3_000);
        assert_eq!(sum.peak_heap_bytes, 512 * 1024);

        // 3000 rows in 10ms = 300_000 rows/s
        assert_eq!(sum.throughput_rows_per_sec, 300_000);
        // 4 MB in 10ms = 400.0 MB/s
        assert_eq!(sum.throughput_mb_per_sec_tenths, (400, 0));

        let bn = sum.bottleneck.expect("bottleneck present");
        assert_eq!(bn.stage_index, s1);
        assert_eq!(bn.stage_name, "transform");
        assert_eq!(bn.duration_ns, 6_000_000);
        assert_eq!(bn.share_bps, 6_000);
        assert_eq!(bn.share_pct_tenths(), (60, 0));
    }

    #[test]
    fn bar_summary_renders_within_terminal_width() {
        let mut sess = TraceSession::new("grep_cmd");
        sess.record_completed_stage("read", 0, 2_500_000, 1_000_000, 2_000, 100 * 1024);
        sess.record_completed_stage("match", 2_500_000, 10_000_000, 1_000_000, 2_000, 256 * 1024);

        let rendered = sess.render_bar_summary(80);
        assert!(rendered.contains("TRACE grep_cmd:"));
        assert!(rendered.contains("BOTTLENECK: match (75.0%, 7.5ms)"));
        assert!(rendered.contains("read"));
        assert!(rendered.contains("match"));
        assert!(rendered.contains('*'));
        for line in rendered.lines() {
            assert!(
                line.chars().count() <= 80,
                "line exceeded 80 cols: {} ({})",
                line,
                line.chars().count()
            );
        }
    }

    #[test]
    fn waterfall_renders_overlapping_and_sequential_stages() {
        let mut sess = TraceSession::new("build_pipe");
        // Parallel overlapping stages within 0..10ms
        sess.record_completed_stage("parse", 0, 4_000_000, 500_000, 100, 64 * 1024);
        sess.record_completed_stage("typecheck", 2_000_000, 8_000_000, 500_000, 100, 192 * 1024);
        sess.record_completed_stage("codegen", 8_000_000, 10_000_000, 250_000, 50, 128 * 1024);

        let wf = sess.render_waterfall(80);
        assert!(wf.contains("WATERFALL build_pipe (0 .. 10.0ms, peak heap 192.0KiB)"));
        let lines: Vec<&str> = wf.lines().collect();
        assert_eq!(lines.len(), 4);
        // parse starts at col 0 of track (`|#`)
        assert!(lines[1].contains("|#"));
        // typecheck is the bottleneck (6ms out of 12ms total stage time = 50.0%)
        assert!(lines[2].contains("typecheck"));
        assert!(lines[2].contains("50.0%"));
        assert!(lines[2].ends_with('*'));
        // codegen starts after leading dots
        assert!(lines[3].contains("|."));
        for line in &lines {
            assert!(line.chars().count() <= 80);
        }
    }

    #[test]
    fn empty_and_unclosed_sessions_handle_gracefully() {
        let mut sess = TraceSession::new("empty");
        let _open = sess.begin_stage("in_flight", 100);
        let sum = sess.summary();
        assert_eq!(sum.wall_duration_ns, 0);
        assert_eq!(sum.total_stage_ns, 0);
        assert!(sum.bottleneck.is_none());
        assert_eq!(sum.throughput_rows_per_sec, 0);
        assert_eq!(sum.throughput_mb_per_sec_tenths, (0, 0));

        let bar = sess.render_bar_summary(80);
        assert!(bar.contains("BOTTLENECK: none"));
        let wf = sess.render_waterfall(80);
        assert!(wf.contains("(no completed stages)"));
    }

    #[test]
    fn zero_duration_stage_does_not_divide_by_zero() {
        let mut sess = TraceSession::new("instant");
        sess.record_completed_stage("noop", 500, 500, 4096, 10, 1024);
        let sum = sess.summary();
        assert_eq!(sum.wall_duration_ns, 0);
        assert_eq!(sum.throughput_rows_per_sec, 0);
        assert_eq!(sum.throughput_mb_per_sec_tenths, (0, 0));
        assert_eq!(sess.stage_share_bps(0), 0);
        let wf = sess.render_waterfall(60);
        assert!(wf.contains("noop"));
    }
}
