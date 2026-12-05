// SPDX-License-Identifier: GPL-3.0-only
//! Content-Hashed Dirty-Frame Render Cache & Horizontal Tile Scheduler for Splicy.
//!
//! `no_std`-compatible (`core` + `alloc`) and `#![forbid(unsafe_code)]`.
//!
//! - Hashes `(clip_id, source_frame, effect_stack_hash, grade_hash)` into a
//!   deterministic 64-bit [`FrameKey`] with full avalanche mixing.
//! - Skips re-rendering unchanged timeline frames during scrubbing and re-export
//!   via [`RenderFrameCache`], tracking cache hits, misses, and LRU evictions.
//! - Splits dirty frames into balanced horizontal [`TileJob`] bands for
//!   multi-core worker threads with zero gaps, zero overlaps, and at most 1 row
//!   difference between the tallest and shortest tile.

use alloc::vec;
use alloc::vec::Vec;

/// 64-bit content hash uniquely identifying a rendered frame's inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FrameKey(pub u64);

/// Input parameters that determine a rendered video frame's pixel output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FrameDescriptor {
    pub clip_id: u64,
    pub source_frame: u64,
    pub effect_stack_hash: u64,
    pub grade_hash: u64,
}

impl FrameDescriptor {
    pub const fn new(
        clip_id: u64,
        source_frame: u64,
        effect_stack_hash: u64,
        grade_hash: u64,
    ) -> Self {
        Self {
            clip_id,
            source_frame,
            effect_stack_hash,
            grade_hash,
        }
    }

    /// Compute the deterministic 64-bit content [`FrameKey`] for this descriptor.
    #[inline]
    pub const fn frame_key(&self) -> FrameKey {
        hash_frame_key(
            self.clip_id,
            self.source_frame,
            self.effect_stack_hash,
            self.grade_hash,
        )
    }
}

/// SplitMix64 avalanche finalizer (pure integer, `const`, `no_std`).
#[inline]
const fn mix64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Deterministically hash `(clip_id, source_frame, effect_stack_hash, grade_hash)`
/// into a 64-bit [`FrameKey`].
#[inline]
pub const fn hash_frame_key(
    clip_id: u64,
    source_frame: u64,
    effect_stack_hash: u64,
    grade_hash: u64,
) -> FrameKey {
    const SEED: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut h = mix64(SEED ^ clip_id);
    h = mix64(h.rotate_left(17) ^ source_frame.wrapping_mul(0x517c_c1b7_2722_0a95));
    h = mix64(h.rotate_left(23) ^ effect_stack_hash.wrapping_mul(0x2545_f491_4f6c_dd1d));
    h = mix64(h.rotate_left(31) ^ grade_hash.wrapping_mul(0x94d0_49bb_1331_11eb));
    FrameKey(h)
}

/// Deterministically hash an ordered sequence of effect parameter hashes.
pub fn hash_effect_stack(effect_hashes: &[u64]) -> u64 {
    let mut h = mix64(0x6a09_e667_f3bc_c908 ^ (effect_hashes.len() as u64));
    for &eh in effect_hashes {
        h = mix64(h.rotate_left(13) ^ eh);
    }
    h
}

/// A horizontal tile rendering job assigned to a multi-core worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileJob {
    /// Timeline frame index this tile belongs to.
    pub timeline_frame: u64,
    /// Content hash of the frame being rendered.
    pub key: FrameKey,
    /// Full frame width in pixels.
    pub width: u32,
    /// Inclusive starting scanline (`0..full_height`).
    pub y_start: u32,
    /// Exclusive ending scanline (`y_start < y_end <= full_height`).
    pub y_end: u32,
    /// Zero-based tile index within this frame.
    pub tile_index: u32,
    /// Suggested worker slot (`tile_index % worker_count`).
    pub worker_hint: u32,
}

impl TileJob {
    /// Number of scanlines in this horizontal tile.
    #[inline]
    pub const fn height(&self) -> u32 {
        self.y_end - self.y_start
    }

    /// Number of pixels covered by this tile.
    #[inline]
    pub const fn pixel_count(&self) -> usize {
        (self.width as usize) * (self.height() as usize)
    }
}

/// Split a dirty frame of `(width, height)` into balanced horizontal [`TileJob`] bands
/// for `worker_count` parallel workers.
///
/// Guarantees:
/// - Returns empty `Vec` if `width == 0` or `height == 0`.
/// - Treats `worker_count == 0` as `1`.
/// - Caps tile count at `height` so no empty zero-row tiles are produced.
/// - Remainder rows (`height % tiles`) are distributed +1 each to the first `r` tiles,
///   so `max_tile_height - min_tile_height <= 1` and `[0..height)` is covered contiguously.
pub fn schedule_horizontal_tiles(
    timeline_frame: u64,
    key: FrameKey,
    width: u32,
    height: u32,
    worker_count: usize,
) -> Vec<TileJob> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let workers = worker_count.max(1);
    let tile_count = workers.min(height as usize) as u32;
    let base_rows = height / tile_count;
    let extra_rows = height % tile_count;

    let mut tiles = Vec::with_capacity(tile_count as usize);
    let mut y = 0u32;
    for idx in 0..tile_count {
        let rows = base_rows + if idx < extra_rows { 1 } else { 0 };
        let y_end = y + rows;
        tiles.push(TileJob {
            timeline_frame,
            key,
            width,
            y_start: y,
            y_end,
            tile_index: idx,
            worker_hint: idx % (workers as u32),
        });
        y = y_end;
    }
    tiles
}

/// Budget configuration for [`RenderFrameCache`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderCacheConfig {
    pub max_entries: usize,
    pub max_bytes: usize,
}

impl RenderCacheConfig {
    /// Default desktop/export budget: 512 frames, 256 MiB.
    pub const fn standard() -> Self {
        Self {
            max_entries: 512,
            max_bytes: 256 * 1024 * 1024,
        }
    }

    /// Low-memory guest budget: 64 frames, 16 MiB.
    pub const fn low_memory() -> Self {
        Self {
            max_entries: 64,
            max_bytes: 16 * 1024 * 1024,
        }
    }
}

impl Default for RenderCacheConfig {
    fn default() -> Self {
        Self::standard()
    }
}

/// A cached rendered frame stored by [`FrameKey`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedFrame {
    pub key: FrameKey,
    pub width: u32,
    pub height: u32,
    /// Packed `0xAARRGGBB` pixel buffer (`width * height`).
    pub pixels: Vec<u32>,
}

impl RenderedFrame {
    pub fn new(key: FrameKey, width: u32, height: u32, pixels: Vec<u32>) -> Self {
        Self {
            key,
            width,
            height,
            pixels,
        }
    }

    #[inline]
    pub fn byte_len(&self) -> usize {
        self.pixels.len().saturating_mul(4)
    }
}

/// Decision for a single timeline frame during render planning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameDisposition {
    /// Frame was found in the content-hashed cache; re-rendering is skipped.
    Cached { timeline_frame: u64, key: FrameKey },
    /// Frame is dirty (cache miss) and has `tile_count` horizontal tiles scheduled.
    Dirty {
        timeline_frame: u64,
        key: FrameKey,
        tile_count: u32,
    },
}

/// Output of [`RenderFrameCache::plan_timeline_render`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderPlan {
    pub dispositions: Vec<FrameDisposition>,
    pub tiles: Vec<TileJob>,
    pub cached_frames: usize,
    pub dirty_frames: usize,
}

impl RenderPlan {
    /// Total timeline frames inspected in this plan.
    #[inline]
    pub fn total_frames(&self) -> usize {
        self.cached_frames + self.dirty_frames
    }

    /// Integer percentage (`0..=100`) of frames served from cache.
    #[inline]
    pub fn cache_hit_percent(&self) -> u32 {
        let total = self.total_frames();
        if total == 0 {
            return 0;
        }
        ((self.cached_frames * 100) / total) as u32
    }
}

#[derive(Clone, Debug)]
struct CacheSlot {
    frame: RenderedFrame,
    last_used: u64,
}

/// Content-hashed LRU render cache that skips unchanged timeline frames and
/// schedules balanced horizontal tile jobs for dirty frames.
#[derive(Clone, Debug)]
pub struct RenderFrameCache {
    config: RenderCacheConfig,
    entries: Vec<CacheSlot>,
    total_bytes: usize,
    clock: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

impl Default for RenderFrameCache {
    fn default() -> Self {
        Self::new(RenderCacheConfig::standard())
    }
}

impl RenderFrameCache {
    pub fn new(config: RenderCacheConfig) -> Self {
        Self {
            config,
            entries: Vec::new(),
            total_bytes: 0,
            clock: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[inline]
    pub fn config(&self) -> RenderCacheConfig {
        self.config
    }

    /// Check whether `key` is currently cached without mutating LRU timestamps or stats.
    pub fn contains(&self, key: FrameKey) -> bool {
        self.entries.iter().any(|s| s.frame.key == key)
    }

    /// Look up a cached frame by [`FrameKey`], updating LRU recency and hit/miss counters.
    pub fn get(&mut self, key: FrameKey) -> Option<&RenderedFrame> {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        if let Some(pos) = self.entries.iter().position(|s| s.frame.key == key) {
            self.entries[pos].last_used = tick;
            self.hits += 1;
            Some(&self.entries[pos].frame)
        } else {
            self.misses += 1;
            None
        }
    }

    /// Insert or replace a rendered frame, evicting least-recently-used entries
    /// until both `max_entries` and `max_bytes` budgets are satisfied.
    pub fn insert(&mut self, frame: RenderedFrame) {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        let new_bytes = frame.byte_len();

        // Remove existing entry with the same key if present.
        if let Some(pos) = self.entries.iter().position(|s| s.frame.key == frame.key) {
            let old = self.entries.swap_remove(pos);
            self.total_bytes = self.total_bytes.saturating_sub(old.frame.byte_len());
        }

        // If a single frame exceeds the entire byte budget or max_entries == 0, do not store.
        if self.config.max_entries == 0 || new_bytes > self.config.max_bytes {
            return;
        }

        // Evict LRU entries until there is room.
        while !self.entries.is_empty()
            && (self.entries.len() >= self.config.max_entries
                || self.total_bytes.saturating_add(new_bytes) > self.config.max_bytes)
        {
            self.evict_lru();
        }

        self.total_bytes = self.total_bytes.saturating_add(new_bytes);
        self.entries.push(CacheSlot {
            frame,
            last_used: tick,
        });
    }

    /// Invalidate a single cached frame by key. Returns true if it was present.
    pub fn invalidate(&mut self, key: FrameKey) -> bool {
        if let Some(pos) = self.entries.iter().position(|s| s.frame.key == key) {
            let old = self.entries.swap_remove(pos);
            self.total_bytes = self.total_bytes.saturating_sub(old.frame.byte_len());
            true
        } else {
            false
        }
    }

    /// Clear all cached frames.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    /// Plan a timeline scrub or export pass:
    /// - Unchanged frames whose [`FrameKey`] is already in cache are marked
    ///   [`FrameDisposition::Cached`] (skipped!).
    /// - Dirty frames (cache misses) are split into balanced horizontal [`TileJob`]s
    ///   across `worker_count` workers.
    /// - Duplicate dirty keys within the same batch are deduplicated so identical
    ///   hold-frames/stills are only rendered once.
    pub fn plan_timeline_render(
        &mut self,
        timeline_frames: &[(u64, FrameDescriptor)],
        width: u32,
        height: u32,
        worker_count: usize,
    ) -> RenderPlan {
        let mut dispositions = Vec::with_capacity(timeline_frames.len());
        let mut tiles = Vec::new();
        let mut scheduled_keys: Vec<FrameKey> = Vec::new();
        let mut cached_frames = 0usize;
        let mut dirty_frames = 0usize;

        for &(timeline_frame, desc) in timeline_frames {
            let key = desc.frame_key();
            // A cached frame only counts if it was rendered at this output size.
            let cached = self
                .get(key)
                .is_some_and(|f| f.width == width && f.height == height);
            if cached || scheduled_keys.contains(&key) {
                cached_frames += 1;
                dispositions.push(FrameDisposition::Cached {
                    timeline_frame,
                    key,
                });
            } else {
                dirty_frames += 1;
                scheduled_keys.push(key);
                let frame_tiles =
                    schedule_horizontal_tiles(timeline_frame, key, width, height, worker_count);
                let tile_count = frame_tiles.len() as u32;
                tiles.extend(frame_tiles);
                dispositions.push(FrameDisposition::Dirty {
                    timeline_frame,
                    key,
                    tile_count,
                });
            }
        }

        RenderPlan {
            dispositions,
            tiles,
            cached_frames,
            dirty_frames,
        }
    }

    /// Helper to assemble a full [`RenderedFrame`] from tile pixel slices and insert it
    /// into the cache.
    pub fn commit_tiles(
        &mut self,
        key: FrameKey,
        width: u32,
        height: u32,
        rendered_tiles: &[(TileJob, &[u32])],
    ) {
        let total_pixels = (width as usize).saturating_mul(height as usize);
        let mut pixels = vec![0u32; total_pixels];
        let stride = width as usize;
        for (job, tile_pixels) in rendered_tiles {
            if job.key != key || job.width != width || job.y_end > height {
                continue;
            }
            let start = (job.y_start as usize) * stride;
            let expected = job.pixel_count();
            let copy_len = expected.min(tile_pixels.len()).min(total_pixels - start);
            pixels[start..start + copy_len].copy_from_slice(&tile_pixels[..copy_len]);
        }
        self.insert(RenderedFrame::new(key, width, height, pixels));
    }

    fn evict_lru(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        let mut lru_idx = 0;
        for i in 1..self.entries.len() {
            if self.entries[i].last_used < self.entries[lru_idx].last_used {
                lru_idx = i;
            }
        }
        let evicted = self.entries.swap_remove(lru_idx);
        self.total_bytes = self.total_bytes.saturating_sub(evicted.frame.byte_len());
        self.evictions += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_key_is_deterministic_and_sensitive_to_every_field() {
        let base = FrameDescriptor::new(10, 42, 0xaaaa_bbbb, 0x1111_2222);
        let k_base = base.frame_key();
        assert_eq!(k_base, base.frame_key());

        // Mutating each field individually must produce a distinct 64-bit key.
        let k_clip = FrameDescriptor::new(11, 42, 0xaaaa_bbbb, 0x1111_2222).frame_key();
        let k_frame = FrameDescriptor::new(10, 43, 0xaaaa_bbbb, 0x1111_2222).frame_key();
        let k_fx = FrameDescriptor::new(10, 42, 0xaaaa_bbbc, 0x1111_2222).frame_key();
        let k_grade = FrameDescriptor::new(10, 42, 0xaaaa_bbbb, 0x1111_2223).frame_key();

        let keys = [k_base, k_clip, k_frame, k_fx, k_grade];
        for i in 0..keys.len() {
            for j in (i + 1)..keys.len() {
                assert_ne!(keys[i], keys[j], "collision between index {} and {}", i, j);
            }
        }

        // Effect stack hash is order-sensitive.
        assert_ne!(hash_effect_stack(&[1, 2]), hash_effect_stack(&[2, 1]));
    }

    #[test]
    fn dirty_frame_cache_skips_unchanged_frames_on_reexport() {
        let mut cache = RenderFrameCache::new(RenderCacheConfig::standard());
        let grade_v1 = 0x100u64;
        let grade_v2 = 0x200u64;
        let fx = hash_effect_stack(&[11, 22, 33]);

        // Initial 10-frame timeline: all 10 are dirty.
        let mut timeline: Vec<(u64, FrameDescriptor)> = (0..10)
            .map(|f| (f, FrameDescriptor::new(1, f, fx, grade_v1)))
            .collect();

        let plan1 = cache.plan_timeline_render(&timeline, 64, 32, 4);
        assert_eq!(plan1.dirty_frames, 10);
        assert_eq!(plan1.cached_frames, 0);
        assert_eq!(plan1.tiles.len(), 40);

        // Simulate rendering all 10 frames into cache.
        for &(f, desc) in &timeline {
            cache.insert(RenderedFrame::new(
                desc.frame_key(),
                64,
                32,
                vec![f as u32; 64 * 32],
            ));
        }

        // Edit color grade on frames 4 and 5 only, then re-plan export.
        timeline[4].1.grade_hash = grade_v2;
        timeline[5].1.grade_hash = grade_v2;

        let plan2 = cache.plan_timeline_render(&timeline, 64, 32, 4);
        assert_eq!(plan2.cached_frames, 8);
        assert_eq!(plan2.dirty_frames, 2);
        assert_eq!(plan2.cache_hit_percent(), 80);

        // A different output size must re-render every frame, not reuse 64x32 pixels.
        let plan3 = cache.plan_timeline_render(&timeline, 128, 64, 4);
        assert_eq!(plan3.cached_frames, 0);
        assert_eq!(plan3.dirty_frames, 10);
        assert_eq!(plan2.tiles.len(), 8); // 2 dirty frames * 4 tiles each
        assert!(plan2
            .tiles
            .iter()
            .all(|t| t.timeline_frame == 4 || t.timeline_frame == 5));
    }

    #[test]
    fn horizontal_tile_scheduler_balances_rows_without_gaps_or_overlaps() {
        let key = FrameKey(0xdead_beef);

        // Exact division: 1080p across 8 workers -> 8 tiles of 135 rows.
        let tiles_1080 = schedule_horizontal_tiles(0, key, 1920, 1080, 8);
        assert_eq!(tiles_1080.len(), 8);
        assert!(tiles_1080.iter().all(|t| t.height() == 135));

        // Non-divisible height: 1081 across 8 workers -> 1 tile of 136 rows, 7 tiles of 135 rows.
        let tiles_odd = schedule_horizontal_tiles(1, key, 1920, 1081, 8);
        assert_eq!(tiles_odd.len(), 8);
        let mut cursor = 0;
        let mut min_h = u32::MAX;
        let mut max_h = 0;
        for t in &tiles_odd {
            assert_eq!(t.y_start, cursor);
            cursor = t.y_end;
            min_h = min_h.min(t.height());
            max_h = max_h.max(t.height());
        }
        assert_eq!(cursor, 1081);
        assert!(max_h - min_h <= 1);
        assert_eq!(tiles_odd[0].height(), 136);
        assert_eq!(tiles_odd[7].height(), 135);

        // More workers than rows: height 3, 16 workers -> 3 tiles of 1 row each.
        let tiles_tiny = schedule_horizontal_tiles(2, key, 100, 3, 16);
        assert_eq!(tiles_tiny.len(), 3);
        assert!(tiles_tiny.iter().all(|t| t.height() == 1));

        // Zero workers defaults to 1 tile; zero width or height yields 0 tiles.
        assert_eq!(schedule_horizontal_tiles(3, key, 64, 64, 0).len(), 1);
        assert!(schedule_horizontal_tiles(4, key, 0, 64, 4).is_empty());
        assert!(schedule_horizontal_tiles(5, key, 64, 0, 4).is_empty());
    }

    #[test]
    fn lru_eviction_and_tile_commit_round_trip() {
        // Budget fits at most 2 frames of 4x4 pixels (64 bytes each -> 128 bytes total).
        let mut cache = RenderFrameCache::new(RenderCacheConfig {
            max_entries: 2,
            max_bytes: 128,
        });

        let d0 = FrameDescriptor::new(1, 0, 0, 0);
        let d1 = FrameDescriptor::new(1, 1, 0, 0);
        let d2 = FrameDescriptor::new(1, 2, 0, 0);

        // Render d0 via tiles and commit.
        let jobs = schedule_horizontal_tiles(0, d0.frame_key(), 4, 4, 2);
        let top = vec![0x00ff_0000u32; jobs[0].pixel_count()];
        let bot = vec![0x0000_00ffu32; jobs[1].pixel_count()];
        cache.commit_tiles(d0.frame_key(), 4, 4, &[(jobs[0], &top), (jobs[1], &bot)]);

        let f0 = cache.get(d0.frame_key()).unwrap();
        assert_eq!(f0.pixels[0], 0x00ff_0000);
        assert_eq!(f0.pixels[15], 0x0000_00ff);

        // Insert d1, touch d0 so d1 becomes LRU, then insert d2 -> d1 must be evicted.
        cache.insert(RenderedFrame::new(d1.frame_key(), 4, 4, vec![1; 16]));
        assert!(cache.get(d0.frame_key()).is_some());
        cache.insert(RenderedFrame::new(d2.frame_key(), 4, 4, vec![2; 16]));

        assert_eq!(cache.len(), 2);
        assert_eq!(cache.evictions, 1);
        assert!(cache.contains(d0.frame_key()));
        assert!(!cache.contains(d1.frame_key()));
        assert!(cache.contains(d2.frame_key()));
    }
}
