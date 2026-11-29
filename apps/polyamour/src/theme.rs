// SPDX-License-Identifier: GPL-3.0-only
//! Polyamour's look: the SexOS Noir palette (the deep blue-black layers and
//! crimson accent Loom, Quil and Tatami use), laid over Blender's familiar
//! layout. All 0x00RRGGBB.
//!
//! Editors were first written against Blender's neutral greys, and many still
//! name a grey for a divider, a lane or a track. [`chrome`] maps every dark
//! neutral grey onto the Noir ramp as it is drawn, so the whole window shares
//! one palette; content colours (swatches, pickers, images, the 3D view) are
//! drawn exactly (see `Painter::exactly`).

/// The Noir ramp for a neutral grey: darker and cooler at the bottom, fading
/// back to the grey itself by 0x6a so light greys and text stay as they are.
/// Any other colour is returned unchanged.
#[inline]
pub fn chrome(c: u32) -> u32 {
    let (r, g, b) = ((c >> 16) & 0xff, (c >> 8) & 0xff, c & 0xff);
    if r != g || g != b || r > 0x6a || r == 0 {
        return c;
    }
    // In 1/1024ths: how far toward the plain grey (0 below 0x40, 1 at 0x6a).
    let v = r as i32;
    let s = if v <= 0x40 { 0 } else { (v - 0x40) * 1024 / (0x6a - 0x40) };
    let s = s * s / 1024 * (3 * 1024 - 2 * s) / 1024; // smoothstep
    let k = 1024 - s; // how much Noir
    // Lightness: 62% of the grey at the dark end.
    let l = v * (1024 - k * 38 / 100) / 1024;
    let ch = |m: i32| {
        let x = l * (1024 + k * m / 100) / 1024;
        if x > 255 {
            255
        } else {
            x as u32
        }
    };
    let (r2, g2, b2) = (ch(-14), ch(-6), ch(22));
    // Near the top of the ramp the tint rounds away: keep the grey as it was,
    // so the ramp never maps a grey onto another grey (it is idempotent).
    if r2 == g2 && g2 == b2 {
        return c;
    }
    r2 << 16 | g2 << 8 | b2
}

// Surfaces, from the window base up.
pub const TOPBAR: u32 = 0x0b0d12;
pub const AREA_GAP: u32 = 0x07080c;
pub const HEADER: u32 = 0x141821;
pub const HEADER_TRANSPARENT: u32 = 0x10131b;
pub const REGION: u32 = 0x12151d;
pub const PANEL: u32 = 0x1a1e29;
pub const PANEL_HEADER: u32 = 0x1a1e29;
pub const PANEL_BODY: u32 = 0x151922;
pub const OUTLINER: u32 = 0x10131b;
pub const OUTLINER_ALT: u32 = 0x12161f;
pub const OUTLINER_SEL: u32 = 0x3a1a26;
pub const OUTLINER_ACTIVE: u32 = 0x6b2236;
pub const PROPERTIES: u32 = 0x10131b;
/// The 3D view's backdrop: a cool slate, light enough for grey models.
pub const VIEWPORT: u32 = 0x2a2e38;
pub const TIMELINE: u32 = 0x10131b;
pub const TEXT_EDITOR: u32 = 0x0b0d12;
pub const NODE_BG: u32 = 0x0e1117;
pub const STATUSBAR: u32 = 0x0b0d12;

pub const TEXT: u32 = 0xe9edf3;
pub const TEXT_DIM: u32 = 0x94a3b8;
pub const TEXT_HI: u32 = 0xffffff;

// Controls.
pub const BUTTON: u32 = 0x262c3b;
pub const BUTTON_HOVER: u32 = 0x313849;
pub const BUTTON_DARK: u32 = 0x0e1118;
pub const BUTTON_DARK_HOVER: u32 = 0x1b202b;
pub const MENU_BUTTON: u32 = 0x141821;
/// The SexOS crimson, deepened for filled controls (white text on it).
pub const SELECTED: u32 = 0xc72a4b;
pub const SELECTED_HOVER: u32 = 0xdb3558;
/// The bright accent: focus rings, the playhead, the brand.
pub const ACCENT: u32 = 0xf43f5e;
pub const OUTLINE: u32 = 0x2a3142;
pub const HAIRLINE: u32 = 0x222836;

pub const MENU_BG: u32 = 0x13161f;
pub const MENU_ITEM_HOVER: u32 = 0xc72a4b;
pub const MENU_SEP: u32 = 0x222836;
pub const MENU_RIM: u32 = 0x2a3142;

pub const TAB_ACTIVE: u32 = 0x262c3b;
pub const TAB_INACTIVE: u32 = 0x10131b;

// 3D colours keep Blender's meaning (axes, selection) so its users read them.
pub const AXIS_X: u32 = 0xff3352;
pub const AXIS_Y: u32 = 0x8bdc00;
pub const AXIS_Z: u32 = 0x2890ff;

pub const ACTIVE_OBJECT: u32 = 0xffaa40;
pub const SELECTED_OBJECT: u32 = 0xf15800;
pub const PLAYHEAD: u32 = 0xf43f5e;
pub const KEYFRAME: u32 = 0xe6e6e6;

/// UI metrics at 1x scale (Blender's "widget unit" is 20 px).
pub const UNIT: i32 = 20;
pub const HEADER_H: i32 = 26;
pub const TOPBAR_H: i32 = 34;
pub const STATUSBAR_H: i32 = 24;
/// Space between areas: each area is a rounded card on the window base.
pub const GAP: i32 = 3;
/// Corner radius of an area card.
pub const AREA_RADIUS: i32 = 8;
pub const FONT_PX: u32 = 12;

#[cfg(test)]
mod tests {
    use super::chrome;

    #[test]
    fn chrome_ramp_cools_dark_greys_and_keeps_the_rest() {
        // Blender's panel grey becomes a Noir slate (blue strongest).
        let c = chrome(0x3d3d3d);
        let (r, g, b) = (c >> 16, (c >> 8) & 0xff, c & 0xff);
        assert!(b > g && g > r && b < 0x3d, "{c:06x}");
        // Light greys, black, white and colours are untouched; the ramp is idempotent.
        for c in [0x9a9a9a, 0xe6e6e6, 0xffffff, 0x000000, 0x4772b3, 0xff3352] {
            assert_eq!(chrome(c), c);
        }
        for v in 1..=0x6au32 {
            let c = chrome(v * 0x010101);
            assert_eq!(chrome(c), c, "{v:02x}");
        }
        // Monotonic: a lighter grey never comes out darker.
        let lum = |c: u32| (c >> 16) + ((c >> 8) & 0xff) + (c & 0xff);
        for v in 0x08..0x6au32 {
            assert!(lum(chrome((v + 1) * 0x010101)) >= lum(chrome(v * 0x010101)), "{v:02x}");
        }
    }
}
