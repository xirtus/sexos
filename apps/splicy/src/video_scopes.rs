// SPDX-License-Identifier: GPL-3.0-only
//! Broadcast video scopes (Luma Waveform, RGB Parade, CbCr Vectorscope) for Splicy.
//!
//! Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` scope analyzer supporting
//! Rec.709 and Rec.2020 color matrices over both `RGBA8888` and scene/linear `f32` RGB frames:
//! - [`LumaWaveform`]: horizontal columns × vertical IRE bins (`0..100 IRE` plus
//!   sub-black and super-white headroom) with per-column peak/min/average traces.
//! - [`RgbParade`]: side-by-side R, G, B column histograms and peak/average traces.
//! - [`CbCrVectorscope`]: 2D Cb/Cr graticule plot with Rec.709/Rec.2020 75% & 100%
//!   color target boxes (`R`, `Mg`, `B`, `Cy`, `G`, `Yl`), I-line skin-tone indicator
//!   angle (`123.0°`), and broadcast gamut-violation counter.

use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::PI;

/// Default minimum IRE displayed on waveform/parade scopes (sub-black headroom).
pub const DEFAULT_MIN_IRE: f32 = -10.0;
/// Default maximum IRE displayed on waveform/parade scopes (super-white headroom).
pub const DEFAULT_MAX_IRE: f32 = 110.0;
/// Broadcast NTSC/ITU skin-tone I-line angle in the Cb-Cr plane (degrees from `+Cb` axis).
pub const SKIN_TONE_I_LINE_DEG: f32 = 123.0;
/// Default tolerance radius (in Cb/Cr units) around each vectorscope target box center.
pub const DEFAULT_TARGET_BOX_TOLERANCE: f32 = 0.035;

/// Video color space defining the RGB -> Y'CbCr matrix coefficients.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSpace {
    /// ITU-R BT.709 (`Kr = 0.2126, Kg = 0.7152, Kb = 0.0722`).
    Rec709,
    /// ITU-R BT.2020 (`Kr = 0.2627, Kg = 0.6780, Kb = 0.0593`).
    Rec2020,
}

impl ColorSpace {
    /// Returns `(Kr, Kg, Kb)` luma matrix weights.
    #[inline]
    pub const fn luma_weights(self) -> (f32, f32, f32) {
        match self {
            ColorSpace::Rec709 => (0.2126, 0.7152, 0.0722),
            ColorSpace::Rec2020 => (0.2627, 0.6780, 0.0593),
        }
    }

    /// Converts normalized RGB to `(Y, Cb, Cr)` where legal `[0, 1]` RGB maps to
    /// `Y in [0, 1]` and `Cb, Cr in [-0.5, +0.5]`.
    #[inline]
    pub fn rgb_to_ycbcr(self, rgb: [f32; 3]) -> (f32, f32, f32) {
        let (kr, kg, kb) = self.luma_weights();
        let r = rgb[0];
        let g = rgb[1];
        let b = rgb[2];
        let y = kr * r + kg * g + kb * b;
        let cb = (b - y) / (2.0 * (1.0 - kb));
        let cr = (r - y) / (2.0 * (1.0 - kr));
        (y, cb, cr)
    }

    /// Computes normalized luma `Y` (where `1.0 == 100 IRE`).
    #[inline]
    pub fn rgb_to_luma(self, rgb: [f32; 3]) -> f32 {
        let (kr, kg, kb) = self.luma_weights();
        kr * rgb[0] + kg * rgb[1] + kb * rgb[2]
    }
}

/// Errors returned when computing video scopes on invalid inputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScopeError {
    /// Frame dimensions or requested scope grid dimensions were zero.
    InvalidDimensions,
    /// Frame buffer length did not match `width * height * stride`.
    BufferLengthMismatch { expected: usize, actual: usize },
    /// IRE range had `max_ire <= min_ire` or non-finite bounds.
    InvalidIreRange,
}

/// Broadcast Luma Waveform scope: columns × vertical IRE bins with peak/min/average traces.
#[derive(Clone, Debug, PartialEq)]
pub struct LumaWaveform {
    pub color_space: ColorSpace,
    pub columns: usize,
    pub bins: usize,
    pub min_ire: f32,
    pub max_ire: f32,
    /// Column-major bin counts (`grid[col * bins + bin]`).
    pub grid: Vec<u32>,
    /// Maximum IRE observed in each column.
    pub peak_ire: Vec<f32>,
    /// Minimum IRE observed in each column.
    pub min_ire_trace: Vec<f32>,
    /// Mean IRE observed in each column.
    pub avg_ire: Vec<f32>,
    /// Count of pixels below `0.0 IRE` (sub-black).
    pub sub_black_pixels: u64,
    /// Count of pixels above `100.0 IRE` (super-white).
    pub super_white_pixels: u64,
    /// Total finite pixels accumulated.
    pub total_pixels: u64,
}

impl LumaWaveform {
    /// Computes a [`LumaWaveform`] from an `RGBA8888` frame using default `-10..110 IRE` headroom.
    pub fn from_rgba8(
        rgba: &[u8],
        width: u32,
        height: u32,
        columns: usize,
        bins: usize,
        color_space: ColorSpace,
    ) -> Result<Self, ScopeError> {
        Self::from_rgba8_range(
            rgba,
            width,
            height,
            columns,
            bins,
            DEFAULT_MIN_IRE,
            DEFAULT_MAX_IRE,
            color_space,
        )
    }

    /// Computes a [`LumaWaveform`] from an `RGBA8888` frame with a custom IRE range.
    #[allow(clippy::too_many_arguments)]
    pub fn from_rgba8_range(
        rgba: &[u8],
        width: u32,
        height: u32,
        columns: usize,
        bins: usize,
        min_ire: f32,
        max_ire: f32,
        color_space: ColorSpace,
    ) -> Result<Self, ScopeError> {
        let w = width as usize;
        let h = height as usize;
        validate_frame_and_scope(w, h, columns, bins, min_ire, max_ire)?;
        let expected = w.saturating_mul(h).saturating_mul(4);
        if rgba.len() != expected {
            return Err(ScopeError::BufferLengthMismatch {
                expected,
                actual: rgba.len(),
            });
        }

        let mut acc = WaveformAccum::new(columns, bins, min_ire, max_ire);
        for y in 0..h {
            let row = y * w * 4;
            for x in 0..w {
                let col = (x * columns) / w;
                let idx = row + x * 4;
                let rgb = [
                    rgba[idx] as f32 / 255.0,
                    rgba[idx + 1] as f32 / 255.0,
                    rgba[idx + 2] as f32 / 255.0,
                ];
                let ire = color_space.rgb_to_luma(rgb) * 100.0;
                acc.push(col, ire);
            }
        }
        Ok(acc.finish(color_space))
    }

    /// Computes a [`LumaWaveform`] from a floating-point linear/wide-range RGB frame
    /// (values `< 0.0` register as sub-black `< 0 IRE`; values `> 1.0` register as super-white `> 100 IRE`).
    pub fn from_linear_rgb(
        rgb_pixels: &[[f32; 3]],
        width: u32,
        height: u32,
        columns: usize,
        bins: usize,
        color_space: ColorSpace,
    ) -> Result<Self, ScopeError> {
        Self::from_linear_rgb_range(
            rgb_pixels,
            width,
            height,
            columns,
            bins,
            DEFAULT_MIN_IRE,
            DEFAULT_MAX_IRE,
            color_space,
        )
    }

    /// Computes a [`LumaWaveform`] from a floating-point RGB frame with custom IRE range.
    #[allow(clippy::too_many_arguments)]
    pub fn from_linear_rgb_range(
        rgb_pixels: &[[f32; 3]],
        width: u32,
        height: u32,
        columns: usize,
        bins: usize,
        min_ire: f32,
        max_ire: f32,
        color_space: ColorSpace,
    ) -> Result<Self, ScopeError> {
        let w = width as usize;
        let h = height as usize;
        validate_frame_and_scope(w, h, columns, bins, min_ire, max_ire)?;
        let expected = w.saturating_mul(h);
        if rgb_pixels.len() != expected {
            return Err(ScopeError::BufferLengthMismatch {
                expected,
                actual: rgb_pixels.len(),
            });
        }

        let mut acc = WaveformAccum::new(columns, bins, min_ire, max_ire);
        for y in 0..h {
            let row = y * w;
            for x in 0..w {
                let col = (x * columns) / w;
                let rgb = rgb_pixels[row + x];
                if rgb[0].is_finite() && rgb[1].is_finite() && rgb[2].is_finite() {
                    let ire = color_space.rgb_to_luma(rgb) * 100.0;
                    acc.push(col, ire);
                }
            }
        }
        Ok(acc.finish(color_space))
    }

    /// Maps an IRE value to its vertical bin index `0..self.bins`.
    #[inline]
    pub fn ire_to_bin(&self, ire: f32) -> usize {
        ire_to_bin_index(ire, self.min_ire, self.max_ire, self.bins)
    }

    /// Returns the pixel count at `(col, bin)`, or `0` if out of bounds.
    #[inline]
    pub fn bin_count(&self, col: usize, bin: usize) -> u32 {
        if col < self.columns && bin < self.bins {
            self.grid[col * self.bins + bin]
        } else {
            0
        }
    }
}

/// Broadcast RGB Parade scope: side-by-side Red, Green, and Blue column histograms.
#[derive(Clone, Debug, PartialEq)]
pub struct RgbParade {
    pub columns_per_channel: usize,
    pub bins: usize,
    pub min_ire: f32,
    pub max_ire: f32,
    pub r_grid: Vec<u32>,
    pub g_grid: Vec<u32>,
    pub b_grid: Vec<u32>,
    pub r_peak_ire: Vec<f32>,
    pub g_peak_ire: Vec<f32>,
    pub b_peak_ire: Vec<f32>,
    pub r_avg_ire: Vec<f32>,
    pub g_avg_ire: Vec<f32>,
    pub b_avg_ire: Vec<f32>,
    pub total_pixels: u64,
}

impl RgbParade {
    /// Computes an [`RgbParade`] from an `RGBA8888` frame.
    pub fn from_rgba8(
        rgba: &[u8],
        width: u32,
        height: u32,
        columns_per_channel: usize,
        bins: usize,
    ) -> Result<Self, ScopeError> {
        let w = width as usize;
        let h = height as usize;
        validate_frame_and_scope(
            w,
            h,
            columns_per_channel,
            bins,
            DEFAULT_MIN_IRE,
            DEFAULT_MAX_IRE,
        )?;
        let expected = w.saturating_mul(h).saturating_mul(4);
        if rgba.len() != expected {
            return Err(ScopeError::BufferLengthMismatch {
                expected,
                actual: rgba.len(),
            });
        }

        let mut r_acc = ChannelAccum::new(columns_per_channel, bins, DEFAULT_MIN_IRE, DEFAULT_MAX_IRE);
        let mut g_acc = ChannelAccum::new(columns_per_channel, bins, DEFAULT_MIN_IRE, DEFAULT_MAX_IRE);
        let mut b_acc = ChannelAccum::new(columns_per_channel, bins, DEFAULT_MIN_IRE, DEFAULT_MAX_IRE);
        let mut total = 0u64;

        for y in 0..h {
            let row = y * w * 4;
            for x in 0..w {
                let col = (x * columns_per_channel) / w;
                let idx = row + x * 4;
                r_acc.push(col, (rgba[idx] as f32 / 255.0) * 100.0);
                g_acc.push(col, (rgba[idx + 1] as f32 / 255.0) * 100.0);
                b_acc.push(col, (rgba[idx + 2] as f32 / 255.0) * 100.0);
                total += 1;
            }
        }

        Ok(Self::from_accums(
            columns_per_channel,
            bins,
            DEFAULT_MIN_IRE,
            DEFAULT_MAX_IRE,
            r_acc,
            g_acc,
            b_acc,
            total,
        ))
    }

    /// Computes an [`RgbParade`] from a floating-point RGB frame.
    pub fn from_linear_rgb(
        rgb_pixels: &[[f32; 3]],
        width: u32,
        height: u32,
        columns_per_channel: usize,
        bins: usize,
    ) -> Result<Self, ScopeError> {
        let w = width as usize;
        let h = height as usize;
        validate_frame_and_scope(
            w,
            h,
            columns_per_channel,
            bins,
            DEFAULT_MIN_IRE,
            DEFAULT_MAX_IRE,
        )?;
        let expected = w.saturating_mul(h);
        if rgb_pixels.len() != expected {
            return Err(ScopeError::BufferLengthMismatch {
                expected,
                actual: rgb_pixels.len(),
            });
        }

        let mut r_acc = ChannelAccum::new(columns_per_channel, bins, DEFAULT_MIN_IRE, DEFAULT_MAX_IRE);
        let mut g_acc = ChannelAccum::new(columns_per_channel, bins, DEFAULT_MIN_IRE, DEFAULT_MAX_IRE);
        let mut b_acc = ChannelAccum::new(columns_per_channel, bins, DEFAULT_MIN_IRE, DEFAULT_MAX_IRE);
        let mut total = 0u64;

        for y in 0..h {
            let row = y * w;
            for x in 0..w {
                let col = (x * columns_per_channel) / w;
                let rgb = rgb_pixels[row + x];
                if rgb[0].is_finite() && rgb[1].is_finite() && rgb[2].is_finite() {
                    r_acc.push(col, rgb[0] * 100.0);
                    g_acc.push(col, rgb[1] * 100.0);
                    b_acc.push(col, rgb[2] * 100.0);
                    total += 1;
                }
            }
        }

        Ok(Self::from_accums(
            columns_per_channel,
            bins,
            DEFAULT_MIN_IRE,
            DEFAULT_MAX_IRE,
            r_acc,
            g_acc,
            b_acc,
            total,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn from_accums(
        columns_per_channel: usize,
        bins: usize,
        min_ire: f32,
        max_ire: f32,
        r_acc: ChannelAccum,
        g_acc: ChannelAccum,
        b_acc: ChannelAccum,
        total_pixels: u64,
    ) -> Self {
        let (r_grid, r_peak_ire, r_avg_ire) = r_acc.finish();
        let (g_grid, g_peak_ire, g_avg_ire) = g_acc.finish();
        let (b_grid, b_peak_ire, b_avg_ire) = b_acc.finish();
        Self {
            columns_per_channel,
            bins,
            min_ire,
            max_ire,
            r_grid,
            g_grid,
            b_grid,
            r_peak_ire,
            g_peak_ire,
            b_peak_ire,
            r_avg_ire,
            g_avg_ire,
            b_avg_ire,
            total_pixels,
        }
    }

    /// Total horizontal width of the side-by-side R | G | B parade (`3 * columns_per_channel`).
    #[inline]
    pub const fn side_by_side_width(&self) -> usize {
        self.columns_per_channel * 3
    }

    /// Samples the combined side-by-side parade at `(parade_col, bin)`.
    /// Returns `Some((channel_idx, count))` where `0 = R`, `1 = G`, `2 = B`.
    #[inline]
    pub fn sample_parade(&self, parade_col: usize, bin: usize) -> Option<(u8, u32)> {
        if bin >= self.bins || parade_col >= self.side_by_side_width() {
            return None;
        }
        let ch = parade_col / self.columns_per_channel;
        let local_col = parade_col % self.columns_per_channel;
        let idx = local_col * self.bins + bin;
        let count = match ch {
            0 => self.r_grid[idx],
            1 => self.g_grid[idx],
            _ => self.b_grid[idx],
        };
        Some((ch as u8, count))
    }

    /// Maps an IRE value to its vertical bin index `0..self.bins`.
    #[inline]
    pub fn ire_to_bin(&self, ire: f32) -> usize {
        ire_to_bin_index(ire, self.min_ire, self.max_ire, self.bins)
    }
}

/// The 6 standard SMPTE/ITU color bar primaries and secondaries on a vectorscope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetColor {
    Red,
    Magenta,
    Blue,
    Cyan,
    Green,
    Yellow,
}

/// A standard color target box on the Cb/Cr vectorscope graticule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorTargetBox {
    pub color: TargetColor,
    pub short_name: &'static str,
    /// Target `(Cb, Cr)` at 75% color-bar amplitude.
    pub cb_75: f32,
    pub cr_75: f32,
    /// Target `(Cb, Cr)` at 100% color-bar amplitude.
    pub cb_100: f32,
    pub cr_100: f32,
    /// Half-width tolerance box in Cb/Cr units.
    pub tolerance: f32,
}

impl ColorTargetBox {
    /// Returns `true` if `(cb, cr)` falls inside the 100% target box.
    #[inline]
    pub fn contains_100(&self, cb: f32, cr: f32) -> bool {
        abs_f32(cb - self.cb_100) <= self.tolerance && abs_f32(cr - self.cr_100) <= self.tolerance
    }

    /// Returns `true` if `(cb, cr)` falls inside the 75% target box.
    #[inline]
    pub fn contains_75(&self, cb: f32, cr: f32) -> bool {
        abs_f32(cb - self.cb_75) <= self.tolerance && abs_f32(cr - self.cr_75) <= self.tolerance
    }
}

/// 2D Cb/Cr Vectorscope with Rec.709/Rec.2020 color target boxes, I-line skin-tone
/// indicator, and broadcast gamut-violation counter.
#[derive(Clone, Debug, PartialEq)]
pub struct CbCrVectorscope {
    pub color_space: ColorSpace,
    /// Width and height of the 2D Cb/Cr plot grid (`resolution × resolution`).
    pub resolution: usize,
    /// Row-major 2D density plot (`plot[y * resolution + x]`), where `x` maps `Cb in [-0.5, +0.5]`
    /// left-to-right and `y` maps `Cr in [-0.5, +0.5]` bottom-to-top (`y = 0` is `+0.5 Cr`).
    pub plot: Vec<u32>,
    /// Standard 6 color target boxes (`R`, `Mg`, `B`, `Cy`, `G`, `Yl`) for `color_space`.
    pub target_boxes: [ColorTargetBox; 6],
    /// Skin-tone I-line reference angle in degrees (`123.0°` from `+Cb` axis).
    pub skin_tone_i_line_deg: f32,
    /// Mean `Cb` of all finite pixels.
    pub centroid_cb: f32,
    /// Mean `Cr` of all finite pixels.
    pub centroid_cr: f32,
    /// Maximum chroma radius `sqrt(Cb^2 + Cr^2)` observed.
    pub max_chroma: f32,
    /// Number of pixels violating legal RGB `[0, 1]` gamut, `|Cb|/|Cr| > 0.5`, or non-finite.
    pub gamut_violations: u64,
    /// Total pixels processed.
    pub total_pixels: u64,
}

impl CbCrVectorscope {
    /// Computes the 6 standard color target boxes (`R`, `Mg`, `B`, `Cy`, `G`, `Yl`) for `color_space`.
    pub fn standard_target_boxes(color_space: ColorSpace) -> [ColorTargetBox; 6] {
        let defs: [(TargetColor, &'static str, [f32; 3]); 6] = [
            (TargetColor::Red, "R", [1.0, 0.0, 0.0]),
            (TargetColor::Magenta, "Mg", [1.0, 0.0, 1.0]),
            (TargetColor::Blue, "B", [0.0, 0.0, 1.0]),
            (TargetColor::Cyan, "Cy", [0.0, 1.0, 1.0]),
            (TargetColor::Green, "G", [0.0, 1.0, 0.0]),
            (TargetColor::Yellow, "Yl", [1.0, 1.0, 0.0]),
        ];
        let mut out = [ColorTargetBox {
            color: TargetColor::Red,
            short_name: "R",
            cb_75: 0.0,
            cr_75: 0.0,
            cb_100: 0.0,
            cr_100: 0.0,
            tolerance: DEFAULT_TARGET_BOX_TOLERANCE,
        }; 6];
        for (i, (color, short_name, rgb)) in defs.iter().enumerate() {
            let (_, cb_100, cr_100) = color_space.rgb_to_ycbcr(*rgb);
            out[i] = ColorTargetBox {
                color: *color,
                short_name,
                cb_75: cb_100 * 0.75,
                cr_75: cr_100 * 0.75,
                cb_100,
                cr_100,
                tolerance: DEFAULT_TARGET_BOX_TOLERANCE,
            };
        }
        out
    }

    /// Returns the unit direction vector `(cb, cr)` of the broadcast skin-tone I-line (`123.0°`).
    pub fn skin_tone_i_line_vector() -> (f32, f32) {
        let rad = SKIN_TONE_I_LINE_DEG * (PI / 180.0);
        (cos_f32(rad), sin_f32(rad))
    }

    /// Returns the absolute angular error in degrees `[0, 180]` between `(cb, cr)` and the
    /// broadcast skin-tone I-line (`123.0°`). Returns `0.0` for neutral chroma near the origin.
    pub fn skin_tone_angle_error_deg(cb: f32, cr: f32) -> f32 {
        if !cb.is_finite() || !cr.is_finite() {
            return 180.0;
        }
        let mag = sqrt_f32(cb * cb + cr * cr);
        if mag <= 1e-6 {
            return 0.0;
        }
        let (ix, iy) = Self::skin_tone_i_line_vector();
        let dot = clamp_f32((cb * ix + cr * iy) / mag, -1.0, 1.0);
        acos_f32(dot) * (180.0 / PI)
    }

    /// Computes a [`CbCrVectorscope`] from an `RGBA8888` frame.
    pub fn from_rgba8(
        rgba: &[u8],
        width: u32,
        height: u32,
        resolution: usize,
        color_space: ColorSpace,
    ) -> Result<Self, ScopeError> {
        let w = width as usize;
        let h = height as usize;
        if w == 0 || h == 0 || resolution < 2 {
            return Err(ScopeError::InvalidDimensions);
        }
        let expected = w.saturating_mul(h).saturating_mul(4);
        if rgba.len() != expected {
            return Err(ScopeError::BufferLengthMismatch {
                expected,
                actual: rgba.len(),
            });
        }

        let mut acc = VectorscopeAccum::new(resolution, color_space);
        for px in rgba.chunks_exact(4) {
            let rgb = [
                px[0] as f32 / 255.0,
                px[1] as f32 / 255.0,
                px[2] as f32 / 255.0,
            ];
            acc.push(rgb);
        }
        Ok(acc.finish())
    }

    /// Computes a [`CbCrVectorscope`] from a floating-point RGB frame.
    /// Pixels outside `[0.0, 1.0]` RGB or with non-finite components increment `gamut_violations`.
    pub fn from_linear_rgb(
        rgb_pixels: &[[f32; 3]],
        width: u32,
        height: u32,
        resolution: usize,
        color_space: ColorSpace,
    ) -> Result<Self, ScopeError> {
        let w = width as usize;
        let h = height as usize;
        if w == 0 || h == 0 || resolution < 2 {
            return Err(ScopeError::InvalidDimensions);
        }
        let expected = w.saturating_mul(h);
        if rgb_pixels.len() != expected {
            return Err(ScopeError::BufferLengthMismatch {
                expected,
                actual: rgb_pixels.len(),
            });
        }

        let mut acc = VectorscopeAccum::new(resolution, color_space);
        for &rgb in rgb_pixels {
            acc.push(rgb);
        }
        Ok(acc.finish())
    }

    /// Maps `(cb, cr)` in `[-0.5, +0.5]` to grid cell `(x, y)` in `0..self.resolution`.
    #[inline]
    pub fn cb_cr_to_cell(&self, cb: f32, cr: f32) -> (usize, usize) {
        cb_cr_to_grid_cell(cb, cr, self.resolution)
    }

    /// Returns the plot hit count at `(x, y)`, or `0` if out of bounds.
    #[inline]
    pub fn cell_count(&self, x: usize, y: usize) -> u32 {
        if x < self.resolution && y < self.resolution {
            self.plot[y * self.resolution + x]
        } else {
            0
        }
    }

    /// Returns the fraction of pixels that triggered a gamut violation in `[0.0, 1.0]`.
    #[inline]
    pub fn gamut_violation_ratio(&self) -> f32 {
        if self.total_pixels == 0 {
            0.0
        } else {
            self.gamut_violations as f32 / self.total_pixels as f32
        }
    }

    /// Returns the target box matching `(cb, cr)` at 100% amplitude, if any.
    pub fn matching_target_100(&self, cb: f32, cr: f32) -> Option<TargetColor> {
        self.target_boxes
            .iter()
            .find(|b| b.contains_100(cb, cr))
            .map(|b| b.color)
    }

    /// Returns the target box matching `(cb, cr)` at 75% amplitude, if any.
    pub fn matching_target_75(&self, cb: f32, cr: f32) -> Option<TargetColor> {
        self.target_boxes
            .iter()
            .find(|b| b.contains_75(cb, cr))
            .map(|b| b.color)
    }
}

// ---------------------------------------------------------------------------
// Internal accumulators & pure `no_std` math helpers
// ---------------------------------------------------------------------------

struct WaveformAccum {
    columns: usize,
    bins: usize,
    min_ire: f32,
    max_ire: f32,
    grid: Vec<u32>,
    peak: Vec<f32>,
    min_t: Vec<f32>,
    sum: Vec<f64>,
    counts: Vec<u64>,
    sub_black: u64,
    super_white: u64,
    total: u64,
}

impl WaveformAccum {
    fn new(columns: usize, bins: usize, min_ire: f32, max_ire: f32) -> Self {
        Self {
            columns,
            bins,
            min_ire,
            max_ire,
            grid: vec![0u32; columns * bins],
            peak: vec![f32::NEG_INFINITY; columns],
            min_t: vec![f32::INFINITY; columns],
            sum: vec![0.0_f64; columns],
            counts: vec![0u64; columns],
            sub_black: 0,
            super_white: 0,
            total: 0,
        }
    }

    #[inline]
    fn push(&mut self, col: usize, ire: f32) {
        let bin = ire_to_bin_index(ire, self.min_ire, self.max_ire, self.bins);
        self.grid[col * self.bins + bin] = self.grid[col * self.bins + bin].saturating_add(1);
        if ire > self.peak[col] {
            self.peak[col] = ire;
        }
        if ire < self.min_t[col] {
            self.min_t[col] = ire;
        }
        self.sum[col] += ire as f64;
        self.counts[col] += 1;
        if ire < 0.0 {
            self.sub_black += 1;
        } else if ire > 100.0 {
            self.super_white += 1;
        }
        self.total += 1;
    }

    fn finish(mut self, color_space: ColorSpace) -> LumaWaveform {
        let mut avg = vec![0.0_f32; self.columns];
        for c in 0..self.columns {
            if self.counts[c] > 0 {
                avg[c] = (self.sum[c] / self.counts[c] as f64) as f32;
            } else {
                self.peak[c] = 0.0;
                self.min_t[c] = 0.0;
            }
        }
        LumaWaveform {
            color_space,
            columns: self.columns,
            bins: self.bins,
            min_ire: self.min_ire,
            max_ire: self.max_ire,
            grid: self.grid,
            peak_ire: self.peak,
            min_ire_trace: self.min_t,
            avg_ire: avg,
            sub_black_pixels: self.sub_black,
            super_white_pixels: self.super_white,
            total_pixels: self.total,
        }
    }
}

struct ChannelAccum {
    columns: usize,
    bins: usize,
    min_ire: f32,
    max_ire: f32,
    grid: Vec<u32>,
    peak: Vec<f32>,
    sum: Vec<f64>,
    counts: Vec<u64>,
}

impl ChannelAccum {
    fn new(columns: usize, bins: usize, min_ire: f32, max_ire: f32) -> Self {
        Self {
            columns,
            bins,
            min_ire,
            max_ire,
            grid: vec![0u32; columns * bins],
            peak: vec![f32::NEG_INFINITY; columns],
            sum: vec![0.0_f64; columns],
            counts: vec![0u64; columns],
        }
    }

    #[inline]
    fn push(&mut self, col: usize, ire: f32) {
        let bin = ire_to_bin_index(ire, self.min_ire, self.max_ire, self.bins);
        self.grid[col * self.bins + bin] = self.grid[col * self.bins + bin].saturating_add(1);
        if ire > self.peak[col] {
            self.peak[col] = ire;
        }
        self.sum[col] += ire as f64;
        self.counts[col] += 1;
    }

    fn finish(mut self) -> (Vec<u32>, Vec<f32>, Vec<f32>) {
        let mut avg = vec![0.0_f32; self.columns];
        for c in 0..self.columns {
            if self.counts[c] > 0 {
                avg[c] = (self.sum[c] / self.counts[c] as f64) as f32;
            } else {
                self.peak[c] = 0.0;
            }
        }
        (self.grid, self.peak, avg)
    }
}

struct VectorscopeAccum {
    color_space: ColorSpace,
    resolution: usize,
    plot: Vec<u32>,
    sum_cb: f64,
    sum_cr: f64,
    finite_count: u64,
    max_chroma: f32,
    gamut_violations: u64,
    total_pixels: u64,
}

impl VectorscopeAccum {
    fn new(resolution: usize, color_space: ColorSpace) -> Self {
        Self {
            color_space,
            resolution,
            plot: vec![0u32; resolution * resolution],
            sum_cb: 0.0,
            sum_cr: 0.0,
            finite_count: 0,
            max_chroma: 0.0,
            gamut_violations: 0,
            total_pixels: 0,
        }
    }

    #[inline]
    fn push(&mut self, rgb: [f32; 3]) {
        const GAMUT_EPS: f32 = 1e-4;
        self.total_pixels += 1;
        if !rgb[0].is_finite() || !rgb[1].is_finite() || !rgb[2].is_finite() {
            self.gamut_violations += 1;
            return;
        }

        let (_, cb, cr) = self.color_space.rgb_to_ycbcr(rgb);
        let rgb_out = rgb[0] < -GAMUT_EPS
            || rgb[0] > 1.0 + GAMUT_EPS
            || rgb[1] < -GAMUT_EPS
            || rgb[1] > 1.0 + GAMUT_EPS
            || rgb[2] < -GAMUT_EPS
            || rgb[2] > 1.0 + GAMUT_EPS;
        let chroma_out = abs_f32(cb) > 0.5 + GAMUT_EPS || abs_f32(cr) > 0.5 + GAMUT_EPS;
        if rgb_out || chroma_out {
            self.gamut_violations += 1;
        }

        let chroma = sqrt_f32(cb * cb + cr * cr);
        if chroma > self.max_chroma {
            self.max_chroma = chroma;
        }
        self.sum_cb += cb as f64;
        self.sum_cr += cr as f64;
        self.finite_count += 1;

        let (x, y) = cb_cr_to_grid_cell(cb, cr, self.resolution);
        let idx = y * self.resolution + x;
        self.plot[idx] = self.plot[idx].saturating_add(1);
    }

    fn finish(self) -> CbCrVectorscope {
        let (centroid_cb, centroid_cr) = if self.finite_count > 0 {
            (
                (self.sum_cb / self.finite_count as f64) as f32,
                (self.sum_cr / self.finite_count as f64) as f32,
            )
        } else {
            (0.0, 0.0)
        };
        CbCrVectorscope {
            color_space: self.color_space,
            resolution: self.resolution,
            plot: self.plot,
            target_boxes: CbCrVectorscope::standard_target_boxes(self.color_space),
            skin_tone_i_line_deg: SKIN_TONE_I_LINE_DEG,
            centroid_cb,
            centroid_cr,
            max_chroma: self.max_chroma,
            gamut_violations: self.gamut_violations,
            total_pixels: self.total_pixels,
        }
    }
}

fn validate_frame_and_scope(
    width: usize,
    height: usize,
    columns: usize,
    bins: usize,
    min_ire: f32,
    max_ire: f32,
) -> Result<(), ScopeError> {
    if width == 0 || height == 0 || columns == 0 || bins == 0 {
        return Err(ScopeError::InvalidDimensions);
    }
    if !min_ire.is_finite() || !max_ire.is_finite() || max_ire <= min_ire {
        return Err(ScopeError::InvalidIreRange);
    }
    Ok(())
}

#[inline]
fn ire_to_bin_index(ire: f32, min_ire: f32, max_ire: f32, bins: usize) -> usize {
    if bins <= 1 || !ire.is_finite() {
        return 0;
    }
    let norm = clamp_f32((ire - min_ire) / (max_ire - min_ire), 0.0, 1.0);
    let idx = (norm * (bins - 1) as f32 + 0.5) as usize;
    idx.min(bins - 1)
}

#[inline]
fn cb_cr_to_grid_cell(cb: f32, cr: f32, resolution: usize) -> (usize, usize) {
    let max_i = (resolution - 1) as f32;
    let nx = clamp_f32(cb + 0.5, 0.0, 1.0);
    // +Cr points upward (row 0), -Cr points downward (row resolution - 1).
    let ny = clamp_f32(0.5 - cr, 0.0, 1.0);
    let x = ((nx * max_i + 0.5) as usize).min(resolution - 1);
    let y = ((ny * max_i + 0.5) as usize).min(resolution - 1);
    (x, y)
}

#[inline]
fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 {
    if !x.is_finite() {
        lo
    } else if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

#[inline]
fn abs_f32(x: f32) -> f32 {
    if x < 0.0 {
        -x
    } else {
        x
    }
}

#[inline]
fn sqrt_f32(x: f32) -> f32 {
    if !x.is_finite() || x <= 0.0 {
        return 0.0;
    }
    let guess_bits = ((x.to_bits() >> 1) + (0x3f80_0000u32 >> 1)) & 0x7fff_ffffu32;
    let mut g = f32::from_bits(guess_bits);
    for _ in 0..5 {
        g = 0.5 * (g + x / g);
    }
    g
}

#[inline]
fn sin_f32(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let tau = 2.0 * PI;
    let mut r = x % tau;
    if r > PI {
        r -= tau;
    } else if r < -PI {
        r += tau;
    }
    if r > PI * 0.5 {
        r = PI - r;
    } else if r < -PI * 0.5 {
        r = -PI - r;
    }
    let r2 = r * r;
    r * (1.0 - r2 / 6.0 * (1.0 - r2 / 20.0 * (1.0 - r2 / 42.0 * (1.0 - r2 / 72.0))))
}

#[inline]
fn cos_f32(x: f32) -> f32 {
    sin_f32(x + PI * 0.5)
}

/// Fast pure-Rust `acos(x)` approximation on `[-1, 1]` (max error `< 1e-4 rad`).
#[inline]
fn acos_f32(x: f32) -> f32 {
    let x = clamp_f32(x, -1.0, 1.0);
    let negate = if x < 0.0 { 1.0_f32 } else { 0.0_f32 };
    let ax = abs_f32(x);
    let mut ret = -0.0187293_f32;
    ret = ret * ax + 0.0742610;
    ret = ret * ax - 0.2121144;
    ret = ret * ax + 1.5707288;
    ret *= sqrt_f32(1.0 - ax);
    ret = ret - 2.0 * negate * ret;
    negate * PI + ret
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
        abs_f32(a - b) <= eps
    }

    #[test]
    fn luma_waveform_tracks_horizontal_ramp_and_headroom() {
        // 16x4 horizontal gray ramp from 0 to 255 in RGBA8.
        let w = 16u32;
        let h = 4u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let v = ((x * 255) / (w - 1)) as u8;
                let idx = ((y * w + x) * 4) as usize;
                rgba[idx] = v;
                rgba[idx + 1] = v;
                rgba[idx + 2] = v;
                rgba[idx + 3] = 255;
            }
        }

        let wf = LumaWaveform::from_rgba8(&rgba, w, h, 16, 121, ColorSpace::Rec709).unwrap();
        assert_eq!(wf.total_pixels, 64);
        assert_eq!(wf.sub_black_pixels, 0);
        assert_eq!(wf.super_white_pixels, 0);

        // Ramp should rise monotonically from ~0 IRE on col 0 to ~100 IRE on col 15.
        assert!(approx_eq(wf.avg_ire[0], 0.0, 0.5));
        assert!(approx_eq(wf.avg_ire[15], 100.0, 0.5));
        for c in 1..16 {
            assert!(wf.avg_ire[c] > wf.avg_ire[c - 1]);
            assert!(approx_eq(wf.peak_ire[c], wf.avg_ire[c], 0.1));
        }

        // Verify bin placement for 0 IRE and 100 IRE.
        assert_eq!(wf.bin_count(0, wf.ire_to_bin(0.0)), 4);
        assert_eq!(wf.bin_count(15, wf.ire_to_bin(100.0)), 4);

        // Linear RGB frame with sub-black (-0.05 -> -5 IRE) and super-white (1.08 -> 108 IRE).
        let linear = vec![[-0.05, -0.05, -0.05], [1.08, 1.08, 1.08]];
        let lwf = LumaWaveform::from_linear_rgb(&linear, 2, 1, 2, 121, ColorSpace::Rec2020).unwrap();
        assert_eq!(lwf.sub_black_pixels, 1);
        assert_eq!(lwf.super_white_pixels, 1);
        assert!(approx_eq(lwf.min_ire_trace[0], -5.0, 0.05));
        assert!(approx_eq(lwf.peak_ire[1], 108.0, 0.05));
    }

    #[test]
    fn rgb_parade_separates_pure_red_green_blue_channels() {
        // 3x2 frame: col 0 = pure Red, col 1 = pure Green, col 2 = pure Blue.
        let mut rgba = vec![0u8; 3 * 2 * 4];
        for y in 0..2 {
            let set_px = |buf: &mut [u8], x: usize, r: u8, g: u8, b: u8| {
                let i = (y * 3 + x) * 4;
                buf[i] = r;
                buf[i + 1] = g;
                buf[i + 2] = b;
                buf[i + 3] = 255;
            };
            set_px(&mut rgba, 0, 255, 0, 0);
            set_px(&mut rgba, 1, 0, 255, 0);
            set_px(&mut rgba, 2, 0, 0, 255);
        }

        let parade = RgbParade::from_rgba8(&rgba, 3, 2, 3, 121).unwrap();
        assert_eq!(parade.side_by_side_width(), 9);
        assert!(approx_eq(parade.r_peak_ire[0], 100.0, 0.1));
        assert!(approx_eq(parade.r_peak_ire[1], 0.0, 0.1));
        assert!(approx_eq(parade.g_peak_ire[1], 100.0, 0.1));
        assert!(approx_eq(parade.b_peak_ire[2], 100.0, 0.1));

        let bin_100 = parade.ire_to_bin(100.0);
        // Side-by-side parade: R col 0 -> parade_col 0; G col 1 -> parade_col 4; B col 2 -> parade_col 8.
        assert_eq!(parade.sample_parade(0, bin_100), Some((0, 2)));
        assert_eq!(parade.sample_parade(4, bin_100), Some((1, 2)));
        assert_eq!(parade.sample_parade(8, bin_100), Some((2, 2)));
    }

    #[test]
    fn vectorscope_hits_rec709_and_rec2020_targets_iline_and_gamut_alerts() {
        for cs in [ColorSpace::Rec709, ColorSpace::Rec2020] {
            let cases = [
                ([255u8, 0, 0, 255], TargetColor::Red),
                ([0, 255, 0, 255], TargetColor::Green),
                ([0, 0, 255, 255], TargetColor::Blue),
                ([255, 0, 255, 255], TargetColor::Magenta),
                ([0, 255, 255, 255], TargetColor::Cyan),
                ([255, 255, 0, 255], TargetColor::Yellow),
            ];
            for (px, expected_target) in cases {
                let mut frame = Vec::with_capacity(16);
                for _ in 0..4 {
                    frame.extend_from_slice(&px);
                }
                let vs = CbCrVectorscope::from_rgba8(&frame, 2, 2, 128, cs).unwrap();
                assert_eq!(vs.gamut_violations, 0);
                assert_eq!(
                    vs.matching_target_100(vs.centroid_cb, vs.centroid_cr),
                    Some(expected_target)
                );
                let (cx, cy) = vs.cb_cr_to_cell(vs.centroid_cb, vs.centroid_cr);
                assert_eq!(vs.cell_count(cx, cy), 4);
            }
        }

        // Verify I-line skin-tone indicator angle (123° -> -Cb, +Cr quadrant).
        let (ix, iy) = CbCrVectorscope::skin_tone_i_line_vector();
        assert!(ix < -0.5 && ix > -0.6);
        assert!(iy > 0.8 && iy < 0.9);
        assert!(CbCrVectorscope::skin_tone_angle_error_deg(ix * 0.2, iy * 0.2) < 0.5);

        // Verify gamut-violation detection on out-of-gamut linear RGB & NaN.
        let linear = vec![
            [0.5, 0.5, 0.5],     // legal
            [1.25, -0.1, 0.0],   // out-of-gamut RGB
            [f32::NAN, 0.2, 0.2], // non-finite
            [0.0, 1.0, 0.0],     // legal pure green
        ];
        let vs = CbCrVectorscope::from_linear_rgb(&linear, 2, 2, 64, ColorSpace::Rec709).unwrap();
        assert_eq!(vs.total_pixels, 4);
        assert_eq!(vs.gamut_violations, 2);
        assert!(approx_eq(vs.gamut_violation_ratio(), 0.5, 1e-5));
    }
}
