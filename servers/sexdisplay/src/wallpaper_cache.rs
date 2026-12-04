// SPDX-License-Identifier: GPL-3.0-only
//! Dynamic Theme Wallpaper Renderer & Row Cache (`#![no_std]`, zero heap).
//!
//! Renders smooth procedural bilinear + radial mesh-glow wallpapers matching
//! all 5 curated Weft system themes (`Noir`, `Alabaster`, `Nord`, `Tokyo Night`,
//! `Rose Pine`) with ordered 4x4 Bayer dithering to eliminate 8-bit gradient
//! banding completely.
//!
//! Design:
//! - Pure integer Q8 fixed-point math (`0..=255*256` per channel), zero floats,
//!   zero `sqrt`, zero heap allocation.
//! - Direct-mapped fixed-capacity row cache (`WallpaperCache<MAX_W, SLOTS>`)
//!   with O(1) lookup, automatic invalidation on theme or resolution change,
//!   and hit/miss telemetry.
//! - Outputs XRGB (`0x00RRGGBB`) matching `servers/sexdisplay` framebuffers.

/// Standard 4x4 ordered Bayer dithering threshold matrix (`0..=15`).
pub const BAYER_4X4: [[u8; 4]; 4] = [
    [0, 8, 2, 10],
    [12, 4, 14, 6],
    [3, 11, 1, 9],
    [15, 7, 13, 5],
];

/// Default maximum cached scanline width (2560 px).
pub const DEFAULT_CACHE_MAX_W: usize = 2560;
/// Default number of cached scanline slots.
pub const DEFAULT_CACHE_SLOTS: usize = 16;

/// Sentinel tag indicating an empty/invalid row cache slot.
const INVALID_TAG: u32 = u32::MAX;

/// The 5 curated Weft system themes (`crates/weft/src/theme.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum WallpaperTheme {
    /// Deep OLED-friendly charcoal with SexOS Crimson atmospheric glow.
    #[default]
    Noir = 0,
    /// Warm crisp alabaster light surface with subtle cobalt-mist glow.
    Alabaster = 1,
    /// Arctic bluish-slate polar night with Nord frost cyan/teal glows.
    Nord = 2,
    /// Deep indigo night with Tokyo blue and lavender-violet glows.
    TokyoNight = 3,
    /// Muted plum-charcoal with Rosé Pine rose and iris glows.
    RosePine = 4,
}

impl WallpaperTheme {
    /// All 5 curated Weft themes in canonical index order.
    pub const ALL: [WallpaperTheme; 5] = [
        WallpaperTheme::Noir,
        WallpaperTheme::Alabaster,
        WallpaperTheme::Nord,
        WallpaperTheme::TokyoNight,
        WallpaperTheme::RosePine,
    ];

    /// Maps a theme index (`0..=4`, wrapping cleanly) to [`WallpaperTheme`].
    #[inline]
    pub const fn from_index(idx: u8) -> Self {
        match idx % 5 {
            0 => Self::Noir,
            1 => Self::Alabaster,
            2 => Self::Nord,
            3 => Self::TokyoNight,
            _ => Self::RosePine,
        }
    }

    /// Parses a theme slug or display name (ASCII case-insensitive, zero heap).
    pub fn from_name(name: &str) -> Option<Self> {
        let b = name.as_bytes();
        // Compare ignoring ASCII case, spaces, hyphens, and underscores.
        fn eq_norm(input: &[u8], target: &[u8]) -> bool {
            let mut ti = 0usize;
            for &ch in input {
                if ch == b' ' || ch == b'-' || ch == b'_' {
                    continue;
                }
                if ti >= target.len() || ch.to_ascii_lowercase() != target[ti] {
                    return false;
                }
                ti += 1;
            }
            ti == target.len()
        }

        if eq_norm(b, b"noir") {
            Some(Self::Noir)
        } else if eq_norm(b, b"alabaster") || eq_norm(b, b"light") {
            Some(Self::Alabaster)
        } else if eq_norm(b, b"nord") {
            Some(Self::Nord)
        } else if eq_norm(b, b"tokyonight") {
            Some(Self::TokyoNight)
        } else if eq_norm(b, b"rosepine") {
            Some(Self::RosePine)
        } else {
            None
        }
    }

    /// Canonical slug matching `crates/weft/src/theme.rs`.
    #[inline]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Noir => "noir",
            Self::Alabaster => "alabaster",
            Self::Nord => "nord",
            Self::TokyoNight => "tokyo-night",
            Self::RosePine => "rose-pine",
        }
    }

    /// Human-readable display label.
    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Noir => "Noir",
            Self::Alabaster => "Alabaster",
            Self::Nord => "Nord",
            Self::TokyoNight => "Tokyo Night",
            Self::RosePine => "Rose Pine",
        }
    }

    /// True for light-mode themes (`Alabaster`).
    #[inline]
    pub const fn is_light(self) -> bool {
        matches!(self, Self::Alabaster)
    }

    /// Returns the curated procedural wallpaper palette for this theme.
    #[inline]
    pub const fn palette(self) -> WallpaperPalette {
        match self {
            // Noir: #0B0C10 window, #14161D surface, #2E3342 border, #E11D48 accent
            Self::Noir => WallpaperPalette {
                top_left: 0x0009_0A0E,
                top_right: 0x0010_131C,
                bottom_left: 0x000B_0C10,
                bottom_right: 0x0017_1A24,
                orb_a: MeshOrb { cx_q8: 196, cy_q8: 64, radius_q8: 160, color: 0x00E1_1D48, strength: 36 },
                orb_b: MeshOrb { cx_q8: 56, cy_q8: 196, radius_q8: 176, color: 0x002E_3342, strength: 72 },
            },
            // Alabaster: #F7F7F5 window, #FFFFFF surface, #E6E8E2 control, #1D4ED8 accent
            Self::Alabaster => WallpaperPalette {
                top_left: 0x00F8_F8F6,
                top_right: 0x00F0_F2EE,
                bottom_left: 0x00EA_ECE6,
                bottom_right: 0x00E2_E5DD,
                orb_a: MeshOrb { cx_q8: 192, cy_q8: 68, radius_q8: 168, color: 0x001D_4ED8, strength: 22 },
                orb_b: MeshOrb { cx_q8: 64, cy_q8: 188, radius_q8: 172, color: 0x00FF_FFFF, strength: 64 },
            },
            // Nord: #2E3440 window, #3B4252 surface, #88C0D0 accent, #8FBCBB focus
            Self::Nord => WallpaperPalette {
                top_left: 0x0024_2933,
                top_right: 0x002E_3440,
                bottom_left: 0x0029_2E39,
                bottom_right: 0x003B_4252,
                orb_a: MeshOrb { cx_q8: 188, cy_q8: 62, radius_q8: 164, color: 0x0088_C0D0, strength: 46 },
                orb_b: MeshOrb { cx_q8: 62, cy_q8: 192, radius_q8: 176, color: 0x008F_BCBB, strength: 34 },
            },
            // Tokyo Night: #1A1B26 window, #24283B surface, #7AA2F7 accent, #BB9AF7 focus
            Self::TokyoNight => WallpaperPalette {
                top_left: 0x0016_161E,
                top_right: 0x001A_1B26,
                bottom_left: 0x001F_2335,
                bottom_right: 0x0024_283B,
                orb_a: MeshOrb { cx_q8: 190, cy_q8: 66, radius_q8: 168, color: 0x007A_A2F7, strength: 48 },
                orb_b: MeshOrb { cx_q8: 66, cy_q8: 190, radius_q8: 172, color: 0x00BB_9AF7, strength: 38 },
            },
            // Rose Pine: #191724 window, #1F1D2E surface, #EBBCBA accent, #C4A7E7 focus
            Self::RosePine => WallpaperPalette {
                top_left: 0x0014_121E,
                top_right: 0x0019_1724,
                bottom_left: 0x001F_1D2E,
                bottom_right: 0x0026_233A,
                orb_a: MeshOrb { cx_q8: 188, cy_q8: 70, radius_q8: 164, color: 0x00EB_BCBA, strength: 44 },
                orb_b: MeshOrb { cx_q8: 64, cy_q8: 192, radius_q8: 174, color: 0x00C4_A7E7, strength: 40 },
            },
        }
    }
}

/// Radial atmospheric mesh glow orb in normalized Q8 UV space (`0..=256`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshOrb {
    /// Center X in `0..=256`.
    pub cx_q8: u16,
    /// Center Y in `0..=256`.
    pub cy_q8: u16,
    /// Radius in Q8 UV units (`> 0`).
    pub radius_q8: u16,
    /// Target XRGB tint color (`0x00RRGGBB`).
    pub color: u32,
    /// Peak blend strength (`0..=255`).
    pub strength: u8,
}

/// 4-corner bilinear gradient + 2-orb radial mesh palette (`0x00RRGGBB`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WallpaperPalette {
    pub top_left: u32,
    pub top_right: u32,
    pub bottom_left: u32,
    pub bottom_right: u32,
    pub orb_a: MeshOrb,
    pub orb_b: MeshOrb,
}

#[inline(always)]
const fn ch_r(c: u32) -> i32 {
    ((c >> 16) & 0xFF) as i32
}

#[inline(always)]
const fn ch_g(c: u32) -> i32 {
    ((c >> 8) & 0xFF) as i32
}

#[inline(always)]
const fn ch_b(c: u32) -> i32 {
    (c & 0xFF) as i32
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

/// Applies ordered 4x4 Bayer dithering to a Q8 RGB triple `(r_q8, g_q8, b_q8)`
/// (where each channel is in `0..=255*256`) and packs as XRGB (`0x00RRGGBB`).
///
/// Exact integer stops (`ch_q8 % 256 == 0`) are preserved noise-free across all
/// 16 Bayer cells, while fractional values dither smoothly with zero 8-bit banding.
#[inline(always)]
pub const fn dither_q8_pixel(r_q8: i32, g_q8: i32, b_q8: i32, x: usize, y: usize) -> u32 {
    let bayer = BAYER_4X4[y & 3][x & 3] as i32;
    let dither = (bayer << 4) + 8; // 8..=248 uniform in [0, 256)
    let r = clamp_u8((r_q8 + dither) >> 8);
    let g = clamp_u8((g_q8 + dither) >> 8);
    let b = clamp_u8((b_q8 + dither) >> 8);
    (r << 16) | (g << 8) | b
}

/// Evaluates a single orb's smooth quadratic radial blend weight (`0..=255`) at `(u_q8, v_q8)`.
#[inline(always)]
const fn orb_weight(orb: &MeshOrb, u_q8: i32, v_q8: i32) -> i32 {
    if orb.strength == 0 || orb.radius_q8 == 0 {
        return 0;
    }
    let dx = u_q8 - (orb.cx_q8 as i32);
    let dy = v_q8 - (orb.cy_q8 as i32);
    let d2 = dx * dx + dy * dy;
    let r = orb.radius_q8 as i32;
    let r2 = r * r;
    if d2 >= r2 {
        return 0;
    }
    // t = (1 - (d/r)^2) in Q8 (0..=256), squared for C1 smooth falloff at boundary.
    let t = ((r2 - d2) * 256) / r2;
    let falloff = (t * t) >> 8;
    (falloff * (orb.strength as i32)) >> 8
}

/// Renders a single procedural wallpaper pixel at `(x, y)` for a `w x h` viewport.
#[inline]
pub const fn render_pixel(theme: WallpaperTheme, x: usize, y: usize, w: usize, h: usize) -> u32 {
    let pal = theme.palette();
    let u_q8 = if w <= 1 {
        0
    } else {
        let cx = if x >= w { w - 1 } else { x };
        ((cx * 256) / (w - 1)) as i32
    };
    let v_q8 = if h <= 1 {
        0
    } else {
        let cy = if y >= h { h - 1 } else { y };
        ((cy * 256) / (h - 1)) as i32
    };

    let lr = ch_r(pal.top_left) * 256 + (ch_r(pal.bottom_left) - ch_r(pal.top_left)) * v_q8;
    let lg = ch_g(pal.top_left) * 256 + (ch_g(pal.bottom_left) - ch_g(pal.top_left)) * v_q8;
    let lb = ch_b(pal.top_left) * 256 + (ch_b(pal.bottom_left) - ch_b(pal.top_left)) * v_q8;

    let rr = ch_r(pal.top_right) * 256 + (ch_r(pal.bottom_right) - ch_r(pal.top_right)) * v_q8;
    let rg = ch_g(pal.top_right) * 256 + (ch_g(pal.bottom_right) - ch_g(pal.top_right)) * v_q8;
    let rb = ch_b(pal.top_right) * 256 + (ch_b(pal.bottom_right) - ch_b(pal.top_right)) * v_q8;

    let mut r_q8 = lr + (((rr - lr) * u_q8) >> 8);
    let mut g_q8 = lg + (((rg - lg) * u_q8) >> 8);
    let mut b_q8 = lb + (((rb - lb) * u_q8) >> 8);

    let wa = orb_weight(&pal.orb_a, u_q8, v_q8);
    if wa > 0 {
        r_q8 += ((ch_r(pal.orb_a.color) * 256 - r_q8) * wa) >> 8;
        g_q8 += ((ch_g(pal.orb_a.color) * 256 - g_q8) * wa) >> 8;
        b_q8 += ((ch_b(pal.orb_a.color) * 256 - b_q8) * wa) >> 8;
    }

    let wb = orb_weight(&pal.orb_b, u_q8, v_q8);
    if wb > 0 {
        r_q8 += ((ch_r(pal.orb_b.color) * 256 - r_q8) * wb) >> 8;
        g_q8 += ((ch_g(pal.orb_b.color) * 256 - g_q8) * wb) >> 8;
        b_q8 += ((ch_b(pal.orb_b.color) * 256 - b_q8) * wb) >> 8;
    }

    dither_q8_pixel(r_q8, g_q8, b_q8, x, y)
}

/// Renders an entire scanline `y` (width `w` of a `w x h` viewport) into `out[..w]`
/// using pre-interpolated row endpoints and ordered 4x4 Bayer dithering.
pub fn render_row(theme: WallpaperTheme, y: usize, w: usize, h: usize, out: &mut [u32]) {
    let n = w.min(out.len());
    if n == 0 {
        return;
    }
    let pal = theme.palette();
    let v_q8 = if h <= 1 {
        0
    } else {
        ((y.min(h - 1) * 256) / (h - 1)) as i32
    };

    // Vertical endpoints are invariant across the entire scanline.
    let lr = ch_r(pal.top_left) * 256 + (ch_r(pal.bottom_left) - ch_r(pal.top_left)) * v_q8;
    let lg = ch_g(pal.top_left) * 256 + (ch_g(pal.bottom_left) - ch_g(pal.top_left)) * v_q8;
    let lb = ch_b(pal.top_left) * 256 + (ch_b(pal.bottom_left) - ch_b(pal.top_left)) * v_q8;

    let rr = ch_r(pal.top_right) * 256 + (ch_r(pal.bottom_right) - ch_r(pal.top_right)) * v_q8;
    let rg = ch_g(pal.top_right) * 256 + (ch_g(pal.bottom_right) - ch_g(pal.top_right)) * v_q8;
    let rb = ch_b(pal.top_right) * 256 + (ch_b(pal.bottom_right) - ch_b(pal.top_right)) * v_q8;

    let dr = rr - lr;
    let dg = rg - lg;
    let db = rb - lb;

    let oa_r = ch_r(pal.orb_a.color) * 256;
    let oa_g = ch_g(pal.orb_a.color) * 256;
    let oa_b = ch_b(pal.orb_a.color) * 256;
    let ob_r = ch_r(pal.orb_b.color) * 256;
    let ob_g = ch_g(pal.orb_b.color) * 256;
    let ob_b = ch_b(pal.orb_b.color) * 256;

    let denom = if w <= 1 { 1 } else { w - 1 };
    let bayer_row = BAYER_4X4[y & 3];

    for (x, dst) in out[..n].iter_mut().enumerate() {
        let u_q8 = if w <= 1 { 0 } else { ((x * 256) / denom) as i32 };
        let mut r_q8 = lr + ((dr * u_q8) >> 8);
        let mut g_q8 = lg + ((dg * u_q8) >> 8);
        let mut b_q8 = lb + ((db * u_q8) >> 8);

        let wa = orb_weight(&pal.orb_a, u_q8, v_q8);
        if wa > 0 {
            r_q8 += ((oa_r - r_q8) * wa) >> 8;
            g_q8 += ((oa_g - g_q8) * wa) >> 8;
            b_q8 += ((oa_b - b_q8) * wa) >> 8;
        }

        let wb = orb_weight(&pal.orb_b, u_q8, v_q8);
        if wb > 0 {
            r_q8 += ((ob_r - r_q8) * wb) >> 8;
            g_q8 += ((ob_g - g_q8) * wb) >> 8;
            b_q8 += ((ob_b - b_q8) * wb) >> 8;
        }

        let dither = ((bayer_row[x & 3] as i32) << 4) + 8;
        let r = clamp_u8((r_q8 + dither) >> 8);
        let g = clamp_u8((g_q8 + dither) >> 8);
        let b = clamp_u8((b_q8 + dither) >> 8);
        *dst = (r << 16) | (g << 8) | b;
    }
}

/// Zero-heap direct-mapped wallpaper scanline cache.
///
/// Caches `SLOTS` rendered scanlines of up to `MAX_W` pixels each. Repeated
/// partial-damage repaints of the same rows hit the cache in O(1) without
/// re-evaluating gradients, mesh orbs, or Bayer dithering.
pub struct WallpaperCache<
    const MAX_W: usize = DEFAULT_CACHE_MAX_W,
    const SLOTS: usize = DEFAULT_CACHE_SLOTS,
> {
    theme: WallpaperTheme,
    width: usize,
    height: usize,
    tags: [u32; SLOTS],
    rows: [[u32; MAX_W]; SLOTS],
    hits: u64,
    misses: u64,
}

impl<const MAX_W: usize, const SLOTS: usize> WallpaperCache<MAX_W, SLOTS> {
    /// Creates an empty wallpaper row cache for `theme` and viewport `(width, height)`.
    pub const fn new(theme: WallpaperTheme, width: usize, height: usize) -> Self {
        let clamped_w = if width > MAX_W { MAX_W } else { width };
        Self {
            theme,
            width: clamped_w,
            height,
            tags: [INVALID_TAG; SLOTS],
            rows: [[0u32; MAX_W]; SLOTS],
            hits: 0,
            misses: 0,
        }
    }

    /// Active curated wallpaper theme.
    #[inline]
    pub const fn theme(&self) -> WallpaperTheme {
        self.theme
    }

    /// Cached viewport width (clamped to `MAX_W`).
    #[inline]
    pub const fn width(&self) -> usize {
        self.width
    }

    /// Cached viewport height.
    #[inline]
    pub const fn height(&self) -> usize {
        self.height
    }

    /// Total cache hits since creation or last `reset_stats`.
    #[inline]
    pub const fn hits(&self) -> u64 {
        self.hits
    }

    /// Total cache misses since creation or last `reset_stats`.
    #[inline]
    pub const fn misses(&self) -> u64 {
        self.misses
    }

    /// Invalidates all cached scanline slots.
    #[inline]
    pub fn invalidate(&mut self) {
        for tag in &mut self.tags {
            *tag = INVALID_TAG;
        }
    }

    /// Switches the active theme, invalidating the cache only if the theme changed.
    #[inline]
    pub fn set_theme(&mut self, theme: WallpaperTheme) {
        if self.theme != theme {
            self.theme = theme;
            self.invalidate();
        }
    }

    /// Updates viewport dimensions, invalidating the cache only if dimensions changed.
    #[inline]
    pub fn resize(&mut self, width: usize, height: usize) {
        let clamped_w = width.min(MAX_W);
        if self.width != clamped_w || self.height != height {
            self.width = clamped_w;
            self.height = height;
            self.invalidate();
        }
    }

    /// Returns a slice of `self.width()` XRGB pixels for scanline `y`, rendering
    /// and caching the row on a miss.
    pub fn get_or_render_row(&mut self, y: usize) -> &[u32] {
        if SLOTS == 0 || self.width == 0 {
            return &[];
        }
        let slot = y % SLOTS;
        let tag = y as u32;
        if self.tags[slot] == tag {
            self.hits += 1;
        } else {
            self.misses += 1;
            render_row(
                self.theme,
                y,
                self.width,
                self.height,
                &mut self.rows[slot][..self.width],
            );
            self.tags[slot] = tag;
        }
        &self.rows[slot][..self.width]
    }

    /// Blits a rectangular region `(x, y, w, h)` of the cached wallpaper into a
    /// strided XRGB framebuffer `dst`.
    pub fn blit_rect(
        &mut self,
        dst: &mut [u32],
        stride: usize,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
    ) {
        if stride == 0 || w == 0 || h == 0 || x >= stride || x >= self.width {
            return;
        }
        let copy_w = w.min(stride - x).min(self.width - x);
        let max_rows = dst.len() / stride;
        let y_end = y.saturating_add(h).min(max_rows).min(self.height);
        for row_y in y..y_end {
            let src = self.get_or_render_row(row_y);
            let dst_off = row_y * stride + x;
            dst[dst_off..dst_off + copy_w].copy_from_slice(&src[x..x + copy_w]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_five_weft_themes_parse_and_have_distinct_palettes() {
        assert_eq!(WallpaperTheme::ALL.len(), 5);
        assert_eq!(WallpaperTheme::from_name("Noir"), Some(WallpaperTheme::Noir));
        assert_eq!(WallpaperTheme::from_name("Alabaster"), Some(WallpaperTheme::Alabaster));
        assert_eq!(WallpaperTheme::from_name("Nord"), Some(WallpaperTheme::Nord));
        assert_eq!(WallpaperTheme::from_name("Tokyo Night"), Some(WallpaperTheme::TokyoNight));
        assert_eq!(WallpaperTheme::from_name("tokyo-night"), Some(WallpaperTheme::TokyoNight));
        assert_eq!(WallpaperTheme::from_name("Rose Pine"), Some(WallpaperTheme::RosePine));
        assert_eq!(WallpaperTheme::from_name("rose-pine"), Some(WallpaperTheme::RosePine));
        assert_eq!(WallpaperTheme::from_name("unknown"), None);

        assert!(WallpaperTheme::Alabaster.is_light());
        assert!(!WallpaperTheme::Noir.is_light());
        assert!(!WallpaperTheme::Nord.is_light());
        assert!(!WallpaperTheme::TokyoNight.is_light());
        assert!(!WallpaperTheme::RosePine.is_light());

        // Each theme's rendered center pixel must be unique and valid XRGB (top byte 0).
        let centers: [u32; 5] = core::array::from_fn(|i| {
            let t = WallpaperTheme::ALL[i];
            let px = render_pixel(t, 64, 36, 128, 72);
            assert_eq!(px >> 24, 0, "{t:?} must output XRGB with top byte 0");
            px
        });
        for i in 0..5 {
            for j in (i + 1)..5 {
                assert_ne!(centers[i], centers[j], "themes {i} and {j} collided");
            }
        }
    }

    #[test]
    fn render_row_matches_render_pixel_bit_for_bit() {
        let (w, h) = (96, 64);
        let mut row = [0u32; 96];
        for theme in WallpaperTheme::ALL {
            for y in [0usize, 1, 17, 31, 63] {
                render_row(theme, y, w, h, &mut row);
                for x in 0..w {
                    assert_eq!(
                        row[x],
                        render_pixel(theme, x, y, w, h),
                        "mismatch for {theme:?} at ({x}, {y})"
                    );
                }
            }
        }
    }

    #[test]
    fn bayer_4x4_dithering_preserves_exact_stops_and_eliminates_banding() {
        // Exact integer channel value (100 * 256) must stay exact 100 across all 16 Bayer cells.
        for y in 0..4 {
            for x in 0..4 {
                let px = dither_q8_pixel(100 * 256, 50 * 256, 200 * 256, x, y);
                assert_eq!(px, (100 << 16) | (50 << 8) | 200);
            }
        }

        // Halfway fractional value (100.5 -> 100*256 + 128) must produce 8x100 and 8x101 over a 4x4 tile.
        let mut sum_r = 0u32;
        let mut count_100 = 0u32;
        let mut count_101 = 0u32;
        for y in 0..4 {
            for x in 0..4 {
                let r = (dither_q8_pixel(100 * 256 + 128, 0, 0, x, y) >> 16) & 0xFF;
                sum_r += r;
                if r == 100 {
                    count_100 += 1;
                } else if r == 101 {
                    count_101 += 1;
                }
            }
        }
        assert_eq!(count_100, 8);
        assert_eq!(count_101, 8);
        assert_eq!(sum_r, 8 * 100 + 8 * 101);

        // Quarter fractional value (100.25 -> 100*256 + 64) must produce 12x100 and 4x101.
        let mut count_101_q = 0u32;
        for y in 0..4 {
            for x in 0..4 {
                let r = (dither_q8_pixel(100 * 256 + 64, 0, 0, x, y) >> 16) & 0xFF;
                if r == 101 {
                    count_101_q += 1;
                }
            }
        }
        assert_eq!(count_101_q, 4);
    }

    #[test]
    fn row_cache_hits_on_repeat_and_invalidates_on_theme_or_resize() {
        let mut cache: WallpaperCache<128, 8> = WallpaperCache::new(WallpaperTheme::Noir, 64, 48);

        // First access to row 5 misses.
        let r5_first = cache.get_or_render_row(5)[10];
        assert_eq!(cache.misses(), 1);
        assert_eq!(cache.hits(), 0);

        // Second access to row 5 hits and returns identical pixels.
        let r5_second = cache.get_or_render_row(5)[10];
        assert_eq!(r5_first, r5_second);
        assert_eq!(cache.misses(), 1);
        assert_eq!(cache.hits(), 1);

        // Setting the same theme is a no-op (cache stays warm).
        cache.set_theme(WallpaperTheme::Noir);
        let _ = cache.get_or_render_row(5);
        assert_eq!(cache.hits(), 2);

        // Switching to Alabaster invalidates the cache and produces light pixels.
        cache.set_theme(WallpaperTheme::Alabaster);
        let r5_alabaster = cache.get_or_render_row(5)[10];
        assert_eq!(cache.misses(), 2);
        assert_ne!(r5_alabaster, r5_first);
        // Alabaster is bright (> 200 in all channels).
        assert!(((r5_alabaster >> 16) & 0xFF) > 200);

        // Resizing invalidates the cache.
        cache.resize(80, 60);
        let _ = cache.get_or_render_row(5);
        assert_eq!(cache.misses(), 3);
    }

    #[test]
    fn blit_rect_copies_exact_subregion_and_reuses_cache() {
        let mut cache: WallpaperCache<64, 8> = WallpaperCache::new(WallpaperTheme::TokyoNight, 32, 24);
        let stride = 32;
        let mut fb = [0x00DE_ADBEu32; 32 * 24];

        cache.blit_rect(&mut fb, stride, 4, 2, 10, 6);
        assert_eq!(cache.misses(), 6);
        assert_eq!(cache.hits(), 0);

        // Verify inside rect matches render_pixel, outside remains untouched.
        for y in 0..24 {
            for x in 0..32 {
                let inside = (4..14).contains(&x) && (2..8).contains(&y);
                let expected = if inside {
                    render_pixel(WallpaperTheme::TokyoNight, x, y, 32, 24)
                } else {
                    0x00DE_ADBE
                };
                assert_eq!(fb[y * stride + x], expected, "mismatch at ({x}, {y})");
            }
        }

        // Blitting overlapping rows again should be 100% cache hits.
        cache.blit_rect(&mut fb, stride, 8, 2, 12, 6);
        assert_eq!(cache.misses(), 6);
        assert_eq!(cache.hits(), 6);
    }
}
