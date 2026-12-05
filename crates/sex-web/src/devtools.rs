// SPDX-License-Identifier: GPL-3.0-only
//! Built-in Browser DevTools Inspector (`#![no_std]` + `alloc`) for Kaleidoscope.
//!
//! Provides four core inspection subsystems without any `std` dependency:
//! - [`DomBoxInspector`]: DOM node CSS box-model (`content`/`padding`/`border`/`margin`)
//!   geometry, hit-testing, and translucent overlay painting onto [`crate::Target`].
//! - [`NetworkWaterfall`]: Bounded network timeline recorder capturing DNS, TLS, TTFB,
//!   download timings, HTTP status, payload bytes, and cache/blocker disposition.
//! - [`ConsoleRing`]: Fixed-capacity ring buffer for `Log`, `Warn`, and `Error` entries
//!   with source file and line numbers.
//! - [`FlameProfiler`]: Hierarchical `begin_span`/`end_span` flame-slice profiler with
//!   self-time attribution and deterministic top-hotspot aggregation.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;

use crate::Target;

/// Default maximum entries kept in [`NetworkWaterfall`].
pub const DEFAULT_NETWORK_CAPACITY: usize = 512;
/// Default maximum entries kept in [`ConsoleRing`].
pub const DEFAULT_CONSOLE_CAPACITY: usize = 256;
/// Default maximum completed slices kept in [`FlameProfiler`].
pub const DEFAULT_FLAME_CAPACITY: usize = 4096;

/// Translucent DevTools box-model overlay colors (0xAARRGGBB).
pub const OVERLAY_MARGIN_COLOR: u32 = 0x55F9_CC9D;
pub const OVERLAY_BORDER_COLOR: u32 = 0x66FD_DD9B;
pub const OVERLAY_PADDING_COLOR: u32 = 0x66C3_DEB7;
pub const OVERLAY_CONTENT_COLOR: u32 = 0x776F_A8DC;

// ---------------------------------------------------------------------------
// 1. DOM Box-Model Inspector
// ---------------------------------------------------------------------------

/// Axis-aligned integer pixel rectangle in page coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoxRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl BoxRect {
    #[inline]
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.w)
    }

    #[inline]
    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.h)
    }

    #[inline]
    pub const fn area(self) -> i64 {
        if self.w <= 0 || self.h <= 0 {
            0
        } else {
            (self.w as i64) * (self.h as i64)
        }
    }

    #[inline]
    pub const fn contains(self, px: i32, py: i32) -> bool {
        self.w > 0
            && self.h > 0
            && px >= self.x
            && px < self.right()
            && py >= self.y
            && py < self.bottom()
    }

    /// Expands this rectangle outward by `edges`.
    #[inline]
    pub const fn outset(self, edges: EdgeInsets) -> Self {
        let w = self.w.saturating_add(edges.left).saturating_add(edges.right);
        let h = self.h.saturating_add(edges.top).saturating_add(edges.bottom);
        Self {
            x: self.x.saturating_sub(edges.left),
            y: self.y.saturating_sub(edges.top),
            w: if w < 0 { 0 } else { w },
            h: if h < 0 { 0 } else { h },
        }
    }

    /// Shrinks this rectangle inward by `edges`, clamping dimensions to zero.
    #[inline]
    pub const fn inset(self, edges: EdgeInsets) -> Self {
        let w = self.w.saturating_sub(edges.left).saturating_sub(edges.right);
        let h = self.h.saturating_sub(edges.top).saturating_sub(edges.bottom);
        Self {
            x: self.x.saturating_add(edges.left),
            y: self.y.saturating_add(edges.top),
            w: if w < 0 { 0 } else { w },
            h: if h < 0 { 0 } else { h },
        }
    }
}

/// CSS box edge thicknesses in pixels (`top`, `right`, `bottom`, `left`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EdgeInsets {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

impl EdgeInsets {
    #[inline]
    pub const fn zero() -> Self {
        Self {
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
        }
    }

    #[inline]
    pub const fn new(top: i32, right: i32, bottom: i32, left: i32) -> Self {
        Self {
            top,
            right,
            bottom,
            left,
        }
    }

    #[inline]
    pub const fn uniform(v: i32) -> Self {
        Self {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }

    #[inline]
    pub const fn symmetric(vertical: i32, horizontal: i32) -> Self {
        Self {
            top: vertical,
            right: horizontal,
            bottom: vertical,
            left: horizontal,
        }
    }
}

/// Complete CSS box-model snapshot for a single DOM node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoxModel {
    pub node_id: usize,
    pub tag: String,
    pub id_attr: Option<String>,
    pub classes: Vec<String>,
    pub content: BoxRect,
    pub padding: BoxRect,
    pub border: BoxRect,
    pub margin: BoxRect,
    pub padding_insets: EdgeInsets,
    pub border_insets: EdgeInsets,
    pub margin_insets: EdgeInsets,
}

impl BoxModel {
    /// Builds a `BoxModel` outward from the content box and its CSS insets.
    pub fn from_content_box(
        node_id: usize,
        tag: impl Into<String>,
        content: BoxRect,
        padding_insets: EdgeInsets,
        border_insets: EdgeInsets,
        margin_insets: EdgeInsets,
    ) -> Self {
        let padding = content.outset(padding_insets);
        let border = padding.outset(border_insets);
        let margin = border.outset(margin_insets);
        Self {
            node_id,
            tag: tag.into(),
            id_attr: None,
            classes: Vec::new(),
            content,
            padding,
            border,
            margin,
            padding_insets,
            border_insets,
            margin_insets,
        }
    }

    /// Builds a `BoxModel` from a `border-box` rect, deriving `padding`, `content`, and `margin`.
    pub fn from_border_box(
        node_id: usize,
        tag: impl Into<String>,
        border: BoxRect,
        padding_insets: EdgeInsets,
        border_insets: EdgeInsets,
        margin_insets: EdgeInsets,
    ) -> Self {
        let padding = border.inset(border_insets);
        let content = padding.inset(padding_insets);
        let margin = border.outset(margin_insets);
        Self {
            node_id,
            tag: tag.into(),
            id_attr: None,
            classes: Vec::new(),
            content,
            padding,
            border,
            margin,
            padding_insets,
            border_insets,
            margin_insets,
        }
    }

    /// Attaches an HTML `id` attribute for display in the inspector.
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id_attr = Some(id.into());
        self
    }

    /// Attaches CSS class names for display in the inspector.
    pub fn with_classes<I, S>(mut self, classes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.classes = classes.into_iter().map(Into::into).collect();
        self
    }
}

/// Paints a translucent ring between `outer` and `inner` rectangles without overdrawing `inner`.
fn fill_frame(target: &mut Target<'_>, outer: BoxRect, inner: BoxRect, color: u32) {
    if outer.w <= 0 || outer.h <= 0 {
        return;
    }
    let top_h = (inner.y - outer.y).max(0);
    if top_h > 0 {
        target.fill(outer.x, outer.y, outer.w, top_h, color, 0);
    }
    let bottom_y = inner.bottom().max(outer.y);
    let bottom_h = (outer.bottom() - bottom_y).max(0);
    if bottom_h > 0 {
        target.fill(outer.x, bottom_y, outer.w, bottom_h, color, 0);
    }
    let mid_y = inner.y.max(outer.y);
    let mid_bottom = inner.bottom().min(outer.bottom());
    let mid_h = (mid_bottom - mid_y).max(0);
    if mid_h > 0 {
        let left_w = (inner.x - outer.x).max(0);
        if left_w > 0 {
            target.fill(outer.x, mid_y, left_w, mid_h, color, 0);
        }
        let right_x = inner.right().max(outer.x);
        let right_w = (outer.right() - right_x).max(0);
        if right_w > 0 {
            target.fill(right_x, mid_y, right_w, mid_h, color, 0);
        }
    }
}

/// DOM node box-model registry, hit-tester, and DevTools highlight painter.
#[derive(Clone, Debug, Default)]
pub struct DomBoxInspector {
    nodes: Vec<BoxModel>,
    selected_node: Option<usize>,
}

impl DomBoxInspector {
    pub fn new() -> Self {
        Self {
            nodes: Vec::new(),
            selected_node: None,
        }
    }

    /// Registers or replaces a node's box-model snapshot.
    pub fn upsert(&mut self, model: BoxModel) {
        if let Some(existing) = self.nodes.iter_mut().find(|n| n.node_id == model.node_id) {
            *existing = model;
        } else {
            self.nodes.push(model);
        }
    }

    /// Removes a node from the inspector. Clears selection if that node was selected.
    pub fn remove(&mut self, node_id: usize) -> bool {
        if let Some(pos) = self.nodes.iter().position(|n| n.node_id == node_id) {
            self.nodes.remove(pos);
            if self.selected_node == Some(node_id) {
                self.selected_node = None;
            }
            return true;
        }
        false
    }

    pub fn clear(&mut self) {
        self.nodes.clear();
        self.selected_node = None;
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn get(&self, node_id: usize) -> Option<&BoxModel> {
        self.nodes.iter().find(|n| n.node_id == node_id)
    }

    pub fn select(&mut self, node_id: Option<usize>) {
        self.selected_node = node_id;
    }

    pub fn selected(&self) -> Option<&BoxModel> {
        self.selected_node.and_then(|id| self.get(id))
    }

    /// Hit-tests `(px, py)` in page coordinates against registered nodes' border boxes.
    /// Returns the most specific match (smallest border-box area; later registration breaks ties).
    pub fn hit_test(&self, px: i32, py: i32) -> Option<&BoxModel> {
        let mut best: Option<(usize, &BoxModel)> = None;
        for (idx, node) in self.nodes.iter().enumerate() {
            if !node.border.contains(px, py) {
                continue;
            }
            let replace = match best {
                None => true,
                Some((best_idx, best_node)) => {
                    let a = node.border.area();
                    let ba = best_node.border.area();
                    a < ba || (a == ba && idx > best_idx)
                }
            };
            if replace {
                best = Some((idx, node));
            }
        }
        best.map(|(_, m)| m)
    }

    /// Paints the DevTools box-model overlay for the currently selected node onto `target`.
    /// Returns `true` if a selected node was found and painted.
    pub fn paint_selected_overlay(&self, target: &mut Target<'_>) -> bool {
        let Some(m) = self.selected() else {
            return false;
        };
        Self::paint_box_model(m, target);
        true
    }

    /// Paints margin, border, padding, and content highlights for `model` onto `target`.
    pub fn paint_box_model(model: &BoxModel, target: &mut Target<'_>) {
        fill_frame(target, model.margin, model.border, OVERLAY_MARGIN_COLOR);
        fill_frame(target, model.border, model.padding, OVERLAY_BORDER_COLOR);
        fill_frame(target, model.padding, model.content, OVERLAY_PADDING_COLOR);
        target.fill(
            model.content.x,
            model.content.y,
            model.content.w,
            model.content.h,
            OVERLAY_CONTENT_COLOR,
            0,
        );
    }
}

// ---------------------------------------------------------------------------
// 2. Network Waterfall Timeline Recorder
// ---------------------------------------------------------------------------

/// High-level subresource classification for waterfall filtering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResourceKind {
    Document,
    Stylesheet,
    Script,
    Image,
    Font,
    Fetch,
    Media,
    Other,
}

/// One network request recorded in the waterfall timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkEntry {
    pub id: u64,
    pub url: String,
    pub method: String,
    pub kind: ResourceKind,
    pub start_us: u64,
    pub dns_us: u64,
    pub tls_us: u64,
    pub ttfb_us: u64,
    pub download_us: u64,
    pub status: u16,
    pub bytes: usize,
    pub from_cache: bool,
    pub blocked: bool,
    pub finished: bool,
}

impl NetworkEntry {
    /// Total request duration across all timing phases in microseconds.
    #[inline]
    pub const fn total_us(&self) -> u64 {
        self.dns_us
            .saturating_add(self.tls_us)
            .saturating_add(self.ttfb_us)
            .saturating_add(self.download_us)
    }

    /// Completion timestamp in microseconds (`start_us + total_us`).
    #[inline]
    pub const fn end_us(&self) -> u64 {
        self.start_us.saturating_add(self.total_us())
    }

    /// Whether the request was blocked or returned an HTTP 4xx/5xx status.
    #[inline]
    pub const fn is_error(&self) -> bool {
        self.blocked || self.status >= 400
    }
}

/// Aggregate network waterfall statistics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkSummary {
    pub total_requests: usize,
    pub finished_requests: usize,
    pub cached_requests: usize,
    pub blocked_requests: usize,
    pub error_requests: usize,
    pub total_bytes: usize,
    pub transfer_bytes: usize,
    pub span_us: u64,
}

/// Bounded network waterfall timeline recorder.
#[derive(Clone, Debug)]
pub struct NetworkWaterfall {
    capacity: usize,
    next_id: u64,
    dropped: u64,
    entries: VecDeque<NetworkEntry>,
}

impl Default for NetworkWaterfall {
    fn default() -> Self {
        Self::new()
    }
}

impl NetworkWaterfall {
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_NETWORK_CAPACITY)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            next_id: 1,
            dropped: 0,
            entries: VecDeque::new(),
        }
    }

    /// Starts recording a new request and returns its unique request ID.
    pub fn begin_request(
        &mut self,
        url: impl Into<String>,
        method: impl Into<String>,
        kind: ResourceKind,
        start_us: u64,
    ) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if self.entries.len() >= self.capacity {
            self.entries.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.entries.push_back(NetworkEntry {
            id,
            url: url.into(),
            method: method.into(),
            kind,
            start_us,
            dns_us: 0,
            tls_us: 0,
            ttfb_us: 0,
            download_us: 0,
            status: 0,
            bytes: 0,
            from_cache: false,
            blocked: false,
            finished: false,
        });
        id
    }

    /// Updates phase timings for an in-flight or completed request.
    pub fn record_timings(
        &mut self,
        id: u64,
        dns_us: u64,
        tls_us: u64,
        ttfb_us: u64,
        download_us: u64,
    ) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return false;
        };
        entry.dns_us = dns_us;
        entry.tls_us = tls_us;
        entry.ttfb_us = ttfb_us;
        entry.download_us = download_us;
        true
    }

    /// Marks a request finished with its HTTP status, byte size, and cache disposition.
    pub fn finish_request(&mut self, id: u64, status: u16, bytes: usize, from_cache: bool) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return false;
        };
        entry.status = status;
        entry.bytes = bytes;
        entry.from_cache = from_cache;
        entry.finished = true;
        true
    }

    /// Marks a request as blocked by shields/policy and finishes it.
    pub fn mark_blocked(&mut self, id: u64) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return false;
        };
        entry.blocked = true;
        entry.finished = true;
        true
    }

    pub fn get(&self, id: u64) -> Option<&NetworkEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn iter(&self) -> impl Iterator<Item = &NetworkEntry> {
        self.entries.iter()
    }

    pub fn filter_by_kind(&self, kind: ResourceKind) -> Vec<&NetworkEntry> {
        self.entries.iter().filter(|e| e.kind == kind).collect()
    }

    /// Returns up to `limit` slowest requests ordered by `total_us` descending.
    pub fn slowest(&self, limit: usize) -> Vec<&NetworkEntry> {
        let mut list: Vec<&NetworkEntry> = self.entries.iter().collect();
        list.sort_by(|a, b| b.total_us().cmp(&a.total_us()).then_with(|| a.id.cmp(&b.id)));
        list.truncate(limit);
        list
    }

    /// Computes aggregate waterfall metrics across all retained entries.
    pub fn summary(&self) -> NetworkSummary {
        let mut s = NetworkSummary {
            total_requests: self.entries.len(),
            ..NetworkSummary::default()
        };
        let mut min_start = u64::MAX;
        let mut max_end = 0u64;
        for e in &self.entries {
            if e.finished {
                s.finished_requests += 1;
            }
            if e.from_cache {
                s.cached_requests += 1;
            }
            if e.blocked {
                s.blocked_requests += 1;
            }
            if e.is_error() {
                s.error_requests += 1;
            }
            s.total_bytes = s.total_bytes.saturating_add(e.bytes);
            if !e.from_cache && !e.blocked {
                s.transfer_bytes = s.transfer_bytes.saturating_add(e.bytes);
            }
            min_start = min_start.min(e.start_us);
            max_end = max_end.max(e.end_us());
        }
        if !self.entries.is_empty() {
            s.span_us = max_end.saturating_sub(min_start);
        }
        s
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.dropped = 0;
    }
}

// ---------------------------------------------------------------------------
// 3. Console Ring Log
// ---------------------------------------------------------------------------

/// Console diagnostic severity level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConsoleLevel {
    Log,
    Warn,
    Error,
}

/// One console log entry with source file and line number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleEntry {
    pub seq: u64,
    pub level: ConsoleLevel,
    pub message: String,
    pub source: String,
    pub line: u32,
    pub timestamp_us: u64,
}

/// Fixed-capacity ring buffer for browser console messages.
#[derive(Clone, Debug)]
pub struct ConsoleRing {
    capacity: usize,
    next_seq: u64,
    dropped: u64,
    entries: VecDeque<ConsoleEntry>,
}

impl Default for ConsoleRing {
    fn default() -> Self {
        Self::new(DEFAULT_CONSOLE_CAPACITY)
    }
}

impl ConsoleRing {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            next_seq: 1,
            dropped: 0,
            entries: VecDeque::new(),
        }
    }

    pub fn push(
        &mut self,
        level: ConsoleLevel,
        message: impl Into<String>,
        source: impl Into<String>,
        line: u32,
        timestamp_us: u64,
    ) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        if self.entries.len() >= self.capacity {
            self.entries.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.entries.push_back(ConsoleEntry {
            seq,
            level,
            message: message.into(),
            source: source.into(),
            line,
            timestamp_us,
        });
        seq
    }

    pub fn log(
        &mut self,
        message: impl Into<String>,
        source: impl Into<String>,
        line: u32,
        timestamp_us: u64,
    ) -> u64 {
        self.push(ConsoleLevel::Log, message, source, line, timestamp_us)
    }

    pub fn warn(
        &mut self,
        message: impl Into<String>,
        source: impl Into<String>,
        line: u32,
        timestamp_us: u64,
    ) -> u64 {
        self.push(ConsoleLevel::Warn, message, source, line, timestamp_us)
    }

    pub fn error(
        &mut self,
        message: impl Into<String>,
        source: impl Into<String>,
        line: u32,
        timestamp_us: u64,
    ) -> u64 {
        self.push(ConsoleLevel::Error, message, source, line, timestamp_us)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn iter(&self) -> impl Iterator<Item = &ConsoleEntry> {
        self.entries.iter()
    }

    pub fn filter_level(&self, level: ConsoleLevel) -> Vec<&ConsoleEntry> {
        self.entries.iter().filter(|e| e.level == level).collect()
    }

    /// Returns `(log_count, warn_count, error_count)` across retained entries.
    pub fn counts(&self) -> (usize, usize, usize) {
        let (mut l, mut w, mut e) = (0, 0, 0);
        for entry in &self.entries {
            match entry.level {
                ConsoleLevel::Log => l += 1,
                ConsoleLevel::Warn => w += 1,
                ConsoleLevel::Error => e += 1,
            }
        }
        (l, w, e)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.dropped = 0;
    }
}

// ---------------------------------------------------------------------------
// 4. Performance Flame-Slice Profiler
// ---------------------------------------------------------------------------

/// A completed hierarchical profiler span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlameSlice {
    pub id: u64,
    pub name: String,
    pub category: String,
    pub depth: u32,
    pub parent_id: Option<u64>,
    pub start_us: u64,
    pub end_us: u64,
    pub duration_us: u64,
    pub self_us: u64,
}

/// Aggregated hotspot record for a span name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hotspot {
    pub name: String,
    pub calls: u64,
    pub total_us: u64,
    pub self_us: u64,
    pub max_us: u64,
    pub avg_us: u64,
}

#[derive(Clone, Debug)]
struct ActiveSpan {
    id: u64,
    name: String,
    category: String,
    depth: u32,
    parent_id: Option<u64>,
    start_us: u64,
    child_us: u64,
}

/// Hierarchical flame-slice profiler with self-time accounting and hotspot ranking.
#[derive(Clone, Debug)]
pub struct FlameProfiler {
    max_slices: usize,
    next_id: u64,
    active: Vec<ActiveSpan>,
    slices: VecDeque<FlameSlice>,
}

impl Default for FlameProfiler {
    fn default() -> Self {
        Self::new()
    }
}

impl FlameProfiler {
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_FLAME_CAPACITY)
    }

    pub fn with_capacity(max_slices: usize) -> Self {
        Self {
            max_slices: max_slices.max(1),
            next_id: 1,
            active: Vec::new(),
            slices: VecDeque::new(),
        }
    }

    /// Begins a new nested span and returns its span ID.
    pub fn begin_span(
        &mut self,
        name: impl Into<String>,
        category: impl Into<String>,
        start_us: u64,
    ) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let depth = self.active.len() as u32;
        let parent_id = self.active.last().map(|s| s.id);
        self.active.push(ActiveSpan {
            id,
            name: name.into(),
            category: category.into(),
            depth,
            parent_id,
            start_us,
            child_us: 0,
        });
        id
    }

    /// Ends the span with `span_id` at `end_us`.
    ///
    /// If child spans nested inside `span_id` were left open, they are automatically
    /// closed at `end_us` so the stack remains balanced and parent self-time stays accurate.
    pub fn end_span(&mut self, span_id: u64, end_us: u64) -> Option<FlameSlice> {
        let pos = self.active.iter().rposition(|s| s.id == span_id)?;
        // Unwind any unclosed inner spans first.
        while self.active.len() > pos + 1 {
            let inner = self.active.pop().unwrap();
            self.finish_popped(inner, end_us);
        }
        let target = self.active.pop().unwrap();
        Some(self.finish_popped(target, end_us))
    }

    fn finish_popped(&mut self, span: ActiveSpan, end_us: u64) -> FlameSlice {
        let end_clamped = end_us.max(span.start_us);
        let duration_us = end_clamped.saturating_sub(span.start_us);
        let self_us = duration_us.saturating_sub(span.child_us);
        if let Some(parent) = self.active.last_mut() {
            parent.child_us = parent.child_us.saturating_add(duration_us);
        }
        let slice = FlameSlice {
            id: span.id,
            name: span.name,
            category: span.category,
            depth: span.depth,
            parent_id: span.parent_id,
            start_us: span.start_us,
            end_us: end_clamped,
            duration_us,
            self_us,
        };
        if self.slices.len() >= self.max_slices {
            self.slices.pop_front();
        }
        self.slices.push_back(slice.clone());
        slice
    }

    pub fn active_depth(&self) -> usize {
        self.active.len()
    }

    pub fn slice_count(&self) -> usize {
        self.slices.len()
    }

    pub fn slices(&self) -> impl Iterator<Item = &FlameSlice> {
        self.slices.iter()
    }

    /// Total profiled time across top-level (`depth == 0`) spans in microseconds.
    pub fn total_profiled_us(&self) -> u64 {
        self.slices
            .iter()
            .filter(|s| s.depth == 0)
            .fold(0u64, |acc, s| acc.saturating_add(s.duration_us))
    }

    fn aggregate_hotspots(&self) -> Vec<Hotspot> {
        let mut by_name: BTreeMap<&str, (u64, u64, u64, u64)> = BTreeMap::new();
        for s in &self.slices {
            let entry = by_name.entry(s.name.as_str()).or_insert((0, 0, 0, 0));
            entry.0 = entry.0.saturating_add(1);
            entry.1 = entry.1.saturating_add(s.duration_us);
            entry.2 = entry.2.saturating_add(s.self_us);
            entry.3 = entry.3.max(s.duration_us);
        }
        by_name
            .into_iter()
            .map(|(name, (calls, total_us, self_us, max_us))| Hotspot {
                name: String::from(name),
                calls,
                total_us,
                self_us,
                max_us,
                avg_us: if calls > 0 { total_us / calls } else { 0 },
            })
            .collect()
    }

    /// Returns up to `limit` top hotspots ordered by `self_us` descending.
    pub fn top_hotspots(&self, limit: usize) -> Vec<Hotspot> {
        let mut list = self.aggregate_hotspots();
        list.sort_by(|a, b| {
            b.self_us
                .cmp(&a.self_us)
                .then_with(|| b.total_us.cmp(&a.total_us))
                .then_with(|| a.name.cmp(&b.name))
        });
        list.truncate(limit);
        list
    }

    /// Returns up to `limit` top hotspots ordered by inclusive `total_us` descending.
    pub fn top_hotspots_by_total(&self, limit: usize) -> Vec<Hotspot> {
        let mut list = self.aggregate_hotspots();
        list.sort_by(|a, b| {
            b.total_us
                .cmp(&a.total_us)
                .then_with(|| b.self_us.cmp(&a.self_us))
                .then_with(|| a.name.cmp(&b.name))
        });
        list.truncate(limit);
        list
    }

    pub fn clear(&mut self) {
        self.active.clear();
        self.slices.clear();
    }
}

// ---------------------------------------------------------------------------
// 5. Unified DevTools Facade
// ---------------------------------------------------------------------------

/// Unified Kaleidoscope DevTools session holding all four inspection panels.
#[derive(Clone, Debug, Default)]
pub struct DevTools {
    pub enabled: bool,
    pub inspector: DomBoxInspector,
    pub network: NetworkWaterfall,
    pub console: ConsoleRing,
    pub profiler: FlameProfiler,
}

impl DevTools {
    pub fn new() -> Self {
        Self {
            enabled: true,
            inspector: DomBoxInspector::new(),
            network: NetworkWaterfall::new(),
            console: ConsoleRing::default(),
            profiler: FlameProfiler::new(),
        }
    }

    /// Clears all recorded inspection data across every panel.
    pub fn clear_all(&mut self) {
        self.inspector.clear();
        self.network.clear();
        self.console.clear();
        self.profiler.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn box_model_computes_rects_from_content_and_border_box_and_hit_tests() {
        let mut inspector = DomBoxInspector::new();

        // Outer container (100x80 border-box at (10, 10)).
        let container = BoxModel::from_border_box(
            1,
            "div",
            BoxRect::new(10, 10, 100, 80),
            EdgeInsets::uniform(6),
            EdgeInsets::uniform(2),
            EdgeInsets::uniform(8),
        )
        .with_id("card")
        .with_classes(["panel", "elevated"]);

        assert_eq!(container.border, BoxRect::new(10, 10, 100, 80));
        assert_eq!(container.padding, BoxRect::new(12, 12, 96, 76));
        assert_eq!(container.content, BoxRect::new(18, 18, 84, 64));
        assert_eq!(container.margin, BoxRect::new(2, 2, 116, 96));
        assert_eq!(container.id_attr.as_deref(), Some("card"));
        assert_eq!(container.classes.len(), 2);

        // Inner button (content 40x20 at (30, 30)).
        let button = BoxModel::from_content_box(
            2,
            "button",
            BoxRect::new(30, 30, 40, 20),
            EdgeInsets::symmetric(4, 8),
            EdgeInsets::uniform(1),
            EdgeInsets::uniform(2),
        );
        assert_eq!(button.padding, BoxRect::new(22, 26, 56, 28));
        assert_eq!(button.border, BoxRect::new(21, 25, 58, 30));
        assert_eq!(button.margin, BoxRect::new(19, 23, 62, 34));

        inspector.upsert(container);
        inspector.upsert(button);

        // Inside button hits the more specific smaller node (id=2).
        assert_eq!(inspector.hit_test(35, 35).map(|m| m.node_id), Some(2));
        // Inside container but outside button hits container (id=1).
        assert_eq!(inspector.hit_test(12, 12).map(|m| m.node_id), Some(1));
        // Outside both returns None.
        assert_eq!(inspector.hit_test(0, 0), None);

        // Paint overlay for selected node onto a pixel buffer and verify distinct bands.
        inspector.select(Some(2));
        let mut pixels = vec![0x00FF_FFFFu32; 100 * 100];
        let mut target = Target {
            pixels: &mut pixels,
            width: 100,
            height: 100,
            scroll: 0,
            premul: false,
            top: 0,
            clip: None,
            stride: 100,
        };
        assert!(inspector.paint_selected_overlay(&mut target));
        // Content pixel (35, 35) vs margin pixel (20, 24) vs untouched pixel (0, 0).
        let untouched = pixels[0];
        let content_px = pixels[35 * 100 + 35];
        let margin_px = pixels[24 * 100 + 20];
        assert_eq!(untouched, 0x00FF_FFFF);
        assert_ne!(content_px, untouched);
        assert_ne!(margin_px, untouched);
        assert_ne!(content_px, margin_px);
    }

    #[test]
    fn network_waterfall_records_timings_cache_blocked_and_summary() {
        let mut wf = NetworkWaterfall::with_capacity(4);

        let doc = wf.begin_request("https://kaleidoscope.test/", "GET", ResourceKind::Document, 1000);
        wf.record_timings(doc, 250, 400, 1200, 350);
        wf.finish_request(doc, 200, 18_400, false);

        let css = wf.begin_request(
            "https://kaleidoscope.test/app.css",
            "GET",
            ResourceKind::Stylesheet,
            1500,
        );
        wf.record_timings(css, 0, 0, 20, 15);
        wf.finish_request(css, 200, 9_200, true);

        let tracker = wf.begin_request(
            "https://ads.tracker.test/pixel.js",
            "GET",
            ResourceKind::Script,
            1600,
        );
        wf.mark_blocked(tracker);

        let api = wf.begin_request("https://kaleidoscope.test/api", "POST", ResourceKind::Fetch, 2000);
        wf.record_timings(api, 0, 0, 5000, 500);
        wf.finish_request(api, 503, 128, false);

        let e_doc = wf.get(doc).unwrap();
        assert_eq!(e_doc.total_us(), 2200);
        assert_eq!(e_doc.end_us(), 3200);
        assert!(!e_doc.is_error());

        let summary = wf.summary();
        assert_eq!(summary.total_requests, 4);
        assert_eq!(summary.finished_requests, 4);
        assert_eq!(summary.cached_requests, 1);
        assert_eq!(summary.blocked_requests, 1);
        assert_eq!(summary.error_requests, 2); // blocked + 503
        assert_eq!(summary.total_bytes, 18_400 + 9_200 + 128);
        assert_eq!(summary.transfer_bytes, 18_400 + 128); // excludes cached
        assert_eq!(summary.span_us, 7500 - 1000); // api ends at 2000+5500=7500

        let slowest = wf.slowest(2);
        assert_eq!(slowest[0].id, api);
        assert_eq!(slowest[1].id, doc);
    }

    #[test]
    fn console_ring_evicts_oldest_and_tracks_levels_and_sources() {
        let mut ring = ConsoleRing::new(3);
        ring.log("boot", "main.js", 1, 10);
        ring.warn("deprecated api", "app.js", 42, 20);
        ring.error("uncaught TypeError", "app.js", 99, 30);
        ring.log("recovered", "app.js", 105, 40);

        assert_eq!(ring.len(), 3);
        assert_eq!(ring.dropped(), 1);
        assert_eq!(ring.counts(), (1, 1, 1));

        let messages: Vec<&str> = ring.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(messages, vec!["deprecated api", "uncaught TypeError", "recovered"]);

        let errs = ring.filter_level(ConsoleLevel::Error);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].source, "app.js");
        assert_eq!(errs[0].line, 99);
    }

    #[test]
    fn flame_profiler_computes_nested_self_time_and_hotspots() {
        let mut prof = FlameProfiler::new();

        let frame = prof.begin_span("render_frame", "paint", 0);
        let layout = prof.begin_span("layout", "css", 100);
        let text = prof.begin_span("measure_text", "font", 150);
        let s_text = prof.end_span(text, 450).unwrap();
        assert_eq!(s_text.depth, 2);
        assert_eq!(s_text.duration_us, 300);
        assert_eq!(s_text.self_us, 300);

        let s_layout = prof.end_span(layout, 600).unwrap();
        assert_eq!(s_layout.depth, 1);
        assert_eq!(s_layout.duration_us, 500);
        assert_eq!(s_layout.self_us, 200); // 500 - 300

        let raster = prof.begin_span("rasterize", "paint", 600);
        let text2 = prof.begin_span("measure_text", "font", 650);
        prof.end_span(text2, 850).unwrap();
        let s_raster = prof.end_span(raster, 1000).unwrap();
        assert_eq!(s_raster.duration_us, 400);
        assert_eq!(s_raster.self_us, 200);

        let s_frame = prof.end_span(frame, 1100).unwrap();
        assert_eq!(s_frame.depth, 0);
        assert_eq!(s_frame.duration_us, 1100);
        assert_eq!(s_frame.self_us, 200); // 1100 - (500 + 400)
        assert_eq!(prof.active_depth(), 0);
        assert_eq!(prof.total_profiled_us(), 1100);

        // Top hotspot by self_us is measure_text (300 + 200 = 500us across 2 calls).
        let hotspots = prof.top_hotspots(3);
        assert_eq!(hotspots[0].name, "measure_text");
        assert_eq!(hotspots[0].calls, 2);
        assert_eq!(hotspots[0].self_us, 500);
        assert_eq!(hotspots[0].total_us, 500);
        assert_eq!(hotspots[0].avg_us, 250);
        assert_eq!(hotspots[0].max_us, 300);

        // Top hotspot by inclusive total_us is render_frame (1100us).
        let by_total = prof.top_hotspots_by_total(1);
        assert_eq!(by_total[0].name, "render_frame");
        assert_eq!(by_total[0].total_us, 1100);
    }

    #[test]
    fn flame_profiler_unwinds_unclosed_child_spans_on_parent_end() {
        let mut prof = FlameProfiler::new();
        let outer = prof.begin_span("outer", "js", 10);
        let _inner = prof.begin_span("leaked_inner", "js", 20);
        let s_outer = prof.end_span(outer, 100).unwrap();

        assert_eq!(prof.active_depth(), 0);
        assert_eq!(prof.slice_count(), 2);
        assert_eq!(s_outer.duration_us, 90);
        assert_eq!(s_outer.self_us, 10); // inner ran [20..100] = 80us
    }

    #[test]
    fn devtools_facade_clear_all_resets_every_panel() {
        let mut dt = DevTools::new();
        dt.inspector.upsert(BoxModel::from_content_box(
            1,
            "main",
            BoxRect::new(0, 0, 100, 100),
            EdgeInsets::zero(),
            EdgeInsets::zero(),
            EdgeInsets::zero(),
        ));
        dt.inspector.select(Some(1));
        dt.network
            .begin_request("https://example.test/", "GET", ResourceKind::Document, 0);
        dt.console.log("hello", "index.html", 1, 0);
        let sp = dt.profiler.begin_span("init", "boot", 0);
        dt.profiler.end_span(sp, 50);

        dt.clear_all();
        assert!(dt.inspector.is_empty());
        assert!(dt.inspector.selected().is_none());
        assert!(dt.network.is_empty());
        assert!(dt.console.is_empty());
        assert_eq!(dt.profiler.slice_count(), 0);
    }
}
