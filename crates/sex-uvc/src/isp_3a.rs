// SPDX-License-Identifier: GPL-3.0-only
//! Software ISP 3A (AE/AWB) & Collar Privacy-Shutter Pipeline.
//!
//! Pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`.
//!
//! Provides:
//! - Auto-Exposure (AE) luminance metering with dual-threshold hysteresis and
//!   damped target-luma convergence (`ExposureAdvice`).
//! - Grey-World Auto-White-Balance (AWB) R/G/B gain estimator and pure-integer
//!   RGBA8 pixel application (`WhiteBalanceGains`).
//! - Hardware / Collar privacy-shutter override (`PrivacyShutterMode`): when
//!   Collar revokes the camera lease, the pipeline immediately outputs a solid
//!   privacy frame without reading or leaking a single sensor pixel.

/// Privacy shutter operating mode for the software ISP output stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrivacyShutterMode {
    /// Normal live camera output (only permitted while Collar camera lease is active).
    Live,
    /// Solid RGBA8 privacy frame (zero sensor pixels).
    SolidColor([u8; 4]),
    /// Heavy block-mosaic blur blended with a privacy tint (`tint_alpha` in `0..=255`).
    BlurredMask {
        block_size: u8,
        tint: [u8; 4],
        tint_alpha: u8,
    },
}

/// Errors returned by [`Isp3aController`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IspError {
    InvalidDimensions,
    BufferTooSmall,
}

/// Auto-Exposure recommendation produced from frame luminance metering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExposureAdvice {
    /// Measured mean BT.601 frame luma in `0..=255`.
    pub measured_luma: u8,
    /// Configured target luma in `0..=255`.
    pub target_luma: u8,
    /// Signed luma error (`target_luma - measured_luma`).
    pub error: i16,
    /// Recommended signed EV delta in Q8 fixed-point (`256 = +1.0 EV`).
    pub exposure_ev_q8: i16,
    /// Recommended sensor exposure time in microseconds.
    pub exposure_time_us: u32,
    /// Recommended analog/digital sensor gain in Q8 fixed-point (`256 = 1.0x`).
    pub gain_q8: u16,
    /// True when luma error is inside the hysteresis deadband and exposure is held steady.
    pub in_deadband: bool,
    /// True when AE has converged to target luma.
    pub converged: bool,
}

/// Grey-World Auto-White-Balance per-channel multipliers in Q8 fixed-point (`256 = 1.0x`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WhiteBalanceGains {
    pub r_gain_q8: u16,
    pub g_gain_q8: u16,
    pub b_gain_q8: u16,
}

impl WhiteBalanceGains {
    /// Unity gains (`1.0x` on R, G, B).
    pub const IDENTITY: Self = Self {
        r_gain_q8: 256,
        g_gain_q8: 256,
        b_gain_q8: 256,
    };

    /// Applies R/G/B Q8 gains in-place to packed RGBA8 pixels using pure integer math.
    pub fn apply_rgba8(&self, rgba: &mut [u8]) {
        let rg = self.r_gain_q8 as u32;
        let gg = self.g_gain_q8 as u32;
        let bg = self.b_gain_q8 as u32;

        for px in rgba.chunks_exact_mut(4) {
            px[0] = ((px[0] as u32 * rg + 128) >> 8).min(255) as u8;
            px[1] = ((px[1] as u32 * gg + 128) >> 8).min(255) as u8;
            px[2] = ((px[2] as u32 * bg + 128) >> 8).min(255) as u8;
        }
    }
}

/// Configuration for [`Isp3aController`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Isp3aConfig {
    /// Desired frame mean luma (`0..=255`).
    pub target_luma: u8,
    /// Error threshold to enter settled deadband (`|error| <= ae_enter_hysteresis`).
    pub ae_enter_hysteresis: u8,
    /// Error threshold to exit settled deadband (`|error| > ae_exit_hysteresis`).
    pub ae_exit_hysteresis: u8,
    /// AE damping factor in Q8 (`1..=256`; lower = smoother convergence).
    pub ae_damping_q8: u16,
    /// Minimum sensor exposure time in microseconds.
    pub min_exposure_us: u32,
    /// Maximum sensor exposure time in microseconds.
    pub max_exposure_us: u32,
    /// Initial sensor exposure time in microseconds.
    pub initial_exposure_us: u32,
    /// Minimum sensor gain in Q8 (`256 = 1.0x`).
    pub min_gain_q8: u16,
    /// Maximum sensor gain in Q8 (`2048 = 8.0x`).
    pub max_gain_q8: u16,
    /// AWB IIR smoothing factor in Q8 (`1..=256`; `256` = instant single-frame lock).
    pub awb_alpha_q8: u16,
    /// Minimum per-channel AWB gain in Q8 (`128 = 0.5x`).
    pub awb_min_gain_q8: u16,
    /// Maximum per-channel AWB gain in Q8 (`512 = 2.0x`).
    pub awb_max_gain_q8: u16,
    /// Enable applying AWB gains during `Live` processing.
    pub awb_enabled: bool,
    /// Solid RGBA8 frame emitted whenever Collar revokes the camera lease.
    pub collar_revoked_color: [u8; 4],
}

impl Default for Isp3aConfig {
    fn default() -> Self {
        Self {
            target_luma: 128,
            ae_enter_hysteresis: 6,
            ae_exit_hysteresis: 12,
            ae_damping_q8: 112,
            min_exposure_us: 100,
            max_exposure_us: 100_000,
            initial_exposure_us: 16_666,
            min_gain_q8: 256,
            max_gain_q8: 2048,
            awb_alpha_q8: 96,
            awb_min_gain_q8: 128,
            awb_max_gain_q8: 512,
            awb_enabled: true,
            collar_revoked_color: [0x14, 0x16, 0x1C, 0xFF],
        }
    }
}

/// Per-frame telemetry returned by [`Isp3aController::process_rgba8`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IspFrameReport {
    pub effective_mode: PrivacyShutterMode,
    pub shutter_enforced: bool,
    pub collar_override: bool,
    pub exposure: ExposureAdvice,
    pub white_balance: WhiteBalanceGains,
}

/// Software ISP 3A & Collar privacy-shutter controller.
pub struct Isp3aController {
    config: Isp3aConfig,
    user_shutter_mode: PrivacyShutterMode,
    collar_lease_active: bool,
    exposure_time_us: u32,
    gain_q8: u16,
    ae_settled: bool,
    wb_gains: WhiteBalanceGains,
    frames_processed: u64,
    privacy_frames_emitted: u64,
}

impl Isp3aController {
    /// Creates a new ISP 3A controller with the given configuration.
    ///
    /// Starts in `PrivacyShutterMode::Live` with `collar_lease_active = true`.
    /// Call [`Self::revoke_collar_lease`] (or [`Self::set_collar_lease(false)`])
    /// whenever the Collar capability broker revokes camera access.
    pub fn new(config: Isp3aConfig) -> Self {
        let initial_exp = config
            .initial_exposure_us
            .clamp(config.min_exposure_us, config.max_exposure_us);
        Self {
            config,
            user_shutter_mode: PrivacyShutterMode::Live,
            collar_lease_active: true,
            exposure_time_us: initial_exp,
            gain_q8: config.min_gain_q8,
            ae_settled: false,
            wb_gains: WhiteBalanceGains::IDENTITY,
            frames_processed: 0,
            privacy_frames_emitted: 0,
        }
    }

    pub fn config(&self) -> Isp3aConfig {
        self.config
    }

    pub fn set_privacy_shutter(&mut self, mode: PrivacyShutterMode) {
        self.user_shutter_mode = mode;
    }

    pub fn privacy_shutter(&self) -> PrivacyShutterMode {
        self.user_shutter_mode
    }

    /// Updates the Collar camera lease state.
    ///
    /// When `granted` is `false`, the controller immediately enforces a solid
    /// privacy frame override regardless of user shutter mode.
    pub fn set_collar_lease(&mut self, granted: bool) {
        self.collar_lease_active = granted;
    }

    /// Immediately revokes the Collar camera lease, engaging the zero-leakage privacy override.
    pub fn revoke_collar_lease(&mut self) {
        self.collar_lease_active = false;
    }

    /// Grants the Collar camera lease, allowing user shutter mode to take effect.
    pub fn grant_collar_lease(&mut self) {
        self.collar_lease_active = true;
    }

    pub fn is_collar_lease_active(&self) -> bool {
        self.collar_lease_active
    }

    /// Returns the effective shutter mode after applying Collar lease enforcement.
    pub fn effective_shutter_mode(&self) -> PrivacyShutterMode {
        if !self.collar_lease_active {
            PrivacyShutterMode::SolidColor(self.config.collar_revoked_color)
        } else {
            self.user_shutter_mode
        }
    }

    pub fn current_white_balance(&self) -> WhiteBalanceGains {
        self.wb_gains
    }

    pub fn frames_processed(&self) -> u64 {
        self.frames_processed
    }

    pub fn privacy_frames_emitted(&self) -> u64 {
        self.privacy_frames_emitted
    }

    /// Meters frame luminance and updates Auto-Exposure state with hysteresis.
    pub fn estimate_exposure(&mut self, rgba: &[u8], width: usize, height: usize) -> ExposureAdvice {
        let pixel_count = width.saturating_mul(height);
        let needed = pixel_count.saturating_mul(4);
        if pixel_count == 0 || rgba.len() < needed {
            return self.frozen_exposure_advice(0);
        }

        let mut luma_sum: u64 = 0;
        for px in rgba[..needed].chunks_exact(4) {
            // Integer BT.601 luma: (77*R + 150*G + 29*B + 128) >> 8
            let y = (77u64 * px[0] as u64 + 150u64 * px[1] as u64 + 29u64 * px[2] as u64 + 128) >> 8;
            luma_sum += y;
        }
        let measured_luma = (luma_sum / pixel_count as u64).min(255) as u8;
        let target = self.config.target_luma;
        let error = target as i16 - measured_luma as i16;
        let abs_error = error.unsigned_abs();

        let enter_hyst = self.config.ae_enter_hysteresis as u16;
        let exit_hyst = (self.config.ae_exit_hysteresis as u16).max(enter_hyst);

        let in_deadband = if self.ae_settled {
            if abs_error <= exit_hyst {
                true
            } else {
                self.ae_settled = false;
                false
            }
        } else if abs_error <= enter_hyst {
            self.ae_settled = true;
            true
        } else {
            false
        };

        if in_deadband {
            return ExposureAdvice {
                measured_luma,
                target_luma: target,
                error,
                exposure_ev_q8: 0,
                exposure_time_us: self.exposure_time_us,
                gain_q8: self.gain_q8,
                in_deadband: true,
                converged: true,
            };
        }

        // Compute damped multiplicative exposure adjustment in Q8.
        let cur_total = ((self.exposure_time_us as u64 * self.gain_q8 as u64) >> 8)
            .max(self.config.min_exposure_us as u64);
        let denom = (measured_luma as u64).max(1);
        let raw_ratio_q8 = ((target as u64 * 256) / denom).clamp(64, 1024);
        let damp = self.config.ae_damping_q8.clamp(1, 256) as i64;
        let mut step_q8 = 256i64 + (((raw_ratio_q8 as i64 - 256) * damp) >> 8);

        // Guarantee monotonic progress when outside the deadband.
        if error > 0 && step_q8 <= 256 {
            step_q8 = 264;
        } else if error < 0 && step_q8 >= 256 {
            step_q8 = 248;
        }

        let min_total = self.config.min_exposure_us as u64;
        let max_total =
            ((self.config.max_exposure_us as u64 * self.config.max_gain_q8 as u64) >> 8).max(min_total);
        let new_total = ((cur_total * step_q8 as u64 + 128) >> 8).clamp(min_total, max_total);

        // Prefer extending exposure time before raising gain to minimize sensor noise.
        if new_total <= self.config.max_exposure_us as u64 {
            self.exposure_time_us = (new_total as u32)
                .clamp(self.config.min_exposure_us, self.config.max_exposure_us);
            self.gain_q8 = self.config.min_gain_q8;
        } else {
            self.exposure_time_us = self.config.max_exposure_us;
            let needed_gain = ((new_total * 256) / self.config.max_exposure_us.max(1) as u64) as u16;
            self.gain_q8 = needed_gain.clamp(self.config.min_gain_q8, self.config.max_gain_q8);
        }

        let exposure_ev_q8 = (step_q8 - 256).clamp(-512, 512) as i16;

        ExposureAdvice {
            measured_luma,
            target_luma: target,
            error,
            exposure_ev_q8,
            exposure_time_us: self.exposure_time_us,
            gain_q8: self.gain_q8,
            in_deadband: false,
            converged: false,
        }
    }

    /// Estimates Grey-World Auto-White-Balance gains from an RGBA8 frame and updates IIR state.
    pub fn estimate_white_balance(
        &mut self,
        rgba: &[u8],
        width: usize,
        height: usize,
    ) -> WhiteBalanceGains {
        let pixel_count = width.saturating_mul(height);
        let needed = pixel_count.saturating_mul(4);
        if pixel_count == 0 || rgba.len() < needed {
            return self.wb_gains;
        }

        let mut r_sum: u64 = 0;
        let mut g_sum: u64 = 0;
        let mut b_sum: u64 = 0;

        for px in rgba[..needed].chunks_exact(4) {
            r_sum += px[0] as u64;
            g_sum += px[1] as u64;
            b_sum += px[2] as u64;
        }

        let total_avg = (r_sum + g_sum + b_sum) / 3;
        if total_avg == 0 {
            return self.wb_gains;
        }

        let min_g = self.config.awb_min_gain_q8 as u64;
        let max_g = self.config.awb_max_gain_q8 as u64;

        let target_r = ((total_avg * 256) / r_sum.max(1)).clamp(min_g, max_g);
        let target_g = ((total_avg * 256) / g_sum.max(1)).clamp(min_g, max_g);
        let target_b = ((total_avg * 256) / b_sum.max(1)).clamp(min_g, max_g);

        let alpha = self.config.awb_alpha_q8.clamp(1, 256) as u64;
        let inv_alpha = 256 - alpha;

        self.wb_gains = WhiteBalanceGains {
            r_gain_q8: ((self.wb_gains.r_gain_q8 as u64 * inv_alpha + target_r * alpha + 128) >> 8)
                as u16,
            g_gain_q8: ((self.wb_gains.g_gain_q8 as u64 * inv_alpha + target_g * alpha + 128) >> 8)
                as u16,
            b_gain_q8: ((self.wb_gains.b_gain_q8 as u64 * inv_alpha + target_b * alpha + 128) >> 8)
                as u16,
        };

        self.wb_gains
    }

    /// Runs the full Software ISP 3A & Privacy-Shutter pipeline in-place on an RGBA8 frame.
    ///
    /// Security guarantee: if the Collar camera lease is revoked (`!collar_lease_active`),
    /// this function overwrites every output pixel with `config.collar_revoked_color`
    /// without reading sensor pixels or updating AE/AWB state, ensuring zero pixel or
    /// metadata leakage.
    pub fn process_rgba8(
        &mut self,
        rgba: &mut [u8],
        width: usize,
        height: usize,
    ) -> Result<IspFrameReport, IspError> {
        if width == 0 || height == 0 {
            return Err(IspError::InvalidDimensions);
        }
        let total_pixels = width
            .checked_mul(height)
            .ok_or(IspError::InvalidDimensions)?;
        let needed_bytes = total_pixels
            .checked_mul(4)
            .ok_or(IspError::InvalidDimensions)?;
        if rgba.len() < needed_bytes {
            return Err(IspError::BufferTooSmall);
        }

        self.frames_processed = self.frames_processed.wrapping_add(1);
        let frame = &mut rgba[..needed_bytes];

        // 1. Hardware/Collar privacy-shutter override takes absolute precedence.
        if !self.collar_lease_active {
            let color = self.config.collar_revoked_color;
            fill_solid_rgba8(frame, color);
            self.privacy_frames_emitted = self.privacy_frames_emitted.wrapping_add(1);
            return Ok(IspFrameReport {
                effective_mode: PrivacyShutterMode::SolidColor(color),
                shutter_enforced: true,
                collar_override: true,
                exposure: self.frozen_exposure_advice(0),
                white_balance: WhiteBalanceGains::IDENTITY,
            });
        }

        // 2. User-selected privacy shutter modes (while Collar lease is active).
        match self.user_shutter_mode {
            PrivacyShutterMode::SolidColor(color) => {
                fill_solid_rgba8(frame, color);
                self.privacy_frames_emitted = self.privacy_frames_emitted.wrapping_add(1);
                Ok(IspFrameReport {
                    effective_mode: PrivacyShutterMode::SolidColor(color),
                    shutter_enforced: true,
                    collar_override: false,
                    exposure: self.frozen_exposure_advice(0),
                    white_balance: WhiteBalanceGains::IDENTITY,
                })
            }
            PrivacyShutterMode::BlurredMask {
                block_size,
                tint,
                tint_alpha,
            } => {
                apply_blurred_mask_rgba8(frame, width, height, block_size, tint, tint_alpha);
                self.privacy_frames_emitted = self.privacy_frames_emitted.wrapping_add(1);
                Ok(IspFrameReport {
                    effective_mode: PrivacyShutterMode::BlurredMask {
                        block_size,
                        tint,
                        tint_alpha,
                    },
                    shutter_enforced: true,
                    collar_override: false,
                    exposure: self.frozen_exposure_advice(0),
                    white_balance: self.wb_gains,
                })
            }
            PrivacyShutterMode::Live => {
                let exposure = self.estimate_exposure(frame, width, height);
                let white_balance = if self.config.awb_enabled {
                    let gains = self.estimate_white_balance(frame, width, height);
                    gains.apply_rgba8(frame);
                    gains
                } else {
                    self.wb_gains
                };
                Ok(IspFrameReport {
                    effective_mode: PrivacyShutterMode::Live,
                    shutter_enforced: false,
                    collar_override: false,
                    exposure,
                    white_balance,
                })
            }
        }
    }

    fn frozen_exposure_advice(&self, measured_luma: u8) -> ExposureAdvice {
        ExposureAdvice {
            measured_luma,
            target_luma: self.config.target_luma,
            error: 0,
            exposure_ev_q8: 0,
            exposure_time_us: self.exposure_time_us,
            gain_q8: self.gain_q8,
            in_deadband: true,
            converged: false,
        }
    }
}

fn fill_solid_rgba8(frame: &mut [u8], color: [u8; 4]) {
    for px in frame.chunks_exact_mut(4) {
        px.copy_from_slice(&color);
    }
}

fn apply_blurred_mask_rgba8(
    frame: &mut [u8],
    width: usize,
    height: usize,
    block_size: u8,
    tint: [u8; 4],
    tint_alpha: u8,
) {
    let bs = (block_size as usize).max(4);
    let alpha = tint_alpha as u32;
    let inv_alpha = 255u32 - alpha;

    let mut by = 0usize;
    while by < height {
        let y_end = (by + bs).min(height);
        let mut bx = 0usize;
        while bx < width {
            let x_end = (bx + bs).min(width);
            let mut r_sum = 0u64;
            let mut g_sum = 0u64;
            let mut b_sum = 0u64;
            let mut count = 0u64;

            for y in by..y_end {
                let row_off = y * width * 4;
                for x in bx..x_end {
                    let idx = row_off + x * 4;
                    r_sum += frame[idx] as u64;
                    g_sum += frame[idx + 1] as u64;
                    b_sum += frame[idx + 2] as u64;
                    count += 1;
                }
            }

            let avg_r = (r_sum / count.max(1)) as u32;
            let avg_g = (g_sum / count.max(1)) as u32;
            let avg_b = (b_sum / count.max(1)) as u32;

            let out_r = ((avg_r * inv_alpha + tint[0] as u32 * alpha + 127) / 255) as u8;
            let out_g = ((avg_g * inv_alpha + tint[1] as u32 * alpha + 127) / 255) as u8;
            let out_b = ((avg_b * inv_alpha + tint[2] as u32 * alpha + 127) / 255) as u8;
            let out_a = tint[3];
            let block_px = [out_r, out_g, out_b, out_a];

            for y in by..y_end {
                let row_off = y * width * 4;
                for x in bx..x_end {
                    let idx = row_off + x * 4;
                    frame[idx..idx + 4].copy_from_slice(&block_px);
                }
            }

            bx = x_end;
        }
        by = y_end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn ae_converges_dark_and_bright_scenes_and_respects_hysteresis() {
        let mut isp = Isp3aController::new(Isp3aConfig::default());
        let width = 8;
        let height = 8;

        // Simulate a dark scene: at initial 16_666us / 1.0x gain, scene luma is ~32.
        let mut converged = false;
        let mut last_advice = isp.frozen_exposure_advice(0);
        for _ in 0..25 {
            let eff_gain = (last_advice.exposure_time_us as u64 * last_advice.gain_q8 as u64) >> 8;
            let sim_luma = ((32u64 * eff_gain) / 16_666).min(255) as u8;
            let mut frame = vec![0u8; width * height * 4];
            for px in frame.chunks_exact_mut(4) {
                px.copy_from_slice(&[sim_luma, sim_luma, sim_luma, 255]);
            }
            let report = isp.process_rgba8(&mut frame, width, height).unwrap();
            last_advice = report.exposure;
            if last_advice.converged {
                converged = true;
                break;
            }
        }
        assert!(converged, "AE should converge dark scene to target luma");
        assert!(
            (last_advice.measured_luma as i16 - 128).abs() <= 6,
            "final luma {} not within deadband",
            last_advice.measured_luma
        );

        // Verify hysteresis: small jitter (error = 9, between enter=6 and exit=12) keeps exposure steady.
        let settled_exp = last_advice.exposure_time_us;
        let settled_gain = last_advice.gain_q8;
        let mut jitter_frame = vec![0u8; width * height * 4];
        for px in jitter_frame.chunks_exact_mut(4) {
            px.copy_from_slice(&[119, 119, 119, 255]);
        }
        let jitter_report = isp.process_rgba8(&mut jitter_frame, width, height).unwrap();
        assert!(jitter_report.exposure.in_deadband);
        assert_eq!(jitter_report.exposure.exposure_time_us, settled_exp);
        assert_eq!(jitter_report.exposure.gain_q8, settled_gain);

        // Large bright jump (luma = 240) breaks out of hysteresis and reduces exposure.
        let mut bright_frame = vec![0u8; width * height * 4];
        for px in bright_frame.chunks_exact_mut(4) {
            px.copy_from_slice(&[240, 240, 240, 255]);
        }
        let bright_report = isp.process_rgba8(&mut bright_frame, width, height).unwrap();
        assert!(!bright_report.exposure.in_deadband);
        assert!(bright_report.exposure.exposure_time_us < settled_exp);
    }

    #[test]
    fn awb_grey_world_converges_and_neutralizes_color_cast() {
        let mut isp = Isp3aController::new(Isp3aConfig::default());
        let width = 8;
        let height = 8;

        // Strong warm/red cast: R=210, G=120, B=90.
        let mut final_frame = vec![0u8; width * height * 4];
        for _ in 0..16 {
            for px in final_frame.chunks_exact_mut(4) {
                px.copy_from_slice(&[210, 120, 90, 255]);
            }
            isp.process_rgba8(&mut final_frame, width, height).unwrap();
        }

        let gains = isp.current_white_balance();
        assert!(
            gains.r_gain_q8 < 256 && gains.b_gain_q8 > 256,
            "AWB should attenuate red and boost blue: {:?}",
            gains
        );

        // After AWB application, pixel channels should be nearly neutral (R ≈ G ≈ B).
        let r = final_frame[0] as i16;
        let g = final_frame[1] as i16;
        let b = final_frame[2] as i16;
        assert!((r - g).abs() <= 6, "expected R≈G, got R={r}, G={g}");
        assert!((b - g).abs() <= 6, "expected B≈G, got B={b}, G={g}");
        assert_eq!(final_frame[3], 255);
    }

    #[test]
    fn collar_privacy_shutter_revocation_guarantees_zero_pixel_leakage() {
        let privacy_color = [0x11, 0x22, 0x33, 0xFF];
        let mut cfg = Isp3aConfig::default();
        cfg.collar_revoked_color = privacy_color;

        let mut isp = Isp3aController::new(cfg);
        let width = 16;
        let height = 16;

        // Even if user leaves shutter Live or BlurredMask, revoking Collar lease MUST override.
        isp.set_privacy_shutter(PrivacyShutterMode::Live);
        isp.revoke_collar_lease();
        assert!(!isp.is_collar_lease_active());
        assert_eq!(
            isp.effective_shutter_mode(),
            PrivacyShutterMode::SolidColor(privacy_color)
        );

        // Fill buffer with high-entropy "secret" sensor pixels.
        let mut frame = vec![0u8; width * height * 4];
        for (i, px) in frame.chunks_exact_mut(4).enumerate() {
            px[0] = ((i * 73 + 19) & 0xFF) as u8;
            px[1] = ((i * 41 + 97) & 0xFF) as u8;
            px[2] = ((i * 131 + 5) & 0xFF) as u8;
            px[3] = 255;
        }

        let wb_before = isp.current_white_balance();
        let report = isp.process_rgba8(&mut frame, width, height).unwrap();
        assert!(report.shutter_enforced);
        assert!(report.collar_override);
        assert_eq!(report.effective_mode, PrivacyShutterMode::SolidColor(privacy_color));
        assert_eq!(report.white_balance, WhiteBalanceGains::IDENTITY);
        // No side-channel state mutation from sensor pixels:
        assert_eq!(isp.current_white_balance(), wb_before);

        // Every single pixel must strictly equal `privacy_color` (zero leaked sensor pixels).
        for px in frame.chunks_exact(4) {
            assert_eq!(px, &privacy_color);
        }

        // Also verify BlurredMask cannot bypass Collar revocation.
        isp.set_privacy_shutter(PrivacyShutterMode::BlurredMask {
            block_size: 4,
            tint: [0, 0, 0, 255],
            tint_alpha: 64,
        });
        for px in frame.chunks_exact_mut(4) {
            px.copy_from_slice(&[250, 10, 200, 255]);
        }
        let report2 = isp.process_rgba8(&mut frame, width, height).unwrap();
        assert!(report2.collar_override);
        for px in frame.chunks_exact(4) {
            assert_eq!(px, &privacy_color);
        }
        assert_eq!(isp.privacy_frames_emitted(), 2);
    }

    #[test]
    fn user_blurred_mask_obfuscates_fine_detail_when_lease_active() {
        let mut isp = Isp3aController::new(Isp3aConfig::default());
        isp.set_privacy_shutter(PrivacyShutterMode::BlurredMask {
            block_size: 4,
            tint: [20, 20, 40, 255],
            tint_alpha: 128,
        });

        let width = 8;
        let height = 8;
        let mut frame = vec![0u8; width * height * 4];
        // Checkerboard inside each 4x4 block.
        for y in 0..height {
            for x in 0..width {
                let idx = (y * width + x) * 4;
                let v = if (x + y) % 2 == 0 { 255 } else { 0 };
                frame[idx..idx + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }

        let report = isp.process_rgba8(&mut frame, width, height).unwrap();
        assert!(report.shutter_enforced);
        assert!(!report.collar_override);

        // All pixels within the top-left 4x4 block must be identical (checkerboard destroyed).
        let first_px = [frame[0], frame[1], frame[2], frame[3]];
        for y in 0..4 {
            for x in 0..4 {
                let idx = (y * width + x) * 4;
                assert_eq!(&frame[idx..idx + 4], &first_px);
            }
        }
    }

    #[test]
    fn end_to_end_uvc15_to_rgba8_to_isp3a_and_collar_revocation() {
        use crate::uvc15_pipeline::{
            yuy2_to_rgba8, ColorMatrix, UvcFrameAssembler, UvcPacketHeader, UvcPixelFormat,
        };

        let mut asm = UvcFrameAssembler::new(UvcPixelFormat::Yuy2, 1024);
        let mut isp = Isp3aController::new(Isp3aConfig::default());

        // Build a 4x2 YUY2 frame split across two UVC 1.5 packets (16 bytes total).
        let yuy2_payload: [u8; 16] = [
            128, 128, 128, 128, 128, 128, 128, 128, // row 0 (neutral mid-grey)
            128, 128, 128, 128, 128, 128, 128, 128, // row 1
        ];
        let hdr0 = UvcPacketHeader {
            header_len: 0,
            info_bits: 0,
            fid: false,
            eof: false,
            pts: Some(90_000),
            scr: None,
            still_image: false,
            error: false,
            end_of_header: true,
        };
        let hdr1 = UvcPacketHeader {
            eof: true,
            pts: None,
            ..hdr0
        };
        let mut pkt0 = hdr0.encode();
        pkt0.extend_from_slice(&yuy2_payload[..8]);
        let mut pkt1 = hdr1.encode();
        pkt1.extend_from_slice(&yuy2_payload[8..]);

        assert!(asm.push_packet(&pkt0).unwrap().is_none());
        let assembled = asm.push_packet(&pkt1).unwrap().expect("complete YUY2 frame");
        assert_eq!(assembled.data.len(), 16);

        let mut rgba = vec![0u8; 4 * 2 * 4];
        yuy2_to_rgba8(&assembled.data, 4, 2, ColorMatrix::Bt709, &mut rgba).unwrap();

        let live_report = isp.process_rgba8(&mut rgba, 4, 2).unwrap();
        assert!(!live_report.shutter_enforced);
        assert!(live_report.exposure.measured_luma > 100);

        // Collar revokes lease mid-stream -> zero leaked pixels on next frame.
        isp.revoke_collar_lease();
        let revoked_report = isp.process_rgba8(&mut rgba, 4, 2).unwrap();
        assert!(revoked_report.shutter_enforced);
        assert!(revoked_report.collar_override);
        for px in rgba.chunks_exact(4) {
            assert_eq!(px, &isp.config().collar_revoked_color);
        }
    }
}
