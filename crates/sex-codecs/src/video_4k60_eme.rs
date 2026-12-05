// SPDX-License-Identifier: GPL-3.0-only
//! Media pipeline model for 4K60 streams: Hybrid BOLA/EWMA ABR, W3C EME ClearKey (`cenc`) & Zero-Copy `VideoFrame`.
//!
//! Designed for Kaleidoscope's 4K60 HDR10 playback pipeline on SexOS:
//! - Pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external crate dependencies.
//! - **A/V Presentation Clock & VSync Pacer** ([`AvSyncClock`], [`FramePacingDecision`]):
//!   tracks the audio master clock (`audio_pts_us`), playback rate (`0.25x..=4.0x`), PTS/DTS
//!   drift correction, and half-VSync presentation/hold/drop decisions for 60/120/240 Hz displays.
//! - **Hybrid BOLA + EWMA Throughput ABR** ([`AbrLadder`], [`VideoRung`], [`HybridAbrController`]):
//!   combines conservative dual-EWMA throughput estimation with BOLA buffer-occupancy utility,
//!   upswitch hysteresis, and low-buffer panic downswitch (`< 2.0s`) to ramp cleanly to 4K60 HDR10.
//! - **W3C EME ClearKey (`cenc` AES-128-CTR)** ([`MediaKeySystemAccess`], [`MediaKeys`],
//!   [`MediaKeySession`]): parses ISO BMFF `pssh` boxes and ClearKey JWK JSON licenses, binds
//!   `kid -> 128-bit key`, and performs pure-Rust FIPS-197 AES-128-CTR subsample decryption.
//! - **Zero-Copy `VideoFrame` & Qupid `SXCH` Cinema Offload** ([`ZeroCopyVideoFrame`],
//!   [`PixelPlaneLayout`], [`ColorPrimaries`], [`QupidSxchDescriptor`]): validates DMA-BUF /
//!   shared-memory plane strides, non-overlapping bounds, HDR10 metadata, and encodes the
//!   fixed-size `SXCH` handoff descriptor for `sex-gl` / `sexdisplay` / Qupid.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

// ============================================================================
// Common Constants & Errors
// ============================================================================

/// Minimum supported playback rate (`0.25x`).
pub const MIN_PLAYBACK_RATE: f64 = 0.25;

/// Maximum supported playback rate (`4.0x`).
pub const MAX_PLAYBACK_RATE: f64 = 4.0;

/// Default low-buffer panic threshold in seconds (`2.0s`).
pub const DEFAULT_PANIC_BUFFER_S: f64 = 2.0;

/// Maximum supported video coded width or height for zero-copy frames (8K UHD).
pub const MAX_VIDEO_DIMENSION: u32 = 8_192;

/// W3C EME ClearKey key system identifier.
pub const CLEARKEY_KEY_SYSTEM: &str = "org.w3.clearkey";

/// W3C Common PSSH SystemID (`1077efec-c0b2-4d02-ace3-3c1e52e2fb4b`).
pub const COMMON_PSSH_SYSTEM_ID: [u8; 16] = [
    0x10, 0x77, 0xef, 0xec, 0xc0, 0xb2, 0x4d, 0x02, 0xac, 0xe3, 0x3c, 0x1e, 0x52, 0xe2, 0xfb, 0x4b,
];

/// Qupid `SXCH` cinema offload descriptor magic (`"SXCH"`).
pub const QUPID_SXCH_MAGIC: [u8; 4] = *b"SXCH";

/// Current wire version for [`QupidSxchDescriptor`].
pub const QUPID_SXCH_VERSION: u16 = 1;

/// Fixed wire size in bytes for [`QupidSxchDescriptor`].
pub const QUPID_SXCH_WIRE_BYTES: usize = 96;

/// Unified error type for A/V sync, ABR, EME, and zero-copy frame validation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MediaPipelineError {
    /// Invalid display refresh rate (must be in `1..=1000` Hz).
    InvalidRefreshRate(u32),
    /// Invalid playback rate (must be finite and in `0.25..=4.0`).
    InvalidPlaybackRate,
    /// ABR ladder is empty or not strictly ascending by bitrate.
    InvalidAbrLadder(&'static str),
    /// EME subsystem error.
    Eme(EmeError),
    /// Zero-copy frame or `SXCH` descriptor layout error.
    FrameLayout(FrameLayoutError),
}

impl fmt::Display for MediaPipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRefreshRate(hz) => write!(f, "invalid refresh rate: {} Hz", hz),
            Self::InvalidPlaybackRate => write!(f, "playback rate must be within 0.25x..=4.0x"),
            Self::InvalidAbrLadder(msg) => write!(f, "invalid ABR ladder: {}", msg),
            Self::Eme(e) => write!(f, "EME error: {}", e),
            Self::FrameLayout(e) => write!(f, "frame layout error: {}", e),
        }
    }
}

impl From<EmeError> for MediaPipelineError {
    fn from(e: EmeError) -> Self {
        Self::Eme(e)
    }
}

impl From<FrameLayoutError> for MediaPipelineError {
    fn from(e: FrameLayoutError) -> Self {
        Self::FrameLayout(e)
    }
}

// ============================================================================
// Pure no_std Math Helpers
// ============================================================================

/// Pure-Rust `ln(x)` for positive finite `f64`, requiring no `std` / `libm`.
///
/// Uses IEEE-754 exponent extraction (`x = m * 2^e`, `m in [1, 2)`) followed by
/// the rapidly converging atanh series `ln(m) = 2 * sum_{k=0..5} y^(2k+1)/(2k+1)`
/// where `y = (m - 1) / (m + 1)` (`|y| < 1/3`, error `< 1e-11`).
fn ln_f64(x: f64) -> f64 {
    if !x.is_finite() || x <= 0.0 {
        return f64::NEG_INFINITY;
    }
    const LN2: f64 = core::f64::consts::LN_2;
    let bits = x.to_bits();
    let exp_bits = ((bits >> 52) & 0x7ff) as i32;
    let (e, m) = if exp_bits == 0 {
        // Subnormal: normalize by multiplying by 2^54.
        let norm = (x * 18_014_398_509_481_984.0).to_bits();
        let norm_exp = (((norm >> 52) & 0x7ff) as i32) - 1023 - 54;
        let mant = f64::from_bits((norm & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
        (norm_exp, mant)
    } else {
        let e = exp_bits - 1023;
        let mant = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
        (e, mant)
    };

    let y = (m - 1.0) / (m + 1.0);
    let y2 = y * y;
    let mut term = y;
    let mut sum = term;
    term *= y2;
    sum += term / 3.0;
    term *= y2;
    sum += term / 5.0;
    term *= y2;
    sum += term / 7.0;
    term *= y2;
    sum += term / 9.0;
    term *= y2;
    sum += term / 11.0;

    2.0 * sum + (e as f64) * LN2
}

/// Clamps an `i64` drift delta to `[-limit, limit]`.
#[inline]
fn clamp_i64(val: i64, min_v: i64, max_v: i64) -> i64 {
    if val < min_v {
        min_v
    } else if val > max_v {
        max_v
    } else {
        val
    }
}

// ============================================================================
// 1. A/V Presentation Clock & 60/120/240 Hz VSync Frame Pacer
// ============================================================================

/// Supported panel VSync refresh rates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshRate {
    /// Standard 60 Hz panel (~16,666 us VSync period).
    Hz60,
    /// High-refresh 120 Hz panel (~8,333 us VSync period).
    Hz120,
    /// Ultra-high-refresh 240 Hz panel (~4,166 us VSync period).
    Hz240,
    /// Custom integer refresh rate in Hz (`1..=1000`).
    Custom(u32),
}

impl RefreshRate {
    /// Returns the refresh rate in Hz.
    #[inline]
    pub const fn hz(self) -> u32 {
        match self {
            Self::Hz60 => 60,
            Self::Hz120 => 120,
            Self::Hz240 => 240,
            Self::Custom(hz) => hz,
        }
    }

    /// Returns the VSync interval in microseconds (`1_000_000 / hz`).
    #[inline]
    pub const fn vsync_period_us(self) -> i64 {
        let hz = self.hz();
        if hz == 0 {
            16_666
        } else {
            1_000_000 / (hz as i64)
        }
    }

    /// Returns the half-VSync presentation tolerance in microseconds.
    #[inline]
    pub const fn half_vsync_us(self) -> i64 {
        let half = self.vsync_period_us() / 2;
        if half < 1 {
            1
        } else {
            half
        }
    }
}

/// Frame pacing decision returned by [`AvSyncClock::pace_frame`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FramePacingDecision {
    /// Frame PTS is within half-VSync tolerance of the audio master clock: present now.
    Present,
    /// Frame PTS is behind the audio master clock by more than half-VSync: drop to catch up.
    DropLate,
    /// Frame PTS is ahead of the audio master clock by more than half-VSync: hold for a later VSync.
    HoldEarly,
}

/// Detailed telemetry for a single frame pacing evaluation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FramePacingReport {
    /// The pacing decision (`Present`, `DropLate`, or `HoldEarly`).
    pub decision: FramePacingDecision,
    /// Effective audio master media clock at `host_now_us`, in microseconds.
    pub media_clock_us: i64,
    /// Signed error `frame_pts_us - media_clock_us` (positive = early, negative = late).
    pub pts_delta_us: i64,
    /// Active half-VSync tolerance scaled by playback rate, in microseconds.
    pub tolerance_us: i64,
    /// Smoothed A/V clock drift correction currently applied, in microseconds.
    pub drift_correction_us: i64,
}

/// A/V master presentation clock and VSync frame pacer for 60/120/240 Hz panels.
///
/// Uses the audio stream (`audio_pts_us`) as the master clock, scales elapsed host time by
/// `playback_rate` (`0.25x..=4.0x`), applies smoothed PTS/DTS drift correction, and classifies
/// incoming video frames into [`FramePacingDecision::Present`], [`FramePacingDecision::DropLate`],
/// or [`FramePacingDecision::HoldEarly`] within half-VSync tolerance.
#[derive(Clone, Debug)]
pub struct AvSyncClock {
    refresh_rate: RefreshRate,
    audio_pts_us: i64,
    audio_anchor_host_us: i64,
    audio_initialized: bool,
    playback_rate: f64,
    drift_correction_us: i64,
    max_drift_correction_us: i64,
    last_dts_us: Option<i64>,
    last_presented_pts_us: Option<i64>,
    presented_frames: u64,
    dropped_late_frames: u64,
    held_early_frames: u64,
}

impl AvSyncClock {
    /// Creates a new A/V sync clock for a given display [`RefreshRate`].
    pub fn new(refresh_rate: RefreshRate) -> Result<Self, MediaPipelineError> {
        let hz = refresh_rate.hz();
        if hz == 0 || hz > 1_000 {
            return Err(MediaPipelineError::InvalidRefreshRate(hz));
        }
        Ok(Self {
            refresh_rate,
            audio_pts_us: 0,
            audio_anchor_host_us: 0,
            audio_initialized: false,
            playback_rate: 1.0,
            drift_correction_us: 0,
            max_drift_correction_us: 100_000, // +/- 100 ms cap
            last_dts_us: None,
            last_presented_pts_us: None,
            presented_frames: 0,
            dropped_late_frames: 0,
            held_early_frames: 0,
        })
    }

    /// Creates a new A/V sync clock from an integer refresh rate in Hz (e.g., 60, 120, 240).
    pub fn from_hz(hz: u32) -> Result<Self, MediaPipelineError> {
        let rate = match hz {
            60 => RefreshRate::Hz60,
            120 => RefreshRate::Hz120,
            240 => RefreshRate::Hz240,
            other => RefreshRate::Custom(other),
        };
        Self::new(rate)
    }

    /// Returns the configured display [`RefreshRate`].
    #[inline] pub const fn refresh_rate(&self) -> RefreshRate { self.refresh_rate }
    /// Returns the current playback rate (`0.25..=4.0`).
    #[inline] pub const fn playback_rate(&self) -> f64 { self.playback_rate }
    /// Returns the last reported audio master PTS in microseconds.
    #[inline] pub const fn audio_pts_us(&self) -> i64 { self.audio_pts_us }
    /// Returns the current smoothed drift correction in microseconds.
    #[inline] pub const fn drift_correction_us(&self) -> i64 { self.drift_correction_us }
    /// Returns total presented frame count.
    #[inline] pub const fn presented_frames(&self) -> u64 { self.presented_frames }
    /// Returns total dropped late frame count.
    #[inline] pub const fn dropped_late_frames(&self) -> u64 { self.dropped_late_frames }
    /// Returns total held early frame count.
    #[inline] pub const fn held_early_frames(&self) -> u64 { self.held_early_frames }

    /// Updates the playback rate (clamped/validated to `0.25x..=4.0x`).
    ///
    /// Re-anchors the master clock at `host_now_us` so changing speed never causes a clock jump.
    pub fn set_playback_rate(
        &mut self,
        rate: f64,
        host_now_us: i64,
    ) -> Result<(), MediaPipelineError> {
        if !rate.is_finite() || !(MIN_PLAYBACK_RATE..=MAX_PLAYBACK_RATE).contains(&rate) {
            return Err(MediaPipelineError::InvalidPlaybackRate);
        }
        if self.audio_initialized {
            let current_media = self.effective_media_time_us(host_now_us);
            self.audio_pts_us = current_media;
            self.audio_anchor_host_us = host_now_us;
            self.drift_correction_us = 0;
        }
        self.playback_rate = rate;
        Ok(())
    }

    /// Updates the audio master clock with a newly played audio PTS at `host_now_us`.
    ///
    /// Computes the residual error between the predicted media clock and the true audio PTS,
    /// feeding a 1/8th EWMA drift correction term (resetting cleanly on large seeks > 500 ms).
    pub fn update_audio_clock(&mut self, audio_pts_us: i64, host_now_us: i64) {
        if self.audio_initialized {
            let predicted = self.raw_media_time_us(host_now_us);
            let error = audio_pts_us.saturating_sub(predicted);
            if error.abs() > 500_000 {
                // Discontinuity / seek: snap cleanly without residual drift.
                self.drift_correction_us = 0;
                self.last_dts_us = None;
                self.last_presented_pts_us = None;
            } else {
                // Smooth 1/8th EWMA drift filter.
                let next_drift = (self.drift_correction_us * 7 + error) / 8;
                self.drift_correction_us = clamp_i64(
                    next_drift,
                    -self.max_drift_correction_us,
                    self.max_drift_correction_us,
                );
            }
        }
        self.audio_pts_us = audio_pts_us;
        self.audio_anchor_host_us = host_now_us;
        self.audio_initialized = true;
    }

    /// Computes raw extrapolated media time without drift offset.
    fn raw_media_time_us(&self, host_now_us: i64) -> i64 {
        if !self.audio_initialized {
            return 0;
        }
        let elapsed_host = host_now_us.saturating_sub(self.audio_anchor_host_us);
        let scaled_elapsed = ((elapsed_host as f64) * self.playback_rate) as i64;
        self.audio_pts_us.saturating_add(scaled_elapsed)
    }

    /// Computes the effective audio master media clock at `host_now_us` in microseconds.
    pub fn effective_media_time_us(&self, host_now_us: i64) -> i64 {
        self.raw_media_time_us(host_now_us)
            .saturating_add(self.drift_correction_us)
    }

    /// Returns the half-VSync tolerance in media microseconds (scaled by `playback_rate`).
    pub fn half_vsync_tolerance_us(&self) -> i64 {
        let base = self.refresh_rate.half_vsync_us() as f64;
        let scaled = (base * self.playback_rate) as i64;
        if scaled < 1 {
            1
        } else {
            scaled
        }
    }

    /// Evaluates whether a decoded video frame with `(frame_pts_us, frame_dts_us)` should be
    /// presented, held early, or dropped late at `host_now_us`.
    pub fn pace_frame(
        &mut self,
        frame_pts_us: i64,
        frame_dts_us: i64,
        host_now_us: i64,
    ) -> FramePacingDecision {
        self.pace_frame_detailed(frame_pts_us, frame_dts_us, host_now_us)
            .decision
    }

    /// Evaluates frame pacing and returns a detailed [`FramePacingReport`].
    pub fn pace_frame_detailed(
        &mut self,
        frame_pts_us: i64,
        frame_dts_us: i64,
        host_now_us: i64,
    ) -> FramePacingReport {
        // Track DTS monotonicity for B-frame reorder / stream discontinuity detection.
        if let Some(prev_dts) = self.last_dts_us {
            if frame_dts_us < prev_dts.saturating_sub(500_000) {
                // Backward DTS discontinuity (seek/loop) resets drift tracking.
                self.drift_correction_us = 0;
                self.last_presented_pts_us = None;
            }
        }
        self.last_dts_us = Some(frame_dts_us);

        let media_clock_us = self.effective_media_time_us(host_now_us);
        let tolerance_us = self.half_vsync_tolerance_us();
        let pts_delta_us = frame_pts_us.saturating_sub(media_clock_us);

        let decision = if pts_delta_us > tolerance_us {
            self.held_early_frames = self.held_early_frames.saturating_add(1);
            FramePacingDecision::HoldEarly
        } else if pts_delta_us < -tolerance_us {
            self.dropped_late_frames = self.dropped_late_frames.saturating_add(1);
            FramePacingDecision::DropLate
        } else {
            self.presented_frames = self.presented_frames.saturating_add(1);
            self.last_presented_pts_us = Some(frame_pts_us);
            FramePacingDecision::Present
        };

        FramePacingReport {
            decision,
            media_clock_us,
            pts_delta_us,
            tolerance_us,
            drift_correction_us: self.drift_correction_us,
        }
    }

    /// Resets clock anchors and drift state (e.g. on seek or flush).
    pub fn reset(&mut self) {
        self.audio_pts_us = 0;
        self.audio_anchor_host_us = 0;
        self.audio_initialized = false;
        self.drift_correction_us = 0;
        self.last_dts_us = None;
        self.last_presented_pts_us = None;
    }
}

// ============================================================================
// 2. Hybrid BOLA + EWMA Throughput ABR Controller
// ============================================================================

/// A single video rendition rung in an ABR ladder.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VideoRung {
    /// Human-readable rung identifier (e.g. `"4k60_hdr10"`).
    pub id: &'static str,
    /// Coded width in pixels.
    pub width: u32,
    /// Coded height in pixels.
    pub height: u32,
    /// Target frame rate in frames per second.
    pub fps: u32,
    /// Average stream bitrate in bits per second.
    pub bitrate_bps: u64,
    /// Whether this rung uses HDR10 (10-bit PQ / BT.2020).
    pub hdr10: bool,
    /// Native decoded pixel plane layout.
    pub pixel_layout: PixelPlaneLayout,
    /// Native color primaries.
    pub color_primaries: ColorPrimaries,
}

/// Ordered ladder of video rungs (strictly ascending by `bitrate_bps`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AbrLadder {
    rungs: Vec<VideoRung>,
}

impl AbrLadder {
    /// Constructs a validated ABR ladder. Rungs must be non-empty and strictly ascending by bitrate.
    pub fn new(rungs: Vec<VideoRung>) -> Result<Self, MediaPipelineError> {
        if rungs.is_empty() {
            return Err(MediaPipelineError::InvalidAbrLadder("ladder is empty"));
        }
        for i in 0..rungs.len() {
            if rungs[i].bitrate_bps == 0 {
                return Err(MediaPipelineError::InvalidAbrLadder(
                    "rung bitrate must be > 0",
                ));
            }
            if i > 0 && rungs[i].bitrate_bps <= rungs[i - 1].bitrate_bps {
                return Err(MediaPipelineError::InvalidAbrLadder(
                    "rungs must be strictly ascending by bitrate",
                ));
            }
        }
        Ok(Self { rungs })
    }

    /// Standard 5-rung Kaleidoscope ladder: 480p / 720p / 1080p60 / 1440p60 / 4K60 HDR10.
    pub fn default_4k60_hdr10() -> Self {
        let sdr = |id, width, height, fps, bitrate_bps| VideoRung {
            id, width, height, fps, bitrate_bps, hdr10: false,
            pixel_layout: PixelPlaneLayout::Nv12, color_primaries: ColorPrimaries::Bt709,
        };
        Self {
            rungs: vec![
                sdr("480p30", 854, 480, 30, 1_200_000),
                sdr("720p30", 1280, 720, 30, 3_000_000),
                sdr("1080p60", 1920, 1080, 60, 6_500_000),
                sdr("1440p60", 2560, 1440, 60, 12_000_000),
                VideoRung {
                    id: "4k60_hdr10", width: 3840, height: 2160, fps: 60,
                    bitrate_bps: 25_000_000, hdr10: true,
                    pixel_layout: PixelPlaneLayout::P010Hdr10,
                    color_primaries: ColorPrimaries::Bt2020Pq,
                },
            ],
        }
    }

    /// Returns the rungs slice.
    #[inline]
    pub fn rungs(&self) -> &[VideoRung] {
        &self.rungs
    }

    /// Returns the number of rungs.
    #[inline]
    pub fn len(&self) -> usize {
        self.rungs.len()
    }

    /// Returns `true` if the ladder has no rungs.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.rungs.is_empty()
    }
}

/// Reason why the ABR controller chose a particular rung.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AbrSwitchReason {
    /// Staying on the current rung (hysteresis or optimal stability).
    Hold,
    /// Smoothly stepping up one rung after sustained throughput & buffer headroom.
    RampUp,
    /// Stepping down due to BOLA buffer-occupancy utility.
    BolaDownswitch,
    /// Stepping down due to EWMA throughput cap.
    ThroughputCap,
    /// Emergency drop to the lowest rung because buffer occupancy fell below panic threshold (`< 2.0s`).
    LowBufferPanic,
}

/// Output of [`HybridAbrController::select_rung`].
#[derive(Clone, Copy, Debug)]
pub struct AbrDecision {
    /// Selected rung index into [`AbrLadder`].
    pub rung_index: usize,
    /// Selected [`VideoRung`] descriptor.
    pub rung: VideoRung,
    /// Reason for the selection.
    pub reason: AbrSwitchReason,
    /// Conservative EWMA bandwidth estimate in bits per second.
    pub estimated_bandwidth_bps: u64,
    /// Observed buffer level in seconds.
    pub buffer_level_s: f64,
}

/// Hybrid BOLA (Buffer Occupancy based Lyapunov Algorithm) + dual-EWMA throughput ABR controller.
///
/// Features:
/// - Fast (`alpha = 0.35`) and slow (`alpha = 0.15`) EWMA bandwidth estimators, taking the
///   minimum of both multiplied by a `0.85` safety margin to prevent over-optimistic spikes.
/// - BOLA utility maximization `score_m = (V * (ln(S_m / S_0) + gamma_p) - Q) / S_m`.
/// - Smooth `+1` rung-at-a-time ramp-up gated by consecutive-segment hysteresis to avoid
///   rebuffering oscillation.
/// - Immediate panic-drop to rung `0` whenever `buffer_level_s < panic_buffer_s` (default `2.0s`).
#[derive(Clone, Debug)]
pub struct HybridAbrController {
    ladder: AbrLadder,
    current_index: usize,
    fast_ewma_bps: f64,
    slow_ewma_bps: f64,
    sample_count: u64,
    safety_factor: f64,
    panic_buffer_s: f64,
    max_buffer_s: f64,
    gamma_p: f64,
    upswitch_hysteresis: u32,
    consecutive_upswitch_votes: u32,
}

impl HybridAbrController {
    /// Creates a new hybrid ABR controller starting at rung `0` (safest startup rung).
    pub fn new(ladder: AbrLadder) -> Self {
        let initial_bw = ladder.rungs()[0].bitrate_bps as f64;
        Self {
            ladder,
            current_index: 0,
            fast_ewma_bps: initial_bw,
            slow_ewma_bps: initial_bw,
            sample_count: 0,
            safety_factor: 0.85,
            panic_buffer_s: DEFAULT_PANIC_BUFFER_S,
            max_buffer_s: 20.0,
            gamma_p: 5.0,
            upswitch_hysteresis: 2,
            consecutive_upswitch_votes: 0,
        }
    }

    /// Returns the currently active rung index.
    #[inline]
    pub const fn current_index(&self) -> usize {
        self.current_index
    }

    /// Returns the currently active [`VideoRung`].
    #[inline]
    pub fn current_rung(&self) -> VideoRung {
        self.ladder.rungs()[self.current_index]
    }

    /// Returns the conservative dual-EWMA bandwidth estimate in bits per second.
    #[inline]
    pub fn estimated_bandwidth_bps(&self) -> u64 {
        let conservative = if self.fast_ewma_bps < self.slow_ewma_bps {
            self.fast_ewma_bps
        } else {
            self.slow_ewma_bps
        };
        if conservative <= 0.0 || !conservative.is_finite() {
            0
        } else {
            conservative as u64
        }
    }

    /// Records a completed segment download sample to update fast and slow EWMA throughput.
    pub fn record_download_sample(&mut self, bytes_downloaded: u64, duration_ms: u64) {
        if bytes_downloaded == 0 || duration_ms == 0 {
            return;
        }
        let sample_bps = ((bytes_downloaded as f64) * 8_000.0) / (duration_ms as f64);
        if !sample_bps.is_finite() || sample_bps <= 0.0 {
            return;
        }
        if self.sample_count == 0 {
            self.fast_ewma_bps = sample_bps;
            self.slow_ewma_bps = sample_bps;
        } else {
            const ALPHA_FAST: f64 = 0.35;
            const ALPHA_SLOW: f64 = 0.15;
            self.fast_ewma_bps = ALPHA_FAST * sample_bps + (1.0 - ALPHA_FAST) * self.fast_ewma_bps;
            self.slow_ewma_bps = ALPHA_SLOW * sample_bps + (1.0 - ALPHA_SLOW) * self.slow_ewma_bps;
        }
        self.sample_count = self.sample_count.saturating_add(1);
    }

    /// Computes the optimal BOLA rung index for a given `buffer_level_s`.
    fn bola_target_index(&self, buffer_level_s: f64) -> usize {
        let rungs = self.ladder.rungs();
        if rungs.len() <= 1 {
            return 0;
        }
        let s0 = rungs[0].bitrate_bps as f64;
        let s_max = rungs[rungs.len() - 1].bitrate_bps as f64;
        let v_max = ln_f64(s_max / s0);
        let denom = v_max + self.gamma_p;
        if !denom.is_finite() || denom <= 0.0 {
            return 0;
        }
        let q_span = (self.max_buffer_s - self.panic_buffer_s).max(1.0);
        let v_param = q_span / denom;

        let mut best_idx = 0usize;
        let mut best_score = f64::NEG_INFINITY;
        for (idx, rung) in rungs.iter().enumerate() {
            let sm = rung.bitrate_bps as f64;
            let vm = ln_f64(sm / s0);
            let score = (v_param * (vm + self.gamma_p) - buffer_level_s) / sm;
            if score > best_score {
                best_score = score;
                best_idx = idx;
            }
        }
        best_idx
    }

    /// Computes the highest rung index sustainable by the conservative EWMA bandwidth estimate.
    fn throughput_cap_index(&self) -> usize {
        let safe_bw = (self.estimated_bandwidth_bps() as f64) * self.safety_factor;
        let mut best = 0usize;
        for (idx, rung) in self.ladder.rungs().iter().enumerate() {
            if (rung.bitrate_bps as f64) <= safe_bw {
                best = idx;
            } else {
                break;
            }
        }
        best
    }

    /// Selects the next video rung given the current playback buffer occupancy in seconds.
    pub fn select_rung(&mut self, buffer_level_s: f64) -> AbrDecision {
        let q = if buffer_level_s.is_finite() && buffer_level_s > 0.0 {
            buffer_level_s
        } else {
            0.0
        };
        let bw = self.estimated_bandwidth_bps();

        // 1. Low-buffer panic guard (< 2.0s): immediately drop to safest rung.
        if q < self.panic_buffer_s {
            self.current_index = 0;
            self.consecutive_upswitch_votes = 0;
            return AbrDecision {
                rung_index: 0,
                rung: self.ladder.rungs()[0],
                reason: AbrSwitchReason::LowBufferPanic,
                estimated_bandwidth_bps: bw,
                buffer_level_s: q,
            };
        }

        let bola_idx = self.bola_target_index(q);
        let tp_idx = self.throughput_cap_index();
        let target_idx = bola_idx.min(tp_idx);

        let reason = if target_idx > self.current_index {
            self.consecutive_upswitch_votes = self.consecutive_upswitch_votes.saturating_add(1);
            if self.consecutive_upswitch_votes >= self.upswitch_hysteresis {
                // Smooth ramp-up: at most +1 rung per decision.
                self.current_index += 1;
                self.consecutive_upswitch_votes = 0;
                AbrSwitchReason::RampUp
            } else {
                AbrSwitchReason::Hold
            }
        } else if target_idx < self.current_index {
            self.consecutive_upswitch_votes = 0;
            self.current_index = target_idx;
            if tp_idx < bola_idx {
                AbrSwitchReason::ThroughputCap
            } else {
                AbrSwitchReason::BolaDownswitch
            }
        } else {
            self.consecutive_upswitch_votes = 0;
            AbrSwitchReason::Hold
        };

        AbrDecision {
            rung_index: self.current_index,
            rung: self.ladder.rungs()[self.current_index],
            reason,
            estimated_bandwidth_bps: bw,
            buffer_level_s: q,
        }
    }
}

// ============================================================================
// 3. W3C EME ClearKey (`cenc` AES-128-CTR)
// ============================================================================

/// Errors produced by W3C EME key system negotiation, license parsing, or `cenc` decryption.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EmeError {
    /// Requested key system is unsupported (only `"org.w3.clearkey"` is supported).
    UnsupportedKeySystem,
    /// Requested init data type or codec is unsupported.
    UnsupportedConfiguration(&'static str),
    /// Malformed ISO BMFF `pssh` box.
    InvalidPsshBox(&'static str),
    /// Malformed ClearKey JSON license or keyids payload.
    InvalidLicenseJson(&'static str),
    /// Invalid base64url encoding or decoded key/KID length != 16 bytes.
    InvalidKeyEncoding,
    /// Session is closed and cannot process requests or updates.
    SessionClosed,
    /// Key ID was not found in the session / `MediaKeys` key store.
    UnknownKeyId([u8; 16]),
    /// Invalid `cenc` IV length (must be 8 or 16 bytes).
    InvalidIvLength(usize),
    /// Subsample byte ranges do not match the encrypted sample length.
    InvalidSubsampleLayout,
}

impl fmt::Display for EmeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedKeySystem => write!(f, "unsupported key system"),
            Self::UnsupportedConfiguration(m) => write!(f, "unsupported EME config: {}", m),
            Self::InvalidPsshBox(m) => write!(f, "invalid PSSH box: {}", m),
            Self::InvalidLicenseJson(m) => write!(f, "invalid ClearKey JSON: {}", m),
            Self::InvalidKeyEncoding => write!(f, "invalid base64url key or KID"),
            Self::SessionClosed => write!(f, "MediaKeySession is closed"),
            Self::UnknownKeyId(_) => write!(f, "unknown key ID (kid)"),
            Self::InvalidIvLength(n) => write!(f, "invalid cenc IV length: {}", n),
            Self::InvalidSubsampleLayout => write!(f, "cenc subsample ranges mismatch sample len"),
        }
    }
}

/// W3C EME session type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MediaKeySessionType {
    /// Non-persistent temporary license session.
    Temporary,
    /// Persistent license session.
    PersistentLicense,
}

/// Parsed ISO BMFF `pssh` (Protection System Specific Header) box.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PsshBox {
    /// FullBox version (`0` or `1`).
    pub version: u8,
    /// 16-byte protection system identifier.
    pub system_id: [u8; 16],
    /// Key IDs listed in a version-1 `pssh` box.
    pub key_ids: Vec<[u8; 16]>,
    /// Opaque system-specific data payload.
    pub data: Vec<u8>,
}

    /// Parses an ISO BMFF `pssh` box (ISO/IEC 23001-7 §8.1).
pub fn parse_pssh_box(bytes: &[u8]) -> Result<PsshBox, EmeError> {
    if bytes.len() < 32 { return Err(EmeError::InvalidPsshBox("box shorter than 32-byte header")); }
    let box_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if box_size < 32 || box_size > bytes.len() { return Err(EmeError::InvalidPsshBox("invalid box size")); }
    if &bytes[4..8] != b"pssh" { return Err(EmeError::InvalidPsshBox("missing 'pssh' box type")); }
    let version = bytes[8];
    if version > 1 { return Err(EmeError::InvalidPsshBox("unsupported pssh version")); }
    let mut system_id = [0u8; 16];
    system_id.copy_from_slice(&bytes[12..28]);

    let mut pos = 28usize;
    let mut key_ids = Vec::new();
    if version == 1 {
        if pos + 4 > box_size { return Err(EmeError::InvalidPsshBox("truncated kid_count")); }
        let kid_count = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
        pos += 4;
        if kid_count > 64 { return Err(EmeError::InvalidPsshBox("kid_count exceeds 64")); }
        let kids_bytes = kid_count.checked_mul(16).ok_or(EmeError::InvalidPsshBox("kid_count overflow"))?;
        if pos + kids_bytes > box_size { return Err(EmeError::InvalidPsshBox("truncated kid list")); }
        for _ in 0..kid_count {
            let mut kid = [0u8; 16];
            kid.copy_from_slice(&bytes[pos..pos + 16]);
            key_ids.push(kid);
            pos += 16;
        }
    }
    if pos + 4 > box_size { return Err(EmeError::InvalidPsshBox("truncated data_size")); }
    let data_size = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
    pos += 4;
    if pos + data_size > box_size { return Err(EmeError::InvalidPsshBox("truncated pssh data payload")); }
    Ok(PsshBox { version, system_id, key_ids, data: bytes[pos..pos + data_size].to_vec() })
}

/// Builds a version-1 ISO BMFF `pssh` box for testing or license request generation.
pub fn build_pssh_v1_box(system_id: [u8; 16], key_ids: &[[u8; 16]], data: &[u8]) -> Vec<u8> {
    let total_size = 32 + 4 + key_ids.len() * 16 + data.len();
    let mut out = Vec::with_capacity(total_size);
    out.extend_from_slice(&(total_size as u32).to_be_bytes());
    out.extend_from_slice(b"pssh");
    out.push(1); // version 1
    out.extend_from_slice(&[0, 0, 0]); // flags
    out.extend_from_slice(&system_id);
    out.extend_from_slice(&(key_ids.len() as u32).to_be_bytes());
    for kid in key_ids {
        out.extend_from_slice(kid);
    }
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    out
}

/// Encodes a 16-byte key/KID as unpadded RFC 4648 base64url.
pub fn encode_base64url(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
    }
    out
}

/// Decodes RFC 4648 base64url (with optional `=` padding) into raw bytes.
pub fn decode_base64url(s: &str) -> Result<Vec<u8>, EmeError> {
    let trimmed = s.trim_end_matches('=');
    let bytes = trimmed.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err(EmeError::InvalidKeyEncoding);
    }
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut buf = [0u8; 4];
    let mut idx = 0usize;

    let decode_char = |c: u8| -> Result<u8, EmeError> {
        match c {
            b'A'..=b'Z' => Ok(c - b'A'),
            b'a'..=b'z' => Ok(c - b'a' + 26),
            b'0'..=b'9' => Ok(c - b'0' + 52),
            b'-' | b'+' => Ok(62),
            b'_' | b'/' => Ok(63),
            _ => Err(EmeError::InvalidKeyEncoding),
        }
    };

    for &c in bytes {
        buf[idx] = decode_char(c)?;
        idx += 1;
        if idx == 4 {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            out.push((buf[1] << 4) | (buf[2] >> 2));
            out.push((buf[2] << 6) | buf[3]);
            idx = 0;
        }
    }
    if idx == 2 {
        out.push((buf[0] << 2) | (buf[1] >> 4));
    } else if idx == 3 {
        out.push((buf[0] << 2) | (buf[1] >> 4));
        out.push((buf[1] << 4) | (buf[2] >> 2));
    }
    Ok(out)
}

fn decode_base64url_16(s: &str) -> Result<[u8; 16], EmeError> {
    let raw = decode_base64url(s)?;
    if raw.len() != 16 {
        return Err(EmeError::InvalidKeyEncoding);
    }
    let mut out = [0u8; 16];
    out.copy_from_slice(&raw);
    Ok(out)
}

/// Minimal zero-dependency JSON cursor for ClearKey JWK license objects.
struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn expect(&mut self, ch: u8) -> Result<(), EmeError> {
        self.skip_ws();
        if self.bytes.get(self.pos).copied() == Some(ch) {
            self.pos += 1;
            Ok(())
        } else {
            Err(EmeError::InvalidLicenseJson("unexpected JSON token"))
        }
    }

    fn parse_string(&mut self) -> Result<String, EmeError> {
        self.expect(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                if self.pos >= self.bytes.len() {
                    return Err(EmeError::InvalidLicenseJson("unterminated string escape"));
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    _ => return Err(EmeError::InvalidLicenseJson("unsupported escape sequence")),
                }
            } else if b < 0x20 {
                return Err(EmeError::InvalidLicenseJson("control char in JSON string"));
            } else {
                out.push(b as char);
            }
        }
        Err(EmeError::InvalidLicenseJson("unterminated JSON string"))
    }

    fn skip_value(&mut self) -> Result<(), EmeError> {
        match self.peek() {
            Some(b'"') => {
                let _ = self.parse_string()?;
                Ok(())
            }
            Some(b'{') => {
                self.pos += 1;
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    let _ = self.parse_string()?;
                    self.expect(b':')?;
                    self.skip_value()?;
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err(EmeError::InvalidLicenseJson("malformed object")),
                    }
                }
            }
            Some(b'[') => {
                self.pos += 1;
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_value()?;
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err(EmeError::InvalidLicenseJson("malformed array")),
                    }
                }
            }
            Some(b't') if self.bytes[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(())
            }
            Some(b'f') if self.bytes[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(())
            }
            Some(b'n') if self.bytes[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Ok(())
            }
            Some(b'-' | b'0'..=b'9') => {
                while self.pos < self.bytes.len()
                    && matches!(
                        self.bytes[self.pos],
                        b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
                    )
                {
                    self.pos += 1;
                }
                Ok(())
            }
            _ => Err(EmeError::InvalidLicenseJson("unexpected JSON value")),
        }
    }
}

/// Parses a W3C EME ClearKey JSON license:
/// `{"keys":[{"kty":"oct","kid":"<b64url>","k":"<b64url>"}]}`.
pub fn parse_clearkey_license(json: &[u8]) -> Result<Vec<([u8; 16], [u8; 16])>, EmeError> {
    let mut cur = JsonCursor::new(json);
    cur.expect(b'{')?;
    let mut pairs: Option<Vec<([u8; 16], [u8; 16])>> = None;
    if cur.peek() != Some(b'}') {
        loop {
            let field = cur.parse_string()?;
            cur.expect(b':')?;
            if field == "keys" {
                cur.expect(b'[')?;
                let mut list = Vec::new();
                if cur.peek() != Some(b']') {
                    loop {
                        cur.expect(b'{')?;
                        let (mut kty, mut kid, mut key) = (None, None, None);
                        if cur.peek() != Some(b'}') {
                            loop {
                                let k = cur.parse_string()?;
                                cur.expect(b':')?;
                                match k.as_str() {
                                    "kty" => kty = Some(cur.parse_string()?),
                                    "kid" => kid = Some(cur.parse_string()?),
                                    "k" => key = Some(cur.parse_string()?),
                                    _ => cur.skip_value()?,
                                }
                                match cur.peek() {
                                    Some(b',') => cur.pos += 1,
                                    Some(b'}') => break,
                                    _ => return Err(EmeError::InvalidLicenseJson("malformed JWK entry")),
                                }
                            }
                        }
                        cur.expect(b'}')?;
                        if kty.as_deref() != Some("oct") {
                            return Err(EmeError::InvalidLicenseJson("JWK kty must be 'oct'"));
                        }
                        let kid_b = decode_base64url_16(kid.as_deref().ok_or(EmeError::InvalidLicenseJson("missing kid"))?)?;
                        let key_b = decode_base64url_16(key.as_deref().ok_or(EmeError::InvalidLicenseJson("missing k"))?)?;
                        list.push((kid_b, key_b));
                        match cur.peek() {
                            Some(b',') => cur.pos += 1,
                            Some(b']') => break,
                            _ => return Err(EmeError::InvalidLicenseJson("malformed keys array")),
                        }
                    }
                }
                cur.expect(b']')?;
                pairs = Some(list);
            } else {
                cur.skip_value()?;
            }
            match cur.peek() {
                Some(b',') => cur.pos += 1,
                Some(b'}') => break,
                _ => return Err(EmeError::InvalidLicenseJson("malformed root object")),
            }
        }
    }
    cur.expect(b'}')?;
    cur.skip_ws();
    if cur.pos != cur.bytes.len() { return Err(EmeError::InvalidLicenseJson("trailing bytes after JSON")); }
    let result = pairs.ok_or(EmeError::InvalidLicenseJson("missing 'keys' array"))?;
    if result.is_empty() { return Err(EmeError::InvalidLicenseJson("empty 'keys' array")); }
    Ok(result)
}

/// Parses a ClearKey `"keyids"` initData JSON (`{"kids":["<b64url>", ...]}`).
fn parse_keyids_init_data(json: &[u8]) -> Result<Vec<[u8; 16]>, EmeError> {
    let mut cur = JsonCursor::new(json);
    cur.expect(b'{')?;
    let mut kids: Option<Vec<[u8; 16]>> = None;
    if cur.peek() != Some(b'}') {
        loop {
            let field = cur.parse_string()?;
            cur.expect(b':')?;
            if field == "kids" {
                cur.expect(b'[')?;
                let mut list = Vec::new();
                if cur.peek() != Some(b']') {
                    loop {
                        let s = cur.parse_string()?;
                        list.push(decode_base64url_16(&s)?);
                        match cur.peek() {
                            Some(b',') => cur.pos += 1,
                            Some(b']') => break,
                            _ => return Err(EmeError::InvalidLicenseJson("malformed kids array")),
                        }
                    }
                }
                cur.expect(b']')?;
                kids = Some(list);
            } else {
                cur.skip_value()?;
            }
            match cur.peek() {
                Some(b',') => cur.pos += 1,
                Some(b'}') => break,
                _ => return Err(EmeError::InvalidLicenseJson("malformed keyids object")),
            }
        }
    }
    cur.expect(b'}')?;
    let list = kids.ok_or(EmeError::InvalidLicenseJson("missing 'kids' field"))?;
    if list.is_empty() {
        return Err(EmeError::InvalidLicenseJson("empty 'kids' field"));
    }
    Ok(list)
}

// ----------------------------------------------------------------------------
// Pure-Rust FIPS-197 AES-128 & AES-128-CTR (`cenc`)
// ----------------------------------------------------------------------------

/// FIPS-197 Rijndael forward S-Box.
const AES_SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

/// FIPS-197 AES-128 round constants (rounds 1..=10).
const AES_RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

/// Pure-Rust FIPS-197 AES-128 block cipher (encryption path for CTR mode).
#[derive(Clone, Copy, Debug)]
pub struct Aes128 {
    round_keys: [[u8; 16]; 11],
}

impl Aes128 {
    /// Expands a 128-bit key into 11 round keys per FIPS-197 §5.2.
    pub fn new(key: &[u8; 16]) -> Self {
        let mut w = [[0u8; 4]; 44];
        for i in 0..4 {
            w[i] = [key[4 * i], key[4 * i + 1], key[4 * i + 2], key[4 * i + 3]];
        }
        for i in 4..44 {
            let mut temp = w[i - 1];
            if i % 4 == 0 {
                // RotWord + SubWord + Rcon
                temp = [
                    AES_SBOX[temp[1] as usize] ^ AES_RCON[(i / 4) - 1],
                    AES_SBOX[temp[2] as usize],
                    AES_SBOX[temp[3] as usize],
                    AES_SBOX[temp[0] as usize],
                ];
            }
            w[i] = [
                w[i - 4][0] ^ temp[0],
                w[i - 4][1] ^ temp[1],
                w[i - 4][2] ^ temp[2],
                w[i - 4][3] ^ temp[3],
            ];
        }

        let mut round_keys = [[0u8; 16]; 11];
        for r in 0..11 {
            for c in 0..4 {
                round_keys[r][4 * c] = w[4 * r + c][0];
                round_keys[r][4 * c + 1] = w[4 * r + c][1];
                round_keys[r][4 * c + 2] = w[4 * r + c][2];
                round_keys[r][4 * c + 3] = w[4 * r + c][3];
            }
        }
        Self { round_keys }
    }

    #[inline]
    fn xtime(x: u8) -> u8 {
        (x << 1) ^ (if (x & 0x80) != 0 { 0x1b } else { 0x00 })
    }

    /// Encrypts a single 16-byte block using FIPS-197 AES-128.
    pub fn encrypt_block(&self, block: [u8; 16]) -> [u8; 16] {
        let mut s = block;
        // Initial AddRoundKey
        for i in 0..16 {
            s[i] ^= self.round_keys[0][i];
        }

        for round in 1..=10 {
            // SubBytes
            for byte in &mut s {
                *byte = AES_SBOX[*byte as usize];
            }
            // ShiftRows (column-major layout: index = col*4 + row)
            let t = s[1];
            s[1] = s[5];
            s[5] = s[9];
            s[9] = s[13];
            s[13] = t;

            s.swap(2, 10);
            s.swap(6, 14);

            let t = s[15];
            s[15] = s[11];
            s[11] = s[7];
            s[7] = s[3];
            s[3] = t;

            // MixColumns (omitted in final round 10)
            if round < 10 {
                for c in 0..4 {
                    let i = c * 4;
                    let a0 = s[i];
                    let a1 = s[i + 1];
                    let a2 = s[i + 2];
                    let a3 = s[i + 3];
                    let xor_all = a0 ^ a1 ^ a2 ^ a3;
                    s[i] = a0 ^ xor_all ^ Self::xtime(a0 ^ a1);
                    s[i + 1] = a1 ^ xor_all ^ Self::xtime(a1 ^ a2);
                    s[i + 2] = a2 ^ xor_all ^ Self::xtime(a2 ^ a3);
                    s[i + 3] = a3 ^ xor_all ^ Self::xtime(a3 ^ a0);
                }
            }

            // AddRoundKey
            for i in 0..16 {
                s[i] ^= self.round_keys[round][i];
            }
        }
        s
    }
}

/// Increments the lower 64-bit big-endian counter of a 16-byte `cenc` counter block
/// (ISO/IEC 23001-7 §9.2).
#[inline]
fn increment_cenc_counter64(ctr: &mut [u8; 16]) {
    let mut lo = u64::from_be_bytes([
        ctr[8], ctr[9], ctr[10], ctr[11], ctr[12], ctr[13], ctr[14], ctr[15],
    ]);
    lo = lo.wrapping_add(1);
    ctr[8..16].copy_from_slice(&lo.to_be_bytes());
}

/// Increments the full 128-bit big-endian counter block (NIST SP 800-38A §B.1).
#[inline]
fn increment_ctr_128(ctr: &mut [u8; 16]) {
    let v = u128::from_be_bytes(*ctr).wrapping_add(1);
    *ctr = v.to_be_bytes();
}

/// Applies FIPS-197 / NIST SP 800-38A AES-128-CTR in-place (encrypt and decrypt are identical).
pub fn aes128_ctr_apply(key: &[u8; 16], initial_counter: [u8; 16], data: &mut [u8]) {
    let cipher = Aes128::new(key);
    let mut counter = initial_counter;
    let mut offset = 0usize;
    while offset < data.len() {
        let keystream = cipher.encrypt_block(counter);
        increment_ctr_128(&mut counter);
        let chunk_len = (data.len() - offset).min(16);
        for i in 0..chunk_len {
            data[offset + i] ^= keystream[i];
        }
        offset += chunk_len;
    }
}

/// ISO BMFF `cenc` subsample encryption range (clear bytes followed by encrypted bytes).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CencSubsample {
    /// Leading unencrypted (clear) bytes (e.g., NAL/OBU header).
    pub clear_bytes: u32,
    /// Trailing AES-128-CTR encrypted bytes.
    pub encrypted_bytes: u32,
}

/// Normalizes an 8-byte or 16-byte `cenc` IV into a 16-byte initial counter block.
fn normalize_cenc_iv(iv: &[u8]) -> Result<[u8; 16], EmeError> {
    let mut block = [0u8; 16];
    match iv.len() {
        8 => {
            block[0..8].copy_from_slice(iv);
            Ok(block)
        }
        16 => {
            block.copy_from_slice(iv);
            Ok(block)
        }
        other => Err(EmeError::InvalidIvLength(other)),
    }
}

/// Applies ISO/IEC 23001-7 `cenc` AES-128-CTR subsample encryption/decryption in-place.
///
/// - Clear spans are preserved verbatim without advancing the AES-CTR keystream.
/// - Encrypted spans consume a continuous byte-granular AES-128-CTR keystream across
///   all subsamples in the sample (per ISO/IEC 23001-7 §9.4.2).
/// - If `subsamples` is empty, the entire `sample` is processed as encrypted.
pub fn cenc_ctr_apply_subsamples(
    key: &[u8; 16],
    iv: &[u8],
    subsamples: &[CencSubsample],
    sample: &mut [u8],
) -> Result<(), EmeError> {
    let mut counter = normalize_cenc_iv(iv)?;
    let cipher = Aes128::new(key);

    if subsamples.is_empty() {
        let mut offset = 0usize;
        while offset < sample.len() {
            let ks = cipher.encrypt_block(counter);
            increment_cenc_counter64(&mut counter);
            let n = (sample.len() - offset).min(16);
            for i in 0..n {
                sample[offset + i] ^= ks[i];
            }
            offset += n;
        }
        return Ok(());
    }

    // Validate exact total length before mutating sample.
    let mut total: usize = 0;
    for sub in subsamples {
        total = total
            .checked_add(sub.clear_bytes as usize)
            .and_then(|t| t.checked_add(sub.encrypted_bytes as usize))
            .ok_or(EmeError::InvalidSubsampleLayout)?;
    }
    if total != sample.len() {
        return Err(EmeError::InvalidSubsampleLayout);
    }

    let mut pos = 0usize;
    let mut ks_block = [0u8; 16];
    let mut ks_used = 16usize; // forces first block generation on demand

    for sub in subsamples {
        pos += sub.clear_bytes as usize;
        let enc_end = pos + (sub.encrypted_bytes as usize);
        while pos < enc_end {
            if ks_used == 16 {
                ks_block = cipher.encrypt_block(counter);
                increment_cenc_counter64(&mut counter);
                ks_used = 0;
            }
            let take = (enc_end - pos).min(16 - ks_used);
            for i in 0..take {
                sample[pos + i] ^= ks_block[ks_used + i];
            }
            pos += take;
            ks_used += take;
        }
    }
    Ok(())
}

/// W3C EME `MediaKeySystemAccess` negotiated for ClearKey (`org.w3.clearkey`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaKeySystemAccess {
    key_system: String,
    init_data_types: Vec<String>,
    video_codecs: Vec<String>,
}

impl MediaKeySystemAccess {
    /// Negotiates W3C EME key system access (`navigator.requestMediaKeySystemAccess`).
    pub fn request(
        key_system: &str,
        init_data_types: &[&str],
        video_codecs: &[&str],
    ) -> Result<Self, EmeError> {
        if key_system != CLEARKEY_KEY_SYSTEM {
            return Err(EmeError::UnsupportedKeySystem);
        }
        let mut accepted_init = Vec::new();
        for &idt in init_data_types {
            if idt == "cenc" || idt == "keyids" {
                accepted_init.push(idt.to_string());
            }
        }
        if accepted_init.is_empty() {
            return Err(EmeError::UnsupportedConfiguration(
                "no supported initDataType (expected 'cenc' or 'keyids')",
            ));
        }

        let mut accepted_codecs = Vec::new();
        for &codec in video_codecs {
            let ok = codec.starts_with("av01.")
                || codec.starts_with("avc1.")
                || codec.starts_with("hvc1.")
                || codec.starts_with("hev1.")
                || codec.starts_with("vp09.");
            if ok {
                accepted_codecs.push(codec.to_string());
            }
        }
        if accepted_codecs.is_empty() {
            return Err(EmeError::UnsupportedConfiguration(
                "no supported video codec",
            ));
        }

        Ok(Self {
            key_system: key_system.to_string(),
            init_data_types: accepted_init,
            video_codecs: accepted_codecs,
        })
    }

    /// Returns the negotiated key system identifier.
    #[inline] pub fn key_system(&self) -> &str { &self.key_system }
    /// Returns accepted init data types.
    #[inline] pub fn init_data_types(&self) -> &[String] { &self.init_data_types }
    /// Returns accepted video codecs.
    #[inline] pub fn video_codecs(&self) -> &[String] { &self.video_codecs }

    /// Creates a [`MediaKeys`] instance bound to this key system.
    pub fn create_media_keys(&self) -> MediaKeys {
        MediaKeys { key_system: self.key_system.clone(), next_session_num: 1, keys: BTreeMap::new() }
    }
}

/// W3C EME `MediaKeySession` holding parsed `kid -> 128-bit AES key` bindings.
#[derive(Clone, Debug)]
pub struct MediaKeySession {
    session_id: String,
    session_type: MediaKeySessionType,
    requested_kids: Vec<[u8; 16]>,
    keys: BTreeMap<[u8; 16], [u8; 16]>,
    closed: bool,
}

impl MediaKeySession {
    /// Returns the unique session identifier.
    #[inline] pub fn session_id(&self) -> &str { &self.session_id }
    /// Returns the session type.
    #[inline] pub const fn session_type(&self) -> MediaKeySessionType { self.session_type }
    /// Returns the KIDs extracted during [`Self::generate_request`].
    #[inline] pub fn requested_kids(&self) -> &[[u8; 16]] { &self.requested_kids }
    /// Returns the number of usable keys loaded into this session.
    #[inline] pub fn key_count(&self) -> usize { self.keys.len() }
    /// Looks up a 128-bit content key by `kid`.
    #[inline] pub fn lookup_key(&self, kid: &[u8; 16]) -> Option<&[u8; 16]> { self.keys.get(kid) }

    /// Parses `"cenc"` PSSH or `"keyids"` initData and emits a ClearKey JSON license request.
    pub fn generate_request(
        &mut self,
        init_data_type: &str,
        init_data: &[u8],
    ) -> Result<Vec<u8>, EmeError> {
        if self.closed {
            return Err(EmeError::SessionClosed);
        }
        let kids = match init_data_type {
            "cenc" => {
                let pssh = parse_pssh_box(init_data)?;
                if pssh.key_ids.is_empty() {
                    return Err(EmeError::InvalidPsshBox(
                        "cenc PSSH v1 box contained no key IDs",
                    ));
                }
                pssh.key_ids
            }
            "keyids" => parse_keyids_init_data(init_data)?,
            _ => {
                return Err(EmeError::UnsupportedConfiguration(
                    "unsupported initDataType in generate_request",
                ))
            }
        };
        self.requested_kids = kids;

        let mut req = String::from("{\"kids\":[");
        for (i, kid) in self.requested_kids.iter().enumerate() {
            if i > 0 {
                req.push(',');
            }
            req.push('"');
            req.push_str(&encode_base64url(kid));
            req.push('"');
        }
        req.push_str("],\"type\":\"");
        match self.session_type {
            MediaKeySessionType::Temporary => req.push_str("temporary"),
            MediaKeySessionType::PersistentLicense => req.push_str("persistent-license"),
        }
        req.push_str("\"}");
        Ok(req.into_bytes())
    }

    /// Parses a ClearKey JSON license response and binds all `(kid -> 128-bit key)` pairs.
    pub fn update(&mut self, license_json: &[u8]) -> Result<usize, EmeError> {
        if self.closed {
            return Err(EmeError::SessionClosed);
        }
        let pairs = parse_clearkey_license(license_json)?;
        let count = pairs.len();
        for (kid, key) in pairs {
            self.keys.insert(kid, key);
        }
        Ok(count)
    }

    /// Decrypts (or encrypts) a `cenc` sample in-place using the key bound to `kid`.
    pub fn decrypt_cenc_sample(
        &self,
        kid: &[u8; 16],
        iv: &[u8],
        subsamples: &[CencSubsample],
        sample: &mut [u8],
    ) -> Result<(), EmeError> {
        if self.closed {
            return Err(EmeError::SessionClosed);
        }
        let key = self.keys.get(kid).ok_or(EmeError::UnknownKeyId(*kid))?;
        cenc_ctr_apply_subsamples(key, iv, subsamples, sample)
    }

    /// Closes the session and wipes loaded keys.
    pub fn close(&mut self) {
        self.closed = true;
        self.keys.clear();
    }
}

/// W3C EME `MediaKeys` CDM instance attached to a media element / decoder pipeline.
#[derive(Clone, Debug)]
pub struct MediaKeys {
    key_system: String,
    next_session_num: u64,
    keys: BTreeMap<[u8; 16], [u8; 16]>,
}

impl MediaKeys {
    /// Returns the key system name.
    #[inline]
    pub fn key_system(&self) -> &str {
        &self.key_system
    }

    /// Creates a new [`MediaKeySession`].
    pub fn create_session(&mut self, session_type: MediaKeySessionType) -> MediaKeySession {
        let num = self.next_session_num;
        self.next_session_num = self.next_session_num.saturating_add(1);
        let mut session_id = String::from("ck-session-");
        push_u64_decimal(&mut session_id, num);
        MediaKeySession {
            session_id,
            session_type,
            requested_kids: Vec::new(),
            keys: BTreeMap::new(),
            closed: false,
        }
    }

    /// Imports all usable keys from an updated [`MediaKeySession`] into the CDM key table.
    pub fn attach_session_keys(&mut self, session: &MediaKeySession) -> usize {
        let mut added = 0;
        for (&kid, &key) in &session.keys {
            self.keys.insert(kid, key);
            added += 1;
        }
        added
    }

    /// Decrypts a `cenc` video sample in-place using the CDM key table.
    ///
    /// Returns [`EmeError::UnknownKeyId`] if `kid` is not bound.
    pub fn decrypt_cenc_sample(
        &self,
        kid: &[u8; 16],
        iv: &[u8],
        subsamples: &[CencSubsample],
        sample: &mut [u8],
    ) -> Result<(), EmeError> {
        let key = self.keys.get(kid).ok_or(EmeError::UnknownKeyId(*kid))?;
        cenc_ctr_apply_subsamples(key, iv, subsamples, sample)
    }
}

fn push_u64_decimal(out: &mut String, mut n: u64) {
    if n == 0 {
        out.push('0');
        return;
    }
    let mut digits = [0u8; 20];
    let mut len = 0usize;
    while n > 0 {
        digits[len] = b'0' + (n % 10) as u8;
        n /= 10;
        len += 1;
    }
    while len > 0 {
        len -= 1;
        out.push(digits[len] as char);
    }
}

// ============================================================================
// 4. Zero-Copy `VideoFrame` & Qupid `SXCH` Cinema Offload Descriptor
// ============================================================================

/// Native pixel plane layout for zero-copy GPU / display / Qupid handoff.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum PixelPlaneLayout {
    /// 8-bit 4:2:0 semi-planar Y + interleaved UV (2 planes).
    Nv12 = 1,
    /// 10-bit HDR10 4:2:0 semi-planar Y + interleaved UV in 16-bit LE words (2 planes).
    P010Hdr10 = 2,
    /// 8-bit 4:2:0 planar Y + U + V (3 planes).
    I420 = 3,
    /// 8-bit packed RGBA8888 (1 plane).
    Rgba8 = 4,
}

impl PixelPlaneLayout {
    /// Returns the required number of memory planes for this layout.
    #[inline]
    pub const fn plane_count(self) -> usize {
        match self {
            Self::Rgba8 => 1,
            Self::Nv12 | Self::P010Hdr10 => 2,
            Self::I420 => 3,
        }
    }

    /// Returns whether this layout uses 4:2:0 chroma subsampling (requires even dimensions).
    #[inline]
    pub const fn is_subsampled_420(self) -> bool {
        matches!(self, Self::Nv12 | Self::P010Hdr10 | Self::I420)
    }

    /// Converts a wire byte back into [`PixelPlaneLayout`].
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Nv12),
            2 => Some(Self::P010Hdr10),
            3 => Some(Self::I420),
            4 => Some(Self::Rgba8),
            _ => None,
        }
    }
}

/// Color primaries / EOTF space for decoded video frames.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ColorPrimaries {
    /// Standard Dynamic Range Rec. 709.
    Bt709 = 1,
    /// High Dynamic Range Rec. 2020 with SMPTE ST 2084 PQ EOTF.
    Bt2020Pq = 2,
}

impl ColorPrimaries {
    /// Converts a wire byte back into [`ColorPrimaries`].
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Bt709),
            2 => Some(Self::Bt2020Pq),
            _ => None,
        }
    }
}

/// Static HDR10 mastering display & content light level metadata (SMPTE ST 2086 / CTA-861.3).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Hdr10Metadata {
    /// Maximum mastering display luminance in nits (e.g. `1000` or `4000`).
    pub max_luminance_nits: u16,
    /// Minimum mastering display luminance in 0.0001 nits (e.g. `50` = 0.005 nits).
    pub min_luminance_ten_thousandths: u16,
    /// Maximum Content Light Level (`MaxCLL`) in nits.
    pub max_cll_nits: u16,
    /// Maximum Frame-Average Light Level (`MaxFALL`) in nits.
    pub max_fall_nits: u16,
}

impl Hdr10Metadata {
    /// Standard 1000-nit HDR10 mastering preset.
    pub const fn standard_1000_nit() -> Self {
        Self {
            max_luminance_nits: 1000,
            min_luminance_ten_thousandths: 50,
            max_cll_nits: 1000,
            max_fall_nits: 400,
        }
    }
}

/// Memory plane offset and stride descriptor for zero-copy upload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlaneDescriptor {
    /// Byte offset from the start of the DMA-BUF / shared memory region.
    pub offset_bytes: u64,
    /// Row stride in bytes (must be `>= min_row_bytes`).
    pub stride_bytes: u32,
    /// Number of scanlines in this plane.
    pub height_lines: u32,
}

impl PlaneDescriptor {
    /// Total byte span of this plane (`stride_bytes * height_lines`), checked for overflow.
    #[inline]
    pub fn byte_len(&self) -> Option<u64> {
        (self.stride_bytes as u64).checked_mul(self.height_lines as u64)
    }

    /// Exclusive end byte offset (`offset_bytes + byte_len()`), checked for overflow.
    #[inline]
    pub fn end_offset(&self) -> Option<u64> {
        self.offset_bytes.checked_add(self.byte_len()?)
    }
}

/// Underlying zero-copy memory backing handle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BufferHandle {
    /// Linux/SexOS DMA-BUF handle token + DRM format modifier.
    DmaBuf {
        /// Opaque DMA-BUF handle/capability token.
        handle_id: u64,
        /// Format modifier (0 = linear).
        modifier: u64,
    },
    /// Shared-memory region identifier with explicit total capacity in bytes.
    SharedMemory {
        /// Opaque shared-memory region token.
        region_id: u64,
        /// Total mapped size in bytes.
        total_bytes: u64,
    },
}

/// Errors returned when validating [`ZeroCopyVideoFrame`] or [`QupidSxchDescriptor`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameLayoutError {
    /// Frame width or height is zero or exceeds [`MAX_VIDEO_DIMENSION`].
    InvalidDimensions { width: u32, height: u32 },
    /// 4:2:0 subsampled format requires even width and height.
    OddDimensionFor420 { width: u32, height: u32 },
    /// Number of supplied planes does not match [`PixelPlaneLayout::plane_count`].
    PlaneCountMismatch { expected: usize, actual: usize },
    /// Plane stride is smaller than the minimum row width in bytes.
    StrideTooSmall {
        plane_index: usize,
        stride: u32,
        min_required: u32,
    },
    /// Plane height does not match expected plane scanlines.
    PlaneHeightMismatch {
        plane_index: usize,
        actual: u32,
        expected: u32,
    },
    /// Plane byte offset/length overflowed `u64`.
    PlaneRangeOverflow(usize),
    /// Two planes overlap in memory.
    OverlappingPlanes { plane_a: usize, plane_b: usize },
    /// A plane extends past the shared-memory buffer capacity.
    ExceedsBufferCapacity { required_end: u64, capacity: u64 },
    /// Malformed `SXCH` wire descriptor.
    InvalidSxchDescriptor(&'static str),
}

impl fmt::Display for FrameLayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions { width, height } => write!(f, "invalid dimensions {}x{}", width, height),
            Self::OddDimensionFor420 { width, height } => write!(f, "odd 4:2:0 dimensions {}x{}", width, height),
            Self::PlaneCountMismatch { expected, actual } => write!(f, "plane count expected {} got {}", expected, actual),
            Self::StrideTooSmall { plane_index, stride, min_required } => write!(f, "plane {} stride {} < {}", plane_index, stride, min_required),
            Self::PlaneHeightMismatch { plane_index, actual, expected } => write!(f, "plane {} height {} != {}", plane_index, actual, expected),
            Self::PlaneRangeOverflow(idx) => write!(f, "plane {} range overflow", idx),
            Self::OverlappingPlanes { plane_a, plane_b } => write!(f, "planes {} and {} overlap", plane_a, plane_b),
            Self::ExceedsBufferCapacity { required_end, capacity } => write!(f, "end {} > capacity {}", required_end, capacity),
            Self::InvalidSxchDescriptor(m) => write!(f, "invalid SXCH: {}", m),
        }
    }
}

/// Returns `(min_row_bytes, expected_height_lines)` for each plane of `layout`.
fn expected_plane_geometry(
    layout: PixelPlaneLayout,
    width: u32,
    height: u32,
    plane_index: usize,
) -> Option<(u32, u32)> {
    match (layout, plane_index) {
        (PixelPlaneLayout::Rgba8, 0) => Some((width.checked_mul(4)?, height)),
        (PixelPlaneLayout::Nv12, 0) => Some((width, height)),
        (PixelPlaneLayout::Nv12, 1) => Some((width, height / 2)),
        (PixelPlaneLayout::P010Hdr10, 0) => Some((width.checked_mul(2)?, height)),
        (PixelPlaneLayout::P010Hdr10, 1) => Some((width.checked_mul(2)?, height / 2)),
        (PixelPlaneLayout::I420, 0) => Some((width, height)),
        (PixelPlaneLayout::I420, 1) | (PixelPlaneLayout::I420, 2) => Some((width / 2, height / 2)),
        _ => None,
    }
}

/// Validated zero-copy video frame descriptor for `sex-gl` / `sexdisplay` / Qupid offload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ZeroCopyVideoFrame {
    /// Coded width in pixels.
    pub width: u32,
    /// Coded height in pixels.
    pub height: u32,
    /// Presentation timestamp in microseconds.
    pub pts_us: i64,
    /// Decode timestamp in microseconds.
    pub dts_us: i64,
    /// Frame display duration in microseconds.
    pub duration_us: u32,
    /// Native pixel plane layout.
    pub layout: PixelPlaneLayout,
    /// Color primaries / EOTF.
    pub color_primaries: ColorPrimaries,
    /// Optional static HDR10 mastering metadata.
    pub hdr10: Option<Hdr10Metadata>,
    /// Underlying zero-copy buffer handle.
    pub handle: BufferHandle,
    /// Validated plane descriptors (slots `0..plane_count` are `Some`).
    planes: [Option<PlaneDescriptor>; 3],
    plane_count: u8,
}

impl ZeroCopyVideoFrame {
    /// Constructs and rigorously validates a [`ZeroCopyVideoFrame`].
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        width: u32, height: u32, pts_us: i64, dts_us: i64, duration_us: u32,
        layout: PixelPlaneLayout, color_primaries: ColorPrimaries,
        hdr10: Option<Hdr10Metadata>, handle: BufferHandle, planes: &[PlaneDescriptor],
    ) -> Result<Self, FrameLayoutError> {
        if width == 0 || height == 0 || width > MAX_VIDEO_DIMENSION || height > MAX_VIDEO_DIMENSION {
            return Err(FrameLayoutError::InvalidDimensions { width, height });
        }
        if layout.is_subsampled_420() && ((width & 1) != 0 || (height & 1) != 0) {
            return Err(FrameLayoutError::OddDimensionFor420 { width, height });
        }
        let expected_planes = layout.plane_count();
        if planes.len() != expected_planes {
            return Err(FrameLayoutError::PlaneCountMismatch { expected: expected_planes, actual: planes.len() });
        }
        let mut stored = [None; 3];
        let mut ranges = [(0u64, 0u64); 3];
        for (idx, &plane) in planes.iter().enumerate() {
            let (min_row, exp_h) = expected_plane_geometry(layout, width, height, idx)
                .ok_or(FrameLayoutError::PlaneRangeOverflow(idx))?;
            if plane.stride_bytes < min_row {
                return Err(FrameLayoutError::StrideTooSmall { plane_index: idx, stride: plane.stride_bytes, min_required: min_row });
            }
            if plane.height_lines != exp_h {
                return Err(FrameLayoutError::PlaneHeightMismatch { plane_index: idx, actual: plane.height_lines, expected: exp_h });
            }
            let end = plane.end_offset().ok_or(FrameLayoutError::PlaneRangeOverflow(idx))?;
            if let BufferHandle::SharedMemory { total_bytes, .. } = handle {
                if end > total_bytes {
                    return Err(FrameLayoutError::ExceedsBufferCapacity { required_end: end, capacity: total_bytes });
                }
            }
            ranges[idx] = (plane.offset_bytes, end);
            stored[idx] = Some(plane);
        }
        for a in 0..expected_planes {
            for b in (a + 1)..expected_planes {
                if ranges[a].0 < ranges[b].1 && ranges[b].0 < ranges[a].1 {
                    return Err(FrameLayoutError::OverlappingPlanes { plane_a: a, plane_b: b });
                }
            }
        }
        Ok(Self {
            width, height, pts_us, dts_us, duration_us, layout, color_primaries, hdr10, handle,
            planes: stored, plane_count: expected_planes as u8,
        })
    }

    /// Returns the number of active planes (`1..=3`).
    #[inline]
    pub const fn plane_count(&self) -> usize {
        self.plane_count as usize
    }

    /// Returns the plane descriptor at `index`.
    #[inline]
    pub const fn plane(&self, index: usize) -> Option<PlaneDescriptor> {
        if index < 3 {
            self.planes[index]
        } else {
            None
        }
    }

    /// Computes total required byte footprint across all planes (maximum end offset).
    pub fn total_footprint_bytes(&self) -> u64 {
        let mut max_end = 0u64;
        for i in 0..self.plane_count() {
            if let Some(p) = self.planes[i] {
                if let Some(end) = p.end_offset() {
                    if end > max_end {
                        max_end = end;
                    }
                }
            }
        }
        max_end
    }

    /// Builds a Qupid `SXCH` cinema offload descriptor for zero-copy IPC handoff.
    pub fn to_qupid_sxch_descriptor(&self) -> QupidSxchDescriptor {
        let mut flags = 0u16;
        if self.hdr10.is_some() || self.color_primaries == ColorPrimaries::Bt2020Pq { flags |= QupidSxchDescriptor::FLAG_HDR10; }
        if matches!(self.handle, BufferHandle::DmaBuf { .. }) { flags |= QupidSxchDescriptor::FLAG_DMABUF; }
        if self.width >= 3840 && self.height >= 2160 { flags |= QupidSxchDescriptor::FLAG_UHD_4K; }

        let (handle_token, modifier_or_size) = match self.handle {
            BufferHandle::DmaBuf { handle_id, modifier } => (handle_id, modifier),
            BufferHandle::SharedMemory { region_id, total_bytes } => (region_id, total_bytes),
        };
        let (mut plane_offsets, mut plane_strides) = ([0u64; 3], [0u32; 3]);
        for i in 0..self.plane_count() {
            if let Some(p) = self.planes[i] {
                plane_offsets[i] = p.offset_bytes;
                plane_strides[i] = p.stride_bytes;
            }
        }
        QupidSxchDescriptor {
            magic: QUPID_SXCH_MAGIC, version: QUPID_SXCH_VERSION, flags,
            width: self.width, height: self.height, pts_us: self.pts_us,
            layout: self.layout, color_primaries: self.color_primaries,
            hdr10: self.hdr10.unwrap_or(Hdr10Metadata {
                max_luminance_nits: 0, min_luminance_ten_thousandths: 0,
                max_cll_nits: 0, max_fall_nits: 0,
            }),
            handle_token, modifier_or_size, plane_offsets, plane_strides,
        }
    }
}

/// Fixed-size 96-byte Qupid `SXCH` cinema offload IPC descriptor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QupidSxchDescriptor {
    /// Magic bytes (`b"SXCH"`).
    pub magic: [u8; 4],
    /// Descriptor format version (`1`).
    pub version: u16,
    /// Bitflags (`FLAG_HDR10`, `FLAG_DMABUF`, `FLAG_UHD_4K`).
    pub flags: u16,
    /// Coded width in pixels.
    pub width: u32,
    /// Coded height in pixels.
    pub height: u32,
    /// Presentation timestamp in microseconds.
    pub pts_us: i64,
    /// Native pixel plane layout.
    pub layout: PixelPlaneLayout,
    /// Color primaries / EOTF.
    pub color_primaries: ColorPrimaries,
    /// Static HDR10 metadata (zeroed for SDR).
    pub hdr10: Hdr10Metadata,
    /// DMA-BUF handle token or shared-memory region ID.
    pub handle_token: u64,
    /// DRM modifier (for DMA-BUF) or total buffer capacity in bytes (for SHM).
    pub modifier_or_size: u64,
    /// Byte offsets for up to 3 planes.
    pub plane_offsets: [u64; 3],
    /// Row strides in bytes for up to 3 planes.
    pub plane_strides: [u32; 3],
}

impl QupidSxchDescriptor {
    /// Flag bit: frame carries HDR10 / BT.2020 PQ content.
    pub const FLAG_HDR10: u16 = 1 << 0;
    /// Flag bit: backing handle is a DMA-BUF (clear = shared memory).
    pub const FLAG_DMABUF: u16 = 1 << 1;
    /// Flag bit: frame is 4K UHD (`>= 3840x2160`).
    pub const FLAG_UHD_4K: u16 = 1 << 2;

    /// Serializes this descriptor into a deterministic 96-byte little-endian wire packet.
    pub fn encode_bytes(&self) -> [u8; QUPID_SXCH_WIRE_BYTES] {
        let mut b = [0u8; QUPID_SXCH_WIRE_BYTES];
        b[0..4].copy_from_slice(&self.magic);
        b[4..6].copy_from_slice(&self.version.to_le_bytes());
        b[6..8].copy_from_slice(&self.flags.to_le_bytes());
        b[8..12].copy_from_slice(&self.width.to_le_bytes());
        b[12..16].copy_from_slice(&self.height.to_le_bytes());
        b[16..24].copy_from_slice(&self.pts_us.to_le_bytes());
        b[24] = self.layout as u8;
        b[25] = self.color_primaries as u8;
        // b[26..28] reserved zero
        b[28..30].copy_from_slice(&self.hdr10.max_luminance_nits.to_le_bytes());
        b[30..32].copy_from_slice(&self.hdr10.min_luminance_ten_thousandths.to_le_bytes());
        b[32..34].copy_from_slice(&self.hdr10.max_cll_nits.to_le_bytes());
        b[34..36].copy_from_slice(&self.hdr10.max_fall_nits.to_le_bytes());
        // b[36..40] reserved zero (8-byte alignment for u64 fields)
        b[40..48].copy_from_slice(&self.handle_token.to_le_bytes());
        b[48..56].copy_from_slice(&self.modifier_or_size.to_le_bytes());
        b[56..64].copy_from_slice(&self.plane_offsets[0].to_le_bytes());
        b[64..72].copy_from_slice(&self.plane_offsets[1].to_le_bytes());
        b[72..80].copy_from_slice(&self.plane_offsets[2].to_le_bytes());
        b[80..84].copy_from_slice(&self.plane_strides[0].to_le_bytes());
        b[84..88].copy_from_slice(&self.plane_strides[1].to_le_bytes());
        b[88..92].copy_from_slice(&self.plane_strides[2].to_le_bytes());
        // b[92..96] reserved zero
        b
    }

    /// Decodes a 96-byte wire packet into a [`QupidSxchDescriptor`].
    pub fn decode_bytes(raw: &[u8]) -> Result<Self, FrameLayoutError> {
        if raw.len() != QUPID_SXCH_WIRE_BYTES {
            return Err(FrameLayoutError::InvalidSxchDescriptor("wrong byte length"));
        }
        if raw[0..4] != QUPID_SXCH_MAGIC {
            return Err(FrameLayoutError::InvalidSxchDescriptor("bad SXCH magic"));
        }
        let u16_at = |i: usize| u16::from_le_bytes([raw[i], raw[i + 1]]);
        let u32_at = |i: usize| u32::from_le_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]);
        let u64_at = |i: usize| {
            u64::from_le_bytes([
                raw[i], raw[i + 1], raw[i + 2], raw[i + 3],
                raw[i + 4], raw[i + 5], raw[i + 6], raw[i + 7],
            ])
        };
        let version = u16_at(4);
        if version != QUPID_SXCH_VERSION {
            return Err(FrameLayoutError::InvalidSxchDescriptor("unsupported SXCH version"));
        }
        let layout = PixelPlaneLayout::from_u8(raw[24])
            .ok_or(FrameLayoutError::InvalidSxchDescriptor("bad pixel layout"))?;
        let color_primaries = ColorPrimaries::from_u8(raw[25])
            .ok_or(FrameLayoutError::InvalidSxchDescriptor("bad color primaries"))?;

        Ok(Self {
            magic: QUPID_SXCH_MAGIC,
            version,
            flags: u16_at(6),
            width: u32_at(8),
            height: u32_at(12),
            pts_us: u64_at(16) as i64,
            layout,
            color_primaries,
            hdr10: Hdr10Metadata {
                max_luminance_nits: u16_at(28),
                min_luminance_ten_thousandths: u16_at(30),
                max_cll_nits: u16_at(32),
                max_fall_nits: u16_at(34),
            },
            handle_token: u64_at(40),
            modifier_or_size: u64_at(48),
            plane_offsets: [u64_at(56), u64_at(64), u64_at(72)],
            plane_strides: [u32_at(80), u32_at(84), u32_at(88)],
        })
    }
}

// ============================================================================
// Unit Tests (>= 10 comprehensive tests)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // 1. A/V sync hold / present / drop at 60 Hz
    #[test]
    fn test_av_sync_60hz_hold_present_drop() {
        let mut clock = AvSyncClock::new(RefreshRate::Hz60).expect("60 Hz clock");
        assert_eq!(clock.half_vsync_tolerance_us(), 8_333);
        clock.update_audio_clock(100_000, 1_000_000);
        assert_eq!(clock.pace_frame(112_000, 112_000, 1_000_000), FramePacingDecision::HoldEarly);
        assert_eq!(clock.pace_frame(105_000, 105_000, 1_000_000), FramePacingDecision::Present);
        assert_eq!(clock.pace_frame(93_000, 93_000, 1_000_000), FramePacingDecision::Present);
        assert_eq!(clock.pace_frame(90_000, 90_000, 1_000_000), FramePacingDecision::DropLate);
        assert_eq!((clock.held_early_frames(), clock.presented_frames(), clock.dropped_late_frames()), (1, 2, 1));
    }

    // 2. A/V sync tighter half-VSync tolerance at 240 Hz
    #[test]
    fn test_av_sync_240hz_tight_tolerance() {
        let mut clock = AvSyncClock::from_hz(240).expect("240 Hz clock");
        assert_eq!(clock.half_vsync_tolerance_us(), 2_083);
        clock.update_audio_clock(500_000, 2_000_000);
        assert_eq!(clock.pace_frame(503_000, 503_000, 2_000_000), FramePacingDecision::HoldEarly);
        assert_eq!(clock.pace_frame(501_500, 501_500, 2_000_000), FramePacingDecision::Present);
        assert_eq!(clock.pace_frame(497_000, 497_000, 2_000_000), FramePacingDecision::DropLate);
    }

    // 3. Playback rate scaling (0.25x..=4.0x) and out-of-range rejection
    #[test]
    fn test_av_sync_playback_rate_scaling_and_bounds() {
        let mut clock = AvSyncClock::new(RefreshRate::Hz120).expect("120 Hz clock");
        assert!(clock.set_playback_rate(0.1, 0).is_err());
        assert!(clock.set_playback_rate(4.5, 0).is_err());
        assert!(clock.set_playback_rate(f64::NAN, 0).is_err());

        clock.update_audio_clock(1_000_000, 10_000_000);
        clock.set_playback_rate(2.0, 10_000_000).expect("2.0x rate");
        assert_eq!(clock.effective_media_time_us(10_100_000), 1_200_000);
        assert_eq!(clock.pace_frame(1_200_000, 1_200_000, 10_100_000), FramePacingDecision::Present);

        clock.set_playback_rate(0.5, 10_100_000).expect("0.5x rate");
        assert_eq!(clock.effective_media_time_us(10_200_000), 1_250_000);
    }

    // 4. Hybrid BOLA + EWMA ABR smooth ramp-up to 4K60 HDR10 without oscillation
    #[test]
    fn test_hybrid_abr_ramp_up_to_4k60_hdr10() {
        let ladder = AbrLadder::default_4k60_hdr10();
        let mut abr = HybridAbrController::new(ladder);
        assert_eq!(abr.current_rung().id, "480p30");

        // Feed sustained 45 Mbps link samples (5.625 MB per 1000 ms) with healthy 18s buffer.
        let mut prev_idx = 0usize;
        for _ in 0..12 {
            abr.record_download_sample(5_625_000, 1_000);
            let dec = abr.select_rung(18.0);
            // Must never jump more than +1 rung per step (smooth ramp, zero oscillation).
            assert!(dec.rung_index <= prev_idx + 1);
            assert!(dec.rung_index >= prev_idx);
            prev_idx = dec.rung_index;
        }

        let final_rung = abr.current_rung();
        assert_eq!(final_rung.id, "4k60_hdr10");
        assert_eq!(final_rung.width, 3840);
        assert_eq!(final_rung.height, 2160);
        assert_eq!(final_rung.fps, 60);
        assert!(final_rung.hdr10);
        assert_eq!(final_rung.pixel_layout, PixelPlaneLayout::P010Hdr10);
        assert_eq!(final_rung.color_primaries, ColorPrimaries::Bt2020Pq);
    }

    // 5. Hybrid ABR low-buffer panic downswitch (< 2.0s) and throughput drop
    #[test]
    fn test_hybrid_abr_low_buffer_panic_and_throughput_cap() {
        let mut abr = HybridAbrController::new(AbrLadder::default_4k60_hdr10());
        // Ramp up to 4K60 HDR10 first.
        for _ in 0..12 {
            abr.record_download_sample(6_000_000, 1_000);
            let _ = abr.select_rung(19.0);
        }
        assert_eq!(abr.current_rung().id, "4k60_hdr10");

        // Sudden buffer starvation (< 2.0s) triggers immediate panic drop to rung 0.
        let panic = abr.select_rung(1.4);
        assert_eq!(panic.reason, AbrSwitchReason::LowBufferPanic);
        assert_eq!(panic.rung_index, 0);
        assert_eq!(panic.rung.id, "480p30");

        // Recover buffer to 15s, but throttle bandwidth to ~5 Mbps -> capped at 720p30 (3 Mbps).
        for _ in 0..25 {
            abr.record_download_sample(625_000, 1_000); // 5 Mbps
            let _ = abr.select_rung(15.0);
        }
        assert_eq!(abr.current_rung().id, "720p30");
    }

    // 6. EME ClearKey negotiation, PSSH v1 request generation, and JSON license parsing
    #[test]
    fn test_eme_clearkey_pssh_and_json_license_parsing() {
        assert_eq!(
            MediaKeySystemAccess::request("com.widevine.alpha", &["cenc"], &["av01.0.08M.08"]),
            Err(EmeError::UnsupportedKeySystem)
        );
        let access = MediaKeySystemAccess::request(CLEARKEY_KEY_SYSTEM, &["cenc"], &["av01.0.12M.10"])
            .expect("ClearKey access");
        let mut media_keys = access.create_media_keys();
        let mut session = media_keys.create_session(MediaKeySessionType::Temporary);

        let kid: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let key: [u8; 16] = [
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f, 0x3c,
        ];
        let pssh = build_pssh_v1_box(COMMON_PSSH_SYSTEM_ID, &[kid], &[]);
        let req_bytes = session.generate_request("cenc", &pssh).expect("generate_request");
        let req_str = core::str::from_utf8(&req_bytes).expect("utf8 request");
        assert!(req_str.contains(&encode_base64url(&kid)));
        assert_eq!(session.requested_kids(), &[kid]);

        let license = alloc::format!(
            "{{\"keys\":[{{\"kty\":\"oct\",\"kid\":\"{}\",\"k\":\"{}\"}}],\"type\":\"temporary\"}}",
            encode_base64url(&kid), encode_base64url(&key)
        );
        assert_eq!(session.update(license.as_bytes()).expect("license update"), 1);
        assert_eq!(session.lookup_key(&kid), Some(&key));
    }

    // 7. NIST SP 800-38A §F.5.1 AES-128-CTR official test vector verification
    #[test]
    fn test_aes128_ctr_nist_sp_800_38a_vector() {
        // NIST SP 800-38A Appendix F.5.1 (CTR-AES128.Encrypt)
        let key: [u8; 16] = [
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf,
            0x4f, 0x3c,
        ];
        let iv: [u8; 16] = [
            0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xfb, 0xfc, 0xfd,
            0xfe, 0xff,
        ];
        let plaintext: [u8; 64] = [
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a, 0xae, 0x2d, 0x8a, 0x57, 0x1e, 0x03, 0xac, 0x9c, 0x9e, 0xb7, 0x6f, 0xac,
            0x45, 0xaf, 0x8e, 0x51, 0x30, 0xc8, 0x1c, 0x46, 0xa3, 0x5c, 0xe4, 0x11, 0xe5, 0xfb,
            0xc1, 0x19, 0x1a, 0x0a, 0x52, 0xef, 0xf6, 0x9f, 0x24, 0x45, 0xdf, 0x4f, 0x9b, 0x17,
            0xad, 0x2b, 0x41, 0x7b, 0xe6, 0x6c, 0x37, 0x10,
        ];
        let expected_ciphertext: [u8; 64] = [
            0x87, 0x4d, 0x61, 0x91, 0xb6, 0x20, 0xe3, 0x26, 0x1b, 0xef, 0x68, 0x64, 0x99, 0x0d,
            0xb6, 0xce, 0x98, 0x06, 0xf6, 0x6b, 0x79, 0x70, 0xfd, 0xff, 0x86, 0x17, 0x18, 0x7b,
            0xb9, 0xff, 0xfd, 0xff, 0x5a, 0xe4, 0xdf, 0x3e, 0xdb, 0xd5, 0xd3, 0x5e, 0x5b, 0x4f,
            0x09, 0x02, 0x0d, 0xb0, 0x3e, 0xab, 0x1e, 0x03, 0x1d, 0xda, 0x2f, 0xbe, 0x03, 0xd1,
            0x79, 0x21, 0x70, 0xa0, 0xf3, 0x00, 0x9c, 0xee,
        ];

        let mut buf = plaintext;
        aes128_ctr_apply(&key, iv, &mut buf);
        assert_eq!(buf, expected_ciphertext);

        // Decrypt round-trip
        aes128_ctr_apply(&key, iv, &mut buf);
        assert_eq!(buf, plaintext);
    }

    // 8. ISO BMFF `cenc` subsample clear + encrypted spans round-trip via MediaKeys
    #[test]
    fn test_cenc_subsample_encrypt_decrypt_roundtrip() {
        let access =
            MediaKeySystemAccess::request(CLEARKEY_KEY_SYSTEM, &["cenc"], &["av01.0.12M.10"])
                .expect("ClearKey");
        let mut media_keys = access.create_media_keys();
        let mut session = media_keys.create_session(MediaKeySessionType::Temporary);

        let kid = [0xAA; 16];
        let key = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00];
        let license = alloc::format!(
            "{{\"keys\":[{{\"kty\":\"oct\",\"kid\":\"{}\",\"k\":\"{}\"}}]}}",
            encode_base64url(&kid),
            encode_base64url(&key)
        );
        session.update(license.as_bytes()).expect("update");
        assert_eq!(media_keys.attach_session_keys(&session), 1);

        // 8-byte cenc IV (zero-extended to 16-byte counter block).
        let iv8 = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
        let original: Vec<u8> = (0u8..50).collect();
        let subsamples = [
            CencSubsample {
                clear_bytes: 5,
                encrypted_bytes: 19,
            },
            CencSubsample {
                clear_bytes: 6,
                encrypted_bytes: 20,
            },
        ];

        let mut sample = original.clone();
        // Encrypt in-place
        media_keys
            .decrypt_cenc_sample(&kid, &iv8, &subsamples, &mut sample)
            .expect("encrypt");

        // Clear spans MUST remain untouched.
        assert_eq!(&sample[0..5], &original[0..5]);
        assert_eq!(&sample[24..30], &original[24..30]);
        // Encrypted spans MUST differ from plaintext.
        assert_ne!(&sample[5..24], &original[5..24]);
        assert_ne!(&sample[30..50], &original[30..50]);

        // Decrypt back to original
        media_keys
            .decrypt_cenc_sample(&kid, &iv8, &subsamples, &mut sample)
            .expect("decrypt");
        assert_eq!(sample, original);
    }

    // 9. Unknown `kid` refusal and malformed subsample rejection
    #[test]
    fn test_eme_unknown_kid_and_invalid_subsamples_refused() {
        let access =
            MediaKeySystemAccess::request(CLEARKEY_KEY_SYSTEM, &["keyids"], &["avc1.640033"])
                .expect("ClearKey");
        let media_keys = access.create_media_keys();

        let unknown_kid = [0xDE; 16];
        let mut payload = [0u8; 32];
        assert_eq!(
            media_keys.decrypt_cenc_sample(&unknown_kid, &[0u8; 8], &[], &mut payload),
            Err(EmeError::UnknownKeyId(unknown_kid))
        );

        // Mismatched subsample sum must be rejected without mutating payload.
        let key = [0x42u8; 16];
        let bad_subs = [CencSubsample {
            clear_bytes: 10,
            encrypted_bytes: 10,
        }];
        assert_eq!(
            cenc_ctr_apply_subsamples(&key, &[0u8; 8], &bad_subs, &mut payload),
            Err(EmeError::InvalidSubsampleLayout)
        );
    }

    // 10. ZeroCopyVideoFrame 4K60 HDR10 P010 validation & Qupid SXCH round-trip
    #[test]
    fn test_zero_copy_4k60_p010_hdr10_and_qupid_sxch_roundtrip() {
        let y_stride = 3840 * 2;
        let y_bytes = (y_stride as u64) * 2160;
        let uv_bytes = (y_stride as u64) * 1080;
        let frame = ZeroCopyVideoFrame::new(
            3840, 2160, 1_016_666, 1_000_000, 16_666,
            PixelPlaneLayout::P010Hdr10, ColorPrimaries::Bt2020Pq,
            Some(Hdr10Metadata::standard_1000_nit()),
            BufferHandle::DmaBuf { handle_id: 0xDEAD_BEEF_0001, modifier: 0 },
            &[
                PlaneDescriptor { offset_bytes: 0, stride_bytes: y_stride, height_lines: 2160 },
                PlaneDescriptor { offset_bytes: y_bytes, stride_bytes: y_stride, height_lines: 1080 },
            ],
        ).expect("valid 4K60 P010 frame");

        assert_eq!(frame.plane_count(), 2);
        assert_eq!(frame.total_footprint_bytes(), y_bytes + uv_bytes);

        let desc = frame.to_qupid_sxch_descriptor();
        assert_eq!(desc.magic, QUPID_SXCH_MAGIC);
        assert_ne!(desc.flags & QupidSxchDescriptor::FLAG_HDR10, 0);
        assert_ne!(desc.flags & QupidSxchDescriptor::FLAG_DMABUF, 0);
        assert_ne!(desc.flags & QupidSxchDescriptor::FLAG_UHD_4K, 0);
        assert_eq!(QupidSxchDescriptor::decode_bytes(&desc.encode_bytes()).expect("decode SXCH"), desc);
    }

    // 11. ZeroCopyVideoFrame plane stride, overlap, odd 4:2:0, and SHM bounds validation
    #[test]
    fn test_zero_copy_frame_stride_and_bounds_validation() {
        let shm = |id, cap| BufferHandle::SharedMemory { region_id: id, total_bytes: cap };
        let pd = |o, s, h| PlaneDescriptor { offset_bytes: o, stride_bytes: s, height_lines: h };

        // Stride too small for P010 (needs >= 3840 * 2 = 7680).
        let err = ZeroCopyVideoFrame::new(
            3840, 2160, 0, 0, 16_666, PixelPlaneLayout::P010Hdr10, ColorPrimaries::Bt2020Pq,
            None, shm(1, 64 * 1024 * 1024), &[pd(0, 3840, 2160), pd(3840 * 2160, 7680, 1080)],
        );
        assert_eq!(err, Err(FrameLayoutError::StrideTooSmall { plane_index: 0, stride: 3840, min_required: 7680 }));

        // Overlapping planes rejected for NV12.
        let overlap = ZeroCopyVideoFrame::new(
            1920, 1080, 0, 0, 16_666, PixelPlaneLayout::Nv12, ColorPrimaries::Bt709,
            None, shm(2, 8 * 1024 * 1024), &[pd(0, 1920, 1080), pd(1920 * 500, 1920, 540)],
        );
        assert_eq!(overlap, Err(FrameLayoutError::OverlappingPlanes { plane_a: 0, plane_b: 1 }));

        // Odd dimensions rejected for I420.
        let odd = ZeroCopyVideoFrame::new(
            1921, 1080, 0, 0, 16_666, PixelPlaneLayout::I420, ColorPrimaries::Bt709,
            None, shm(3, 8 * 1024 * 1024), &[],
        );
        assert_eq!(odd, Err(FrameLayoutError::OddDimensionFor420 { width: 1921, height: 1080 }));

        // Exceeding SHM capacity rejected for RGBA8.
        let oob = ZeroCopyVideoFrame::new(
            1920, 1080, 0, 0, 16_666, PixelPlaneLayout::Rgba8, ColorPrimaries::Bt709,
            None, shm(4, 1024), &[pd(0, 1920 * 4, 1080)],
        );
        assert_eq!(oob, Err(FrameLayoutError::ExceedsBufferCapacity { required_end: 1920 * 4 * 1080, capacity: 1024 }));
    }

    // 12. Pure no_std ln_f64 accuracy check
    #[test]
    fn test_ln_f64_accuracy() {
        let cases = [
            (1.0_f64, 0.0_f64),
            (2.0_f64, core::f64::consts::LN_2),
            (10.0_f64, core::f64::consts::LN_10),
            (25_000_000.0 / 1_200_000.0, 3.036554268074246),
        ];
        for (x, expected) in cases {
            let got = ln_f64(x);
            assert!(
                (got - expected).abs() < 1e-9,
                "ln({}) = {}, expected {}",
                x,
                got,
                expected
            );
        }
    }
}
