// SPDX-License-Identifier: GPL-3.0-only
//! Bounded multi-rectangle damage-region algebra (`#![no_std]`, zero-heap,
//! pure integer arithmetic).
//!
//! Features:
//! - Exact bounded multi-rect region (`DamageRegion<const MAX_RECTS: usize = 16>`)
//!   with automatic containment absorption, collinear/overlap zero-waste merging,
//!   and minimum-waste-area coalescing when full (preserving the covering invariant).
//! - Opaque occlusion subtraction (`subtract_occluder` / `subtract_occluders`)
//!   using exact 4-band decomposition to remove areas covered by opaque top windows.
//! - Screen/viewport clipping (`clip_to_screen` / `clip_to_rect`).
//! - Pure-integer bandwidth-saved percentage & basis-points calculator
//!   (`dirty_area / screen_area`).

/// Default maximum number of tracked rectangles in a [`DamageRegion`].
pub const DEFAULT_MAX_RECTS: usize = 16;

/// Half-open integer rectangle `[x0, x1) x [y0, y1)` in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageRect {
    /// Left edge (inclusive).
    pub x0: i32,
    /// Top edge (inclusive).
    pub y0: i32,
    /// Right edge (exclusive).
    pub x1: i32,
    /// Bottom edge (exclusive).
    pub y1: i32,
}

impl DamageRect {
    /// Canonical empty rectangle.
    pub const EMPTY: Self = Self {
        x0: 0,
        y0: 0,
        x1: 0,
        y1: 0,
    };

    /// Constructs a [`DamageRect`] from `(x, y, width, height)`.
    #[inline]
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        if width == 0 || height == 0 {
            return Self::EMPTY;
        }
        let x1 = (x as i64) + (width as i64);
        let y1 = (y as i64) + (height as i64);
        let x1_clamped = if x1 > i32::MAX as i64 {
            i32::MAX
        } else {
            x1 as i32
        };
        let y1_clamped = if y1 > i32::MAX as i64 {
            i32::MAX
        } else {
            y1 as i32
        };
        if x >= x1_clamped || y >= y1_clamped {
            Self::EMPTY
        } else {
            Self {
                x0: x,
                y0: y,
                x1: x1_clamped,
                y1: y1_clamped,
            }
        }
    }

    /// Constructs a [`DamageRect`] from half-open bounds `[x0, x1) x [y0, y1)`.
    #[inline]
    pub const fn from_bounds(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        if x0 >= x1 || y0 >= y1 {
            Self::EMPTY
        } else {
            Self { x0, y0, x1, y1 }
        }
    }

    /// Returns `true` if the rectangle has zero area.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    /// Width in pixels.
    #[inline]
    pub const fn width(self) -> u32 {
        if self.x1 > self.x0 {
            ((self.x1 as i64) - (self.x0 as i64)) as u32
        } else {
            0
        }
    }

    /// Height in pixels.
    #[inline]
    pub const fn height(self) -> u32 {
        if self.y1 > self.y0 {
            ((self.y1 as i64) - (self.y0 as i64)) as u32
        } else {
            0
        }
    }

    /// Area in pixels.
    #[inline]
    pub const fn area(self) -> u64 {
        (self.width() as u64) * (self.height() as u64)
    }

    /// Returns `true` if `(px, py)` lies inside `[x0, x1) x [y0, y1)`.
    #[inline]
    pub const fn contains_point(self, px: i32, py: i32) -> bool {
        !self.is_empty() && px >= self.x0 && px < self.x1 && py >= self.y0 && py < self.y1
    }

    /// Returns `true` if `self` completely covers `other`.
    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        if other.is_empty() {
            return true;
        }
        if self.is_empty() {
            return false;
        }
        self.x0 <= other.x0 && self.y0 <= other.y0 && self.x1 >= other.x1 && self.y1 >= other.y1
    }

    /// Returns `true` if `self` and `other` have a non-empty intersection.
    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x0 < other.x1
            && other.x0 < self.x1
            && self.y0 < other.y1
            && other.y0 < self.y1
    }

    /// Computes the intersection of `self` and `other`, or `None` if disjoint.
    #[inline]
    pub const fn intersection(self, other: Self) -> Option<Self> {
        if !self.intersects(other) {
            return None;
        }
        let x0 = if self.x0 > other.x0 { self.x0 } else { other.x0 };
        let y0 = if self.y0 > other.y0 { self.y0 } else { other.y0 };
        let x1 = if self.x1 < other.x1 { self.x1 } else { other.x1 };
        let y1 = if self.y1 < other.y1 { self.y1 } else { other.y1 };
        Some(Self { x0, y0, x1, y1 })
    }

    /// Computes the smallest rectangle enclosing both `self` and `other`.
    #[inline]
    pub const fn bounding_union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Self {
            x0: if self.x0 < other.x0 { self.x0 } else { other.x0 },
            y0: if self.y0 < other.y0 { self.y0 } else { other.y0 },
            x1: if self.x1 > other.x1 { self.x1 } else { other.x1 },
            y1: if self.y1 > other.y1 { self.y1 } else { other.y1 },
        }
    }

    /// Returns `true` if `self` and `other` share an exact X or Y span and touch or overlap,
    /// meaning their bounding union introduces zero wasted pixels.
    #[inline]
    pub const fn can_exact_merge(self, other: Self) -> bool {
        if self.is_empty() || other.is_empty() {
            return false;
        }
        let same_x_touch_y = self.x0 == other.x0
            && self.x1 == other.x1
            && self.y0 <= other.y1
            && other.y0 <= self.y1;
        let same_y_touch_x = self.y0 == other.y0
            && self.y1 == other.y1
            && self.x0 <= other.x1
            && other.x0 <= self.x1;
        same_x_touch_y || same_y_touch_x
    }

    /// Extra pixels introduced by replacing `self` and `other` with `self.bounding_union(other)`.
    ///
    /// Computes `union.area() - (self.area() + other.area() - overlap.area())`.
    #[inline]
    pub const fn merge_waste_area(self, other: Self) -> u64 {
        let u_area = self.bounding_union(other).area();
        let overlap = match self.intersection(other) {
            Some(inter) => inter.area(),
            None => 0,
        };
        let covered = self.area() + other.area() - overlap;
        u_area.saturating_sub(covered)
    }

    /// Exact band subtraction `self \ occluder`, returning up to 4 disjoint non-empty pieces.
    #[inline]
    pub const fn subtract(self, occluder: Self) -> ([Self; 4], usize) {
        let mut out = [Self::EMPTY; 4];
        if self.is_empty() {
            return (out, 0);
        }
        let Some(inter) = self.intersection(occluder) else {
            out[0] = self;
            return (out, 1);
        };

        let mut n = 0usize;
        // Top band above intersection.
        if self.y0 < inter.y0 {
            out[n] = Self {
                x0: self.x0,
                y0: self.y0,
                x1: self.x1,
                y1: inter.y0,
            };
            n += 1;
        }
        // Bottom band below intersection.
        if inter.y1 < self.y1 {
            out[n] = Self {
                x0: self.x0,
                y0: inter.y1,
                x1: self.x1,
                y1: self.y1,
            };
            n += 1;
        }
        // Left middle band.
        if self.x0 < inter.x0 {
            out[n] = Self {
                x0: self.x0,
                y0: inter.y0,
                x1: inter.x0,
                y1: inter.y1,
            };
            n += 1;
        }
        // Right middle band.
        if inter.x1 < self.x1 {
            out[n] = Self {
                x0: inter.x1,
                y0: inter.y0,
                x1: self.x1,
                y1: inter.y1,
            };
            n += 1;
        }
        (out, n)
    }
}

/// Pure-integer bandwidth savings report for a [`DamageRegion`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BandwidthStats {
    /// Total dirty pixels (clipped to screen and capped at `screen_pixels`).
    pub dirty_pixels: u64,
    /// Total screen pixels (`screen_width * screen_height`).
    pub screen_pixels: u64,
    /// Dirty fraction in basis points (`0..=10_000`, where `10_000` = `100.00%`).
    pub dirty_bps: u32,
    /// Bandwidth saved in basis points (`0..=10_000`, where `10_000` = `100.00%`).
    pub saved_bps: u32,
    /// Bandwidth saved as a rounded integer percentage (`0..=100`).
    pub saved_percent: u8,
}

/// Fixed-capacity, zero-heap multi-rectangle damage region.
///
/// Guarantees that every pixel added via [`DamageRegion::add`] remains covered by
/// at least one stored rectangle, even when capacity overflows and triggers
/// minimum-waste-area coalescing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageRegion<const MAX_RECTS: usize = DEFAULT_MAX_RECTS> {
    rects: [DamageRect; MAX_RECTS],
    len: usize,
    coalesce_merges: u32,
}

impl<const MAX_RECTS: usize> Default for DamageRegion<MAX_RECTS> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<const MAX_RECTS: usize> DamageRegion<MAX_RECTS> {
    /// Creates an empty [`DamageRegion`].
    #[inline]
    pub const fn new() -> Self {
        Self {
            rects: [DamageRect::EMPTY; MAX_RECTS],
            len: 0,
            coalesce_merges: 0,
        }
    }

    /// Returns `true` if no damage rectangles are present.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of stored rectangles (`0..=MAX_RECTS`).
    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Maximum number of rectangles before coalescing triggers.
    #[inline]
    pub const fn capacity(&self) -> usize {
        MAX_RECTS
    }

    /// Slice of active damage rectangles.
    #[inline]
    pub fn rects(&self) -> &[DamageRect] {
        &self.rects[..self.len]
    }

    /// Number of overflow coalescing merges performed since creation or last [`Self::clear`].
    #[inline]
    pub const fn coalesce_merges(&self) -> u32 {
        self.coalesce_merges
    }

    /// Resets the region to empty.
    #[inline]
    pub fn clear(&mut self) {
        self.len = 0;
        self.coalesce_merges = 0;
    }

    /// Bounding box enclosing all stored rectangles, or `None` if empty.
    pub fn bounds(&self) -> Option<DamageRect> {
        if self.len == 0 {
            return None;
        }
        let mut acc = self.rects[0];
        let mut i = 1;
        while i < self.len {
            acc = acc.bounding_union(self.rects[i]);
            i += 1;
        }
        Some(acc)
    }

    /// Sum of areas of all stored rectangles.
    pub fn total_area(&self) -> u64 {
        let mut total = 0u64;
        let mut i = 0;
        while i < self.len {
            total = total.saturating_add(self.rects[i].area());
            i += 1;
        }
        total
    }

    /// Returns `true` if `(px, py)` is covered by at least one stored rectangle.
    pub fn covers_point(&self, px: i32, py: i32) -> bool {
        let mut i = 0;
        while i < self.len {
            if self.rects[i].contains_point(px, py) {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Returns `true` if `target` is completely covered by the union of stored rectangles.
    ///
    /// Uses a fast single-rect check followed by exact bounded residual subtraction.
    pub fn covers_rect(&self, target: DamageRect) -> bool {
        if target.is_empty() {
            return true;
        }
        if self.len == 0 {
            return false;
        }
        // Fast path: a single stored rect contains `target`.
        let mut i = 0;
        while i < self.len {
            if self.rects[i].contains(target) {
                return true;
            }
            i += 1;
        }

        // Exact residual check: subtract each stored rect from `target`.
        // Capacity 64 handles realistic decompositions cleanly with zero heap.
        let mut rem = [DamageRect::EMPTY; 64];
        let mut rem_len = 1usize;
        rem[0] = target;

        let mut ri = 0;
        while ri < self.len && rem_len > 0 {
            let cover = self.rects[ri];
            let mut next = [DamageRect::EMPTY; 64];
            let mut next_len = 0usize;
            let mut k = 0;
            while k < rem_len {
                let (pieces, count) = rem[k].subtract(cover);
                let mut p = 0;
                while p < count {
                    if next_len < next.len() {
                        next[next_len] = pieces[p];
                        next_len += 1;
                    } else {
                        // Overflow in residual tracker -> conservatively report false.
                        return false;
                    }
                    p += 1;
                }
                k += 1;
            }
            rem = next;
            rem_len = next_len;
            ri += 1;
        }
        rem_len == 0
    }

    #[inline]
    fn remove_at(&mut self, idx: usize) {
        self.len -= 1;
        self.rects[idx] = self.rects[self.len];
        self.rects[self.len] = DamageRect::EMPTY;
    }

    /// Runs a cleanup pass to absorb contained rects and perform zero-waste merges
    /// among currently stored rectangles.
    fn simplify_in_place(&mut self) {
        'outer: loop {
            let mut i = 0;
            while i < self.len {
                let mut j = i + 1;
                while j < self.len {
                    let a = self.rects[i];
                    let b = self.rects[j];
                    if a.contains(b) {
                        self.remove_at(j);
                        continue 'outer;
                    }
                    if b.contains(a) {
                        self.remove_at(i);
                        continue 'outer;
                    }
                    if a.can_exact_merge(b)
                        || (a.intersects(b)
                            && a.bounding_union(b).area() <= a.area().saturating_add(b.area()))
                    {
                        self.rects[i] = a.bounding_union(b);
                        self.remove_at(j);
                        continue 'outer;
                    }
                    j += 1;
                }
                i += 1;
            }
            break;
        }
    }

    /// Adds a rectangle to the damage region.
    ///
    /// Automatically absorbs duplicates/subsumed rects, merges collinear adjacent
    /// rects and zero-waste overlaps, and when full (`len == MAX_RECTS`), merges
    /// the minimum-waste-area pair so every previously added pixel remains covered.
    pub fn add(&mut self, rect: DamageRect) {
        if rect.is_empty() || MAX_RECTS == 0 {
            return;
        }
        let mut cur = rect;

        // Iteratively absorb contained rects and perform zero-waste merges with `cur`.
        'coalesce: loop {
            let mut i = 0;
            while i < self.len {
                let existing = self.rects[i];
                if existing.contains(cur) {
                    return;
                }
                if cur.contains(existing) {
                    self.remove_at(i);
                    continue 'coalesce;
                }
                if existing.can_exact_merge(cur) {
                    cur = existing.bounding_union(cur);
                    self.remove_at(i);
                    continue 'coalesce;
                }
                if existing.intersects(cur) {
                    let u = existing.bounding_union(cur);
                    if u.area() <= existing.area().saturating_add(cur.area()) {
                        cur = u;
                        self.remove_at(i);
                        continue 'coalesce;
                    }
                }
                i += 1;
            }
            break;
        }

        if self.len < MAX_RECTS {
            self.rects[self.len] = cur;
            self.len += 1;
            return;
        }

        // Capacity reached: find the pair among `rects[0..MAX_RECTS]` + `cur`
        // with minimum added waste area (tie-break by smallest union area).
        let mut best_a = 0usize;
        let mut best_b = MAX_RECTS; // MAX_RECTS denotes `cur`.
        let mut best_waste = u64::MAX;
        let mut best_union_area = u64::MAX;

        // 1) Pairs of existing rects (i, j).
        let mut i = 0;
        while i < self.len {
            let mut j = i + 1;
            while j < self.len {
                let waste = self.rects[i].merge_waste_area(self.rects[j]);
                let u_area = self.rects[i].bounding_union(self.rects[j]).area();
                if waste < best_waste || (waste == best_waste && u_area < best_union_area) {
                    best_waste = waste;
                    best_union_area = u_area;
                    best_a = i;
                    best_b = j;
                }
                j += 1;
            }
            i += 1;
        }

        // 2) Pairs of existing rect `i` with `cur`.
        let mut i = 0;
        while i < self.len {
            let waste = self.rects[i].merge_waste_area(cur);
            let u_area = self.rects[i].bounding_union(cur).area();
            if waste < best_waste || (waste == best_waste && u_area < best_union_area) {
                best_waste = waste;
                best_union_area = u_area;
                best_a = i;
                best_b = MAX_RECTS;
            }
            i += 1;
        }

        if best_b == MAX_RECTS {
            self.rects[best_a] = self.rects[best_a].bounding_union(cur);
        } else {
            self.rects[best_a] = self.rects[best_a].bounding_union(self.rects[best_b]);
            self.rects[best_b] = cur;
        }
        self.coalesce_merges = self.coalesce_merges.saturating_add(1);
        self.simplify_in_place();
    }

    /// Adds a rectangle specified by `(x, y, width, height)`.
    #[inline]
    pub fn add_xywh(&mut self, x: i32, y: i32, width: u32, height: u32) {
        self.add(DamageRect::new(x, y, width, height));
    }

    /// Unions all rectangles from `other` into `self`.
    pub fn union_with<const M: usize>(&mut self, other: &DamageRegion<M>) {
        let slice = other.rects();
        let mut i = 0;
        while i < slice.len() {
            self.add(slice[i]);
            i += 1;
        }
    }

    /// Subtracts an opaque occluder rectangle (e.g., an opaque top-level window)
    /// from every rectangle in this damage region.
    pub fn subtract_occluder(&mut self, occluder: DamageRect) {
        if occluder.is_empty() || self.len == 0 {
            return;
        }
        let old_rects = self.rects;
        let old_len = self.len;
        self.len = 0;

        let mut i = 0;
        while i < old_len {
            let (pieces, count) = old_rects[i].subtract(occluder);
            let mut p = 0;
            while p < count {
                self.add(pieces[p]);
                p += 1;
            }
            i += 1;
        }
    }

    /// Subtracts multiple opaque occluders in order.
    pub fn subtract_occluders(&mut self, occluders: &[DamageRect]) {
        let mut i = 0;
        while i < occluders.len() {
            self.subtract_occluder(occluders[i]);
            if self.len == 0 {
                break;
            }
            i += 1;
        }
    }

    /// Clips all stored rectangles to `bounds`, discarding empty results.
    pub fn clip_to_rect(&mut self, bounds: DamageRect) {
        if bounds.is_empty() {
            self.len = 0;
            return;
        }
        let mut write = 0usize;
        let mut read = 0usize;
        while read < self.len {
            if let Some(clipped) = self.rects[read].intersection(bounds) {
                self.rects[write] = clipped;
                write += 1;
            }
            read += 1;
        }
        let mut k = write;
        while k < self.len {
            self.rects[k] = DamageRect::EMPTY;
            k += 1;
        }
        self.len = write;
        self.simplify_in_place();
    }

    /// Clips all stored rectangles to the screen `[0, screen_width) x [0, screen_height)`.
    #[inline]
    pub fn clip_to_screen(&mut self, screen_width: u32, screen_height: u32) {
        self.clip_to_rect(DamageRect::new(0, 0, screen_width, screen_height));
    }

    /// Computes bandwidth savings statistics relative to a screen of size
    /// `(screen_width, screen_height)` using pure integer arithmetic.
    pub fn bandwidth_stats(&self, screen_width: u32, screen_height: u32) -> BandwidthStats {
        let screen_pixels = (screen_width as u64).saturating_mul(screen_height as u64);
        if screen_pixels == 0 {
            return BandwidthStats {
                dirty_pixels: 0,
                screen_pixels: 0,
                dirty_bps: 0,
                saved_bps: 0,
                saved_percent: 0,
            };
        }

        let screen_rect = DamageRect::new(0, 0, screen_width, screen_height);
        let mut raw_dirty = 0u64;
        let mut i = 0;
        while i < self.len {
            if let Some(clipped) = self.rects[i].intersection(screen_rect) {
                raw_dirty = raw_dirty.saturating_add(clipped.area());
            }
            i += 1;
        }
        let dirty_pixels = raw_dirty.min(screen_pixels);
        let dirty_bps = (((dirty_pixels as u128) * 10_000 + (screen_pixels as u128 / 2))
            / (screen_pixels as u128)) as u32;
        let dirty_bps = dirty_bps.min(10_000);
        let saved_bps = 10_000 - dirty_bps;
        let saved_percent = ((saved_bps + 50) / 100).min(100) as u8;

        BandwidthStats {
            dirty_pixels,
            screen_pixels,
            dirty_bps,
            saved_bps,
            saved_percent,
        }
    }

    /// Convenience helper returning integer bandwidth saved percentage (`0..=100`).
    #[inline]
    pub fn bandwidth_saved_percent(&self, screen_width: u32, screen_height: u32) -> u8 {
        self.bandwidth_stats(screen_width, screen_height).saved_percent
    }

    /// Convenience helper returning bandwidth saved in basis points (`0..=10_000`).
    #[inline]
    pub fn bandwidth_saved_bps(&self, screen_width: u32, screen_height: u32) -> u32 {
        self.bandwidth_stats(screen_width, screen_height).saved_bps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_and_overlapping_rects_merge_cleanly() {
        let mut reg: DamageRegion = DamageRegion::new();
        // Horizontal exact adjacency.
        reg.add_xywh(10, 20, 50, 30);
        reg.add_xywh(60, 20, 40, 30);
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.rects()[0], DamageRect::new(10, 20, 90, 30));

        // Vertical exact adjacency.
        reg.add_xywh(10, 50, 90, 25);
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.rects()[0], DamageRect::new(10, 20, 90, 55));

        // Duplicate and strictly contained rects do not add slots.
        reg.add_xywh(20, 30, 10, 10);
        reg.add_xywh(10, 20, 90, 55);
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.coalesce_merges(), 0);
    }

    #[test]
    fn transitive_chain_merge_collapses_bridged_rects() {
        let mut reg: DamageRegion = DamageRegion::new();
        reg.add_xywh(0, 0, 20, 20);
        reg.add_xywh(40, 0, 20, 20);
        assert_eq!(reg.len(), 2);

        // Bridge the gap between the two rects -> collapses to 1 rect.
        reg.add_xywh(20, 0, 20, 20);
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.rects()[0], DamageRect::new(0, 0, 60, 20));
    }

    #[test]
    fn opaque_occlusion_subtraction_splits_and_removes_covered_areas() {
        let mut reg: DamageRegion = DamageRegion::new();
        reg.add_xywh(0, 0, 100, 100);

        // Punch a centered 40x40 hole -> 4 disjoint bands around it.
        let center = DamageRect::new(30, 30, 40, 40);
        reg.subtract_occluder(center);
        assert_eq!(reg.len(), 4);
        assert_eq!(reg.total_area(), 100 * 100 - 40 * 40);
        assert!(!reg.covers_point(50, 50));
        assert!(reg.covers_point(10, 10));
        assert!(reg.covers_point(90, 90));
        assert!(reg.covers_point(10, 50));
        assert!(reg.covers_point(90, 50));

        // Full-screen opaque window removes all remaining damage.
        reg.subtract_occluder(DamageRect::new(0, 0, 100, 100));
        assert!(reg.is_empty());
        assert_eq!(reg.total_area(), 0);
    }

    #[test]
    fn multiple_opaque_occluders_leave_only_exposed_strip() {
        let mut reg: DamageRegion = DamageRegion::new();
        reg.add_xywh(0, 0, 200, 100);

        let occluders = [
            DamageRect::new(0, 0, 100, 100),   // Left half covered.
            DamageRect::new(100, 0, 100, 80),  // Top-right covered.
        ];
        reg.subtract_occluders(&occluders);
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.rects()[0], DamageRect::new(100, 80, 100, 20));
    }

    #[test]
    fn overflow_coalescing_preserves_covering_invariant_for_every_added_rect() {
        let mut reg: DamageRegion<8> = DamageRegion::new();
        let mut added = [DamageRect::EMPTY; 24];

        // Add 24 scattered non-overlapping 10x10 rects into an 8-slot region.
        let mut idx = 0usize;
        let mut row = 0i32;
        while row < 4 {
            let mut col = 0i32;
            while col < 6 {
                let r = DamageRect::new(col * 30 + (row * 5), row * 35, 10, 10);
                added[idx] = r;
                reg.add(r);
                idx += 1;
                col += 1;
            }
            row += 1;
        }

        assert!(reg.len() <= 8);
        assert!(reg.coalesce_merges() >= 16);

        // Invariant: EVERY added rectangle (and every corner/interior point) MUST be covered.
        for r in added {
            assert!(
                reg.covers_rect(r),
                "overflow coalescing violated covering invariant for {:?}",
                r
            );
            assert!(reg.covers_point(r.x0, r.y0));
            assert!(reg.covers_point(r.x1 - 1, r.y1 - 1));
        }
    }

    #[test]
    fn overflow_coalescing_prefers_minimum_waste_pair() {
        let mut reg: DamageRegion<2> = DamageRegion::new();
        // Two close rects (gap = 2 px -> waste = 2 * 10 = 20 px)
        // and one far rect at x = 1000.
        let close_a = DamageRect::new(0, 0, 10, 10);
        let close_b = DamageRect::new(12, 0, 10, 10);
        let far = DamageRect::new(1000, 0, 10, 10);

        reg.add(close_a);
        reg.add(far);
        assert_eq!(reg.len(), 2);

        reg.add(close_b);
        assert_eq!(reg.len(), 2);
        assert_eq!(reg.coalesce_merges(), 1);
        assert!(reg.covers_rect(close_a));
        assert!(reg.covers_rect(close_b));
        assert!(reg.covers_rect(far));
        // Total area should be (22 * 10) + (10 * 10) = 320, NOT ~10_100.
        assert_eq!(reg.total_area(), 320);
    }

    #[test]
    fn clip_to_screen_trims_out_of_bounds_and_drops_offscreen() {
        let mut reg: DamageRegion = DamageRegion::new();
        reg.add_xywh(-20, -10, 50, 40);     // Clips to (0, 0, 30, 30).
        reg.add_xywh(1900, 1070, 50, 50);   // Clips to (1900, 1070, 20, 10).
        reg.add_xywh(2000, 0, 100, 100);    // Fully offscreen -> dropped.
        reg.add_xywh(-100, -100, 50, 50);   // Fully offscreen -> dropped.

        reg.clip_to_screen(1920, 1080);
        assert_eq!(reg.len(), 2);
        assert!(reg.covers_rect(DamageRect::new(0, 0, 30, 30)));
        assert!(reg.covers_rect(DamageRect::new(1900, 1070, 20, 10)));
        assert_eq!(reg.total_area(), 30 * 30 + 20 * 10);
    }

    #[test]
    fn bandwidth_saved_calculator_matches_exact_ratios() {
        let mut reg: DamageRegion = DamageRegion::new();
        // Empty damage -> 100% saved.
        let empty_stats = reg.bandwidth_stats(1920, 1080);
        assert_eq!(empty_stats.dirty_pixels, 0);
        assert_eq!(empty_stats.saved_bps, 10_000);
        assert_eq!(empty_stats.saved_percent, 100);

        // 25% of 1000x1000 screen dirty -> 75% saved (7500 bps).
        reg.add_xywh(0, 0, 500, 500);
        let q_stats = reg.bandwidth_stats(1000, 1000);
        assert_eq!(q_stats.dirty_pixels, 250_000);
        assert_eq!(q_stats.dirty_bps, 2_500);
        assert_eq!(q_stats.saved_bps, 7_500);
        assert_eq!(q_stats.saved_percent, 75);

        // Full screen dirty -> 0% saved.
        reg.add_xywh(0, 0, 1000, 1000);
        assert_eq!(reg.bandwidth_saved_percent(1000, 1000), 0);
        assert_eq!(reg.bandwidth_saved_bps(1000, 1000), 0);
    }
}
