// SPDX-License-Identifier: GPL-3.0-only
//! VRR / FreeSync / Adaptive-Sync frame-interval predictor (`#![no_std]`,
//! zero heap, zero floating-point).
//!
//! Features:
//! - Pure-integer Q16.16 EWMA render-duration predictor operating within a
//!   configurable panel VRR window `[min_hz..=max_hz]` (e.g. `48..=240 Hz`).
//! - Automatic Low Framerate Compensation (LFC) with 2x / 3x frame-doubling
//!   and tripling whenever effective content FPS drops below `min_hz`.
//! - Frame-to-frame refresh interval slew clamping (`max_slew_us`) to prevent
//!   OLED VRR gamma/luminance flicker during sudden frametime spikes.

/// Fixed-point 1.0 in Q16.16.
pub const Q16_ONE: u32 = 1 << 16;

/// Default EWMA smoothing factor (`0.25` in Q16.16).
pub const DEFAULT_EWMA_ALPHA_Q16: u32 = Q16_ONE / 4;

/// Default maximum panel interval slew per frame (`1500 us` = 1.5 ms) to
/// suppress OLED VRR gamma flicker.
pub const DEFAULT_MAX_SLEW_US: u32 = 1_500;

/// Minimum supported VRR floor frequency (Hz).
pub const MIN_SUPPORTED_HZ: u32 = 20;

/// Maximum supported VRR ceiling frequency (Hz).
pub const MAX_SUPPORTED_HZ: u32 = 1000;

/// Configuration for [`VrrPacer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VrrConfig {
    /// Panel VRR minimum refresh rate in Hz (e.g. `48`).
    pub min_hz: u32,
    /// Panel VRR maximum refresh rate in Hz (e.g. `240`).
    pub max_hz: u32,
    /// EWMA smoothing factor in Q16.16 (`1..=65536`). Higher tracks faster.
    pub ewma_alpha_q16: u32,
    /// Maximum allowed frame-to-frame panel interval change in microseconds.
    pub max_slew_us: u32,
    /// Enable automatic Low Framerate Compensation (LFC) below `min_hz`.
    pub lfc_enabled: bool,
    /// Maximum LFC frame repetition multiplier (`2` = doubling, `3` = tripling).
    pub max_lfc_multiplier: u8,
}

impl VrrConfig {
    /// Constructs a validated [`VrrConfig`].
    #[inline]
    pub const fn new(
        min_hz: u32,
        max_hz: u32,
        ewma_alpha_q16: u32,
        max_slew_us: u32,
        lfc_enabled: bool,
        max_lfc_multiplier: u8,
    ) -> Self {
        let min_clamped = if min_hz < MIN_SUPPORTED_HZ {
            MIN_SUPPORTED_HZ
        } else if min_hz > MAX_SUPPORTED_HZ {
            MAX_SUPPORTED_HZ
        } else {
            min_hz
        };
        let max_clamped = if max_hz < min_clamped {
            min_clamped
        } else if max_hz > MAX_SUPPORTED_HZ {
            MAX_SUPPORTED_HZ
        } else {
            max_hz
        };
        let alpha = if ewma_alpha_q16 == 0 {
            1
        } else if ewma_alpha_q16 > Q16_ONE {
            Q16_ONE
        } else {
            ewma_alpha_q16
        };
        let mult = if max_lfc_multiplier < 1 {
            1
        } else if max_lfc_multiplier > 4 {
            4
        } else {
            max_lfc_multiplier
        };
        Self {
            min_hz: min_clamped,
            max_hz: max_clamped,
            ewma_alpha_q16: alpha,
            max_slew_us,
            lfc_enabled,
            max_lfc_multiplier: mult,
        }
    }

    /// High-refresh OLED VRR preset (`48..=240 Hz`, 3x LFC, `1500 us` OLED slew cap).
    #[inline]
    pub const fn oled_48_240() -> Self {
        Self::new(48, 240, DEFAULT_EWMA_ALPHA_Q16, DEFAULT_MAX_SLEW_US, true, 3)
    }

    /// Standard FreeSync desktop preset (`48..=144 Hz`, 3x LFC, `2000 us` slew cap).
    #[inline]
    pub const fn freesync_48_144() -> Self {
        Self::new(48, 144, DEFAULT_EWMA_ALPHA_Q16, 2_000, true, 3)
    }

    /// Shortest panel scanout interval in microseconds (`round(1_000_000 / max_hz)`).
    #[inline]
    pub const fn min_interval_us(&self) -> u32 {
        (1_000_000 + self.max_hz / 2) / self.max_hz
    }

    /// Longest native VRR panel scanout interval in microseconds (`round(1_000_000 / min_hz)`).
    #[inline]
    pub const fn max_interval_us(&self) -> u32 {
        (1_000_000 + self.min_hz / 2) / self.min_hz
    }
}

/// Output of [`VrrPacer::record_frame`] for the next scanout cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VrrDecision {
    /// Actual panel scanout interval to program in microseconds.
    pub panel_interval_us: u32,
    /// Effective panel refresh rate in centi-Hz (`12000` = `120.00 Hz`).
    pub panel_hz_x100: u32,
    /// Predicted content frame interval in microseconds.
    pub content_interval_us: u32,
    /// Current EWMA render duration in microseconds.
    pub ewma_render_us: u32,
    /// Active LFC repetition multiplier (`1` = native VRR, `2` = 2x, `3` = 3x).
    pub lfc_multiplier: u8,
    /// `true` when Low Framerate Compensation is active (`lfc_multiplier > 1`).
    pub lfc_active: bool,
    /// `true` when OLED flicker slew clamping limited this frame's interval delta.
    pub slew_clamped: bool,
}

/// Converts a frame interval in microseconds to centi-Hz (`100_000_000 / us`).
#[inline]
pub const fn interval_us_to_hz_x100(interval_us: u32) -> u32 {
    if interval_us == 0 {
        return 0;
    }
    ((100_000_000u64 + (interval_us as u64 / 2)) / (interval_us as u64)) as u32
}

/// VRR / FreeSync / Adaptive-Sync frame-interval predictor with LFC and OLED slew guard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VrrPacer {
    config: VrrConfig,
    ewma_render_q16: u64,
    current_panel_interval_us: u32,
    initialized: bool,
    frames_paced: u64,
    lfc_frames: u64,
    slew_clamps: u64,
}

impl VrrPacer {
    /// Creates a new [`VrrPacer`] with the given [`VrrConfig`].
    #[inline]
    pub const fn new(config: VrrConfig) -> Self {
        Self {
            config,
            ewma_render_q16: 0,
            current_panel_interval_us: config.min_interval_us(),
            initialized: false,
            frames_paced: 0,
            lfc_frames: 0,
            slew_clamps: 0,
        }
    }

    /// Resets EWMA and pacing counters while keeping the current [`VrrConfig`].
    pub fn reset(&mut self) {
        self.ewma_render_q16 = 0;
        self.current_panel_interval_us = self.config.min_interval_us();
        self.initialized = false;
        self.frames_paced = 0;
        self.lfc_frames = 0;
        self.slew_clamps = 0;
    }

    #[inline]
    pub const fn config(&self) -> VrrConfig {
        self.config
    }

    #[inline]
    pub const fn current_panel_interval_us(&self) -> u32 {
        self.current_panel_interval_us
    }

    #[inline]
    pub const fn frames_paced(&self) -> u64 {
        self.frames_paced
    }

    #[inline]
    pub const fn lfc_frames(&self) -> u64 {
        self.lfc_frames
    }

    #[inline]
    pub const fn slew_clamps(&self) -> u64 {
        self.slew_clamps
    }

    /// Computes desired `(panel_interval_us, lfc_multiplier)` for `content_us`.
    #[inline]
    fn compute_lfc_target(&self, content_us: u32) -> (u32, u8) {
        let min_us = self.config.min_interval_us();
        let max_us = self.config.max_interval_us();

        if content_us <= max_us {
            return (content_us.max(min_us), 1);
        }

        if !self.config.lfc_enabled || self.config.max_lfc_multiplier < 2 {
            return (max_us, 1);
        }

        let mut m: u8 = 2;
        while m <= self.config.max_lfc_multiplier {
            let candidate = (content_us + (m as u32) / 2) / (m as u32);
            if candidate <= max_us {
                return (candidate.max(min_us), m);
            }
            m += 1;
        }

        // Content slower than `min_hz / max_lfc_multiplier`: hold max_lfc_multiplier at min_hz.
        (max_us, self.config.max_lfc_multiplier)
    }

    /// Feeds the latest measured render duration (`render_us`) and computes the
    /// next VRR panel scanout interval with LFC and OLED flicker slew clamping.
    pub fn record_frame(&mut self, render_us: u32) -> VrrDecision {
        // Clamp extreme stall durations to 1 second so EWMA never overflows.
        let clamped_us = render_us.clamp(1, 1_000_000);
        let sample_q16 = (clamped_us as u64) << 16;

        let was_initialized = self.initialized;
        if !was_initialized {
            self.ewma_render_q16 = sample_q16;
            self.initialized = true;
        } else {
            let alpha = self.config.ewma_alpha_q16 as i64;
            let diff = (sample_q16 as i64) - (self.ewma_render_q16 as i64);
            let step = if diff >= 0 {
                (diff * alpha + ((Q16_ONE as i64) >> 1)) >> 16
            } else {
                -(((-diff) * alpha + ((Q16_ONE as i64) >> 1)) >> 16)
            };
            self.ewma_render_q16 = ((self.ewma_render_q16 as i64) + step).max(1) as u64;
        }

        let ewma_us = ((self.ewma_render_q16 + ((Q16_ONE as u64) >> 1)) >> 16) as u32;
        let (desired_panel_us, lfc_multiplier) = self.compute_lfc_target(ewma_us);

        let min_us = self.config.min_interval_us();
        let max_us = self.config.max_interval_us();

        let (panel_interval_us, slew_clamped) = if !was_initialized || self.config.max_slew_us == 0 {
            (desired_panel_us.clamp(min_us, max_us), false)
        } else {
            let cur = self.current_panel_interval_us;
            let max_slew = self.config.max_slew_us;
            if desired_panel_us > cur.saturating_add(max_slew) {
                (cur.saturating_add(max_slew).clamp(min_us, max_us), true)
            } else if desired_panel_us.saturating_add(max_slew) < cur {
                (cur.saturating_sub(max_slew).clamp(min_us, max_us), true)
            } else {
                (desired_panel_us.clamp(min_us, max_us), false)
            }
        };

        let lfc_active = lfc_multiplier > 1;
        self.current_panel_interval_us = panel_interval_us;
        self.frames_paced += 1;
        if lfc_active {
            self.lfc_frames += 1;
        }
        if slew_clamped {
            self.slew_clamps += 1;
        }

        VrrDecision {
            panel_interval_us,
            panel_hz_x100: interval_us_to_hz_x100(panel_interval_us),
            content_interval_us: ewma_us,
            ewma_render_us: ewma_us,
            lfc_multiplier,
            lfc_active,
            slew_clamped,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_vrr_tracks_steady_frame_rate_within_bounds() {
        let mut pacer = VrrPacer::new(VrrConfig::oled_48_240());
        // Steady 120 FPS (8333 us).
        let mut last = pacer.record_frame(8_333);
        for _ in 0..10 {
            last = pacer.record_frame(8_333);
        }
        assert!(!last.lfc_active);
        assert_eq!(last.lfc_multiplier, 1);
        assert_eq!(last.panel_interval_us, 8_333);
        assert!((last.panel_hz_x100 as i32 - 12_000).abs() <= 5);
    }

    #[test]
    fn fast_frames_clamp_to_max_hz_ceiling() {
        let mut pacer = VrrPacer::new(VrrConfig::oled_48_240());
        // 500 FPS (2000 us) must clamp to 240 Hz (4167 us).
        let dec = pacer.record_frame(2_000);
        assert_eq!(dec.panel_interval_us, pacer.config().min_interval_us());
        assert_eq!(dec.lfc_multiplier, 1);
        assert!(!dec.lfc_active);
    }

    #[test]
    fn lfc_engages_2x_and_3x_doubling_below_min_hz() {
        let cfg = VrrConfig::new(48, 240, Q16_ONE, 50_000, true, 3);
        let mut pacer = VrrPacer::new(cfg);

        // 30 FPS (33_333 us) < 48 Hz -> 2x LFC -> 60 Hz panel (16_667 us).
        let d2 = pacer.record_frame(33_333);
        assert!(d2.lfc_active);
        assert_eq!(d2.lfc_multiplier, 2);
        assert!((d2.panel_interval_us as i32 - 16_667).abs() <= 2);
        assert!((d2.panel_hz_x100 as i32 - 6_000).abs() <= 5);

        // 20 FPS (50_000 us) -> 2x is 25_000 us (40 Hz < 48 Hz), so 3x LFC -> 60 Hz panel (16_667 us).
        let d3 = pacer.record_frame(50_000);
        assert!(d3.lfc_active);
        assert_eq!(d3.lfc_multiplier, 3);
        assert!((d3.panel_interval_us as i32 - 16_667).abs() <= 2);
        assert!(d3.panel_interval_us <= cfg.max_interval_us());
        assert!(d3.panel_interval_us >= cfg.min_interval_us());
    }

    #[test]
    fn oled_slew_clamping_limits_frame_to_frame_interval_jump() {
        // alpha = 1.0 (instant EWMA) so we directly test OLED slew clamping of 1000 us/frame.
        let cfg = VrrConfig::new(48, 240, Q16_ONE, 1_000, true, 3);
        let mut pacer = VrrPacer::new(cfg);

        // Frame 1 establishes 240 Hz (4167 us).
        let d1 = pacer.record_frame(4_167);
        assert_eq!(d1.panel_interval_us, 4_167);
        assert!(!d1.slew_clamped);

        // Sudden spike to 60 FPS (16_667 us): must clamp upward by at most +1000 us per frame.
        let d2 = pacer.record_frame(16_667);
        assert!(d2.slew_clamped);
        assert_eq!(d2.panel_interval_us, 5_167);

        let d3 = pacer.record_frame(16_667);
        assert!(d3.slew_clamped);
        assert_eq!(d3.panel_interval_us, 6_167);

        // Sudden drop back to 4167 us: must clamp downward by at most -1000 us per frame.
        let d4 = pacer.record_frame(4_167);
        assert!(d4.slew_clamped);
        assert_eq!(d4.panel_interval_us, 5_167);
        assert_eq!(pacer.slew_clamps(), 3);
    }

    #[test]
    fn ewma_smooths_single_frame_hitch_without_oscillation() {
        let mut pacer = VrrPacer::new(VrrConfig::oled_48_240());
        // Steady 120 Hz (8333 us).
        let _ = pacer.record_frame(8_333);
        // Single 16_667 us hitch with alpha = 0.25 -> EWMA moves 25% (~10_417 us),
        // and OLED slew cap (1500 us) keeps panel <= 9_833 us.
        let hitch = pacer.record_frame(16_667);
        assert!(hitch.ewma_render_us > 10_000 && hitch.ewma_render_us < 10_800);
        assert!(hitch.panel_interval_us <= 8_333 + DEFAULT_MAX_SLEW_US);
        assert!(hitch.slew_clamped);
    }
}
