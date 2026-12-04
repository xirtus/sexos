// SPDX-License-Identifier: GPL-3.0-only
//! Accessibility Vision Filters (`#![no_std]`, zero heap, zero float in pixel loop).
//!
//! Full-screen color post-processing using Q8 fixed-point (`1.0 = 256`) 3x3 color
//! matrices with affine bias for instant accessibility transformations:
//! - `None` (zero-cost passthrough)
//! - `Grayscale` (Rec.709 luminance: `54/256 R + 183/256 G + 19/256 B`)
//! - `Invert` (exact color inversion with fast bitwise XOR path)
//! - `Deuteranopia` (green-weak / green-blind Q8 CVD matrix, gray-axis preserving)
//! - `Protanopia` (red-weak / red-blind Q8 CVD matrix, gray-axis preserving)
//! - `Tritanopia` (blue-yellow Q8 CVD matrix, gray-axis preserving)
//! - `HighContrast` (1.5x symmetric contrast stretch around mid-gray `128`)
//!
//! Every pixel operation is pure `i32` multiply-add + shift + clamp, preserving
//! the upper 8 bits (`0xFF00_0000`) for both XRGB (`0x00RRGGBB`) and ARGB (`0xAARRGGBB`).

/// Fixed-point unit scale (`1.0` in Q8 = `256`).
pub const Q8_ONE: i32 = 256;

/// Full-screen accessibility vision filter modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum VisionFilter {
    /// No color transform (identity passthrough).
    #[default]
    None = 0,
    /// Rec.709 perceptual grayscale.
    Grayscale = 1,
    /// RGB inversion (`255 - c`), preserving alpha/X bits.
    Invert = 2,
    /// Deuteranopia (green-cone deficiency) color-vision matrix.
    Deuteranopia = 3,
    /// Protanopia (red-cone deficiency) color-vision matrix.
    Protanopia = 4,
    /// Tritanopia (blue-cone deficiency) color-vision matrix.
    Tritanopia = 5,
    /// High-contrast luminance boost (`1.5x` around midpoint `128`).
    HighContrast = 6,
}

impl VisionFilter {
    /// All supported vision filter variants in enum order.
    pub const ALL: [VisionFilter; 7] = [
        VisionFilter::None,
        VisionFilter::Grayscale,
        VisionFilter::Invert,
        VisionFilter::Deuteranopia,
        VisionFilter::Protanopia,
        VisionFilter::Tritanopia,
        VisionFilter::HighContrast,
    ];

    /// Maps a numeric setting / IPC discriminant to [`VisionFilter`].
    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Grayscale,
            2 => Self::Invert,
            3 => Self::Deuteranopia,
            4 => Self::Protanopia,
            5 => Self::Tritanopia,
            6 => Self::HighContrast,
            _ => Self::None,
        }
    }

    /// Canonical lowercase slug for config and IPC receipts.
    #[inline]
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Grayscale => "grayscale",
            Self::Invert => "invert",
            Self::Deuteranopia => "deuteranopia",
            Self::Protanopia => "protanopia",
            Self::Tritanopia => "tritanopia",
            Self::HighContrast => "high-contrast",
        }
    }

    /// Returns true if this filter is a zero-cost identity passthrough.
    #[inline]
    pub const fn is_identity(self) -> bool {
        matches!(self, Self::None)
    }

    /// Returns the Q8 fixed-point 3x3 color matrix + bias for this filter.
    #[inline]
    pub const fn matrix(self) -> ColorMatrixQ8 {
        match self {
            Self::None => ColorMatrixQ8::IDENTITY,
            Self::Grayscale => ColorMatrixQ8::GRAYSCALE,
            Self::Invert => ColorMatrixQ8::INVERT,
            Self::Deuteranopia => ColorMatrixQ8::DEUTERANOPIA,
            Self::Protanopia => ColorMatrixQ8::PROTANOPIA,
            Self::Tritanopia => ColorMatrixQ8::TRITANOPIA,
            Self::HighContrast => ColorMatrixQ8::HIGH_CONTRAST,
        }
    }

    /// Applies the filter to a single XRGB/ARGB pixel (zero float).
    #[inline(always)]
    pub const fn apply_pixel(self, px: u32) -> u32 {
        match self {
            Self::None => px,
            Self::Invert => px ^ 0x00FF_FFFF,
            _ => self.matrix().apply_pixel(px),
        }
    }

    /// Applies the filter in-place across a scanline of XRGB/ARGB pixels (zero float).
    #[inline]
    pub fn apply_span(self, pixels: &mut [u32]) {
        match self {
            Self::None => {}
            Self::Invert => {
                for px in pixels.iter_mut() {
                    *px ^= 0x00FF_FFFF;
                }
            }
            _ => self.matrix().apply_span(pixels),
        }
    }

    /// Applies the filter in-place over a rectangular region `(x, y, w, h)` in a
    /// strided framebuffer. Clamps cleanly if the rect exceeds buffer bounds.
    pub fn apply_rect(
        self,
        fb: &mut [u32],
        stride: usize,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
    ) {
        if self.is_identity() || stride == 0 || w == 0 || h == 0 || x >= stride {
            return;
        }
        let max_w = w.min(stride - x);
        let max_rows = fb.len() / stride;
        let y_end = y.saturating_add(h).min(max_rows);
        for row in y..y_end {
            let start = row * stride + x;
            self.apply_span(&mut fb[start..start + max_w]);
        }
    }
}

/// Q8 fixed-point 3x3 RGB color matrix with affine Q8 bias (`1.0 = 256`).
///
/// For input channels `(r, g, b)` in `0..=255`:
/// ```text
/// out_c = ((m[c][0]*r + m[c][1]*g + m[c][2]*b + bias[c] + 128) >> 8).clamp(0, 255)
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorMatrixQ8 {
    /// 3x3 matrix rows `[R, G, B]` scaled by 256 (`Q8_ONE`).
    pub m: [[i32; 3]; 3],
    /// Per-channel additive bias scaled by 256 (`Q8_ONE`).
    pub bias: [i32; 3],
}

#[inline(always)]
const fn clamp_u8(v: i32) -> u32 {
    if v <= 0 {
        0
    } else if v >= 255 {
        255
    } else {
        v as u32
    }
}

impl ColorMatrixQ8 {
    /// Identity 3x3 matrix.
    pub const IDENTITY: Self = Self {
        m: [
            [256, 0, 0],
            [0, 256, 0],
            [0, 0, 256],
        ],
        bias: [0, 0, 0],
    };

    /// Rec.709 perceptual grayscale (`54 + 183 + 19 = 256`, exact white preservation).
    pub const GRAYSCALE: Self = Self {
        m: [
            [54, 183, 19],
            [54, 183, 19],
            [54, 183, 19],
        ],
        bias: [0, 0, 0],
    };

    /// Exact RGB inversion (`out = 255 - in`).
    pub const INVERT: Self = Self {
        m: [
            [-256, 0, 0],
            [0, -256, 0],
            [0, 0, -256],
        ],
        bias: [255 * 256, 255 * 256, 255 * 256],
    };

    /// Deuteranopia CVD matrix (all rows sum to 256 -> preserves neutral grays).
    pub const DEUTERANOPIA: Self = Self {
        m: [
            [160, 96, 0],
            [179, 77, 0],
            [0, 77, 179],
        ],
        bias: [0, 0, 0],
    };

    /// Protanopia CVD matrix (all rows sum to 256 -> preserves neutral grays).
    pub const PROTANOPIA: Self = Self {
        m: [
            [145, 111, 0],
            [143, 113, 0],
            [0, 62, 194],
        ],
        bias: [0, 0, 0],
    };

    /// Tritanopia CVD matrix (all rows sum to 256 -> preserves neutral grays).
    pub const TRITANOPIA: Self = Self {
        m: [
            [243, 13, 0],
            [0, 111, 145],
            [0, 122, 134],
        ],
        bias: [0, 0, 0],
    };

    /// High-contrast `1.5x` (`384 / 256`) symmetric stretch around mid-gray `128`.
    pub const HIGH_CONTRAST: Self = Self {
        m: [
            [384, 0, 0],
            [0, 384, 0],
            [0, 0, 384],
        ],
        bias: [-16384, -16384, -16384],
    };

    /// Applies this Q8 color matrix to a single `0xAARRGGBB` / `0x00RRGGBB` pixel,
    /// preserving the top 8 bits. Zero floating-point operations.
    #[inline(always)]
    pub const fn apply_pixel(&self, px: u32) -> u32 {
        let a = px & 0xFF00_0000;
        let r = ((px >> 16) & 0xFF) as i32;
        let g = ((px >> 8) & 0xFF) as i32;
        let b = (px & 0xFF) as i32;

        let ro = (self.m[0][0] * r + self.m[0][1] * g + self.m[0][2] * b + self.bias[0] + 128) >> 8;
        let go = (self.m[1][0] * r + self.m[1][1] * g + self.m[1][2] * b + self.bias[1] + 128) >> 8;
        let bo = (self.m[2][0] * r + self.m[2][1] * g + self.m[2][2] * b + self.bias[2] + 128) >> 8;

        a | (clamp_u8(ro) << 16) | (clamp_u8(go) << 8) | clamp_u8(bo)
    }

    /// Applies this Q8 color matrix in-place across a scanline of pixels.
    /// Zero floating-point operations.
    #[inline]
    pub fn apply_span(&self, pixels: &mut [u32]) {
        let m00 = self.m[0][0];
        let m01 = self.m[0][1];
        let m02 = self.m[0][2];
        let b0 = self.bias[0] + 128;

        let m10 = self.m[1][0];
        let m11 = self.m[1][1];
        let m12 = self.m[1][2];
        let b1 = self.bias[1] + 128;

        let m20 = self.m[2][0];
        let m21 = self.m[2][1];
        let m22 = self.m[2][2];
        let b2 = self.bias[2] + 128;

        for px in pixels.iter_mut() {
            let p = *px;
            let a = p & 0xFF00_0000;
            let r = ((p >> 16) & 0xFF) as i32;
            let g = ((p >> 8) & 0xFF) as i32;
            let b = (p & 0xFF) as i32;

            let ro = (m00 * r + m01 * g + m02 * b + b0) >> 8;
            let go = (m10 * r + m11 * g + m12 * b + b1) >> 8;
            let bo = (m20 * r + m21 * g + m22 * b + b2) >> 8;

            *px = a | (clamp_u8(ro) << 16) | (clamp_u8(go) << 8) | clamp_u8(bo);
        }
    }

    /// Composes `self` after `first` (`out = self(first(x))`) in Q8 fixed-point.
    pub const fn compose(&self, first: &Self) -> Self {
        let mut m = [[0i32; 3]; 3];
        let mut bias = [0i32; 3];
        let mut i = 0usize;
        while i < 3 {
            let mut j = 0usize;
            while j < 3 {
                let sum = self.m[i][0] * first.m[0][j]
                    + self.m[i][1] * first.m[1][j]
                    + self.m[i][2] * first.m[2][j];
                m[i][j] = (sum + if sum >= 0 { 128 } else { -128 }) / 256;
                j += 1;
            }
            let bsum = self.m[i][0] * first.bias[0]
                + self.m[i][1] * first.bias[1]
                + self.m[i][2] * first.bias[2];
            bias[i] = self.bias[i] + (bsum + if bsum >= 0 { 128 } else { -128 }) / 256;
            i += 1;
        }
        Self { m, bias }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn none_is_exact_passthrough() {
        let orig = [0x0011_2233, 0xFFAB_CDEF, 0x8000_0000, 0x00FF_FFFF];
        let mut buf = orig;
        VisionFilter::None.apply_span(&mut buf);
        assert_eq!(buf, orig);
        for &p in &orig {
            assert_eq!(VisionFilter::None.apply_pixel(p), p);
            assert_eq!(VisionFilter::None.matrix().apply_pixel(p), p);
        }
    }

    #[test]
    fn grayscale_produces_neutral_luma_and_preserves_endpoints_and_alpha() {
        assert_eq!(VisionFilter::Grayscale.apply_pixel(0xAA00_0000), 0xAA00_0000);
        assert_eq!(VisionFilter::Grayscale.apply_pixel(0xAAFF_FFFF), 0xAAFF_FFFF);

        // Pure green should be brighter than pure red, which is brighter than pure blue (Rec.709).
        let r = VisionFilter::Grayscale.apply_pixel(0xFF_FF_00_00);
        let g = VisionFilter::Grayscale.apply_pixel(0xFF_00_FF_00);
        let b = VisionFilter::Grayscale.apply_pixel(0xFF_00_00_FF);

        for px in [r, g, b] {
            let cr = (px >> 16) & 0xFF;
            let cg = (px >> 8) & 0xFF;
            let cb = px & 0xFF;
            assert_eq!(cr, cg);
            assert_eq!(cg, cb);
            assert_eq!(px >> 24, 0xFF);
        }
        assert!((g & 0xFF) > (r & 0xFF) && (r & 0xFF) > (b & 0xFF));
    }

    #[test]
    fn invert_fast_path_matches_q8_matrix_and_is_involution() {
        let samples = [
            0x0000_0000,
            0x00FF_FFFF,
            0xFF12_3456,
            0x7F80_8080,
            0x00E1_1D48,
            0xAA7A_A2F7,
        ];
        for &px in &samples {
            let fast = VisionFilter::Invert.apply_pixel(px);
            let mat = VisionFilter::Invert.matrix().apply_pixel(px);
            assert_eq!(fast, mat, "fast XOR path must match Q8 matrix for {px:#010x}");
            assert_eq!(VisionFilter::Invert.apply_pixel(fast), px, "double invert must be identity");
            assert_eq!(fast >> 24, px >> 24, "alpha must be preserved");
        }
    }

    #[test]
    fn cvd_matrices_preserve_neutral_gray_axis_and_alpha() {
        let cvds = [
            VisionFilter::Deuteranopia,
            VisionFilter::Protanopia,
            VisionFilter::Tritanopia,
        ];
        for filter in cvds {
            let mat = filter.matrix();
            for row in &mat.m {
                assert_eq!(row[0] + row[1] + row[2], Q8_ONE, "{filter:?} row must sum to 256");
            }
            for v in 0u32..=255 {
                let gray = 0xCC00_0000 | (v << 16) | (v << 8) | v;
                assert_eq!(filter.apply_pixel(gray), gray, "{filter:?} must preserve gray {v}");
            }
        }
    }

    #[test]
    fn high_contrast_expands_around_midpoint_and_clamps_cleanly() {
        // Midpoint 128 stays 128.
        assert_eq!(VisionFilter::HighContrast.apply_pixel(0x0080_8080), 0x0080_8080);
        // Dark values become darker, bright values become brighter.
        let dark = VisionFilter::HighContrast.apply_pixel(0x0040_4040) & 0xFF;
        let bright = VisionFilter::HighContrast.apply_pixel(0x00C0_C0C0) & 0xFF;
        assert!(dark < 0x40, "expected darker than 64, got {dark}");
        assert!(bright > 0xC0, "expected brighter than 192, got {bright}");
        // Extremes clamp cleanly to 0 and 255 without wraparound.
        assert_eq!(VisionFilter::HighContrast.apply_pixel(0xFF00_0000), 0xFF00_0000);
        assert_eq!(VisionFilter::HighContrast.apply_pixel(0xFFFF_FFFF), 0xFFFF_FFFF);
    }

    #[test]
    fn apply_span_and_apply_rect_match_apply_pixel_for_all_filters() {
        let base = [
            0x0010_2030, 0xFF88_C0D0, 0x80EB_BCBA, 0x00E1_1D48,
            0x00F7_F7F5, 0xFF1A_1B26, 0x007A_A2F7, 0x0000_0000,
        ];
        for filter in VisionFilter::ALL {
            let mut span = base;
            filter.apply_span(&mut span);
            for i in 0..base.len() {
                assert_eq!(span[i], filter.apply_pixel(base[i]), "{filter:?} span[{i}]");
            }
        }

        // Rect test: 4x4 buffer, filter only inner 2x2.
        let mut fb = [0x0040_80C0u32; 16];
        VisionFilter::Invert.apply_rect(&mut fb, 4, 1, 1, 2, 2);
        let inv = VisionFilter::Invert.apply_pixel(0x0040_80C0);
        for y in 0..4 {
            for x in 0..4 {
                let inside = (1..3).contains(&x) && (1..3).contains(&y);
                assert_eq!(fb[y * 4 + x], if inside { inv } else { 0x0040_80C0 });
            }
        }
    }

    #[test]
    fn from_u8_and_compose_roundtrip() {
        for (idx, &f) in VisionFilter::ALL.iter().enumerate() {
            assert_eq!(VisionFilter::from_u8(idx as u8), f);
            assert!(!f.name().is_empty());
        }
        assert_eq!(VisionFilter::from_u8(99), VisionFilter::None);

        // Composing Invert with itself yields Identity.
        let double_inv = ColorMatrixQ8::INVERT.compose(&ColorMatrixQ8::INVERT);
        assert_eq!(double_inv, ColorMatrixQ8::IDENTITY);
    }
}
