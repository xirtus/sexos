// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust 2D shelf-packed LRU glyph texture atlas (`R8` 8-bit coverage).
//!
//! Packs rasterized 8-bit glyph coverage bitmaps into a single contiguous
//! texture buffer suitable for GPU upload, tracks a minimal dirty bounding
//! rectangle ([`GlyphAtlas::take_dirty_rect`]) for incremental texture updates,
//! evicts least-recently-used shelves (or repacks hot entries when a taller
//! shelf is needed) under capacity pressure, and reports hit-rate / fill-ratio
//! telemetry via [`AtlasTelemetry`].

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

/// Cache key identifying a rasterized glyph bitmap in [`GlyphAtlas`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AtlasKey {
    /// Caller-assigned font face identifier.
    pub font_id: u32,
    /// Glyph index within the font face.
    pub glyph_id: u16,
    /// Pixel size in 26.6 fixed-point (1/64 px per em, matching `sex-font`).
    pub px_size_q6: u32,
    /// Subpixel phase bin (e.g. `0..4` for quarter-pixel horizontal snapping).
    pub subpixel_bin: u8,
}

impl AtlasKey {
    /// Creates a new [`AtlasKey`].
    pub const fn new(font_id: u32, glyph_id: u16, px_size_q6: u32, subpixel_bin: u8) -> Self {
        Self {
            font_id,
            glyph_id,
            px_size_q6,
            subpixel_bin,
        }
    }
}

/// Axis-aligned rectangle inside the atlas texture, in texels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AtlasRegion {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl AtlasRegion {
    /// Creates a new [`AtlasRegion`].
    pub const fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    /// Returns `true` when either width or height is zero.
    pub const fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// Area in texels.
    pub const fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }

    /// Exclusive right edge (`x + w`).
    pub const fn right(&self) -> u32 {
        self.x.saturating_add(self.w)
    }

    /// Exclusive bottom edge (`y + h`).
    pub const fn bottom(&self) -> u32 {
        self.y.saturating_add(self.h)
    }

    /// Returns `true` if the two non-empty regions overlap in at least one texel.
    pub const fn intersects(&self, other: &Self) -> bool {
        if self.is_empty() || other.is_empty() {
            return false;
        }
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    /// Returns the smallest bounding rectangle containing both `self` and `other`.
    pub const fn union(&self, other: &Self) -> Self {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let min_x = if self.x < other.x { self.x } else { other.x };
        let min_y = if self.y < other.y { self.y } else { other.y };
        let max_r = if self.right() > other.right() {
            self.right()
        } else {
            other.right()
        };
        let max_b = if self.bottom() > other.bottom() {
            self.bottom()
        } else {
            other.bottom()
        };
        Self {
            x: min_x,
            y: min_y,
            w: max_r - min_x,
            h: max_b - min_y,
        }
    }
}

/// Errors returned when inserting into a [`GlyphAtlas`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtlasError {
    /// The glyph bitmap exceeds the atlas texture dimensions.
    OversizedGlyph {
        w: u32,
        h: u32,
        atlas_w: u32,
        atlas_h: u32,
    },
    /// The supplied bitmap slice length did not equal `w * h`.
    BitmapLengthMismatch { expected: usize, actual: usize },
}

/// Snapshot of [`GlyphAtlas`] residency, hit rate, and eviction telemetry.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AtlasTelemetry {
    pub width: u32,
    pub height: u32,
    pub entry_count: usize,
    pub shelf_count: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub shelf_evictions: u64,
    pub repacks: u64,
    pub used_pixels: u64,
    pub total_pixels: u64,
    /// `hits / (hits + misses)` in `[0.0, 1.0]`, or `0.0` before any lookup.
    pub hit_rate: f32,
    /// `used_pixels / total_pixels` in `[0.0, 1.0]`.
    pub fill_ratio: f32,
}

#[derive(Clone, Copy, Debug)]
struct Shelf {
    y: u32,
    height: u32,
    cursor_x: u32,
    last_used: u64,
    live_entries: usize,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    region: AtlasRegion,
    /// Shelf index, or `usize::MAX` for zero-area entries (e.g. space).
    shelf_idx: usize,
    last_used: u64,
}

const NO_SHELF: usize = usize::MAX;

/// Contiguous 8-bit coverage texture atlas using 2D shelf packing and LRU eviction.
pub struct GlyphAtlas {
    width: u32,
    height: u32,
    padding: u32,
    pixels: Vec<u8>,
    shelves: Vec<Shelf>,
    next_y: u32,
    entries: BTreeMap<AtlasKey, Entry>,
    dirty_rect: Option<AtlasRegion>,
    stamp: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
    shelf_evictions: u64,
    repacks: u64,
    used_pixels: u64,
}

impl GlyphAtlas {
    /// Creates a new `width` x `height` atlas with 1-texel inter-glyph padding.
    ///
    /// Both `width` and `height` are clamped to at least `1`.
    pub fn new(width: u32, height: u32) -> Self {
        Self::with_padding(width, height, 1)
    }

    /// Creates a new `width` x `height` atlas with explicit inter-glyph `padding`.
    pub fn with_padding(width: u32, height: u32, padding: u32) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        let len = (width as usize).saturating_mul(height as usize);
        Self {
            width,
            height,
            padding,
            pixels: vec![0u8; len],
            shelves: Vec::new(),
            next_y: 0,
            entries: BTreeMap::new(),
            dirty_rect: None,
            stamp: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
            shelf_evictions: 0,
            repacks: 0,
            used_pixels: 0,
        }
    }

    /// Atlas texture width in texels.
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Atlas texture height in texels.
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Configured padding between adjacent packed glyphs, in texels.
    pub const fn padding(&self) -> u32 {
        self.padding
    }

    /// Contiguous row-major 8-bit coverage buffer (`width * height` bytes).
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Number of glyphs currently resident in the atlas.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no glyphs are currently cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of allocated horizontal shelves.
    pub fn shelf_count(&self) -> usize {
        self.shelves.len()
    }

    /// Current dirty bounding rectangle pending GPU upload, without clearing it.
    pub const fn dirty_rect(&self) -> Option<AtlasRegion> {
        self.dirty_rect
    }

    /// Takes and clears the dirty upload bounding rectangle.
    ///
    /// Returns `None` if no pixels have changed since the last call.
    pub fn take_dirty_rect(&mut self) -> Option<AtlasRegion> {
        self.dirty_rect.take()
    }

    /// Looks up `key` without modifying hit/miss counters or LRU recency.
    pub fn peek(&self, key: AtlasKey) -> Option<AtlasRegion> {
        self.entries.get(&key).map(|e| e.region)
    }

    /// Looks up `key`, updating hit/miss counters and touching LRU recency on hit.
    pub fn get(&mut self, key: AtlasKey) -> Option<AtlasRegion> {
        if let Some(entry) = self.entries.get_mut(&key) {
            self.hits = self.hits.saturating_add(1);
            self.stamp = self.stamp.saturating_add(1);
            entry.last_used = self.stamp;
            let shelf_idx = entry.shelf_idx;
            let region = entry.region;
            if shelf_idx != NO_SHELF {
                if let Some(shelf) = self.shelves.get_mut(shelf_idx) {
                    shelf.last_used = self.stamp;
                }
            }
            Some(region)
        } else {
            self.misses = self.misses.saturating_add(1);
            None
        }
    }

    /// Inserts (or updates) a rasterized 8-bit coverage bitmap for `key`.
    ///
    /// If the atlas cannot fit the glyph on an existing or new shelf, the
    /// least-recently-used shelf capable of holding `h` is evicted and reused;
    /// if no existing shelf is tall enough, hot entries are repacked so the new
    /// glyph always fits as long as `w <= width && h <= height`.
    pub fn insert(
        &mut self,
        key: AtlasKey,
        w: u32,
        h: u32,
        bitmap: &[u8],
    ) -> Result<AtlasRegion, AtlasError> {
        let expected = (w as usize).saturating_mul(h as usize);
        if bitmap.len() != expected {
            return Err(AtlasError::BitmapLengthMismatch {
                expected,
                actual: bitmap.len(),
            });
        }
        if w > self.width || h > self.height {
            return Err(AtlasError::OversizedGlyph {
                w,
                h,
                atlas_w: self.width,
                atlas_h: self.height,
            });
        }

        // Zero-area glyph (e.g. space): record without consuming texture space.
        if w == 0 || h == 0 {
            self.remove_existing_entry(key);
            self.stamp = self.stamp.saturating_add(1);
            let region = AtlasRegion::new(0, 0, 0, 0);
            self.entries.insert(
                key,
                Entry {
                    region,
                    shelf_idx: NO_SHELF,
                    last_used: self.stamp,
                },
            );
            return Ok(region);
        }

        // Fast path: key already exists with identical dimensions -> overwrite in place.
        if let Some(existing) = self.entries.get_mut(&key) {
            if existing.region.w == w && existing.region.h == h {
                self.stamp = self.stamp.saturating_add(1);
                existing.last_used = self.stamp;
                let region = existing.region;
                let shelf_idx = existing.shelf_idx;
                if shelf_idx != NO_SHELF {
                    if let Some(shelf) = self.shelves.get_mut(shelf_idx) {
                        shelf.last_used = self.stamp;
                    }
                }
                self.blit(region, bitmap);
                self.mark_dirty(region);
                return Ok(region);
            }
        }

        // Key exists with different dimensions -> remove stale entry first.
        self.remove_existing_entry(key);

        let (shelf_idx, region) = self.allocate_region(w, h);
        self.blit(region, bitmap);
        self.mark_dirty(region);

        self.stamp = self.stamp.saturating_add(1);
        self.shelves[shelf_idx].last_used = self.stamp;
        self.shelves[shelf_idx].live_entries += 1;
        self.used_pixels = self.used_pixels.saturating_add(region.area());
        self.entries.insert(
            key,
            Entry {
                region,
                shelf_idx,
                last_used: self.stamp,
            },
        );
        Ok(region)
    }

    /// Cache-aside helper: returns the cached region on hit, or calls `rasterize`
    /// to fill an 8-bit coverage buffer of length `w * h` and inserts it on miss.
    pub fn get_or_insert_with<F>(
        &mut self,
        key: AtlasKey,
        w: u32,
        h: u32,
        rasterize: F,
    ) -> Result<AtlasRegion, AtlasError>
    where
        F: FnOnce(&mut [u8]),
    {
        if let Some(region) = self.get(key) {
            return Ok(region);
        }
        if w > self.width || h > self.height {
            return Err(AtlasError::OversizedGlyph {
                w,
                h,
                atlas_w: self.width,
                atlas_h: self.height,
            });
        }
        let len = (w as usize).saturating_mul(h as usize);
        let mut buf = vec![0u8; len];
        if len > 0 {
            rasterize(&mut buf);
        }
        self.insert(key, w, h, &buf)
    }

    /// Copies the packed texels of `region` row-by-row into `dst`.
    ///
    /// Returns `false` if `region` is out of bounds or `dst.len() < region.w * region.h`.
    pub fn copy_region(&self, region: AtlasRegion, dst: &mut [u8]) -> bool {
        if region.right() > self.width || region.bottom() > self.height {
            return false;
        }
        let needed = (region.w as usize).saturating_mul(region.h as usize);
        if dst.len() < needed {
            return false;
        }
        let w = region.w as usize;
        let stride = self.width as usize;
        for row in 0..region.h as usize {
            let src_start = (region.y as usize + row) * stride + region.x as usize;
            let dst_start = row * w;
            dst[dst_start..dst_start + w].copy_from_slice(&self.pixels[src_start..src_start + w]);
        }
        true
    }

    /// Clears all cached glyphs and zeroes the texture buffer.
    pub fn clear(&mut self) {
        self.pixels.fill(0);
        self.shelves.clear();
        self.next_y = 0;
        self.entries.clear();
        self.used_pixels = 0;
        self.mark_dirty(AtlasRegion::new(0, 0, self.width, self.height));
    }

    /// Fraction of `get` lookups that hit in `[0.0, 1.0]`.
    pub fn hit_rate(&self) -> f32 {
        let total = self.hits.saturating_add(self.misses);
        if total == 0 {
            0.0
        } else {
            self.hits as f32 / total as f32
        }
    }

    /// Fraction of atlas texels occupied by live glyphs in `[0.0, 1.0]`.
    pub fn fill_ratio(&self) -> f32 {
        let total = self.width as u64 * self.height as u64;
        if total == 0 {
            0.0
        } else {
            self.used_pixels as f32 / total as f32
        }
    }

    /// Returns a snapshot of atlas telemetry counters and ratios.
    pub fn telemetry(&self) -> AtlasTelemetry {
        let total_pixels = self.width as u64 * self.height as u64;
        AtlasTelemetry {
            width: self.width,
            height: self.height,
            entry_count: self.entries.len(),
            shelf_count: self.shelves.len(),
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            shelf_evictions: self.shelf_evictions,
            repacks: self.repacks,
            used_pixels: self.used_pixels,
            total_pixels,
            hit_rate: self.hit_rate(),
            fill_ratio: self.fill_ratio(),
        }
    }

    fn remove_existing_entry(&mut self, key: AtlasKey) {
        if let Some(old) = self.entries.remove(&key) {
            self.used_pixels = self.used_pixels.saturating_sub(old.region.area());
            if old.shelf_idx != NO_SHELF {
                if let Some(shelf) = self.shelves.get_mut(old.shelf_idx) {
                    shelf.live_entries = shelf.live_entries.saturating_sub(1);
                }
            }
        }
    }

    fn mark_dirty(&mut self, region: AtlasRegion) {
        if region.is_empty() {
            return;
        }
        self.dirty_rect = Some(match self.dirty_rect {
            Some(cur) => cur.union(&region),
            None => region,
        });
    }

    fn blit(&mut self, region: AtlasRegion, bitmap: &[u8]) {
        let w = region.w as usize;
        let stride = self.width as usize;
        for row in 0..region.h as usize {
            let dst_start = (region.y as usize + row) * stride + region.x as usize;
            let src_start = row * w;
            self.pixels[dst_start..dst_start + w]
                .copy_from_slice(&bitmap[src_start..src_start + w]);
        }
    }

    fn zero_band(&mut self, y: u32, height: u32) {
        let y_end = y.saturating_add(height).min(self.height);
        if y >= y_end {
            return;
        }
        let stride = self.width as usize;
        let start = y as usize * stride;
        let end = y_end as usize * stride;
        self.pixels[start..end].fill(0);
        self.mark_dirty(AtlasRegion::new(0, y, self.width, y_end - y));
    }

    fn allocate_region(&mut self, w: u32, h: u32) -> (usize, AtlasRegion) {
        // 1. Best-fit shelf whose height is close to `h` (within 1.5x or +8px).
        let max_shelf_h = h.saturating_add((h / 2).max(8));
        if let Some(idx) = self.find_best_shelf(w, h, max_shelf_h) {
            let region = self.place_on_shelf(idx, w, h);
            return (idx, region);
        }

        // 2. Open a new shelf if vertical room remains.
        if self.next_y.saturating_add(h) <= self.height {
            let y = self.next_y;
            self.next_y = y.saturating_add(h).saturating_add(self.padding);
            let idx = self.shelves.len();
            self.shelves.push(Shelf {
                y,
                height: h,
                cursor_x: 0,
                last_used: 0,
                live_entries: 0,
            });
            let region = self.place_on_shelf(idx, w, h);
            return (idx, region);
        }

        // 3. Relax height tolerance and try any existing shelf with enough free width.
        if let Some(idx) = self.find_best_shelf(w, h, u32::MAX) {
            let region = self.place_on_shelf(idx, w, h);
            return (idx, region);
        }

        // 4. Evict the least-recently-used shelf tall enough to hold `h`.
        if let Some(idx) = self.find_lru_shelf(h) {
            self.evict_shelf(idx);
            let region = self.place_on_shelf(idx, w, h);
            return (idx, region);
        }

        // 5. No single existing shelf is tall enough -> repack hottest entries that fit
        // alongside a fresh shelf of height `h`.
        self.repack_for_height(h);
        let y = self.next_y;
        debug_assert!(y.saturating_add(h) <= self.height);
        self.next_y = y.saturating_add(h).saturating_add(self.padding);
        let idx = self.shelves.len();
        self.shelves.push(Shelf {
            y,
            height: h,
            cursor_x: 0,
            last_used: 0,
            live_entries: 0,
        });
        let region = self.place_on_shelf(idx, w, h);
        (idx, region)
    }

    fn find_best_shelf(&self, w: u32, h: u32, max_height: u32) -> Option<usize> {
        let mut best: Option<(usize, u32)> = None;
        for (idx, shelf) in self.shelves.iter().enumerate() {
            if shelf.height < h || shelf.height > max_height {
                continue;
            }
            if shelf.cursor_x.saturating_add(w) > self.width {
                continue;
            }
            let waste = shelf.height - h;
            if best.map_or(true, |(_, best_waste)| waste < best_waste) {
                best = Some((idx, waste));
            }
        }
        best.map(|(idx, _)| idx)
    }

    fn find_lru_shelf(&self, min_height: u32) -> Option<usize> {
        let mut victim: Option<(usize, u64)> = None;
        for (idx, shelf) in self.shelves.iter().enumerate() {
            if shelf.height < min_height {
                continue;
            }
            // Prefer empty shelves first, otherwise oldest `last_used` timestamp.
            let score = if shelf.live_entries == 0 {
                0
            } else {
                shelf.last_used
            };
            if victim.map_or(true, |(_, best_score)| score < best_score) {
                victim = Some((idx, score));
            }
        }
        victim.map(|(idx, _)| idx)
    }

    fn place_on_shelf(&mut self, idx: usize, w: u32, h: u32) -> AtlasRegion {
        let shelf = &mut self.shelves[idx];
        let x = shelf.cursor_x;
        let y = shelf.y;
        shelf.cursor_x = x.saturating_add(w).saturating_add(self.padding);
        AtlasRegion::new(x, y, w, h)
    }

    fn evict_shelf(&mut self, shelf_idx: usize) {
        let mut removed_keys = Vec::new();
        for (&k, e) in &self.entries {
            if e.shelf_idx == shelf_idx {
                removed_keys.push(k);
            }
        }
        for k in removed_keys {
            if let Some(old) = self.entries.remove(&k) {
                self.used_pixels = self.used_pixels.saturating_sub(old.region.area());
                self.evictions = self.evictions.saturating_add(1);
            }
        }
        let (y, h) = {
            let shelf = &mut self.shelves[shelf_idx];
            shelf.cursor_x = 0;
            shelf.live_entries = 0;
            shelf.last_used = 0;
            (shelf.y, shelf.height)
        };
        self.shelf_evictions = self.shelf_evictions.saturating_add(1);
        self.zero_band(y, h.saturating_add(self.padding));
    }

    /// Repacks the hottest resident glyphs into a freshly compacted layout while
    /// reserving at least `reserve_h` vertical texels at the bottom for the
    /// incoming glyph.
    fn repack_for_height(&mut self, reserve_h: u32) {
        self.repacks = self.repacks.saturating_add(1);

        // Snapshot all resident entries with their pixel payloads.
        let mut snapshots: Vec<(AtlasKey, Entry, Vec<u8>)> = Vec::with_capacity(self.entries.len());
        let mut zero_entries: Vec<(AtlasKey, Entry)> = Vec::new();
        for (&key, &entry) in &self.entries {
            if entry.region.is_empty() {
                zero_entries.push((key, entry));
            } else {
                let mut buf = vec![0u8; (entry.region.w as usize) * (entry.region.h as usize)];
                self.copy_region(entry.region, &mut buf);
                snapshots.push((key, entry, buf));
            }
        }

        // Keep the most recently used entries first.
        snapshots.sort_by(|a, b| b.1.last_used.cmp(&a.1.last_used));

        let budget_h = self
            .height
            .saturating_sub(reserve_h)
            .saturating_sub(self.padding);

        // Reset atlas pixel buffer and shelf list.
        self.pixels.fill(0);
        self.shelves.clear();
        self.next_y = 0;
        self.entries.clear();
        self.used_pixels = 0;

        // Re-insert zero-area entries unconditionally.
        for (key, entry) in zero_entries {
            self.entries.insert(key, entry);
        }

        // Re-pack hot entries into `[0 .. budget_h)`.
        for (key, entry, buf) in snapshots {
            let w = entry.region.w;
            let h = entry.region.h;
            let max_shelf_h = h.saturating_add((h / 2).max(8));
            let placed = if let Some(idx) = self.find_best_shelf(w, h, max_shelf_h) {
                let region = self.place_on_shelf(idx, w, h);
                Some((idx, region))
            } else if self.next_y.saturating_add(h) <= budget_h {
                let y = self.next_y;
                self.next_y = y.saturating_add(h).saturating_add(self.padding);
                let idx = self.shelves.len();
                self.shelves.push(Shelf {
                    y,
                    height: h,
                    cursor_x: 0,
                    last_used: entry.last_used,
                    live_entries: 0,
                });
                let region = self.place_on_shelf(idx, w, h);
                Some((idx, region))
            } else if let Some(idx) = self.find_best_shelf(w, h, u32::MAX) {
                let region = self.place_on_shelf(idx, w, h);
                Some((idx, region))
            } else {
                None
            };

            if let Some((shelf_idx, region)) = placed {
                self.blit(region, &buf);
                let shelf = &mut self.shelves[shelf_idx];
                shelf.live_entries += 1;
                if entry.last_used > shelf.last_used {
                    shelf.last_used = entry.last_used;
                }
                self.used_pixels = self.used_pixels.saturating_add(region.area());
                self.entries.insert(
                    key,
                    Entry {
                        region,
                        shelf_idx,
                        last_used: entry.last_used,
                    },
                );
            } else {
                self.evictions = self.evictions.saturating_add(1);
            }
        }

        self.mark_dirty(AtlasRegion::new(0, 0, self.width, self.height));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_bitmap(w: u32, h: u32, val: u8) -> Vec<u8> {
        vec![val; (w * h) as usize]
    }

    #[test]
    fn packs_glyphs_without_overlap_and_preserves_pixels() {
        let mut atlas = GlyphAtlas::new(128, 128);
        let mut regions = Vec::new();

        for i in 0u16..32 {
            let w = 8 + (i % 5) as u32 * 3;
            let h = 10 + (i % 4) as u32 * 4;
            let val = ((i as u8).wrapping_mul(7)).max(1);
            let bmp = solid_bitmap(w, h, val);
            let key = AtlasKey::new(1, i, 16 * 64, 0);
            let region = atlas.insert(key, w, h, &bmp).expect("insert must succeed");
            assert_eq!(region.w, w);
            assert_eq!(region.h, h);
            assert!(region.right() <= atlas.width());
            assert!(region.bottom() <= atlas.height());

            // Verify pixel round-trip.
            let mut readback = vec![0u8; (w * h) as usize];
            assert!(atlas.copy_region(region, &mut readback));
            assert_eq!(readback, bmp);

            regions.push((key, region));
        }

        // Pairwise non-overlap check.
        for i in 0..regions.len() {
            for j in (i + 1)..regions.len() {
                assert!(
                    !regions[i].1.intersects(&regions[j].1),
                    "regions {:?} and {:?} overlap",
                    regions[i],
                    regions[j]
                );
            }
        }

        let stats = atlas.telemetry();
        assert_eq!(stats.entry_count, 32);
        assert!(stats.fill_ratio > 0.0 && stats.fill_ratio <= 1.0);
        assert_eq!(stats.evictions, 0);
    }

    #[test]
    fn dirty_rect_tracks_minimal_union_and_clears_on_take() {
        let mut atlas = GlyphAtlas::new(64, 64);
        assert_eq!(atlas.take_dirty_rect(), None);

        let k1 = AtlasKey::new(0, 1, 12 * 64, 0);
        let r1 = atlas.insert(k1, 10, 12, &solid_bitmap(10, 12, 200)).unwrap();
        assert_eq!(atlas.dirty_rect(), Some(r1));

        let k2 = AtlasKey::new(0, 2, 12 * 64, 0);
        let r2 = atlas.insert(k2, 8, 12, &solid_bitmap(8, 12, 150)).unwrap();
        let expected_union = r1.union(&r2);
        assert_eq!(atlas.take_dirty_rect(), Some(expected_union));
        assert_eq!(atlas.dirty_rect(), None);
        assert_eq!(atlas.take_dirty_rect(), None);

        // Cache hit does not dirty the texture.
        assert_eq!(atlas.get(k1), Some(r1));
        assert_eq!(atlas.take_dirty_rect(), None);
    }

    #[test]
    fn lru_shelf_eviction_keeps_hot_shelf_and_evicts_cold_shelf() {
        // 32x34 with 1px padding fits two 16px-tall shelves: y=0..16 and y=17..33.
        let mut atlas = GlyphAtlas::new(32, 34);
        let cold_a = AtlasKey::new(1, 1, 16 * 64, 0);
        let cold_b = AtlasKey::new(1, 2, 16 * 64, 0);
        let hot_a = AtlasKey::new(1, 3, 16 * 64, 0);
        let hot_b = AtlasKey::new(1, 4, 16 * 64, 0);

        // Fill shelf 0 (cold) and shelf 1 (hot).
        atlas.insert(cold_a, 15, 16, &solid_bitmap(15, 16, 11)).unwrap();
        atlas.insert(cold_b, 15, 16, &solid_bitmap(15, 16, 22)).unwrap();
        atlas.insert(hot_a, 15, 16, &solid_bitmap(15, 16, 33)).unwrap();
        atlas.insert(hot_b, 15, 16, &solid_bitmap(15, 16, 44)).unwrap();
        assert_eq!(atlas.shelf_count(), 2);

        // Touch shelf 1 so shelf 0 is strictly LRU.
        assert!(atlas.get(hot_a).is_some());
        assert!(atlas.get(hot_b).is_some());
        let _ = atlas.take_dirty_rect();

        // Insert a 5th 15x16 glyph -> must evict shelf 0 (cold_a, cold_b), preserving hot_a/hot_b.
        let fresh = AtlasKey::new(1, 5, 16 * 64, 0);
        let fresh_r = atlas.insert(fresh, 15, 16, &solid_bitmap(15, 16, 99)).unwrap();

        assert!(atlas.peek(cold_a).is_none());
        assert!(atlas.peek(cold_b).is_none());
        assert!(atlas.peek(hot_a).is_some());
        assert!(atlas.peek(hot_b).is_some());
        assert_eq!(atlas.peek(fresh), Some(fresh_r));

        let stats = atlas.telemetry();
        assert_eq!(stats.shelf_evictions, 1);
        assert_eq!(stats.evictions, 2);
        assert!(atlas.take_dirty_rect().is_some());
    }

    #[test]
    fn tall_glyph_triggers_repack_and_keeps_hottest_entries() {
        // Fill a 32x32 atlas with three short 9px shelves (y=0, 10, 20).
        let mut atlas = GlyphAtlas::new(32, 32);
        let k_old = AtlasKey::new(1, 1, 8 * 64, 0);
        let k_hot = AtlasKey::new(1, 2, 8 * 64, 0);
        atlas.insert(k_old, 30, 9, &solid_bitmap(30, 9, 10)).unwrap();
        atlas
            .insert(AtlasKey::new(1, 3, 8 * 64, 0), 30, 9, &solid_bitmap(30, 9, 20))
            .unwrap();
        atlas.insert(k_hot, 30, 9, &solid_bitmap(30, 9, 30)).unwrap();

        // Make k_hot hottest.
        assert!(atlas.get(k_hot).is_some());

        // Now insert a 20px-tall glyph: no existing 9px shelf fits, so atlas must repack.
        let k_tall = AtlasKey::new(1, 99, 24 * 64, 0);
        let tall_r = atlas
            .insert(k_tall, 24, 20, &solid_bitmap(24, 20, 255))
            .expect("repack must accommodate tall glyph");
        assert_eq!(tall_r.w, 24);
        assert_eq!(tall_r.h, 20);
        assert!(atlas.peek(k_tall).is_some());
        assert!(atlas.peek(k_hot).is_some(), "hottest glyph should survive repack");
        assert!(atlas.peek(k_old).is_none(), "coldest glyph should be evicted on repack");

        let stats = atlas.telemetry();
        assert_eq!(stats.repacks, 1);
        assert!(stats.evictions >= 1);
    }

    #[test]
    fn hit_rate_and_cache_aside_and_error_validation() {
        let mut atlas = GlyphAtlas::new(64, 64);
        let k = AtlasKey::new(2, 65, 14 * 64, 1);

        // Initial miss via get_or_insert_with.
        let mut raster_calls = 0usize;
        let r1 = atlas
            .get_or_insert_with(k, 10, 12, |buf| {
                raster_calls += 1;
                buf.fill(128);
            })
            .unwrap();
        assert_eq!(raster_calls, 1);

        // Next 3 lookups hit without calling rasterize.
        for _ in 0..3 {
            let r = atlas
                .get_or_insert_with(k, 10, 12, |_| {
                    raster_calls += 1;
                })
                .unwrap();
            assert_eq!(r, r1);
        }
        assert_eq!(raster_calls, 1);

        let stats = atlas.telemetry();
        assert_eq!(stats.misses, 1);
        assert_eq!(stats.hits, 3);
        assert!((stats.hit_rate - 0.75).abs() < 1e-6);

        // Error cases.
        assert_eq!(
            atlas.insert(k, 65, 10, &vec![0u8; 650]),
            Err(AtlasError::OversizedGlyph {
                w: 65,
                h: 10,
                atlas_w: 64,
                atlas_h: 64
            })
        );
        assert_eq!(
            atlas.insert(k, 10, 10, &[0u8; 5]),
            Err(AtlasError::BitmapLengthMismatch {
                expected: 100,
                actual: 5
            })
        );

        // Zero-area glyph (space) succeeds cleanly.
        let space = AtlasKey::new(2, 32, 14 * 64, 0);
        assert_eq!(atlas.insert(space, 0, 0, &[]).unwrap(), AtlasRegion::new(0, 0, 0, 0));
        assert_eq!(atlas.get(space), Some(AtlasRegion::new(0, 0, 0, 0)));
    }
}
