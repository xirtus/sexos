// SPDX-License-Identifier: GPL-3.0-only
//! Pure, host-testable Omarchy-grade tiling & window ergonomics engine for Silk Shell.
//!
//! Zero IPC, zero allocation, `#![no_std]` compatible. Can be compiled and tested
//! directly on the host with:
//! `rustc --test servers/silk-shell/src/tiling.rs -o /tmp/tiling_test && /tmp/tiling_test`
//!
//! Provides:
//! - Master-Stack, Dwindle, Monocle, and Grid tiling layouts
//! - Configurable smart gaps (collapse outer gaps to 0 when only 1 window is tiled)
//! - Halves and Quarters snap geometry (`SnapZone`) with exact gap invariants
//! - Geometric directional focus (`Left`/`Right`/`Up`/`Down` for `Super+H/J/K/L`)
//! - Swap-with-master (`Super+Return` / `Super+Shift+Return`) and directional swap
//! - Master-ratio adjustment (`Super+[` / `Super+]`)

/// Minimum master split ratio in percent.
pub const MASTER_MIN: u8 = 15;
/// Maximum master split ratio in percent.
pub const MASTER_MAX: u8 = 85;
/// Default master split ratio in percent.
pub const MASTER_DEFAULT: u8 = 55;
/// Default step for `Super+[` / `Super+]` master-ratio adjustments.
pub const MASTER_STEP: u8 = 5;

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
    pub const fn right(&self) -> i64 {
        self.x as i64 + self.w as i64
    }

    #[inline]
    pub const fn bottom(&self) -> i64 {
        self.y as i64 + self.h as i64
    }

    /// Twice the horizontal centre (avoids integer truncation bias).
    #[inline]
    pub const fn cx2(&self) -> i64 {
        self.x as i64 * 2 + self.w as i64
    }

    /// Twice the vertical centre (avoids integer truncation bias).
    #[inline]
    pub const fn cy2(&self) -> i64 {
        self.y as i64 * 2 + self.h as i64
    }

    /// Shrinks every edge inward by `by`, preserving at least 1x1 pixels.
    pub fn inset(self, by: u32) -> Self {
        let bx = by.min(self.w.saturating_sub(1) / 2);
        let byy = by.min(self.h.saturating_sub(1) / 2);
        Self {
            x: self.x + bx as i32,
            y: self.y + byy as i32,
            w: self.w - 2 * bx,
            h: self.h - 2 * byy,
        }
    }

    /// Splits horizontally into `(left, right)` where `left.w == left_w.min(self.w)`.
    pub fn split_h(self, left_w: u32) -> (Self, Self) {
        let lw = left_w.min(self.w);
        (
            Self { w: lw, ..self },
            Self {
                x: self.x + lw as i32,
                w: self.w - lw,
                ..self
            },
        )
    }

    /// Splits vertically into `(top, bottom)` where `top.h == top_h.min(self.h)`.
    pub fn split_v(self, top_h: u32) -> (Self, Self) {
        let th = top_h.min(self.h);
        (
            Self { h: th, ..self },
            Self {
                y: self.y + th as i32,
                h: self.h - th,
                ..self
            },
        )
    }

    /// Returns true if `self` and `other` share any interior pixel.
    pub const fn overlaps(&self, other: &Self) -> bool {
        self.x < other.x + other.w as i32
            && other.x < self.x + self.w as i32
            && self.y < other.y + other.h as i32
            && other.y < self.y + self.h as i32
    }

    /// Returns true if `self` lies completely within `container`.
    pub const fn inside(&self, container: &Self) -> bool {
        self.x >= container.x
            && self.y >= container.y
            && self.right() <= container.right()
            && self.bottom() <= container.bottom()
    }
}

/// Cardinal direction for keyboard-first focus and swap (`Super+H/J/K/L`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// Tiling layout mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutKind {
    /// Master column on the left (`master_pct`), remaining windows stacked vertically on the right.
    MasterStack,
    /// Recursive binary spiral split along the longer dimension (Hyprland / Omarchy dwindle).
    Dwindle,
    /// Every tiled window fills the work area; only the focused one is visible.
    Monocle,
    /// Near-square grid; any short final row shares the full width.
    Grid,
}

impl LayoutKind {
    pub const ALL: [Self; 4] = [Self::MasterStack, Self::Dwindle, Self::Monocle, Self::Grid];

    pub const fn next(self) -> Self {
        match self {
            Self::MasterStack => Self::Dwindle,
            Self::Dwindle => Self::Monocle,
            Self::Monocle => Self::Grid,
            Self::Grid => Self::MasterStack,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::MasterStack => "master",
            Self::Dwindle => "dwindle",
            Self::Monocle => "monocle",
            Self::Grid => "grid",
        }
    }
}

/// Halves, quarters, maximize, and centre snap zones for floating/snapped windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapZone {
    LeftHalf,
    RightHalf,
    TopHalf,
    BottomHalf,
    TopLeftQuarter,
    TopRightQuarter,
    BottomLeftQuarter,
    BottomRightQuarter,
    Maximize,
    Center,
}

impl SnapZone {
    /// Map a cardinal direction to its corresponding half-screen snap zone.
    pub const fn from_dir(dir: Dir) -> Self {
        match dir {
            Dir::Left => Self::LeftHalf,
            Dir::Right => Self::RightHalf,
            Dir::Up => Self::TopHalf,
            Dir::Down => Self::BottomHalf,
        }
    }
}

/// Configurable smart gap settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GapConfig {
    /// Pixel gap between adjacent tiled windows.
    pub inner: u32,
    /// Pixel gap between tiled windows and the work-area edge.
    pub outer: u32,
    /// When true and only 1 window is tiled (or in Monocle), collapse outer gap to 0.
    pub smart_gaps: bool,
}

impl GapConfig {
    pub const DEFAULT: Self = Self {
        inner: 6,
        outer: 8,
        smart_gaps: true,
    };

    pub const ZERO: Self = Self {
        inner: 0,
        outer: 0,
        smart_gaps: false,
    };

    /// Effective outer gap for `window_count` tiled windows in `layout`.
    #[inline]
    pub const fn effective_outer(self, layout: LayoutKind, window_count: usize) -> u32 {
        if self.smart_gaps && (window_count <= 1 || matches!(layout, LayoutKind::Monocle)) {
            0
        } else {
            self.outer
        }
    }
}

/// Complete per-workspace tiling configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TilingConfig {
    pub layout: LayoutKind,
    pub master_pct: u8,
    pub gaps: GapConfig,
}

impl TilingConfig {
    pub const DEFAULT: Self = Self {
        layout: LayoutKind::MasterStack,
        master_pct: MASTER_DEFAULT,
        gaps: GapConfig::DEFAULT,
    };

    /// Adjust `master_pct` by `delta` (clamped to `MASTER_MIN..=MASTER_MAX`).
    /// Returns `true` if the ratio actually changed.
    pub fn adjust_master(&mut self, delta: i8) -> bool {
        let next = (self.master_pct as i16 + delta as i16)
            .clamp(MASTER_MIN as i16, MASTER_MAX as i16) as u8;
        let changed = self.master_pct != next;
        self.master_pct = next;
        changed
    }

    /// Toggle smart gaps on or off, returning the new state.
    pub fn toggle_smart_gaps(&mut self) -> bool {
        self.gaps.smart_gaps = !self.gaps.smart_gaps;
        self.gaps.smart_gaps
    }
}

/// Apply inner-gap inset only on edges of `cell` that face an interior neighbour
/// inside `work`. Adjacent cells lose `g - g/2` on one side and `g/2` on the other,
/// so the separation between any two touching cells is always exactly `g` pixels.
#[inline]
fn apply_inner_gap(work: Rect, cell: Rect, g: u32) -> Rect {
    let l = if cell.x > work.x { g - g / 2 } else { 0 };
    let rt = if cell.right() < work.right() { g / 2 } else { 0 };
    let tp = if cell.y > work.y { g - g / 2 } else { 0 };
    let bt = if cell.bottom() < work.bottom() { g / 2 } else { 0 };
    let w = cell.w.saturating_sub(l + rt).max(1);
    let h = cell.h.saturating_sub(tp + bt).max(1);
    Rect::new(cell.x + l as i32, cell.y + tp as i32, w, h)
}

/// Compute tiled rectangles for `out.len()` windows inside `area` (work area below panel).
/// Index 0 is the master window.
pub fn tile_windows(cfg: &TilingConfig, area: Rect, out: &mut [Rect]) {
    let n = out.len();
    if n == 0 {
        return;
    }
    let outer = cfg.gaps.effective_outer(cfg.layout, n);
    let work = area.inset(outer);
    let g = cfg.gaps.inner;

    match (cfg.layout, n) {
        (LayoutKind::Monocle, _) | (_, 1) => {
            for r in out.iter_mut() {
                *r = work;
            }
        }
        (LayoutKind::MasterStack, _) => {
            let pct = cfg.master_pct.clamp(MASTER_MIN, MASTER_MAX) as u64;
            let mw = ((work.w as u64 * pct) / 100) as u32;
            let (master, stack) = work.split_h(mw);
            out[0] = apply_inner_gap(work, master, g);
            let rows = (n - 1) as u32;
            let mut rest = stack;
            for i in 1..n {
                let remaining = rows - (i as u32 - 1);
                let (top, below) = rest.split_v(rest.h / remaining);
                out[i] = apply_inner_gap(work, top, g);
                rest = below;
            }
        }
        (LayoutKind::Dwindle, _) => {
            let mut rest = work;
            for i in 0..n {
                if i + 1 == n {
                    out[i] = apply_inner_gap(work, rest, g);
                    break;
                }
                let (a, b) = if rest.w >= rest.h {
                    rest.split_h(rest.w / 2)
                } else {
                    rest.split_v(rest.h / 2)
                };
                out[i] = apply_inner_gap(work, a, g);
                rest = b;
            }
        }
        (LayoutKind::Grid, _) => {
            let mut cols = 1u32;
            while cols * cols < n as u32 {
                cols += 1;
            }
            let rows = (n as u32).div_ceil(cols);
            let ch = work.h / rows;
            for i in 0..n {
                let r = i as u32 / cols;
                let in_row = if r + 1 == rows { n as u32 - r * cols } else { cols };
                let c = i as u32 - r * cols;
                let cw = work.w / in_row;
                let w = if c + 1 == in_row { work.w - cw * c } else { cw };
                let h = if r + 1 == rows { work.h - ch * r } else { ch };
                let raw = Rect::new(work.x + (cw * c) as i32, work.y + (ch * r) as i32, w, h);
                out[i] = apply_inner_gap(work, raw, g);
            }
        }
    }
}

/// Compute the exact rectangle for a Halves / Quarters / Maximize / Center snap zone.
/// Halves and Quarters respect both `gaps.outer` and `gaps.inner`, so e.g. `LeftHalf`
/// and `RightHalf` never overlap and sit exactly `gaps.inner` pixels apart.
pub fn snap_rect(zone: SnapZone, area: Rect, gaps: GapConfig) -> Rect {
    if matches!(zone, SnapZone::Maximize) {
        let outer = if gaps.smart_gaps { 0 } else { gaps.outer };
        return area.inset(outer);
    }
    let work = area.inset(gaps.outer);
    let g = gaps.inner;
    match zone {
        SnapZone::Maximize => unreachable!(),
        SnapZone::Center => {
            let w = (work.w as u64 * 70 / 100) as u32;
            let h = (work.h as u64 * 70 / 100) as u32;
            Rect::new(
                work.x + ((work.w - w) / 2) as i32,
                work.y + ((work.h - h) / 2) as i32,
                w.max(1),
                h.max(1),
            )
        }
        SnapZone::LeftHalf => {
            let (left, _) = work.split_h(work.w / 2);
            apply_inner_gap(work, left, g)
        }
        SnapZone::RightHalf => {
            let (_, right) = work.split_h(work.w / 2);
            apply_inner_gap(work, right, g)
        }
        SnapZone::TopHalf => {
            let (top, _) = work.split_v(work.h / 2);
            apply_inner_gap(work, top, g)
        }
        SnapZone::BottomHalf => {
            let (_, bottom) = work.split_v(work.h / 2);
            apply_inner_gap(work, bottom, g)
        }
        SnapZone::TopLeftQuarter => {
            let (left, _) = work.split_h(work.w / 2);
            let (tl, _) = left.split_v(left.h / 2);
            apply_inner_gap(work, tl, g)
        }
        SnapZone::TopRightQuarter => {
            let (_, right) = work.split_h(work.w / 2);
            let (tr, _) = right.split_v(right.h / 2);
            apply_inner_gap(work, tr, g)
        }
        SnapZone::BottomLeftQuarter => {
            let (left, _) = work.split_h(work.w / 2);
            let (_, bl) = left.split_v(left.h / 2);
            apply_inner_gap(work, bl, g)
        }
        SnapZone::BottomRightQuarter => {
            let (_, right) = work.split_h(work.w / 2);
            let (_, br) = right.split_v(right.h / 2);
            apply_inner_gap(work, br, g)
        }
    }
}

/// Find the best neighbour to focus from `from` in direction `dir` (`Super+H/J/K/L`).
/// Prefers windows whose centre lies in `dir` and which overlap on the perpendicular
/// axis, breaking ties by `along + 2 * across`, then lowest index.
pub fn focus_direction(rects: &[Rect], from: usize, dir: Dir) -> Option<usize> {
    let a = rects.get(from)?;
    let mut best: Option<(bool, i64, usize)> = None;
    for (i, b) in rects.iter().enumerate() {
        if i == from {
            continue;
        }
        let (ahead, along, across, overlap) = match dir {
            Dir::Left => (
                b.cx2() < a.cx2(),
                a.cx2() - b.cx2(),
                (a.cy2() - b.cy2()).abs(),
                b.y as i64 <= a.bottom() && b.bottom() >= a.y as i64,
            ),
            Dir::Right => (
                b.cx2() > a.cx2(),
                b.cx2() - a.cx2(),
                (a.cy2() - b.cy2()).abs(),
                b.y as i64 <= a.bottom() && b.bottom() >= a.y as i64,
            ),
            Dir::Up => (
                b.cy2() < a.cy2(),
                a.cy2() - b.cy2(),
                (a.cx2() - b.cx2()).abs(),
                b.x as i64 <= a.right() && b.right() >= a.x as i64,
            ),
            Dir::Down => (
                b.cy2() > a.cy2(),
                b.cy2() - a.cy2(),
                (a.cx2() - b.cx2()).abs(),
                b.x as i64 <= a.right() && b.right() >= a.x as i64,
            ),
        };
        if !ahead {
            continue;
        }
        let score = along + across * 2;
        let key = (!overlap, score, i);
        if best.map_or(true, |prev| key < prev) {
            best = Some(key);
        }
    }
    best.map(|(_, _, i)| i)
}

/// Swap the focused window with the master slot (index 0) in `order`.
/// - If `focused > 0`: swaps `order[focused]` with `order[0]` and returns `Some(0)`
///   (the newly promoted master's index).
/// - If `focused == 0` and `order.len() >= 2`: swaps `order[0]` with `order[1]` and
///   returns `Some(1)` so repeated `Super+Return` toggles the top two windows.
/// - Returns `None` if `order.len() < 2` or `focused >= order.len()`.
pub fn swap_with_master<T>(order: &mut [T], focused: usize) -> Option<usize> {
    if order.len() < 2 || focused >= order.len() {
        return None;
    }
    if focused == 0 {
        order.swap(0, 1);
        Some(1)
    } else {
        order.swap(0, focused);
        Some(0)
    }
}

/// Swap the focused window with its directional neighbour in `dir`.
/// Returns the neighbour index if a swap occurred.
pub fn swap_direction<T>(
    order: &mut [T],
    rects: &[Rect],
    focused: usize,
    dir: Dir,
) -> Option<usize> {
    if order.len() != rects.len() {
        return None;
    }
    let target = focus_direction(rects, focused, dir)?;
    order.swap(focused, target);
    Some(target)
}

/// Compute floating/scratchpad geometry as a percentage of `work_area`.
///
/// Shared by `scratchpad.rs` window rules and Silk Shell's floating placement path.
/// - `dropdown`: horizontally centered, anchored 12 px below `work_area.y`.
/// - `centered`: centered on both axes when `dropdown` is false.
pub fn compute_floating_rect(
    work_area: Rect,
    width_pct: u8,
    height_pct: u8,
    centered: bool,
    dropdown: bool,
) -> Rect {
    let wp = (width_pct.clamp(10, 100)) as u64;
    let hp = (height_pct.clamp(10, 100)) as u64;
    let w = ((work_area.w as u64 * wp) / 100).max(1) as u32;
    let h = ((work_area.h as u64 * hp) / 100).max(1) as u32;
    let x = if centered || dropdown {
        work_area.x + (work_area.w.saturating_sub(w) / 2) as i32
    } else {
        work_area.x
    };
    let y = if dropdown {
        let top_pad = 12u32.min(work_area.h.saturating_sub(h));
        work_area.y + top_pad as i32
    } else if centered {
        work_area.y + (work_area.h.saturating_sub(h) / 2) as i32
    } else {
        work_area.y
    };
    Rect { x, y, w, h }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect::new(0, 48, 1920, 1032);

    fn assert_valid_partition(rects: &[Rect], container: Rect, label: &str) {
        for (i, a) in rects.iter().enumerate() {
            assert!(
                a.w >= 1 && a.h >= 1,
                "{label}: rect[{i}] has degenerate size {a:?}"
            );
            assert!(
                a.inside(&container),
                "{label}: rect[{i}] {a:?} escapes {container:?}"
            );
            for (j, b) in rects.iter().enumerate().skip(i + 1) {
                assert!(
                    !a.overlaps(b),
                    "{label}: rect[{i}] {a:?} overlaps rect[{j}] {b:?}"
                );
            }
        }
    }

    #[test]
    fn zero_overlaps_across_all_layouts_and_counts() {
        for smart_gaps in [false, true] {
            for (inner, outer) in [(0, 0), (6, 8), (7, 9), (12, 16)] {
                for layout in [LayoutKind::MasterStack, LayoutKind::Dwindle, LayoutKind::Grid] {
                    let cfg = TilingConfig {
                        layout,
                        master_pct: MASTER_DEFAULT,
                        gaps: GapConfig { inner, outer, smart_gaps },
                    };
                    for n in 1..=16 {
                        let mut out = [Rect::default(); 16];
                        tile_windows(&cfg, WORK, &mut out[..n]);
                        let expected_outer = cfg.gaps.effective_outer(layout, n);
                        let container = WORK.inset(expected_outer);
                        assert_valid_partition(&out[..n], container, layout.name());
                    }
                }
            }
        }
    }

    #[test]
    fn smart_gaps_collapses_single_window_and_monocle() {
        let cfg = TilingConfig {
            layout: LayoutKind::MasterStack,
            master_pct: 55,
            gaps: GapConfig { inner: 8, outer: 12, smart_gaps: true },
        };
        let mut one = [Rect::default(); 1];
        tile_windows(&cfg, WORK, &mut one);
        assert_eq!(one[0], WORK, "smart_gaps=true must give single window full work area");

        let mut two = [Rect::default(); 2];
        tile_windows(&cfg, WORK, &mut two);
        assert_eq!(two[0].x, WORK.x + 12, "smart_gaps=true must restore outer gap for 2+ windows");
        assert_eq!(two[0].y, WORK.y + 12);

        let no_smart = TilingConfig {
            gaps: GapConfig { smart_gaps: false, ..cfg.gaps },
            ..cfg
        };
        tile_windows(&no_smart, WORK, &mut one);
        assert_eq!(one[0], WORK.inset(12), "smart_gaps=false keeps outer gap for 1 window");
    }

    #[test]
    fn exact_inner_and_outer_gap_invariants() {
        for inner in [0u32, 6, 7, 10, 15] {
            let outer = 10u32;
            let cfg = TilingConfig {
                layout: LayoutKind::MasterStack,
                master_pct: 60,
                gaps: GapConfig { inner, outer, smart_gaps: true },
            };
            let mut out = [Rect::default(); 3];
            tile_windows(&cfg, WORK, &mut out);
            // Outer gap on all four work-area edges.
            assert_eq!(out[0].x, WORK.x + outer as i32);
            assert_eq!(out[0].y, WORK.y + outer as i32);
            assert_eq!(out[0].bottom(), WORK.bottom() - outer as i64);
            assert_eq!(out[1].right(), WORK.right() - outer as i64);
            assert_eq!(out[2].bottom(), WORK.bottom() - outer as i64);
            // Inner gap between master and stack, and between stacked windows.
            assert_eq!(out[1].x as i64 - out[0].right(), inner as i64);
            assert_eq!(out[2].y as i64 - out[1].bottom(), inner as i64);
        }
    }

    #[test]
    fn halves_and_quarters_snap_partition_with_zero_overlap() {
        for inner in [0u32, 6, 7, 12] {
            let gaps = GapConfig { inner, outer: 10, smart_gaps: true };
            let container = WORK.inset(gaps.outer);

            // Left + Right halves
            let left = snap_rect(SnapZone::LeftHalf, WORK, gaps);
            let right = snap_rect(SnapZone::RightHalf, WORK, gaps);
            assert_valid_partition(&[left, right], container, "h-halves");
            assert_eq!(right.x as i64 - left.right(), inner as i64);

            // Top + Bottom halves
            let top = snap_rect(SnapZone::TopHalf, WORK, gaps);
            let bot = snap_rect(SnapZone::BottomHalf, WORK, gaps);
            assert_valid_partition(&[top, bot], container, "v-halves");
            assert_eq!(bot.y as i64 - top.bottom(), inner as i64);

            // Four quarters
            let tl = snap_rect(SnapZone::TopLeftQuarter, WORK, gaps);
            let tr = snap_rect(SnapZone::TopRightQuarter, WORK, gaps);
            let bl = snap_rect(SnapZone::BottomLeftQuarter, WORK, gaps);
            let br = snap_rect(SnapZone::BottomRightQuarter, WORK, gaps);
            assert_valid_partition(&[tl, tr, bl, br], container, "quarters");
            assert_eq!(tr.x as i64 - tl.right(), inner as i64);
            assert_eq!(br.x as i64 - bl.right(), inner as i64);
            assert_eq!(bl.y as i64 - tl.bottom(), inner as i64);
            assert_eq!(br.y as i64 - tr.bottom(), inner as i64);

            // Maximize respects smart_gaps
            let max_r = snap_rect(SnapZone::Maximize, WORK, gaps);
            assert_eq!(max_r, WORK);
        }
    }

    #[test]
    fn directional_focus_geometry_master_stack_and_grid() {
        let mut ms = [Rect::default(); 3];
        tile_windows(&TilingConfig::DEFAULT, WORK, &mut ms);
        // 0 = master left, 1 = stack top-right, 2 = stack bottom-right
        assert_eq!(focus_direction(&ms, 0, Dir::Right), Some(1));
        assert_eq!(focus_direction(&ms, 0, Dir::Left), None);
        assert_eq!(focus_direction(&ms, 1, Dir::Down), Some(2));
        assert_eq!(focus_direction(&ms, 2, Dir::Up), Some(1));
        assert_eq!(focus_direction(&ms, 2, Dir::Left), Some(0));
        assert_eq!(focus_direction(&ms, 1, Dir::Up), None);

        // 2x2 grid: 0=TL, 1=TR, 2=BL, 3=BR
        let mut g = [Rect::default(); 4];
        tile_windows(
            &TilingConfig { layout: LayoutKind::Grid, ..TilingConfig::DEFAULT },
            WORK,
            &mut g,
        );
        assert_eq!(focus_direction(&g, 0, Dir::Right), Some(1));
        assert_eq!(focus_direction(&g, 0, Dir::Down), Some(2));
        assert_eq!(focus_direction(&g, 3, Dir::Left), Some(2));
        assert_eq!(focus_direction(&g, 3, Dir::Up), Some(1));
    }

    #[test]
    fn swap_with_master_promotes_and_toggles() {
        let mut order = [10u32, 20, 30];
        // Focused is 30 (index 2) -> promotes to master (index 0).
        assert_eq!(swap_with_master(&mut order, 2), Some(0));
        assert_eq!(order, [30, 20, 10]);

        // Focused is already master (index 0) -> swaps with index 1.
        assert_eq!(swap_with_master(&mut order, 0), Some(1));
        assert_eq!(order, [20, 30, 10]);

        // Edge cases: 0 or 1 window, or out-of-bounds focus.
        let mut single = [42u32];
        assert_eq!(swap_with_master(&mut single, 0), None);
        let mut empty: [u32; 0] = [];
        assert_eq!(swap_with_master(&mut empty, 0), None);
        assert_eq!(swap_with_master(&mut order, 99), None);
    }

    #[test]
    fn master_ratio_adjustment_clamps_and_resizes() {
        let mut cfg = TilingConfig::DEFAULT;
        let mut a = [Rect::default(); 2];
        let mut b = [Rect::default(); 2];
        tile_windows(&cfg, WORK, &mut a);

        assert!(cfg.adjust_master(MASTER_STEP as i8));
        assert_eq!(cfg.master_pct, MASTER_DEFAULT + MASTER_STEP);
        tile_windows(&cfg, WORK, &mut b);
        assert!(b[0].w > a[0].w);
        assert!(b[1].w < a[1].w);

        for _ in 0..30 {
            cfg.adjust_master(MASTER_STEP as i8);
        }
        assert_eq!(cfg.master_pct, MASTER_MAX);
        assert!(!cfg.adjust_master(MASTER_STEP as i8));

        for _ in 0..30 {
            cfg.adjust_master(-(MASTER_STEP as i8));
        }
        assert_eq!(cfg.master_pct, MASTER_MIN);
        assert!(!cfg.adjust_master(-(MASTER_STEP as i8)));
    }
}
