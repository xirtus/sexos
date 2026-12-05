// SPDX-License-Identifier: GPL-3.0-only
//! SilkBar's top-bar menu pills (File, Edit, View, Window) are fixed widths shared
//! by Shell hit-testing and Display drawing. Measure each title in the font Display
//! draws it with (Geist SemiBold, 13 px per scale) so no title is cut at its pill
//! edge, as "Window" was when the pill was 48 px and the title 51 px.
#![allow(dead_code)]

#[path = "../../sex-pdx/src/silkbar_menus.rs"]
mod silkbar_menus;

use sex_font::{Font, GEIST_SANS_SEMIBOLD};
use silkbar_menus::{top_bar_menu_rects, TOP_BAR_MENU_W};

/// `sex_pdx::desktop_style::chrome::UI_FONT`.
const UI_FONT: u32 = 13;

/// Pen advance of `text`, kerned, rounded up to whole pixels (Display's `ui_width`).
fn ui_width(font: &Font, text: &str, scale: u32) -> usize {
    let size = UI_FONT * 64 * scale;
    let (mut pen, mut prev) = (0, None);
    for c in text.chars() {
        let g = font.glyph(c as u32).expect("Geist has the glyph");
        if let Some(p) = prev {
            pen += font.kerning(p, g, size);
        }
        pen += font.advance(g, size);
        prev = Some(g);
    }
    ((pen + 255) >> 8) as usize
}

#[test]
fn every_top_bar_menu_title_fits_its_pill_with_room_each_side() {
    let font = Font::new(GEIST_SANS_SEMIBOLD).unwrap();
    for scale in 1..=3u32 {
        let s = scale as usize;
        let rects = top_bar_menu_rects(28 * s, scale, 128 * s, 583 * s);
        for (i, &(trig, w1)) in TOP_BAR_MENU_W.iter().enumerate() {
            let text_w = ui_width(&font, trig.label(), scale);
            let pill_w = rects[i].1 .2;
            assert_eq!(pill_w, w1 * s, "{:?} pill at scale {}", trig, s);
            assert!(
                pill_w >= text_w + 6 * s,
                "{:?} title is {} px but its pill is {} px at scale {}",
                trig, text_w, pill_w, s
            );
        }
    }
}
