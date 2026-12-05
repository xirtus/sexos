// SPDX-License-Identifier: GPL-3.0-only
//! Smart Media Ingest & Rule-Based Bin Organizer for Splicy.
//!
//! Designed for `no_std` + `alloc` + `#![forbid(unsafe_code)]`:
//! - **SHA-256 Content-Hash Deduplication**: Pure-Rust FIPS 180-4 [`sha256`] / [`Sha256Hasher`]
//!   fingerprints every ingested asset so duplicate cards/copies are detected instantly and
//!   never double-queued for proxy transcoding or duplicated in project bins.
//! - **Automatic Camera Color-Space & LUT Detection**: Identifies iPhone HDR Dolby Vision,
//!   Sony S-Log3, Canon C-Log3, and standard Rec.709 from camera metadata, transfer/primaries
//!   tags, and clip hints, recommending the corresponding Rec.709 normalization LUT.
//! - **Automatic 4K+ / High-Bitrate Proxy Scheduling**: Integrates with [`crate::proxy`] to
//!   schedule macroblock-16 aligned proxy transcode jobs whenever resolution reaches 4K+ or
//!   bitrate exceeds the configured threshold.
//! - **Rule-Based Smart Bin Classification**: Automatically routes accepted assets into
//!   `A-Roll`, `B-Roll`, `Audio`, `Graphics`, or `Multicam` bins.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::hdr_log::ColorProfile;
use crate::proxy::{
    compute_proxy_dimensions, estimate_bitrate_bps, estimate_storage_bytes, FrameRate, ProxyCodec,
    ProxyScale,
};

/// Default minimum width (4K UHD) triggering automatic proxy transcode scheduling.
pub const DEFAULT_PROXY_MIN_WIDTH: u32 = 3840;
/// Default minimum height (4K UHD) triggering automatic proxy transcode scheduling.
pub const DEFAULT_PROXY_MIN_HEIGHT: u32 = 2160;
/// Default minimum bitrate (100 Mbps) triggering automatic proxy transcode scheduling.
pub const DEFAULT_PROXY_MIN_BITRATE_BPS: u64 = 100_000_000;
/// Default minimum duration (8 seconds) for unmarked video+audio clips to classify as A-Roll.
pub const DEFAULT_AROLL_MIN_DURATION_MS: u64 = 8_000;
/// Default frame-rate threshold above which unmarked clips are treated as slow-mo B-Roll.
pub const DEFAULT_BROLL_HIGH_FPS: f64 = 48.0;

// ---------------------------------------------------------------------------
// Pure-Rust FIPS 180-4 SHA-256 (no_std, forbid(unsafe_code))
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const SHA256_IV: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// Streaming FIPS 180-4 SHA-256 hasher.
#[derive(Clone, Debug)]
pub struct Sha256Hasher {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_bits: u64,
}

impl Default for Sha256Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256Hasher {
    /// Creates a new SHA-256 hasher initialized with the standard FIPS 180-4 IV.
    pub const fn new() -> Self {
        Self {
            state: SHA256_IV,
            block: [0u8; 64],
            block_len: 0,
            total_bits: 0,
        }
    }

    /// Feeds `data` into the hasher.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((data.len() as u64).wrapping_mul(8));
        if self.block_len > 0 {
            let take = (64 - self.block_len).min(data.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
            if self.block_len == 64 {
                let blk = self.block;
                Self::compress(&mut self.state, &blk);
                self.block_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut blk = [0u8; 64];
            blk.copy_from_slice(&data[..64]);
            Self::compress(&mut self.state, &blk);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.block_len = data.len();
        }
    }

    /// Finalizes the digest and returns the 32-byte SHA-256 hash.
    pub fn finalize(mut self) -> [u8; 32] {
        self.block[self.block_len] = 0x80;
        self.block_len += 1;
        if self.block_len > 56 {
            for b in &mut self.block[self.block_len..64] {
                *b = 0;
            }
            let blk = self.block;
            Self::compress(&mut self.state, &blk);
            self.block_len = 0;
        }
        for b in &mut self.block[self.block_len..56] {
            *b = 0;
        }
        self.block[56..64].copy_from_slice(&self.total_bits.to_be_bytes());
        let blk = self.block;
        Self::compress(&mut self.state, &blk);

        let mut out = [0u8; 32];
        for (i, &word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }
}

/// Computes the FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256Hasher::new();
    h.update(data);
    h.finalize()
}

/// Formats a 32-byte SHA-256 digest as a 64-character lowercase hexadecimal string.
pub fn format_sha256_hex(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

// ---------------------------------------------------------------------------
// Camera Color-Space & LUT Recommendation
// ---------------------------------------------------------------------------

/// Detected source camera color space / transfer encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraColorSpace {
    /// Apple iPhone HDR Dolby Vision (BT.2020 HLG / Dolby Vision 8.4).
    IphoneDolbyVision,
    /// Sony S-Log3 / S-Gamut3.Cine.
    SonySLog3,
    /// Canon Log 3 / Cinema Gamut.
    CanonCLog3,
    /// Standard SDR Rec.709 (no log/HDR conversion required).
    Rec709,
}

/// Recommended Rec.709 normalization LUT for an ingested asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LutRecommendation {
    pub color_space: CameraColorSpace,
    pub lut_id: &'static str,
    pub display_name: &'static str,
    pub requires_transform: bool,
    pub hdr_log_profile: Option<ColorProfile>,
}

impl LutRecommendation {
    pub const IPHONE_DOLBY_VISION: Self = Self {
        color_space: CameraColorSpace::IphoneDolbyVision,
        lut_id: "lut_iphone_dv_hlg_to_rec709",
        display_name: "iPhone HDR Dolby Vision -> Rec.709",
        requires_transform: true,
        hdr_log_profile: Some(ColorProfile::IphoneHlg),
    };

    pub const SONY_SLOG3: Self = Self {
        color_space: CameraColorSpace::SonySLog3,
        lut_id: "lut_sony_slog3_sgamut3cine_to_rec709",
        display_name: "Sony S-Log3 / S-Gamut3.Cine -> Rec.709",
        requires_transform: true,
        hdr_log_profile: Some(ColorProfile::SonySLog3),
    };

    pub const CANON_CLOG3: Self = Self {
        color_space: CameraColorSpace::CanonCLog3,
        lut_id: "lut_canon_clog3_cinemagamut_to_rec709",
        display_name: "Canon C-Log3 / Cinema Gamut -> Rec.709",
        requires_transform: true,
        hdr_log_profile: Some(ColorProfile::CanonCLog3),
    };

    pub const REC709_PASSTHROUGH: Self = Self {
        color_space: CameraColorSpace::Rec709,
        lut_id: "lut_none_rec709_passthrough",
        display_name: "Rec.709 (No LUT Required)",
        requires_transform: false,
        hdr_log_profile: None,
    };
}

// ---------------------------------------------------------------------------
// Smart Bins & Proxy Jobs
// ---------------------------------------------------------------------------

/// Smart project bin assigned during media ingest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SmartBin {
    ARoll,
    BRoll,
    Audio,
    Graphics,
    Multicam,
}

impl SmartBin {
    /// Human-readable bin label displayed in Splicy's media browser.
    pub const fn label(self) -> &'static str {
        match self {
            SmartBin::ARoll => "A-Roll",
            SmartBin::BRoll => "B-Roll",
            SmartBin::Audio => "Audio",
            SmartBin::Graphics => "Graphics",
            SmartBin::Multicam => "Multicam",
        }
    }
}

/// Scheduling priority for a background proxy-transcode job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProxyPriority {
    Low,
    Normal,
    High,
}

/// Scheduled proxy-transcode job produced for 4K+ or high-bitrate video assets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyTranscodeJob {
    pub asset_id: u64,
    pub source_path: String,
    pub source_width: u32,
    pub source_height: u32,
    pub proxy_width: u32,
    pub proxy_height: u32,
    pub scale: ProxyScale,
    pub codec: ProxyCodec,
    pub estimated_bitrate_bps: u64,
    pub estimated_bytes: u64,
    pub priority: ProxyPriority,
    pub reason: &'static str,
}

// ---------------------------------------------------------------------------
// Media Asset Metadata & Ingest Decision
// ---------------------------------------------------------------------------

/// Metadata inspected by [`IngestPipeline`] to detect camera color space, schedule proxies,
/// and route assets into smart bins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaAssetMeta {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub duration_ms: u64,
    pub bitrate_bps: u64,
    pub has_video: bool,
    pub has_audio: bool,
    pub has_alpha: bool,
    pub is_still_image: bool,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub color_transfer: Option<String>,
    pub color_primaries: Option<String>,
    pub codec: Option<String>,
    pub bit_depth: u8,
    pub multicam_group: Option<String>,
    pub camera_angle: Option<String>,
    pub has_speech_track: bool,
    pub tags: Vec<String>,
}

impl MediaAssetMeta {
    /// Creates a baseline video clip metadata descriptor (1080p30 Rec.709 with audio).
    pub fn video(path: &str, width: u32, height: u32, duration_ms: u64) -> Self {
        Self {
            path: path.to_string(),
            width,
            height,
            fps_num: 30,
            fps_den: 1,
            duration_ms,
            bitrate_bps: 35_000_000,
            has_video: true,
            has_audio: true,
            has_alpha: false,
            is_still_image: false,
            camera_make: None,
            camera_model: None,
            color_transfer: None,
            color_primaries: None,
            codec: None,
            bit_depth: 8,
            multicam_group: None,
            camera_angle: None,
            has_speech_track: false,
            tags: Vec::new(),
        }
    }

    /// Creates an audio-only asset descriptor.
    pub fn audio(path: &str, duration_ms: u64) -> Self {
        Self {
            path: path.to_string(),
            width: 0,
            height: 0,
            fps_num: 0,
            fps_den: 1,
            duration_ms,
            bitrate_bps: 1_536_000,
            has_video: false,
            has_audio: true,
            has_alpha: false,
            is_still_image: false,
            camera_make: None,
            camera_model: None,
            color_transfer: None,
            color_primaries: None,
            codec: None,
            bit_depth: 24,
            multicam_group: None,
            camera_angle: None,
            has_speech_track: false,
            tags: Vec::new(),
        }
    }

    /// Creates a still graphic / overlay asset descriptor.
    pub fn graphic(path: &str, width: u32, height: u32, has_alpha: bool) -> Self {
        Self {
            path: path.to_string(),
            width,
            height,
            fps_num: 0,
            fps_den: 1,
            duration_ms: 0,
            bitrate_bps: 0,
            has_video: true,
            has_audio: false,
            has_alpha,
            is_still_image: true,
            camera_make: None,
            camera_model: None,
            color_transfer: None,
            color_primaries: None,
            codec: None,
            bit_depth: 8,
            multicam_group: None,
            camera_angle: None,
            has_speech_track: false,
            tags: Vec::new(),
        }
    }

    #[inline]
    fn fps_f64(&self) -> f64 {
        if self.fps_num == 0 || self.fps_den == 0 {
            0.0
        } else {
            self.fps_num as f64 / self.fps_den as f64
        }
    }

    #[inline]
    fn frame_rate(&self) -> FrameRate {
        FrameRate::new(self.fps_num as u64, self.fps_den as u64).unwrap_or(FrameRate::FPS_30)
    }
}

/// Deduplication outcome for an ingested media asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IngestStatus {
    /// Unique asset accepted and assigned a new `asset_id`.
    Accepted { asset_id: u64 },
    /// Content hash matched an already-ingested asset; skipped proxy & bin duplication.
    Duplicate { existing_asset_id: u64 },
}

/// Complete ingest decision returned for each submitted asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IngestDecision {
    pub status: IngestStatus,
    pub content_hash: [u8; 32],
    pub color_space: CameraColorSpace,
    pub lut_recommendation: LutRecommendation,
    pub bin: SmartBin,
    pub bin_reason: &'static str,
    pub proxy_job: Option<ProxyTranscodeJob>,
}

/// Configuration for [`IngestPipeline`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IngestConfig {
    pub proxy_min_width: u32,
    pub proxy_min_height: u32,
    pub proxy_min_bitrate_bps: u64,
    pub proxy_codec: ProxyCodec,
    pub proxy_scale: ProxyScale,
    pub aroll_min_duration_ms: u64,
    pub broll_high_fps_threshold: f64,
}

impl Default for IngestConfig {
    fn default() -> Self {
        Self {
            proxy_min_width: DEFAULT_PROXY_MIN_WIDTH,
            proxy_min_height: DEFAULT_PROXY_MIN_HEIGHT,
            proxy_min_bitrate_bps: DEFAULT_PROXY_MIN_BITRATE_BPS,
            proxy_codec: ProxyCodec::ProResProxy,
            proxy_scale: ProxyScale::Auto,
            aroll_min_duration_ms: DEFAULT_AROLL_MIN_DURATION_MS,
            broll_high_fps_threshold: DEFAULT_BROLL_HIGH_FPS,
        }
    }
}

/// Aggregate ingest statistics across the current pipeline session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IngestSummary {
    pub total_submitted: usize,
    pub unique_accepted: usize,
    pub duplicates_skipped: usize,
    pub proxies_scheduled: usize,
    pub a_roll_count: usize,
    pub b_roll_count: usize,
    pub audio_count: usize,
    pub graphics_count: usize,
    pub multicam_count: usize,
}

// ---------------------------------------------------------------------------
// ASCII case-insensitive substring helpers (no_std)
// ---------------------------------------------------------------------------

fn contains_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    for win in h.windows(n.len()) {
        if win
            .iter()
            .zip(n.iter())
            .all(|(&a, &b)| a.to_ascii_lowercase() == b.to_ascii_lowercase())
        {
            return true;
        }
    }
    false
}

fn ends_with_ci(haystack: &str, suffix: &str) -> bool {
    let h = haystack.as_bytes();
    let s = suffix.as_bytes();
    if s.len() > h.len() {
        return false;
    }
    h[h.len() - s.len()..]
        .iter()
        .zip(s.iter())
        .all(|(&a, &b)| a.to_ascii_lowercase() == b.to_ascii_lowercase())
}

fn opt_contains_ci(opt: &Option<String>, needle: &str) -> bool {
    opt.as_deref().is_some_and(|s| contains_ci(s, needle))
}

fn any_tag_ci(tags: &[String], needle: &str) -> bool {
    tags.iter().any(|t| contains_ci(t, needle))
}

// ---------------------------------------------------------------------------
// Smart Media Ingest Pipeline
// ---------------------------------------------------------------------------

/// Stateful Smart Media Ingest & Bin Organizer.
#[derive(Clone, Debug)]
pub struct IngestPipeline {
    config: IngestConfig,
    next_asset_id: u64,
    seen_hashes: BTreeMap<[u8; 32], u64>,
    bins: BTreeMap<SmartBin, Vec<u64>>,
    proxy_queue: Vec<ProxyTranscodeJob>,
    total_submitted: usize,
    duplicates_skipped: usize,
}

impl Default for IngestPipeline {
    fn default() -> Self {
        Self::new(IngestConfig::default())
    }
}

impl IngestPipeline {
    /// Creates a new ingest pipeline with the given configuration.
    pub fn new(config: IngestConfig) -> Self {
        Self {
            config,
            next_asset_id: 1,
            seen_hashes: BTreeMap::new(),
            bins: BTreeMap::new(),
            proxy_queue: Vec::new(),
            total_submitted: 0,
            duplicates_skipped: 0,
        }
    }

    /// Returns the active ingest configuration.
    pub fn config(&self) -> IngestConfig {
        self.config
    }

    /// Hashes `content_bytes` with SHA-256 and ingests `meta`.
    pub fn ingest(&mut self, meta: MediaAssetMeta, content_bytes: &[u8]) -> IngestDecision {
        let digest = sha256(content_bytes);
        self.ingest_with_hash(meta, digest)
    }

    /// Ingests `meta` using a precomputed SHA-256 `content_hash`.
    pub fn ingest_with_hash(
        &mut self,
        meta: MediaAssetMeta,
        content_hash: [u8; 32],
    ) -> IngestDecision {
        self.total_submitted += 1;
        let lut_recommendation = Self::detect_camera_lut(&meta);
        let (bin, bin_reason) = self.classify_smart_bin(&meta);

        if let Some(&existing_asset_id) = self.seen_hashes.get(&content_hash) {
            self.duplicates_skipped += 1;
            return IngestDecision {
                status: IngestStatus::Duplicate { existing_asset_id },
                content_hash,
                color_space: lut_recommendation.color_space,
                lut_recommendation,
                bin,
                bin_reason,
                proxy_job: None,
            };
        }

        let asset_id = self.next_asset_id;
        self.next_asset_id += 1;
        self.seen_hashes.insert(content_hash, asset_id);
        self.bins.entry(bin).or_default().push(asset_id);

        let proxy_job = self.maybe_schedule_proxy(asset_id, &meta);
        if let Some(ref job) = proxy_job {
            self.proxy_queue.push(job.clone());
        }

        IngestDecision {
            status: IngestStatus::Accepted { asset_id },
            content_hash,
            color_space: lut_recommendation.color_space,
            lut_recommendation,
            bin,
            bin_reason,
            proxy_job,
        }
    }

    /// Detects the source camera color space and returns the recommended Rec.709 LUT.
    pub fn detect_camera_lut(meta: &MediaAssetMeta) -> LutRecommendation {
        // 1. Sony S-Log3 / S-Gamut3.Cine
        let is_sony = opt_contains_ci(&meta.camera_make, "sony")
            || opt_contains_ci(&meta.camera_model, "fx3")
            || opt_contains_ci(&meta.camera_model, "fx6")
            || opt_contains_ci(&meta.camera_model, "a7s")
            || opt_contains_ci(&meta.camera_model, "venice");
        let has_slog3 = opt_contains_ci(&meta.color_transfer, "slog3")
            || opt_contains_ci(&meta.color_transfer, "s-log3")
            || opt_contains_ci(&meta.color_primaries, "sgamut3")
            || opt_contains_ci(&meta.color_primaries, "s-gamut3")
            || contains_ci(&meta.path, "slog3")
            || any_tag_ci(&meta.tags, "slog3");
        if has_slog3 || (is_sony && opt_contains_ci(&meta.color_transfer, "log")) {
            return LutRecommendation::SONY_SLOG3;
        }

        // 2. Canon C-Log3 / Cinema Gamut
        let is_canon = opt_contains_ci(&meta.camera_make, "canon")
            || opt_contains_ci(&meta.camera_model, "c70")
            || opt_contains_ci(&meta.camera_model, "c300")
            || opt_contains_ci(&meta.camera_model, "r5c");
        let has_clog3 = opt_contains_ci(&meta.color_transfer, "clog3")
            || opt_contains_ci(&meta.color_transfer, "c-log3")
            || opt_contains_ci(&meta.color_transfer, "canon log 3")
            || opt_contains_ci(&meta.color_primaries, "cinema gamut")
            || contains_ci(&meta.path, "clog3")
            || any_tag_ci(&meta.tags, "clog3");
        if has_clog3 || (is_canon && opt_contains_ci(&meta.color_transfer, "log")) {
            return LutRecommendation::CANON_CLOG3;
        }

        // 3. iPhone HDR Dolby Vision (BT.2020 HLG / Dolby Vision 8.4)
        let is_iphone = opt_contains_ci(&meta.camera_make, "apple")
            || opt_contains_ci(&meta.camera_model, "iphone")
            || contains_ci(&meta.path, "iphone");
        let has_dv_or_hdr = opt_contains_ci(&meta.color_transfer, "dolby")
            || opt_contains_ci(&meta.color_transfer, "hlg")
            || opt_contains_ci(&meta.color_transfer, "arib-std-b67")
            || opt_contains_ci(&meta.color_transfer, "smpte2084")
            || opt_contains_ci(&meta.color_transfer, "pq")
            || opt_contains_ci(&meta.color_primaries, "2020")
            || opt_contains_ci(&meta.codec, "dvh1")
            || opt_contains_ci(&meta.codec, "dvhe")
            || any_tag_ci(&meta.tags, "dolby vision")
            || any_tag_ci(&meta.tags, "hdr");
        if (is_iphone && (has_dv_or_hdr || meta.bit_depth >= 10))
            || opt_contains_ci(&meta.color_transfer, "dolby")
            || opt_contains_ci(&meta.codec, "dvh1")
        {
            return LutRecommendation::IPHONE_DOLBY_VISION;
        }

        // 4. Default SDR Rec.709
        LutRecommendation::REC709_PASSTHROUGH
    }

    /// Classifies `meta` into one of the five smart bins (`A-Roll`, `B-Roll`, `Audio`,
    /// `Graphics`, `Multicam`) using deterministic priority-ordered rules.
    pub fn classify_smart_bin(&self, meta: &MediaAssetMeta) -> (SmartBin, &'static str) {
        // 1. Audio-only assets
        let audio_ext = ends_with_ci(&meta.path, ".wav")
            || ends_with_ci(&meta.path, ".mp3")
            || ends_with_ci(&meta.path, ".flac")
            || ends_with_ci(&meta.path, ".aac")
            || ends_with_ci(&meta.path, ".m4a")
            || ends_with_ci(&meta.path, ".ogg");
        if (!meta.has_video && meta.has_audio) || audio_ext {
            return (SmartBin::Audio, "audio-only media asset");
        }

        // 2. Graphics / overlays / still images / alpha-channel assets
        let gfx_ext = ends_with_ci(&meta.path, ".png")
            || ends_with_ci(&meta.path, ".svg")
            || ends_with_ci(&meta.path, ".psd")
            || ends_with_ci(&meta.path, ".webp")
            || ends_with_ci(&meta.path, ".tga");
        let gfx_hint = contains_ci(&meta.path, "lower_third")
            || contains_ci(&meta.path, "lower-third")
            || contains_ci(&meta.path, "title")
            || contains_ci(&meta.path, "logo")
            || contains_ci(&meta.path, "overlay")
            || contains_ci(&meta.path, "gfx")
            || any_tag_ci(&meta.tags, "graphics")
            || any_tag_ci(&meta.tags, "overlay");
        if meta.is_still_image || meta.has_alpha || gfx_ext || gfx_hint {
            return (SmartBin::Graphics, "still/alpha/motion-graphic asset");
        }

        // 3. Multicam clips (explicit group/angle metadata or multi-camera naming)
        let multicam_hint = meta.multicam_group.is_some()
            || meta.camera_angle.is_some()
            || contains_ci(&meta.path, "multicam")
            || contains_ci(&meta.path, "cam_a")
            || contains_ci(&meta.path, "cam_b")
            || contains_ci(&meta.path, "cama")
            || contains_ci(&meta.path, "camb")
            || contains_ci(&meta.path, "angle_")
            || any_tag_ci(&meta.tags, "multicam");
        if multicam_hint {
            return (SmartBin::Multicam, "multicam group or camera angle metadata");
        }

        // 4. Explicit B-Roll hints, MOS (no audio), or high-fps slow-motion
        let broll_hint = contains_ci(&meta.path, "broll")
            || contains_ci(&meta.path, "b-roll")
            || contains_ci(&meta.path, "b_roll")
            || contains_ci(&meta.path, "cutaway")
            || contains_ci(&meta.path, "drone")
            || contains_ci(&meta.path, "timelapse")
            || any_tag_ci(&meta.tags, "b-roll")
            || any_tag_ci(&meta.tags, "broll");
        if broll_hint {
            return (SmartBin::BRoll, "explicit B-Roll naming or tag");
        }
        if !meta.has_audio {
            return (SmartBin::BRoll, "video-only MOS cutaway clip");
        }
        if meta.fps_f64() >= self.config.broll_high_fps_threshold {
            return (SmartBin::BRoll, "high-frame-rate slow-motion clip");
        }

        // 5. Explicit A-Roll hints, speech track, or sustained dialogue clip
        let aroll_hint = contains_ci(&meta.path, "aroll")
            || contains_ci(&meta.path, "a-roll")
            || contains_ci(&meta.path, "a_roll")
            || contains_ci(&meta.path, "interview")
            || contains_ci(&meta.path, "host")
            || contains_ci(&meta.path, "talking")
            || any_tag_ci(&meta.tags, "a-roll")
            || any_tag_ci(&meta.tags, "aroll");
        if aroll_hint || meta.has_speech_track || meta.duration_ms >= self.config.aroll_min_duration_ms
        {
            return (SmartBin::ARoll, "primary dialogue / A-Roll video clip");
        }

        (SmartBin::BRoll, "short supplemental cutaway clip")
    }

    fn maybe_schedule_proxy(&self, asset_id: u64, meta: &MediaAssetMeta) -> Option<ProxyTranscodeJob> {
        if !meta.has_video || meta.is_still_image || meta.width == 0 || meta.height == 0 {
            return None;
        }
        let is_4k_plus =
            meta.width >= self.config.proxy_min_width || meta.height >= self.config.proxy_min_height;
        let is_high_bitrate = meta.bitrate_bps >= self.config.proxy_min_bitrate_bps;

        if !is_4k_plus && !is_high_bitrate {
            return None;
        }

        let (priority, reason) = if is_4k_plus && is_high_bitrate {
            (ProxyPriority::High, "4K+ and high-bitrate master clip")
        } else if is_4k_plus {
            (ProxyPriority::High, "4K+ resolution master clip")
        } else {
            (ProxyPriority::Normal, "high-bitrate master clip")
        };

        let (proxy_width, proxy_height) =
            compute_proxy_dimensions(meta.width, meta.height, self.config.proxy_scale);
        let fps = meta.frame_rate();
        let estimated_bitrate_bps =
            estimate_bitrate_bps(proxy_width, proxy_height, fps, self.config.proxy_codec);
        let duration_us = (meta.duration_ms as i64).saturating_mul(1_000);
        let estimated_bytes = estimate_storage_bytes(estimated_bitrate_bps, duration_us);

        Some(ProxyTranscodeJob {
            asset_id,
            source_path: meta.path.clone(),
            source_width: meta.width,
            source_height: meta.height,
            proxy_width,
            proxy_height,
            scale: self.config.proxy_scale,
            codec: self.config.proxy_codec,
            estimated_bitrate_bps,
            estimated_bytes,
            priority,
            reason,
        })
    }

    /// Returns the asset IDs currently organized in `bin`.
    pub fn bin_assets(&self, bin: SmartBin) -> &[u64] {
        self.bins.get(&bin).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Returns all scheduled proxy-transcode jobs in enqueue order.
    pub fn proxy_queue(&self) -> &[ProxyTranscodeJob] {
        &self.proxy_queue
    }

    /// Looks up whether a SHA-256 hash has already been ingested.
    pub fn asset_id_for_hash(&self, hash: &[u8; 32]) -> Option<u64> {
        self.seen_hashes.get(hash).copied()
    }

    /// Returns aggregate ingest counts across all bins and deduplication stats.
    pub fn summary(&self) -> IngestSummary {
        IngestSummary {
            total_submitted: self.total_submitted,
            unique_accepted: self.seen_hashes.len(),
            duplicates_skipped: self.duplicates_skipped,
            proxies_scheduled: self.proxy_queue.len(),
            a_roll_count: self.bin_assets(SmartBin::ARoll).len(),
            b_roll_count: self.bin_assets(SmartBin::BRoll).len(),
            audio_count: self.bin_assets(SmartBin::Audio).len(),
            graphics_count: self.bin_assets(SmartBin::Graphics).len(),
            multicam_count: self.bin_assets(SmartBin::Multicam).len(),
        }
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn sha256_matches_fips_180_4_test_vectors_and_deduplicates_ingest() {
        // FIPS 180-4 / NIST standard test vectors.
        assert_eq!(
            format_sha256_hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            format_sha256_hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // Streaming update matches one-shot.
        let mut streaming = Sha256Hasher::new();
        streaming.update(b"abcdbcdecdefdefgefghfghighij");
        streaming.update(b"hijkijkljklmklmnlmnomnopnopq");
        assert_eq!(
            format_sha256_hex(&streaming.finalize()),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        let mut pipeline = IngestPipeline::default();
        let payload = b"4k-prores-master-clip-frame-bytes-0123456789";

        let clip1 = MediaAssetMeta::video("/sd_card_a/A001_interview.mov", 3840, 2160, 45_000);
        let d1 = pipeline.ingest(clip1, payload);
        assert_eq!(d1.status, IngestStatus::Accepted { asset_id: 1 });
        assert!(d1.proxy_job.is_some());

        // Same bytes copied to a second card with a different filename -> deduplicated!
        let clip2 = MediaAssetMeta::video("/backup_ssd/A001_copy.mov", 3840, 2160, 45_000);
        let d2 = pipeline.ingest(clip2, payload);
        assert_eq!(
            d2.status,
            IngestStatus::Duplicate {
                existing_asset_id: 1
            }
        );
        assert_eq!(d1.content_hash, d2.content_hash);
        assert!(
            d2.proxy_job.is_none(),
            "duplicate asset must not schedule a second proxy transcode"
        );

        let summary = pipeline.summary();
        assert_eq!(summary.total_submitted, 2);
        assert_eq!(summary.unique_accepted, 1);
        assert_eq!(summary.duplicates_skipped, 1);
        assert_eq!(summary.proxies_scheduled, 1);
        assert_eq!(summary.a_roll_count, 1);
    }

    #[test]
    fn camera_color_space_and_lut_auto_detection_covers_iphone_sony_canon_and_rec709() {
        // 1. iPhone HDR Dolby Vision
        let mut iphone = MediaAssetMeta::video("IMG_4021.MOV", 3840, 2160, 20_000);
        iphone.camera_make = Some("Apple".to_string());
        iphone.camera_model = Some("iPhone 16 Pro".to_string());
        iphone.color_transfer = Some("ARIB-STD-B67 (Dolby Vision 8.4)".to_string());
        iphone.color_primaries = Some("BT.2020".to_string());
        iphone.bit_depth = 10;
        let lut_iphone = IngestPipeline::detect_camera_lut(&iphone);
        assert_eq!(lut_iphone.color_space, CameraColorSpace::IphoneDolbyVision);
        assert!(lut_iphone.requires_transform);
        assert_eq!(lut_iphone.hdr_log_profile, Some(ColorProfile::IphoneHlg));

        // 2. Sony S-Log3
        let mut sony = MediaAssetMeta::video("C0014.MP4", 3840, 2160, 30_000);
        sony.camera_make = Some("Sony".to_string());
        sony.camera_model = Some("ILME-FX3".to_string());
        sony.color_transfer = Some("S-Log3".to_string());
        sony.color_primaries = Some("S-Gamut3.Cine".to_string());
        sony.bit_depth = 10;
        let lut_sony = IngestPipeline::detect_camera_lut(&sony);
        assert_eq!(lut_sony.color_space, CameraColorSpace::SonySLog3);
        assert!(lut_sony.requires_transform);
        assert_eq!(lut_sony.hdr_log_profile, Some(ColorProfile::SonySLog3));

        // 3. Canon C-Log3
        let mut canon = MediaAssetMeta::video("MVI_8821.MP4", 4096, 2160, 25_000);
        canon.camera_make = Some("Canon".to_string());
        canon.camera_model = Some("EOS C70".to_string());
        canon.color_transfer = Some("Canon Log 3".to_string());
        canon.color_primaries = Some("Cinema Gamut".to_string());
        canon.bit_depth = 10;
        let lut_canon = IngestPipeline::detect_camera_lut(&canon);
        assert_eq!(lut_canon.color_space, CameraColorSpace::CanonCLog3);
        assert!(lut_canon.requires_transform);
        assert_eq!(lut_canon.hdr_log_profile, Some(ColorProfile::CanonCLog3));

        // 4. Standard Rec.709 SDR
        let mut rec709 = MediaAssetMeta::video("B009_rec709.mp4", 1920, 1080, 15_000);
        rec709.color_transfer = Some("BT.709".to_string());
        rec709.color_primaries = Some("BT.709".to_string());
        let lut_rec709 = IngestPipeline::detect_camera_lut(&rec709);
        assert_eq!(lut_rec709.color_space, CameraColorSpace::Rec709);
        assert!(!lut_rec709.requires_transform);
        assert_eq!(lut_rec709.hdr_log_profile, None);
    }

    #[test]
    fn smart_bin_routing_and_proxy_scheduling_cover_all_five_bins() {
        let mut pipeline = IngestPipeline::default();

        // A-Roll: 4K interview with speech -> A-Roll + High-priority proxy
        let mut aroll = MediaAssetMeta::video("day1/host_interview_01.mov", 3840, 2160, 60_000);
        aroll.has_speech_track = true;
        aroll.bitrate_bps = 180_000_000;
        let d_aroll = pipeline.ingest(aroll, b"asset-aroll-1");
        assert_eq!(d_aroll.bin, SmartBin::ARoll);
        let p_aroll = d_aroll.proxy_job.expect("4K A-Roll should schedule proxy");
        assert_eq!(p_aroll.proxy_width, 960);
        assert_eq!(p_aroll.proxy_height, 544); // macroblock-16 aligned 1/4 of 2160
        assert_eq!(p_aroll.priority, ProxyPriority::High);

        // B-Roll: 1080p 120fps slow-mo cutaway (high bitrate -> proxy scheduled!)
        let mut broll = MediaAssetMeta::video("day1/coffee_pour.mov", 1920, 1080, 6_000);
        broll.fps_num = 120;
        broll.fps_den = 1;
        broll.bitrate_bps = 150_000_000;
        let d_broll = pipeline.ingest(broll, b"asset-broll-2");
        assert_eq!(d_broll.bin, SmartBin::BRoll);
        let p_broll = d_broll
            .proxy_job
            .expect("high-bitrate 1080p120 clip should schedule proxy");
        assert_eq!(p_broll.priority, ProxyPriority::Normal);

        // Audio: WAV boom recording -> Audio bin, no proxy
        let audio = MediaAssetMeta::audio("sound/boom_take03.wav", 90_000);
        let d_audio = pipeline.ingest(audio, b"asset-audio-3");
        assert_eq!(d_audio.bin, SmartBin::Audio);
        assert!(d_audio.proxy_job.is_none());

        // Graphics: PNG lower-third overlay -> Graphics bin, no proxy
        let gfx = MediaAssetMeta::graphic("gfx/lower_third_guest.png", 3840, 2160, true);
        let d_gfx = pipeline.ingest(gfx, b"asset-gfx-4");
        assert_eq!(d_gfx.bin, SmartBin::Graphics);
        assert!(d_gfx.proxy_job.is_none());

        // Multicam: 1080p low-bitrate CamB -> Multicam bin, no proxy needed
        let mut mcam = MediaAssetMeta::video("sync/podcast_01.mp4", 1920, 1080, 120_000);
        mcam.multicam_group = Some("Episode42".to_string());
        mcam.camera_angle = Some("Cam B".to_string());
        mcam.bitrate_bps = 25_000_000;
        mcam.tags = vec!["studio".to_string()];
        let d_mcam = pipeline.ingest(mcam, b"asset-mcam-5");
        assert_eq!(d_mcam.bin, SmartBin::Multicam);
        assert!(d_mcam.proxy_job.is_none());

        let summary = pipeline.summary();
        assert_eq!(summary.unique_accepted, 5);
        assert_eq!(summary.duplicates_skipped, 0);
        assert_eq!(summary.proxies_scheduled, 2);
        assert_eq!(summary.a_roll_count, 1);
        assert_eq!(summary.b_roll_count, 1);
        assert_eq!(summary.audio_count, 1);
        assert_eq!(summary.graphics_count, 1);
        assert_eq!(summary.multicam_count, 1);
        assert_eq!(SmartBin::ARoll.label(), "A-Roll");
        assert_eq!(SmartBin::Multicam.label(), "Multicam");
    }
}
