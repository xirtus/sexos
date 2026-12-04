// SPDX-License-Identifier: GPL-3.0-only
//! Unified Live Compositor Pipeline for SexDisplay (`#![no_std]` + `alloc`,
//! pure integer / fixed-point arithmetic — zero floating-point).
//!
//! Wires SexDisplay's five core hardware-grade compositor subsystems into a
//! single end-to-end per-frame render & scanout cycle:
//!
//! 1. **Bounded Multi-Rect Damage & Occlusion Algebra** (`damage_regions::DamageRegion<16>`)
//!    — Unions per-window dirty rects, clips to screen bounds, and subtracts
//!    opaque top-window occluders before any pixel is shaded.
//! 2. **Dedicated Zero-Tearing Cursor Plane** (`cursor_plane::CursorPlane`)
//!    — Hardware-style `64x64` ARGB cursor with `1x`/`2x` HiDPI scaling,
//!    pixel-exact save-under backing store, and 1000 Hz pointer coalescing.
//! 3. **VRR / FreeSync / Adaptive-Sync Pacer** (`vrr_pacer::VrrPacer`)
//!    — Pure-integer Q16.16 EWMA interval predictor with LFC (2x/3x) and OLED
//!    slew protection. Automatically drops to `min_hz` / LFC on idle frames.
//! 4. **HDR10 PQ / HLG Tone Mapper & Display-P3 -> sRGB Gamut Converter**
//!    (`hdr_gamut::ToneMapLut10`, `hdr_gamut::apply_p3_to_srgb_span`)
//!    — Pure-integer LUT and Q14 3x3 chromaticity matrix applied strictly to
//!    damaged pixel spans.
//! 5. **LCD Subpixel Text Blender** (`subpixel_text::blend_subpixel_scanline_u32`)
//!    — 5-tap Gibson/FreeType FIR fringe filter + gamma-aware linear-light
//!    subpixel alpha blending (`RGB` / `BGR`) clipped to damage rects.
//!
//! ## Fast-Path Bypasses
//! - **Idle frame** (0 window damage, cursor unchanged): 0 pixels composited,
//!   100% bandwidth saved, VRR ramps down to `min_hz` / LFC.
//! - **Cursor-only frame** (0 window damage, cursor moved): restores old
//!   save-under + blits `CursorPlane` only, skipping >99% of framebuffer pixels.
//! - **Partial-damage frame**: composites only unioned `DamageRegion<16>` rects
//!   minus opaque top-window occlusion, with optional HDR10/P3 and subpixel passes.

#[cfg(all(test, not(feature = "no_std")))]
extern crate alloc;

#[cfg(all(test, not(feature = "no_std")))]
#[allow(dead_code)]
#[path = "damage_regions.rs"]
pub mod damage_regions;

#[cfg(all(test, not(feature = "no_std")))]
#[allow(dead_code)]
#[path = "cursor_plane.rs"]
pub mod cursor_plane;

#[cfg(all(test, not(feature = "no_std")))]
#[allow(dead_code)]
#[path = "vrr_pacer.rs"]
pub mod vrr_pacer;

#[cfg(all(test, not(feature = "no_std")))]
#[allow(dead_code)]
#[path = "hdr_gamut.rs"]
pub mod hdr_gamut;

#[cfg(all(test, not(feature = "no_std")))]
#[allow(dead_code)]
#[path = "subpixel_text.rs"]
pub mod subpixel_text;

#[cfg(all(test, not(feature = "no_std")))]
#[allow(dead_code)]
#[path = "liquid_glass.rs"]
pub mod liquid_glass;

#[cfg(all(test, not(feature = "no_std")))]
#[allow(dead_code)]
#[path = "wallpaper_accent.rs"]
pub mod wallpaper_accent;

#[cfg(not(all(test, not(feature = "no_std"))))]
use crate::{
    cursor_plane, damage_regions, hdr_gamut, liquid_glass, subpixel_text, vrr_pacer,
    wallpaper_accent,
};

#[allow(dead_code)]
#[path = "glass_compositor_pass.rs"]
pub mod glass_compositor_pass;

use alloc::boxed::Box;
use alloc::vec::Vec;

#[allow(unused_imports)]
pub use cursor_plane::{
    blend_argb_over, CursorDirtyPair, CursorPlane, CursorRect, CursorScale,
    DEFAULT_COALESCE_INTERVAL_US,
};
#[allow(unused_imports)]
pub use damage_regions::{BandwidthStats, DamageRect, DamageRegion, DEFAULT_MAX_RECTS};
#[allow(unused_imports)]
pub use glass_compositor_pass::{
    hash_wallpaper_pixels, GlassCompositorPass, GlassPassStats, GlassQualityMode, GlassWindowSpec,
    WallpaperThemeCache,
};
#[allow(unused_imports)]
pub use hdr_gamut::{
    apply_p3_to_srgb_span, p3_srgb8_to_srgb8, HdrTransfer, ToneMapConfig, ToneMapLut10,
};
#[allow(unused_imports)]
pub use liquid_glass::{
    apply_liquid_glass_panel, dual_kawase_downsample, dual_kawase_upsample,
    render_sdf_drop_shadow, sdf_rounded_rect_q8, DropShadowConfig, GlassPanelRect,
    LiquidGlassConfig,
};
#[allow(unused_imports)]
pub use subpixel_text::{blend_subpixel_scanline_u32, Rgba32, SubpixelOrder};
#[allow(unused_imports)]
pub use vrr_pacer::{VrrConfig, VrrDecision, VrrPacer};
#[allow(unused_imports)]
pub use wallpaper_accent::{
    derive_wcag_accent_theme, extract_wallpaper_palette, theme_from_wallpaper,
    wcag_contrast_x100, AccentTheme, PaletteEntry, PixelFormat, ThemeMode, WCAG_AA_NORMAL_X100,
};

/// Maximum number of stationary opaque occluders tracked per frame.
pub const MAX_FRAME_OCCLUDERS: usize = 16;

/// Color pipeline mode for HDR tone-mapping and wide-gamut conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ColorOutputMode {
    /// Standard 8-bit sRGB passthrough (zero conversion cost).
    SdrSrgb = 0,
    /// Convert Display-P3 layer content to sRGB via Q14 3x3 matrix + chroma clip.
    DisplayP3ToSrgb = 1,
    /// Tone-map HDR10 PQ (ST.2084) 10-bit input to 8-bit sRGB via `ToneMapLut10`.
    Hdr10PqToSrgb = 2,
    /// Tone-map HLG (BT.2100) 10-bit input to 8-bit sRGB via `ToneMapLut10`.
    HlgToSrgb = 3,
}

/// Per-layer source color encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LayerColorSpace {
    /// Standard 8-bit `0xAARRGGBB` sRGB.
    Srgb8 = 0,
    /// 8-bit `0xAARRGGBB` Display-P3 (sRGB transfer curve, P3 primaries).
    DisplayP3 = 1,
    /// Packed 10-bit HDR10/HLG `A2R10G10B10` (`r = (px >> 20) & 0x3FF`,
    /// `g = (px >> 10) & 0x3FF`, `b = px & 0x3FF`).
    Hdr10Rgb10 = 2,
}

/// Packs a 10-bit `(r10, g10, b10)` HDR pixel into `A2R10G10B10` (`alpha = 3`).
#[inline]
pub const fn pack_rgb10(r10: u16, g10: u16, b10: u16) -> u32 {
    let r = (r10 as u32) & 0x3FF;
    let g = (g10 as u32) & 0x3FF;
    let b = (b10 as u32) & 0x3FF;
    0xC000_0000 | (r << 20) | (g << 10) | b
}

/// Unpacks an `A2R10G10B10` pixel into `(r10, g10, b10)`.
#[inline]
pub const fn unpack_rgb10(px: u32) -> (u16, u16, u16) {
    (
        ((px >> 20) & 0x3FF) as u16,
        ((px >> 10) & 0x3FF) as u16,
        (px & 0x3FF) as u16,
    )
}

/// Pure-integer HDR10 PQ / HLG tone mapper wrapping `ToneMapLut10`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HdrToneMapper {
    lut: ToneMapLut10,
    enabled: bool,
}

impl HdrToneMapper {
    /// Creates a new `HdrToneMapper` with the given `ToneMapConfig` (initially enabled).
    pub fn new(config: ToneMapConfig) -> Self {
        Self {
            lut: ToneMapLut10::new(config),
            enabled: true,
        }
    }

    /// Creates a disabled (passthrough) `HdrToneMapper` pre-initialized with HDR10 1000-nit LUT.
    pub fn disabled() -> Self {
        Self {
            lut: ToneMapLut10::new(ToneMapConfig::hdr10(hdr_gamut::DEFAULT_PEAK_NITS)),
            enabled: false,
        }
    }

    /// Enables or disables tone mapping.
    #[inline]
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Returns `true` if HDR tone mapping is active.
    #[inline]
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Rebuilds the 10-bit LUT for a new `ToneMapConfig`.
    pub fn set_config(&mut self, config: ToneMapConfig) {
        if self.lut.config != config {
            self.lut = ToneMapLut10::new(config);
        }
    }

    /// Returns the active `ToneMapConfig`.
    #[inline]
    pub const fn config(&self) -> ToneMapConfig {
        self.lut.config
    }

    /// Tone-maps a packed `A2R10G10B10` HDR pixel to opaque `0xFFRRGGBB` sRGB.
    #[inline]
    pub fn map_rgb10_pixel(&self, px_rgb10: u32) -> u32 {
        let (r10, g10, b10) = unpack_rgb10(px_rgb10);
        let (r8, g8, b8) = self.lut.map_rgb(r10, g10, b10);
        0xFF00_0000 | ((r8 as u32) << 16) | ((g8 as u32) << 8) | (b8 as u32)
    }

    /// Tone-maps an 8-bit `0xAARRGGBB` pixel treated as 10-bit (`ch << 2 | ch >> 6`)
    /// through the HDR LUT, preserving alpha.
    #[inline]
    pub fn map_srgb8_as_hdr10(&self, px: u32) -> u32 {
        let a = px & 0xFF00_0000;
        let r8 = ((px >> 16) & 0xFF) as u16;
        let g8 = ((px >> 8) & 0xFF) as u16;
        let b8 = (px & 0xFF) as u16;
        let r10 = (r8 << 2) | (r8 >> 6);
        let g10 = (g8 << 2) | (g8 >> 6);
        let b10 = (b8 << 2) | (b8 >> 6);
        let (or, og, ob) = self.lut.map_rgb(r10, g10, b10);
        a | ((or as u32) << 16) | ((og as u32) << 8) | (ob as u32)
    }
}

/// Pure-integer Display-P3 -> sRGB wide-gamut chromaticity converter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct P3ToSrgb {
    enabled: bool,
}

impl P3ToSrgb {
    /// Creates a new `P3ToSrgb` converter.
    #[inline]
    pub const fn new(enabled: bool) -> Self {
        Self { enabled }
    }

    /// Enables or disables global P3 -> sRGB conversion.
    #[inline]
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Returns `true` if global P3 -> sRGB conversion is enabled.
    #[inline]
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Converts a single `0xAARRGGBB` Display-P3 pixel to sRGB, preserving alpha.
    #[inline]
    pub fn convert_pixel(&self, px: u32) -> u32 {
        let a = px & 0xFF00_0000;
        let r = ((px >> 16) & 0xFF) as u8;
        let g = ((px >> 8) & 0xFF) as u8;
        let b = (px & 0xFF) as u8;
        let (or, og, ob) = p3_srgb8_to_srgb8(r, g, b);
        a | ((or as u32) << 16) | ((og as u32) << 8) | (ob as u32)
    }

    /// Converts a span of `0xAARRGGBB` Display-P3 pixels to sRGB in-place.
    #[inline]
    pub fn convert_span(&self, pixels: &mut [u32]) {
        apply_p3_to_srgb_span(pixels);
    }
}

/// LCD RGB/BGR 3x subpixel coverage glyph blender wrapper.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SubpixelTextBlender {
    order: SubpixelOrder,
}

impl SubpixelTextBlender {
    /// Creates a new `SubpixelTextBlender` for the given LCD stripe order.
    #[inline]
    pub const fn new(order: SubpixelOrder) -> Self {
        Self { order }
    }

    /// Sets the LCD subpixel stripe order (`Rgb` or `Bgr`).
    #[inline]
    pub fn set_order(&mut self, order: SubpixelOrder) {
        self.order = order;
    }

    /// Returns the active LCD subpixel stripe order.
    #[inline]
    pub const fn order(&self) -> SubpixelOrder {
        self.order
    }

    /// Blends a 3x oversampled subpixel glyph coverage row into a `u32` scanline.
    #[inline]
    pub fn blend_scanline(
        &self,
        dst: &mut [u32],
        subpixel_coverage_3x: &[u8],
        fg: Rgba32,
    ) -> usize {
        blend_subpixel_scanline_u32(dst, subpixel_coverage_3x, fg, self.order)
    }
}

/// Pixel source for a composited layer.
#[derive(Clone, Copy, Debug)]
pub enum LayerContent<'a> {
    /// Solid color fill (`0xAARRGGBB` for `Srgb8`/`DisplayP3`, or `A2R10G10B10` for `Hdr10Rgb10`).
    Solid(u32),
    /// Row-major `u32` pixel buffer.
    Pixels {
        data: &'a [u32],
        width: u32,
        height: u32,
        stride: usize,
    },
    /// 3x horizontally oversampled subpixel glyph coverage bitmap (`stride_3x >= width * 3`).
    SubpixelText {
        fg: Rgba32,
        coverage_3x: &'a [u8],
        width: u32,
        height: u32,
        stride_3x: usize,
    },
}

/// A single composited surface/window layer (submitted back-to-front).
#[derive(Clone, Copy, Debug)]
pub struct CompositorLayer<'a> {
    /// Unique surface/window identifier.
    pub id: u64,
    /// Screen-space bounding rectangle `[x0, x1) x [y0, y1)`.
    pub bounds: DamageRect,
    /// `true` if this layer is fully opaque and occludes everything underneath it.
    pub opaque: bool,
    /// Source color space of this layer.
    pub color_space: LayerColorSpace,
    /// Pixel or subpixel-text payload.
    pub content: LayerContent<'a>,
}

/// Execution path taken by [`LiveCompositor::composite_frame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FramePath {
    /// 0 window damage and cursor unchanged: 0 pixels touched.
    Idle = 0,
    /// 0 window damage and cursor moved: restore old save-under + blit cursor only.
    CursorOnly = 1,
    /// Non-empty window damage: composite clipped, occlusion-culled dirty rects.
    PartialDamage = 2,
}

/// Per-frame compositor telemetry and bandwidth/VRR metrics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompositorStats {
    /// Monotonic frame sequence number.
    pub frame_index: u64,
    /// Execution path taken for this frame (`Idle`, `CursorOnly`, or `PartialDamage`).
    pub path: FramePath,
    /// Total screen pixels (`screen_width * screen_height`).
    pub screen_pixels: u64,
    /// Actual pixel writes performed in the framebuffer this frame.
    pub pixels_composited: u64,
    /// Rounded integer percentage of screen pixels skipped (`0..=100`).
    pub pixels_skipped_pct: u8,
    /// Bandwidth saved in basis points (`0..=10_000`, where `10_000` = `100.00%`).
    pub bandwidth_saved_bps: u32,
    /// Cumulative count of cursor-only fast-path frames since compositor creation.
    pub cursor_only_fast_paths: u64,
    /// Cumulative count of idle zero-pixel bypass frames since compositor creation.
    pub idle_fast_paths: u64,
    /// Cumulative count of partial-damage composited frames since compositor creation.
    pub partial_damage_frames: u64,
    /// Number of damage rectangles composited in this frame.
    pub damage_rects_composited: usize,
    /// Number of opaque occluders applied in this frame.
    pub occluders_applied: usize,
    /// Number of pixels processed through HDR10/HLG or P3->sRGB color passes this frame.
    pub hdr_p3_pixels_mapped: u64,
    /// Number of pixels blended through the LCD subpixel text pass this frame.
    pub subpixel_text_pixels: u64,
    /// Dirty rectangle pair emitted by the cursor plane (if updated).
    pub cursor_dirty_pair: CursorDirtyPair,
    /// Current VRR panel scanout interval in microseconds (updated by `present_vrr`).
    pub vrr_interval_us: u32,
    /// Effective VRR panel refresh rate in centi-Hz (`12000` = `120.00 Hz`).
    pub vrr_hz_x100: u32,
    /// `true` when VRR Low Framerate Compensation (LFC) is active.
    pub vrr_lfc_active: bool,
    /// Active LFC frame repetition multiplier (`1` = native, `2` = 2x, `3` = 3x).
    pub vrr_lfc_multiplier: u8,
}

impl CompositorStats {
    #[inline]
    const fn empty(frame_index: u64, screen_pixels: u64) -> Self {
        Self {
            frame_index,
            path: FramePath::Idle,
            screen_pixels,
            pixels_composited: 0,
            pixels_skipped_pct: 100,
            bandwidth_saved_bps: 10_000,
            cursor_only_fast_paths: 0,
            idle_fast_paths: 0,
            partial_damage_frames: 0,
            damage_rects_composited: 0,
            occluders_applied: 0,
            hdr_p3_pixels_mapped: 0,
            subpixel_text_pixels: 0,
            cursor_dirty_pair: CursorDirtyPair::EMPTY,
            vrr_interval_us: 0,
            vrr_hz_x100: 0,
            vrr_lfc_active: false,
            vrr_lfc_multiplier: 1,
        }
    }
}

/// Converts a [`CursorRect`] into a [`DamageRect`].
#[inline]
const fn cursor_rect_to_damage(r: CursorRect) -> DamageRect {
    DamageRect::new(r.x, r.y, r.width, r.height)
}

/// Unified end-to-end live compositor pipeline for SexDisplay.
///
/// Orchestrates `DamageRegion<16>`, `CursorPlane`, `VrrPacer`, `HdrToneMapper`,
/// `P3ToSrgb`, and `SubpixelTextBlender` across the 5-stage frame lifecycle:
/// `begin_frame` -> `submit_window_damage` / `move_cursor` -> `composite_frame` -> `present_vrr`.
pub struct LiveCompositor {
    screen_width: u32,
    screen_height: u32,
    damage: DamageRegion<DEFAULT_MAX_RECTS>,
    occluders: [DamageRect; MAX_FRAME_OCCLUDERS],
    occluder_len: usize,
    cursor: Box<CursorPlane>,
    vrr: VrrPacer,
    hdr: HdrToneMapper,
    p3: P3ToSrgb,
    subpixel: SubpixelTextBlender,
    glass_pass: GlassCompositorPass,
    output_mode: ColorOutputMode,

    // Frame lifecycle state & cumulative counters.
    frame_index: u64,
    frame_timestamp_us: u64,
    in_frame: bool,
    last_path: FramePath,
    last_stats: CompositorStats,
    cursor_only_fast_paths: u64,
    idle_fast_paths: u64,
    partial_damage_frames: u64,
    /// Scratch row buffer for P3 -> sRGB span conversion (allocated once, reused).
    p3_scratch: Vec<u32>,
}

impl LiveCompositor {
    /// Creates a new [`LiveCompositor`] for a `(screen_width, screen_height)` display
    /// with the given [`VrrConfig`].
    pub fn new(screen_width: u32, screen_height: u32, vrr_config: VrrConfig) -> Self {
        let screen_pixels = (screen_width as u64).saturating_mul(screen_height as u64);
        let vrr = VrrPacer::new(vrr_config);
        let mut stats = CompositorStats::empty(0, screen_pixels);
        stats.vrr_interval_us = vrr.current_panel_interval_us();
        stats.vrr_hz_x100 = vrr_pacer::interval_us_to_hz_x100(stats.vrr_interval_us);

        Self {
            screen_width,
            screen_height,
            damage: DamageRegion::new(),
            occluders: [DamageRect::EMPTY; MAX_FRAME_OCCLUDERS],
            occluder_len: 0,
            cursor: Box::new(CursorPlane::new()),
            vrr,
            hdr: HdrToneMapper::disabled(),
            p3: P3ToSrgb::new(false),
            subpixel: SubpixelTextBlender::new(SubpixelOrder::Rgb),
            glass_pass: GlassCompositorPass::new(ThemeMode::Auto),
            output_mode: ColorOutputMode::SdrSrgb,
            frame_index: 0,
            frame_timestamp_us: 0,
            in_frame: false,
            last_path: FramePath::Idle,
            last_stats: stats,
            cursor_only_fast_paths: 0,
            idle_fast_paths: 0,
            partial_damage_frames: 0,
            p3_scratch: Vec::new(),
        }
    }

    /// Display width in pixels.
    #[inline]
    pub const fn screen_width(&self) -> u32 {
        self.screen_width
    }

    /// Display height in pixels.
    #[inline]
    pub const fn screen_height(&self) -> u32 {
        self.screen_height
    }

    /// Mutable access to the dedicated [`CursorPlane`] (for loading sprites, scale, visibility).
    #[inline]
    pub fn cursor_plane_mut(&mut self) -> &mut CursorPlane {
        &mut self.cursor
    }

    /// Read-only access to the dedicated [`CursorPlane`].
    #[inline]
    pub fn cursor_plane(&self) -> &CursorPlane {
        &self.cursor
    }

    /// Read-only access to the current frame's [`DamageRegion<16>`].
    #[inline]
    pub fn damage_region(&self) -> &DamageRegion<DEFAULT_MAX_RECTS> {
        &self.damage
    }

    /// Read-only access to the [`VrrPacer`].
    #[inline]
    pub fn vrr_pacer(&self) -> &VrrPacer {
        &self.vrr
    }

    /// Mutable access to the [`VrrPacer`].
    #[inline]
    pub fn vrr_pacer_mut(&mut self) -> &mut VrrPacer {
        &mut self.vrr
    }

    /// Read-only access to the [`HdrToneMapper`].
    #[inline]
    pub fn hdr_tone_mapper(&self) -> &HdrToneMapper {
        &self.hdr
    }

    /// Mutable access to the [`HdrToneMapper`].
    #[inline]
    pub fn hdr_tone_mapper_mut(&mut self) -> &mut HdrToneMapper {
        &mut self.hdr
    }

    /// Read-only access to the [`P3ToSrgb`] converter.
    #[inline]
    pub const fn p3_converter(&self) -> &P3ToSrgb {
        &self.p3
    }

    /// Read-only access to the [`SubpixelTextBlender`].
    #[inline]
    pub const fn subpixel_blender(&self) -> &SubpixelTextBlender {
        &self.subpixel
    }

    /// Configures the LCD subpixel stripe order (`Rgb` or `Bgr`).
    #[inline]
    pub fn set_subpixel_order(&mut self, order: SubpixelOrder) {
        self.subpixel.set_order(order);
    }

    /// Read-only access to the integrated [`GlassCompositorPass`].
    #[inline]
    pub const fn glass_pass(&self) -> &GlassCompositorPass {
        &self.glass_pass
    }

    /// Mutable access to the integrated [`GlassCompositorPass`].
    #[inline]
    pub fn glass_pass_mut(&mut self) -> &mut GlassCompositorPass {
        &mut self.glass_pass
    }

    /// Configures the liquid-glass quality/power mode (`Full`, `ReducedMotion`, or `LowPower`).
    #[inline]
    pub fn set_glass_quality_mode(&mut self, mode: GlassQualityMode) {
        self.glass_pass.set_quality_mode(mode);
    }

    /// Updates the wallpaper hash-keyed WCAG-AA accent theme cache.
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
        self.glass_pass
            .update_wallpaper_theme(pixels, width, height, format, mode)
    }

    /// Configures the compositor's color output mode and updates the HDR/P3 stages.
    pub fn set_color_output_mode(&mut self, mode: ColorOutputMode, peak_nits: u16) {
        self.output_mode = mode;
        match mode {
            ColorOutputMode::SdrSrgb => {
                self.hdr.set_enabled(false);
                self.p3.set_enabled(false);
            }
            ColorOutputMode::DisplayP3ToSrgb => {
                self.hdr.set_enabled(false);
                self.p3.set_enabled(true);
            }
            ColorOutputMode::Hdr10PqToSrgb => {
                self.hdr.set_config(ToneMapConfig::hdr10(peak_nits));
                self.hdr.set_enabled(true);
                self.p3.set_enabled(false);
            }
            ColorOutputMode::HlgToSrgb => {
                self.hdr.set_config(ToneMapConfig::hlg(peak_nits));
                self.hdr.set_enabled(true);
                self.p3.set_enabled(false);
            }
        }
    }

    /// Returns the most recently emitted [`CompositorStats`].
    #[inline]
    pub const fn last_stats(&self) -> CompositorStats {
        self.last_stats
    }

    /// Stage 1: Begins a new compositor frame at `now_us`, resetting per-frame
    /// damage and stationary occluder lists.
    pub fn begin_frame(&mut self, now_us: u64) {
        self.frame_index = self.frame_index.saturating_add(1);
        self.frame_timestamp_us = now_us;
        self.damage.clear();
        self.occluder_len = 0;
        self.in_frame = true;
    }

    /// Stage 2a: Submits a damaged window rectangle to the frame's [`DamageRegion<16>`].
    #[inline]
    pub fn submit_window_damage(&mut self, rect: DamageRect) {
        self.damage.add(rect);
    }

    /// Convenience helper to submit window damage by `(x, y, width, height)`.
    #[inline]
    pub fn submit_window_damage_xywh(&mut self, x: i32, y: i32, width: u32, height: u32) {
        self.damage.add_xywh(x, y, width, height);
    }

    /// Registers a stationary opaque top-window occluder whose interior need not be
    /// re-composited for background damage submitted this frame.
    pub fn submit_opaque_occluder(&mut self, rect: DamageRect) {
        if rect.is_empty() {
            return;
        }
        if self.occluder_len < MAX_FRAME_OCCLUDERS {
            self.occluders[self.occluder_len] = rect;
            self.occluder_len += 1;
        }
    }

    /// Stage 2b: Submits a pointer move to the dedicated [`CursorPlane`].
    ///
    /// Multiple moves within one frame automatically coalesce in `CursorPlane`.
    #[inline]
    pub fn move_cursor(&mut self, x: i32, y: i32, timestamp_us: u64) {
        self.cursor.submit_pointer_move(x, y, timestamp_us);
    }

    /// Stage 3: Executes the compositor render pass into `fb` (`0xAARRGGBB`,
    /// row stride `fb_stride >= screen_width`), selecting the optimal fast path:
    ///
    /// - **Idle bypass**: 0 window damage & cursor unchanged -> 0 pixels touched.
    /// - **Cursor-only fast path**: 0 window damage & cursor moved -> restores
    ///   old save-under + blits `CursorPlane` only, skipping >99% of pixels.
    /// - **Partial-damage pass**: clips damage to screen, subtracts opaque
    ///   occluders, composites visible layer rects with HDR10/P3/subpixel passes,
    ///   and keeps `CursorPlane` save-under consistent.
    pub fn composite_frame(
        &mut self,
        fb: &mut [u32],
        fb_stride: usize,
        layers: &[CompositorLayer<'_>],
    ) -> CompositorStats {
        let w = self.screen_width;
        let h = self.screen_height;
        let screen_pixels = (w as u64).saturating_mul(h as u64);

        // Clip accumulated damage to screen and subtract stationary opaque occluders.
        self.damage.clip_to_screen(w, h);
        let occluders_applied = self.occluder_len;
        if occluders_applied > 0 && !self.damage.is_empty() {
            self.damage
                .subtract_occluders(&self.occluders[..occluders_applied]);
        }

        let has_window_damage = !self.damage.is_empty();
        let cursor_pending = self.cursor.has_pending_update();

        let mut stats = CompositorStats::empty(self.frame_index, screen_pixels);
        stats.occluders_applied = occluders_applied;
        stats.vrr_interval_us = self.vrr.current_panel_interval_us();
        stats.vrr_hz_x100 = vrr_pacer::interval_us_to_hz_x100(stats.vrr_interval_us);

        // --- FAST PATH 1: IDLE FRAME (0 damage, cursor unchanged) ---
        if !has_window_damage && !cursor_pending {
            self.idle_fast_paths = self.idle_fast_paths.saturating_add(1);
            self.last_path = FramePath::Idle;
            stats.path = FramePath::Idle;
            stats.pixels_composited = 0;
            stats.pixels_skipped_pct = 100;
            stats.bandwidth_saved_bps = 10_000;
            stats.cursor_only_fast_paths = self.cursor_only_fast_paths;
            stats.idle_fast_paths = self.idle_fast_paths;
            stats.partial_damage_frames = self.partial_damage_frames;
            self.last_stats = stats;
            return stats;
        }

        // --- FAST PATH 2: CURSOR-ONLY FRAME (0 window damage, cursor moved) ---
        if !has_window_damage && cursor_pending {
            let dirty_pair = self.cursor.commit_immediate(
                fb,
                w,
                h,
                fb_stride,
                self.frame_timestamp_us,
            );
            let mut cursor_region: DamageRegion<4> = DamageRegion::new();
            let mut pixels_touched = 0u64;
            if let Some(old_r) = dirty_pair.old_bounds {
                cursor_region.add(cursor_rect_to_damage(old_r));
                pixels_touched = pixels_touched.saturating_add(old_r.area());
            }
            if let Some(new_r) = dirty_pair.new_bounds {
                cursor_region.add(cursor_rect_to_damage(new_r));
                pixels_touched = pixels_touched.saturating_add(new_r.area());
            }
            let bw = cursor_region.bandwidth_stats(w, h);

            self.cursor_only_fast_paths = self.cursor_only_fast_paths.saturating_add(1);
            self.last_path = FramePath::CursorOnly;
            stats.path = FramePath::CursorOnly;
            stats.pixels_composited = pixels_touched;
            stats.pixels_skipped_pct = bw.saved_percent;
            stats.bandwidth_saved_bps = bw.saved_bps;
            stats.damage_rects_composited = cursor_region.len();
            stats.cursor_dirty_pair = dirty_pair;
            stats.cursor_only_fast_paths = self.cursor_only_fast_paths;
            stats.idle_fast_paths = self.idle_fast_paths;
            stats.partial_damage_frames = self.partial_damage_frames;
            self.last_stats = stats;
            return stats;
        }

        // --- PATH 3: PARTIAL-DAMAGE COMPOSITE WITH OCCLUSION CULLING ---
        // 1) Restore cursor save-under so underlying framebuffer is clean before redraw.
        let restored_cursor = self.cursor.restore_under(fb, w, h, fb_stride);

        // 2) Composite each layer back-to-front strictly within its visible damage rects.
        let mut pixels_composited = 0u64;
        let mut hdr_p3_pixels_mapped = 0u64;
        let mut subpixel_text_pixels = 0u64;
        let mut total_layer_occluders = occluders_applied;

        let mut layer_idx = 0usize;
        while layer_idx < layers.len() {
            let layer = &layers[layer_idx];
            if !layer.bounds.is_empty() {
                let mut visible = self.damage;
                visible.clip_to_rect(layer.bounds);

                // Subtract all opaque layers stacked above this layer.
                let mut above = layer_idx + 1;
                while above < layers.len() && !visible.is_empty() {
                    if layers[above].opaque && !layers[above].bounds.is_empty() {
                        visible.subtract_occluder(layers[above].bounds);
                        total_layer_occluders = total_layer_occluders.saturating_add(1);
                    }
                    above += 1;
                }

                if !visible.is_empty() {
                    let rects = visible.rects();
                    let mut ri = 0usize;
                    while ri < rects.len() {
                        let r = rects[ri];
                        let (px, hdr_px, sub_px) =
                            self.rasterize_layer_rect(fb, fb_stride, layer, r);
                        pixels_composited = pixels_composited.saturating_add(px);
                        hdr_p3_pixels_mapped = hdr_p3_pixels_mapped.saturating_add(hdr_px);
                        subpixel_text_pixels = subpixel_text_pixels.saturating_add(sub_px);
                        ri += 1;
                    }
                }
            }
            layer_idx += 1;
        }

        // 3) Re-composite cursor on top with fresh save-under.
        let cursor_dirty_pair = if cursor_pending {
            let mut pair = self.cursor.commit_immediate(
                fb,
                w,
                h,
                fb_stride,
                self.frame_timestamp_us,
            );
            if pair.old_bounds.is_none() {
                pair.old_bounds = restored_cursor;
            }
            pair
        } else {
            let new_bounds = self.cursor.composite_at_current(fb, w, h, fb_stride);
            CursorDirtyPair {
                old_bounds: restored_cursor,
                new_bounds,
            }
        };

        let bw = self.damage.bandwidth_stats(w, h);
        self.partial_damage_frames = self.partial_damage_frames.saturating_add(1);
        self.last_path = FramePath::PartialDamage;

        stats.path = FramePath::PartialDamage;
        stats.pixels_composited = pixels_composited;
        stats.pixels_skipped_pct = bw.saved_percent;
        stats.bandwidth_saved_bps = bw.saved_bps;
        stats.damage_rects_composited = self.damage.len();
        stats.occluders_applied = total_layer_occluders;
        stats.hdr_p3_pixels_mapped = hdr_p3_pixels_mapped;
        stats.subpixel_text_pixels = subpixel_text_pixels;
        stats.cursor_dirty_pair = cursor_dirty_pair;
        stats.cursor_only_fast_paths = self.cursor_only_fast_paths;
        stats.idle_fast_paths = self.idle_fast_paths;
        stats.partial_damage_frames = self.partial_damage_frames;
        self.last_stats = stats;
        stats
    }

    /// Stage 3b: Executes [`LiveCompositor::composite_frame`] followed by the z-ordered,
    /// damage-clipped [`GlassCompositorPass`] (Dual-Kawase frosted panels + Q8.8 SDF drop
    /// shadows + dynamic WCAG-AA wallpaper tint) underneath the dedicated [`CursorPlane`].
    ///
    /// On `Idle` and `CursorOnly` fast-path frames, the glass pass is bypassed with zero
    /// pixel work.
    pub fn composite_frame_with_glass(
        &mut self,
        fb: &mut [u32],
        fb_stride: usize,
        layers: &[CompositorLayer<'_>],
        glass_windows: &[GlassWindowSpec],
    ) -> (CompositorStats, GlassPassStats) {
        let mut stats = self.composite_frame(fb, fb_stride, layers);
        if glass_windows.is_empty() || self.last_path != FramePath::PartialDamage {
            let empty_glass = GlassPassStats::empty(
                self.glass_pass.quality_mode(),
                self.glass_pass.theme_cache().cache_hits(),
                self.glass_pass.theme_cache().cache_misses(),
            );
            return (stats, empty_glass);
        }

        let w = self.screen_width;
        let h = self.screen_height;
        // Temporarily lift cursor so liquid-glass panels composite cleanly below the cursor plane.
        let _ = self.cursor.restore_under(fb, w, h, fb_stride);
        let glass_stats = self.glass_pass.execute_pass(
            fb,
            w as usize,
            h as usize,
            fb_stride,
            glass_windows,
            self.damage.rects(),
        );
        // Re-composite cursor on top with updated save-under containing the frosted glass.
        let _ = self.cursor.composite_at_current(fb, w, h, fb_stride);

        stats.pixels_composited = stats
            .pixels_composited
            .saturating_add(glass_stats.total_pixels_shaded());
        self.last_stats = stats;
        (stats, glass_stats)
    }

    /// Stage 4: Feeds frame timing into [`VrrPacer`] and returns the next scanout
    /// [`VrrDecision`], updating [`CompositorStats`] with the chosen VRR interval.
    ///
    /// On [`FramePath::Idle`] frames, automatically targets `min_hz` / LFC so the
    /// panel drops refresh rate to save power without violating OLED slew limits.
    pub fn present_vrr(&mut self, measured_render_us: u32) -> (VrrDecision, CompositorStats) {
        let cfg = self.vrr.config();
        let effective_us = match self.last_path {
            FramePath::Idle => {
                // Target exact min_hz floor (with LFC when enabled) so EWMA converges
                // cleanly to `max_interval_us()` instead of stalling asymptotically below it.
                let mult = if cfg.lfc_enabled && cfg.max_lfc_multiplier >= 2 {
                    (cfg.max_lfc_multiplier as u32).saturating_add(1)
                } else {
                    2u32
                };
                let idle_us = cfg.max_interval_us().saturating_mul(mult);
                measured_render_us.max(idle_us)
            }
            FramePath::CursorOnly | FramePath::PartialDamage => measured_render_us.max(1),
        };

        let decision = self.vrr.record_frame(effective_us);
        self.in_frame = false;

        self.last_stats.vrr_interval_us = decision.panel_interval_us;
        self.last_stats.vrr_hz_x100 = decision.panel_hz_x100;
        self.last_stats.vrr_lfc_active = decision.lfc_active;
        self.last_stats.vrr_lfc_multiplier = decision.lfc_multiplier;

        (decision, self.last_stats)
    }

    /// Rasterizes a single clipped rectangle `rect` of `layer` into `fb`.
    /// Returns `(pixels_written, hdr_or_p3_pixels_mapped, subpixel_text_pixels)`.
    fn rasterize_layer_rect(
        &mut self,
        fb: &mut [u32],
        fb_stride: usize,
        layer: &CompositorLayer<'_>,
        rect: DamageRect,
    ) -> (u64, u64, u64) {
        if rect.is_empty() || rect.x0 < 0 || rect.y0 < 0 {
            return (0, 0, 0);
        }
        let x0 = rect.x0 as usize;
        let y0 = rect.y0 as usize;
        let x1 = (rect.x1 as usize).min(self.screen_width as usize);
        let y1 = (rect.y1 as usize).min(self.screen_height as usize);
        if x0 >= x1 || y0 >= y1 {
            return (0, 0, 0);
        }
        let rw = x1 - x0;

        let use_hdr10 = layer.color_space == LayerColorSpace::Hdr10Rgb10
            || (self.hdr.is_enabled()
                && matches!(
                    self.output_mode,
                    ColorOutputMode::Hdr10PqToSrgb | ColorOutputMode::HlgToSrgb
                ));
        let use_p3 = !use_hdr10
            && (layer.color_space == LayerColorSpace::DisplayP3
                || (self.p3.is_enabled() && self.output_mode == ColorOutputMode::DisplayP3ToSrgb));

        match layer.content {
            LayerContent::Solid(raw_color) => {
                let color = if layer.color_space == LayerColorSpace::Hdr10Rgb10 {
                    self.hdr.map_rgb10_pixel(raw_color)
                } else if use_hdr10 {
                    self.hdr.map_srgb8_as_hdr10(raw_color)
                } else if use_p3 {
                    self.p3.convert_pixel(raw_color)
                } else {
                    raw_color
                };
                let is_mapped = use_hdr10 || use_p3;
                let mut written = 0u64;
                let mut y = y0;
                while y < y1 {
                    let row_start = y * fb_stride + x0;
                    if row_start + rw <= fb.len() {
                        let dst = &mut fb[row_start..row_start + rw];
                        if layer.opaque || ((color >> 24) & 0xFF) == 0xFF {
                            let mut i = 0;
                            while i < rw {
                                dst[i] = color;
                                i += 1;
                            }
                        } else {
                            let mut i = 0;
                            while i < rw {
                                dst[i] = blend_argb_over(color, dst[i]);
                                i += 1;
                            }
                        }
                        written = written.saturating_add(rw as u64);
                    }
                    y += 1;
                }
                let mapped = if is_mapped { written } else { 0 };
                (written, mapped, 0)
            }

            LayerContent::Pixels {
                data,
                width,
                height,
                stride,
            } => {
                let lx0 = (rect.x0 - layer.bounds.x0).max(0) as usize;
                let ly0 = (rect.y0 - layer.bounds.y0).max(0) as usize;
                let src_w = width as usize;
                let src_h = height as usize;
                if lx0 >= src_w || ly0 >= src_h {
                    return (0, 0, 0);
                }
                let copy_w = rw.min(src_w - lx0);
                let is_mapped = use_hdr10 || use_p3;
                if use_p3 && self.p3_scratch.len() < copy_w {
                    self.p3_scratch.resize(copy_w, 0);
                }

                let mut written = 0u64;
                let mut y = y0;
                while y < y1 {
                    let sy = ly0 + (y - y0);
                    if sy >= src_h {
                        break;
                    }
                    let src_row_start = sy * stride + lx0;
                    let dst_row_start = y * fb_stride + x0;
                    if src_row_start + copy_w <= data.len() && dst_row_start + copy_w <= fb.len() {
                        let src = &data[src_row_start..src_row_start + copy_w];
                        let dst = &mut fb[dst_row_start..dst_row_start + copy_w];

                        if layer.color_space == LayerColorSpace::Hdr10Rgb10 {
                            let mut i = 0;
                            while i < copy_w {
                                dst[i] = self.hdr.map_rgb10_pixel(src[i]);
                                i += 1;
                            }
                        } else if use_hdr10 {
                            let mut i = 0;
                            while i < copy_w {
                                let mapped_px = self.hdr.map_srgb8_as_hdr10(src[i]);
                                dst[i] = if layer.opaque {
                                    mapped_px
                                } else {
                                    blend_argb_over(mapped_px, dst[i])
                                };
                                i += 1;
                            }
                        } else if use_p3 {
                            self.p3_scratch[..copy_w].copy_from_slice(src);
                            self.p3.convert_span(&mut self.p3_scratch[..copy_w]);
                            if layer.opaque {
                                dst.copy_from_slice(&self.p3_scratch[..copy_w]);
                            } else {
                                let mut i = 0;
                                while i < copy_w {
                                    dst[i] = blend_argb_over(self.p3_scratch[i], dst[i]);
                                    i += 1;
                                }
                            }
                        } else if layer.opaque {
                            dst.copy_from_slice(src);
                        } else {
                            let mut i = 0;
                            while i < copy_w {
                                dst[i] = blend_argb_over(src[i], dst[i]);
                                i += 1;
                            }
                        }
                        written = written.saturating_add(copy_w as u64);
                    }
                    y += 1;
                }
                let mapped = if is_mapped { written } else { 0 };
                (written, mapped, 0)
            }

            LayerContent::SubpixelText {
                fg,
                coverage_3x,
                width,
                height,
                stride_3x,
            } => {
                let lx0 = (rect.x0 - layer.bounds.x0).max(0) as usize;
                let ly0 = (rect.y0 - layer.bounds.y0).max(0) as usize;
                let src_w = width as usize;
                let src_h = height as usize;
                if lx0 >= src_w || ly0 >= src_h {
                    return (0, 0, 0);
                }
                let blend_w = rw.min(src_w - lx0);
                let mut written = 0u64;
                let mut y = y0;
                while y < y1 {
                    let sy = ly0 + (y - y0);
                    if sy >= src_h {
                        break;
                    }
                    let cov_start = sy * stride_3x + lx0 * 3;
                    let cov_len = blend_w * 3;
                    let dst_start = y * fb_stride + x0;
                    if cov_start + cov_len <= coverage_3x.len() && dst_start + blend_w <= fb.len() {
                        let cov_slice = &coverage_3x[cov_start..cov_start + cov_len];
                        let dst_slice = &mut fb[dst_start..dst_start + blend_w];
                        let count = self.subpixel.blend_scanline(dst_slice, cov_slice, fg);
                        written = written.saturating_add(count as u64);
                    }
                    y += 1;
                }
                (written, 0, written)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn make_pattern_fb(w: usize, h: usize) -> Vec<u32> {
        let mut fb = vec![0u32; w * h];
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 5 + 17) & 0xFF) as u32;
                let g = ((y * 7 + 31) & 0xFF) as u32;
                let b = (((x ^ y) * 3 + 53) & 0xFF) as u32;
                fb[y * w + x] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }
        }
        fb
    }

    fn make_cursor_16x16() -> [u32; 16 * 16] {
        let mut sprite = [0u32; 16 * 16];
        for y in 0..16 {
            for x in 0..16 {
                if x == 0 || y == 0 || x == y {
                    sprite[y * 16 + x] = 0xFFFF_FFFF; // opaque white border/stem
                } else if x < y {
                    sprite[y * 16 + x] = 0x8020_80FF; // 50% translucent cyan body
                }
            }
        }
        sprite
    }

    #[test]
    fn idle_frame_bypasses_all_pixels_and_drops_vrr_to_min_hz_lfc() {
        let w = 1280u32;
        let h = 720u32;
        let cfg = VrrConfig::new(48, 240, vrr_pacer::Q16_ONE, 50_000, true, 3);
        let mut comp = LiveCompositor::new(w, h, cfg);
        let mut fb = make_pattern_fb(w as usize, h as usize);
        let snapshot = fb.clone();

        // Prime VRR at active 120 FPS (8_333 us).
        comp.begin_frame(1_000);
        comp.submit_window_damage_xywh(10, 10, 40, 40);
        let bg = [CompositorLayer {
            id: 1,
            bounds: DamageRect::new(0, 0, w, h),
            opaque: true,
            color_space: LayerColorSpace::Srgb8,
            content: LayerContent::Solid(0xFF11_2233),
        }];
        let active_stats = comp.composite_frame(&mut fb, w as usize, &bg);
        assert_eq!(active_stats.path, FramePath::PartialDamage);
        let (active_vrr, _) = comp.present_vrr(8_333);
        assert!(!active_vrr.lfc_active);
        assert_eq!(active_vrr.panel_interval_us, 8_333);

        // Snapshot framebuffer after active frame, then run an idle frame.
        let after_active = fb.clone();
        comp.begin_frame(20_000);
        let idle_stats = comp.composite_frame(&mut fb, w as usize, &bg);

        assert_eq!(idle_stats.path, FramePath::Idle);
        assert_eq!(idle_stats.pixels_composited, 0);
        assert_eq!(idle_stats.pixels_skipped_pct, 100);
        assert_eq!(idle_stats.bandwidth_saved_bps, 10_000);
        assert_eq!(idle_stats.idle_fast_paths, 1);
        assert_eq!(fb, after_active, "idle frame must not touch a single pixel");
        assert_ne!(fb, snapshot);

        let (idle_vrr, presented_stats) = comp.present_vrr(500);
        assert!(idle_vrr.lfc_active, "idle frame should engage LFC");
        assert!(idle_vrr.lfc_multiplier >= 2);
        assert_eq!(idle_vrr.panel_interval_us, cfg.max_interval_us());
        assert_eq!(presented_stats.vrr_interval_us, cfg.max_interval_us());
        assert!(presented_stats.vrr_lfc_active);
    }

    #[test]
    fn cursor_only_fast_path_skips_over_99_percent_and_restores_save_under_exact() {
        // 1920x1080 = 2,073,600 pixels; 16x16 cursor = 256 px (old+new <= 512 px -> 99.98% skipped).
        let w = 1920u32;
        let h = 1080u32;
        let mut comp = LiveCompositor::new(w, h, VrrConfig::oled_48_240());
        let sprite = make_cursor_16x16();
        assert!(comp.cursor_plane_mut().set_sprite(16, 16, 0, 0, &sprite));
        comp.cursor_plane_mut().set_visible(true);

        let mut fb = make_pattern_fb(w as usize, h as usize);
        let original_fb = fb.clone();

        // Frame 1: place cursor at (100, 100) via cursor-only path.
        comp.begin_frame(1_000);
        comp.move_cursor(100, 100, 1_000);
        let stats1 = comp.composite_frame(&mut fb, w as usize, &[]);
        assert_eq!(stats1.path, FramePath::CursorOnly);
        assert_eq!(stats1.cursor_only_fast_paths, 1);
        assert!(
            stats1.pixels_skipped_pct >= 99,
            "expected >=99% skipped, got {}%",
            stats1.pixels_skipped_pct
        );
        assert!(
            stats1.bandwidth_saved_bps >= 9_900,
            "expected >=9900 bps saved, got {}",
            stats1.bandwidth_saved_bps
        );
        // Verify cursor was actually drawn at (100, 100).
        assert_eq!(fb[100 * w as usize + 100], 0xFFFF_FFFF);

        // Frame 2: move cursor to (500, 400) — old (100, 100) must restore pixel-exact!
        comp.begin_frame(2_500);
        comp.move_cursor(500, 400, 2_500);
        let stats2 = comp.composite_frame(&mut fb, w as usize, &[]);
        assert_eq!(stats2.path, FramePath::CursorOnly);
        assert_eq!(stats2.cursor_only_fast_paths, 2);
        assert!(stats2.pixels_skipped_pct >= 99);
        assert!(stats2.bandwidth_saved_bps >= 9_990);
        assert_eq!(stats2.pixels_composited, 512); // 256 restored + 256 blitted

        // Every pixel inside the old 16x16 rect at (100, 100) must match `original_fb` bit-for-bit!
        for y in 100..116 {
            for x in 100..116 {
                let idx = y * w as usize + x;
                assert_eq!(
                    fb[idx], original_fb[idx],
                    "save-under mismatch at ({}, {})",
                    x, y
                );
            }
        }
        // New cursor position must be drawn.
        assert_eq!(fb[400 * w as usize + 500], 0xFFFF_FFFF);
        // Pixels outside both cursor rects must be untouched.
        assert_eq!(fb[10 * w as usize + 10], original_fb[10 * w as usize + 10]);
    }

    #[test]
    fn partial_damage_occlusion_culling_skips_hidden_background_pixels() {
        let w = 200u32;
        let h = 200u32;
        let mut comp = LiveCompositor::new(w, h, VrrConfig::freesync_48_144());
        let mut fb = vec![0xFF00_0000u32; (w * h) as usize];

        let layers = [
            // Background window (red) covering [0, 200) x [0, 200).
            CompositorLayer {
                id: 1,
                bounds: DamageRect::new(0, 0, 200, 200),
                opaque: true,
                color_space: LayerColorSpace::Srgb8,
                content: LayerContent::Solid(0xFFFF_0000),
            },
            // Opaque top window (blue) covering [50, 150) x [50, 150).
            CompositorLayer {
                id: 2,
                bounds: DamageRect::new(50, 50, 100, 100),
                opaque: true,
                color_space: LayerColorSpace::Srgb8,
                content: LayerContent::Solid(0xFF00_00FF),
            },
        ];

        // Case A: Damage lies strictly inside the stationary opaque top window,
        // registered via `submit_opaque_occluder` -> 100% culled -> Idle bypass!
        comp.begin_frame(1_000);
        comp.submit_window_damage_xywh(60, 60, 40, 40);
        comp.submit_opaque_occluder(DamageRect::new(50, 50, 100, 100));
        let culled_stats = comp.composite_frame(&mut fb, w as usize, &layers);
        assert_eq!(culled_stats.path, FramePath::Idle);
        assert_eq!(culled_stats.pixels_composited, 0);
        assert_eq!(fb[70 * 200 + 70], 0xFF00_0000);

        // Case B: Damage [20, 120) x [20, 120) (10,000 px) overlaps both windows.
        // Background layer must subtract the opaque top window [50, 150) x [50, 150),
        // so background only shades 10,000 - (70*70) = 5,100 px, and top window shades
        // 4,900 px -> total = exact 10,000 px (zero overdraw!).
        comp.begin_frame(2_000);
        comp.submit_window_damage_xywh(20, 20, 100, 100);
        let stats = comp.composite_frame(&mut fb, w as usize, &layers);
        assert_eq!(stats.path, FramePath::PartialDamage);
        assert_eq!(stats.pixels_composited, 10_000, "zero overdraw expected");
        assert_eq!(stats.pixels_skipped_pct, 75); // 10k / 40k = 25% dirty -> 75% saved
        assert_eq!(stats.bandwidth_saved_bps, 7_500);

        // Check pixel colors:
        assert_eq!(fb[25 * 200 + 25], 0xFFFF_0000); // visible background (red)
        assert_eq!(fb[60 * 200 + 60], 0xFF00_00FF); // opaque top window (blue)
        assert_eq!(fb[5 * 200 + 5], 0xFF00_0000);   // outside damage (untouched black)
    }

    #[test]
    fn vrr_interval_adapts_smoothly_across_active_idle_and_wakeup() {
        let cfg = VrrConfig::oled_48_240();
        let mut comp = LiveCompositor::new(640, 360, cfg);
        let mut fb = vec![0u32; 640 * 360];
        let layer = [CompositorLayer {
            id: 1,
            bounds: DamageRect::new(0, 0, 640, 360),
            opaque: true,
            color_space: LayerColorSpace::Srgb8,
            content: LayerContent::Solid(0xFF20_2020),
        }];

        // 1) Active 120 FPS frames (8333 us).
        let mut last_dec = None;
        for i in 0..8u64 {
            comp.begin_frame(i * 8_333);
            comp.submit_window_damage_xywh(0, 0, 32, 32);
            comp.composite_frame(&mut fb, 640, &layer);
            let (dec, _) = comp.present_vrr(8_333);
            last_dec = Some(dec);
        }
        let active = last_dec.unwrap();
        assert!(!active.lfc_active);
        assert_eq!(active.panel_interval_us, 8_333);

        // 2) Transition to idle frames: OLED slew cap (1500 us/frame) must bound each step
        //    as VRR ramps smoothly up to max_interval_us (48 Hz) + LFC.
        let mut prev_interval = active.panel_interval_us;
        let mut reached_lfc = false;
        for i in 0..20u64 {
            comp.begin_frame(100_000 + i * 20_000);
            let st = comp.composite_frame(&mut fb, 640, &layer);
            assert_eq!(st.path, FramePath::Idle);
            let (dec, _) = comp.present_vrr(200);
            let delta = dec.panel_interval_us.abs_diff(prev_interval);
            assert!(
                delta <= cfg.max_slew_us,
                "OLED slew cap violated: delta {} > {}",
                delta,
                cfg.max_slew_us
            );
            prev_interval = dec.panel_interval_us;
            if dec.lfc_active && dec.panel_interval_us == cfg.max_interval_us() {
                reached_lfc = true;
            }
        }
        assert!(reached_lfc, "idle frames must converge to min_hz + LFC");

        // 3) Wakeup back to 120 FPS: panel interval must decrease smoothly.
        comp.begin_frame(600_000);
        comp.submit_window_damage_xywh(0, 0, 64, 64);
        comp.composite_frame(&mut fb, 640, &layer);
        let (wake_dec, _) = comp.present_vrr(8_333);
        assert!(wake_dec.panel_interval_us <= prev_interval);
    }

    #[test]
    fn hdr10_p3_and_subpixel_text_passes_integrate_within_damage_rects() {
        let w = 64u32;
        let h = 32u32;
        let mut comp = LiveCompositor::new(w, h, VrrConfig::oled_48_240());
        comp.set_color_output_mode(ColorOutputMode::Hdr10PqToSrgb, 1000);
        comp.set_subpixel_order(SubpixelOrder::Rgb);

        let mut fb = vec![0xFF00_0000u32; (w * h) as usize];

        // 1) HDR10 10-bit layer (paper-white ~58% PQ code 600, peak 1023).
        let hdr_mid = pack_rgb10(600, 600, 600);
        let hdr_peak = pack_rgb10(1023, 1023, 1023);
        let mut hdr_pixels = vec![hdr_mid; 16 * 16];
        hdr_pixels[0] = hdr_peak;

        // 2) Display-P3 saturated red layer [255, 0, 0] next to it.
        let p3_pixels = vec![0xFFFF_0000u32; 16 * 16];

        // 3) Subpixel text overlay (4x2 glyph with 3x coverage = 12 bytes/row) on top of HDR layer.
        let mut text_cov = vec![0u8; 12 * 2];
        // Put a sharp 1-subpixel stem in pixel x=1 (subpixel index 3).
        text_cov[3] = 255;
        text_cov[12 + 3] = 255;

        let layers = [
            CompositorLayer {
                id: 10,
                bounds: DamageRect::new(0, 0, 16, 16),
                opaque: true,
                color_space: LayerColorSpace::Hdr10Rgb10,
                content: LayerContent::Pixels {
                    data: &hdr_pixels,
                    width: 16,
                    height: 16,
                    stride: 16,
                },
            },
            CompositorLayer {
                id: 11,
                bounds: DamageRect::new(16, 0, 16, 16),
                opaque: true,
                color_space: LayerColorSpace::DisplayP3,
                content: LayerContent::Pixels {
                    data: &p3_pixels,
                    width: 16,
                    height: 16,
                    stride: 16,
                },
            },
            CompositorLayer {
                id: 12,
                bounds: DamageRect::new(4, 4, 4, 2),
                opaque: false,
                color_space: LayerColorSpace::Srgb8,
                content: LayerContent::SubpixelText {
                    fg: Rgba32::from_rgb(0, 0, 0),
                    coverage_3x: &text_cov,
                    width: 4,
                    height: 2,
                    stride_3x: 12,
                },
            },
        ];

        comp.begin_frame(5_000);
        comp.submit_window_damage_xywh(0, 0, 32, 16);
        let stats = comp.composite_frame(&mut fb, w as usize, &layers);

        assert_eq!(stats.path, FramePath::PartialDamage);
        assert_eq!(stats.hdr_p3_pixels_mapped, 16 * 16 + 16 * 16);
        assert_eq!(stats.subpixel_text_pixels, 4 * 2);

        // Peak HDR10 pixel at (0, 0) must clip cleanly to pure white 0xFFFF_FFFF.
        assert_eq!(fb[0], 0xFFFF_FFFF);
        // Mid HDR10 pixel at (1, 0) must be a valid neutral gray in (0, 255).
        let mid_px = fb[1];
        let mr = (mid_px >> 16) & 0xFF;
        let mg = (mid_px >> 8) & 0xFF;
        let mb = mid_px & 0xFF;
        assert_eq!(mr, mg);
        assert_eq!(mg, mb);
        assert!(mr > 100 && mr < 255, "unexpected HDR midtone: {}", mr);

        // Display-P3 saturated red at (16, 0) must remain strongly red after gamut clip.
        let p3_out = fb[16];
        let pr = (p3_out >> 16) & 0xFF;
        let pg = (p3_out >> 8) & 0xFF;
        assert!(pr > 200 && pr > pg, "P3 red clip failed: {:08X}", p3_out);

        // Subpixel text at (5, 4) blended black over neutral HDR midtone:
        // Red subpixel has highest coverage so R < G < B at (5, 4).
        let text_px = fb[4 * w as usize + 5];
        let tr = (text_px >> 16) & 0xFF;
        let tg = (text_px >> 8) & 0xFF;
        let tb = text_px & 0xFF;
        assert!(
            tr < tg && tg < tb,
            "expected RGB subpixel darkening R < G < B, got ({}, {}, {})",
            tr,
            tg,
            tb
        );

        // Outside damage rect (e.g. x=40, y=20) must remain untouched black.
        assert_eq!(fb[20 * w as usize + 40], 0xFF00_0000);
    }

    #[test]
    fn partial_damage_preserves_cursor_plane_on_top_with_updated_save_under() {
        let w = 128u32;
        let h = 128u32;
        let mut comp = LiveCompositor::new(w, h, VrrConfig::oled_48_240());
        let sprite = [0xFFFF_FF00u32; 8 * 8]; // opaque yellow 8x8 cursor
        assert!(comp.cursor_plane_mut().set_sprite(8, 8, 0, 0, &sprite));
        comp.cursor_plane_mut().set_visible(true);

        let mut fb = vec![0xFF10_1010u32; (w * h) as usize];

        // Frame 1: place cursor at (20, 20) over dark gray background.
        comp.begin_frame(1_000);
        comp.move_cursor(20, 20, 1_000);
        comp.composite_frame(&mut fb, w as usize, &[]);
        assert_eq!(fb[20 * 128 + 20], 0xFFFF_FF00);

        // Frame 2: window under cursor repaints bright green; cursor stays at (20, 20).
        let green_layer = [CompositorLayer {
            id: 1,
            bounds: DamageRect::new(0, 0, 128, 128),
            opaque: true,
            color_space: LayerColorSpace::Srgb8,
            content: LayerContent::Solid(0xFF00_CC00),
        }];
        comp.begin_frame(10_000);
        comp.submit_window_damage_xywh(10, 10, 40, 40);
        let st2 = comp.composite_frame(&mut fb, w as usize, &green_layer);
        assert_eq!(st2.path, FramePath::PartialDamage);
        // Cursor must still be on top at (20, 20), while (15, 15) is green.
        assert_eq!(fb[20 * 128 + 20], 0xFFFF_FF00);
        assert_eq!(fb[15 * 128 + 15], 0xFF00_CC00);

        // Frame 3: move cursor away to (80, 80) via cursor-only fast path.
        // Save-under at (20, 20) MUST restore the NEW green window, not stale dark gray!
        comp.begin_frame(12_000);
        comp.move_cursor(80, 80, 12_000);
        let st3 = comp.composite_frame(&mut fb, w as usize, &green_layer);
        assert_eq!(st3.path, FramePath::CursorOnly);
        assert_eq!(fb[20 * 128 + 20], 0xFF00_CC00);
        assert_eq!(fb[80 * 128 + 80], 0xFFFF_FF00);
    }

    #[test]
    fn live_compositor_glass_pass_integrates_with_damage_cursor_and_wallpaper_cache() {
        let w = 96u32;
        let h = 96u32;
        let mut comp = LiveCompositor::new(w, h, VrrConfig::oled_48_240());
        let cursor_sprite = [0xFFFF_FF00u32; 4 * 4];
        assert!(comp.cursor_plane_mut().set_sprite(4, 4, 0, 0, &cursor_sprite));
        comp.cursor_plane_mut().set_visible(true);

        // Prime wallpaper theme cache with a rich cobalt wallpaper.
        let wallpaper = vec![0xFF1C_48B8u32; 32 * 32];
        let (theme, hit1) =
            comp.update_wallpaper_theme(&wallpaper, 32, 32, PixelFormat::Argb8888, ThemeMode::Dark);
        assert!(!hit1);
        assert!(theme.contrast_on_surface_x100 >= WCAG_AA_NORMAL_X100);
        let (_, hit2) =
            comp.update_wallpaper_theme(&wallpaper, 32, 32, PixelFormat::Argb8888, ThemeMode::Dark);
        assert!(hit2, "second frame with same wallpaper must hit theme cache");

        let mut fb = make_pattern_fb(w as usize, h as usize);
        let bg_layer = [CompositorLayer {
            id: 1,
            bounds: DamageRect::new(0, 0, w, h),
            opaque: true,
            color_space: LayerColorSpace::Srgb8,
            content: LayerContent::Solid(0xFF40_5060),
        }];
        let glass_win = [GlassWindowSpec::new(
            10,
            1,
            GlassPanelRect::new(16, 16, 48, 48),
            LiquidGlassConfig::frosted_dark(0x8010_1824),
        )
        .with_shadow(DropShadowConfig::elevated_panel(10))
        .with_wallpaper_tint(true)];

        // Frame 1: PartialDamage with glass window + cursor sitting on top of the glass panel.
        comp.begin_frame(1_000);
        comp.move_cursor(32, 32, 1_000);
        comp.submit_window_damage_xywh(16, 16, 48, 48);
        let (st1, gst1) = comp.composite_frame_with_glass(&mut fb, w as usize, &bg_layer, &glass_win);
        assert_eq!(st1.path, FramePath::PartialDamage);
        assert_eq!(gst1.panels_composited, 1);
        assert_eq!(gst1.kawase_blur_panels, 1);
        assert!(gst1.glass_pixels_shaded > 0);
        assert_eq!(gst1.theme_cache_hits, 1);
        // Cursor must remain on top of the frosted glass at (32, 32).
        assert_eq!(fb[32 * w as usize + 32], 0xFFFF_FF00);

        // Frame 2: Idle frame bypasses glass pass completely.
        comp.begin_frame(5_000);
        let (st2, gst2) = comp.composite_frame_with_glass(&mut fb, w as usize, &bg_layer, &glass_win);
        assert_eq!(st2.path, FramePath::Idle);
        assert_eq!(gst2.panels_composited, 0);
        assert_eq!(gst2.total_pixels_shaded(), 0);
    }
}
