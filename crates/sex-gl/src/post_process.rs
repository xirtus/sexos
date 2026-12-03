// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust HDR Post-Processing Pipeline (`#![no_std]` + `alloc`).
//!
//! Provides a composable, zero-dependency HDR post-processing stack targeting
//! `sex-gl`'s [`Rgba8Swapchain`]:
//! 1. **Screen-Space Ambient Occlusion (SSAO)**: depth-buffer horizon-pair
//!    concavity kernel that darkens concave depth corners while keeping flat
//!    and slanted planes unoccluded.
//! 2. **Bright-Pass Bloom + Dual-Pass Kawase Blur**: soft-knee HDR bright-pass
//!    extraction, multi-pass dual Kawase downsample/upsample pyramid, and
//!    additive HDR recombination.
//! 3. **ACES Filmic Tone-Mapping + sRGB Gamma Encode**: sanitizes non-finite
//!    HDR radiance (`NaN` / `±inf`), applies Three.js Stephen Hill RRT+ODT ACES
//!    Filmic tone mapping, and encodes to IEC 61966-2-1 sRGB.
//! 4. **FXAA 3.11-Style Luma-Contrast Edge Anti-Aliasing**: perceptual luma
//!    contrast detection, Sobel horizontal/vertical edge classification, edge
//!    endpoint walk, and subpixel anti-aliasing blend prior to RGBA8 packing.

use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use crate::canvas_gl_bridge::Rgba8Swapchain;
use crate::threejs_materials::{aces_filmic_tone_map, clamp01, linear_to_srgb};

// ============================================================================
// 1. Configuration & Errors
// ============================================================================

/// Error returned when post-processing input buffers do not match dimensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostProcessError {
    /// Width or height is zero.
    ZeroDimensions,
    /// HDR color buffer length does not equal `width * height`.
    ColorBufferLengthMismatch { expected: usize, actual: usize },
    /// Depth buffer length does not equal `width * height`.
    DepthBufferLengthMismatch { expected: usize, actual: usize },
}

impl fmt::Display for PostProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

/// Configuration for [`PostProcessPipeline`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PostProcessConfig {
    /// Enable HDR bright-pass bloom + dual-pass Kawase blur.
    pub bloom_enabled: bool,
    /// Luminance/channel threshold above which pixels contribute to bloom.
    pub bloom_threshold: f32,
    /// Soft-knee transition width around `bloom_threshold`.
    pub bloom_knee: f32,
    /// Additive bloom strength multiplier.
    pub bloom_intensity: f32,
    /// Number of dual-Kawase pyramid levels (1..=6).
    pub bloom_passes: u32,

    /// Enable depth-buffer Screen-Space Ambient Occlusion (SSAO).
    pub ssao_enabled: bool,
    /// Pixel sampling radius for the SSAO horizon kernel.
    pub ssao_radius: i32,
    /// Depth bias preventing self-occlusion on flat or gently curved surfaces.
    pub ssao_bias: f32,
    /// Occlusion darkness strength multiplier.
    pub ssao_intensity: f32,
    /// Maximum depth difference before range-check attenuates occlusion.
    pub ssao_max_range: f32,

    /// Enable FXAA 3.11-style luma-contrast edge anti-aliasing.
    pub fxaa_enabled: bool,
    /// Relative luma contrast threshold (`1/16 = 0.0625` default).
    pub fxaa_edge_threshold: f32,
    /// Minimum absolute luma contrast threshold (`1/32 = 0.0312` default).
    pub fxaa_edge_threshold_min: f32,
    /// Subpixel aliasing blend quality (`0.75` default).
    pub fxaa_subpix_quality: f32,

    /// ACES Filmic exposure multiplier (`1.0` default).
    pub exposure: f32,
    /// Apply IEC 61966-2-1 linear-to-sRGB gamma encode before FXAA & RGBA8 pack.
    pub output_srgb: bool,
}

impl Default for PostProcessConfig {
    fn default() -> Self {
        Self {
            bloom_enabled: true,
            bloom_threshold: 1.0,
            bloom_knee: 0.2,
            bloom_intensity: 0.5,
            bloom_passes: 2,
            ssao_enabled: true,
            ssao_radius: 3,
            ssao_bias: 0.002,
            ssao_intensity: 1.0,
            ssao_max_range: 0.25,
            fxaa_enabled: true,
            fxaa_edge_threshold: 0.0625,
            fxaa_edge_threshold_min: 0.0312,
            fxaa_subpix_quality: 0.75,
            exposure: 1.0,
            output_srgb: true,
        }
    }
}

// ============================================================================
// 2. Numeric & Sampling Helpers
// ============================================================================

/// Sanitizes a single HDR channel to a non-negative finite float suitable for
/// bloom and ACES Filmic tone-mapping.
#[inline]
pub fn sanitize_hdr_channel(x: f32) -> f32 {
    if !x.is_finite() {
        if x.is_infinite() && x.is_sign_positive() {
            65_504.0 // IEEE 754 half-float max finite radiance
        } else {
            0.0
        }
    } else if x < 0.0 {
        0.0
    } else if x > 65_504.0 {
        65_504.0
    } else {
        x
    }
}

/// Sanitizes an HDR RGB triple and applies ACES Filmic tone mapping, always
/// returning finite linear RGB in `[0.0, 1.0]`.
#[inline]
pub fn aces_filmic_safe(hdr_rgb: [f32; 3], exposure: f32) -> [f32; 3] {
    let safe_exp = if exposure.is_finite() && exposure > 0.0 {
        exposure.min(1024.0)
    } else {
        0.0
    };
    let clean = [
        sanitize_hdr_channel(hdr_rgb[0]),
        sanitize_hdr_channel(hdr_rgb[1]),
        sanitize_hdr_channel(hdr_rgb[2]),
    ];
    let mapped = aces_filmic_tone_map(clean, safe_exp);
    [
        if mapped[0].is_finite() { clamp01(mapped[0]) } else { 0.0 },
        if mapped[1].is_finite() { clamp01(mapped[1]) } else { 0.0 },
        if mapped[2].is_finite() { clamp01(mapped[2]) } else { 0.0 },
    ]
}

/// Perceptual sRGB luma used by FXAA 3.11 (`0.299 R + 0.587 G + 0.114 B`).
#[inline]
fn rgb_luma(c: [f32; 3]) -> f32 {
    0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]
}

#[inline]
fn sample_rgb_clamped(buf: &[[f32; 3]], w: usize, h: usize, x: i32, y: i32) -> [f32; 3] {
    let cx = x.clamp(0, w as i32 - 1) as usize;
    let cy = y.clamp(0, h as i32 - 1) as usize;
    buf[cy * w + cx]
}

/// Bilinear sample of an RGB float buffer at continuous pixel-center coordinates
/// `(px, py)` where texel `(0, 0)` sits at `(0.0, 0.0)`.
fn sample_rgb_bilinear(buf: &[[f32; 3]], w: usize, h: usize, px: f32, py: f32) -> [f32; 3] {
    let max_x = (w - 1) as f32;
    let max_y = (h - 1) as f32;
    let cx = px.clamp(0.0, max_x);
    let cy = py.clamp(0.0, max_y);
    let x0 = libm::floorf(cx) as i32;
    let y0 = libm::floorf(cy) as i32;
    let fx = cx - x0 as f32;
    let fy = cy - y0 as f32;

    let c00 = sample_rgb_clamped(buf, w, h, x0, y0);
    let c10 = sample_rgb_clamped(buf, w, h, x0 + 1, y0);
    let c01 = sample_rgb_clamped(buf, w, h, x0, y0 + 1);
    let c11 = sample_rgb_clamped(buf, w, h, x0 + 1, y0 + 1);

    let mut out = [0.0f32; 3];
    for ch in 0..3 {
        let top = c00[ch] + (c10[ch] - c00[ch]) * fx;
        let bot = c01[ch] + (c11[ch] - c01[ch]) * fx;
        out[ch] = top + (bot - top) * fy;
    }
    out
}

// ============================================================================
// 3. PostProcessPipeline
// ============================================================================

/// Pure-Rust HDR post-processing pipeline (SSAO -> Bloom -> ACES + sRGB -> FXAA -> RGBA8).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PostProcessPipeline {
    pub config: PostProcessConfig,
}

impl PostProcessPipeline {
    pub const fn new(config: PostProcessConfig) -> Self {
        Self { config }
    }

    // ---- Stage 1: Screen-Space Ambient Occlusion (SSAO) ----

    /// Computes a per-pixel ambient occlusion factor in `[0.0, 1.0]` from a
    /// depth buffer (`0.0` = near, `1.0` = far) using an 8-direction opposing
    /// horizon-pair concavity kernel.
    ///
    /// Flat planes and uniformly slanted planes produce `AO == 1.0`, while
    /// concave corners/crevices (where surrounding depth is closer to the camera
    /// than the center) produce `AO < 1.0`.
    pub fn compute_ssao_map(&self, width: u32, height: u32, depth: &[f32]) -> Vec<f32> {
        let w = width as usize;
        let h = height as usize;
        let total = w * h;
        if total == 0 || depth.len() < total {
            return vec![1.0; total];
        }

        let radius = self.config.ssao_radius.max(1);
        let bias = self.config.ssao_bias.max(0.0);
        let intensity = self.config.ssao_intensity.max(0.0);
        let max_range = self.config.ssao_max_range.max(1e-4);

        // 4 opposing direction pairs (8 horizon taps per ring)
        const DIRS: [(i32, i32); 4] = [(1, 0), (0, 1), (1, 1), (1, -1)];
        let inner_r = (radius / 2).max(1);
        let rings: [i32; 2] = if inner_r == radius {
            [radius, 0]
        } else {
            [inner_r, radius]
        };

        let sample_depth = |x: i32, y: i32| -> f32 {
            let cx = x.clamp(0, w as i32 - 1) as usize;
            let cy = y.clamp(0, h as i32 - 1) as usize;
            let d = depth[cy * w + cx];
            if d.is_finite() { clamp01(d) } else { 1.0 }
        };

        let mut ao_map = vec![1.0f32; total];
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let idx = (y as usize) * w + (x as usize);
                let d_c = sample_depth(x, y);
                if d_c >= 0.9999 {
                    ao_map[idx] = 1.0;
                    continue;
                }

                let mut occ_sum = 0.0f32;
                let mut weight_sum = 0.0f32;

                for &r in &rings {
                    if r <= 0 {
                        continue;
                    }
                    for &(dx, dy) in &DIRS {
                        let d_pos = sample_depth(x + dx * r, y + dy * r);
                        let d_neg = sample_depth(x - dx * r, y - dy * r);

                        // Concavity relative to the chord connecting opposite horizon taps.
                        // Zero on flat or linearly tilted planes; positive in concave bowls/corners.
                        let avg_neighbor = 0.5 * (d_pos + d_neg);
                        let concavity = d_c - avg_neighbor;
                        if concavity > bias {
                            let max_diff =
                                libm::fabsf(d_c - d_pos).max(libm::fabsf(d_c - d_neg));
                            let range_weight =
                                clamp01(1.0 - ((max_diff - max_range) / max_range).max(0.0));
                            let normalized = clamp01((concavity - bias) / max_range);
                            occ_sum += normalized * range_weight;
                        }
                        weight_sum += 1.0;
                    }
                }

                let occlusion = if weight_sum > 0.0 {
                    (occ_sum / weight_sum) * intensity * 2.5
                } else {
                    0.0
                };
                ao_map[idx] = clamp01(1.0 - occlusion);
            }
        }
        ao_map
    }

    // ---- Stage 2: Bright-Pass Bloom + Dual-Pass Kawase Blur ----

    /// Extracts HDR bright pixels above `bloom_threshold` using a smooth soft-knee
    /// curve.
    pub fn extract_bright_pass(&self, hdr_rgb: &[[f32; 3]]) -> Vec<[f32; 3]> {
        let threshold = self.config.bloom_threshold.max(0.0);
        let knee = self.config.bloom_knee.max(0.0);
        let mut out = Vec::with_capacity(hdr_rgb.len());

        for &c in hdr_rgb {
            let r = sanitize_hdr_channel(c[0]);
            let g = sanitize_hdr_channel(c[1]);
            let b = sanitize_hdr_channel(c[2]);
            let brightness = r.max(g).max(b);
            if brightness <= 1e-6 {
                out.push([0.0, 0.0, 0.0]);
                continue;
            }
            let soft = (brightness - threshold + knee).clamp(0.0, 2.0 * knee);
            let soft_contrib = if knee > 1e-6 {
                (soft * soft) / (4.0 * knee)
            } else {
                0.0
            };
            let contrib = soft_contrib.max(brightness - threshold);
            if contrib <= 0.0 {
                out.push([0.0, 0.0, 0.0]);
            } else {
                let scale = contrib / brightness;
                out.push([r * scale, g * scale, b * scale]);
            }
        }
        out
    }

    /// Dual-Kawase 5-tap downsample pass (center weight 4, four diagonal half-texel
    /// taps weight 1 each, normalized by 8).
    fn kawase_downsample(
        src: &[[f32; 3]],
        sw: usize,
        sh: usize,
        dw: usize,
        dh: usize,
    ) -> Vec<[f32; 3]> {
        let mut dst = vec![[0.0f32; 3]; dw * dh];
        let sx_scale = sw as f32 / dw as f32;
        let sy_scale = sh as f32 / dh as f32;
        for y in 0..dh {
            for x in 0..dw {
                let cx = (x as f32 + 0.5) * sx_scale - 0.5;
                let cy = (y as f32 + 0.5) * sy_scale - 0.5;
                let c = sample_rgb_bilinear(src, sw, sh, cx, cy);
                let d0 = sample_rgb_bilinear(src, sw, sh, cx - 1.0, cy - 1.0);
                let d1 = sample_rgb_bilinear(src, sw, sh, cx + 1.0, cy - 1.0);
                let d2 = sample_rgb_bilinear(src, sw, sh, cx - 1.0, cy + 1.0);
                let d3 = sample_rgb_bilinear(src, sw, sh, cx + 1.0, cy + 1.0);
                let mut px = [0.0f32; 3];
                for ch in 0..3 {
                    px[ch] = (c[ch] * 4.0 + d0[ch] + d1[ch] + d2[ch] + d3[ch]) * 0.125;
                }
                dst[y * dw + x] = px;
            }
        }
        dst
    }

    /// Dual-Kawase 8-tap upsample tent filter (4 cardinal taps weight 1, 4 diagonal
    /// taps weight 2, normalized by 12).
    fn kawase_upsample(
        src: &[[f32; 3]],
        sw: usize,
        sh: usize,
        dw: usize,
        dh: usize,
    ) -> Vec<[f32; 3]> {
        let mut dst = vec![[0.0f32; 3]; dw * dh];
        let sx_scale = sw as f32 / dw as f32;
        let sy_scale = sh as f32 / dh as f32;
        for y in 0..dh {
            for x in 0..dw {
                let cx = (x as f32 + 0.5) * sx_scale - 0.5;
                let cy = (y as f32 + 0.5) * sy_scale - 0.5;

                let n = sample_rgb_bilinear(src, sw, sh, cx, cy - 1.0);
                let s = sample_rgb_bilinear(src, sw, sh, cx, cy + 1.0);
                let e = sample_rgb_bilinear(src, sw, sh, cx + 1.0, cy);
                let w = sample_rgb_bilinear(src, sw, sh, cx - 1.0, cy);

                let nw = sample_rgb_bilinear(src, sw, sh, cx - 0.5, cy - 0.5);
                let ne = sample_rgb_bilinear(src, sw, sh, cx + 0.5, cy - 0.5);
                let sw_p = sample_rgb_bilinear(src, sw, sh, cx - 0.5, cy + 0.5);
                let se = sample_rgb_bilinear(src, sw, sh, cx + 0.5, cy + 0.5);

                let mut px = [0.0f32; 3];
                for ch in 0..3 {
                    px[ch] = (n[ch]
                        + s[ch]
                        + e[ch]
                        + w[ch]
                        + 2.0 * (nw[ch] + ne[ch] + sw_p[ch] + se[ch]))
                        / 12.0;
                }
                dst[y * dw + x] = px;
            }
        }
        dst
    }

    /// Runs the full bright-pass + dual-pass Kawase blur pyramid and returns the
    /// blurred bloom buffer at full resolution `(width, height)`.
    pub fn compute_bloom_buffer(
        &self,
        width: u32,
        height: u32,
        hdr_rgb: &[[f32; 3]],
    ) -> Vec<[f32; 3]> {
        let w = width as usize;
        let h = height as usize;
        if w == 0 || h == 0 || hdr_rgb.len() < w * h {
            return vec![[0.0; 3]; w * h];
        }

        let passes = self.config.bloom_passes.clamp(1, 6) as usize;
        let bright = self.extract_bright_pass(&hdr_rgb[..w * h]);

        // Downsample pyramid
        let mut pyramid: Vec<(usize, usize, Vec<[f32; 3]>)> = Vec::with_capacity(passes + 1);
        pyramid.push((w, h, bright));

        for _ in 0..passes {
            let (pw, ph, ref prev) = *pyramid.last().unwrap();
            let nw = (pw / 2).max(1);
            let nh = (ph / 2).max(1);
            let down = Self::kawase_downsample(prev, pw, ph, nw, nh);
            pyramid.push((nw, nh, down));
        }

        // Upsample back to full resolution, accumulating each mip level
        let mut current = pyramid.pop().unwrap();
        while let Some((tw, th, level_buf)) = pyramid.pop() {
            let up = Self::kawase_upsample(&current.2, current.0, current.1, tw, th);
            let mut combined = Vec::with_capacity(tw * th);
            for i in 0..(tw * th) {
                combined.push([
                    up[i][0] + level_buf[i][0] * 0.5,
                    up[i][1] + level_buf[i][1] * 0.5,
                    up[i][2] + level_buf[i][2] * 0.5,
                ]);
            }
            current = (tw, th, combined);
        }

        current.2
    }

    // ---- Stage 3: FXAA 3.11-Style Luma-Contrast Edge Anti-Aliasing ----

    /// Applies FXAA 3.11-style luma-contrast edge anti-aliasing to a display-space
    /// LDR RGB buffer (`[0.0, 1.0]`).
    pub fn apply_fxaa(&self, width: u32, height: u32, ldr_rgb: &[[f32; 3]]) -> Vec<[f32; 3]> {
        let w = width as usize;
        let h = height as usize;
        if w == 0 || h == 0 || ldr_rgb.len() < w * h {
            return ldr_rgb.to_vec();
        }

        let edge_thresh = self.config.fxaa_edge_threshold.max(0.0);
        let edge_thresh_min = self.config.fxaa_edge_threshold_min.max(0.0);
        let subpix_quality = clamp01(self.config.fxaa_subpix_quality);

        // Precompute perceptual luma map
        let mut luma = Vec::with_capacity(w * h);
        for &c in &ldr_rgb[..w * h] {
            luma.push(rgb_luma(c));
        }
        let luma_at = |x: i32, y: i32| -> f32 {
            let cx = x.clamp(0, w as i32 - 1) as usize;
            let cy = y.clamp(0, h as i32 - 1) as usize;
            luma[cy * w + cx]
        };

        let mut out = Vec::with_capacity(w * h);
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let idx = (y as usize) * w + (x as usize);
                let l_m = luma[idx];
                let l_n = luma_at(x, y - 1);
                let l_s = luma_at(x, y + 1);
                let l_w = luma_at(x - 1, y);
                let l_e = luma_at(x + 1, y);

                let l_min = l_m.min(l_n.min(l_s).min(l_w.min(l_e)));
                let l_max = l_m.max(l_n.max(l_s).max(l_w.max(l_e)));
                let l_range = l_max - l_min;

                if l_range < edge_thresh_min.max(l_max * edge_thresh) {
                    out.push(ldr_rgb[idx]);
                    continue;
                }

                let l_nw = luma_at(x - 1, y - 1);
                let l_ne = luma_at(x + 1, y - 1);
                let l_sw = luma_at(x - 1, y + 1);
                let l_se = luma_at(x + 1, y + 1);

                // Sobel-weighted horizontal vs vertical edge detection
                let edge_horz = libm::fabsf(l_nw + l_ne - 2.0 * l_n)
                    + 2.0 * libm::fabsf(l_w + l_e - 2.0 * l_m)
                    + libm::fabsf(l_sw + l_se - 2.0 * l_s);
                let edge_vert = libm::fabsf(l_nw + l_sw - 2.0 * l_w)
                    + 2.0 * libm::fabsf(l_n + l_s - 2.0 * l_m)
                    + libm::fabsf(l_ne + l_se - 2.0 * l_e);
                let is_horizontal = edge_horz >= edge_vert;

                // Pick perpendicular step direction toward steeper gradient
                let (l1, l2) = if is_horizontal { (l_n, l_s) } else { (l_w, l_e) };
                let grad1 = libm::fabsf(l1 - l_m);
                let grad2 = libm::fabsf(l2 - l_m);
                let step_sign: f32 = if grad1 >= grad2 { -1.0 } else { 1.0 };
                let grad_scaled = 0.25 * grad1.max(grad2);
                let luma_local_avg = 0.5 * (l_m + if grad1 >= grad2 { l1 } else { l2 });

                // Walk along edge in both directions to estimate span endpoints
                let (tangent_x, tangent_y) = if is_horizontal { (1.0f32, 0.0f32) } else { (0.0f32, 1.0f32) };
                let (perp_x, perp_y) = if is_horizontal { (0.0f32, step_sign) } else { (step_sign, 0.0f32) };

                let base_x = x as f32 + perp_x * 0.5;
                let base_y = y as f32 + perp_y * 0.5;

                let mut dist_neg = 1.0f32;
                let mut dist_pos = 1.0f32;
                let mut end_neg_luma = 0.0f32;
                let mut end_pos_luma = 0.0f32;

                const MAX_STEPS: usize = 4;
                for step in 1..=MAX_STEPS {
                    let s = step as f32;
                    let c_neg = sample_rgb_bilinear(
                        ldr_rgb,
                        w,
                        h,
                        base_x - tangent_x * s,
                        base_y - tangent_y * s,
                    );
                    end_neg_luma = rgb_luma(c_neg) - luma_local_avg;
                    dist_neg = s;
                    if libm::fabsf(end_neg_luma) >= grad_scaled {
                        break;
                    }
                }
                for step in 1..=MAX_STEPS {
                    let s = step as f32;
                    let c_pos = sample_rgb_bilinear(
                        ldr_rgb,
                        w,
                        h,
                        base_x + tangent_x * s,
                        base_y + tangent_y * s,
                    );
                    end_pos_luma = rgb_luma(c_pos) - luma_local_avg;
                    dist_pos = s;
                    if libm::fabsf(end_pos_luma) >= grad_scaled {
                        break;
                    }
                }

                let is_center_smaller = l_m < luma_local_avg;
                let closer_neg = dist_neg < dist_pos;
                let correct_variation = if closer_neg {
                    (end_neg_luma < 0.0) != is_center_smaller
                } else {
                    (end_pos_luma < 0.0) != is_center_smaller
                };
                let span = (dist_neg + dist_pos).max(1e-5);
                let min_dist = dist_neg.min(dist_pos);
                let edge_blend = if correct_variation {
                    clamp01(0.5 - min_dist / span)
                } else {
                    0.0
                };

                // Subpixel aliasing blend (FXAA 3.11 3x3 low-pass filter)
                let luma_avg =
                    (2.0 * (l_n + l_s + l_w + l_e) + l_nw + l_ne + l_sw + l_se) / 12.0;
                let subpix_raw = clamp01(libm::fabsf(luma_avg - l_m) / l_range.max(1e-5));
                let subpix_smooth = (-2.0 * subpix_raw + 3.0) * subpix_raw * subpix_raw;
                let subpix_blend = subpix_smooth * subpix_smooth * subpix_quality;

                let final_blend = edge_blend.max(subpix_blend);
                let sample_x = x as f32 + perp_x * final_blend;
                let sample_y = y as f32 + perp_y * final_blend;
                out.push(sample_rgb_bilinear(ldr_rgb, w, h, sample_x, sample_y));
            }
        }
        out
    }

    // ---- Full Pipeline Execution ----

    /// Runs the configured post-processing stack on an HDR RGBA float buffer
    /// (with optional depth buffer for SSAO) and returns tightly packed RGBA8 bytes.
    pub fn execute(
        &self,
        width: u32,
        height: u32,
        hdr_rgba: &[[f32; 4]],
        depth: Option<&[f32]>,
    ) -> Result<Vec<u8>, PostProcessError> {
        let w = width as usize;
        let h = height as usize;
        if w == 0 || h == 0 {
            return Err(PostProcessError::ZeroDimensions);
        }
        let pixel_count = w * h;
        if hdr_rgba.len() != pixel_count {
            return Err(PostProcessError::ColorBufferLengthMismatch {
                expected: pixel_count,
                actual: hdr_rgba.len(),
            });
        }
        if let Some(d) = depth {
            if d.len() != pixel_count {
                return Err(PostProcessError::DepthBufferLengthMismatch {
                    expected: pixel_count,
                    actual: d.len(),
                });
            }
        }

        // Sanitize input HDR RGB and preserve alpha
        let mut hdr_rgb = Vec::with_capacity(pixel_count);
        let mut alphas = Vec::with_capacity(pixel_count);
        for &px in hdr_rgba {
            hdr_rgb.push([
                sanitize_hdr_channel(px[0]),
                sanitize_hdr_channel(px[1]),
                sanitize_hdr_channel(px[2]),
            ]);
            alphas.push(if px[3].is_finite() { clamp01(px[3]) } else { 1.0 });
        }

        // 1. SSAO
        if self.config.ssao_enabled {
            if let Some(d) = depth {
                let ao = self.compute_ssao_map(width, height, d);
                for (px, &factor) in hdr_rgb.iter_mut().zip(ao.iter()) {
                    px[0] *= factor;
                    px[1] *= factor;
                    px[2] *= factor;
                }
            }
        }

        // 2. Bloom (bright-pass + dual-pass Kawase blur + additive combine)
        if self.config.bloom_enabled && self.config.bloom_intensity > 0.0 {
            let bloom = self.compute_bloom_buffer(width, height, &hdr_rgb);
            let k = self.config.bloom_intensity.max(0.0);
            for (px, &b) in hdr_rgb.iter_mut().zip(bloom.iter()) {
                px[0] += b[0] * k;
                px[1] += b[1] * k;
                px[2] += b[2] * k;
            }
        }

        // 3. ACES Filmic tone-mapping + optional sRGB gamma encode
        let mut display_rgb = Vec::with_capacity(pixel_count);
        for &px in &hdr_rgb {
            let mapped = aces_filmic_safe(px, self.config.exposure);
            let encoded = if self.config.output_srgb {
                linear_to_srgb(mapped)
            } else {
                mapped
            };
            display_rgb.push(encoded);
        }

        // 4. FXAA 3.11-style luma-contrast edge anti-aliasing
        let final_rgb = if self.config.fxaa_enabled {
            self.apply_fxaa(width, height, &display_rgb)
        } else {
            display_rgb
        };

        // 5. Pack into RGBA8
        let mut rgba8 = Vec::with_capacity(pixel_count * 4);
        let to_u8 = |v: f32| (clamp01(v) * 255.0 + 0.5) as u8;
        for (rgb, a) in final_rgb.into_iter().zip(alphas.into_iter()) {
            rgba8.push(to_u8(rgb[0]));
            rgba8.push(to_u8(rgb[1]));
            rgba8.push(to_u8(rgb[2]));
            rgba8.push(to_u8(a));
        }
        Ok(rgba8)
    }

    /// Executes the HDR post-processing stack using `swapchain`'s backing size and
    /// depth buffer, writing the resulting RGBA8 frame directly into the swapchain's
    /// backbuffer (marking it dirty for `present()`).
    pub fn execute_into_swapchain(
        &self,
        hdr_rgba: &[[f32; 4]],
        swapchain: &mut Rgba8Swapchain,
    ) -> Result<(), PostProcessError> {
        let (w, h) = swapchain.backing_size();
        let depth_opt = if self.config.ssao_enabled {
            Some(swapchain.depth_buffer())
        } else {
            None
        };
        let rgba8 = self.execute(w, h, hdr_rgba, depth_opt)?;
        let back = swapchain.back_buffer_rgba8_mut();
        back.copy_from_slice(&rgba8);
        Ok(())
    }
}

// ============================================================================
// 4. Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bloom_creates_halo_around_hdr_highlight_and_ignores_subthreshold() {
        let w = 16u32;
        let h = 16u32;
        let mut hdr = vec![[0.0f32, 0.0, 0.0, 1.0]; (w * h) as usize];
        // Bright HDR light source at center (8, 8)
        hdr[(8 * w + 8) as usize] = [10.0, 6.0, 2.0, 1.0];

        let cfg = PostProcessConfig {
            bloom_enabled: true,
            bloom_threshold: 1.0,
            bloom_knee: 0.1,
            bloom_intensity: 0.8,
            bloom_passes: 2,
            ssao_enabled: false,
            fxaa_enabled: false,
            exposure: 1.0,
            output_srgb: true,
            ..PostProcessConfig::default()
        };
        let pipe = PostProcessPipeline::new(cfg);

        // With bloom enabled, neighbors of (8, 8) receive a glowing halo
        let rgba_bloom = pipe.execute(w, h, &hdr, None).unwrap();
        let neighbor_off = ((8 * w + 9) as usize) * 4;
        let far_off = ((8 * w + 10) as usize) * 4;
        assert!(
            rgba_bloom[neighbor_off] > 20,
            "expected bright bloom halo at neighbor, got R={}",
            rgba_bloom[neighbor_off]
        );
        assert!(
            rgba_bloom[far_off] > 0 && rgba_bloom[far_off] < rgba_bloom[neighbor_off],
            "expected decaying bloom halo at distance 2"
        );

        // Without bloom, neighbors stay completely black
        let pipe_no_bloom = PostProcessPipeline::new(PostProcessConfig {
            bloom_enabled: false,
            ..cfg
        });
        let rgba_plain = pipe_no_bloom.execute(w, h, &hdr, None).unwrap();
        assert_eq!(rgba_plain[neighbor_off], 0);

        // Sub-threshold scene produces zero bright-pass energy
        let dim_hdr = vec![[0.4f32, 0.4, 0.4]; (w * h) as usize];
        let bright = pipe.extract_bright_pass(&dim_hdr);
        assert!(bright.iter().all(|c| *c == [0.0, 0.0, 0.0]));
    }

    #[test]
    fn fxaa_smooths_jagged_diagonal_edge_while_preserving_flat_regions() {
        let w = 16u32;
        let h = 16u32;
        let mut ldr = vec![[0.0f32; 3]; (w * h) as usize];
        // Hard binary diagonal step: white where x > y, black where x <= y
        for y in 0..h {
            for x in 0..w {
                if x > y {
                    ldr[(y * w + x) as usize] = [1.0, 1.0, 1.0];
                }
            }
        }

        let pipe = PostProcessPipeline::new(PostProcessConfig {
            fxaa_enabled: true,
            ..PostProcessConfig::default()
        });
        let aa = pipe.apply_fxaa(w, h, &ldr);

        // Flat black corner (1, 14) and flat white corner (14, 1) remain untouched
        assert_eq!(aa[(14 * w + 1) as usize], [0.0, 0.0, 0.0]);
        assert_eq!(aa[(1 * w + 14) as usize], [1.0, 1.0, 1.0]);

        // Diagonal edge pixels should be blended into intermediate gray values
        let mut smoothed_count = 0usize;
        for i in 2..14 {
            let on_edge = aa[(i * w + i) as usize][0];
            let next_edge = aa[(i * w + i + 1) as usize][0];
            if (on_edge > 0.02 && on_edge < 0.98) || (next_edge > 0.02 && next_edge < 0.98) {
                smoothed_count += 1;
            }
        }
        assert!(
            smoothed_count >= 10,
            "expected FXAA to smooth diagonal edge, only smoothed {smoothed_count} pixels"
        );
    }

    #[test]
    fn ssao_darkens_concave_depth_corner_and_leaves_flat_planes_unoccluded() {
        let w = 16u32;
        let h = 16u32;
        let pipe = PostProcessPipeline::new(PostProcessConfig {
            ssao_enabled: true,
            ssao_radius: 2,
            ssao_bias: 0.002,
            ssao_intensity: 1.2,
            ssao_max_range: 0.3,
            ..PostProcessConfig::default()
        });

        // 1. Flat plane at constant depth 0.5 -> AO = 1.0 everywhere
        let flat_depth = vec![0.5f32; (w * h) as usize];
        let flat_ao = pipe.compute_ssao_map(w, h, &flat_depth);
        assert!(flat_ao.iter().all(|&v| (v - 1.0).abs() < 1e-5));

        // 2. Linearly slanted plane -> AO = 1.0 in interior
        let mut slant_depth = vec![0.5f32; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                slant_depth[(y * w + x) as usize] = 0.2 + 0.02 * (x as f32) + 0.01 * (y as f32);
            }
        }
        let slant_ao = pipe.compute_ssao_map(w, h, &slant_depth);
        assert!(
            (slant_ao[(8 * w + 8) as usize] - 1.0).abs() < 1e-4,
            "slanted flat plane should not self-occlude, got {}",
            slant_ao[(8 * w + 8) as usize]
        );

        // 3. Concave depth corner / bowl: center (8, 8) is deeper (0.65) than surrounding walls
        let mut concave_depth = vec![0.45f32; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let dx = x as f32 - 8.0;
                let dy = y as f32 - 8.0;
                let dist = libm::sqrtf(dx * dx + dy * dy);
                concave_depth[(y * w + x) as usize] = (0.65 - 0.04 * dist).clamp(0.35, 0.65);
            }
        }
        let concave_ao = pipe.compute_ssao_map(w, h, &concave_depth);
        let center_ao = concave_ao[(8 * w + 8) as usize];
        assert!(
            center_ao < 0.85,
            "expected concave corner to be darkened by SSAO, got AO={center_ao}"
        );

        // Verify end-to-end HDR darkening in pipeline execution
        let hdr = vec![[0.6, 0.6, 0.6, 1.0]; (w * h) as usize];
        let mut no_ssao_cfg = pipe.config;
        no_ssao_cfg.ssao_enabled = false;
        no_ssao_cfg.bloom_enabled = false;
        no_ssao_cfg.fxaa_enabled = false;
        let mut with_ssao_cfg = no_ssao_cfg;
        with_ssao_cfg.ssao_enabled = true;

        let lit_rgba = PostProcessPipeline::new(no_ssao_cfg)
            .execute(w, h, &hdr, Some(&concave_depth))
            .unwrap();
        let occ_rgba = PostProcessPipeline::new(with_ssao_cfg)
            .execute(w, h, &hdr, Some(&concave_depth))
            .unwrap();
        let center_off = ((8 * w + 8) as usize) * 4;
        assert!(
            occ_rgba[center_off] < lit_rgba[center_off],
            "SSAO should darken RGBA8 corner pixel ({} vs {})",
            occ_rgba[center_off],
            lit_rgba[center_off]
        );
    }

    #[test]
    fn aces_filmic_output_is_always_finite_and_writes_swapchain() {
        // Test pathological inputs: NaN, +/-inf, negative, huge HDR
        let cases: [[f32; 3]; 6] = [
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [1000.0, 5000.0, 50_000.0],
            [-5.0, f32::NAN, f32::NEG_INFINITY],
            [f32::INFINITY, f32::INFINITY, f32::INFINITY],
            [0.18, 0.5, 2.5],
        ];
        for c in cases {
            let mapped = aces_filmic_safe(c, 1.0);
            for ch in mapped {
                assert!(ch.is_finite(), "ACES produced non-finite value for {c:?}");
                assert!(
                    (0.0..=1.0).contains(&ch),
                    "ACES value out of [0, 1]: {ch} for {c:?}"
                );
            }
        }

        // End-to-end write into Rgba8Swapchain
        let mut swapchain = Rgba8Swapchain::new(8, 8, 1.0).unwrap();
        let mut hdr = vec![[0.5, 0.25, 0.1, 1.0]; 64];
        hdr[0] = [f32::NAN, f32::INFINITY, -10.0, 1.0];
        hdr[36] = [25.0, 20.0, 15.0, 1.0];

        let pipe = PostProcessPipeline::default();
        pipe.execute_into_swapchain(&hdr, &mut swapchain)
            .expect("swapchain post-process should succeed");
        assert!(swapchain.is_dirty());
        assert!(swapchain.present(false));

        let center_px = swapchain.front_pixel(4, 4).unwrap();
        assert_eq!(center_px[3], 255);
        assert!(center_px[0] > 180, "bright HDR center should tone-map bright");
    }
}
