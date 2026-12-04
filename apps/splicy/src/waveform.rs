// SPDX-License-Identifier: GPL-3.0-only
//! Multi-resolution, byte-budgeted audio waveform peak cache for Splicy.
//!
//! Precomputes a power-of-two mipmap pyramid of `(min, max, rms)` buckets from
//! stereo PCM once per clip so timeline scrubbing and zooming stay locked at
//! 60 fps in O(viewport_columns) without re-decoding or rescanning raw audio.

use alloc::vec::Vec;
use sex_splice::Micros;

/// Maximum number of power-of-two mip levels stored per clip.
pub const MAX_MIP_LEVELS: usize = 12;

/// Default base bucket granularity (256 samples ≈ 5.33 ms at 48 kHz).
pub const DEFAULT_BASE_BUCKET_SAMPLES: usize = 256;

/// Min, max, and RMS amplitude for one time bucket of stereo audio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PeakBucket {
    pub min: i16,
    pub max: i16,
    /// Root-mean-square magnitude in `0..=32768`.
    pub rms: u16,
}

impl PeakBucket {
    #[inline]
    pub const fn silent() -> Self {
        Self {
            min: 0,
            max: 0,
            rms: 0,
        }
    }

    /// Merges two adjacent buckets into a coarser parent bucket.
    #[inline]
    pub fn merge(a: Self, b: Self) -> Self {
        let rms_sq = ((a.rms as u64) * (a.rms as u64) + (b.rms as u64) * (b.rms as u64)) / 2;
        Self {
            min: a.min.min(b.min),
            max: a.max.max(b.max),
            rms: isqrt_u64(rms_sq).min(u16::MAX as u64) as u16,
        }
    }
}

/// Integer square root (`floor(sqrt(n))`), `no_std` and exact.
#[inline]
fn isqrt_u64(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = 1u64 << ((64 - n.leading_zeros()).div_ceil(2));
    loop {
        let y = (x + n / x) >> 1;
        if y >= x {
            return x;
        }
        x = y;
    }
}

/// One zoom level in a [`WaveformMipmap`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeakMipLevel {
    pub samples_per_bucket: usize,
    pub buckets: Vec<PeakBucket>,
}

/// Power-of-two mipmap pyramid of audio waveform peaks for a single media clip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaveformMipmap {
    pub sample_rate: u32,
    pub total_samples: usize,
    pub levels: Vec<PeakMipLevel>,
}

impl WaveformMipmap {
    /// Builds a multi-resolution peak pyramid from stereo 16-bit PCM.
    pub fn from_pcm(pcm: &[[i16; 2]], sample_rate: u32, base_samples_per_bucket: usize) -> Self {
        let base = base_samples_per_bucket.max(1);
        let mut levels = Vec::new();
        if pcm.is_empty() || sample_rate == 0 {
            return Self {
                sample_rate,
                total_samples: pcm.len(),
                levels,
            };
        }

        // Level 0: single linear scan over stereo PCM.
        let num_buckets = pcm.len().div_ceil(base);
        let mut base_buckets = Vec::with_capacity(num_buckets);
        for chunk in pcm.chunks(base) {
            let mut min_v = i16::MAX;
            let mut max_v = i16::MIN;
            let mut sum_sq: u128 = 0;
            for &[l, r] in chunk {
                // Mono-mixed sample for balanced stereo waveform display, while
                // tracking true stereo min/max extrema.
                min_v = min_v.min(l).min(r);
                max_v = max_v.max(l).max(r);
                let mono = ((l as i32 + r as i32) / 2) as i64;
                sum_sq += (mono * mono) as u128;
            }
            let mean_sq = (sum_sq / (chunk.len() as u128)) as u64;
            base_buckets.push(PeakBucket {
                min: min_v,
                max: max_v,
                rms: isqrt_u64(mean_sq).min(u16::MAX as u64) as u16,
            });
        }
        levels.push(PeakMipLevel {
            samples_per_bucket: base,
            buckets: base_buckets,
        });

        // Coarser mip levels: merge pairs of buckets in O(N/2) per level.
        while levels.len() < MAX_MIP_LEVELS {
            let prev = levels.last().expect("level 0 exists");
            if prev.buckets.len() <= 1 {
                break;
            }
            let next_spb = match prev.samples_per_bucket.checked_mul(2) {
                Some(v) => v,
                None => break,
            };
            let mut next_buckets = Vec::with_capacity(prev.buckets.len().div_ceil(2));
            let mut i = 0;
            while i < prev.buckets.len() {
                let b = if i + 1 < prev.buckets.len() {
                    PeakBucket::merge(prev.buckets[i], prev.buckets[i + 1])
                } else {
                    prev.buckets[i]
                };
                next_buckets.push(b);
                i += 2;
            }
            levels.push(PeakMipLevel {
                samples_per_bucket: next_spb,
                buckets: next_buckets,
            });
        }

        Self {
            sample_rate,
            total_samples: pcm.len(),
            levels,
        }
    }

    /// Approximate heap memory footprint in bytes.
    pub fn byte_len(&self) -> usize {
        self.levels
            .iter()
            .map(|l| l.buckets.len() * core::mem::size_of::<PeakBucket>())
            .sum()
    }

    /// Selects the coarsest mip level whose bucket size does not exceed
    /// `samples_per_pixel` (so each screen column aggregates only 1–2 buckets).
    pub fn select_level(&self, samples_per_pixel: usize) -> usize {
        if self.levels.is_empty() {
            return 0;
        }
        let target = samples_per_pixel.max(1);
        let mut chosen = 0;
        for (idx, level) in self.levels.iter().enumerate() {
            if level.samples_per_bucket <= target {
                chosen = idx;
            } else {
                break;
            }
        }
        chosen
    }

    /// Samples `columns` waveform peak columns across `[start_sample, end_sample)`
    /// into `out` in O(`columns`) time using the optimal mip level.
    pub fn query_samples(
        &self,
        start_sample: usize,
        end_sample: usize,
        columns: usize,
        out: &mut Vec<PeakBucket>,
    ) {
        out.clear();
        if columns == 0 {
            return;
        }
        if self.levels.is_empty() || end_sample <= start_sample || start_sample >= self.total_samples {
            out.resize(columns, PeakBucket::silent());
            return;
        }
        let span = end_sample - start_sample;
        let samples_per_col = (span / columns).max(1);
        let level = &self.levels[self.select_level(samples_per_col)];
        let spb = level.samples_per_bucket;
        let nbuckets = level.buckets.len();

        out.reserve(columns);
        for col in 0..columns {
            let s0 = start_sample + (span * col) / columns;
            let s1 = (start_sample + (span * (col + 1)) / columns).max(s0 + 1);
            if s0 >= self.total_samples {
                out.push(PeakBucket::silent());
                continue;
            }
            let b0 = (s0 / spb).min(nbuckets - 1);
            let b1 = ((s1 - 1) / spb).min(nbuckets - 1);
            if b0 == b1 {
                out.push(level.buckets[b0]);
            } else {
                let mut min_v = i16::MAX;
                let mut max_v = i16::MIN;
                let mut rms_sq_sum: u128 = 0;
                let count = (b1 - b0 + 1) as u128;
                for b in &level.buckets[b0..=b1] {
                    min_v = min_v.min(b.min);
                    max_v = max_v.max(b.max);
                    rms_sq_sum += (b.rms as u128) * (b.rms as u128);
                }
                let rms = isqrt_u64((rms_sq_sum / count) as u64).min(u16::MAX as u64) as u16;
                out.push(PeakBucket {
                    min: min_v,
                    max: max_v,
                    rms,
                });
            }
        }
    }

    /// Samples `columns` waveform peak columns across source time `[from_us, to_us)`.
    pub fn query_range(
        &self,
        from_us: Micros,
        to_us: Micros,
        columns: usize,
        out: &mut Vec<PeakBucket>,
    ) {
        if self.sample_rate == 0 || to_us <= from_us {
            out.clear();
            out.resize(columns, PeakBucket::silent());
            return;
        }
        let s0 = ((from_us.max(0) as u128 * self.sample_rate as u128) / 1_000_000) as usize;
        let s1 = ((to_us.max(0) as u128 * self.sample_rate as u128) / 1_000_000) as usize;
        self.query_samples(s0, s1.max(s0 + 1), columns, out);
    }
}

/// Configuration for [`WaveformPeakCache`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaveformCacheConfig {
    pub max_entries: usize,
    pub max_bytes: usize,
}

impl WaveformCacheConfig {
    /// Standard budget: 64 clips, 16 MiB.
    pub const fn standard() -> Self {
        Self {
            max_entries: 64,
            max_bytes: 16 * 1024 * 1024,
        }
    }

    /// Low-memory budget for tight guest RAM: 16 clips, 2 MiB.
    pub const fn low_memory() -> Self {
        Self {
            max_entries: 16,
            max_bytes: 2 * 1024 * 1024,
        }
    }
}

impl Default for WaveformCacheConfig {
    fn default() -> Self {
        Self::standard()
    }
}

#[derive(Clone, Debug)]
struct WaveformEntry {
    media: u32,
    mipmap: WaveformMipmap,
    bytes: usize,
    last_access: u64,
}

/// Bounded LRU cache of multi-resolution [`WaveformMipmap`]s keyed by media id.
#[derive(Clone, Debug)]
pub struct WaveformPeakCache {
    pub config: WaveformCacheConfig,
    pub total_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    tick: u64,
    entries: Vec<WaveformEntry>,
}

impl Default for WaveformPeakCache {
    fn default() -> Self {
        Self::new(WaveformCacheConfig::standard())
    }
}

impl WaveformPeakCache {
    pub fn new(config: WaveformCacheConfig) -> Self {
        Self {
            config,
            total_bytes: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
            tick: 0,
            entries: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    /// Builds a mipmap from `pcm` and inserts it under `media`.
    /// Returns `false` if the mipmap exceeds `config.max_bytes` or `max_entries == 0`.
    pub fn insert_pcm(
        &mut self,
        media: u32,
        sample_rate: u32,
        base_samples_per_bucket: usize,
        pcm: &[[i16; 2]],
    ) -> bool {
        let mipmap = WaveformMipmap::from_pcm(pcm, sample_rate, base_samples_per_bucket);
        self.insert(media, mipmap)
    }

    /// Inserts a prebuilt [`WaveformMipmap`], evicting LRU entries as needed.
    pub fn insert(&mut self, media: u32, mipmap: WaveformMipmap) -> bool {
        let bytes = mipmap.byte_len();
        if bytes > self.config.max_bytes || self.config.max_entries == 0 {
            return false;
        }
        if let Some(pos) = self.entries.iter().position(|e| e.media == media) {
            let old = self.entries.remove(pos);
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
        }
        while !self.entries.is_empty()
            && (self.entries.len() >= self.config.max_entries
                || self.total_bytes + bytes > self.config.max_bytes)
        {
            self.evict_lru();
        }
        let tick = self.next_tick();
        self.total_bytes += bytes;
        self.entries.push(WaveformEntry {
            media,
            mipmap,
            bytes,
            last_access: tick,
        });
        true
    }

    /// Looks up a cached mipmap, updating LRU recency and hit/miss counters.
    pub fn get(&mut self, media: u32) -> Option<&WaveformMipmap> {
        if let Some(pos) = self.entries.iter().position(|e| e.media == media) {
            self.hits += 1;
            let tick = self.next_tick();
            self.entries[pos].last_access = tick;
            Some(&self.entries[pos].mipmap)
        } else {
            self.misses += 1;
            None
        }
    }

    /// Queries `columns` waveform peaks for `media` over `[from_us, to_us)` into `out`.
    /// Returns `true` on cache hit, `false` on cache miss.
    pub fn query(
        &mut self,
        media: u32,
        from_us: Micros,
        to_us: Micros,
        columns: usize,
        out: &mut Vec<PeakBucket>,
    ) -> bool {
        if let Some(mipmap) = self.get(media) {
            mipmap.query_range(from_us, to_us, columns, out);
            true
        } else {
            out.clear();
            false
        }
    }

    fn evict_lru(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        let lru_idx = self
            .entries
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| e.last_access)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let evicted = self.entries.remove(lru_idx);
        self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes);
        self.evictions += 1;
    }

    /// Updates budget limits and immediately evicts LRU entries if needed.
    pub fn resize(&mut self, config: WaveformCacheConfig) {
        self.config = config;
        while !self.entries.is_empty()
            && (self.entries.len() > self.config.max_entries
                || self.total_bytes > self.config.max_bytes)
        {
            self.evict_lru();
        }
    }

    /// Switches between standard and low-memory budgets.
    pub fn set_low_memory_mode(&mut self, enabled: bool) {
        self.resize(if enabled {
            WaveformCacheConfig::low_memory()
        } else {
            WaveformCacheConfig::standard()
        });
    }

    /// Purges any cached waveform for a closed media clip.
    pub fn evict_media(&mut self, media: u32) {
        if let Some(pos) = self.entries.iter().position(|e| e.media == media) {
            let evicted = self.entries.remove(pos);
            self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes);
            self.evictions += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_pcm(frames: usize, amp: i16) -> Vec<[i16; 2]> {
        (0..frames)
            .map(|i| {
                // Alternating square-ish wave so min = -amp, max = +amp, rms = amp.
                let v = if (i / 16) % 2 == 0 { amp } else { -amp };
                [v, v]
            })
            .collect()
    }

    #[test]
    fn mipmap_min_max_rms_and_multi_zoom_queries() {
        // 1 second of 48 kHz stereo audio: first half quiet (2000), second half loud (20000).
        let mut pcm = synthetic_pcm(24_000, 2000);
        pcm.extend(synthetic_pcm(24_000, 20_000));

        let mip = WaveformMipmap::from_pcm(&pcm, 48_000, 256);
        assert!(mip.levels.len() >= 6, "expected multi-level mip pyramid");
        assert_eq!(mip.levels[0].samples_per_bucket, 256);
        assert_eq!(mip.levels[1].samples_per_bucket, 512);

        // Zoomed-out query (10 columns across entire 1 second -> 4800 samples/col -> level >= 4).
        assert!(mip.select_level(4800) >= 4);
        let mut cols = Vec::new();
        mip.query_range(0, 1_000_000, 10, &mut cols);
        assert_eq!(cols.len(), 10);
        // First 4 columns are in the quiet half, last 4 in the loud half.
        for c in &cols[0..4] {
            assert_eq!(c.min, -2000);
            assert_eq!(c.max, 2000);
            assert!((c.rms as i32 - 2000).abs() <= 2);
        }
        for c in &cols[6..10] {
            assert_eq!(c.min, -20_000);
            assert_eq!(c.max, 20_000);
            assert!((c.rms as i32 - 20_000).abs() <= 2);
        }

        // Zoomed-in query (200 columns across 0.1s -> 24 samples/col -> level 0).
        assert_eq!(mip.select_level(24), 0);
        mip.query_range(500_000, 600_000, 200, &mut cols);
        assert_eq!(cols.len(), 200);
        assert!(cols.iter().all(|c| c.max == 20_000 && c.min == -20_000));
    }

    #[test]
    fn waveform_peak_cache_lru_eviction_and_byte_budget() {
        let pcm = synthetic_pcm(16_384, 12_000);
        let single_bytes = WaveformMipmap::from_pcm(&pcm, 48_000, 256).byte_len();
        assert!(single_bytes > 0);

        // Budget fits at most 2 clips by byte limit.
        let mut cache = WaveformPeakCache::new(WaveformCacheConfig {
            max_entries: 10,
            max_bytes: single_bytes * 2,
        });
        assert!(cache.insert_pcm(1, 48_000, 256, &pcm));
        assert!(cache.insert_pcm(2, 48_000, 256, &pcm));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.evictions, 0);

        // Touch media 1 so media 2 becomes LRU.
        let mut cols = Vec::new();
        assert!(cache.query(1, 0, 200_000, 16, &mut cols));
        assert_eq!(cols.len(), 16);
        assert_eq!(cache.hits, 1);

        // Inserting media 3 must evict media 2 (LRU), keeping media 1 and 3.
        assert!(cache.insert_pcm(3, 48_000, 256, &pcm));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.evictions, 1);
        assert!(cache.get(2).is_none());
        assert_eq!(cache.misses, 1);
        assert!(cache.get(1).is_some());
        assert!(cache.get(3).is_some());

        // Oversized clip is cleanly refused without panicking.
        let huge = synthetic_pcm(120_000, 5000);
        assert!(!cache.insert_pcm(99, 48_000, 64, &huge));

        // Evict media 1 explicitly.
        cache.evict_media(1);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.total_bytes, single_bytes);
    }
}
