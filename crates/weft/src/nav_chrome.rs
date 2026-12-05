// SPDX-License-Identifier: GPL-3.0-only
//! Navigation chrome widgets: [`BreadcrumbBar`] for clickable POSIX/SexOS path
//! navigation with overflow ellipsis collapse, and [`ContextMenu`] for
//! structured popup menus with nested submenus, keyboard navigation, and
//! viewport edge-flip placement.

#![forbid(unsafe_code)]

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::ops::Range;

use crate::geom::{Point, Rect};
use crate::input::{Key, Nav};

// ============================================================================
// BreadcrumbBar
// ============================================================================

/// Default logical pixel width per character used by [`BreadcrumbMetrics`].
pub const DEFAULT_BREADCRUMB_CHAR_WIDTH: f32 = 8.0;
/// Default horizontal padding inside each breadcrumb segment (each side).
pub const DEFAULT_BREADCRUMB_PAD_X: f32 = 8.0;
/// Default width of the separator chevron between breadcrumb segments.
pub const DEFAULT_BREADCRUMB_SEPARATOR_WIDTH: f32 = 16.0;
/// Default width of the overflow ellipsis (`…`) chip.
pub const DEFAULT_BREADCRUMB_ELLIPSIS_WIDTH: f32 = 28.0;
/// Default height of the breadcrumb bar in logical pixels.
pub const DEFAULT_BREADCRUMB_HEIGHT: f32 = 28.0;

/// Layout metrics for [`BreadcrumbBar`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BreadcrumbMetrics {
    pub char_width_px: f32,
    pub segment_pad_x_px: f32,
    pub separator_width_px: f32,
    pub ellipsis_width_px: f32,
    pub height_px: f32,
}

impl Default for BreadcrumbMetrics {
    fn default() -> Self {
        Self {
            char_width_px: DEFAULT_BREADCRUMB_CHAR_WIDTH,
            segment_pad_x_px: DEFAULT_BREADCRUMB_PAD_X,
            separator_width_px: DEFAULT_BREADCRUMB_SEPARATOR_WIDTH,
            ellipsis_width_px: DEFAULT_BREADCRUMB_ELLIPSIS_WIDTH,
            height_px: DEFAULT_BREADCRUMB_HEIGHT,
        }
    }
}

impl BreadcrumbMetrics {
    /// Estimates the logical pixel width of a segment label including padding.
    pub fn measure_segment(&self, label: &str) -> f32 {
        let chars = label.chars().count() as f32;
        chars * self.char_width_px + 2.0 * self.segment_pad_x_px
    }
}

/// A single parsed path segment in a [`BreadcrumbBar`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BreadcrumbSegment {
    /// Zero-based index in the full path.
    pub index: usize,
    /// Display label for this segment (e.g. `"/"`, `"sexfiles:/"`, `"home"`).
    pub label: String,
    /// Resolved path if the user clicks this segment.
    pub path: String,
    /// Whether this segment is the root/prefix segment.
    pub is_root: bool,
    /// Whether this segment is the final (current) segment.
    pub is_current: bool,
}

/// A visible item in a laid-out [`BreadcrumbBar`].
#[derive(Clone, Debug, PartialEq)]
pub enum BreadcrumbItem {
    /// A clickable path segment.
    Segment {
        index: usize,
        label: String,
        path: String,
        rect: Rect,
        is_root: bool,
        is_current: bool,
    },
    /// An overflow ellipsis (`…`) collapsing one or more middle segments.
    Ellipsis {
        rect: Rect,
        hidden_range: Range<usize>,
    },
}

impl BreadcrumbItem {
    pub fn rect(&self) -> Rect {
        match self {
            BreadcrumbItem::Segment { rect, .. } | BreadcrumbItem::Ellipsis { rect, .. } => *rect,
        }
    }
}

/// Computed layout of a [`BreadcrumbBar`] for a given width budget.
#[derive(Clone, Debug, PartialEq)]
pub struct BreadcrumbLayout {
    pub items: Vec<BreadcrumbItem>,
    pub collapsed: bool,
    pub total_width_px: f32,
    pub max_width_px: f32,
}

impl BreadcrumbLayout {
    /// Returns the item hit by `point`, if any.
    pub fn hit_test(&self, point: Point) -> Option<&BreadcrumbItem> {
        self.items.iter().find(|item| item.rect().contains(point))
    }
}

/// Outcome of clicking a point in a [`BreadcrumbBar`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BreadcrumbClick {
    /// Clicked a concrete path segment; contains its index and resolved target path.
    Segment { index: usize, path: String },
    /// Clicked the overflow ellipsis; contains the hidden middle segments.
    Ellipsis { hidden: Vec<BreadcrumbSegment> },
}

/// Clickable path bar supporting POSIX (`/a/b/c`), SexOS volume/scheme
/// (`sexfiles:/home/user`, `linen://objects/42`), and relative (`a/b/c`) paths,
/// with overflow ellipsis collapse and click-to-truncate path resolution.
#[derive(Clone, Debug, PartialEq)]
pub struct BreadcrumbBar {
    raw_path: String,
    segments: Vec<BreadcrumbSegment>,
    metrics: BreadcrumbMetrics,
}

impl BreadcrumbBar {
    /// Creates a new `BreadcrumbBar` parsed from a POSIX or SexOS path.
    pub fn new(path: &str) -> Self {
        let segments = parse_path_segments(path);
        Self {
            raw_path: path.to_string(),
            segments,
            metrics: BreadcrumbMetrics::default(),
        }
    }

    /// Overrides the layout metrics used when computing overflow collapse.
    pub fn with_metrics(mut self, metrics: BreadcrumbMetrics) -> Self {
        self.metrics = metrics;
        self
    }

    /// Updates the current path and re-parses segments.
    pub fn set_path(&mut self, path: &str) {
        self.raw_path = path.to_string();
        self.segments = parse_path_segments(path);
    }

    /// Returns the current normalized path (or the raw path if empty).
    pub fn current_path(&self) -> &str {
        self.segments
            .last()
            .map(|s| s.path.as_str())
            .unwrap_or(self.raw_path.as_str())
    }

    /// Returns all parsed segments in order from root to current.
    pub fn segments(&self) -> &[BreadcrumbSegment] {
        &self.segments
    }

    /// Resolves clicking segment `index` to its truncated target path.
    pub fn resolve_click(&self, index: usize) -> Option<&str> {
        self.segments.get(index).map(|s| s.path.as_str())
    }

    /// Truncates the bar's path to the segment at `index` and returns the new path.
    pub fn navigate_to(&mut self, index: usize) -> Option<&str> {
        let target = self.segments.get(index)?.path.clone();
        self.set_path(&target);
        Some(self.current_path())
    }

    /// Resolves a pointer click at `point` using a computed [`BreadcrumbLayout`].
    pub fn click_at(&self, layout: &BreadcrumbLayout, point: Point) -> Option<BreadcrumbClick> {
        match layout.hit_test(point)? {
            BreadcrumbItem::Segment { index, path, .. } => Some(BreadcrumbClick::Segment {
                index: *index,
                path: path.clone(),
            }),
            BreadcrumbItem::Ellipsis { hidden_range, .. } => {
                let hidden = self
                    .segments
                    .get(hidden_range.clone())
                    .map(|slice| slice.to_vec())
                    .unwrap_or_default();
                Some(BreadcrumbClick::Ellipsis { hidden })
            }
        }
    }

    /// Lays out the breadcrumb bar within `max_width_px`, collapsing middle
    /// segments into an ellipsis (`…`) if the full path exceeds `max_width_px`.
    pub fn layout(&self, max_width_px: f32) -> BreadcrumbLayout {
        let metrics = self.metrics;
        self.layout_with_measure(max_width_px, |label| metrics.measure_segment(label))
    }

    /// Lays out the breadcrumb bar using a custom label width measurement function.
    pub fn layout_with_measure<F>(&self, max_width_px: f32, mut measure: F) -> BreadcrumbLayout
    where
        F: FnMut(&str) -> f32,
    {
        let budget = max_width_px.max(0.0);
        let sep_w = self.metrics.separator_width_px.max(0.0);
        let ell_w = self.metrics.ellipsis_width_px.max(0.0);
        let h = self.metrics.height_px.max(0.0);

        if self.segments.is_empty() {
            return BreadcrumbLayout {
                items: Vec::new(),
                collapsed: false,
                total_width_px: 0.0,
                max_width_px: budget,
            };
        }

        let widths: Vec<f32> = self
            .segments
            .iter()
            .map(|s| measure(&s.label).max(0.0))
            .collect();

        let full_width = sum_with_seps(&widths, sep_w);
        if full_width <= budget || self.segments.len() == 1 {
            let mut items = Vec::with_capacity(self.segments.len());
            let mut x = 0.0;
            for (i, seg) in self.segments.iter().enumerate() {
                if i > 0 {
                    x += sep_w;
                }
                let w = if self.segments.len() == 1 && widths[i] > budget && budget > 0.0 {
                    budget
                } else {
                    widths[i]
                };
                items.push(BreadcrumbItem::Segment {
                    index: seg.index,
                    label: seg.label.clone(),
                    path: seg.path.clone(),
                    rect: Rect::new(x, 0.0, w, h),
                    is_root: seg.is_root,
                    is_current: seg.is_current,
                });
                x += w;
            }
            return BreadcrumbLayout {
                items,
                collapsed: false,
                total_width_px: x,
                max_width_px: budget,
            };
        }

        // Exceeds budget and has >= 2 segments.
        // Strategy: keep root (index 0) + ellipsis + as many trailing segments as fit.
        // Always keep at least the final (current) segment.
        let n = self.segments.len();
        let last_idx = n - 1;
        let root_w = widths[0];
        let last_w = widths[last_idx];

        // Check if we can include root + ellipsis + last_segment.
        let min_with_root = root_w + sep_w + ell_w + sep_w + last_w;
        let (show_root, mut used, mut tail_start) = if min_with_root <= budget {
            (true, min_with_root, last_idx)
        } else if ell_w + sep_w + last_w <= budget {
            // Too narrow for root + ellipsis + last, so collapse root into ellipsis too.
            (false, ell_w + sep_w + last_w, last_idx)
        } else {
            // Extremely narrow: show ellipsis + clamped last if possible, else clamped last only.
            let mut items = Vec::new();
            let w = last_w.min(budget);
            let last_seg = &self.segments[last_idx];
            items.push(BreadcrumbItem::Segment {
                index: last_seg.index,
                label: last_seg.label.clone(),
                path: last_seg.path.clone(),
                rect: Rect::new(0.0, 0.0, w, h),
                is_root: last_seg.is_root,
                is_current: last_seg.is_current,
            });
            return BreadcrumbLayout {
                items,
                collapsed: true,
                total_width_px: w,
                max_width_px: budget,
            };
        };

        // Greedily pull in more trailing segments from right to left while they fit.
        // Leave at least 1 segment hidden inside the ellipsis so the ellipsis isn't empty.
        let min_tail_start = if show_root { 2 } else { 1 };
        while tail_start > min_tail_start {
            let candidate = tail_start - 1;
            let extra = widths[candidate] + sep_w;
            if used + extra <= budget {
                used += extra;
                tail_start = candidate;
            } else {
                break;
            }
        }

        let hidden_start = if show_root { 1 } else { 0 };
        let hidden_range = hidden_start..tail_start;

        let mut items = Vec::new();
        let mut x = 0.0;

        if show_root {
            let root = &self.segments[0];
            items.push(BreadcrumbItem::Segment {
                index: root.index,
                label: root.label.clone(),
                path: root.path.clone(),
                rect: Rect::new(x, 0.0, root_w, h),
                is_root: root.is_root,
                is_current: root.is_current,
            });
            x += root_w + sep_w;
        }

        if !hidden_range.is_empty() {
            items.push(BreadcrumbItem::Ellipsis {
                rect: Rect::new(x, 0.0, ell_w, h),
                hidden_range,
            });
            x += ell_w + sep_w;
        }

        for i in tail_start..n {
            if i > tail_start {
                x += sep_w;
            }
            let seg = &self.segments[i];
            let w = widths[i];
            items.push(BreadcrumbItem::Segment {
                index: seg.index,
                label: seg.label.clone(),
                path: seg.path.clone(),
                rect: Rect::new(x, 0.0, w, h),
                is_root: seg.is_root,
                is_current: seg.is_current,
            });
            x += w;
        }

        BreadcrumbLayout {
            items,
            collapsed: true,
            total_width_px: x,
            max_width_px: budget,
        }
    }
}

fn sum_with_seps(widths: &[f32], sep_w: f32) -> f32 {
    if widths.is_empty() {
        return 0.0;
    }
    let sum: f32 = widths.iter().copied().sum();
    sum + sep_w * (widths.len() - 1) as f32
}

/// Parses a POSIX (`/a/b/c`), SexOS scheme (`sexfiles:/home/user`,
/// `linen://objects/42`), or relative (`a/b/c`) path into clickable segments.
pub fn parse_path_segments(raw: &str) -> Vec<BreadcrumbSegment> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let mut segments: Vec<BreadcrumbSegment> = Vec::new();

    // Detect SexOS scheme prefixes: `scheme://...` or `scheme:/...`.
    let (prefix, rest, is_abs) = if let Some(idx) = trimmed.find("://") {
        let scheme = &trimmed[..idx];
        if !scheme.is_empty() && !scheme.contains('/') {
            let pfx = alloc::format!("{}://", scheme);
            (Some(pfx), &trimmed[idx + 3..], true)
        } else {
            (None, trimmed, trimmed.starts_with('/'))
        }
    } else if let Some(idx) = trimmed.find(":/") {
        let scheme = &trimmed[..idx];
        if !scheme.is_empty() && !scheme.contains('/') {
            let pfx = alloc::format!("{}:/", scheme);
            (Some(pfx), &trimmed[idx + 2..], true)
        } else {
            (None, trimmed, trimmed.starts_with('/'))
        }
    } else if trimmed.starts_with('/') {
        (Some(String::from("/")), &trimmed[1..], true)
    } else {
        (None, trimmed, false)
    };

    let mut accum = String::new();
    if let Some(root) = prefix {
        accum.push_str(&root);
        segments.push(BreadcrumbSegment {
            index: 0,
            label: root.clone(),
            path: root,
            is_root: true,
            is_current: false,
        });
    }

    for part in rest.split('/').filter(|p| !p.is_empty() && *p != ".") {
        if !accum.is_empty() && !accum.ends_with('/') {
            accum.push('/');
        }
        accum.push_str(part);
        let idx = segments.len();
        segments.push(BreadcrumbSegment {
            index: idx,
            label: part.to_string(),
            path: accum.clone(),
            is_root: !is_abs && idx == 0,
            is_current: false,
        });
    }

    if let Some(last) = segments.last_mut() {
        last.is_current = true;
    }

    segments
}

// ============================================================================
// ContextMenu
// ============================================================================

/// Default height of a clickable menu row in logical pixels.
pub const DEFAULT_MENU_ROW_HEIGHT: f32 = 28.0;
/// Default height of a menu separator in logical pixels.
pub const DEFAULT_MENU_SEPARATOR_HEIGHT: f32 = 9.0;
/// Default vertical padding at top and bottom of a menu panel.
pub const DEFAULT_MENU_PAD_Y: f32 = 4.0;
/// Default horizontal padding inside a menu panel (each side).
pub const DEFAULT_MENU_PAD_X: f32 = 12.0;
/// Default minimum width of a context menu in logical pixels.
pub const DEFAULT_MENU_MIN_WIDTH: f32 = 160.0;
/// Default logical pixel width per character in menu labels/shortcuts.
pub const DEFAULT_MENU_CHAR_WIDTH: f32 = 7.5;
/// Default gap between item label and shortcut hint / submenu arrow.
pub const DEFAULT_MENU_SHORTCUT_GAP: f32 = 24.0;

/// Layout metrics for [`ContextMenu`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuMetrics {
    pub row_height: f32,
    pub separator_height: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    pub min_width: f32,
    pub char_width: f32,
    pub shortcut_gap: f32,
}

impl Default for MenuMetrics {
    fn default() -> Self {
        Self {
            row_height: DEFAULT_MENU_ROW_HEIGHT,
            separator_height: DEFAULT_MENU_SEPARATOR_HEIGHT,
            pad_x: DEFAULT_MENU_PAD_X,
            pad_y: DEFAULT_MENU_PAD_Y,
            min_width: DEFAULT_MENU_MIN_WIDTH,
            char_width: DEFAULT_MENU_CHAR_WIDTH,
            shortcut_gap: DEFAULT_MENU_SHORTCUT_GAP,
        }
    }
}

/// An entry in a [`ContextMenu`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextMenuItem {
    /// A clickable command/action row.
    Action {
        id: String,
        label: String,
        shortcut: Option<String>,
        icon: Option<String>,
        enabled: bool,
        checked: Option<bool>,
    },
    /// A nested submenu row.
    Submenu {
        id: String,
        label: String,
        icon: Option<String>,
        enabled: bool,
        items: Vec<ContextMenuItem>,
    },
    /// A visual divider line (skipped during keyboard navigation).
    Separator,
}

impl ContextMenuItem {
    /// Creates an enabled action item.
    pub fn action(id: &str, label: &str) -> Self {
        Self::Action {
            id: id.to_string(),
            label: label.to_string(),
            shortcut: None,
            icon: None,
            enabled: true,
            checked: None,
        }
    }

    /// Creates an enabled submenu item containing `items`.
    pub fn submenu(id: &str, label: &str, items: Vec<ContextMenuItem>) -> Self {
        Self::Submenu {
            id: id.to_string(),
            label: label.to_string(),
            icon: None,
            enabled: true,
            items,
        }
    }

    /// Creates a separator entry.
    pub fn separator() -> Self {
        Self::Separator
    }

    /// Attaches a shortcut hint (e.g. `"Ctrl+C"`) to an action item.
    pub fn shortcut(mut self, hint: &str) -> Self {
        if let Self::Action { shortcut, .. } = &mut self {
            *shortcut = Some(hint.to_string());
        }
        self
    }

    /// Attaches an icon name to an action or submenu item.
    pub fn icon(mut self, name: &str) -> Self {
        match &mut self {
            Self::Action { icon, .. } | Self::Submenu { icon, .. } => {
                *icon = Some(name.to_string());
            }
            Self::Separator => {}
        }
        self
    }

    /// Sets the enabled state of an action or submenu item.
    pub fn enabled(mut self, on: bool) -> Self {
        match &mut self {
            Self::Action { enabled, .. } | Self::Submenu { enabled, .. } => *enabled = on,
            Self::Separator => {}
        }
        self
    }

    /// Marks an action or submenu item as disabled.
    pub fn disabled(self) -> Self {
        self.enabled(false)
    }

    /// Sets the checked state of an action item.
    pub fn checked(mut self, on: bool) -> Self {
        if let Self::Action { checked, .. } = &mut self {
            *checked = Some(on);
        }
        self
    }

    /// Returns `true` if keyboard navigation can highlight this entry.
    pub fn is_selectable(&self) -> bool {
        match self {
            Self::Action { enabled, .. } | Self::Submenu { enabled, .. } => *enabled,
            Self::Separator => false,
        }
    }

    /// Returns `true` if this entry is an enabled submenu.
    pub fn is_openable_submenu(&self) -> bool {
        matches!(self, Self::Submenu { enabled: true, .. })
    }
}

/// Result of placing a context menu or submenu inside a viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuPlacement {
    /// Final clamped rectangle guaranteed to lie within the viewport (when it fits).
    pub rect: Rect,
    /// `true` if the menu flipped horizontally (to the left of the anchor/parent).
    pub flipped_x: bool,
    /// `true` if the menu flipped vertically (above the anchor/parent).
    pub flipped_y: bool,
}

/// Places a popup menu of `menu_size = (width, height)` anchored at `anchor`
/// inside `viewport`, flipping horizontally/vertically when it would clip
/// past the right or bottom edges and clamping so it never clips off-screen.
pub fn place_in_viewport(anchor: Point, menu_size: (f32, f32), viewport: Rect) -> MenuPlacement {
    let w = menu_size.0.max(0.0);
    let h = menu_size.1.max(0.0);

    let mut x = anchor.x;
    let mut flipped_x = false;
    if x + w > viewport.right() {
        x = anchor.x - w;
        flipped_x = true;
    }
    let max_x = (viewport.right() - w).max(viewport.x);
    x = x.clamp(viewport.x, max_x);

    let mut y = anchor.y;
    let mut flipped_y = false;
    if y + h > viewport.bottom() {
        y = anchor.y - h;
        flipped_y = true;
    }
    let max_y = (viewport.bottom() - h).max(viewport.y);
    y = y.clamp(viewport.y, max_y);

    MenuPlacement {
        rect: Rect::new(x, y, w.min(viewport.w.max(0.0)), h.min(viewport.h.max(0.0))),
        flipped_x,
        flipped_y,
    }
}

/// Places a nested submenu of `submenu_size = (width, height)` next to
/// `parent_item_rect` inside `viewport`, flipping to the left or upward if it
/// would overflow the right or bottom edge of `viewport`.
pub fn place_submenu_in_viewport(
    parent_item_rect: Rect,
    submenu_size: (f32, f32),
    viewport: Rect,
) -> MenuPlacement {
    let w = submenu_size.0.max(0.0);
    let h = submenu_size.1.max(0.0);

    let mut x = parent_item_rect.right();
    let mut flipped_x = false;
    if x + w > viewport.right() {
        x = parent_item_rect.x - w;
        flipped_x = true;
    }
    let max_x = (viewport.right() - w).max(viewport.x);
    x = x.clamp(viewport.x, max_x);

    let mut y = parent_item_rect.y;
    let mut flipped_y = false;
    if y + h > viewport.bottom() {
        y = parent_item_rect.bottom() - h;
        flipped_y = true;
    }
    let max_y = (viewport.bottom() - h).max(viewport.y);
    y = y.clamp(viewport.y, max_y);

    MenuPlacement {
        rect: Rect::new(x, y, w.min(viewport.w.max(0.0)), h.min(viewport.h.max(0.0))),
        flipped_x,
        flipped_y,
    }
}

/// Outcome of feeding a keyboard or interaction event to a [`ContextMenu`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextMenuAction {
    /// No state change or ignored key.
    None,
    /// Highlight moved or submenu opened/closed.
    Changed,
    /// An enabled action item was activated; the menu is now closed.
    Triggered(String),
    /// The menu was dismissed (e.g. Escape); the menu is now closed.
    Dismissed,
}

/// A structured popup context menu with nested submenus, keyboard navigation
/// (`Up`/`Down`/`Right`/`Left`/`Enter`/`Esc`, skipping disabled items and
/// separators), and viewport edge-flip placement.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextMenu {
    items: Vec<ContextMenuItem>,
    open: bool,
    anchor: Point,
    /// Active item index at each open menu depth.
    /// `focus_stack[0]` is the active index in the root menu;
    /// `focus_stack[d]` (for `d >= 1`) is the active index in the opened submenu
    /// owned by item `focus_stack[d - 1]` of depth `d - 1`.
    focus_stack: Vec<Option<usize>>,
}

impl Default for ContextMenu {
    fn default() -> Self {
        Self::new()
    }
}

impl ContextMenu {
    /// Creates an empty, closed `ContextMenu`.
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            open: false,
            anchor: Point::new(0.0, 0.0),
            focus_stack: Vec::new(),
        }
    }

    /// Appends a [`ContextMenuItem`] to the root menu.
    pub fn item(mut self, item: ContextMenuItem) -> Self {
        self.items.push(item);
        self
    }

    /// Appends an enabled action item to the root menu.
    pub fn action(self, id: &str, label: &str) -> Self {
        self.item(ContextMenuItem::action(id, label))
    }

    /// Appends a separator to the root menu.
    pub fn separator(self) -> Self {
        self.item(ContextMenuItem::Separator)
    }

    /// Appends an enabled submenu to the root menu.
    pub fn submenu(self, id: &str, label: &str, items: Vec<ContextMenuItem>) -> Self {
        self.item(ContextMenuItem::submenu(id, label, items))
    }

    /// Returns the root items.
    pub fn items(&self) -> &[ContextMenuItem] {
        &self.items
    }

    /// Opens the context menu at `anchor`, resetting submenu depth and
    /// highlighting the first enabled item if any.
    pub fn open_at(&mut self, anchor: Point) {
        self.open = true;
        self.anchor = anchor;
        self.focus_stack.clear();
        self.focus_stack.push(first_selectable(&self.items));
    }

    /// Closes the context menu and clears all submenu state.
    pub fn close(&mut self) {
        self.open = false;
        self.focus_stack.clear();
    }

    /// Whether the context menu is currently open.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The anchor point passed to [`Self::open_at`].
    pub fn anchor(&self) -> Point {
        self.anchor
    }

    /// Current submenu nesting depth (0 when only the root menu is open).
    pub fn submenu_depth(&self) -> usize {
        self.focus_stack.len().saturating_sub(1)
    }

    /// Returns the active item index at each open menu level (root first).
    pub fn focus_path(&self) -> &[Option<usize>] {
        &self.focus_stack
    }

    /// Returns the currently highlighted item in the deepest open menu, if any.
    pub fn active_item(&self) -> Option<&ContextMenuItem> {
        if !self.open || self.focus_stack.is_empty() {
            return None;
        }
        let items = self.items_at_depth(self.focus_stack.len() - 1)?;
        let idx = (*self.focus_stack.last()?)?;
        items.get(idx)
    }

    /// Measures the logical pixel `(width, height)` of the root menu.
    pub fn measure(&self, metrics: &MenuMetrics) -> (f32, f32) {
        measure_items(&self.items, metrics)
    }

    /// Computes edge-flipped placement for the root menu at its current anchor.
    pub fn place_in_viewport(&self, viewport: Rect, metrics: &MenuMetrics) -> MenuPlacement {
        let size = self.measure(metrics);
        place_in_viewport(self.anchor, size, viewport)
    }

    /// Handles a Weft [`Key`] event.
    pub fn handle_key(&mut self, key: Key) -> ContextMenuAction {
        match key.nav() {
            Some(nav) => self.handle_nav(nav),
            None => ContextMenuAction::None,
        }
    }

    /// Handles a navigation key (`Up`, `Down`, `Right`, `Left`, `Enter`,
    /// `Escape`, `Home`, `End`, `Space`).
    pub fn handle_nav(&mut self, nav: Nav) -> ContextMenuAction {
        if !self.open {
            return ContextMenuAction::None;
        }
        if self.focus_stack.is_empty() {
            self.focus_stack.push(first_selectable(&self.items));
        }

        match nav {
            Nav::Escape => {
                self.close();
                ContextMenuAction::Dismissed
            }
            Nav::Down => self.move_focus(1),
            Nav::Up => self.move_focus(-1),
            Nav::Home => {
                let depth = self.focus_stack.len() - 1;
                let next = self.items_at_depth(depth).and_then(first_selectable);
                if let Some(slot) = self.focus_stack.last_mut() {
                    if *slot != next {
                        *slot = next;
                        return ContextMenuAction::Changed;
                    }
                }
                ContextMenuAction::None
            }
            Nav::End => {
                let depth = self.focus_stack.len() - 1;
                let next = self.items_at_depth(depth).and_then(last_selectable);
                if let Some(slot) = self.focus_stack.last_mut() {
                    if *slot != next {
                        *slot = next;
                        return ContextMenuAction::Changed;
                    }
                }
                ContextMenuAction::None
            }
            Nav::Right => self.open_active_submenu(),
            Nav::Left => {
                if self.focus_stack.len() > 1 {
                    self.focus_stack.pop();
                    ContextMenuAction::Changed
                } else {
                    ContextMenuAction::None
                }
            }
            Nav::Enter | Nav::Space => {
                let action_id = match self.active_item() {
                    Some(ContextMenuItem::Action { id, enabled: true, .. }) => Some(id.clone()),
                    Some(ContextMenuItem::Submenu { enabled: true, .. }) => {
                        return self.open_active_submenu();
                    }
                    _ => None,
                };
                if let Some(id) = action_id {
                    self.close();
                    ContextMenuAction::Triggered(id)
                } else {
                    ContextMenuAction::None
                }
            }
            _ => ContextMenuAction::None,
        }
    }

    fn move_focus(&mut self, delta: isize) -> ContextMenuAction {
        let depth = self.focus_stack.len() - 1;
        let current = self.focus_stack[depth];
        let next = match self.items_at_depth(depth) {
            Some(items) => step_selectable(items, current, delta),
            None => None,
        };
        if next != current {
            self.focus_stack[depth] = next;
            ContextMenuAction::Changed
        } else {
            ContextMenuAction::None
        }
    }

    fn open_active_submenu(&mut self) -> ContextMenuAction {
        let child_first = match self.active_item() {
            Some(ContextMenuItem::Submenu {
                enabled: true,
                items,
                ..
            }) => Some(first_selectable(items)),
            _ => None,
        };
        if let Some(first) = child_first {
            self.focus_stack.push(first);
            ContextMenuAction::Changed
        } else {
            ContextMenuAction::None
        }
    }

    fn items_at_depth(&self, depth: usize) -> Option<&[ContextMenuItem]> {
        let mut items: &[ContextMenuItem] = &self.items;
        for d in 0..depth {
            let parent_idx = (*self.focus_stack.get(d)?)?;
            match items.get(parent_idx)? {
                ContextMenuItem::Submenu {
                    enabled: true,
                    items: children,
                    ..
                } => items = children,
                _ => return None,
            }
        }
        Some(items)
    }
}

/// Measures a slice of [`ContextMenuItem`]s using `metrics`.
pub fn measure_items(items: &[ContextMenuItem], metrics: &MenuMetrics) -> (f32, f32) {
    let mut max_row_w = metrics.min_width;
    let mut total_h = 2.0 * metrics.pad_y;

    for item in items {
        match item {
            ContextMenuItem::Separator => {
                total_h += metrics.separator_height;
            }
            ContextMenuItem::Action {
                label, shortcut, ..
            } => {
                total_h += metrics.row_height;
                let mut w = 2.0 * metrics.pad_x + label.chars().count() as f32 * metrics.char_width;
                if let Some(sc) = shortcut {
                    w += metrics.shortcut_gap + sc.chars().count() as f32 * metrics.char_width;
                }
                if w > max_row_w {
                    max_row_w = w;
                }
            }
            ContextMenuItem::Submenu { label, .. } => {
                total_h += metrics.row_height;
                let w = 2.0 * metrics.pad_x
                    + label.chars().count() as f32 * metrics.char_width
                    + metrics.shortcut_gap
                    + metrics.char_width; // submenu arrow `▸`
                if w > max_row_w {
                    max_row_w = w;
                }
            }
        }
    }

    (max_row_w, total_h)
}

fn first_selectable(items: &[ContextMenuItem]) -> Option<usize> {
    items.iter().position(ContextMenuItem::is_selectable)
}

fn last_selectable(items: &[ContextMenuItem]) -> Option<usize> {
    items.iter().rposition(ContextMenuItem::is_selectable)
}

fn step_selectable(items: &[ContextMenuItem], current: Option<usize>, delta: isize) -> Option<usize> {
    let len = items.len();
    if len == 0 {
        return None;
    }
    let start = match current {
        Some(i) if i < len => i,
        _ => {
            return if delta >= 0 {
                first_selectable(items)
            } else {
                last_selectable(items)
            };
        }
    };
    for step in 1..=len {
        let idx = if delta >= 0 {
            (start + step) % len
        } else {
            (start + len - (step % len)) % len
        };
        if items[idx].is_selectable() {
            return Some(idx);
        }
    }
    None
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::code;
    use alloc::vec;

    #[test]
    fn breadcrumb_parses_posix_sexos_and_relative_paths() {
        let posix = BreadcrumbBar::new("/home/andreas/projects/sexos/");
        let labels: Vec<&str> = posix.segments().iter().map(|s| s.label.as_str()).collect();
        let paths: Vec<&str> = posix.segments().iter().map(|s| s.path.as_str()).collect();
        assert_eq!(labels, vec!["/", "home", "andreas", "projects", "sexos"]);
        assert_eq!(
            paths,
            vec![
                "/",
                "/home",
                "/home/andreas",
                "/home/andreas/projects",
                "/home/andreas/projects/sexos",
            ]
        );
        assert!(posix.segments()[0].is_root);
        assert!(posix.segments().last().unwrap().is_current);

        let sexfiles = BreadcrumbBar::new("sexfiles:/home/andreas//docs");
        let sf_paths: Vec<&str> = sexfiles.segments().iter().map(|s| s.path.as_str()).collect();
        assert_eq!(
            sf_paths,
            vec![
                "sexfiles:/",
                "sexfiles:/home",
                "sexfiles:/home/andreas",
                "sexfiles:/home/andreas/docs",
            ]
        );

        let linen = BreadcrumbBar::new("linen://objects/42/meta");
        let ln_paths: Vec<&str> = linen.segments().iter().map(|s| s.path.as_str()).collect();
        assert_eq!(
            ln_paths,
            vec![
                "linen://",
                "linen://objects",
                "linen://objects/42",
                "linen://objects/42/meta",
            ]
        );

        let rel = BreadcrumbBar::new("crates/weft/src/nav_chrome.rs");
        assert_eq!(rel.resolve_click(0), Some("crates"));
        assert_eq!(rel.resolve_click(2), Some("crates/weft/src"));
        assert_eq!(rel.resolve_click(99), None);
    }

    #[test]
    fn breadcrumb_overflow_ellipsis_collapse_and_click_resolution() {
        let mut bar = BreadcrumbBar::new("/home/andreas/projects/sexos/crates/weft/src");
        // Wide budget: no collapse.
        let wide = bar.layout(1000.0);
        assert!(!wide.collapsed);
        assert_eq!(wide.items.len(), 8);

        // Constrained budget: collapses middle segments into Ellipsis while
        // keeping root and current segment within budget.
        let tight = bar.layout(220.0);
        assert!(tight.collapsed);
        assert!(tight.total_width_px <= 220.0);
        assert!(matches!(tight.items.first(), Some(BreadcrumbItem::Segment { index: 0, .. })));
        assert!(tight
            .items
            .iter()
            .any(|i| matches!(i, BreadcrumbItem::Ellipsis { .. })));
        assert!(matches!(
            tight.items.last(),
            Some(BreadcrumbItem::Segment { is_current: true, label, .. }) if label == "src"
        ));

        // Clicking the ellipsis returns the hidden middle segments.
        let ell = tight
            .items
            .iter()
            .find(|i| matches!(i, BreadcrumbItem::Ellipsis { .. }))
            .unwrap();
        let click = bar.click_at(&tight, ell.rect().center()).unwrap();
        match click {
            BreadcrumbClick::Ellipsis { hidden } => {
                assert!(!hidden.is_empty());
                assert_eq!(hidden[0].label, "home");
            }
            other => panic!("expected Ellipsis click, got {:?}", other),
        }

        // Clicking root resolves to "/" and navigate_to truncates the bar.
        let root_click = bar.click_at(&tight, tight.items[0].rect().center()).unwrap();
        assert_eq!(
            root_click,
            BreadcrumbClick::Segment {
                index: 0,
                path: String::from("/"),
            }
        );
        assert_eq!(bar.navigate_to(3), Some("/home/andreas/projects"));
        assert_eq!(bar.segments().len(), 4);
    }

    #[test]
    fn context_menu_keyboard_nav_skips_disabled_separators_and_handles_submenus() {
        let mut menu = ContextMenu::new()
            .item(ContextMenuItem::action("cut", "Cut").shortcut("Ctrl+X").disabled())
            .separator()
            .item(ContextMenuItem::action("copy", "Copy").shortcut("Ctrl+C"))
            .item(ContextMenuItem::separator())
            .item(ContextMenuItem::submenu(
                "open_with",
                "Open With",
                vec![
                    ContextMenuItem::action("quil", "Quil").disabled(),
                    ContextMenuItem::separator(),
                    ContextMenuItem::action("jot", "Jot"),
                    ContextMenuItem::action("spindle", "Spindle"),
                ],
            ))
            .item(ContextMenuItem::action("delete", "Delete").disabled())
            .item(ContextMenuItem::action("props", "Properties"));

        menu.open_at(Point::new(100.0, 100.0));
        // Initial highlight skips disabled "cut" and separator, landing on "copy" (index 2).
        assert_eq!(menu.focus_path(), &[Some(2)]);

        // Down skips separator (3) -> lands on "open_with" submenu (4).
        assert_eq!(menu.handle_key(Key::new(code::DOWN)), ContextMenuAction::Changed);
        assert_eq!(menu.focus_path(), &[Some(4)]);

        // Right opens submenu and highlights first enabled child ("jot", index 2).
        assert_eq!(menu.handle_key(Key::new(code::RIGHT)), ContextMenuAction::Changed);
        assert_eq!(menu.submenu_depth(), 1);
        assert_eq!(menu.focus_path(), &[Some(4), Some(2)]);

        // Down inside submenu moves to "spindle" (index 3).
        assert_eq!(menu.handle_key(Key::new(code::DOWN)), ContextMenuAction::Changed);
        assert_eq!(menu.focus_path(), &[Some(4), Some(3)]);

        // Left closes submenu, restoring focus to "open_with" (index 4).
        assert_eq!(menu.handle_key(Key::new(code::LEFT)), ContextMenuAction::Changed);
        assert_eq!(menu.submenu_depth(), 0);
        assert_eq!(menu.focus_path(), &[Some(4)]);

        // Down skips disabled "delete" (5) -> lands on "props" (6).
        assert_eq!(menu.handle_key(Key::new(code::DOWN)), ContextMenuAction::Changed);
        assert_eq!(menu.focus_path(), &[Some(6)]);

        // Down wraps around, skipping disabled "cut" (0) and separator (1) -> "copy" (2).
        assert_eq!(menu.handle_key(Key::new(code::DOWN)), ContextMenuAction::Changed);
        assert_eq!(menu.focus_path(), &[Some(2)]);

        // Up wraps back to "props" (6).
        assert_eq!(menu.handle_key(Key::new(code::UP)), ContextMenuAction::Changed);
        assert_eq!(menu.focus_path(), &[Some(6)]);

        // Enter triggers "props" and closes menu.
        assert_eq!(
            menu.handle_key(Key::new(code::ENTER)),
            ContextMenuAction::Triggered(String::from("props"))
        );
        assert!(!menu.is_open());

        // Reopen and press Escape -> Dismissed.
        menu.open_at(Point::new(50.0, 50.0));
        assert_eq!(menu.handle_key(Key::new(code::ESCAPE)), ContextMenuAction::Dismissed);
        assert!(!menu.is_open());
    }

    #[test]
    fn context_menu_viewport_edge_flip_never_clips_offscreen() {
        let viewport = Rect::new(0.0, 0.0, 800.0, 600.0);
        let menu_size = (200.0, 150.0);

        // Inside viewport: no flip.
        let normal = place_in_viewport(Point::new(100.0, 100.0), menu_size, viewport);
        assert_eq!(normal.rect, Rect::new(100.0, 100.0, 200.0, 150.0));
        assert!(!normal.flipped_x && !normal.flipped_y);

        // Near bottom-right corner: flips both X and Y.
        let br = place_in_viewport(Point::new(750.0, 560.0), menu_size, viewport);
        assert!(br.flipped_x && br.flipped_y);
        assert_eq!(br.rect, Rect::new(550.0, 410.0, 200.0, 150.0));
        assert!(br.rect.x >= viewport.x && br.rect.right() <= viewport.right());
        assert!(br.rect.y >= viewport.y && br.rect.bottom() <= viewport.bottom());

        // Anchor near right edge in a tiny viewport where flip would go negative: clamps to 0.
        let tiny_vp = Rect::new(10.0, 20.0, 250.0, 200.0);
        let clamped = place_in_viewport(Point::new(100.0, 100.0), (200.0, 150.0), tiny_vp);
        assert!(clamped.rect.x >= tiny_vp.x && clamped.rect.right() <= tiny_vp.right());
        assert!(clamped.rect.y >= tiny_vp.y && clamped.rect.bottom() <= tiny_vp.bottom());

        // Submenu flips left when parent is near right edge and upward near bottom.
        let parent_row = Rect::new(620.0, 520.0, 170.0, 28.0);
        let sub = place_submenu_in_viewport(parent_row, (180.0, 140.0), viewport);
        assert!(sub.flipped_x && sub.flipped_y);
        assert_eq!(sub.rect.right(), parent_row.x);
        assert_eq!(sub.rect.bottom(), parent_row.bottom());
        assert!(sub.rect.x >= viewport.x && sub.rect.y >= viewport.y);
    }
}
