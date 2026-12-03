// SPDX-License-Identifier: GPL-3.0-only
//! Candy UI window chrome, clear 4-button micro-glyphs, and modern Apple-style
//! SilkBar glass helpers. Pure integer pixel functions — no heap, no state.

#[cfg(not(all(test, not(feature = "no_std"))))]
use sex_pdx::desktop_style::chrome::{Metrics, CONTROLS};

#[cfg(all(test, not(feature = "no_std")))]
#[allow(dead_code)]
#[path = "decor_lut.rs"]
mod decor_lut;

#[cfg(all(test, not(feature = "no_std")))]
#[allow(dead_code)]
#[path = "simd_blit.rs"]
mod simd_blit;

#[cfg(all(test, not(feature = "no_std")))]
mod host_chrome_stub {
    pub const CONTROLS: u32 = 4;
    #[derive(Clone, Copy)]
    pub struct ControlRect {
        pub x: u32,
        pub y: u32,
        pub w: u32,
        pub h: u32,
    }
    #[derive(Clone, Copy)]
    pub struct Metrics {
        scale: u32,
    }
    impl Metrics {
        pub const fn scale(self) -> u32 { self.scale }
        pub const fn px(self, logical: u32) -> u32 { logical * self.scale }
        pub const fn control(self, index: u32) -> Option<ControlRect> {
            if index < CONTROLS {
                Some(ControlRect { x: index * 20, y: 4, w: 16, h: 16 })
            } else {
                None
            }
        }
    }
}
#[cfg(all(test, not(feature = "no_std")))]
use host_chrome_stub::{Metrics, CONTROLS};

/// Theme mode IDs matching `sex_theme::Mode::setting()` (0=Light, 1=Dark, 2=HighContrast).
pub const MODE_LIGHT: u8 = 0;
pub const MODE_DARK: u8 = 1;
pub const MODE_HIGH_CONTRAST: u8 = 2;

/// Number of user-selectable candy swatches in the per-window color palette.
pub const CANDY_COUNT: usize = 8;

/// Harmonious 8-color candy palette (`0x00RRGGBB`).
/// Index 0..8 correspond to explicit swatches 1..=8 (0 = Auto per-window hue).
pub const CANDY_PALETTE: [u32; CANDY_COUNT] = [
    0x00F4_3F5E, // 1: Crimson / SexOS Rose
    0x00A7_8BFA, // 2: Noir Lavender / Mauve
    0x0038_BDF8, // 3: Ice Cyan / Sky
    0x0034_D399, // 4: Mint / Emerald
    0x00FB_923C, // 5: Peach / Apricot
    0x00FB_BF24, // 6: Honey / Lemon
    0x002D_D4BF, // 7: Aqua / Teal
    0x00F4_72B6, // 8: Coral / Flamingo
];

/// Four selectable macOS Noir Accent Tints (`0..=3`), matching `sex_theme::NoirAccent`.
pub const NOIR_ACCENTS: [u32; 4] = [
    0x00F4_3F5E, // 0: SexOS Crimson / Rose (Default)
    0x0094_A3B8, // 1: Graphite / Silver
    0x00A7_8BFA, // 2: Noir Lavender
    0x0038_BDF8, // 3: Ice Cyan
];

/// Maps `accent_tint_idx` (`0..=3`, wrapping) to its macOS Noir accent RGB (`0x00RRGGBB`).
#[inline]
pub const fn noir_accent(idx: u8) -> u32 {
    NOIR_ACCENTS[(idx % 4) as usize]
}

/// Returns the swatch RGB for `swatch` (1..=8), clamped into the palette.
#[inline]
pub const fn candy_swatch(swatch: u8) -> u32 {
    if swatch == 0 || swatch as usize > CANDY_COUNT {
        CANDY_PALETTE[0]
    } else {
        CANDY_PALETTE[(swatch - 1) as usize]
    }
}

/// Deterministic harmonious candy hue for a window (`0x00RRGGBB`).
/// `explicit_tint`: 0 = Auto per-window hue derived from `surface_id`,
/// 1..=8 = user-selected candy swatch from `CANDY_PALETTE`.
pub const fn window_candy_hue(surface_id: u64, explicit_tint: u8) -> u32 {
    if explicit_tint >= 1 && (explicit_tint as usize) <= CANDY_COUNT {
        return CANDY_PALETTE[(explicit_tint - 1) as usize];
    }
    // Signature per-window auto assignment so distinct open windows each get a
    // subtle, harmonious candy tint from the same cohesive palette.
    let idx = match surface_id {
        200 => 3, // Linen   -> Mint
        201 => 1, // Quil    -> Lavender
        202 => 6, // Mesh    -> Aqua
        203 => 4, // Collar  -> Peach
        204 => 0, // Bell    -> Berry
        153 => 2, // Spindle -> Sky
        _ => {
            // Stable multiplicative mix for dynamic program/app surfaces.
            let h = surface_id.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56;
            (h as usize) % CANDY_COUNT
        }
    };
    CANDY_PALETTE[idx]
}

/// Integer RGB blend: `a` toward `b` by `t`/255 (XRGB, upper byte 0).
#[inline]
pub const fn mix_u8(a: u32, b: u32, t: u8) -> u32 {
    let t = t as u32;
    let inv = 255 - t;
    let r = (((a >> 16) & 0xFF) * inv + ((b >> 16) & 0xFF) * t + 127) / 255;
    let g = (((a >> 8) & 0xFF) * inv + ((b >> 8) & 0xFF) * t + 127) / 255;
    let bl = ((a & 0xFF) * inv + (b & 0xFF) * t + 127) / 255;
    (r << 16) | (g << 8) | bl
}

/// Matching chrome and subtle interior colors for one window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowPalette {
    /// Active title-bar glass tint.
    pub title_bar: u32,
    /// Inactive tab fill harmonized with `title_bar`.
    pub inactive_tab: u32,
    /// Subtle 1px hairline separating title bar from content.
    pub title_divider: u32,
    /// Left, right, and bottom resize band — matches the title bar's candy hue.
    pub band: u32,
    /// Crisp 1px outer window border highlight.
    pub rim: u32,
    /// Coordinated subtle interior canvas tint (for native canvas windows).
    pub interior: u32,
}

/// Derives a cohesive, matching title-bar + full-frame + interior palette for a
/// window in `mode_id` (`0`=Light, `1`=Dark, `2`=HighContrast) with `candy_hue`.
pub const fn window_palette(
    mode_id: u8,
    candy_hue: u32,
    focused: bool,
    frame_hovered: bool,
) -> WindowPalette {
    let hue = candy_hue & 0x00FF_FFFF;
    match mode_id {
        MODE_DARK => {
            // macOS Noir Obsidian surfaces (`#0B0D12` base, `#13161F` elevated, `#2A3142` rim)
            // subtly kissed by each window's candy hue — crisp dark glass, never purple-washed.
            let base_bar = 0x0013_161F;
            let base_band = 0x000B_0D12;
            let base_canvas = 0x000B_0D12;
            let bar_t: u8 = if focused { 32 } else { 14 };
            let band_t: u8 = if focused { 24 } else { 10 };
            let rim_t: u8 = if frame_hovered {
                160
            } else if focused {
                112
            } else {
                44
            };
            let title_bar = mix_u8(base_bar, hue, bar_t);
            let inactive_tab = mix_u8(0x000E_1118, hue, if focused { 18 } else { 8 });
            let band = mix_u8(base_band, hue, band_t);
            let rim = mix_u8(0x002A_3142, hue, rim_t);
            let title_divider = mix_u8(0x0022_2836, hue, if focused { 64 } else { 28 });
            let interior = mix_u8(base_canvas, hue, if focused { 12 } else { 6 });
            WindowPalette { title_bar, inactive_tab, title_divider, band, rim, interior }
        }
        MODE_HIGH_CONTRAST => WindowPalette {
            title_bar: 0x0000_0000,
            inactive_tab: 0x001A_1A1A,
            title_divider: 0x00FF_FFFF,
            band: 0x0000_0000,
            rim: if focused || frame_hovered { 0x00FF_E600 } else { 0x00FF_FFFF },
            interior: 0x0000_0000,
        },
        _ => {
            // Airy frosted pastel glass with crisp dark ink and cohesive frame.
            let base_bar = 0x00F4_F3F8;
            let base_band = 0x00EE_EDF4;
            let bar_t: u8 = if focused { 52 } else { 26 };
            let band_t: u8 = if focused { 40 } else { 20 };
            let rim_t: u8 = if frame_hovered {
                165
            } else if focused {
                128
            } else {
                68
            };
            let title_bar = mix_u8(base_bar, hue, bar_t);
            let inactive_tab = mix_u8(0x00E4_E2EC, hue, if focused { 24 } else { 12 });
            let band = mix_u8(base_band, hue, band_t);
            let rim = mix_u8(0x00B8_B4C4, hue, rim_t);
            let title_divider = mix_u8(0x00C8_C4D4, hue, if focused { 96 } else { 48 });
            let interior = mix_u8(0x00F8_F7FB, hue, if focused { 14 } else { 8 });
            WindowPalette { title_bar, inactive_tab, title_divider, band, rim, interior }
        }
    }
}

/// Refined 4-button candy colors: Close, Minimise, Maximise, Float.
pub const BTN_CLOSE_COLOR: u32 = 0x00FF_5F57;
pub const BTN_MINIMISE_COLOR: u32 = 0x00FE_BC2E;
pub const BTN_MAXIMISE_COLOR: u32 = 0x0028_C840;
pub const BTN_FLOAT_COLOR: u32 = 0x004D_A6FF;

/// Returns whether local pixel `(gx, gy)` inside a 12x12 logical icon grid
/// belongs to the crisp micro-glyph for button `index`:
/// - 0 (Red / Close): `×` cross
/// - 1 (Amber / Minimise): `−` horizontal bar
/// - 2 (Green / Maximise): `+` expand cross
/// - 3 (Sky / Float): `□` floating window outline
#[inline]
const fn button_glyph_hit(index: u32, gx: i32, gy: i32) -> bool {
    // 12x12 grid, coordinates 0..12, center between 5 and 6.
    match index {
        0 => {
            // Crisp 'x' inside 3..9
            if gx < 3 || gx > 8 || gy < 3 || gy > 8 { return false; }
            let d1 = gx - gy;
            let d2 = (gx + gy) - 11;
            (d1 >= -1 && d1 <= 1 && (gx == gy)) || (d2 == 0)
        }
        1 => {
            // Crisp '-' horizontal bar at y=5..=6, x=3..=8
            gx >= 3 && gx <= 8 && (gy == 5 || gy == 6)
        }
        2 => {
            // Crisp '+' expand icon inside 3..=8
            let hbar = gx >= 3 && gx <= 8 && (gy == 5 || gy == 6);
            let vbar = gy >= 3 && gy <= 8 && (gx == 5 || gx == 6);
            hbar || vbar
        }
        _ => {
            // Crisp floating-window hollow square '□' inside 3..=8
            if gx < 3 || gx > 8 || gy < 3 || gy > 8 { return false; }
            gx == 3 || gx == 8 || gy == 3 || gy == 8
        }
    }
}

/// Renders the 4 colored window buttons with crisp anti-aliased circles,
/// unmistakable micro-glyphs (always subtly visible, full high-contrast on
/// hover), and a luminous hover ring. Shared by both `composite_pixel_source`
/// and `fast_chrome_row`.
#[inline]
pub fn control_button_pixel(
    lx: usize,
    ly: usize,
    bg: u32,
    m: Metrics,
    close_allowed: bool,
    light_hovered: bool,
    hovered_light_kind: u8,
    focused: bool,
) -> u32 {
    let scale = m.scale().max(1) as usize;
    let size = m.px(12) as usize;
    for index in 0..CONTROLS {
        let Some(r) = m.control(index) else { continue };
        let left = r.x as usize + (r.w as usize).saturating_sub(size) / 2;
        let top = r.y as usize + (r.h as usize).saturating_sub(size) / 2;
        // Include 1-logical-px halo for hover ring.
        let halo = scale;
        let hx0 = left.saturating_sub(halo);
        let hy0 = top.saturating_sub(halo);
        let h_size = size + 2 * halo;
        if lx < hx0 || lx >= hx0 + h_size || ly < hy0 || ly >= hy0 + h_size {
            continue;
        }
        let disabled = index == 0 && !close_allowed;
        let hovered = !disabled && light_hovered && hovered_light_kind as u32 == index;
        // Signed coordinates in half-pixel units relative to circle center.
        let cx2 = (left * 2 + size) as i32;
        let cy2 = (top * 2 + size) as i32;
        let dx = (lx * 2 + 1) as i32 - cx2;
        let dy = (ly * 2 + 1) as i32 - cy2;
        let dist2 = dx * dx + dy * dy;
        let rad = size as i32; // radius in half-pixel units == size
        let outer_rad = rad + (scale as i32) * 2;

        // Subtle luminous hover ring just outside the circle.
        if dist2 >= rad * rad {
            if hovered && dist2 < outer_rad * outer_rad {
                let ring_col = match index {
                    0 => BTN_CLOSE_COLOR,
                    1 => BTN_MINIMISE_COLOR,
                    2 => BTN_MAXIMISE_COLOR,
                    _ => BTN_FLOAT_COLOR,
                };
                return mix_u8(bg, mix_u8(ring_col, 0x00FF_FFFF, 128), 160);
            }
            continue;
        }

        let base_color = match index {
            0 => BTN_CLOSE_COLOR,
            1 => BTN_MINIMISE_COLOR,
            2 => BTN_MAXIMISE_COLOR,
            _ => BTN_FLOAT_COLOR,
        };
        // Focused or hovered buttons are vibrant; unfocused buttons soften slightly
        // while remaining clearly colored and legible.
        let fill_color = if disabled {
            mix_u8(bg, base_color, 72)
        } else if hovered {
            mix_u8(base_color, 0x00FF_FFFF, 48)
        } else if focused {
            base_color
        } else {
            mix_u8(bg, base_color, 185)
        };

        // Soft 1px inner border for definition against any light/dark title bar.
        let inner_rad = (rad - (scale as i32) * 2).max(1);
        let mut px = if dist2 >= inner_rad * inner_rad {
            let rim = if hovered { 0x00FF_FFFF } else { mix_u8(fill_color, 0x0000_0000, 64) };
            mix_u8(fill_color, rim, 140)
        } else {
            fill_color
        };

        // Crisp micro-glyph inside the circle: subtle always-on, full contrast on hover.
        if lx >= left && ly >= top {
            let gx = ((lx - left) / scale) as i32;
            let gy = ((ly - top) / scale) as i32;
            if button_glyph_hit(index, gx, gy) {
                let glyph_ink = if index == 0 || index == 3 { 0x001A_0A0A } else { 0x0014_1810 };
                let glyph_alpha: u8 = if disabled {
                    64
                } else if hovered {
                    235
                } else if focused {
                    150
                } else {
                    105
                };
                px = mix_u8(px, glyph_ink, glyph_alpha);
            }
        }

        // Smooth edge anti-aliasing on the outermost pixel ring.
        let aa_inner = (rad - 2).max(1);
        let cov: u8 = if dist2 <= aa_inner * aa_inner {
            255
        } else {
            // Linear falloff across the 1px boundary band.
            let num = (rad * rad - dist2).max(0) as u32;
            let den = (rad * rad - aa_inner * aa_inner).max(1) as u32;
            ((num * 255) / den).min(255) as u8
        };
        return mix_u8(bg, px, cov);
    }
    bg
}

/// macOS Noir Obsidian Glass SilkBar palette constants (`0x00RRGGBB`),
/// aligned with `sex_theme::noir`.
pub const SILKBAR_DARK_TOP: u32 = 0x000B_0D12;
pub const SILKBAR_DARK_BOTTOM: u32 = 0x0013_161F;
pub const SILKBAR_DARK_SPECULAR: u32 = 0x00E2_E8F0;
pub const SILKBAR_DARK_HAIRLINE: u32 = 0x002A_3142;
pub const SILKBAR_DARK_PILL_FILL: u32 = 0x001B_202C;
pub const SILKBAR_DARK_PILL_RIM: u32 = 0x002A_3142;

pub const SILKBAR_LIGHT_TOP: u32 = 0x00F1_E8FF;
pub const SILKBAR_LIGHT_BOTTOM: u32 = 0x00E4_D6FC;
pub const SILKBAR_LIGHT_SPECULAR: u32 = 0x00FD_FAFF;
pub const SILKBAR_LIGHT_HAIRLINE: u32 = 0x00A7_8BFA;
pub const SILKBAR_LIGHT_PILL_FILL: u32 = 0x00FA_F6FF;
pub const SILKBAR_LIGHT_PILL_RIM: u32 = 0x00B8_9CF8;

pub const SILKBAR_NOIR_ACCENT: u32 = 0x00F4_3F5E;
pub const SILKBAR_NOIR_GLOW: u32 = 0x00FB_7185;
pub const SILKBAR_ORCHID_ACCENT: u32 = SILKBAR_NOIR_ACCENT;
pub const SILKBAR_ORCHID_GLOW: u32 = SILKBAR_NOIR_GLOW;

/// Smooth, modern candy-lavender frosted glass SilkBar pixel at row `y` (bar height `bar_h`).
/// Renders a vertical candy-lavender frosted gradient with a crisp 1px pastel-lavender
/// specular highlight along the top edge and a soft orchid bottom hairline.
/// Adapts cleanly to Dark, Light, HighContrast, and Reduce-Transparency modes.
#[inline]
pub const fn bar_glass_pixel(
    y: usize,
    bar_h: usize,
    blurred_wall: u32,
    mode_id: u8,
    panel_fill: u32,
    reduce_transparency: bool,
) -> u32 {
    if bar_h == 0 { return panel_fill; }
    let grad_t = if bar_h <= 1 {
        0u8
    } else {
        let clamped = if y >= bar_h { bar_h - 1 } else { y };
        ((clamped * 255) / (bar_h - 1)) as u8
    };
    match mode_id {
        MODE_HIGH_CONTRAST => {
            if y + 1 >= bar_h { 0x00FF_FFFF } else { 0x0000_0000 }
        }
        MODE_DARK => {
            // Deep macOS Noir obsidian top -> elevated obsidian bottom glass.
            let body = if reduce_transparency {
                panel_fill & 0x00FF_FFFF
            } else {
                let tint = mix_u8(SILKBAR_DARK_TOP, SILKBAR_DARK_BOTTOM, grad_t);
                mix_u8(blurred_wall & 0x00FF_FFFF, tint, 212)
            };
            if y == 0 {
                // Crisp 1px macOS top specular rim highlight.
                mix_u8(body, SILKBAR_DARK_SPECULAR, 34)
            } else if y + 1 >= bar_h {
                // Obsidian `#2A3142` hairline bottom separator.
                mix_u8(body, SILKBAR_DARK_HAIRLINE, 180)
            } else {
                body
            }
        }
        _ => {
            // Airy pastel-lavender top -> soft orchid-lilac frosted glass bottom.
            let body = if reduce_transparency {
                panel_fill & 0x00FF_FFFF
            } else {
                let tint = mix_u8(SILKBAR_LIGHT_TOP, SILKBAR_LIGHT_BOTTOM, grad_t);
                mix_u8(blurred_wall & 0x00FF_FFFF, tint, 226)
            };
            if y == 0 {
                // Crisp 1px pastel-lavender specular highlight along the top edge.
                mix_u8(body, SILKBAR_LIGHT_SPECULAR, 160)
            } else if y + 1 >= bar_h {
                // Soft orchid bottom hairline separator.
                mix_u8(body, SILKBAR_LIGHT_HAIRLINE, 138)
            } else {
                body
            }
        }
    }
}

/// Smooth anti-aliased frosted macOS Noir obsidian / Light pearl pill framing a
/// SilkBar cluster or badge inside box `(bx, by, bw, bh)` with the default accent.
#[inline]
pub fn candy_pill_pixel(
    x: usize,
    y: usize,
    bx: usize,
    by: usize,
    bw: usize,
    bh: usize,
    scale: usize,
    mode_id: u8,
    accent_glow: bool,
    bg: u32,
) -> u32 {
    candy_pill_pixel_tinted(
        x,
        y,
        bx,
        by,
        bw,
        bh,
        scale,
        mode_id,
        accent_glow,
        SILKBAR_NOIR_ACCENT,
        bg,
    )
}

/// Alias for [`candy_pill_pixel_tinted`].
#[inline]
pub fn noir_pill_pixel(
    x: usize,
    y: usize,
    bx: usize,
    by: usize,
    bw: usize,
    bh: usize,
    scale: usize,
    mode_id: u8,
    accent_glow: bool,
    accent_rgb: u32,
    bg: u32,
) -> u32 {
    candy_pill_pixel_tinted(x, y, bx, by, bw, bh, scale, mode_id, accent_glow, accent_rgb, bg)
}

/// Smooth anti-aliased frosted obsidian/pearl pill tinted with `accent_rgb` when `accent_glow` is set.
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn candy_pill_pixel_tinted(
    x: usize,
    y: usize,
    bx: usize,
    by: usize,
    bw: usize,
    bh: usize,
    scale: usize,
    mode_id: u8,
    accent_glow: bool,
    accent_rgb: u32,
    bg: u32,
) -> u32 {
    let accent_rgb = accent_rgb & 0x00FF_FFFF;
    let s = scale.max(1);
    let pad_y = 2 * s;
    let ph = bh.saturating_sub(2 * pad_y);
    let pw = bw;
    if pw < 6 * s || ph < 6 * s { return bg; }
    let left = bx;
    let top = by + pad_y;
    if x < left || x >= left + pw || y < top || y >= top + ph { return bg; }

    // Full capsule / smooth pill radius (clamped to ph/2, max 8*s).
    let r = (ph / 2).min(8 * s) as i32;
    let r2 = r * 2;
    let px2 = (x * 2 + 1) as i32;
    let py2 = (y * 2 + 1) as i32;
    let x_l = (left * 2) as i32 + r2;
    let x_r = ((left + pw) * 2) as i32 - r2;
    let y_t = (top * 2) as i32 + r2;
    let y_b = ((top + ph) * 2) as i32 - r2;
    let cx = px2.clamp(x_l, x_r);
    let cy = py2.clamp(y_t, y_b);
    let dx = px2 - cx;
    let dy = py2 - cy;
    let d2 = dx * dx + dy * dy;
    let r2_sq = r2 * r2;
    if d2 >= r2_sq { return bg; }

    // Crisp straight edges (d = r2 - 1) with smooth anti-aliasing on curved corners.
    let aa_inner = (r2 - 1).max(1);
    let aa_sq = aa_inner * aa_inner;
    let cov: u8 = if d2 <= aa_sq {
        255
    } else {
        let num = (r2_sq - d2).max(0) as u32;
        let den = (r2_sq - aa_sq).max(1) as u32;
        ((num * 255) / den).min(255) as u8
    };

    // Soft 1px inner rim check (top edge slightly brighter for glass sheen).
    let rim_inner = (r2 - 2 * s as i32).max(1);
    let on_rim = d2 >= rim_inner * rim_inner
        || (x < left + s)
        || (x + s >= left + pw)
        || (y < top + s)
        || (y + s >= top + ph);
    let on_top_edge = y < top + s;

    if mode_id == MODE_HIGH_CONTRAST {
        let px = if on_rim { 0x00FF_FFFF } else { bg };
        return mix_u8(bg, px, cov);
    }

    let local_t = if ph <= 1 { 0u8 } else { (((y - top) * 255) / (ph - 1)) as u8 };
    let mut fill = match mode_id {
        MODE_DARK => {
            let base_fill = if accent_glow {
                mix_u8(SILKBAR_DARK_PILL_FILL, accent_rgb, 44)
            } else {
                SILKBAR_DARK_PILL_FILL
            };
            let top_tint = mix_u8(base_fill, SILKBAR_DARK_SPECULAR, 20);
            let pill_col = mix_u8(top_tint, base_fill, local_t);
            mix_u8(bg, pill_col, if accent_glow { 176 } else { 154 })
        }
        _ => {
            let glow = mix_u8(accent_rgb, 0x00FF_FFFF, 96);
            let base_fill = if accent_glow {
                mix_u8(SILKBAR_LIGHT_PILL_FILL, glow, 38)
            } else {
                SILKBAR_LIGHT_PILL_FILL
            };
            let top_tint = mix_u8(base_fill, 0x00FF_FFFF, 56);
            let pill_col = mix_u8(top_tint, base_fill, local_t);
            mix_u8(bg, pill_col, if accent_glow { 164 } else { 146 })
        }
    };

    if on_rim {
        let (rim_col, rim_a) = match mode_id {
            MODE_DARK => {
                if on_top_edge {
                    let top_spec = if accent_glow {
                        mix_u8(SILKBAR_DARK_SPECULAR, accent_rgb, 96)
                    } else {
                        SILKBAR_DARK_SPECULAR
                    };
                    (top_spec, if accent_glow { 72 } else { 42 })
                } else {
                    let side_rim = if accent_glow {
                        mix_u8(SILKBAR_DARK_PILL_RIM, accent_rgb, 128)
                    } else {
                        SILKBAR_DARK_PILL_RIM
                    };
                    (side_rim, if accent_glow { 168 } else { 140 })
                }
            }
            _ => {
                if on_top_edge {
                    (0x00FF_FFFF, 155)
                } else {
                    (
                        if accent_glow {
                            mix_u8(SILKBAR_LIGHT_PILL_RIM, accent_rgb, 96)
                        } else {
                            SILKBAR_LIGHT_PILL_RIM
                        },
                        if accent_glow { 116 } else { 88 },
                    )
                }
            }
        };
        fill = mix_u8(fill, rim_col, rim_a);
    }

    mix_u8(bg, fill, cov)
}

/// Modern rounded pill/dot workspace indicator inside box `(bx, by, bw, bh)`.
/// Active/urgent workspaces render as sleek rounded capsules; inactive ones as
/// clean circular dots.
#[inline]
pub fn workspace_pill_pixel(
    x: usize,
    y: usize,
    bx: usize,
    by: usize,
    bw: usize,
    bh: usize,
    scale: usize,
    active: bool,
    urgent: bool,
    color: u32,
    bg: u32,
) -> Option<u32> {
    let s = if scale == 0 { 1 } else { scale };
    let (pw, ph) = if active || urgent {
        ((14 * s).min(bw.saturating_sub(2 * s)), 6 * s)
    } else {
        (5 * s, 5 * s)
    };
    if pw == 0 || ph == 0 || bw < pw || bh < ph { return None; }
    let left = bx + (bw - pw) / 2;
    let top = by + (bh - ph) / 2;
    if x < left || x >= left + pw || y < top || y >= top + ph { return None; }
    // Stadium / capsule SDF in half-pixel coordinates.
    let r = ph as i32; // radius in half-pixel units == ph
    let cy2 = (top * 2 + ph) as i32;
    let x_l = (left * 2 + ph) as i32;
    let x_r = ((left + pw) * 2 - ph) as i32;
    let px2 = (x * 2 + 1) as i32;
    let py2 = (y * 2 + 1) as i32;
    let cx2 = if px2 < x_l { x_l } else if px2 > x_r { x_r } else { px2 };
    let dx = px2 - cx2;
    let dy = py2 - cy2;
    let d2 = dx * dx + dy * dy;
    if d2 >= r * r { return None; }
    let aa = (r - 2).max(1);
    let cov: u8 = if d2 <= aa * aa {
        255
    } else {
        let num = (r * r - d2).max(0) as u32;
        let den = (r * r - aa * aa).max(1) as u32;
        ((num * 255) / den).min(255) as u8
    };
    Some(mix_u8(bg, color & 0x00FF_FFFF, cov))
}

/// Clean 12x12 logical bell icon silhouette inside box `(bx, by, bw, bh)`,
/// replacing the flat 90s square block. Adds an amber/gold badge dot when
/// notifications are present.
#[inline]
pub const fn bell_icon_pixel(
    x: usize,
    y: usize,
    bx: usize,
    by: usize,
    bw: usize,
    bh: usize,
    scale: usize,
    available: bool,
    visible_events: u8,
    redacted_events: u8,
    fg_ink: u32,
    muted_ink: u32,
    bg: u32,
) -> Option<u32> {
    let s = if scale == 0 { 1 } else { scale };
    let sz = 12 * s;
    if bw < sz || bh < sz { return None; }
    let left = bx + (bw - sz) / 2;
    let top = by + (bh - sz) / 2;
    if x < left || x >= left + sz || y < top || y >= top + sz { return None; }
    let gx = (x - left) / s;
    let gy = (y - top) / s;
    // Notification badge dot at top-right (gx 8..=10, gy 1..=3) when events exist.
    if available && visible_events > 0 && gx >= 8 && gx <= 10 && gy >= 1 && gy <= 3 {
        let badge = if redacted_events > 0 { 0x00FF_AA44 } else { 0x00FF_D700 };
        return Some(badge);
    }
    // 12x12 bell bitmap (MSB = bit 11).
    const BELL: [u16; 12] = [
        0b0000_0110_0000, // 0: handle
        0b0000_1111_0000, // 1: crown
        0b0001_1111_1000, // 2: dome
        0b0001_1111_1000, // 3: body
        0b0001_1111_1000, // 4: body
        0b0001_1111_1000, // 5: body
        0b0011_1111_1100, // 6: flare
        0b0111_1111_1110, // 7: lip
        0b0111_1111_1110, // 8: rim
        0b0000_0000_0000, // 9: gap
        0b0000_1111_0000, // 10: clapper
        0b0000_0110_0000, // 11: clapper tip
    ];
    if (BELL[gy] >> (11 - gx)) & 1 != 0 {
        let ink = if available && visible_events > 0 { fg_ink } else { muted_ink };
        return Some(mix_u8(bg, ink & 0x00FF_FFFF, 220));
    }
    None
}

/// Blends `fg` over `bg` for pixel `(lx, ly)` inside a `w x h` rounded chrome
/// surface of radius `r`, using the precomputed 8x8 subpixel-supersampled corner
/// LUT (`decor_lut::corner_coverage`) for zero-`sqrt` anti-aliased edges.
#[inline]
pub fn rounded_chrome_pixel(lx: i32, ly: i32, w: u32, h: u32, r: u32, fg: u32, bg: u32) -> u32 {
    let cov = crate::decor_lut::corner_coverage(lx, ly, w, h, r).unwrap_or_else(|| {
        if lx < 0 || ly < 0 || lx >= w as i32 || ly >= h as i32 {
            0
        } else {
            255
        }
    });
    if cov == 255 {
        fg & 0x00FF_FFFF
    } else if cov == 0 {
        bg
    } else {
        mix_u8(bg, fg & 0x00FF_FFFF, cov)
    }
}

/// Active-window candy focus glow geometry (logical pixels):
/// 2 px outer accent halo + 1 px inner specular rim = 3 px total.
pub const ACTIVE_GLOW_OUTER_PX: usize = 2;
pub const ACTIVE_GLOW_INNER_PX: usize = 1;
pub const ACTIVE_GLOW_TOTAL_PX: usize = ACTIVE_GLOW_OUTER_PX + ACTIVE_GLOW_INNER_PX;

/// Inactive-window subtle dimming parameters (8–12% darkening/desaturation):
/// - Dark mode: `28/255 ≈ 11.0%` blend toward obsidian neutral `#0B0D12`.
/// - Light mode: `24/255 ≈ 9.4%` blend toward cool slate neutral `#141822`.
pub const INACTIVE_DIM_DARK_TINT: u32 = 0x000B_0D12;
pub const INACTIVE_DIM_DARK_ALPHA: u8 = 28;
pub const INACTIVE_DIM_LIGHT_TINT: u32 = 0x0014_1822;
pub const INACTIVE_DIM_LIGHT_ALPHA: u8 = 24;

/// Computes the crisp active-window border glow pixel at logical distance
/// `dist_from_outer` from the outside of the 3 px focus halo:
/// - `0`: outermost outer-halo pixel (soft luminous accent falloff)
/// - `1`: inner outer-halo pixel (vivid candy accent ring)
/// - `2`: 1 px inner specular rim (high-key glass catchlight tinted by `candy_hue`)
///
/// Returns `None` for `dist_from_outer >= ACTIVE_GLOW_TOTAL_PX`.
#[inline]
pub const fn active_border_glow_color(
    dist_from_outer: usize,
    candy_hue: u32,
    mode_id: u8,
    bg: u32,
) -> Option<u32> {
    let hue = candy_hue & 0x00FF_FFFF;
    let base = bg & 0x00FF_FFFF;
    match mode_id {
        MODE_HIGH_CONTRAST => match dist_from_outer {
            0 => Some(mix_u8(base, 0x00FF_E600, 180)),
            1 => Some(0x00FF_E600),
            2 => Some(0x00FF_FFFF),
            _ => None,
        },
        MODE_DARK => match dist_from_outer {
            0 => Some(mix_u8(base, hue, 112)),
            1 => Some(mix_u8(base, mix_u8(hue, 0x00FF_FFFF, 32), 204)),
            2 => Some(mix_u8(base, mix_u8(hue, 0x00FF_FFFF, 192), 224)),
            _ => None,
        },
        _ => match dist_from_outer {
            0 => Some(mix_u8(base, hue, 96)),
            1 => Some(mix_u8(base, hue, 192)),
            2 => Some(mix_u8(base, mix_u8(hue, 0x00FF_FFFF, 210), 232)),
            _ => None,
        },
    }
}

/// SIMD-backed subtle dimming and desaturation (8–12%) for a horizontal pixel
/// row of an inactive window, using `simd_blit::mix_uniform_span`.
///
/// Unfocused windows visually recede like Omarchy/macOS without reducing text
/// readability. High-contrast mode is left untouched to preserve accessibility.
pub fn dim_inactive_row(row: &mut [u32], mode_id: u8) {
    let (tint, alpha) = match mode_id {
        MODE_HIGH_CONTRAST => return,
        MODE_DARK => (INACTIVE_DIM_DARK_TINT, INACTIVE_DIM_DARK_ALPHA),
        _ => (INACTIVE_DIM_LIGHT_TINT, INACTIVE_DIM_LIGHT_ALPHA),
    };
    if row.is_empty() || alpha == 0 {
        return;
    }
    let mut tmp = [0u32; 256];
    for chunk in row.chunks_mut(256) {
        let n = chunk.len();
        crate::simd_blit::mix_uniform_span(&mut tmp[..n], chunk, tint, alpha);
        crate::simd_blit::blit_span(chunk, &tmp[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luma(rgb: u32) -> u32 {
        let r = (rgb >> 16) & 0xFF;
        let g = (rgb >> 8) & 0xFF;
        let b = rgb & 0xFF;
        (r * 77 + g * 150 + b * 29) >> 8
    }

    #[test]
    fn active_border_glow_has_two_outer_halo_and_one_inner_specular_ring() {
        let bg = 0x000B_0D12;
        let hue = CANDY_PALETTE[0]; // Crimson / Rose
        let r0 = active_border_glow_color(0, hue, MODE_DARK, bg).unwrap();
        let r1 = active_border_glow_color(1, hue, MODE_DARK, bg).unwrap();
        let r2 = active_border_glow_color(2, hue, MODE_DARK, bg).unwrap();
        assert_eq!(active_border_glow_color(3, hue, MODE_DARK, bg), None);

        // Outward falloff: inner specular rim (r2) > inner halo (r1) > outer halo (r0) > bg.
        assert!(luma(r0) > luma(bg), "outer halo must brighten dark backdrop");
        assert!(luma(r1) > luma(r0), "inner halo must be stronger than outer halo");
        assert!(luma(r2) > luma(r1), "1px inner specular rim must be brightest");

        // Light mode and HighContrast also emit 3 valid rings and None at 3+.
        for mode in [MODE_LIGHT, MODE_HIGH_CONTRAST] {
            for d in 0..ACTIVE_GLOW_TOTAL_PX {
                let c = active_border_glow_color(d, hue, mode, 0x00EE_EEF2).unwrap();
                assert_eq!(c >> 24, 0, "XRGB upper byte must be 0");
            }
            assert_eq!(active_border_glow_color(ACTIVE_GLOW_TOTAL_PX, hue, mode, 0), None);
        }
    }

    #[test]
    fn dim_inactive_row_darkens_by_8_to_12_percent_and_matches_scalar() {
        // Multi-chunk row (> 256 px) to exercise SIMD chunking and tail handling.
        let mut row = [0u32; 313];
        for (i, px) in row.iter_mut().enumerate() {
            let r = ((i * 37) & 0xFF) as u32;
            let g = ((i * 73) & 0xFF) as u32;
            let b = ((i * 113) & 0xFF) as u32;
            *px = (r << 16) | (g << 8) | b;
        }
        let orig = row;
        dim_inactive_row(&mut row, MODE_DARK);
        for i in 0..row.len() {
            let expected = mix_u8(orig[i], INACTIVE_DIM_DARK_TINT, INACTIVE_DIM_DARK_ALPHA);
            assert_eq!(row[i], expected, "SIMD dark dim mismatch at pixel {i}");
        }

        // Verify white pixel darkens within the 8–12% band in both Dark and Light modes.
        let mut white_dark = [0x00FF_FFFFu32; 8];
        dim_inactive_row(&mut white_dark, MODE_DARK);
        let dark_drop_pct = ((255 - (white_dark[0] & 0xFF)) * 100) / 255;
        assert!(
            (8..=12).contains(&dark_drop_pct),
            "dark dim drop {dark_drop_pct}% outside 8..=12%"
        );

        let mut white_light = [0x00FF_FFFFu32; 8];
        dim_inactive_row(&mut white_light, MODE_LIGHT);
        let light_drop_pct = ((255 - (white_light[0] & 0xFF)) * 100) / 255;
        assert!(
            (8..=12).contains(&light_drop_pct),
            "light dim drop {light_drop_pct}% outside 8..=12%"
        );
    }

    #[test]
    fn dim_inactive_row_preserves_high_contrast_and_handles_empty() {
        let mut empty: [u32; 0] = [];
        dim_inactive_row(&mut empty, MODE_DARK);

        let mut hc = [0x00FF_FFFFu32, 0x0000_0000, 0x00FF_E600];
        let orig = hc;
        dim_inactive_row(&mut hc, MODE_HIGH_CONTRAST);
        assert_eq!(hc, orig, "high-contrast mode must never be dimmed");
    }
}
