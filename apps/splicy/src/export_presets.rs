// SPDX-License-Identifier: GPL-3.0-only
//! 1-Click Platform Delivery Presets, YouTube Chapter Validation, and Output File-Size Estimator.
//!
//! Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` implementation:
//! - [`DeliveryPreset`]: one-click presets for YouTube 4K60 HDR, Vertical 1080p Shorts,
//!   ProRes 422 HQ Master, Podcast Audio-Only, Web AV1 Compact, and Custom user specs.
//! - [`ExportSpec`]: full resolution, rational [`FrameRate`], video/audio codec & container,
//!   target/max bitrates, [`ColorTransfer`] (Rec.709 / PQ HDR10 / HLG), and [`DeliveryLoudness`]
//!   targets (`-14 / -16 / -23 LUFS`).
//! - [`validate_youtube_chapters`]: enforces YouTube's official chapter rules (`00:00` start,
//!   `>= 3` chapters, strictly ascending, `>= 10 s` between consecutive chapters, non-empty titles).
//! - [`estimate_output_file_size`]: overflow-safe `u128` byte estimator for target and max
//!   bitrates including container muxing overhead.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::audio_duck::{DEFAULT_TRUE_PEAK_CEILING_DBTP, YOUTUBE_TARGET_LUFS};
use crate::editorial::{format_chapter_timestamp, ChapterMarker, YOUTUBE_MIN_CHAPTER_GAP_MS};
use crate::proxy::FrameRate;

/// Minimum number of chapters required by YouTube for timeline chapter scrubbing.
pub const YOUTUBE_MIN_CHAPTER_COUNT: usize = 3;

/// Standard YouTube / streaming integrated loudness target (`-14.0 LUFS`).
pub const DELIVERY_LOUDNESS_YOUTUBE_LUFS: f32 = YOUTUBE_TARGET_LUFS;

/// Standard stereo podcast integrated loudness target (`-16.0 LUFS`, AES TD1008 / Apple Podcasts).
pub const DELIVERY_LOUDNESS_PODCAST_LUFS: f32 = -16.0;

/// Standard EBU R128 / ITU-R BS.1770-4 broadcast master loudness target (`-23.0 LUFS`).
pub const DELIVERY_LOUDNESS_BROADCAST_LUFS: f32 = -23.0;

/// Default true-peak ceiling for delivery exports (`-1.0 dBTP`).
pub const DELIVERY_TRUE_PEAK_CEILING_DBTP: f32 = DEFAULT_TRUE_PEAK_CEILING_DBTP;

/// Output video canvas dimensions in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolution {
    pub width: u32,
    pub height: u32,
}

impl Resolution {
    pub const UHD_4K: Self = Self {
        width: 3840,
        height: 2160,
    };
    pub const FHD_1080P: Self = Self {
        width: 1920,
        height: 1080,
    };
    pub const VERTICAL_1080P: Self = Self {
        width: 1080,
        height: 1920,
    };

    #[inline]
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    #[inline]
    pub const fn is_vertical(self) -> bool {
        self.height > self.width
    }

    #[inline]
    pub const fn pixel_count(self) -> u64 {
        self.width as u64 * self.height as u64
    }
}

/// Output video codec selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Hevc10Bit,
    Av1,
    ProRes422Hq,
}

impl VideoCodec {
    pub const fn label(self) -> &'static str {
        match self {
            VideoCodec::H264 => "H.264 (AVC)",
            VideoCodec::Hevc10Bit => "H.265 (HEVC 10-bit)",
            VideoCodec::Av1 => "AV1",
            VideoCodec::ProRes422Hq => "Apple ProRes 422 HQ",
        }
    }
}

/// Output audio codec selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioCodec {
    Aac,
    Opus,
    Pcm24Bit,
    Mp3,
}

impl AudioCodec {
    pub const fn label(self) -> &'static str {
        match self {
            AudioCodec::Aac => "AAC-LC",
            AudioCodec::Opus => "Opus",
            AudioCodec::Pcm24Bit => "PCM 24-bit",
            AudioCodec::Mp3 => "MP3",
        }
    }
}

/// Output container / muxer format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerFormat {
    Mp4,
    Mov,
    WebM,
    M4a,
    Mp3,
}

impl ContainerFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            ContainerFormat::Mp4 => "mp4",
            ContainerFormat::Mov => "mov",
            ContainerFormat::WebM => "webm",
            ContainerFormat::M4a => "m4a",
            ContainerFormat::Mp3 => "mp3",
        }
    }

    /// Approximate container muxing overhead in basis points (`100 bps = 1.0%`).
    #[inline]
    pub const fn overhead_bps(self) -> u64 {
        match self {
            ContainerFormat::Mp4 => 150,  // 1.5%
            ContainerFormat::Mov => 120,  // 1.2%
            ContainerFormat::WebM => 150, // 1.5%
            ContainerFormat::M4a => 80,   // 0.8%
            ContainerFormat::Mp3 => 50,   // 0.5%
        }
    }
}

/// Electro-optical transfer function / color pipeline target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorTransfer {
    /// Standard Dynamic Range BT.709.
    Rec709,
    /// Perceptual Quantizer HDR10 (SMPTE ST 2084, BT.2020).
    PqHdr10,
    /// Hybrid Log-Gamma HDR (ARIB STD-B67, BT.2020).
    Hlg,
    /// No video color transfer (audio-only exports).
    None,
}

impl ColorTransfer {
    pub const fn is_hdr(self) -> bool {
        matches!(self, ColorTransfer::PqHdr10 | ColorTransfer::Hlg)
    }

    pub const fn label(self) -> &'static str {
        match self {
            ColorTransfer::Rec709 => "Rec.709 (SDR)",
            ColorTransfer::PqHdr10 => "PQ HDR10 (ST 2084)",
            ColorTransfer::Hlg => "HLG (BT.2100)",
            ColorTransfer::None => "None (Audio-Only)",
        }
    }
}

/// Integrated loudness delivery target (`-14 / -16 / -23 LUFS` or custom).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DeliveryLoudness {
    /// YouTube / web streaming (`-14.0 LUFS`, `-1.0 dBTP`).
    Streaming14Lufs,
    /// Stereo podcast delivery (`-16.0 LUFS`, `-1.0 dBTP`).
    Podcast16Lufs,
    /// EBU R128 broadcast master (`-23.0 LUFS`, `-1.0 dBTP`).
    Broadcast23Lufs,
    /// Custom loudness target and true-peak ceiling.
    Custom {
        target_lufs: f32,
        true_peak_dbtp: f32,
    },
}

impl DeliveryLoudness {
    #[inline]
    pub const fn target_lufs(self) -> f32 {
        match self {
            DeliveryLoudness::Streaming14Lufs => DELIVERY_LOUDNESS_YOUTUBE_LUFS,
            DeliveryLoudness::Podcast16Lufs => DELIVERY_LOUDNESS_PODCAST_LUFS,
            DeliveryLoudness::Broadcast23Lufs => DELIVERY_LOUDNESS_BROADCAST_LUFS,
            DeliveryLoudness::Custom { target_lufs, .. } => target_lufs,
        }
    }

    #[inline]
    pub const fn true_peak_dbtp(self) -> f32 {
        match self {
            DeliveryLoudness::Streaming14Lufs
            | DeliveryLoudness::Podcast16Lufs
            | DeliveryLoudness::Broadcast23Lufs => DELIVERY_TRUE_PEAK_CEILING_DBTP,
            DeliveryLoudness::Custom { true_peak_dbtp, .. } => true_peak_dbtp,
        }
    }
}

/// Complete encoding and delivery specification resolved from a [`DeliveryPreset`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExportSpec {
    pub resolution: Option<Resolution>,
    pub fps: Option<FrameRate>,
    pub video_codec: Option<VideoCodec>,
    pub audio_codec: AudioCodec,
    pub container: ContainerFormat,
    /// Target video bitrate in bits per second (`0` for audio-only exports).
    pub video_target_bitrate_bps: u64,
    /// Peak / VBV maximum video bitrate in bits per second (`0` for audio-only exports).
    pub video_max_bitrate_bps: u64,
    /// Target audio bitrate in bits per second.
    pub audio_bitrate_bps: u64,
    /// Audio sample rate in Hz (typically `48_000`).
    pub audio_sample_rate_hz: u32,
    /// Audio channel count (`1` mono, `2` stereo).
    pub audio_channels: u8,
    pub color_transfer: ColorTransfer,
    pub loudness: DeliveryLoudness,
}

/// Validation errors for custom [`ExportSpec`] configurations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportSpecError {
    MissingVideoResolution,
    ZeroVideoDimension,
    MissingVideoFrameRate,
    ZeroVideoBitrate,
    MaxBitrateBelowTarget { target_bps: u64, max_bps: u64 },
    UnexpectedVideoBitrateForAudioOnly,
    ZeroAudioBitrate,
    InvalidAudioSampleRate(u32),
    InvalidAudioChannels(u8),
    InvalidLoudnessTarget,
}

impl ExportSpec {
    /// Returns `true` when the export contains no video stream.
    #[inline]
    pub const fn is_audio_only(&self) -> bool {
        self.video_codec.is_none()
    }

    /// Total target bitrate (video + audio) in bits per second.
    #[inline]
    pub const fn total_target_bitrate_bps(&self) -> u64 {
        self.video_target_bitrate_bps
            .saturating_add(self.audio_bitrate_bps)
    }

    /// Total maximum bitrate (video max + audio) in bits per second.
    #[inline]
    pub const fn total_max_bitrate_bps(&self) -> u64 {
        self.video_max_bitrate_bps
            .saturating_add(self.audio_bitrate_bps)
    }

    /// Validate that all fields in this specification are internally consistent.
    pub fn validate(&self) -> Result<(), ExportSpecError> {
        if self.video_codec.is_some() {
            let Some(res) = self.resolution else {
                return Err(ExportSpecError::MissingVideoResolution);
            };
            if res.width == 0 || res.height == 0 {
                return Err(ExportSpecError::ZeroVideoDimension);
            }
            if self.fps.is_none() {
                return Err(ExportSpecError::MissingVideoFrameRate);
            }
            if self.video_target_bitrate_bps == 0 {
                return Err(ExportSpecError::ZeroVideoBitrate);
            }
            if self.video_max_bitrate_bps < self.video_target_bitrate_bps {
                return Err(ExportSpecError::MaxBitrateBelowTarget {
                    target_bps: self.video_target_bitrate_bps,
                    max_bps: self.video_max_bitrate_bps,
                });
            }
        } else if self.video_target_bitrate_bps != 0 || self.video_max_bitrate_bps != 0 {
            return Err(ExportSpecError::UnexpectedVideoBitrateForAudioOnly);
        }

        if self.audio_bitrate_bps == 0 {
            return Err(ExportSpecError::ZeroAudioBitrate);
        }
        if self.audio_sample_rate_hz == 0 {
            return Err(ExportSpecError::InvalidAudioSampleRate(
                self.audio_sample_rate_hz,
            ));
        }
        if self.audio_channels == 0 {
            return Err(ExportSpecError::InvalidAudioChannels(self.audio_channels));
        }
        let lufs = self.loudness.target_lufs();
        let peak = self.loudness.true_peak_dbtp();
        if !lufs.is_finite() || lufs >= 0.0 || !peak.is_finite() || peak > 0.0 {
            return Err(ExportSpecError::InvalidLoudnessTarget);
        }
        Ok(())
    }

    /// Estimate the encoded output file size for `duration_ms` milliseconds.
    pub fn estimate_file_size(&self, duration_ms: u64) -> FileSizeEstimate {
        estimate_output_file_size(self, duration_ms)
    }
}

/// One-click platform delivery presets for Splicy exports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DeliveryPreset {
    /// 3840x2160 @ 60 fps, HEVC 10-bit in MP4, PQ HDR10, 45/68 Mbps, -14 LUFS.
    YouTube4K60Hdr,
    /// 1080x1920 (9:16 vertical) @ 60 fps, H.264 in MP4, Rec.709, 12/16 Mbps, -14 LUFS.
    ShortsVertical1080p,
    /// 3840x2160 @ 24 fps, Apple ProRes 422 HQ + 24-bit PCM in MOV, Rec.709, -23 LUFS.
    ProResMaster,
    /// Audio-only podcast master, AAC 192 kbps in M4A, 48 kHz stereo, -16 LUFS.
    PodcastAudioOnly,
    /// 1920x1080 @ 30 fps, AV1 + Opus in WebM, Rec.709, 4/6 Mbps, -14 LUFS.
    WebAv1Compact,
    /// User-defined export specification.
    Custom(ExportSpec),
}

impl DeliveryPreset {
    /// All five built-in one-click platform presets.
    pub const BUILTIN_PRESETS: [DeliveryPreset; 5] = [
        DeliveryPreset::YouTube4K60Hdr,
        DeliveryPreset::ShortsVertical1080p,
        DeliveryPreset::ProResMaster,
        DeliveryPreset::PodcastAudioOnly,
        DeliveryPreset::WebAv1Compact,
    ];

    /// Human-readable display label for UI preset cards.
    pub const fn label(self) -> &'static str {
        match self {
            DeliveryPreset::YouTube4K60Hdr => "YouTube 4K60 HDR",
            DeliveryPreset::ShortsVertical1080p => "Shorts Vertical 1080p",
            DeliveryPreset::ProResMaster => "ProRes 422 HQ Master",
            DeliveryPreset::PodcastAudioOnly => "Podcast Audio-Only",
            DeliveryPreset::WebAv1Compact => "Web AV1 Compact",
            DeliveryPreset::Custom(_) => "Custom",
        }
    }

    /// Resolve this preset into its concrete [`ExportSpec`].
    pub const fn spec(self) -> ExportSpec {
        match self {
            DeliveryPreset::YouTube4K60Hdr => ExportSpec {
                resolution: Some(Resolution::UHD_4K),
                fps: Some(FrameRate::FPS_60),
                video_codec: Some(VideoCodec::Hevc10Bit),
                audio_codec: AudioCodec::Aac,
                container: ContainerFormat::Mp4,
                video_target_bitrate_bps: 45_000_000,
                video_max_bitrate_bps: 68_000_000,
                audio_bitrate_bps: 320_000,
                audio_sample_rate_hz: 48_000,
                audio_channels: 2,
                color_transfer: ColorTransfer::PqHdr10,
                loudness: DeliveryLoudness::Streaming14Lufs,
            },
            DeliveryPreset::ShortsVertical1080p => ExportSpec {
                resolution: Some(Resolution::VERTICAL_1080P),
                fps: Some(FrameRate::FPS_60),
                video_codec: Some(VideoCodec::H264),
                audio_codec: AudioCodec::Aac,
                container: ContainerFormat::Mp4,
                video_target_bitrate_bps: 12_000_000,
                video_max_bitrate_bps: 16_000_000,
                audio_bitrate_bps: 192_000,
                audio_sample_rate_hz: 48_000,
                audio_channels: 2,
                color_transfer: ColorTransfer::Rec709,
                loudness: DeliveryLoudness::Streaming14Lufs,
            },
            DeliveryPreset::ProResMaster => ExportSpec {
                resolution: Some(Resolution::UHD_4K),
                fps: Some(FrameRate::FPS_24),
                video_codec: Some(VideoCodec::ProRes422Hq),
                audio_codec: AudioCodec::Pcm24Bit,
                container: ContainerFormat::Mov,
                video_target_bitrate_bps: 707_000_000,
                video_max_bitrate_bps: 884_000_000,
                // 48_000 Hz * 24 bits * 2 channels = 2_304_000 bps
                audio_bitrate_bps: 2_304_000,
                audio_sample_rate_hz: 48_000,
                audio_channels: 2,
                color_transfer: ColorTransfer::Rec709,
                loudness: DeliveryLoudness::Broadcast23Lufs,
            },
            DeliveryPreset::PodcastAudioOnly => ExportSpec {
                resolution: None,
                fps: None,
                video_codec: None,
                audio_codec: AudioCodec::Aac,
                container: ContainerFormat::M4a,
                video_target_bitrate_bps: 0,
                video_max_bitrate_bps: 0,
                audio_bitrate_bps: 192_000,
                audio_sample_rate_hz: 48_000,
                audio_channels: 2,
                color_transfer: ColorTransfer::None,
                loudness: DeliveryLoudness::Podcast16Lufs,
            },
            DeliveryPreset::WebAv1Compact => ExportSpec {
                resolution: Some(Resolution::FHD_1080P),
                fps: Some(FrameRate::FPS_30),
                video_codec: Some(VideoCodec::Av1),
                audio_codec: AudioCodec::Opus,
                container: ContainerFormat::WebM,
                video_target_bitrate_bps: 4_000_000,
                video_max_bitrate_bps: 6_000_000,
                audio_bitrate_bps: 128_000,
                audio_sample_rate_hz: 48_000,
                audio_channels: 2,
                color_transfer: ColorTransfer::Rec709,
                loudness: DeliveryLoudness::Streaming14Lufs,
            },
            DeliveryPreset::Custom(spec) => spec,
        }
    }

    /// Estimate the encoded output file size for `duration_ms` milliseconds.
    pub fn estimate_file_size(self, duration_ms: u64) -> FileSizeEstimate {
        let spec = self.spec();
        estimate_output_file_size(&spec, duration_ms)
    }
}

// ---------------------------------------------------------------------------
// Output File-Size Estimator
// ---------------------------------------------------------------------------

/// Estimated encoded output size breakdown in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileSizeEstimate {
    pub duration_ms: u64,
    pub video_target_bytes: u64,
    pub video_max_bytes: u64,
    pub audio_bytes: u64,
    pub container_overhead_bytes: u64,
    pub total_target_bytes: u64,
    pub total_max_bytes: u64,
}

impl FileSizeEstimate {
    /// Target total size in megabytes (SI `1_000_000` bytes).
    #[inline]
    pub fn total_target_mb(&self) -> f64 {
        self.total_target_bytes as f64 / 1_000_000.0
    }

    /// Maximum total size in megabytes (SI `1_000_000` bytes).
    #[inline]
    pub fn total_max_mb(&self) -> f64 {
        self.total_max_bytes as f64 / 1_000_000.0
    }
}

/// Compute overflow-safe byte count for `bitrate_bps` over `duration_ms` milliseconds.
///
/// Formula: `ceil(bitrate_bps * duration_ms / 8_000)`.
#[inline]
const fn bitrate_duration_to_bytes(bitrate_bps: u64, duration_ms: u64) -> u64 {
    if bitrate_bps == 0 || duration_ms == 0 {
        return 0;
    }
    let bits = (bitrate_bps as u128) * (duration_ms as u128);
    // bits / 1000 = total bits; / 8 = total bytes -> divide by 8000 with ceiling rounding.
    let bytes = (bits + 7_999) / 8_000;
    if bytes > u64::MAX as u128 {
        u64::MAX
    } else {
        bytes as u64
    }
}

/// Estimate the output file size for `spec` and `duration_ms` milliseconds.
pub fn estimate_output_file_size(spec: &ExportSpec, duration_ms: u64) -> FileSizeEstimate {
    let video_target_bytes = bitrate_duration_to_bytes(spec.video_target_bitrate_bps, duration_ms);
    let video_max_bytes = bitrate_duration_to_bytes(spec.video_max_bitrate_bps, duration_ms);
    let audio_bytes = bitrate_duration_to_bytes(spec.audio_bitrate_bps, duration_ms);

    let payload_target = video_target_bytes.saturating_add(audio_bytes);
    let payload_max = video_max_bytes.saturating_add(audio_bytes);
    let overhead_bps = spec.container.overhead_bps() as u128;

    let container_overhead_bytes = ((payload_target as u128 * overhead_bps + 9_999) / 10_000) as u64;
    let max_overhead_bytes = ((payload_max as u128 * overhead_bps + 9_999) / 10_000) as u64;

    FileSizeEstimate {
        duration_ms,
        video_target_bytes,
        video_max_bytes,
        audio_bytes,
        container_overhead_bytes,
        total_target_bytes: payload_target.saturating_add(container_overhead_bytes),
        total_max_bytes: payload_max.saturating_add(max_overhead_bytes),
    }
}

/// Format a byte count into a compact human-readable string (`B`, `KB`, `MB`, `GB`).
pub fn format_bytes_human(bytes: u64) -> String {
    const KB: f64 = 1_000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

// ---------------------------------------------------------------------------
// YouTube Chapter Validation (00:00 start, >= 10s apart, >= 3 chapters)
// ---------------------------------------------------------------------------

/// Validation error returned by [`validate_youtube_chapters`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChapterValidationError {
    /// Fewer than [`YOUTUBE_MIN_CHAPTER_COUNT`] (`3`) chapters were provided.
    TooFewChapters { count: usize, min_required: usize },
    /// The first chapter does not start at `00:00` (`0 ms`).
    FirstChapterNotZero { actual_ms: u64 },
    /// Chapters are not in strictly ascending timestamp order.
    NotStrictlyAscending {
        index: usize,
        prev_ms: u64,
        current_ms: u64,
    },
    /// Consecutive chapters are closer than `10` seconds (`10_000 ms`).
    ChapterGapTooShort {
        index: usize,
        gap_ms: u64,
        min_gap_ms: u64,
    },
    /// Final chapter is shorter than `10` seconds before the end of the video.
    FinalChapterTooShort {
        last_timestamp_ms: u64,
        total_duration_ms: u64,
        remaining_ms: u64,
    },
    /// A chapter timestamp is at or beyond the total video duration.
    ChapterPastEnd {
        index: usize,
        timestamp_ms: u64,
        total_duration_ms: u64,
    },
    /// A chapter title is empty or whitespace-only.
    EmptyTitle { index: usize },
}

/// Validated YouTube chapter list and formatted description block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedYouTubeChapters {
    pub chapters: Vec<ChapterMarker>,
    pub description_block: String,
}

/// Validate a sequence of YouTube chapters against YouTube's official delivery rules:
/// - At least `3` chapters (`>= YOUTUBE_MIN_CHAPTER_COUNT`).
/// - First chapter must start at `00:00` (`timestamp_ms == 0`).
/// - Strictly ascending timestamps.
/// - Every pair of consecutive chapters must be `>= 10 s` (`10_000 ms`) apart.
/// - Non-empty trimmed titles.
/// - If `total_duration_ms` is provided, every chapter must be `< total_duration_ms`
///   and the final chapter must run for at least `10 s`.
pub fn validate_youtube_chapters(
    chapters: &[ChapterMarker],
    total_duration_ms: Option<u64>,
) -> Result<ValidatedYouTubeChapters, ChapterValidationError> {
    if chapters.len() < YOUTUBE_MIN_CHAPTER_COUNT {
        return Err(ChapterValidationError::TooFewChapters {
            count: chapters.len(),
            min_required: YOUTUBE_MIN_CHAPTER_COUNT,
        });
    }

    if chapters[0].timestamp_ms != 0 {
        return Err(ChapterValidationError::FirstChapterNotZero {
            actual_ms: chapters[0].timestamp_ms,
        });
    }

    for (idx, chapter) in chapters.iter().enumerate() {
        if chapter.title.trim().is_empty() {
            return Err(ChapterValidationError::EmptyTitle { index: idx });
        }
        if let Some(total_ms) = total_duration_ms {
            if chapter.timestamp_ms >= total_ms {
                return Err(ChapterValidationError::ChapterPastEnd {
                    index: idx,
                    timestamp_ms: chapter.timestamp_ms,
                    total_duration_ms: total_ms,
                });
            }
        }
        if idx > 0 {
            let prev_ms = chapters[idx - 1].timestamp_ms;
            if chapter.timestamp_ms <= prev_ms {
                return Err(ChapterValidationError::NotStrictlyAscending {
                    index: idx,
                    prev_ms,
                    current_ms: chapter.timestamp_ms,
                });
            }
            let gap_ms = chapter.timestamp_ms - prev_ms;
            if gap_ms < YOUTUBE_MIN_CHAPTER_GAP_MS {
                return Err(ChapterValidationError::ChapterGapTooShort {
                    index: idx,
                    gap_ms,
                    min_gap_ms: YOUTUBE_MIN_CHAPTER_GAP_MS,
                });
            }
        }
    }

    if let Some(total_ms) = total_duration_ms {
        let last_ms = chapters[chapters.len() - 1].timestamp_ms;
        let remaining_ms = total_ms.saturating_sub(last_ms);
        if remaining_ms < YOUTUBE_MIN_CHAPTER_GAP_MS {
            return Err(ChapterValidationError::FinalChapterTooShort {
                last_timestamp_ms: last_ms,
                total_duration_ms: total_ms,
                remaining_ms,
            });
        }
    }

    let force_hours = chapters
        .last()
        .map(|c| c.timestamp_ms >= 3_600_000)
        .unwrap_or(false)
        || total_duration_ms.is_some_and(|d| d >= 3_600_000);

    let mut lines = Vec::with_capacity(chapters.len());
    let mut normalized = Vec::with_capacity(chapters.len());
    for chapter in chapters {
        let clean_title = chapter.title.trim().replace('\n', " ");
        let ts = format_chapter_timestamp(chapter.timestamp_ms, force_hours);
        lines.push(format!("{ts} {clean_title}"));
        normalized.push(ChapterMarker {
            timestamp_ms: chapter.timestamp_ms,
            title: clean_title.to_string(),
        });
    }

    Ok(ValidatedYouTubeChapters {
        chapters: normalized,
        description_block: lines.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn all_five_builtin_delivery_presets_have_expected_specs_and_validate() {
        for preset in DeliveryPreset::BUILTIN_PRESETS {
            let spec = preset.spec();
            assert!(
                spec.validate().is_ok(),
                "preset {} failed validation",
                preset.label()
            );
        }

        let yt = DeliveryPreset::YouTube4K60Hdr.spec();
        assert_eq!(yt.resolution, Some(Resolution::UHD_4K));
        assert_eq!(yt.fps, Some(FrameRate::FPS_60));
        assert_eq!(yt.video_codec, Some(VideoCodec::Hevc10Bit));
        assert_eq!(yt.container, ContainerFormat::Mp4);
        assert_eq!(yt.color_transfer, ColorTransfer::PqHdr10);
        assert!(yt.color_transfer.is_hdr());
        assert_eq!(yt.loudness.target_lufs(), -14.0);
        assert!(yt.video_max_bitrate_bps > yt.video_target_bitrate_bps);

        let shorts = DeliveryPreset::ShortsVertical1080p.spec();
        assert_eq!(shorts.resolution, Some(Resolution::VERTICAL_1080P));
        assert!(shorts.resolution.unwrap().is_vertical());
        assert_eq!(shorts.fps, Some(FrameRate::FPS_60));
        assert_eq!(shorts.video_codec, Some(VideoCodec::H264));
        assert_eq!(shorts.color_transfer, ColorTransfer::Rec709);
        assert_eq!(shorts.loudness.target_lufs(), -14.0);

        let prores = DeliveryPreset::ProResMaster.spec();
        assert_eq!(prores.resolution, Some(Resolution::UHD_4K));
        assert_eq!(prores.fps, Some(FrameRate::FPS_24));
        assert_eq!(prores.video_codec, Some(VideoCodec::ProRes422Hq));
        assert_eq!(prores.audio_codec, AudioCodec::Pcm24Bit);
        assert_eq!(prores.container, ContainerFormat::Mov);
        assert_eq!(prores.loudness.target_lufs(), -23.0);

        let podcast = DeliveryPreset::PodcastAudioOnly.spec();
        assert!(podcast.is_audio_only());
        assert_eq!(podcast.resolution, None);
        assert_eq!(podcast.fps, None);
        assert_eq!(podcast.video_target_bitrate_bps, 0);
        assert_eq!(podcast.container, ContainerFormat::M4a);
        assert_eq!(podcast.color_transfer, ColorTransfer::None);
        assert_eq!(podcast.loudness.target_lufs(), -16.0);

        let av1 = DeliveryPreset::WebAv1Compact.spec();
        assert_eq!(av1.resolution, Some(Resolution::FHD_1080P));
        assert_eq!(av1.fps, Some(FrameRate::FPS_30));
        assert_eq!(av1.video_codec, Some(VideoCodec::Av1));
        assert_eq!(av1.audio_codec, AudioCodec::Opus);
        assert_eq!(av1.container, ContainerFormat::WebM);
        assert_eq!(av1.color_transfer, ColorTransfer::Rec709);
        assert_eq!(av1.loudness.target_lufs(), -14.0);
    }

    #[test]
    fn custom_preset_validation_catches_invalid_configurations() {
        let mut custom = DeliveryPreset::WebAv1Compact.spec();
        custom.video_max_bitrate_bps = custom.video_target_bitrate_bps - 1;
        assert_eq!(
            custom.validate(),
            Err(ExportSpecError::MaxBitrateBelowTarget {
                target_bps: 4_000_000,
                max_bps: 3_999_999,
            })
        );

        let mut custom_ok = DeliveryPreset::WebAv1Compact.spec();
        custom_ok.loudness = DeliveryLoudness::Custom {
            target_lufs: -18.0,
            true_peak_dbtp: -1.5,
        };
        let preset = DeliveryPreset::Custom(custom_ok);
        assert_eq!(preset.label(), "Custom");
        assert_eq!(preset.spec().loudness.target_lufs(), -18.0);
        assert!(preset.spec().validate().is_ok());
    }

    #[test]
    fn file_size_estimator_computes_accurate_sizes_without_overflow() {
        // 10-minute (600_000 ms) Podcast Audio-Only at 192 kbps:
        // 192_000 bps * 600 s / 8 = 14_400_000 bytes + 0.8% M4A overhead (115_200 bytes) = 14_515_200 bytes.
        let pod_est = DeliveryPreset::PodcastAudioOnly.estimate_file_size(600_000);
        assert_eq!(pod_est.video_target_bytes, 0);
        assert_eq!(pod_est.audio_bytes, 14_400_000);
        assert_eq!(pod_est.container_overhead_bytes, 115_200);
        assert_eq!(pod_est.total_target_bytes, 14_515_200);
        assert_eq!(pod_est.total_max_bytes, pod_est.total_target_bytes);
        assert_eq!(format_bytes_human(pod_est.total_target_bytes), "14.52 MB");

        // 1-hour (3_600_000 ms) ProRes 422 HQ 4K master must not overflow and exceeds 300 GB.
        let prores_est = DeliveryPreset::ProResMaster.estimate_file_size(3_600_000);
        assert!(prores_est.total_target_bytes > 300_000_000_000);
        assert!(prores_est.total_max_bytes > prores_est.total_target_bytes);

        // Zero duration yields 0 bytes.
        let zero_est = DeliveryPreset::YouTube4K60Hdr.estimate_file_size(0);
        assert_eq!(zero_est.total_target_bytes, 0);
        assert_eq!(zero_est.total_max_bytes, 0);
    }

    #[test]
    fn youtube_chapter_validation_enforces_start_gap_and_minimum_count() {
        let valid = vec![
            ChapterMarker {
                timestamp_ms: 0,
                title: "Intro".to_string(),
            },
            ChapterMarker {
                timestamp_ms: 15_000,
                title: "Main Demo".to_string(),
            },
            ChapterMarker {
                timestamp_ms: 90_000,
                title: "Wrap Up".to_string(),
            },
        ];
        let ok = validate_youtube_chapters(&valid, Some(120_000)).expect("valid chapters");
        assert_eq!(
            ok.description_block,
            "00:00 Intro\n00:15 Main Demo\n01:30 Wrap Up"
        );

        // Fewer than 3 chapters -> TooFewChapters.
        assert_eq!(
            validate_youtube_chapters(&valid[..2], Some(120_000)),
            Err(ChapterValidationError::TooFewChapters {
                count: 2,
                min_required: 3,
            })
        );

        // Does not start at 00:00 -> FirstChapterNotZero.
        let bad_start = vec![
            ChapterMarker {
                timestamp_ms: 5_000,
                title: "Late Intro".to_string(),
            },
            ChapterMarker {
                timestamp_ms: 20_000,
                title: "Middle".to_string(),
            },
            ChapterMarker {
                timestamp_ms: 40_000,
                title: "End".to_string(),
            },
        ];
        assert_eq!(
            validate_youtube_chapters(&bad_start, None),
            Err(ChapterValidationError::FirstChapterNotZero { actual_ms: 5_000 })
        );

        // Gap < 10 s -> ChapterGapTooShort.
        let short_gap = vec![
            ChapterMarker {
                timestamp_ms: 0,
                title: "Intro".to_string(),
            },
            ChapterMarker {
                timestamp_ms: 9_999,
                title: "Too Soon".to_string(),
            },
            ChapterMarker {
                timestamp_ms: 30_000,
                title: "Outro".to_string(),
            },
        ];
        assert_eq!(
            validate_youtube_chapters(&short_gap, None),
            Err(ChapterValidationError::ChapterGapTooShort {
                index: 1,
                gap_ms: 9_999,
                min_gap_ms: 10_000,
            })
        );

        // Final chapter < 10 s before end -> FinalChapterTooShort.
        assert_eq!(
            validate_youtube_chapters(&valid, Some(95_000)),
            Err(ChapterValidationError::FinalChapterTooShort {
                last_timestamp_ms: 90_000,
                total_duration_ms: 95_000,
                remaining_ms: 5_000,
            })
        );
    }
}
