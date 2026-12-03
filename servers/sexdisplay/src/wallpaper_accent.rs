// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Integer Median-Cut Wallpaper Palette Quantizer & WCAG-AA Accent Theme
//! Derivation for SexDisplay (`#![no_std]` + `alloc`, zero floating-point —
//! `+soft-float` safe).
//!
//! 1. **Median-Cut Palette Quantizer** ([`extract_wallpaper_palette`]):
//!    - Supports `ARGB8888` (`0xAARRGGBB`), `BGRA8888` (`0xBBGGRRAA`), and
//!      `ABGR8888` (`0xAABBGGRR`) buffers, plus `XRGB` (`0x00RRGGBB`) fallback.
//!    - Deterministic subsampling for large wallpapers (> 16,384 px) with
//!      in-place index-range partitioning (no per-split heap churn).
//! 2. **Fixed-Point WCAG 2.1 Luminance & Contrast** ([`relative_luminance_x100k`],
//!    [`wcag_contrast_x100`]):
//!    - Exact 256-entry sRGB-to-linear LUT scaled by `100_000` (5 decimal digits).
//!    - Returns contrast ratio in `x100` fixed-point units (`100` = `1.00:1`,
//!      `450` = `4.50:1` WCAG-AA normal text, `2100` = `21.00:1`).
//! 3. **WCAG-AA Guaranteed Accent Theme** ([`derive_wcag_accent_theme`]):
//!    - Derives surface, elevated surface, primary ink, accent, on-accent,
//!      accent-on-surface, and liquid-glass tint for `Dark`, `Light`, or `Auto`.
//!    - Deterministically adjusts foreground/accent lightness via integer binary
//!      search to guarantee `>= 4.50:1` (`>= 450`) contrast on all primary and
//!      accent pairs.

#[cfg(all(test, not(feature = "no_std")))]
extern crate alloc;

use alloc::vec::Vec;

/// WCAG 2.1 AA minimum contrast ratio for normal text (`4.50:1` in x100 units).
pub const WCAG_AA_NORMAL_X100: u32 = 450;
/// WCAG 2.1 AA minimum contrast ratio for large text / UI components (`3.00:1`).
pub const WCAG_AA_LARGE_X100: u32 = 300;
/// WCAG 2.1 AAA minimum contrast ratio for normal text (`7.00:1`).
pub const WCAG_AAA_NORMAL_X100: u32 = 700;

/// Maximum pixel samples retained for median-cut quantization.
const MAX_SAMPLES: usize = 16_384;
/// Default SexOS cobalt accent when wallpaper buffer is empty.
const DEFAULT_ACCENT_ARGB: u32 = 0xFF4F_8CFF;

/// Exact WCAG 2.1 sRGB channel (`0..=255`) to linear light, scaled by `100_000`.
///
/// Formula: `c = i / 255`; if `c <= 0.04045` then `c / 12.92` else
/// `((c + 0.055) / 1.055)^2.4`, rounded to nearest integer in `0..=100_000`.
const SRGB_TO_LINEAR_X100K: [u32; 256] = [
         0,     30,     61,     91,    121,    152,    182,    212,
       243,    273,    304,    335,    368,    402,    439,    478,
       518,    561,    605,    651,    700,    750,    802,    857,
       913,    972,   1033,   1096,   1161,   1229,   1298,   1370,
      1444,   1521,   1600,   1681,   1764,   1850,   1938,   2029,
      2122,   2217,   2315,   2416,   2519,   2624,   2732,   2843,
      2956,   3071,   3190,   3310,   3434,   3560,   3689,   3820,
      3955,   4092,   4231,   4374,   4519,   4667,   4817,   4971,
      5127,   5286,   5448,   5613,   5781,   5951,   6125,   6301,
      6480,   6663,   6848,   7036,   7227,   7421,   7619,   7819,
      8022,   8228,   8438,   8650,   8866,   9084,   9306,   9531,
      9759,   9990,  10224,  10462,  10702,  10946,  11193,  11444,
     11697,  11954,  12214,  12477,  12744,  13014,  13287,  13563,
     13843,  14126,  14413,  14703,  14996,  15293,  15593,  15896,
     16203,  16513,  16827,  17144,  17465,  17789,  18116,  18447,
     18782,  19120,  19462,  19807,  20156,  20508,  20864,  21223,
     21586,  21953,  22323,  22697,  23074,  23455,  23840,  24228,
     24620,  25016,  25415,  25818,  26225,  26636,  27050,  27468,
     27889,  28315,  28744,  29177,  29614,  30054,  30499,  30947,
     31399,  31855,  32314,  32778,  33245,  33716,  34191,  34670,
     35153,  35640,  36131,  36625,  37124,  37626,  38133,  38643,
     39157,  39676,  40198,  40724,  41254,  41789,  42327,  42869,
     43415,  43966,  44520,  45079,  45641,  46208,  46778,  47353,
     47932,  48515,  49102,  49693,  50289,  50888,  51492,  52100,
     52712,  53328,  53948,  54572,  55201,  55834,  56471,  57112,
     57758,  58408,  59062,  59720,  60383,  61050,  61721,  62396,
     63076,  63760,  64448,  65141,  65837,  66539,  67244,  67954,
     68669,  69387,  70110,  70838,  71569,  72306,  73046,  73791,
     74540,  75294,  76052,  76815,  77582,  78354,  79130,  79910,
     80695,  81485,  82279,  83077,  83880,  84687,  85499,  86316,
     87137,  87962,  88792,  89627,  90466,  91310,  92158,  93011,
     93869,  94731,  95597,  96469,  97345,  98225,  99110, 100000,
];

/// Input pixel packing format for wallpaper buffers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PixelFormat {
    /// Standard SexDisplay `0xAARRGGBB` (also handles `0x00RRGGBB` XRGB).
    Argb8888 = 0,
    /// Packed `0xBBGGRRAA` (`B` in MSB, `A` in LSB).
    Bgra8888 = 1,
    /// Packed `0xAABBGGRR` (little-endian `[R, G, B, A]`).
    Abgr8888 = 2,
}

/// 8-bit sRGB triplet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb8 {
    #[inline]
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    #[inline]
    pub const fn from_argb(argb: u32) -> Self {
        Self {
            r: ((argb >> 16) & 0xFF) as u8,
            g: ((argb >> 8) & 0xFF) as u8,
            b: (argb & 0xFF) as u8,
        }
    }

    #[inline]
    pub const fn to_argb(self, alpha: u8) -> u32 {
        ((alpha as u32) << 24) | ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    /// HSV-like integer saturation in `0..=255`.
    #[inline]
    pub const fn saturation_u8(self) -> u8 {
        let max_c = if self.r >= self.g && self.r >= self.b {
            self.r
        } else if self.g >= self.b {
            self.g
        } else {
            self.b
        };
        let min_c = if self.r <= self.g && self.r <= self.b {
            self.r
        } else if self.g <= self.b {
            self.g
        } else {
            self.b
        };
        if max_c == 0 {
            0
        } else {
            (((max_c - min_c) as u32 * 255) / (max_c as u32)) as u8
        }
    }
}

/// One quantized swatch produced by [`extract_wallpaper_palette`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaletteEntry {
    pub rgb: Rgb8,
    /// Opaque `0xFFRRGGBB` color.
    pub argb: u32,
    /// Number of sampled pixels in this median-cut bucket.
    pub count: u32,
    /// Population share in basis points (`0..=10_000`).
    pub share_bps: u16,
    /// Integer saturation (`0..=255`).
    pub saturation_u8: u8,
    /// WCAG 2.1 relative luminance (`0..=100_000`).
    pub luminance_x100k: u32,
}

/// Requested or resolved surface polarity for [`derive_wcag_accent_theme`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ThemeMode {
    Dark = 0,
    Light = 1,
    /// Automatically selects `Light` if wallpaper mean luminance >= 50%, else `Dark`.
    Auto = 2,
}

/// Cohesive WCAG-AA compliant accent theme derived from a wallpaper palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccentTheme {
    /// Resolved mode (`ThemeMode::Dark` or `ThemeMode::Light`).
    pub mode: ThemeMode,
    /// Primary panel/window surface (`0xFFRRGGBB`).
    pub surface: u32,
    /// Elevated card/popover surface (`0xFFRRGGBB`).
    pub surface_elevated: u32,
    /// Primary text/icon ink on `surface` (`0xFFRRGGBB`, guaranteed >= 4.5:1).
    pub on_surface: u32,
    /// Primary interactive accent fill (`0xFFRRGGBB`).
    pub accent: u32,
    /// Foreground ink drawn on top of `accent` (`0xFFRRGGBB`, guaranteed >= 4.5:1).
    pub on_accent: u32,
    /// Accent color adjusted for readable text/icons on `surface` & `surface_elevated`
    /// (`0xFFRRGGBB`, guaranteed >= 4.5:1).
    pub accent_on_surface: u32,
    /// Translucent frosted glass tint (`0xAARRGGBB`) ready for `LiquidGlassConfig`.
    pub glass_tint: u32,
    /// Verified contrast ratio of `on_surface` vs `surface` (`>= 450`).
    pub contrast_on_surface_x100: u32,
    /// Verified contrast ratio of `accent_on_surface` vs `surface` (`>= 450`).
    pub contrast_accent_on_surface_x100: u32,
    /// Verified contrast ratio of `on_accent` vs `accent` (`>= 450`).
    pub contrast_on_accent_x100: u32,
}

// ---------------------------------------------------------------------------
// Pixel Unpacking & WCAG 2.1 Fixed-Point Math
// ---------------------------------------------------------------------------

/// Unpacks a packed 32-bit pixel according to `format` into `(alpha, Rgb8)`.
#[inline]
pub const fn unpack_pixel(px: u32, format: PixelFormat) -> (u8, Rgb8) {
    match format {
        PixelFormat::Argb8888 => (
            ((px >> 24) & 0xFF) as u8,
            Rgb8::new(((px >> 16) & 0xFF) as u8, ((px >> 8) & 0xFF) as u8, (px & 0xFF) as u8),
        ),
        PixelFormat::Bgra8888 => (
            (px & 0xFF) as u8,
            Rgb8::new(((px >> 8) & 0xFF) as u8, ((px >> 16) & 0xFF) as u8, ((px >> 24) & 0xFF) as u8),
        ),
        PixelFormat::Abgr8888 => (
            ((px >> 24) & 0xFF) as u8,
            Rgb8::new((px & 0xFF) as u8, ((px >> 8) & 0xFF) as u8, ((px >> 16) & 0xFF) as u8),
        ),
    }
}

/// Computes WCAG 2.1 relative luminance of an `0xAARRGGBB` (or `0x00RRGGBB`)
/// color in fixed-point integer units (`0..=100_000`, where `100_000 == 1.0`).
#[inline]
pub const fn relative_luminance_x100k(argb: u32) -> u32 {
    let r = SRGB_TO_LINEAR_X100K[((argb >> 16) & 0xFF) as usize] as u64;
    let g = SRGB_TO_LINEAR_X100K[((argb >> 8) & 0xFF) as usize] as u64;
    let b = SRGB_TO_LINEAR_X100K[(argb & 0xFF) as usize] as u64;
    ((2126 * r + 7152 * g + 722 * b + 5000) / 10_000) as u32
}

/// Computes WCAG 2.1 contrast ratio between `fg_argb` and `bg_argb` in `x100`
/// fixed-point units (`100` = `1.00:1`, `450` = `4.50:1`, `2100` = `21.00:1`).
///
/// Uses conservative integer floor division so any result `>= 450` is
/// guaranteed `>= 4.50:1` under exact real arithmetic.
#[inline]
pub const fn wcag_contrast_x100(fg_argb: u32, bg_argb: u32) -> u32 {
    let l1 = relative_luminance_x100k(fg_argb) as u64;
    let l2 = relative_luminance_x100k(bg_argb) as u64;
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    // L + 0.05 in x100k units is L + 5_000.
    (((hi + 5_000) * 100) / (lo + 5_000)) as u32
}

/// Pure-integer linear interpolation between two `0xFFRRGGBB` colors with
/// weight `t` in `0..=256` (`0` = `a`, `256` = `b`).
#[inline]
pub const fn lerp_rgb_q8(a: u32, b: u32, t: u32) -> u32 {
    let t = if t > 256 { 256 } else { t };
    let inv = 256 - t;
    let ar = (a >> 16) & 0xFF;
    let ag = (a >> 8) & 0xFF;
    let ab = a & 0xFF;
    let br = (b >> 16) & 0xFF;
    let bg = (b >> 8) & 0xFF;
    let bb = b & 0xFF;
    let r = (ar * inv + br * t + 128) >> 8;
    let g = (ag * inv + bg * t + 128) >> 8;
    let bl = (ab * inv + bb * t + 128) >> 8;
    0xFF00_0000 | (r << 16) | (g << 8) | bl
}

/// Deterministically adjusts `fg` toward white or black (preserving hue) until
/// `wcag_contrast_x100(result, bg) >= min_contrast_x100`.
///
/// `prefer_lighter` guides the direction when both lightening and darkening can
/// achieve `min_contrast_x100`. Uses 9-step integer binary search (`t in 0..=256`).
pub const fn adjust_for_wcag_contrast(
    fg: u32,
    bg: u32,
    min_contrast_x100: u32,
    prefer_lighter: bool,
) -> u32 {
    let fg = 0xFF00_0000 | (fg & 0x00FF_FFFF);
    let bg = 0xFF00_0000 | (bg & 0x00FF_FFFF);
    if wcag_contrast_x100(fg, bg) >= min_contrast_x100 {
        return fg;
    }

    let c_white = wcag_contrast_x100(0xFFFF_FFFF, bg);
    let c_black = wcag_contrast_x100(0xFF00_0000, bg);

    // Choose target endpoint: prefer requested polarity if it can satisfy the target,
    // otherwise pick whichever endpoint achieves greater contrast.
    let target = if prefer_lighter {
        if c_white >= min_contrast_x100 || c_white >= c_black {
            0xFFFF_FFFF
        } else {
            0xFF00_0000
        }
    } else if c_black >= min_contrast_x100 || c_black >= c_white {
        0xFF00_0000
    } else {
        0xFFFF_FFFF
    };

    // Binary search minimal t in 0..=256 such that contrast(lerp(fg, target, t), bg) >= min_contrast_x100.
    let mut lo = 0u32;
    let mut hi = 256u32;
    while lo < hi {
        let mid = (lo + hi) >> 1;
        let cand = lerp_rgb_q8(fg, target, mid);
        if wcag_contrast_x100(cand, bg) >= min_contrast_x100 {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lerp_rgb_q8(fg, target, lo)
}

// ---------------------------------------------------------------------------
// Median-Cut Palette Quantizer
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ColorBucket {
    start: usize,
    end: usize,
    max_range: u8,
    widest_axis: u8, // 0 = R, 1 = G, 2 = B
}

impl ColorBucket {
    fn from_slice(samples: &[Rgb8], start: usize, end: usize) -> Self {
        let mut min_r = 255u8;
        let mut max_r = 0u8;
        let mut min_g = 255u8;
        let mut max_g = 0u8;
        let mut min_b = 255u8;
        let mut max_b = 0u8;
        for s in &samples[start..end] {
            if s.r < min_r { min_r = s.r; }
            if s.r > max_r { max_r = s.r; }
            if s.g < min_g { min_g = s.g; }
            if s.g > max_g { max_g = s.g; }
            if s.b < min_b { min_b = s.b; }
            if s.b > max_b { max_b = s.b; }
        }
        let dr = max_r.saturating_sub(min_r);
        let dg = max_g.saturating_sub(min_g);
        let db = max_b.saturating_sub(min_b);
        let (max_range, widest_axis) = if dr >= dg && dr >= db {
            (dr, 0)
        } else if dg >= db {
            (dg, 1)
        } else {
            (db, 2)
        };
        Self {
            start,
            end,
            max_range,
            widest_axis,
        }
    }

    #[inline]
    fn len(&self) -> usize {
        self.end - self.start
    }
}

/// Extracts up to `max_colors` (clamped to `1..=32`) representative palette
/// entries from a wallpaper pixel buffer using pure-integer median-cut
/// quantization.
///
/// Entries are returned sorted by population (`count`) descending. Returns an
/// empty `Vec` if `pixels` is empty or `width == 0 || height == 0 || max_colors == 0`.
pub fn extract_wallpaper_palette(
    pixels: &[u32],
    width: usize,
    height: usize,
    format: PixelFormat,
    max_colors: usize,
) -> Vec<PaletteEntry> {
    if pixels.is_empty() || width == 0 || height == 0 || max_colors == 0 {
        return Vec::new();
    }
    let total_px = width.saturating_mul(height).min(pixels.len());
    if total_px == 0 {
        return Vec::new();
    }
    let target_buckets = max_colors.clamp(1, 32);
    let step = (total_px / MAX_SAMPLES).max(1);

    // Check if buffer uses alpha channel or is XRGB (all alpha == 0).
    let mut has_nonzero_alpha = false;
    let mut idx = 0usize;
    while idx < total_px {
        let (a, _) = unpack_pixel(pixels[idx], format);
        if a != 0 {
            has_nonzero_alpha = true;
            break;
        }
        idx += step;
    }

    let mut samples: Vec<Rgb8> = Vec::with_capacity((total_px / step).min(MAX_SAMPLES) + 1);
    idx = 0;
    while idx < total_px {
        let (a, rgb) = unpack_pixel(pixels[idx], format);
        if !has_nonzero_alpha || a >= 16 {
            samples.push(rgb);
        }
        idx += step;
    }

    if samples.is_empty() {
        return Vec::new();
    }

    let total_samples = samples.len();
    let mut buckets: Vec<ColorBucket> = Vec::with_capacity(target_buckets);
    buckets.push(ColorBucket::from_slice(&samples, 0, total_samples));

    while buckets.len() < target_buckets {
        // Select the splittable bucket with largest channel range (tie-break by count).
        let mut best_idx: Option<usize> = None;
        let mut best_key: (u8, usize) = (0, 0);
        for (i, b) in buckets.iter().enumerate() {
            if b.len() >= 2 && b.max_range > 0 {
                let key = (b.max_range, b.len());
                if key > best_key {
                    best_key = key;
                    best_idx = Some(i);
                }
            }
        }

        let split_i = match best_idx {
            Some(i) => i,
            None => break, // All remaining buckets are uniform solid colors.
        };

        let bucket = buckets.swap_remove(split_i);
        let slice = &mut samples[bucket.start..bucket.end];
        match bucket.widest_axis {
            0 => slice.sort_unstable_by_key(|c| c.r),
            1 => slice.sort_unstable_by_key(|c| c.g),
            _ => slice.sort_unstable_by_key(|c| c.b),
        }

        let mid = bucket.start + bucket.len() / 2;
        buckets.push(ColorBucket::from_slice(&samples, bucket.start, mid));
        buckets.push(ColorBucket::from_slice(&samples, mid, bucket.end));
    }

    let mut entries: Vec<PaletteEntry> = Vec::with_capacity(buckets.len());
    for b in buckets {
        let n = b.len() as u64;
        if n == 0 {
            continue;
        }
        let mut sr = 0u64;
        let mut sg = 0u64;
        let mut sb = 0u64;
        for c in &samples[b.start..b.end] {
            sr += c.r as u64;
            sg += c.g as u64;
            sb += c.b as u64;
        }
        let rgb = Rgb8::new(
            ((sr + n / 2) / n) as u8,
            ((sg + n / 2) / n) as u8,
            ((sb + n / 2) / n) as u8,
        );
        let argb = rgb.to_argb(0xFF);
        let share_bps = ((n * 10_000 + (total_samples as u64) / 2) / (total_samples as u64))
            .min(10_000) as u16;
        entries.push(PaletteEntry {
            rgb,
            argb,
            count: n as u32,
            share_bps,
            saturation_u8: rgb.saturation_u8(),
            luminance_x100k: relative_luminance_x100k(argb),
        });
    }

    // Deterministic descending population order.
    entries.sort_unstable_by(|a, b| b.count.cmp(&a.count).then_with(|| a.argb.cmp(&b.argb)));
    entries
}

// ---------------------------------------------------------------------------
// WCAG-AA Accent Theme Derivation
// ---------------------------------------------------------------------------

/// Selects the best accent seed color from `palette` by balancing saturation
/// and population share while avoiding degenerate near-black / near-white swatches
/// whenever a chromatic swatch exists.
fn select_accent_seed(palette: &[PaletteEntry]) -> u32 {
    if palette.is_empty() {
        return DEFAULT_ACCENT_ARGB;
    }
    let mut best_argb = palette[0].argb;
    let mut best_score = 0u64;
    for entry in palette {
        let sat = entry.saturation_u8 as u64;
        let pop = (entry.share_bps as u64) / 25; // 0..=400
        let lum = entry.luminance_x100k;
        // Prefer chromatic mid-range swatches over extreme blacks/whites.
        let lum_bonus = if lum >= 4_000 && lum <= 85_000 { 120 } else { 0 };
        let score = sat * 4 + pop + lum_bonus;
        if score > best_score {
            best_score = score;
            best_argb = entry.argb;
        }
    }
    best_argb
}

/// Derives a cohesive, WCAG-AA (`>= 4.50:1` / `>= 450`) guaranteed
/// [`AccentTheme`] from an extracted wallpaper palette.
pub fn derive_wcag_accent_theme(palette: &[PaletteEntry], mode: ThemeMode) -> AccentTheme {
    // Resolve Auto mode from population-weighted wallpaper luminance.
    let resolved_mode = match mode {
        ThemeMode::Dark => ThemeMode::Dark,
        ThemeMode::Light => ThemeMode::Light,
        ThemeMode::Auto => {
            if palette.is_empty() {
                ThemeMode::Dark
            } else {
                let mut lum_sum = 0u64;
                let mut w_sum = 0u64;
                for e in palette {
                    lum_sum += (e.luminance_x100k as u64) * (e.count as u64);
                    w_sum += e.count as u64;
                }
                let mean_lum = if w_sum > 0 { lum_sum / w_sum } else { 0 };
                if mean_lum >= 50_000 {
                    ThemeMode::Light
                } else {
                    ThemeMode::Dark
                }
            }
        }
    };

    let seed = select_accent_seed(palette);
    let is_dark = resolved_mode == ThemeMode::Dark;

    // Subtle wallpaper-tinted surfaces (8-10% seed tint).
    let (surface, surface_elevated, base_ink, glass_alpha) = if is_dark {
        (
            lerp_rgb_q8(0xFF14_161C, seed, 20),
            lerp_rgb_q8(0xFF1E_212B, seed, 24),
            0xFFF2_F4F8,
            0xB8u8,
        )
    } else {
        (
            lerp_rgb_q8(0xFFF4_F5F8, seed, 16),
            lerp_rgb_q8(0xFFFF_FFFF, seed, 10),
            0xFF14_161C,
            0xC8u8,
        )
    };

    // Primary ink on surface: guaranteed >= 4.5:1 on both surface and surface_elevated.
    let mut on_surface = adjust_for_wcag_contrast(base_ink, surface, WCAG_AA_NORMAL_X100, is_dark);
    if wcag_contrast_x100(on_surface, surface_elevated) < WCAG_AA_NORMAL_X100 {
        on_surface =
            adjust_for_wcag_contrast(on_surface, surface_elevated, WCAG_AA_NORMAL_X100, is_dark);
    }

    // Accent used as text/icon ink on surface: guaranteed >= 4.5:1 on both surfaces.
    let mut accent_on_surface =
        adjust_for_wcag_contrast(seed, surface, WCAG_AA_NORMAL_X100, is_dark);
    if wcag_contrast_x100(accent_on_surface, surface_elevated) < WCAG_AA_NORMAL_X100 {
        accent_on_surface = adjust_for_wcag_contrast(
            accent_on_surface,
            surface_elevated,
            WCAG_AA_NORMAL_X100,
            is_dark,
        );
    }

    // Primary interactive accent fill & its foreground ink (`on_accent`): guaranteed >= 4.5:1.
    let accent = seed;
    let c_white = wcag_contrast_x100(0xFFFF_FFFF, accent);
    let c_black = wcag_contrast_x100(0xFF00_0000, accent);
    let prefer_white_on_accent = c_white >= c_black;
    let on_accent = if prefer_white_on_accent {
        // Try soft near-white first; fall back to pure white if needed.
        if wcag_contrast_x100(0xFFFA_FBFC, accent) >= WCAG_AA_NORMAL_X100 {
            0xFFFA_FBFC
        } else {
            0xFFFF_FFFF
        }
    } else if wcag_contrast_x100(0xFF0E_1015, accent) >= WCAG_AA_NORMAL_X100 {
        0xFF0E_1015
    } else {
        0xFF00_0000
    };

    let glass_tint = ((glass_alpha as u32) << 24) | (surface & 0x00FF_FFFF);

    AccentTheme {
        mode: resolved_mode,
        surface,
        surface_elevated,
        on_surface,
        accent,
        on_accent,
        accent_on_surface,
        glass_tint,
        contrast_on_surface_x100: wcag_contrast_x100(on_surface, surface),
        contrast_accent_on_surface_x100: wcag_contrast_x100(accent_on_surface, surface),
        contrast_on_accent_x100: wcag_contrast_x100(on_accent, accent),
    }
}

/// Convenience helper: extracts palette from wallpaper buffer and derives a
/// WCAG-AA compliant [`AccentTheme`] in one call.
pub fn theme_from_wallpaper(
    pixels: &[u32],
    width: usize,
    height: usize,
    format: PixelFormat,
    mode: ThemeMode,
) -> AccentTheme {
    let palette = extract_wallpaper_palette(pixels, width, height, format, 8);
    derive_wcag_accent_theme(&palette, mode)
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn wcag_luminance_and_contrast_match_known_reference_values() {
        // Pure white vs pure black = 21.00:1 (2100).
        assert_eq!(relative_luminance_x100k(0xFF00_0000), 0);
        assert_eq!(relative_luminance_x100k(0xFFFF_FFFF), 100_000);
        assert_eq!(wcag_contrast_x100(0xFFFF_FFFF, 0xFF00_0000), 2100);
        assert_eq!(wcag_contrast_x100(0xFF00_0000, 0xFFFF_FFFF), 2100);

        // Identical colors = 1.00:1 (100).
        assert_eq!(wcag_contrast_x100(0xFF33_6699, 0xFF33_6699), 100);

        // Classic WCAG AA threshold reference: #767676 on #FFFFFF is ~4.54:1 (454).
        let c_gray = wcag_contrast_x100(0xFF76_7676, 0xFFFF_FFFF);
        assert!(
            (450..=460).contains(&c_gray),
            "expected #767676 on white ~4.54:1, got {c_gray}"
        );
    }

    #[test]
    fn median_cut_extracts_solid_wallpaper_as_single_swatch() {
        let color = 0xFF2A_7B9B;
        let buf = vec![color; 32 * 32];
        let pal = extract_wallpaper_palette(&buf, 32, 32, PixelFormat::Argb8888, 8);
        assert_eq!(pal.len(), 1);
        assert_eq!(pal[0].argb, color);
        assert_eq!(pal[0].share_bps, 10_000);
    }

    #[test]
    fn median_cut_extracts_gradient_and_multicolor_wallpapers_in_argb_and_bgra() {
        // 1. Horizontal red -> blue gradient (64x16).
        let w = 64;
        let h = 16;
        let mut grad = vec![0u32; w * h];
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 255) / (w - 1)) as u32;
                let b = 255 - r;
                grad[y * w + x] = 0xFF00_0000 | (r << 16) | b;
            }
        }
        let gpal = extract_wallpaper_palette(&grad, w, h, PixelFormat::Argb8888, 4);
        assert_eq!(gpal.len(), 4);
        let sum_bps: u32 = gpal.iter().map(|e| e.share_bps as u32).sum();
        assert!((9_990..=10_010).contains(&sum_bps), "shares should sum to ~10000 bps: {sum_bps}");

        // 2. 4-quadrant multi-color wallpaper in BGRA8888 (0xBBGGRRAA).
        let pack_bgra = |r: u8, g: u8, b: u8, a: u8| -> u32 {
            ((b as u32) << 24) | ((g as u32) << 16) | ((r as u32) << 8) | (a as u32)
        };
        let mut quad = vec![0u32; 32 * 32];
        for y in 0..32 {
            for x in 0..32 {
                quad[y * 32 + x] = match (x < 16, y < 16) {
                    (true, true) => pack_bgra(220, 30, 30, 255),   // red
                    (false, true) => pack_bgra(30, 200, 40, 255),  // green
                    (true, false) => pack_bgra(30, 60, 230, 255),  // blue
                    (false, false) => pack_bgra(235, 200, 20, 255), // gold
                };
            }
        }
        let qpal = extract_wallpaper_palette(&quad, 32, 32, PixelFormat::Bgra8888, 4);
        assert_eq!(qpal.len(), 4);
        let expected = [
            0xFFDC_1E1E,
            0xFF1E_C828,
            0xFF1E_3CE6,
            0xFFEB_C814,
        ];
        for exp in expected {
            assert!(
                qpal.iter().any(|e| e.argb == exp),
                "expected quadrant color {exp:#010X} in palette: {qpal:?}"
            );
        }
    }

    #[test]
    fn wcag_aa_contrast_guaranteed_across_extreme_colors_on_dark_and_light_themes() {
        // Test adversarial seeds: pure black, pure white, dark navy, neon yellow,
        // mid-gray, low-contrast pastel, saturated red/green/blue.
        let adversarial_colors = [
            0xFF00_0000,
            0xFFFF_FFFF,
            0xFF12_141A,
            0xFF1A_1F3A,
            0xFFFF_FF00,
            0xFF76_7676,
            0xFF80_8080,
            0xFFE8_EBF0,
            0xFFFF_0000,
            0xFF00_FF00,
            0xFF00_00FF,
            0xFF55_2211,
            0xFFCC_DDFF,
        ];

        for &color in &adversarial_colors {
            let buf = vec![color; 16 * 16];
            for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Auto] {
                let theme = theme_from_wallpaper(&buf, 16, 16, PixelFormat::Argb8888, mode);
                assert!(
                    theme.contrast_on_surface_x100 >= WCAG_AA_NORMAL_X100,
                    "on_surface failed WCAG-AA for seed {color:#010X} mode {mode:?}: {}",
                    theme.contrast_on_surface_x100
                );
                assert!(
                    theme.contrast_accent_on_surface_x100 >= WCAG_AA_NORMAL_X100,
                    "accent_on_surface failed WCAG-AA for seed {color:#010X} mode {mode:?}: {}",
                    theme.contrast_accent_on_surface_x100
                );
                assert!(
                    theme.contrast_on_accent_x100 >= WCAG_AA_NORMAL_X100,
                    "on_accent failed WCAG-AA for seed {color:#010X} mode {mode:?}: {}",
                    theme.contrast_on_accent_x100
                );
                // Also verify accent_on_surface holds on surface_elevated!
                assert!(
                    wcag_contrast_x100(theme.accent_on_surface, theme.surface_elevated)
                        >= WCAG_AA_NORMAL_X100,
                    "accent_on_surface failed WCAG-AA on surface_elevated for seed {color:#010X}"
                );
            }
        }
    }

    #[test]
    fn empty_and_zero_size_wallpaper_falls_back_cleanly() {
        assert!(extract_wallpaper_palette(&[], 0, 0, PixelFormat::Argb8888, 8).is_empty());
        let theme = derive_wcag_accent_theme(&[], ThemeMode::Auto);
        assert_eq!(theme.mode, ThemeMode::Dark);
        assert!(theme.contrast_on_surface_x100 >= WCAG_AA_NORMAL_X100);
        assert!(theme.contrast_accent_on_surface_x100 >= WCAG_AA_NORMAL_X100);
        assert!(theme.contrast_on_accent_x100 >= WCAG_AA_NORMAL_X100);
    }
}
