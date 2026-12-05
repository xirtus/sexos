// SPDX-License-Identifier: GPL-3.0-only
//! Brootlite instant-play stream ranker and bounded LRU poster prefetcher.
//!
//! Pure `#![no_std]` + `alloc` module: compiles into Brootlite (`x86_64-sex-app.json`)
//! and is directly host-testable via `rustc --test`.

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// Default maximum cached posters tracked by [`PosterPrefetcher`] (matches `PosterCache::MAX_POSTERS`).
pub const DEFAULT_MAX_CACHED_POSTERS: usize = 32;

/// Default file-size sanity cap in MiB (12 GiB). Streams above this cap are
/// penalized so bloated remuxes do not displace instant-play streams.
pub const DEFAULT_MAX_FILE_SIZE_MB: u64 = 12 * 1024;

/// Video resolution tier detected from stream metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Resolution {
    Unknown,
    Sd480p,
    Hd720p,
    Fhd1080p,
    Uhd2160p,
}

impl Resolution {
    pub fn parse_from_text(text: &str) -> Self {
        let lower = to_ascii_lower(text);
        if lower.contains("2160p") || has_word(&lower, "4k") || has_word(&lower, "uhd") {
            Resolution::Uhd2160p
        } else if lower.contains("1080p") || has_word(&lower, "fhd") {
            Resolution::Fhd1080p
        } else if lower.contains("720p") {
            Resolution::Hd720p
        } else if lower.contains("480p") || has_word(&lower, "sd") {
            Resolution::Sd480p
        } else {
            Resolution::Unknown
        }
    }
}

/// Video codec tier ordered by SexOS native decode speed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Vp9,
    Hevc,
    Av1,
    Unknown,
}

impl VideoCodec {
    pub fn parse_from_text(text: &str) -> Self {
        let lower = to_ascii_lower(text);
        if lower.contains("h264")
            || lower.contains("h.264")
            || lower.contains("x264")
            || has_word(&lower, "avc")
        {
            VideoCodec::H264
        } else if lower.contains("vp9") || lower.contains("vp09") {
            VideoCodec::Vp9
        } else if has_word(&lower, "av1") || lower.contains("av01") {
            VideoCodec::Av1
        } else if lower.contains("hevc")
            || lower.contains("h265")
            || lower.contains("h.265")
            || lower.contains("x265")
        {
            VideoCodec::Hevc
        } else {
            VideoCodec::Unknown
        }
    }
}

/// Audio channel layout detected from stream metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioChannels {
    Unknown,
    Mono1_0,
    Stereo2_0,
    Surround5_1,
    Surround7_1,
    Atmos,
}

impl AudioChannels {
    pub fn parse_from_text(text: &str) -> Self {
        let lower = to_ascii_lower(text);
        if lower.contains("atmos") {
            AudioChannels::Atmos
        } else if lower.contains("7.1") {
            AudioChannels::Surround7_1
        } else if lower.contains("5.1") {
            AudioChannels::Surround5_1
        } else if lower.contains("2.0") || has_word(&lower, "stereo") {
            AudioChannels::Stereo2_0
        } else if lower.contains("1.0") || has_word(&lower, "mono") {
            AudioChannels::Mono1_0
        } else {
            AudioChannels::Unknown
        }
    }
}

/// Normalized metadata for a candidate stream evaluated by [`StreamRanker`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamCandidate {
    pub resolution: Resolution,
    pub codec: VideoCodec,
    pub seeders: u32,
    pub is_direct: bool,
    pub is_external: bool,
    pub audio_channels: AudioChannels,
    pub is_hdr: bool,
    pub file_size_mb: Option<u64>,
}

impl StreamCandidate {
    /// Extracts normalized ranking features from raw Stremio / Swarm stream text.
    pub fn from_metadata(
        title: &str,
        resolution_hint: &str,
        seeders: Option<u32>,
        is_direct: bool,
        is_external: bool,
    ) -> Self {
        let res_from_hint = Resolution::parse_from_text(resolution_hint);
        let resolution = if res_from_hint != Resolution::Unknown {
            res_from_hint
        } else {
            Resolution::parse_from_text(title)
        };
        Self {
            resolution,
            codec: VideoCodec::parse_from_text(title),
            seeders: seeders.unwrap_or(0),
            is_direct,
            is_external,
            audio_channels: AudioChannels::parse_from_text(title),
            is_hdr: detect_hdr(title),
            file_size_mb: parse_file_size_mb(title),
        }
    }
}

/// Tuning knobs for [`StreamRanker`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RankerConfig {
    /// When `true`, HDR/HDR10/Dolby Vision streams receive a positive boost.
    /// When `false`, SDR streams are slightly favored to avoid tone-mapping cost.
    pub prefer_hdr: bool,
    /// When `true`, 2160p outranks 1080p; when `false`, 1080p is the top tier
    /// for lower CPU/bandwidth overhead.
    pub prefer_uhd: bool,
    /// File-size sanity cap in MiB. Streams exceeding this incur a heavy penalty.
    pub max_file_size_mb: u64,
}

impl Default for RankerConfig {
    fn default() -> Self {
        Self {
            prefer_hdr: false,
            prefer_uhd: true,
            max_file_size_mb: DEFAULT_MAX_FILE_SIZE_MB,
        }
    }
}

/// Scores and ranks candidate streams so the #1 instant-play stream surfaces at
/// index 0 for 1-click Qupid launch.
#[derive(Clone, Copy, Debug, Default)]
pub struct StreamRanker {
    pub config: RankerConfig,
}

impl StreamRanker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_config(config: RankerConfig) -> Self {
        Self { config }
    }

    /// Computes a deterministic composite score for `candidate`. Higher is better.
    pub fn score(&self, c: &StreamCandidate) -> i32 {
        let mut total: i32 = 0;

        // 1. Instant-play transport readiness.
        if c.is_external {
            total -= 1000;
        } else if c.is_direct {
            total += 220;
        }

        // 2. Resolution tier.
        total += match (c.resolution, self.config.prefer_uhd) {
            (Resolution::Uhd2160p, true) => 260,
            (Resolution::Fhd1080p, true) => 225,
            (Resolution::Uhd2160p, false) => 210,
            (Resolution::Fhd1080p, false) => 260,
            (Resolution::Hd720p, _) => 140,
            (Resolution::Sd480p, _) => 55,
            (Resolution::Unknown, _) => 20,
        };

        // 3. Codec compatibility weighted for SexOS native CPU decode speed.
        total += match c.codec {
            VideoCodec::H264 => 160,
            VideoCodec::Vp9 => 115,
            VideoCodec::Hevc => 85,
            VideoCodec::Av1 => 55,
            VideoCodec::Unknown => 20,
        };

        // 4. Seeder / swarm health score (piecewise diminishing returns).
        if c.is_direct && !c.is_external {
            total += 120;
        } else {
            total += seeder_health_score(c.seeders);
        }

        // 5. Audio channel richness.
        total += match c.audio_channels {
            AudioChannels::Atmos => 50,
            AudioChannels::Surround7_1 => 45,
            AudioChannels::Surround5_1 => 35,
            AudioChannels::Stereo2_0 => 15,
            AudioChannels::Mono1_0 => 5,
            AudioChannels::Unknown => 0,
        };

        // 6. HDR preference.
        if c.is_hdr {
            if self.config.prefer_hdr {
                total += 65;
            } else {
                total -= 20;
            }
        }

        // 7. File-size sanity cap.
        if let Some(size_mb) = c.file_size_mb {
            if self.config.max_file_size_mb > 0 && size_mb > self.config.max_file_size_mb {
                let over_gb = ((size_mb - self.config.max_file_size_mb) / 1024).min(50) as i32;
                total -= 350 + over_gb * 5;
            }
        }

        total
    }

    /// Returns `(original_index, score)` sorted descending by score with stable
    /// tie-breaking by `original_index`. Index 0 is the #1 instant-play stream.
    pub fn rank_indices(&self, candidates: &[StreamCandidate]) -> Vec<(usize, i32)> {
        let mut ranked: Vec<(usize, i32)> = candidates
            .iter()
            .enumerate()
            .map(|(i, c)| (i, self.score(c)))
            .collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked
    }

    /// Returns the index of the highest-ranked candidate, if any.
    pub fn best_index(&self, candidates: &[StreamCandidate]) -> Option<usize> {
        self.rank_indices(candidates).first().map(|&(idx, _)| idx)
    }

    /// Stably reorders `items` in-place so the #1 instant-play stream sits at
    /// index `0` for 1-click Qupid launch.
    pub fn rank_in_place<T, F>(&self, items: &mut [T], extract: F)
    where
        F: Fn(&T) -> StreamCandidate,
    {
        if items.len() <= 1 {
            return;
        }
        let scores: Vec<i32> = items.iter().map(|item| self.score(&extract(item))).collect();
        let mut order: Vec<usize> = (0..items.len()).collect();
        order.sort_by(|&a, &b| scores[b].cmp(&scores[a]).then_with(|| a.cmp(&b)));

        // Apply permutation in-place using cycle decomposition.
        let mut visited = alloc::vec![false; items.len()];
        for start in 0..items.len() {
            if visited[start] || order[start] == start {
                visited[start] = true;
                continue;
            }
            let mut cur = start;
            while !visited[cur] {
                visited[cur] = true;
                let next = order[cur];
                if !visited[next] {
                    items.swap(cur, next);
                    cur = next;
                }
            }
        }
    }
}

fn seeder_health_score(seeders: u32) -> i32 {
    match seeders {
        0 => -250,
        1..=4 => 10 + (seeders as i32) * 8,
        5..=49 => 50 + ((seeders - 5) as i32) * 70 / 45,
        50..=499 => 120 + ((seeders - 50) as i32) * 80 / 450,
        _ => 200 + ((seeders.saturating_sub(500).min(1_000)) as i32) * 40 / 1_000,
    }
}

/// Detects HDR / HDR10 / Dolby Vision markers in stream titles.
pub fn detect_hdr(text: &str) -> bool {
    let lower = to_ascii_lower(text);
    lower.contains("hdr")
        || lower.contains("dolby vision")
        || lower.contains("dolby.vision")
        || has_word(&lower, "dovi")
        || has_word(&lower, "dv")
}

/// Parses a human-readable file size (`GB`, `GiB`, `MB`, `MiB`) from `text` into MiB.
pub fn parse_file_size_mb(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let mut int_part: u64 = 0;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                int_part = int_part
                    .saturating_mul(10)
                    .saturating_add((bytes[i] - b'0') as u64);
                i += 1;
            }
            let mut frac_part: u64 = 0;
            let mut frac_scale: u64 = 1;
            if i < bytes.len() && bytes[i] == b'.' {
                i += 1;
                let mut digits = 0u32;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    if digits < 3 {
                        frac_part = frac_part
                            .saturating_mul(10)
                            .saturating_add((bytes[i] - b'0') as u64);
                        frac_scale *= 10;
                        digits += 1;
                    }
                    i += 1;
                }
            }
            // Skip optional single whitespace between number and unit.
            let mut u = i;
            while u < bytes.len() && bytes[u] == b' ' {
                u += 1;
            }
            let rest = &text[u..];
            let unit_gb = starts_with_unit(rest, "gib") || starts_with_unit(rest, "gb");
            let unit_mb = starts_with_unit(rest, "mib") || starts_with_unit(rest, "mb");
            if unit_gb {
                let mb = int_part
                    .saturating_mul(1024)
                    .saturating_add(frac_part.saturating_mul(1024) / frac_scale);
                return Some(mb);
            } else if unit_mb {
                let mb = int_part.saturating_add(frac_part / frac_scale);
                return Some(mb);
            }
            // Prevent infinite loop if start == i.
            if i == start {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    None
}

fn starts_with_unit(rest: &str, unit: &str) -> bool {
    if rest.len() < unit.len() {
        return false;
    }
    if !rest[..unit.len()].eq_ignore_ascii_case(unit) {
        return false;
    }
    match rest.as_bytes().get(unit.len()) {
        None => true,
        Some(&b) => !b.is_ascii_alphanumeric(),
    }
}

fn to_ascii_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        out.push(ch.to_ascii_lowercase());
    }
    out
}

fn has_word(lower_haystack: &str, word: &str) -> bool {
    let hb = lower_haystack.as_bytes();
    let wb = word.as_bytes();
    if wb.is_empty() || wb.len() > hb.len() {
        return false;
    }
    let mut pos = 0usize;
    while pos + wb.len() <= hb.len() {
        if let Some(rel) = lower_haystack[pos..].find(word) {
            let idx = pos + rel;
            let left_ok = idx == 0 || !hb[idx - 1].is_ascii_alphanumeric();
            let right_idx = idx + wb.len();
            let right_ok = right_idx == hb.len() || !hb[right_idx].is_ascii_alphanumeric();
            if left_ok && right_ok {
                return true;
            }
            pos = idx + 1;
        } else {
            break;
        }
    }
    false
}

#[derive(Clone, Debug)]
struct PrefetchLruEntry {
    url: String,
    last_used: u64,
}

/// Bounded LRU prefetch window around the currently focused catalog grid row
/// so scrolling Brootlite feels instant with zero poster pop-in.
#[derive(Clone, Debug)]
pub struct PosterPrefetcher {
    cols_per_row: usize,
    rows_before: usize,
    rows_after: usize,
    max_cached: usize,
    max_failed: usize,
    cached: Vec<PrefetchLruEntry>,
    failed: Vec<String>,
    clock: u64,
}

impl Default for PosterPrefetcher {
    fn default() -> Self {
        Self::new(5, 1, 2, DEFAULT_MAX_CACHED_POSTERS)
    }
}

impl PosterPrefetcher {
    pub fn new(
        cols_per_row: usize,
        rows_before: usize,
        rows_after: usize,
        max_cached: usize,
    ) -> Self {
        Self {
            cols_per_row: cols_per_row.max(1),
            rows_before,
            rows_after,
            max_cached: max_cached.max(1),
            max_failed: 64,
            cached: Vec::new(),
            failed: Vec::new(),
            clock: 0,
        }
    }

    pub fn set_cols_per_row(&mut self, cols: usize) {
        self.cols_per_row = cols.max(1);
    }

    pub fn cached_len(&self) -> usize {
        self.cached.len()
    }

    pub fn is_cached(&self, url: &str) -> bool {
        self.cached.iter().any(|e| e.url == url)
    }

    pub fn is_failed(&self, url: &str) -> bool {
        self.failed.iter().any(|f| f == url)
    }

    pub fn clear_failed(&mut self) {
        self.failed.clear();
    }

    /// Marks `url` as recently used in the LRU tracker.
    pub fn touch(&mut self, url: &str) -> bool {
        self.clock += 1;
        let now = self.clock;
        if let Some(entry) = self.cached.iter_mut().find(|e| e.url == url) {
            entry.last_used = now;
            true
        } else {
            false
        }
    }

    /// Records that `url` is now cached. Evicts and returns the least-recently-used
    /// URL if the bounded LRU capacity is reached.
    pub fn record_cached(&mut self, url: &str) -> Option<String> {
        if url.is_empty() {
            return None;
        }
        self.clock += 1;
        let now = self.clock;
        if let Some(entry) = self.cached.iter_mut().find(|e| e.url == url) {
            entry.last_used = now;
            return None;
        }
        let mut evicted = None;
        if self.cached.len() >= self.max_cached {
            if let Some((lru_idx, _)) = self
                .cached
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.last_used)
            {
                evicted = Some(self.cached.swap_remove(lru_idx).url);
            }
        }
        self.cached.push(PrefetchLruEntry {
            url: String::from(url),
            last_used: now,
        });
        evicted
    }

    /// Records a failed poster URL so the prefetcher will not retry it endlessly.
    pub fn record_failed(&mut self, url: &str) {
        if url.is_empty() || self.is_failed(url) {
            return;
        }
        if self.failed.len() >= self.max_failed {
            self.failed.remove(0);
        }
        self.failed.push(String::from(url));
    }

    /// Computes prioritized catalog indices in the prefetch window around `focused_row`:
    /// focused row first, then `focused_row + 1`, `focused_row - 1`, `focused_row + 2`, etc.
    pub fn window_indices(&self, focused_row: usize, total_items: usize) -> Vec<usize> {
        if total_items == 0 {
            return Vec::new();
        }
        let total_rows = (total_items + self.cols_per_row - 1) / self.cols_per_row;
        let focus = focused_row.min(total_rows - 1);

        let mut row_order: Vec<usize> = Vec::new();
        row_order.push(focus);

        let max_delta = self.rows_before.max(self.rows_after);
        for d in 1..=max_delta {
            if d <= self.rows_after {
                let after = focus + d;
                if after < total_rows {
                    row_order.push(after);
                }
            }
            if d <= self.rows_before {
                if let Some(before) = focus.checked_sub(d) {
                    row_order.push(before);
                }
            }
        }

        let mut out = Vec::new();
        for row in row_order {
            let start = row * self.cols_per_row;
            let end = (start + self.cols_per_row).min(total_items);
            for idx in start..end {
                out.push(idx);
            }
        }
        out
    }

    /// Plans the prioritized list of uncached, non-failed poster URLs to prefetch
    /// around `focused_row`.
    pub fn plan_prefetch(&self, focused_row: usize, catalog_urls: &[&str]) -> Vec<String> {
        let indices = self.window_indices(focused_row, catalog_urls.len());
        let mut plan: Vec<String> = Vec::new();
        for idx in indices {
            let url = catalog_urls[idx];
            if url.is_empty() || (!url.starts_with("http://") && !url.starts_with("https://")) {
                continue;
            }
            if self.is_cached(url) || self.is_failed(url) {
                continue;
            }
            if !plan.iter().any(|u| u == url) {
                plan.push(String::from(url));
            }
        }
        plan
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn metadata_parsing_extracts_resolution_codec_audio_hdr_and_size() {
        let c = StreamCandidate::from_metadata(
            "Dune.2021.2160p.WEB-DL.x265.HDR10.DDP5.1.8.5 GB",
            "",
            Some(240),
            false,
            false,
        );
        assert_eq!(c.resolution, Resolution::Uhd2160p);
        assert_eq!(c.codec, VideoCodec::Hevc);
        assert_eq!(c.audio_channels, AudioChannels::Surround5_1);
        assert!(c.is_hdr);
        assert_eq!(c.file_size_mb, Some(8 * 1024 + 512));

        // Ensure "Adventure" does not trigger false-positive DV/HDR detection.
        let sdr = StreamCandidate::from_metadata(
            "Adventure.Time.1080p.x264.AAC2.0.1450MB",
            "1080p",
            Some(88),
            true,
            false,
        );
        assert_eq!(sdr.resolution, Resolution::Fhd1080p);
        assert_eq!(sdr.codec, VideoCodec::H264);
        assert_eq!(sdr.audio_channels, AudioChannels::Stereo2_0);
        assert!(!sdr.is_hdr);
        assert_eq!(sdr.file_size_mb, Some(1450));
    }

    #[test]
    fn ranker_surfaces_instant_play_stream_at_index_zero() {
        let ranker = StreamRanker::new();
        let mut streams = vec![
            // 0: Dead 480p stream
            (
                "dead-480p",
                StreamCandidate::from_metadata("Film.480p.x264.700MB", "480p", Some(0), false, false),
            ),
            // 1: Bloated 75 GB 4K AV1 remux (exceeds 12 GiB sanity cap)
            (
                "bloated-remux",
                StreamCandidate::from_metadata(
                    "Film.2160p.REMUX.AV1.HDR.7.1.75.0 GB",
                    "2160p",
                    Some(120),
                    false,
                    false,
                ),
            ),
            // 2: Direct instant-play 1080p H264 5.1 stream
            (
                "instant-1080p-h264",
                StreamCandidate::from_metadata(
                    "Film.1080p.WEB-DL.x264.DDP5.1.3.2 GB",
                    "1080p",
                    Some(0),
                    true,
                    false,
                ),
            ),
            // 3: External redirect link
            (
                "external-link",
                StreamCandidate::from_metadata("Film.2160p.H264", "2160p", Some(500), false, true),
            ),
        ];

        ranker.rank_in_place(&mut streams, |(_, c)| c.clone());
        assert_eq!(streams[0].0, "instant-1080p-h264");
        assert_eq!(streams[streams.len() - 1].0, "external-link");
    }

    #[test]
    fn ranker_respects_hdr_preference_and_codec_speed() {
        let sdr_ranker = StreamRanker::with_config(RankerConfig {
            prefer_hdr: false,
            prefer_uhd: true,
            max_file_size_mb: DEFAULT_MAX_FILE_SIZE_MB,
        });
        let hdr_ranker = StreamRanker::with_config(RankerConfig {
            prefer_hdr: true,
            prefer_uhd: true,
            max_file_size_mb: DEFAULT_MAX_FILE_SIZE_MB,
        });

        let h264_sdr = StreamCandidate::from_metadata(
            "Movie.1080p.x264.5.1.3.5 GB",
            "1080p",
            Some(150),
            false,
            false,
        );
        let av1_sdr = StreamCandidate::from_metadata(
            "Movie.1080p.AV1.5.1.3.5 GB",
            "1080p",
            Some(150),
            false,
            false,
        );
        let h264_hdr = StreamCandidate::from_metadata(
            "Movie.1080p.x264.HDR10.5.1.3.5 GB",
            "1080p",
            Some(150),
            false,
            false,
        );

        // H264 native decode speed beats AV1 on SexOS.
        assert!(sdr_ranker.score(&h264_sdr) > sdr_ranker.score(&av1_sdr));
        // HDR preference flips ordering between SDR and HDR variants.
        assert!(sdr_ranker.score(&h264_sdr) > sdr_ranker.score(&h264_hdr));
        assert!(hdr_ranker.score(&h264_hdr) > hdr_ranker.score(&h264_sdr));
    }

    #[test]
    fn poster_prefetcher_prioritizes_focused_row_and_enforces_lru_bound() {
        let mut prefetcher = PosterPrefetcher::new(3, 1, 2, 4);
        let urls = [
            "https://img.example/0.jpg",
            "https://img.example/1.jpg",
            "https://img.example/2.jpg",
            "https://img.example/3.jpg",
            "https://img.example/4.jpg",
            "https://img.example/5.jpg",
            "https://img.example/6.jpg",
            "https://img.example/7.jpg",
            "https://img.example/8.jpg",
            "https://img.example/9.jpg",
            "https://img.example/10.jpg",
            "https://img.example/11.jpg",
        ];

        // Focused on row 1 (indices 3..6): should order row 1, row 2 (6..9), row 0 (0..3), row 3 (9..12).
        let indices = prefetcher.window_indices(1, urls.len());
        assert_eq!(indices, vec![3, 4, 5, 6, 7, 8, 0, 1, 2, 9, 10, 11]);

        // Mark index 4 cached and index 5 failed; plan should skip both.
        assert_eq!(prefetcher.record_cached(urls[4]), None);
        prefetcher.record_failed(urls[5]);
        let plan = prefetcher.plan_prefetch(1, &urls);
        assert_eq!(plan[0], urls[3]);
        assert!(!plan.iter().any(|u| u == urls[4]));
        assert!(!plan.iter().any(|u| u == urls[5]));

        // Fill LRU capacity (4) and verify least-recently-used eviction.
        assert_eq!(prefetcher.record_cached(urls[3]), None);
        assert_eq!(prefetcher.record_cached(urls[6]), None);
        assert_eq!(prefetcher.record_cached(urls[7]), None);
        assert_eq!(prefetcher.cached_len(), 4);

        // Touch urls[4] so urls[3] becomes the LRU victim.
        assert!(prefetcher.touch(urls[4]));
        let evicted = prefetcher.record_cached(urls[8]);
        assert_eq!(evicted.as_deref(), Some(urls[3]));
        assert!(!prefetcher.is_cached(urls[3]));
        assert!(prefetcher.is_cached(urls[8]));
    }
}
