// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Mission Control / Exposé Overview Engine
//! for Silk Shell (Atlas overview).
//!
//! Features:
//! - Clean, non-overlapping, aspect-ratio-preserving thumbnail slots for `1..=32`
//!   windows on the active Space (`MAX_OVERVIEW_WINDOWS = 32`)
//! - Balanced grid layout with horizontally centered last row
//! - Live case-insensitive search-to-filter (`filter_query`) matching window title
//!   or application name
//! - Full keyboard navigation (`Left` / `Right` / `Up` / `Down` / `Enter` / `Esc`,
//!   plus live typing `Char` / `Backspace`)
//! - Top Space strip layout (`1..=16` Spaces) with drag-to-Space drop target detection
//!
//! Host-testable directly with:
//! `rustc --edition 2021 --test servers/silk-shell/src/overview.rs -o /tmp/overview_test && /tmp/overview_test`

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// Maximum number of windows displayed simultaneously in Mission Control overview.
pub const MAX_OVERVIEW_WINDOWS: usize = 32;

/// Maximum number of Spaces in the top Space strip (matches `spaces_mgr::MAX_SPACES`).
pub const MAX_SPACES: usize = 16;

/// Maximum UTF-8 byte length of `filter_query`.
pub const MAX_FILTER_LEN: usize = 64;

/// Axis-aligned rectangle in desktop pixel coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub const fn right(&self) -> i32 {
        self.x.saturating_add(self.w as i32)
    }

    #[inline]
    pub const fn bottom(&self) -> i32 {
        self.y.saturating_add(self.h as i32)
    }

    #[inline]
    pub const fn center(&self) -> (i32, i32) {
        (
            self.x.saturating_add((self.w / 2) as i32),
            self.y.saturating_add((self.h / 2) as i32),
        )
    }

    /// True if point `(px, py)` lies inside `[x, x+w) x [y, y+h)`.
    #[inline]
    pub const fn contains(&self, px: i32, py: i32) -> bool {
        self.w > 0
            && self.h > 0
            && px >= self.x
            && px < self.right()
            && py >= self.y
            && py < self.bottom()
    }

    /// True if `self` and `other` have strictly overlapping interior area.
    #[inline]
    pub const fn intersects(&self, other: &Rect) -> bool {
        self.w > 0
            && self.h > 0
            && other.w > 0
            && other.h > 0
            && self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    /// True if `inner` is completely contained inside `self`.
    #[inline]
    pub const fn encloses(&self, inner: &Rect) -> bool {
        inner.x >= self.x
            && inner.y >= self.y
            && inner.right() <= self.right()
            && inner.bottom() <= self.bottom()
    }
}

/// Geometry configuration for the Mission Control overview screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverviewConfig {
    /// Total desktop viewport bounds.
    pub screen: Rect,
    /// Height reserved at the top for the Space drop-target strip.
    pub space_strip_height: u32,
    /// Height reserved below the Space strip for the live filter search bar.
    pub search_bar_height: u32,
    /// Outer padding around the Space strip and thumbnail grid.
    pub outer_margin: u32,
    /// Horizontal and vertical gap between adjacent thumbnail cells.
    pub cell_gap: u32,
    /// Horizontal gap between Space pills in the top Space strip.
    pub space_strip_gap: u32,
    /// Height reserved at the bottom of each cell for the window title label.
    pub label_height: u32,
}

impl OverviewConfig {
    pub const fn default_for_screen(width: u32, height: u32) -> Self {
        Self {
            screen: Rect::new(0, 0, width, height),
            space_strip_height: 88,
            search_bar_height: 40,
            outer_margin: 24,
            cell_gap: 16,
            space_strip_gap: 12,
            label_height: 22,
        }
    }

    /// Bounds of the top Space strip where dragged windows can be dropped.
    pub fn space_strip_rect(&self) -> Rect {
        let m = self.outer_margin;
        let avail_w = self.screen.w.saturating_sub(m.saturating_mul(2)).max(1);
        let strip_h = self
            .space_strip_height
            .min(self.screen.h.saturating_sub(m).max(1))
            .max(1);
        Rect::new(
            self.screen.x.saturating_add(m as i32),
            self.screen.y.saturating_add(m as i32),
            avail_w,
            strip_h,
        )
    }

    /// Bounds of the thumbnail grid area below the Space strip and search bar.
    pub fn grid_rect(&self) -> Rect {
        let m = self.outer_margin;
        let top_used = m
            .saturating_add(self.space_strip_height)
            .saturating_add(self.cell_gap)
            .saturating_add(self.search_bar_height)
            .saturating_add(self.cell_gap);
        let avail_w = self.screen.w.saturating_sub(m.saturating_mul(2)).max(1);
        let avail_h = self
            .screen
            .h
            .saturating_sub(top_used.saturating_add(m))
            .max(1);
        Rect::new(
            self.screen.x.saturating_add(m as i32),
            self.screen.y.saturating_add(top_used as i32),
            avail_w,
            avail_h,
        )
    }
}

/// Window metadata fed into `OverviewLayout`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverviewWindow {
    /// Non-zero unique window / surface identifier.
    pub id: u64,
    /// Human-readable window title (matched by `filter_query`).
    pub title: String,
    /// Application name (e.g. `"Spindle"`, `"Quil"`, `"Kaleidoscope"`, `"Qupid"`).
    pub app_name: String,
    /// Zero-based Space index the window belongs to.
    pub space: u8,
    /// Original window width in pixels (used for aspect-ratio preservation).
    pub width: u32,
    /// Original window height in pixels (used for aspect-ratio preservation).
    pub height: u32,
    /// Whether the window is currently minimized.
    pub minimized: bool,
}

impl OverviewWindow {
    pub fn new(
        id: u64,
        title: &str,
        app_name: &str,
        space: u8,
        width: u32,
        height: u32,
    ) -> Self {
        Self {
            id,
            title: String::from(title),
            app_name: String::from(app_name),
            space,
            width: width.max(1),
            height: height.max(1),
            minimized: false,
        }
    }
}

/// Descriptor for a Space in the top Space strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceInfo {
    pub index: u8,
    pub name: String,
    pub window_count: u16,
}

impl SpaceInfo {
    pub fn new(index: u8, name: &str, window_count: u16) -> Self {
        Self {
            index,
            name: String::from(name),
            window_count,
        }
    }
}

/// Computed drop-target geometry for a Space in the top Space strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceDropTarget {
    pub space_idx: u8,
    pub name: String,
    pub rect: Rect,
    pub window_count: u16,
    pub is_active: bool,
    pub hovered: bool,
}

/// Computed non-overlapping thumbnail slot for a visible window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThumbnailSlot {
    pub window_id: u64,
    /// Outer grid cell allocated to this window.
    pub cell_rect: Rect,
    /// Aspect-ratio-preserving thumbnail rectangle centered inside the cell.
    pub thumb_rect: Rect,
    pub row: usize,
    pub col: usize,
    pub selected: bool,
}

/// Keyboard events handled by `OverviewLayout`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverviewKey {
    Left,
    Right,
    Up,
    Down,
    Enter,
    Esc,
    Backspace,
    Char(char),
}

/// Action returned by `OverviewLayout` for Silk Shell to execute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverviewAction {
    /// No external state change required.
    None,
    /// Keyboard focus moved to this window ID.
    SelectionChanged(u64),
    /// User pressed `Enter` to activate and exit overview for this window ID.
    ActivateWindow(u64),
    /// User pressed `Esc` to dismiss overview.
    Dismiss,
    /// Live search query changed; `visible_count` windows now match.
    FilterChanged { visible_count: usize },
    /// Drag-to-Space completed: move `window_id` to `target_space`.
    MoveWindowToSpace { window_id: u64, target_space: u8 },
}

/// Active pointer drag state when moving a thumbnail toward the Space strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DragState {
    pub window_id: u64,
    pub start_x: i32,
    pub start_y: i32,
    pub current_x: i32,
    pub current_y: i32,
    pub hovered_space: Option<u8>,
}

/// Case-insensitive ASCII substring search (zero-alloc).
pub fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    let mut i = 0;
    while i + n.len() <= h.len() {
        let mut matched = true;
        let mut j = 0;
        while j < n.len() {
            if !h[i + j].eq_ignore_ascii_case(&n[j]) {
                matched = false;
                break;
            }
            j += 1;
        }
        if matched {
            return true;
        }
        i += 1;
    }
    false
}

/// Compute an aspect-ratio-preserving rectangle for `(src_w, src_h)` fitted and
/// centered strictly inside `avail`.
pub fn fit_aspect_ratio(src_w: u32, src_h: u32, avail: Rect) -> Rect {
    let sw = (src_w.max(1)) as u64;
    let sh = (src_h.max(1)) as u64;
    let aw = (avail.w.max(1)) as u64;
    let ah = (avail.h.max(1)) as u64;

    let (tw, th) = if sw.saturating_mul(ah) >= aw.saturating_mul(sh) {
        // Width-constrained: fill available width, scale height proportionally.
        let w = aw;
        let h = ((aw.saturating_mul(sh) + sw / 2) / sw).clamp(1, ah);
        (w, h)
    } else {
        // Height-constrained: fill available height, scale width proportionally.
        let h = ah;
        let w = ((ah.saturating_mul(sw) + sh / 2) / sh).clamp(1, aw);
        (w, h)
    };

    let x = avail.x.saturating_add(((aw - tw) / 2) as i32);
    let y = avail.y.saturating_add(((ah - th) / 2) as i32);
    Rect::new(x, y, tw as u32, th as u32)
}

/// Choose `(cols, rows)` for `count` items (`1..=32`) inside `(grid_w, grid_h)`
/// with spacing `gap`, maximizing cell area while keeping cells well-proportioned.
pub fn choose_grid_dimensions(count: usize, grid_w: u32, grid_h: u32, gap: u32) -> (usize, usize) {
    let n = count.clamp(1, MAX_OVERVIEW_WINDOWS);
    if n == 1 {
        return (1, 1);
    }

    let mut best_cols = n;
    let mut best_rows = 1usize;
    let mut best_score: u64 = 0;

    for rows in 1..=n {
        let cols = (n + rows - 1) / rows;
        let total_gap_x = gap.saturating_mul(cols.saturating_sub(1) as u32);
        let total_gap_y = gap.saturating_mul(rows.saturating_sub(1) as u32);
        let cell_w = grid_w.saturating_sub(total_gap_x) / (cols as u32);
        let cell_h = grid_h.saturating_sub(total_gap_y) / (rows as u32);
        if cell_w == 0 || cell_h == 0 {
            continue;
        }
        // Score by the largest 16:10 thumbnail area that fits in this cell.
        let fit = fit_aspect_ratio(16, 10, Rect::new(0, 0, cell_w, cell_h));
        let area = (fit.w as u64).saturating_mul(fit.h as u64);
        // Prefer fewer empty trailing slots on ties.
        let empty = (cols * rows - n) as u64;
        let score = area.saturating_mul(100).saturating_sub(empty);
        if score > best_score {
            best_score = score;
            best_cols = cols;
            best_rows = rows;
        }
    }

    (best_cols, best_rows)
}

/// Pure `#![no_std]` + `alloc` Mission Control / Exposé overview layout engine.
pub struct OverviewLayout {
    config: OverviewConfig,
    active: bool,
    active_space: u8,
    spaces: Vec<SpaceInfo>,
    windows: Vec<OverviewWindow>,
    filter_query: String,
    slots: Vec<ThumbnailSlot>,
    space_targets: Vec<SpaceDropTarget>,
    selected_idx: Option<usize>,
    drag: Option<DragState>,
    grid_cols: usize,
    grid_rows: usize,
}

impl OverviewLayout {
    pub fn new(config: OverviewConfig) -> Self {
        Self {
            config,
            active: false,
            active_space: 0,
            spaces: Vec::new(),
            windows: Vec::new(),
            filter_query: String::new(),
            slots: Vec::new(),
            space_targets: Vec::new(),
            selected_idx: None,
            drag: None,
            grid_cols: 0,
            grid_rows: 0,
        }
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active
    }

    #[inline]
    pub fn active_space(&self) -> u8 {
        self.active_space
    }

    #[inline]
    pub fn filter_query(&self) -> &str {
        &self.filter_query
    }

    #[inline]
    pub fn slots(&self) -> &[ThumbnailSlot] {
        &self.slots
    }

    #[inline]
    pub fn space_targets(&self) -> &[SpaceDropTarget] {
        &self.space_targets
    }

    #[inline]
    pub fn selected_window_id(&self) -> Option<u64> {
        self.selected_idx
            .and_then(|idx| self.slots.get(idx))
            .map(|s| s.window_id)
    }

    #[inline]
    pub fn drag_state(&self) -> Option<DragState> {
        self.drag
    }

    #[inline]
    pub fn grid_dimensions(&self) -> (usize, usize) {
        (self.grid_cols, self.grid_rows)
    }

    /// Update screen geometry and recompute layout.
    pub fn set_config(&mut self, config: OverviewConfig) {
        self.config = config;
        self.recompute();
    }

    /// Open Mission Control overview for `active_space` with the given Spaces and windows.
    pub fn open(
        &mut self,
        active_space: u8,
        spaces: Vec<SpaceInfo>,
        windows: Vec<OverviewWindow>,
    ) {
        self.active = true;
        self.active_space = active_space;
        self.spaces = spaces;
        if self.spaces.len() > MAX_SPACES {
            self.spaces.truncate(MAX_SPACES);
        }
        self.windows = windows;
        self.filter_query.clear();
        self.selected_idx = None;
        self.drag = None;
        self.recompute();
    }

    /// Close Mission Control overview and clear transient drag/filter state.
    pub fn close(&mut self) {
        self.active = false;
        self.drag = None;
        self.filter_query.clear();
    }

    /// Switch the overview to display another Space.
    pub fn set_active_space(&mut self, space_idx: u8) {
        self.active_space = space_idx;
        self.selected_idx = None;
        self.drag = None;
        self.recompute();
    }

    /// Replace the live search filter query and recompute visible thumbnails.
    pub fn set_filter_query(&mut self, query: &str) -> usize {
        self.filter_query.clear();
        for ch in query.chars() {
            if self.filter_query.len() + ch.len_utf8() > MAX_FILTER_LEN {
                break;
            }
            self.filter_query.push(ch);
        }
        self.recompute();
        self.slots.len()
    }

    /// Append a character to `filter_query` and recompute.
    pub fn push_filter_char(&mut self, ch: char) -> usize {
        if !ch.is_control() && self.filter_query.len() + ch.len_utf8() <= MAX_FILTER_LEN {
            self.filter_query.push(ch);
            self.recompute();
        }
        self.slots.len()
    }

    /// Remove the last character from `filter_query` and recompute.
    pub fn pop_filter_char(&mut self) -> usize {
        if self.filter_query.pop().is_some() {
            self.recompute();
        }
        self.slots.len()
    }

    /// Clear `filter_query` and recompute.
    pub fn clear_filter(&mut self) -> usize {
        if !self.filter_query.is_empty() {
            self.filter_query.clear();
            self.recompute();
        }
        self.slots.len()
    }

    /// Hit-test the thumbnail grid for a window at `(x, y)`.
    pub fn hit_test_thumbnail(&self, x: i32, y: i32) -> Option<u64> {
        for slot in &self.slots {
            if slot.thumb_rect.contains(x, y) || slot.cell_rect.contains(x, y) {
                return Some(slot.window_id);
            }
        }
        None
    }

    /// Hit-test the top Space strip for a drop target at `(x, y)`.
    pub fn hit_test_space_strip(&self, x: i32, y: i32) -> Option<u8> {
        for target in &self.space_targets {
            if target.rect.contains(x, y) {
                return Some(target.space_idx);
            }
        }
        None
    }

    /// Handle keyboard navigation and live search input.
    pub fn handle_key(&mut self, key: OverviewKey) -> OverviewAction {
        if !self.active {
            return OverviewAction::None;
        }
        match key {
            OverviewKey::Esc => {
                self.close();
                OverviewAction::Dismiss
            }
            OverviewKey::Enter => {
                if let Some(id) = self.selected_window_id() {
                    self.close();
                    OverviewAction::ActivateWindow(id)
                } else {
                    OverviewAction::None
                }
            }
            OverviewKey::Backspace => {
                let visible_count = self.pop_filter_char();
                OverviewAction::FilterChanged { visible_count }
            }
            OverviewKey::Char(ch) => {
                if ch.is_control() {
                    return OverviewAction::None;
                }
                let visible_count = self.push_filter_char(ch);
                OverviewAction::FilterChanged { visible_count }
            }
            OverviewKey::Left | OverviewKey::Right | OverviewKey::Up | OverviewKey::Down => {
                self.navigate(key)
            }
        }
    }

    fn navigate(&mut self, dir: OverviewKey) -> OverviewAction {
        if self.slots.is_empty() {
            self.selected_idx = None;
            return OverviewAction::None;
        }

        let current = match self.selected_idx {
            Some(idx) if idx < self.slots.len() => idx,
            _ => {
                self.set_selected_index(Some(0));
                return OverviewAction::SelectionChanged(self.slots[0].window_id);
            }
        };

        let next = match dir {
            OverviewKey::Left => {
                if current > 0 {
                    current - 1
                } else {
                    self.slots.len() - 1
                }
            }
            OverviewKey::Right => (current + 1) % self.slots.len(),
            OverviewKey::Up => self.nearest_in_row(current, -1),
            OverviewKey::Down => self.nearest_in_row(current, 1),
            _ => current,
        };

        if next != current {
            self.set_selected_index(Some(next));
            OverviewAction::SelectionChanged(self.slots[next].window_id)
        } else {
            OverviewAction::None
        }
    }

    /// Find the slot in `current.row + delta` (with wrap) whose horizontal center
    /// is closest to the current slot's horizontal center.
    fn nearest_in_row(&self, current: usize, delta: isize) -> usize {
        if self.grid_rows <= 1 {
            return current;
        }
        let cur_slot = self.slots[current];
        let target_row = ((cur_slot.row as isize + delta)
            .rem_euclid(self.grid_rows as isize)) as usize;
        let cur_cx = cur_slot.thumb_rect.center().0;

        let mut best_idx = current;
        let mut best_dist = i64::MAX;
        for (i, slot) in self.slots.iter().enumerate() {
            if slot.row != target_row {
                continue;
            }
            let dist = (slot.thumb_rect.center().0 as i64 - cur_cx as i64).abs();
            if dist < best_dist {
                best_dist = dist;
                best_idx = i;
            }
        }
        best_idx
    }

    fn set_selected_index(&mut self, idx: Option<usize>) {
        self.selected_idx = idx;
        for (i, slot) in self.slots.iter_mut().enumerate() {
            slot.selected = Some(i) == idx;
        }
    }

    /// Begin dragging a window thumbnail at pointer `(x, y)`.
    pub fn begin_drag(&mut self, x: i32, y: i32) -> Option<u64> {
        if !self.active {
            return None;
        }
        let win_id = self.hit_test_thumbnail(x, y)?;
        let hovered = self.hit_test_space_strip(x, y);
        self.drag = Some(DragState {
            window_id: win_id,
            start_x: x,
            start_y: y,
            current_x: x,
            current_y: y,
            hovered_space: hovered,
        });
        self.sync_hovered_space(hovered);
        Some(win_id)
    }

    /// Update pointer position during an active drag; returns the hovered Space index if any.
    pub fn update_drag(&mut self, x: i32, y: i32) -> Option<u8> {
        let hovered = self.hit_test_space_strip(x, y);
        if let Some(drag) = self.drag.as_mut() {
            drag.current_x = x;
            drag.current_y = y;
            drag.hovered_space = hovered;
            self.sync_hovered_space(hovered);
            hovered
        } else {
            None
        }
    }

    /// Finish dragging at `(x, y)`. If dropped onto a different Space in the top
    /// Space strip, moves the window to that Space and recomputes layout.
    pub fn end_drag(&mut self, x: i32, y: i32) -> OverviewAction {
        let drag = match self.drag.take() {
            Some(d) => d,
            None => return OverviewAction::None,
        };
        let target_space = self.hit_test_space_strip(x, y);
        self.sync_hovered_space(None);

        let Some(target) = target_space else {
            return OverviewAction::None;
        };

        // Only emit MoveWindowToSpace when the destination Space differs from current.
        let mut moved = false;
        for w in self.windows.iter_mut() {
            if w.id == drag.window_id {
                if w.space == target {
                    return OverviewAction::None;
                }
                w.space = target;
                moved = true;
                break;
            }
        }
        if !moved {
            return OverviewAction::None;
        }

        // Update cached window counts on spaces if present.
        for sp in self.spaces.iter_mut() {
            if sp.index == self.active_space {
                sp.window_count = sp.window_count.saturating_sub(1);
            } else if sp.index == target {
                sp.window_count = sp.window_count.saturating_add(1);
            }
        }

        self.recompute();
        OverviewAction::MoveWindowToSpace {
            window_id: drag.window_id,
            target_space: target,
        }
    }

    /// Abort any in-progress drag without modifying window assignment.
    pub fn cancel_drag(&mut self) {
        self.drag = None;
        self.sync_hovered_space(None);
    }

    fn sync_hovered_space(&mut self, hovered: Option<u8>) {
        for target in self.space_targets.iter_mut() {
            target.hovered = Some(target.space_idx) == hovered;
        }
    }

    /// Recompute both the top Space strip targets and the active-Space thumbnail grid.
    pub fn recompute(&mut self) {
        let prev_selected_id = self.selected_window_id();
        self.recompute_space_strip();
        self.recompute_thumbnails(prev_selected_id);
    }

    fn recompute_space_strip(&mut self) {
        self.space_targets.clear();
        let count = self.spaces.len().min(MAX_SPACES);
        if count == 0 {
            return;
        }
        let strip = self.config.space_strip_rect();
        let gap = self.config.space_strip_gap;
        let total_gaps = gap.saturating_mul(count.saturating_sub(1) as u32);
        let max_pill_w = strip.w.saturating_sub(total_gaps) / (count as u32);
        // Cap individual Space pill width for visual balance, then center the strip.
        let pill_w = max_pill_w.min(220).max(1);
        let used_w = pill_w
            .saturating_mul(count as u32)
            .saturating_add(total_gaps);
        let start_x = strip
            .x
            .saturating_add((strip.w.saturating_sub(used_w) / 2) as i32);
        let hovered = self.drag.and_then(|d| d.hovered_space);

        for (i, sp) in self.spaces.iter().take(count).enumerate() {
            let x = start_x
                .saturating_add((i as u32).saturating_mul(pill_w.saturating_add(gap)) as i32);
            self.space_targets.push(SpaceDropTarget {
                space_idx: sp.index,
                name: sp.name.clone(),
                rect: Rect::new(x, strip.y, pill_w, strip.h),
                window_count: sp.window_count,
                is_active: sp.index == self.active_space,
                hovered: hovered == Some(sp.index),
            });
        }
    }

    fn recompute_thumbnails(&mut self, prev_selected_id: Option<u64>) {
        self.slots.clear();
        self.grid_cols = 0;
        self.grid_rows = 0;

        let query = self.filter_query.trim();
        let mut visible: Vec<&OverviewWindow> = Vec::new();
        for w in &self.windows {
            if w.space != self.active_space {
                continue;
            }
            if !query.is_empty()
                && !contains_ascii_ignore_case(&w.title, query)
                && !contains_ascii_ignore_case(&w.app_name, query)
            {
                continue;
            }
            visible.push(w);
            if visible.len() == MAX_OVERVIEW_WINDOWS {
                break;
            }
        }

        let n = visible.len();
        if n == 0 {
            self.selected_idx = None;
            return;
        }

        let grid = self.config.grid_rect();
        let gap = self.config.cell_gap;
        let (cols, rows) = choose_grid_dimensions(n, grid.w, grid.h, gap);
        self.grid_cols = cols;
        self.grid_rows = rows;

        let total_gap_x = gap.saturating_mul(cols.saturating_sub(1) as u32);
        let total_gap_y = gap.saturating_mul(rows.saturating_sub(1) as u32);
        let cell_w = (grid.w.saturating_sub(total_gap_x) / (cols as u32)).max(1);
        let cell_h = (grid.h.saturating_sub(total_gap_y) / (rows as u32)).max(1);

        let used_h = cell_h
            .saturating_mul(rows as u32)
            .saturating_add(total_gap_y);
        let start_y = grid
            .y
            .saturating_add((grid.h.saturating_sub(used_h) / 2) as i32);

        for (idx, win) in visible.iter().enumerate() {
            let row = idx / cols;
            let col = idx % cols;
            let items_in_row = if row + 1 == rows {
                n - row * cols
            } else {
                cols
            };
            let row_w = cell_w
                .saturating_mul(items_in_row as u32)
                .saturating_add(gap.saturating_mul(items_in_row.saturating_sub(1) as u32));
            let row_start_x = grid
                .x
                .saturating_add((grid.w.saturating_sub(row_w) / 2) as i32);

            let cx = row_start_x
                .saturating_add((col as u32).saturating_mul(cell_w.saturating_add(gap)) as i32);
            let cy = start_y
                .saturating_add((row as u32).saturating_mul(cell_h.saturating_add(gap)) as i32);
            let cell_rect = Rect::new(cx, cy, cell_w, cell_h);

            // Reserve space at bottom of cell for caption label when cell is tall enough.
            let label_h = if cell_h > self.config.label_height.saturating_add(16) {
                self.config.label_height
            } else {
                0
            };
            let thumb_avail = Rect::new(cx, cy, cell_w, cell_h.saturating_sub(label_h).max(1));
            let thumb_rect = fit_aspect_ratio(win.width, win.height, thumb_avail);

            self.slots.push(ThumbnailSlot {
                window_id: win.id,
                cell_rect,
                thumb_rect,
                row,
                col,
                selected: false,
            });
        }

        let next_selected = prev_selected_id
            .and_then(|id| self.slots.iter().position(|s| s.window_id == id))
            .or(Some(0));
        self.set_selected_index(next_selected);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    fn sample_spaces() -> Vec<SpaceInfo> {
        alloc::vec![
            SpaceInfo::new(0, "Main", 4),
            SpaceInfo::new(1, "Code", 2),
            SpaceInfo::new(2, "Web", 1),
            SpaceInfo::new(3, "Media", 0),
        ]
    }

    fn make_windows(count: usize) -> Vec<OverviewWindow> {
        let presets = [
            ("Spindle", 1280u32, 720u32),
            ("Quil", 1440, 900),
            ("Kaleidoscope", 1600, 900),
            ("Jot", 640, 800),
            ("Qupid", 900, 600),
        ];
        let mut out = Vec::new();
        for i in 0..count {
            let (app, w, h) = presets[i % presets.len()];
            let title = format!("{} #{}", app, i + 1);
            out.push(OverviewWindow::new((i + 1) as u64, &title, app, 0, w, h));
        }
        out
    }

    #[test]
    fn non_overlapping_aspect_preserving_slots_for_1_to_32_windows() {
        let cfg = OverviewConfig::default_for_screen(1920, 1080);
        let grid_bounds = cfg.grid_rect();

        for count in 1..=MAX_OVERVIEW_WINDOWS {
            let mut ov = OverviewLayout::new(cfg);
            let wins = make_windows(count);
            ov.open(0, sample_spaces(), wins.clone());

            assert_eq!(ov.slots().len(), count, "count={}", count);
            for (i, a) in ov.slots().iter().enumerate() {
                // Every cell and thumbnail lies inside the grid bounds.
                assert!(grid_bounds.encloses(&a.cell_rect));
                assert!(a.cell_rect.encloses(&a.thumb_rect));
                assert!(a.thumb_rect.w >= 1 && a.thumb_rect.h >= 1);

                // Aspect ratio preserved within rounding tolerance (1 pixel).
                let orig = &wins[i];
                let lhs = (a.thumb_rect.w as i64) * (orig.height as i64);
                let rhs = (a.thumb_rect.h as i64) * (orig.width as i64);
                let max_err = (orig.width.max(orig.height) as i64) + 1;
                assert!(
                    (lhs - rhs).abs() <= max_err,
                    "aspect distortion for count={} win={}: thumb={}x{} orig={}x{}",
                    count,
                    orig.id,
                    a.thumb_rect.w,
                    a.thumb_rect.h,
                    orig.width,
                    orig.height
                );

                // Pairwise non-overlapping cells & thumbnails.
                for b in ov.slots().iter().skip(i + 1) {
                    assert!(
                        !a.cell_rect.intersects(&b.cell_rect),
                        "overlapping cells at count={}",
                        count
                    );
                    assert!(
                        !a.thumb_rect.intersects(&b.thumb_rect),
                        "overlapping thumbs at count={}",
                        count
                    );
                }
            }
        }
    }

    #[test]
    fn caps_at_32_windows_and_filters_to_active_space() {
        let cfg = OverviewConfig::default_for_screen(1920, 1080);
        let mut ov = OverviewLayout::new(cfg);
        let mut wins = make_windows(40);
        // Put 2 windows on Space 1; they should not appear on Space 0.
        wins[0].space = 1;
        wins[1].space = 1;
        ov.open(0, sample_spaces(), wins);

        assert_eq!(ov.slots().len(), MAX_OVERVIEW_WINDOWS);
        assert!(ov.slots().iter().all(|s| s.window_id != 1 && s.window_id != 2));

        ov.set_active_space(1);
        assert_eq!(ov.slots().len(), 2);
        assert_eq!(ov.slots()[0].window_id, 1);
        assert_eq!(ov.slots()[1].window_id, 2);
    }

    #[test]
    fn live_search_to_filter_by_title_and_app_name() {
        let cfg = OverviewConfig::default_for_screen(1280, 720);
        let mut ov = OverviewLayout::new(cfg);
        let wins = alloc::vec![
            OverviewWindow::new(10, "Cargo.toml — main", "Quil", 0, 1200, 800),
            OverviewWindow::new(20, "SexOS Docs", "Kaleidoscope", 0, 1280, 720),
            OverviewWindow::new(30, "Release Notes", "Jot", 0, 600, 700),
            OverviewWindow::new(40, "Spindle shell", "Spindle", 0, 1000, 600),
        ];
        ov.open(0, sample_spaces(), wins);
        assert_eq!(ov.slots().len(), 4);

        // Case-insensitive match on app_name.
        assert_eq!(ov.set_filter_query("quil"), 1);
        assert_eq!(ov.slots()[0].window_id, 10);
        assert_eq!(ov.selected_window_id(), Some(10));

        // Typing via handle_key filters dynamically.
        ov.clear_filter();
        assert_eq!(
            ov.handle_key(OverviewKey::Char('j')),
            OverviewAction::FilterChanged { visible_count: 1 }
        );
        assert_eq!(ov.selected_window_id(), Some(30));

        // Backspace restores all 4 windows.
        assert_eq!(
            ov.handle_key(OverviewKey::Backspace),
            OverviewAction::FilterChanged { visible_count: 4 }
        );
        assert_eq!(ov.filter_query(), "");

        // Non-matching query yields 0 slots and no selection.
        assert_eq!(ov.set_filter_query("nonexistent_xyz"), 0);
        assert_eq!(ov.selected_window_id(), None);
        assert_eq!(ov.handle_key(OverviewKey::Enter), OverviewAction::None);
    }

    #[test]
    fn keyboard_arrow_navigation_enter_and_esc() {
        let cfg = OverviewConfig::default_for_screen(1600, 900);
        let mut ov = OverviewLayout::new(cfg);
        ov.open(0, sample_spaces(), make_windows(6));

        // Initial selection is window 1 (row 0, col 0).
        assert_eq!(ov.selected_window_id(), Some(1));

        // Right moves to window 2.
        assert_eq!(
            ov.handle_key(OverviewKey::Right),
            OverviewAction::SelectionChanged(2)
        );
        // Left wraps back to window 1, then to window 6.
        assert_eq!(
            ov.handle_key(OverviewKey::Left),
            OverviewAction::SelectionChanged(1)
        );
        assert_eq!(
            ov.handle_key(OverviewKey::Left),
            OverviewAction::SelectionChanged(6)
        );
        // Down/Up move vertically across rows.
        let before_up = ov.selected_window_id().unwrap();
        let up_action = ov.handle_key(OverviewKey::Up);
        assert!(matches!(up_action, OverviewAction::SelectionChanged(id) if id != before_up));

        // Enter activates the selected window and closes overview.
        let chosen = ov.selected_window_id().unwrap();
        assert_eq!(
            ov.handle_key(OverviewKey::Enter),
            OverviewAction::ActivateWindow(chosen)
        );
        assert!(!ov.is_active());

        // Re-open and test Esc dismiss.
        ov.open(0, sample_spaces(), make_windows(3));
        assert_eq!(ov.handle_key(OverviewKey::Esc), OverviewAction::Dismiss);
        assert!(!ov.is_active());
    }

    #[test]
    fn drag_to_space_drop_target_detection() {
        let cfg = OverviewConfig::default_for_screen(1600, 900);
        let mut ov = OverviewLayout::new(cfg);
        ov.open(0, sample_spaces(), make_windows(3));

        // Verify Space strip targets are non-overlapping and inside the strip.
        let strip = cfg.space_strip_rect();
        assert_eq!(ov.space_targets().len(), 4);
        for (i, a) in ov.space_targets().iter().enumerate() {
            assert!(strip.encloses(&a.rect));
            for b in ov.space_targets().iter().skip(i + 1) {
                assert!(!a.rect.intersects(&b.rect));
            }
        }

        // Start dragging window 2 from its thumbnail center.
        let (sx, sy) = ov.slots()[1].thumb_rect.center();
        assert_eq!(ov.begin_drag(sx, sy), Some(2));

        // Move pointer over Space 2 ("Web") in the top strip.
        let (tx, ty) = ov.space_targets()[2].rect.center();
        assert_eq!(ov.update_drag(tx, ty), Some(2));
        assert!(ov.space_targets()[2].hovered);
        assert!(!ov.space_targets()[1].hovered);

        // Drop onto Space 2 -> emits MoveWindowToSpace and removes window 2 from Space 0.
        assert_eq!(
            ov.end_drag(tx, ty),
            OverviewAction::MoveWindowToSpace {
                window_id: 2,
                target_space: 2,
            }
        );
        assert_eq!(ov.slots().len(), 2);
        assert!(ov.slots().iter().all(|s| s.window_id != 2));

        // Dropping onto the active Space (Space 0) is a no-op.
        let (sx0, sy0) = ov.slots()[0].thumb_rect.center();
        let (tx0, ty0) = ov.space_targets()[0].rect.center();
        assert_eq!(ov.begin_drag(sx0, sy0), Some(1));
        assert_eq!(ov.end_drag(tx0, ty0), OverviewAction::None);
        assert_eq!(ov.slots().len(), 2);
    }
}
