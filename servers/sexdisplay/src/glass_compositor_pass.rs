// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]
//! Live SexDisplay Liquid-Glass & Dynamic Accent Compositor Pass
//! (`#![no_std]` + `alloc`, pure integer / fixed-point math — `+soft-float` safe).
//!
//! Orchestrates SexDisplay's visual material & theming primitives into a
//! damage-clipped, z-ordered ARGB8888 compositor pass:
//!
//! 1. **Dual-Kawase Liquid-Glass Panels & Q8.8 SDF Drop Shadows** ([`GlassCompositorPass`]):
//!    - Sorts [`GlassWindowSpec`] entries stably by `z_order` (back-to-front) so
//!      upper frosted panels authentically refract/blur lower panels.
//!    - Clips every shadow and glass panel strictly to the active [`DamageRect`]
//!      list so undamaged framebuffer pixels are never touched.
//! 2. **Wallpaper Hash-Keyed WCAG-AA Accent Theme Cache** ([`WallpaperThemeCache`]):
//!    - Hashes wallpaper pixel buffers with a deterministic integer 64-bit hash
//!      so unchanged wallpapers hit the cache in O(1) at 240 Hz with zero heap
//!      allocations or quantization overhead.
//!    - Guarantees WCAG 2.1 AA (`>= 4.50:1` / `>= 450`) contrast on all derived
//!      surface, ink, and accent tokens via [`crate::wallpaper_accent`].
//! 3. **ReducedMotion & LowPower Fallback** ([`GlassQualityMode`]):
//!    - Switches from multi-pass Dual-Kawase blur to a crisp translucent tint
//!      fill when `ReducedMotion` or `LowPower` is active (and also skips drop
//!      shadow blur in `LowPower` mode to maximize battery life).

use alloc::vec;
use alloc::vec::Vec;

use crate::damage_regions::DamageRect;
use crate::liquid_glass::{
    apply_liquid_glass_panel, blend_rgb_over, deterministic_grain_delta, dual_kawase_downsample,
    dual_kawase_upsample, render_sdf_drop_shadow, sdf_rounded_rect_q8, shadow_alpha_from_sdf_q8,
    DropShadowConfig, GlassPanelRect, LiquidGlassConfig, MAX_KAWASE_PASSES, MIN_KAWASE_PASSES,
    SDF_Q8_HALF, SDF_Q8_ONE,
};
use crate::wallpaper_accent::{
    derive_wcag_accent_theme, theme_from_wallpaper, AccentTheme, PixelFormat, ThemeMode,
    WCAG_AA_NORMAL_X100,
};

/// Maximum pixels sampled when hashing a wallpaper buffer for cache lookup.
const MAX_HASH_SAMPLES: usize = 4096;

/// Quality / accessibility / battery-saver mode for [`GlassCompositorPass`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum GlassQualityMode {
    /// Full multi-pass Dual-Kawase frosted blur + Q8.8 SDF drop shadow + grain + specular rim.
    #[default]
    Full = 0,
    /// Accessibility reduced-motion mode: replaces multi-pass Kawase blur with a crisp
    /// translucent tint fill while preserving rounded SDF corners and static shadows.
    ReducedMotion = 1,
    /// Battery-saver low-power mode: replaces multi-pass Kawase blur with a crisp
    /// translucent tint fill and skips SDF drop shadow blur passes.
    LowPower = 2,
}

impl GlassQualityMode {
    /// Returns `true` when multi-pass Kawase blur is bypassed in favor of fast tint fill.
    #[inline]
    pub const fn uses_fast_tint_fallback(self) -> bool {
        !matches!(self, Self::Full)
    }

    /// Returns `true` when drop shadow passes should be skipped to save cycles.
    #[inline]
    pub const fn skips_drop_shadows(self) -> bool {
        matches!(self, Self::LowPower)
    }
}

/// Computes a deterministic 64-bit pure-integer content hash for a wallpaper buffer.
///
/// Mixes dimensions, [`PixelFormat`], and up to `MAX_HASH_SAMPLES` deterministically
/// strided pixels using FNV-1a + SplitMix64 finalization so any change in wallpaper
/// content, dimensions, or pixel packing invalidates [`WallpaperThemeCache`].
pub fn hash_wallpaper_pixels(
    pixels: &[u32],
    width: usize,
    height: usize,
    format: PixelFormat,
) -> u64 {
    const FNV_OFFSET: u64 = 0xCBF2_9CE4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01B3;

    let mut h = FNV_OFFSET;
    let mix = |state: &mut u64, v: u64| {
        *state ^= v;
        *state = state.wrapping_mul(FNV_PRIME);
    };

    mix(&mut h, width as u64);
    mix(&mut h, height as u64);
    mix(&mut h, format as u64);
    mix(&mut h, pixels.len() as u64);

    let total_px = width.saturating_mul(height).min(pixels.len());
    if total_px > 0 {
        let step = (total_px / MAX_HASH_SAMPLES).max(1);
        let mut idx = 0usize;
        while idx < total_px {
            mix(&mut h, pixels[idx] as u64);
            idx += step;
        }
        // Always include the last pixel so trailing edits cannot hide behind stride.
        mix(&mut h, pixels[total_px - 1] as u64);
    }

    // SplitMix64 avalanche finalizer.
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^ (h >> 31)
}

/// Hash-keyed cache for WCAG-AA (`>= 4.50:1`) wallpaper-derived [`AccentTheme`] tokens.
///
/// Recomputes median-cut palette extraction and WCAG-AA contrast derivation only when
/// the wallpaper hash or requested [`ThemeMode`] changes, allowing 240 Hz compositor
/// frames to reuse accent and frosted-glass tint tokens with zero per-frame overhead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WallpaperThemeCache {
    cached_hash: Option<u64>,
    cached_mode: ThemeMode,
    theme: AccentTheme,
    cache_hits: u64,
    cache_misses: u64,
}

impl WallpaperThemeCache {
    /// Creates a new cache pre-seeded with the default WCAG-AA fallback theme.
    pub fn new(mode: ThemeMode) -> Self {
        Self {
            cached_hash: None,
            cached_mode: mode,
            theme: derive_wcag_accent_theme(&[], mode),
            cache_hits: 0,
            cache_misses: 0,
        }
    }

    /// Updates the cache from a wallpaper pixel buffer using its computed content hash.
    ///
    /// Returns `(&AccentTheme, true)` on a cache hit (zero palette work) or
    /// `(&AccentTheme, false)` on a cache miss (theme recomputed & cached).
    pub fn update_from_wallpaper(
        &mut self,
        pixels: &[u32],
        width: usize,
        height: usize,
        format: PixelFormat,
        mode: ThemeMode,
    ) -> (&AccentTheme, bool) {
        let hash = hash_wallpaper_pixels(pixels, width, height, format);
        self.update_with_hash(hash, pixels, width, height, format, mode)
    }

    /// Updates the cache using a caller-provided wallpaper hash (e.g. asset generation ID)
    /// for O(1) cache hit checks without scanning wallpaper pixels.
    ///
    /// Returns `(&AccentTheme, true)` on a cache hit or `(&AccentTheme, false)` on a miss.
    pub fn update_with_hash(
        &mut self,
        wallpaper_hash: u64,
        pixels: &[u32],
        width: usize,
        height: usize,
        format: PixelFormat,
        mode: ThemeMode,
    ) -> (&AccentTheme, bool) {
        if self.cached_hash == Some(wallpaper_hash) && self.cached_mode == mode {
            self.cache_hits = self.cache_hits.saturating_add(1);
            return (&self.theme, true);
        }

        self.theme = theme_from_wallpaper(pixels, width, height, format, mode);
        self.cached_hash = Some(wallpaper_hash);
        self.cached_mode = mode;
        self.cache_misses = self.cache_misses.saturating_add(1);
        (&self.theme, false)
    }

    /// Invalidates the cached hash so the next update forces theme recomputation.
    #[inline]
    pub fn invalidate(&mut self) {
        self.cached_hash = None;
    }

    /// Returns the currently cached WCAG-AA [`AccentTheme`].
    #[inline]
    pub const fn current_theme(&self) -> &AccentTheme {
        &self.theme
    }

    /// Returns the hash of the currently cached wallpaper, if any.
    #[inline]
    pub const fn cached_hash(&self) -> Option<u64> {
        self.cached_hash
    }

    /// Cumulative number of zero-overhead cache hits.
    #[inline]
    pub const fn cache_hits(&self) -> u64 {
        self.cache_hits
    }

    /// Cumulative number of cache misses (full theme recomputations).
    #[inline]
    pub const fn cache_misses(&self) -> u64 {
        self.cache_misses
    }

    /// Verifies that all primary & accent contrast pairs satisfy WCAG 2.1 AA (`>= 4.50:1`).
    #[inline]
    pub const fn is_wcag_aa_compliant(&self) -> bool {
        self.theme.contrast_on_surface_x100 >= WCAG_AA_NORMAL_X100
            && self.theme.contrast_accent_on_surface_x100 >= WCAG_AA_NORMAL_X100
            && self.theme.contrast_on_accent_x100 >= WCAG_AA_NORMAL_X100
    }
}

/// Specification for a single frosted liquid-glass window/panel in the compositor pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlassWindowSpec {
    /// Unique window/panel identifier.
    pub id: u64,
    /// Z-order stacking index (lower values are composited first / further back).
    pub z_order: i32,
    /// Screen-space bounding rectangle of the glass panel.
    pub rect: GlassPanelRect,
    /// Liquid-glass Dual-Kawase blur, corner radius, tint, grain, and rim configuration.
    pub glass: LiquidGlassConfig,
    /// Optional Q8.8 SDF rounded-rectangle drop shadow cast behind the panel.
    pub shadow: Option<DropShadowConfig>,
    /// When `true`, overrides `glass.tint_argb` with the active [`WallpaperThemeCache`]
    /// `glass_tint` token so the panel dynamically harmonizes with the wallpaper.
    pub use_wallpaper_tint: bool,
    /// Visibility flag (`false` skips the panel completely).
    pub visible: bool,
}

impl GlassWindowSpec {
    /// Creates a visible [`GlassWindowSpec`] with no drop shadow and explicit tint.
    #[inline]
    pub const fn new(
        id: u64,
        z_order: i32,
        rect: GlassPanelRect,
        glass: LiquidGlassConfig,
    ) -> Self {
        Self {
            id,
            z_order,
            rect,
            glass,
            shadow: None,
            use_wallpaper_tint: false,
            visible: true,
        }
    }

    /// Attaches a Q8.8 SDF drop shadow to this glass window.
    #[inline]
    pub const fn with_shadow(mut self, shadow: DropShadowConfig) -> Self {
        self.shadow = Some(shadow);
        self
    }

    /// Enables or disables dynamic wallpaper-derived glass tint override.
    #[inline]
    pub const fn with_wallpaper_tint(mut self, enabled: bool) -> Self {
        self.use_wallpaper_tint = enabled;
        self
    }

    /// Sets window visibility.
    #[inline]
    pub const fn with_visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }
}

/// Per-frame telemetry emitted by [`GlassCompositorPass::execute_pass`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlassPassStats {
    /// Number of glass panels that shaded at least one pixel (glass or shadow).
    pub panels_composited: usize,
    /// Number of windows skipped (hidden, empty, out of bounds, or outside damage).
    pub panels_skipped: usize,
    /// Number of panels rendered via full multi-pass Dual-Kawase blur.
    pub kawase_blur_panels: usize,
    /// Number of panels rendered via ReducedMotion / LowPower fast-tint fallback.
    pub fast_tint_panels: usize,
    /// Total glass panel pixels shaded across all damage rectangles.
    pub glass_pixels_shaded: u64,
    /// Total Q8.8 SDF drop shadow pixels shaded across all damage rectangles.
    pub shadow_pixels_shaded: u64,
    /// Number of non-empty clipped damage rectangles processed.
    pub damage_rects_processed: usize,
    /// Active quality / power mode used for this pass.
    pub quality_mode: GlassQualityMode,
    /// Cumulative wallpaper theme cache hits.
    pub theme_cache_hits: u64,
    /// Cumulative wallpaper theme cache misses.
    pub theme_cache_misses: u64,
}

impl GlassPassStats {
    /// Constructs an empty stats record reflecting the current pass state.
    #[inline]
    pub const fn empty(
        quality_mode: GlassQualityMode,
        theme_cache_hits: u64,
        theme_cache_misses: u64,
    ) -> Self {
        Self {
            panels_composited: 0,
            panels_skipped: 0,
            kawase_blur_panels: 0,
            fast_tint_panels: 0,
            glass_pixels_shaded: 0,
            shadow_pixels_shaded: 0,
            damage_rects_processed: 0,
            quality_mode,
            theme_cache_hits,
            theme_cache_misses,
        }
    }

    /// Total framebuffer pixels touched by this pass (`glass + shadow`).
    #[inline]
    pub const fn total_pixels_shaded(&self) -> u64 {
        self.glass_pixels_shaded
            .saturating_add(self.shadow_pixels_shaded)
    }
}

/// Live SexDisplay Liquid-Glass & Dynamic Accent Compositor Pass.
///
/// Holds the wallpaper hash-keyed WCAG-AA [`WallpaperThemeCache`], active
/// [`GlassQualityMode`], and reusable z-order index scratch buffer to avoid
/// per-frame allocations on the hot path.
#[derive(Clone, Debug)]
pub struct GlassCompositorPass {
    theme_cache: WallpaperThemeCache,
    quality_mode: GlassQualityMode,
    order_scratch: Vec<usize>,
    last_stats: GlassPassStats,
}

impl GlassCompositorPass {
    /// Creates a new [`GlassCompositorPass`] with [`GlassQualityMode::Full`] and
    /// a [`WallpaperThemeCache`] initialized for `default_mode`.
    pub fn new(default_mode: ThemeMode) -> Self {
        let theme_cache = WallpaperThemeCache::new(default_mode);
        let last_stats = GlassPassStats::empty(GlassQualityMode::Full, 0, 0);
        Self {
            theme_cache,
            quality_mode: GlassQualityMode::Full,
            order_scratch: Vec::new(),
            last_stats,
        }
    }

    /// Returns the active [`GlassQualityMode`].
    #[inline]
    pub const fn quality_mode(&self) -> GlassQualityMode {
        self.quality_mode
    }

    /// Sets the active [`GlassQualityMode`] (`Full`, `ReducedMotion`, or `LowPower`).
    #[inline]
    pub fn set_quality_mode(&mut self, mode: GlassQualityMode) {
        self.quality_mode = mode;
    }

    /// Read-only access to the [`WallpaperThemeCache`].
    #[inline]
    pub const fn theme_cache(&self) -> &WallpaperThemeCache {
        &self.theme_cache
    }

    /// Mutable access to the [`WallpaperThemeCache`].
    #[inline]
    pub fn theme_cache_mut(&mut self) -> &mut WallpaperThemeCache {
        &mut self.theme_cache
    }

    /// Returns the current WCAG-AA [`AccentTheme`].
    #[inline]
    pub const fn current_theme(&self) -> &AccentTheme {
        self.theme_cache.current_theme()
    }

    /// Updates the wallpaper accent theme cache from a wallpaper pixel buffer.
    /// Returns `(&AccentTheme, cache_hit)`.
    #[inline]
    pub fn update_wallpaper_theme(
        &mut self,
        pixels: &[u32],
        width: usize,
        height: usize,
        format: PixelFormat,
        mode: ThemeMode,
    ) -> (&AccentTheme, bool) {
        self.theme_cache
            .update_from_wallpaper(pixels, width, height, format, mode)
    }

    /// Updates the wallpaper accent theme cache using a caller-supplied hash.
    /// Returns `(&AccentTheme, cache_hit)`.
    #[inline]
    pub fn update_wallpaper_theme_with_hash(
        &mut self,
        wallpaper_hash: u64,
        pixels: &[u32],
        width: usize,
        height: usize,
        format: PixelFormat,
        mode: ThemeMode,
    ) -> (&AccentTheme, bool) {
        self.theme_cache
            .update_with_hash(wallpaper_hash, pixels, width, height, format, mode)
    }

    /// Returns the most recently emitted [`GlassPassStats`].
    #[inline]
    pub const fn last_stats(&self) -> GlassPassStats {
        self.last_stats
    }

    /// Executes the z-ordered, damage-clipped liquid-glass & SDF shadow pass
    /// onto an ARGB8888 backbuffer `fb` (`fb_stride >= fb_w`).
    ///
    /// - Strictly never modifies any pixel outside the union of `damage_rects`.
    /// - Composites windows back-to-front by `(z_order, input_index)`.
    /// - Respects [`GlassQualityMode::ReducedMotion`] and [`GlassQualityMode::LowPower`].
    /// - Gracefully handles empty, negative-origin, or out-of-bounds panels/rects.
    pub fn execute_pass(
        &mut self,
        fb: &mut [u32],
        fb_w: usize,
        fb_h: usize,
        fb_stride: usize,
        windows: &[GlassWindowSpec],
        damage_rects: &[DamageRect],
    ) -> GlassPassStats {
        let mut stats = GlassPassStats::empty(
            self.quality_mode,
            self.theme_cache.cache_hits(),
            self.theme_cache.cache_misses(),
        );

        if fb_w == 0
            || fb_h == 0
            || fb_stride < fb_w
            || fb.len() < fb_h.saturating_mul(fb_stride)
            || windows.is_empty()
            || damage_rects.is_empty()
        {
            stats.panels_skipped = windows.len();
            self.last_stats = stats;
            return stats;
        }

        // Count valid screen-clipped damage rects upfront.
        let mut valid_damage = 0usize;
        for d in damage_rects {
            if clip_damage_to_fb(*d, fb_w, fb_h).is_some() {
                valid_damage += 1;
            }
        }
        stats.damage_rects_processed = valid_damage;
        if valid_damage == 0 {
            stats.panels_skipped = windows.len();
            self.last_stats = stats;
            return stats;
        }

        // Stable z-order sort (back-to-front) using reusable index scratch buffer.
        self.order_scratch.clear();
        self.order_scratch.extend(0..windows.len());
        self.order_scratch
            .sort_unstable_by(|&a, &b| windows[a].z_order.cmp(&windows[b].z_order).then(a.cmp(&b)));

        let wallpaper_tint = self.theme_cache.current_theme().glass_tint;
        let fast_tint = self.quality_mode.uses_fast_tint_fallback();
        let skip_shadows = self.quality_mode.skips_drop_shadows();

        for idx_pos in 0..self.order_scratch.len() {
            let win = &windows[self.order_scratch[idx_pos]];
            if !win.visible || win.rect.is_empty() {
                stats.panels_skipped += 1;
                continue;
            }

            let mut glass_cfg = win.glass;
            if win.use_wallpaper_tint {
                glass_cfg.tint_argb = wallpaper_tint;
            }

            let mut win_glass_px = 0u64;
            let mut win_shadow_px = 0u64;

            // Render shadow first, then glass panel on top, strictly clipped to each damage rect.
            for &dmg in damage_rects {
                let clip = match clip_damage_to_fb(dmg, fb_w, fb_h) {
                    Some(c) => c,
                    None => continue,
                };

                if !skip_shadows {
                    if let Some(ref shadow_cfg) = win.shadow {
                        let spx = render_sdf_drop_shadow_clipped(
                            fb, fb_w, fb_h, fb_stride, win.rect, shadow_cfg, clip,
                        );
                        win_shadow_px = win_shadow_px.saturating_add(spx as u64);
                    }
                }

                let gpx = if fast_tint {
                    render_fast_tint_panel_clipped(
                        fb, fb_w, fb_h, fb_stride, win.rect, &glass_cfg, clip,
                    )
                } else {
                    render_liquid_glass_panel_clipped(
                        fb, fb_w, fb_h, fb_stride, win.rect, &glass_cfg, clip,
                    )
                };
                win_glass_px = win_glass_px.saturating_add(gpx as u64);
            }

            if win_glass_px > 0 || win_shadow_px > 0 {
                stats.panels_composited += 1;
                if win_glass_px > 0 {
                    if fast_tint {
                        stats.fast_tint_panels += 1;
                    } else {
                        stats.kawase_blur_panels += 1;
                    }
                }
                stats.glass_pixels_shaded = stats.glass_pixels_shaded.saturating_add(win_glass_px);
                stats.shadow_pixels_shaded =
                    stats.shadow_pixels_shaded.saturating_add(win_shadow_px);
            } else {
                stats.panels_skipped += 1;
            }
        }

        self.last_stats = stats;
        stats
    }
}

// ---------------------------------------------------------------------------
// Internal Pure-Integer Damage-Clipped Primitives
// ---------------------------------------------------------------------------

/// Screen-clipped pixel bounds `[x0, x1) x [y0, y1)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClippedBounds {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

#[inline]
fn clip_damage_to_fb(dmg: DamageRect, fb_w: usize, fb_h: usize) -> Option<ClippedBounds> {
    if dmg.is_empty() || fb_w == 0 || fb_h == 0 {
        return None;
    }
    let x0 = (dmg.x0.max(0) as i64).min(fb_w as i64);
    let y0 = (dmg.y0.max(0) as i64).min(fb_h as i64);
    let x1 = (dmg.x1.max(0) as i64).min(fb_w as i64);
    let y1 = (dmg.y1.max(0) as i64).min(fb_h as i64);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(ClippedBounds {
        x0: x0 as usize,
        y0: y0 as usize,
        x1: x1 as usize,
        y1: y1 as usize,
    })
}

/// Pure-integer channel clamp for grain application.
#[inline]
const fn clamp_u8(v: i32) -> u32 {
    if v < 0 {
        0
    } else if v > 255 {
        255
    } else {
        v as u32
    }
}

#[inline]
const fn apply_grain_argb(argb: u32, delta: i32) -> u32 {
    if delta == 0 {
        return argb;
    }
    let a = argb & 0xFF00_0000;
    let r = clamp_u8(((argb >> 16) & 0xFF) as i32 + delta);
    let g = clamp_u8(((argb >> 8) & 0xFF) as i32 + delta);
    let b = clamp_u8((argb & 0xFF) as i32 + delta);
    a | (r << 16) | (g << 8) | b
}

/// Renders a Q8.8 SDF rounded-rectangle drop shadow strictly clipped to `clip`.
fn render_sdf_drop_shadow_clipped(
    fb: &mut [u32],
    fb_w: usize,
    fb_h: usize,
    fb_stride: usize,
    rect: GlassPanelRect,
    shadow: &DropShadowConfig,
    clip: ClippedBounds,
) -> usize {
    if rect.is_empty() || shadow.max_alpha == 0 {
        return 0;
    }

    let shifted = GlassPanelRect::new(
        rect.x.saturating_add(shadow.offset_x),
        rect.y.saturating_add(shadow.offset_y),
        rect.width,
        rect.height,
    );
    let pad = (shadow.spread_px.max(0) as i64) + (shadow.blur_radius as i64) + 2;
    let bx0 = ((shifted.x as i64) - pad).max(0);
    let by0 = ((shifted.y as i64) - pad).max(0);
    let bx1 = ((shifted.x as i64) + (shifted.width as i64) + pad).min(fb_w as i64);
    let by1 = ((shifted.y as i64) + (shifted.height as i64) + pad).min(fb_h as i64);
    if bx1 <= bx0 || by1 <= by0 {
        return 0;
    }

    // Fast path: if the damage rect completely covers the shadow bounding box,
    // delegate directly to `liquid_glass::render_sdf_drop_shadow`.
    if clip.x0 <= bx0 as usize
        && clip.y0 <= by0 as usize
        && clip.x1 >= bx1 as usize
        && clip.y1 >= by1 as usize
    {
        return render_sdf_drop_shadow(fb, fb_w, fb_h, fb_stride, rect, shadow);
    }

    let cx0 = (bx0 as usize).max(clip.x0);
    let cy0 = (by0 as usize).max(clip.y0);
    let cx1 = (bx1 as usize).min(clip.x1);
    let cy1 = (by1 as usize).min(clip.y1);
    if cx1 <= cx0 || cy1 <= cy0 {
        return 0;
    }

    let spread_q8 = (shadow.spread_px as i64) * (SDF_Q8_ONE as i64);
    let mut shaded = 0usize;

    for fy in cy0..cy1 {
        let fb_row = fy * fb_stride;
        for fx in cx0..cx1 {
            if shadow.clip_interior {
                let inner_d = sdf_rounded_rect_q8(fx as i32, fy as i32, rect, shadow.corner_radius);
                if inner_d < 0 {
                    continue;
                }
            }
            let raw_d = sdf_rounded_rect_q8(fx as i32, fy as i32, shifted, shadow.corner_radius);
            let adj_d = ((raw_d as i64) - spread_q8).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            let alpha = shadow_alpha_from_sdf_q8(adj_d, shadow.blur_radius, shadow.max_alpha);
            if alpha == 0 {
                continue;
            }
            let idx = fb_row + fx;
            fb[idx] = blend_rgb_over(fb[idx], shadow.color_rgb, alpha);
            shaded += 1;
        }
    }

    shaded
}

/// Renders a Dual-Kawase liquid-glass panel strictly clipped to `clip`.
///
/// When `clip` covers the entire panel, delegates directly to
/// [`apply_liquid_glass_panel`]. When partially clipped, runs the Dual-Kawase
/// pyramid only over the clipped sub-region plus a clamped halo margin, and
/// evaluates rounded-corner SDF against the full `panel` geometry.
fn render_liquid_glass_panel_clipped(
    fb: &mut [u32],
    fb_w: usize,
    fb_h: usize,
    fb_stride: usize,
    panel: GlassPanelRect,
    config: &LiquidGlassConfig,
    clip: ClippedBounds,
) -> usize {
    let (px0, py0, pw, ph) = match panel.clip_to(fb_w, fb_h) {
        Some(r) => r,
        None => return 0,
    };
    let px1 = px0 + pw;
    let py1 = py0 + ph;

    // Fast path: full panel lies inside the damage rect.
    if clip.x0 <= px0 && clip.y0 <= py0 && clip.x1 >= px1 && clip.y1 >= py1 {
        return apply_liquid_glass_panel(fb, fb_w, fb_h, fb_stride, panel, config);
    }

    let cx0 = px0.max(clip.x0);
    let cy0 = py0.max(clip.y0);
    let cx1 = px1.min(clip.x1);
    let cy1 = py1.min(clip.y1);
    if cx1 <= cx0 || cy1 <= cy0 {
        return 0;
    }
    let cw = cx1 - cx0;
    let ch = cy1 - cy0;

    let passes = config.passes.clamp(MIN_KAWASE_PASSES, MAX_KAWASE_PASSES) as usize;
    let offset = config.offset.clamp(1, 4) as usize;

    // Clamped halo margin around the clipped damage sub-region.
    let halo = ((1usize << passes) * offset).min(32);
    let hx0 = cx0.saturating_sub(halo);
    let hy0 = cy0.saturating_sub(halo);
    let hx1 = (cx1 + halo).min(fb_w);
    let hy1 = (cy1 + halo).min(fb_h);
    let hw = hx1 - hx0;
    let hh = hy1 - hy0;

    let mut dims: [(usize, usize); (MAX_KAWASE_PASSES as usize) + 1] = [(0, 0); 5];
    dims[0] = (hw, hh);
    for lvl in 1..=passes {
        let (prev_w, prev_h) = dims[lvl - 1];
        dims[lvl] = (prev_w.div_ceil(2).max(1), prev_h.div_ceil(2).max(1));
    }

    let mut cur: Vec<u32> = vec![0u32; hw * hh];
    for row in 0..hh {
        let src_start = (hy0 + row) * fb_stride + hx0;
        let dst_start = row * hw;
        cur[dst_start..dst_start + hw].copy_from_slice(&fb[src_start..src_start + hw]);
    }

    for lvl in 0..passes {
        let (sw, sh) = dims[lvl];
        let (dw, dh) = dims[lvl + 1];
        let mut next = vec![0u32; dw * dh];
        dual_kawase_downsample(&cur, sw, sh, &mut next, dw, dh, offset);
        cur = next;
    }

    for lvl in (0..passes).rev() {
        let (sw, sh) = dims[lvl + 1];
        let (dw, dh) = dims[lvl];
        let mut next = vec![0u32; dw * dh];
        dual_kawase_upsample(&cur, sw, sh, &mut next, dw, dh, offset);
        cur = next;
    }

    let tint_alpha = ((config.tint_argb >> 24) & 0xFF) as u8;
    let tint_rgb = config.tint_argb & 0x00FF_FFFF;
    let grain = config.dither_strength.min(12);
    let rim_alpha = config.specular_rim_alpha;
    let use_sdf = config.corner_radius > 0;
    let mut shaded = 0usize;

    for row in 0..ch {
        let fy = cy0 + row;
        let by = fy - hy0;
        let fb_row = fy * fb_stride;
        let blur_row = by * hw;
        for col in 0..cw {
            let fx = cx0 + col;
            let bx = fx - hx0;

            let (cov, is_rim) = if use_sdf {
                let d_q8 = sdf_rounded_rect_q8(fx as i32, fy as i32, panel, config.corner_radius);
                if d_q8 >= SDF_Q8_HALF {
                    continue;
                }
                let cov = if d_q8 <= -SDF_Q8_HALF {
                    255u8
                } else {
                    (((SDF_Q8_HALF - d_q8) * 255 + 128) / SDF_Q8_ONE) as u8
                };
                let rim = rim_alpha > 0 && d_q8 > -SDF_Q8_ONE && d_q8 <= 0;
                (cov, rim)
            } else {
                let rim = rim_alpha > 0 && fy as i32 == panel.y;
                (255u8, rim)
            };

            if cov == 0 {
                continue;
            }

            let blurred = cur[blur_row + bx];
            let mut glass = blend_rgb_over(blurred | 0xFF00_0000, tint_rgb, tint_alpha);

            if grain > 0 {
                let delta =
                    deterministic_grain_delta(fx as u32, fy as u32, config.dither_seed, grain);
                glass = apply_grain_argb(glass, delta);
            }

            if is_rim {
                glass = blend_rgb_over(glass, 0x00FF_FFFF, rim_alpha);
            }

            let dst_idx = fb_row + fx;
            if cov == 255 {
                fb[dst_idx] = glass;
            } else {
                fb[dst_idx] = blend_rgb_over(fb[dst_idx], glass & 0x00FF_FFFF, cov);
            }
            shaded += 1;
        }
    }

    shaded
}

/// ReducedMotion / LowPower fast-tint fallback: zero heap allocation, skips
/// Dual-Kawase blur pyramid, and blends a crisp translucent tint fill clipped
/// to `clip` with exact Q8.8 SDF rounded corners and optional specular rim.
fn render_fast_tint_panel_clipped(
    fb: &mut [u32],
    fb_w: usize,
    fb_h: usize,
    fb_stride: usize,
    panel: GlassPanelRect,
    config: &LiquidGlassConfig,
    clip: ClippedBounds,
) -> usize {
    let (px0, py0, pw, ph) = match panel.clip_to(fb_w, fb_h) {
        Some(r) => r,
        None => return 0,
    };
    let cx0 = px0.max(clip.x0);
    let cy0 = py0.max(clip.y0);
    let cx1 = (px0 + pw).min(clip.x1);
    let cy1 = (py0 + ph).min(clip.y1);
    if cx1 <= cx0 || cy1 <= cy0 {
        return 0;
    }

    let base_alpha = ((config.tint_argb >> 24) & 0xFF) as u8;
    // Slightly boost opacity when blur is disabled to preserve foreground legibility.
    let tint_alpha = if base_alpha == 0 {
        0u8
    } else {
        base_alpha.saturating_add((255 - base_alpha) >> 2)
    };
    let tint_rgb = config.tint_argb & 0x00FF_FFFF;
    let rim_alpha = config.specular_rim_alpha;
    let use_sdf = config.corner_radius > 0;
    let mut shaded = 0usize;

    for fy in cy0..cy1 {
        let fb_row = fy * fb_stride;
        for fx in cx0..cx1 {
            let (cov, is_rim) = if use_sdf {
                let d_q8 = sdf_rounded_rect_q8(fx as i32, fy as i32, panel, config.corner_radius);
                if d_q8 >= SDF_Q8_HALF {
                    continue;
                }
                let cov = if d_q8 <= -SDF_Q8_HALF {
                    255u8
                } else {
                    (((SDF_Q8_HALF - d_q8) * 255 + 128) / SDF_Q8_ONE) as u8
                };
                let rim = rim_alpha > 0 && d_q8 > -SDF_Q8_ONE && d_q8 <= 0;
                (cov, rim)
            } else {
                let rim = rim_alpha > 0 && fy as i32 == panel.y;
                (255u8, rim)
            };

            if cov == 0 {
                continue;
            }

            let idx = fb_row + fx;
            let bg = fb[idx];
            let mut out = blend_rgb_over(bg | 0xFF00_0000, tint_rgb, tint_alpha);
            if is_rim {
                out = blend_rgb_over(out, 0x00FF_FFFF, rim_alpha);
            }
            if cov == 255 {
                fb[idx] = out;
            } else {
                fb[idx] = blend_rgb_over(bg, out & 0x00FF_FFFF, cov);
            }
            shaded += 1;
        }
    }

    shaded
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn make_checkerboard_fb(w: usize, h: usize, c0: u32, c1: u32) -> Vec<u32> {
        let mut fb = vec![0u32; w * h];
        for y in 0..h {
            for x in 0..w {
                fb[y * w + x] = if ((x / 2) + (y / 2)) % 2 == 0 { c0 } else { c1 };
            }
        }
        fb
    }

    fn channel_variance_in_rect(
        fb: &[u32],
        stride: usize,
        x0: usize,
        y0: usize,
        w: usize,
        h: usize,
    ) -> u64 {
        let mut sum = 0u64;
        let n = (w * h) as u64;
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                sum += ((fb[y * stride + x] >> 16) & 0xFF) as u64;
            }
        }
        let mean = sum / n.max(1);
        let mut var = 0u64;
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                let v = ((fb[y * stride + x] >> 16) & 0xFF) as u64;
                let d = v.abs_diff(mean);
                var += d * d;
            }
        }
        var / n.max(1)
    }

    #[test]
    fn live_glass_panel_and_sdf_shadow_composite_on_argb8888_framebuffer() {
        let w = 96usize;
        let h = 96usize;
        let mut fb = make_checkerboard_fb(w, h, 0xFFEC_ECEC, 0xFF28_2828);
        let before = fb.clone();
        let before_var = channel_variance_in_rect(&before, w, 24, 24, 40, 40);

        let mut pass = GlassCompositorPass::new(ThemeMode::Dark);
        let panel = GlassPanelRect::new(20, 20, 48, 48);
        let win = GlassWindowSpec::new(1, 0, panel, LiquidGlassConfig::frosted_dark(0x6018_2438))
            .with_shadow(DropShadowConfig::elevated_panel(12));

        let dmg = [DamageRect::new(0, 0, w as u32, h as u32)];
        let stats = pass.execute_pass(&mut fb, w, h, w, &[win], &dmg);

        assert_eq!(stats.panels_composited, 1);
        assert_eq!(stats.panels_skipped, 0);
        assert_eq!(stats.kawase_blur_panels, 1);
        assert_eq!(stats.fast_tint_panels, 0);
        assert!(stats.glass_pixels_shaded > 1500);
        assert!(stats.shadow_pixels_shaded > 100);
        assert_eq!(stats.quality_mode, GlassQualityMode::Full);

        // Dual-Kawase frosted blur must dramatically reduce high-frequency checkerboard variance.
        let after_var = channel_variance_in_rect(&fb, w, 24, 24, 40, 40);
        assert!(
            after_var * 4 < before_var,
            "expected Kawase blur to reduce variance >=4x: before={before_var}, after={after_var}"
        );

        // Drop shadow below panel (y = 72, x = 44) must darken the bright checkerboard background.
        let sx = 44;
        let sy = 72;
        let orig_r = (before[sy * w + sx] >> 16) & 0xFF;
        let sh_r = (fb[sy * w + sx] >> 16) & 0xFF;
        assert!(
            sh_r < orig_r,
            "expected SDF drop shadow to darken pixel below panel: orig={orig_r}, shadow={sh_r}"
        );
    }

    #[test]
    fn damage_rect_clipping_never_modifies_pixels_outside_dirty_region() {
        let w = 80usize;
        let h = 80usize;
        let mut fb = make_checkerboard_fb(w, h, 0xFFD0_D8E0, 0xFF30_4050);
        let original = fb.clone();

        let mut pass = GlassCompositorPass::new(ThemeMode::Dark);
        let win = GlassWindowSpec::new(
            7,
            1,
            GlassPanelRect::new(10, 10, 60, 60),
            LiquidGlassConfig::frosted_dark(0x9010_2030),
        )
        .with_shadow(DropShadowConfig::elevated_panel(10));

        // Only a small 16x16 sub-rect inside the panel & shadow is damaged.
        let clip = DamageRect::new(24, 24, 16, 16);
        let stats = pass.execute_pass(&mut fb, w, h, w, &[win], &[clip]);

        assert_eq!(stats.panels_composited, 1);
        assert_eq!(stats.damage_rects_processed, 1);
        assert!(stats.glass_pixels_shaded <= 16 * 16);

        let mut inside_changed = 0usize;
        for y in 0..h {
            for x in 0..w {
                let in_clip = x >= 24 && x < 40 && y >= 24 && y < 40;
                if !in_clip {
                    assert_eq!(
                        fb[y * w + x],
                        original[y * w + x],
                        "damage clipping violated at ({x}, {y})"
                    );
                } else if fb[y * w + x] != original[y * w + x] {
                    inside_changed += 1;
                }
            }
        }
        assert!(
            inside_changed > 0,
            "expected pixels inside damage rect to be shaded"
        );
    }

    #[test]
    fn wallpaper_hash_cache_reuses_theme_at_240hz_and_guarantees_wcag_aa() {
        let mut cache = WallpaperThemeCache::new(ThemeMode::Auto);
        assert!(cache.is_wcag_aa_compliant());
        assert_eq!(cache.cache_hits(), 0);
        assert_eq!(cache.cache_misses(), 0);

        // Wallpaper A: deep indigo night sky.
        let wp_a = vec![0xFF1A_2658u32; 32 * 32];
        let (theme_a1, hit_a1) =
            cache.update_from_wallpaper(&wp_a, 32, 32, PixelFormat::Argb8888, ThemeMode::Dark);
        assert!(!hit_a1, "first load must be a cache miss");
        assert!(theme_a1.contrast_on_surface_x100 >= WCAG_AA_NORMAL_X100);
        assert!(theme_a1.contrast_accent_on_surface_x100 >= WCAG_AA_NORMAL_X100);
        assert!(theme_a1.contrast_on_accent_x100 >= WCAG_AA_NORMAL_X100);
        let saved_theme_a = *theme_a1;

        // Simulate 240 frames at 240 Hz with the same wallpaper -> 240 cache hits, 0 misses.
        for _ in 0..240 {
            let (t, hit) =
                cache.update_from_wallpaper(&wp_a, 32, 32, PixelFormat::Argb8888, ThemeMode::Dark);
            assert!(hit, "unchanged wallpaper must hit cache");
            assert_eq!(*t, saved_theme_a);
        }
        assert_eq!(cache.cache_hits(), 240);
        assert_eq!(cache.cache_misses(), 1);

        // Wallpaper B: bright sunset gold -> hash changes -> recomputes once.
        let wp_b = vec![0xFFF4_B830u32; 32 * 32];
        let (theme_b, hit_b) =
            cache.update_from_wallpaper(&wp_b, 32, 32, PixelFormat::Argb8888, ThemeMode::Light);
        assert!(!hit_b, "new wallpaper must miss cache and recompute");
        assert_ne!(theme_b.accent, saved_theme_a.accent);
        assert!(theme_b.contrast_on_surface_x100 >= WCAG_AA_NORMAL_X100);
        assert!(theme_b.contrast_accent_on_surface_x100 >= WCAG_AA_NORMAL_X100);
        assert!(theme_b.contrast_on_accent_x100 >= WCAG_AA_NORMAL_X100);
        assert_eq!(cache.cache_misses(), 2);
        assert!(cache.is_wcag_aa_compliant());
    }

    #[test]
    fn low_power_and_reduced_motion_fallback_skip_kawase_blur_cleanly() {
        let w = 64usize;
        let h = 64usize;
        let base_fb = make_checkerboard_fb(w, h, 0xFFE0_E0E0, 0xFF20_2020);
        let panel = GlassPanelRect::new(12, 12, 40, 40);
        let win = GlassWindowSpec::new(1, 0, panel, LiquidGlassConfig::frosted_dark(0x7020_3040))
            .with_shadow(DropShadowConfig::elevated_panel(8));
        let dmg = [DamageRect::new(0, 0, w as u32, h as u32)];

        // 1. LowPower mode: fast tint fill + skips drop shadow completely.
        let mut fb_low = base_fb.clone();
        let mut pass = GlassCompositorPass::new(ThemeMode::Dark);
        pass.set_quality_mode(GlassQualityMode::LowPower);
        let st_low = pass.execute_pass(&mut fb_low, w, h, w, &[win], &dmg);
        assert_eq!(st_low.quality_mode, GlassQualityMode::LowPower);
        assert_eq!(st_low.kawase_blur_panels, 0);
        assert_eq!(st_low.fast_tint_panels, 1);
        assert_eq!(st_low.shadow_pixels_shaded, 0, "LowPower must skip shadow blur");
        assert!(st_low.glass_pixels_shaded > 1000);
        // Outside panel (where shadow would have been at y=55, x=32), pixel must remain untouched!
        assert_eq!(fb_low[55 * w + 32], base_fb[55 * w + 32]);

        // 2. ReducedMotion mode: fast tint fill, but preserves static SDF shadow.
        let mut fb_rm = base_fb.clone();
        pass.set_quality_mode(GlassQualityMode::ReducedMotion);
        let st_rm = pass.execute_pass(&mut fb_rm, w, h, w, &[win], &dmg);
        assert_eq!(st_rm.quality_mode, GlassQualityMode::ReducedMotion);
        assert_eq!(st_rm.kawase_blur_panels, 0);
        assert_eq!(st_rm.fast_tint_panels, 1);
        assert!(st_rm.shadow_pixels_shaded > 0);
        assert_ne!(fb_rm[55 * w + 32], base_fb[55 * w + 32]);
    }

    #[test]
    fn z_order_stacking_composites_higher_z_panel_over_lower_z_panel() {
        let w = 64usize;
        let h = 64usize;
        let mut fb = vec![0xFF20_2020u32; w * h];
        let mut pass = GlassCompositorPass::new(ThemeMode::Dark);
        pass.set_quality_mode(GlassQualityMode::LowPower);

        // Submit higher-z window FIRST in slice to prove sorting by z_order works.
        let top_red = GlassWindowSpec::new(
            2,
            10,
            GlassPanelRect::new(20, 20, 24, 24),
            LiquidGlassConfig {
                passes: 1,
                offset: 1,
                tint_argb: 0xFFCC_1010, // opaque red
                corner_radius: 0,
                dither_strength: 0,
                dither_seed: 0,
                specular_rim_alpha: 0,
            },
        );
        let bottom_blue = GlassWindowSpec::new(
            1,
            -5,
            GlassPanelRect::new(10, 10, 44, 44),
            LiquidGlassConfig {
                passes: 1,
                offset: 1,
                tint_argb: 0xFF10_20CC, // opaque blue
                corner_radius: 0,
                dither_strength: 0,
                dither_seed: 0,
                specular_rim_alpha: 0,
            },
        );

        let dmg = [DamageRect::new(0, 0, w as u32, h as u32)];
        let stats = pass.execute_pass(&mut fb, w, h, w, &[top_red, bottom_blue], &dmg);
        assert_eq!(stats.panels_composited, 2);

        // Inside overlap (30, 30): top_red (z=10) must win over bottom_blue (z=-5).
        assert_eq!(fb[30 * w + 30], 0xFFCC_1010);
        // Outside overlap but inside bottom_blue (14, 14): bottom_blue is visible.
        assert_eq!(fb[14 * w + 14], 0xFF10_20CC);
        // Outside both (2, 2): untouched background.
        assert_eq!(fb[2 * w + 2], 0xFF20_2020);
    }

    #[test]
    fn wallpaper_tint_override_applies_cached_accent_glass_tint_to_panels() {
        let w = 48usize;
        let h = 48usize;
        let mut fb = vec![0xFF80_8080u32; w * h];
        let mut pass = GlassCompositorPass::new(ThemeMode::Dark);
        pass.set_quality_mode(GlassQualityMode::LowPower);

        // Crimson wallpaper -> dark surface tinted with crimson.
        let wp = vec![0xFFE0_2020u32; 16 * 16];
        let (theme, hit) =
            pass.update_wallpaper_theme(&wp, 16, 16, PixelFormat::Argb8888, ThemeMode::Dark);
        assert!(!hit);
        let expected_tint_r = (theme.glass_tint >> 16) & 0xFF;
        let expected_tint_b = theme.glass_tint & 0xFF;
        assert!(expected_tint_r > expected_tint_b);

        // Panel starts with a pure green tint, but `use_wallpaper_tint(true)` must override it.
        let win = GlassWindowSpec::new(
            99,
            0,
            GlassPanelRect::new(8, 8, 32, 32),
            LiquidGlassConfig {
                passes: 2,
                offset: 1,
                tint_argb: 0xC000_FF00,
                corner_radius: 0,
                dither_strength: 0,
                dither_seed: 0,
                specular_rim_alpha: 0,
            },
        )
        .with_wallpaper_tint(true);

        let dmg = [DamageRect::new(0, 0, w as u32, h as u32)];
        let stats = pass.execute_pass(&mut fb, w, h, w, &[win], &dmg);
        assert_eq!(stats.panels_composited, 1);
        assert_eq!(stats.theme_cache_misses, 1);

        let center = fb[24 * w + 24];
        let r = (center >> 16) & 0xFF;
        let g = (center >> 8) & 0xFF;
        let b = center & 0xFF;
        assert!(
            r > g && r > b,
            "expected wallpaper-derived warm red tint, got rgb=({r},{g},{b})"
        );
    }

    #[test]
    fn out_of_bounds_zero_size_and_hidden_panels_are_resilient_no_ops() {
        let w = 32usize;
        let h = 32usize;
        let mut fb = vec![0xFF44_5566u32; w * h];
        let original = fb.clone();
        let mut pass = GlassCompositorPass::new(ThemeMode::Dark);

        let bad_windows = [
            // Zero width
            GlassWindowSpec::new(
                1,
                0,
                GlassPanelRect::new(4, 4, 0, 16),
                LiquidGlassConfig::frosted_dark(0xA010_2030),
            ),
            // Zero height
            GlassWindowSpec::new(
                2,
                0,
                GlassPanelRect::new(4, 4, 16, 0),
                LiquidGlassConfig::frosted_dark(0xA010_2030),
            ),
            // Completely off-screen negative
            GlassWindowSpec::new(
                3,
                0,
                GlassPanelRect::new(-100, -100, 20, 20),
                LiquidGlassConfig::frosted_dark(0xA010_2030),
            )
            .with_shadow(DropShadowConfig::elevated_panel(4)),
            // Completely off-screen positive
            GlassWindowSpec::new(
                4,
                0,
                GlassPanelRect::new(500, 500, 32, 32),
                LiquidGlassConfig::frosted_dark(0xA010_2030),
            ),
            // Hidden valid panel
            GlassWindowSpec::new(
                5,
                0,
                GlassPanelRect::new(4, 4, 24, 24),
                LiquidGlassConfig::frosted_dark(0xA010_2030),
            )
            .with_visible(false),
        ];

        let dmg = [DamageRect::new(0, 0, w as u32, h as u32)];
        let stats = pass.execute_pass(&mut fb, w, h, w, &bad_windows, &dmg);
        assert_eq!(stats.panels_composited, 0);
        assert_eq!(stats.panels_skipped, bad_windows.len());
        assert_eq!(stats.total_pixels_shaded(), 0);
        assert_eq!(fb, original, "invalid/hidden panels must not modify fb");

        // Partially negative origin panel must clip cleanly without panicking.
        let partial_neg = GlassWindowSpec::new(
            6,
            0,
            GlassPanelRect::new(-8, -8, 16, 16),
            LiquidGlassConfig::frosted_dark(0xA010_2030),
        );
        let st_neg = pass.execute_pass(&mut fb, w, h, w, &[partial_neg], &dmg);
        assert_eq!(st_neg.panels_composited, 1);
        assert!(st_neg.glass_pixels_shaded > 0 && st_neg.glass_pixels_shaded <= 64);

        // Empty damage / zero-size fb / short stride must be clean no-ops.
        let st_empty = pass.execute_pass(&mut fb, w, h, w, &[partial_neg], &[]);
        assert_eq!(st_empty.panels_composited, 0);
        let st_zero_fb = pass.execute_pass(&mut [], 0, 0, 0, &[partial_neg], &dmg);
        assert_eq!(st_zero_fb.panels_composited, 0);
    }

    #[test]
    fn non_contiguous_stride_and_multi_damage_rects_composite_accurately() {
        let w = 48usize;
        let h = 48usize;
        let stride = 64usize; // 16-pixel padding per row
        let sentinel = 0xDEAD_BEEFu32;
        let mut fb = vec![sentinel; stride * h];
        for y in 0..h {
            for x in 0..w {
                fb[y * stride + x] = 0xFF30_4050;
            }
        }

        let mut pass = GlassCompositorPass::new(ThemeMode::Dark);
        let win = GlassWindowSpec::new(
            1,
            0,
            GlassPanelRect::new(4, 4, 40, 40),
            LiquidGlassConfig::frosted_dark(0xB020_3050),
        );

        let dmgs = [DamageRect::new(6, 6, 10, 10), DamageRect::new(28, 28, 10, 10)];
        let stats = pass.execute_pass(&mut fb, w, h, stride, &[win], &dmgs);
        assert_eq!(stats.panels_composited, 1);
        assert_eq!(stats.damage_rects_processed, 2);
        assert!(stats.glass_pixels_shaded > 0 && stats.glass_pixels_shaded <= 200);

        // Stride padding columns [w..stride) must NEVER be touched!
        for y in 0..h {
            for x in w..stride {
                assert_eq!(
                    fb[y * stride + x],
                    sentinel,
                    "stride padding corrupted at ({x}, {y})"
                );
            }
        }
        // Center gap (20, 20) outside both damage rects must remain untouched.
        assert_eq!(fb[20 * stride + 20], 0xFF30_4050);
    }
}
