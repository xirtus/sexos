// SPDX-License-Identifier: GPL-3.0-only
//! Frosted Candy Lavender renderer for the OLauncher / macOS Spotlight-style
//! App Launcher & Search overlay.
//!
//! Shell drives state via `OP_SPOTLIGHT_QUERY` + `OP_SPOTLIGHT`; Display renders
//! using the shared `sex_pdx::spotlight::Layout` so pointer clicks match drawn pixels.

use sex_pdx::spotlight::{
    self, CATALOG, Category, FOOTER_HINTS, FOOTER_RESULTS, Layout, PLACEHOLDER, RESULT_ROWS, ROW_TEXT,
    Rect, SpotlightState, eval_calc, filter_catalog,
};
use sex_theme::{noir as nr, Mode};
use crate::desk_theme::{current as desk, resolved_accent, resolved_fill_and_ink};

const SHELL_PD: u32 = 3;

/// Compact zero-heap Spotlight icon rasterizer scratch buffer (`36` px, 1 slot, ~11 KiB BSS),
/// keeping `sexdisplay`'s static footprint minimal for 1 GiB memory-pressure gates.
const ICON_CAP: usize = 36;

struct IconScratch {
    cat_id: u16,
    side: usize,
    style: sex_icons::Style,
    valid: bool,
    pixels: [u32; ICON_CAP * ICON_CAP],
    acc: [i32; sex_font::raster::scratch_len(ICON_CAP, ICON_CAP)],
    mask: [u8; ICON_CAP * ICON_CAP],
}

static mut ICON_SCRATCH: IconScratch = IconScratch {
    cat_id: u16::MAX,
    side: 0,
    style: sex_icons::Style::Tile,
    valid: false,
    pixels: [0; ICON_CAP * ICON_CAP],
    acc: [0; sex_font::raster::scratch_len(ICON_CAP, ICON_CAP)],
    mask: [0; ICON_CAP * ICON_CAP],
};

/// Returns the `side x side` non-premultiplied `0xAARRGGBB` SexOS vector
/// brand icon for `CATALOG[cat_idx]`.
#[allow(static_mut_refs)]
fn cached_app_icon(cat_idx: usize, icon_name: &str, side: usize) -> Option<(&'static [u32], usize)> {
    let side = side.min(ICON_CAP);
    if cat_idx >= spotlight::CATALOG_LEN || side == 0 {
        return None;
    }
    let c = unsafe { &mut ICON_SCRATCH };
    if c.cat_id as usize != cat_idx || c.side != side || c.style != sex_icons::style() {
        let ok = sex_icons::find(sex_icons::Kind::App, icon_name).is_some()
            && sex_icons::draw(
                sex_icons::Kind::App,
                icon_name,
                side,
                &sex_icons::Palette::app(icon_name),
                &mut c.acc,
                &mut c.mask[..side * side],
                &mut c.pixels[..side * side],
            );
        c.cat_id = cat_idx as u16;
        c.side = side;
        c.style = sex_icons::style();
        c.valid = ok;
    }
    if c.valid {
        Some((&c.pixels[..side * side], side))
    } else {
        None
    }
}

/// Alpha-composites a `side x side` non-premultiplied `0xAARRGGBB` icon onto `fb`.
fn blit_icon(
    fb: *mut u32,
    w: usize,
    h: usize,
    total: usize,
    bx: usize,
    by: usize,
    side: usize,
    pixels: &[u32],
) {
    for iy in 0..side {
        let y = by + iy;
        if y >= h {
            break;
        }
        let row = iy * side;
        for ix in 0..side {
            let x = bx + ix;
            if x >= w {
                break;
            }
            let px = pixels[row + ix];
            let a = (px >> 24) as u8;
            if a == 0 {
                continue;
            }
            let at = y * w + x;
            if at >= total {
                return;
            }
            let fg = px & 0x00FF_FFFF;
            unsafe {
                let p = fb.add(at);
                if a == 255 {
                    core::ptr::write_volatile(p, fg);
                } else {
                    let under = core::ptr::read_volatile(p);
                    core::ptr::write_volatile(p, super::coverage_blend(fg, under, a));
                }
            }
        }
    }
}

static mut QUERY_WORDS: (u64, u64, u64) = (0, 0, 0);
/// Search result rows from Shell: (title, subtitle, badge) bytes and lengths.
static mut ROW_TEXTS: [[[u8; ROW_TEXT]; 3]; RESULT_ROWS] = [[[0; ROW_TEXT]; 3]; RESULT_ROWS];
static mut ROW_LENS: [[u8; 3]; RESULT_ROWS] = [[0; 3]; RESULT_ROWS];

/// Handle `OP_SPOTLIGHT_ROW` from Shell: one part of one result row's text.
pub fn receive_row(caller: u32, a0: u64, a1: u64, a2: u64) -> bool {
    if caller != SHELL_PD {
        return false;
    }
    let Some((row, field, part, len, bytes)) = spotlight::decode_row_part(a0, a1, a2) else {
        return false;
    };
    unsafe {
        let start = part * 16;
        let end = (start + 16).min(ROW_TEXT);
        ROW_TEXTS[row][field][start..end].copy_from_slice(&bytes[..end - start]);
        ROW_LENS[row][field] = len as u8;
        STATE.open && (STATE.results as usize) > row
    }
}

fn row_text(row: usize, field: usize) -> &'static [u8] {
    unsafe {
        let t = &*core::ptr::addr_of!(ROW_TEXTS[row][field]);
        &t[..(ROW_LENS[row][field] as usize).min(ROW_TEXT)]
    }
}

/// Raycast-style result rows under the best app tiles: badge, title, subtitle.
fn draw_results(fb: *mut u32, w: usize, h: usize, total: usize, l: &Layout, st: &SpotlightState, p: &Palette) {
    let sc = l.scale;
    let s = sc as usize;
    let line_h = super::glyphs::UI_H * s;
    let area = l.results_area();
    fill(fb, w, h, total, (area.0, area.1.saturating_sub(5 * s), area.2, s), p.divider);
    for i in 0..(st.results as usize).min(RESULT_ROWS) {
        let Some(r) = l.result_rect(i) else { break };
        let selected = st.result_sel == Some(i as u8);
        if selected {
            fill_rounded(fb, w, h, total, r, 10 * s, p.tile_sel);
            stroke_rounded(fb, w, h, total, r, 10 * s, 2 * s, p.accent);
        }
        // Rounded badge with the result's kind.
        let bsz = r.3.saturating_sub(12 * s).min(36 * s);
        let bx = r.0 + 10 * s;
        let by = r.1 + r.3.saturating_sub(bsz) / 2;
        fill_rounded(fb, w, h, total, (bx, by, bsz, bsz), 9 * s, if selected { p.pill_active } else { p.pill_bg });
        let badge = row_text(i, 2);
        let bw = super::glyphs::ui_width(badge, sc).unwrap_or(0);
        draw_text(fb, w, h, total, badge, bx + bsz.saturating_sub(bw) / 2, by + bsz.saturating_sub(line_h) / 2,
            if selected { p.on_active } else { p.ink }, sc, bsz);
        // Title over a dimmer subtitle.
        let tx = bx + bsz + 12 * s;
        let tw = (r.0 + r.2).saturating_sub(tx + 10 * s);
        let two = 2 * line_h + 2 * s;
        let ty = r.1 + r.3.saturating_sub(two) / 2;
        draw_text(fb, w, h, total, row_text(i, 0), tx, ty, p.ink, sc, tw);
        draw_body_text(fb, w, h, total, row_text(i, 1), tx, ty + line_h + 2 * s, p.subtext, sc, tw);
    }
}
static mut STATE: SpotlightState = SpotlightState::closed();

/// Handle `OP_SPOTLIGHT_QUERY` from Shell (24 ASCII query bytes).
pub fn receive_query(caller: u32, q0: u64, q1: u64, q2: u64) -> bool {
    if caller != SHELL_PD {
        return false;
    }
    unsafe {
        if QUERY_WORDS == (q0, q1, q2) {
            return false;
        }
        QUERY_WORDS = (q0, q1, q2);
        STATE.open
    }
}

/// Handle `OP_SPOTLIGHT` from Shell. Returns true when display needs redraw.
pub fn receive(caller: u32, w0: u64) -> bool {
    if caller != SHELL_PD {
        return false;
    }
    let (q0, q1, q2) = unsafe { QUERY_WORDS };
    let Some(next) = SpotlightState::decode(w0, q0, q1, q2) else {
        return false;
    };
    unsafe {
        if STATE == next {
            return false;
        }
        STATE = next;
    }
    static mut BUDGET: u32 = 32;
    unsafe {
        if BUDGET > 0 {
            BUDGET -= 1;
            if next.open {
                sex_pdx::serial_record!(
                    "[display.spotlight] open=1 cat={} sel={} qlen={}",
                    next.category as u8,
                    next.selected,
                    next.query.len()
                );
            } else {
                sex_pdx::serial_record!("[display.spotlight] open=0");
            }
        }
    }
    true
}

/// Panel rectangle for `frost::glass_panels`.
pub fn glass_rect(w: usize, h: usize, bar: usize, scale: u32) -> Option<Rect> {
    let st = unsafe { STATE };
    if !st.open {
        return None;
    }
    Layout::new(w, h, bar, scale).map(|l| l.panel)
}

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    rim: u32,
    specular: u32,
    input_bg: u32,
    tile_bg: u32,
    tile_sel: u32,
    tile_hover: u32,
    pill_bg: u32,
    pill_active: u32,
    on_active: u32,
    divider: u32,
    ink: u32,
    subtext: u32,
    accent: u32,
}

fn palette() -> Palette {
    let d = desk();
    let accent = resolved_accent();
    let (pill_active, on_active) = resolved_fill_and_ink();
    match d.mode {
        Mode::HighContrast => Palette {
            bg: d.menu,
            rim: d.menu_rim,
            specular: d.menu_rim,
            input_bg: d.menu,
            tile_bg: d.menu_button,
            tile_sel: d.menu_picked,
            tile_hover: d.menu_picked,
            pill_bg: d.menu_button,
            pill_active,
            on_active,
            divider: d.menu_rim,
            ink: d.menu_ink,
            subtext: d.menu_soft,
            accent,
        },
        Mode::Dark => Palette {
            bg: nr::DARK_MENU_BG & 0x00FF_FFFF,
            rim: nr::DARK_MENU_RIM & 0x00FF_FFFF,
            specular: nr::DARK_SPECULAR & 0x00FF_FFFF,
            input_bg: nr::DARK_SPOTLIGHT_INPUT & 0x00FF_FFFF,
            tile_bg: nr::DARK_SPOTLIGHT_TILE & 0x00FF_FFFF,
            tile_sel: nr::DARK_SPOTLIGHT_SELECTED & 0x00FF_FFFF,
            tile_hover: nr::DARK_MENU_HOVER & 0x00FF_FFFF,
            pill_bg: nr::DARK_SPOTLIGHT_PILL & 0x00FF_FFFF,
            pill_active,
            on_active,
            divider: nr::DARK_MENU_DIVIDER & 0x00FF_FFFF,
            ink: nr::DARK_TEXT & 0x00FF_FFFF,
            subtext: nr::DARK_MENU_SUBTEXT & 0x00FF_FFFF,
            accent,
        },
        Mode::Light => Palette {
            bg: nr::LIGHT_MENU_BG & 0x00FF_FFFF,
            rim: nr::LIGHT_MENU_RIM & 0x00FF_FFFF,
            specular: nr::LIGHT_SPECULAR & 0x00FF_FFFF,
            input_bg: nr::LIGHT_SPOTLIGHT_INPUT & 0x00FF_FFFF,
            tile_bg: nr::LIGHT_SPOTLIGHT_TILE & 0x00FF_FFFF,
            tile_sel: nr::LIGHT_SPOTLIGHT_SELECTED & 0x00FF_FFFF,
            tile_hover: nr::LIGHT_MENU_HOVER & 0x00FF_FFFF,
            pill_bg: nr::LIGHT_SPOTLIGHT_PILL & 0x00FF_FFFF,
            pill_active,
            on_active,
            divider: nr::LIGHT_MENU_DIVIDER & 0x00FF_FFFF,
            ink: nr::LIGHT_TEXT & 0x00FF_FFFF,
            subtext: nr::LIGHT_MENU_SUBTEXT & 0x00FF_FFFF,
            accent,
        },
    }
}

#[inline]
fn put_px(fb: *mut u32, w: usize, h: usize, total: usize, x: usize, y: usize, c: u32) {
    if x < w && y < h {
        let i = y * w + x;
        if i < total {
            unsafe { core::ptr::write_volatile(fb.add(i), c); }
        }
    }
}

fn fill(fb: *mut u32, w: usize, h: usize, total: usize, r: Rect, c: u32) {
    for y in r.1..(r.1 + r.3).min(h) {
        for x in r.0..(r.0 + r.2).min(w) {
            put_px(fb, w, h, total, x, y, c);
        }
    }
}

/// Fills a rounded rectangle with corner radius `rad` (clipped cleanly to `fb`).
fn fill_rounded(fb: *mut u32, w: usize, h: usize, total: usize, r: Rect, rad: usize, c: u32) {
    let rad = rad.min(r.2 / 2).min(r.3 / 2);
    let r2 = (rad * rad) as isize;
    for dy in 0..r.3 {
        let y = r.1 + dy;
        if y >= h {
            break;
        }
        let cy = if dy < rad {
            rad - dy
        } else if dy + rad >= r.3 {
            dy + rad + 1 - r.3
        } else {
            0
        };
        for dx in 0..r.2 {
            let x = r.0 + dx;
            if x >= w {
                break;
            }
            if cy > 0 {
                let cx = if dx < rad {
                    rad - dx
                } else if dx + rad >= r.2 {
                    dx + rad + 1 - r.2
                } else {
                    0
                };
                if cx > 0 && (cx * cx + cy * cy) as isize > r2 {
                    continue;
                }
            }
            put_px(fb, w, h, total, x, y, c);
        }
    }
}

/// Draws a 1-scaled-pixel rounded border around `r`.
fn stroke_rounded(fb: *mut u32, w: usize, h: usize, total: usize, r: Rect, rad: usize, thick: usize, c: u32) {
    let rad = rad.min(r.2 / 2).min(r.3 / 2);
    let outer_r2 = (rad * rad) as isize;
    let inner_rad = rad.saturating_sub(thick);
    let inner_r2 = (inner_rad * inner_rad) as isize;
    for dy in 0..r.3 {
        let y = r.1 + dy;
        if y >= h {
            break;
        }
        let in_y_band = dy < thick || dy + thick >= r.3;
        let cy = if dy < rad {
            rad - dy
        } else if dy + rad >= r.3 {
            dy + rad + 1 - r.3
        } else {
            0
        };
        for dx in 0..r.2 {
            let x = r.0 + dx;
            if x >= w {
                break;
            }
            let in_x_band = dx < thick || dx + thick >= r.2;
            let cx = if dx < rad {
                rad - dx
            } else if dx + rad >= r.2 {
                dx + rad + 1 - r.2
            } else {
                0
            };
            if cx > 0 && cy > 0 {
                let d2 = (cx * cx + cy * cy) as isize;
                if d2 <= outer_r2 && d2 >= inner_r2 {
                    put_px(fb, w, h, total, x, y, c);
                }
            } else if in_x_band || in_y_band {
                put_px(fb, w, h, total, x, y, c);
            }
        }
    }
}

fn tint_glass(fb: *mut u32, w: usize, h: usize, total: usize, r: Rect, tint: u32, alpha: u8) {
    for y in r.1..(r.1 + r.3).min(h) {
        for x in r.0..(r.0 + r.2).min(w) {
            let i = y * w + x;
            if i < total {
                unsafe {
                    let p = fb.add(i);
                    let under = core::ptr::read_volatile(p);
                    core::ptr::write_volatile(p, crate::chrome_candy::mix_u8(under, tint, alpha));
                }
            }
        }
    }
}

fn draw_text_weight(fb: *mut u32, w: usize, h: usize, total: usize, t: &[u8], x0: usize, y0: usize, ink: u32, scale: u32, max_w: usize, body: bool) {
    let width = if body {
        super::glyphs::ui_body_width(t, scale)
    } else {
        super::glyphs::ui_width(t, scale)
    }.unwrap_or(0).min(max_w);
    let lh = super::glyphs::UI_H * scale as usize;
    for y in y0..(y0 + lh).min(h) {
        for x in x0..(x0 + width).min(w) {
            let at = y * w + x;
            if at >= total {
                return;
            }
            let cov = if body {
                super::glyphs::ui_body_coverage(t, (x - x0) as i32, y - y0, scale)
            } else {
                super::glyphs::ui_coverage(t, (x - x0) as i32, y - y0, scale)
            };
            let Some(alpha) = cov else {
                break;
            };
            if alpha == 0 {
                continue;
            }
            unsafe {
                let p = fb.add(at);
                core::ptr::write_volatile(p, super::coverage_blend(ink, core::ptr::read_volatile(p), alpha));
            }
        }
    }
}

fn draw_text(fb: *mut u32, w: usize, h: usize, total: usize, t: &[u8], x0: usize, y0: usize, ink: u32, scale: u32, max_w: usize) {
    draw_text_weight(fb, w, h, total, t, x0, y0, ink, scale, max_w, false);
}

fn draw_body_text(fb: *mut u32, w: usize, h: usize, total: usize, t: &[u8], x0: usize, y0: usize, ink: u32, scale: u32, max_w: usize) {
    draw_text_weight(fb, w, h, total, t, x0, y0, ink, scale, max_w, true);
}

/// Draws a crisp magnifying glass icon centered vertically inside the search bar.
fn draw_search_icon(fb: *mut u32, w: usize, h: usize, total: usize, cx: usize, cy: usize, s: usize, color: u32) {
    let r = (6 * s) as isize;
    let r_out = r * r;
    let r_in = (r - (2 * s) as isize).max(1);
    let r_in2 = r_in * r_in;
    for dy in -r..=r {
        for dx in -r..=r {
            let d2 = dx * dx + dy * dy;
            if d2 <= r_out && d2 >= r_in2 {
                let px = (cx as isize + dx).max(0) as usize;
                let py = (cy as isize + dy).max(0) as usize;
                put_px(fb, w, h, total, px, py, color);
            }
        }
    }
    // Diagonal handle down-right
    let start = (4 * s) as usize;
    let end = (9 * s) as usize;
    for d in start..=end {
        for t in 0..=(s) {
            put_px(fb, w, h, total, cx + d + t, cy + d, color);
            put_px(fb, w, h, total, cx + d, cy + d + t, color);
        }
    }
}

/// Renders the centered Frosted Candy Lavender Spotlight Launcher overlay.
pub fn draw(fb: *mut u32, w: usize, h: usize, total: usize, scale: u32, bar: usize) {
    let st = unsafe { STATE };
    if !st.open {
        return;
    }
    let Some(l) = Layout::new(w, h, bar, scale) else {
        return;
    };
    let sc = l.scale;
    let s = sc as usize;
    let p = palette();
    let inner = crate::frost::inside(l.panel, s);

    // 1. Frosted macOS Noir obsidian glass backdrop + specular top highlight + dark rim.
    crate::frost::glass_or(fb, w, h, total, crate::frost::Panel::Spotlight, inner, sc, bar, p.bg);
    if desk().mode != Mode::HighContrast {
        tint_glass(fb, w, h, total, inner, p.bg, if desk().mode == Mode::Dark { 104 } else { 84 });
        tint_glass(fb, w, h, total, (inner.0, inner.1, inner.2, s), p.specular, if desk().mode == Mode::Dark { 34 } else { 80 });
    }
    crate::frost::rim(fb, w, h, total, l.panel, s, p.rim);

    let line_h = super::glyphs::UI_H * s;

    // 2. Top Search Input bar with magnifying glass icon, live text, caret, and inline calculator pill.
    let sb = l.search_box;
    fill_rounded(fb, w, h, total, sb, 10 * s, p.input_bg);
    stroke_rounded(fb, w, h, total, sb, 10 * s, s, p.accent);

    draw_search_icon(fb, w, h, total, sb.0 + 20 * s, sb.1 + sb.3 / 2 - s, s, p.accent);

    let calc = eval_calc(st.query.as_str());
    let quick_cmd = if calc.is_none() {
        sex_pdx::meta_hub::parse_quick_command(st.query.as_str())
    } else {
        None
    };
    let mut calc_pill_w = 0usize;
    if let Some(res) = calc {
        let rb = res.as_str().as_bytes();
        let tw = super::glyphs::ui_width(rb, sc).unwrap_or(0);
        let pw = tw + 20 * s;
        let ph = sb.3.saturating_sub(14 * s);
        let px = sb.0 + sb.2.saturating_sub(pw + 8 * s);
        let py = sb.1 + (sb.3.saturating_sub(ph)) / 2;
        fill_rounded(fb, w, h, total, (px, py, pw, ph), 8 * s, p.pill_active);
        let ty = py + ph.saturating_sub(line_h) / 2;
        draw_text(fb, w, h, total, rb, px + 10 * s, ty, p.on_active, sc, tw);
        calc_pill_w = pw + 16 * s;
    } else if let Some(cmd) = quick_cmd {
        let mut qbuf = [0u8; 48];
        qbuf[0] = b'>';
        qbuf[1] = b' ';
        let mut tbuf = [0u8; 48];
        let tlen = sex_pdx::meta_hub::format_quick_command(cmd, &mut tbuf).min(46);
        qbuf[2..2 + tlen].copy_from_slice(&tbuf[..tlen]);
        let rb = &qbuf[..2 + tlen];
        let tw = super::glyphs::ui_width(rb, sc).unwrap_or(0);
        let pw = (tw + 20 * s).min(sb.2 / 2);
        let ph = sb.3.saturating_sub(14 * s);
        let px = sb.0 + sb.2.saturating_sub(pw + 8 * s);
        let py = sb.1 + (sb.3.saturating_sub(ph)) / 2;
        fill_rounded(fb, w, h, total, (px, py, pw, ph), 8 * s, p.pill_active);
        let ty = py + ph.saturating_sub(line_h) / 2;
        draw_text(fb, w, h, total, rb, px + 10 * s, ty, p.on_active, sc, pw.saturating_sub(16 * s));
        calc_pill_w = pw + 16 * s;
    }

    let text_x = sb.0 + 40 * s;
    let text_y = sb.1 + sb.3.saturating_sub(line_h) / 2;
    let text_max_w = sb.2.saturating_sub(50 * s + calc_pill_w);
    if st.query.is_empty() {
        draw_body_text(fb, w, h, total, PLACEHOLDER.as_bytes(), text_x, text_y, p.subtext, sc, text_max_w);
    } else {
        let qb = st.query.as_bytes();
        draw_body_text(fb, w, h, total, qb, text_x, text_y, p.ink, sc, text_max_w);
        let qw = super::glyphs::ui_body_width(qb, sc).unwrap_or(0).min(text_max_w);
        // Crisp accent text caret
        fill(fb, w, h, total, (text_x + qw + 2 * s, text_y, 2 * s, line_h), p.accent);
    }

    // 3. Category Filter Pills: All | Apps | Media | AI & Dev | System
    for (i, &cat) in Category::ALL.iter().enumerate() {
        let r = l.category_pills[i];
        if r.2 == 0 {
            continue;
        }
        let active = st.category == cat;
        let hovered = st.hover_cat == Some(i as u8);
        let bg = if active {
            p.pill_active
        } else if hovered {
            p.tile_hover
        } else {
            p.pill_bg
        };
        fill_rounded(fb, w, h, total, r, 10 * s, bg);
        if !active {
            stroke_rounded(fb, w, h, total, r, 10 * s, s, p.divider);
        }
        let lbl = cat.label().as_bytes();
        let tw = super::glyphs::ui_width(lbl, sc).unwrap_or(0);
        let tx = r.0 + r.2.saturating_sub(tw) / 2;
        let ty = r.1 + r.3.saturating_sub(line_h) / 2;
        let ink = if active { p.on_active } else { p.ink };
        draw_text(fb, w, h, total, lbl, tx, ty, ink, sc, r.2.saturating_sub(4 * s));
    }

    // 4. App Icon Grid (5 columns x 4 rows)
    let (order, count) = filter_catalog(st.category, st.query.as_str());
    let cap = if st.results > 0 { spotlight::GRID_COLS } else { spotlight::GRID_COLS * spotlight::GRID_ROWS };
    let shown = count.min(cap);
    if st.results > 0 {
        draw_results(fb, w, h, total, &l, &st, &p);
    }
    if shown == 0 && st.results > 0 {
        // Only result rows match: they have the whole list.
    } else if shown == 0 {
        let msg: &[u8] = if calc.is_some() {
            b"Calculator result ready above"
        } else if quick_cmd.is_some() {
            b"Press Enter to apply quick control"
        } else if !st.query.as_str().trim().is_empty() {
            b"Press Enter to run program directly"
        } else {
            b"No matching apps found"
        };
        let tw = super::glyphs::ui_body_width(msg, sc).unwrap_or(0);
        let tx = l.grid_area.0 + l.grid_area.2.saturating_sub(tw) / 2;
        let ty = l.grid_area.1 + l.grid_area.3.saturating_sub(line_h) / 2;
        draw_body_text(fb, w, h, total, msg, tx, ty, p.subtext, sc, l.grid_area.2);
    } else {
        let sel_idx = if st.result_sel.is_some() { usize::MAX } else { (st.selected as usize).min(shown - 1) };
        for i in 0..shown {
            let Some(tr) = l.tile_rect(i) else { break };
            let cat_idx = order[i];
            let app = &CATALOG[cat_idx];
            let is_sel = i == sel_idx;
            let is_hov = st.hover_tile == Some(i as u8);

            // Tile card background + soft lavender highlight on selected/hovered tile
            let tile_bg = if is_sel {
                p.tile_sel
            } else if is_hov {
                p.tile_hover
            } else {
                p.tile_bg
            };
            fill_rounded(fb, w, h, total, tr, 12 * s, tile_bg);
            if is_sel {
                stroke_rounded(fb, w, h, total, tr, 12 * s, 2 * s, p.accent);
            } else if is_hov {
                stroke_rounded(fb, w, h, total, tr, 12 * s, s, p.rim);
            } else {
                stroke_rounded(fb, w, h, total, tr, 12 * s, s, p.divider);
            }

            // Real SexOS vector brand icon (48x48 logical px, cached per catalog index & size)
            let icon_gap = 8 * s;
            let badge_sz = (48 * s)
                .min(tr.2.saturating_sub(16 * s))
                .min(tr.3.saturating_sub(line_h + icon_gap + 12 * s));
            let content_h = badge_sz + icon_gap + line_h;
            let bx = tr.0 + tr.2.saturating_sub(badge_sz) / 2;
            let by = tr.1 + tr.3.saturating_sub(content_h) / 2;

            if let Some((pixels, side)) = cached_app_icon(cat_idx, app.icon, badge_sz) {
                let ix = bx + badge_sz.saturating_sub(side) / 2;
                let iy = by + badge_sz.saturating_sub(side) / 2;
                blit_icon(fb, w, h, total, ix, iy, side, pixels);
            } else {
                // Fallback rounded Candy badge + white monogram if sex_icons::find returned None.
                let badge_rect = (bx, by, badge_sz, badge_sz);
                fill_rounded(fb, w, h, total, badge_rect, 12 * s, app.badge_rgb);
                if desk().mode != Mode::HighContrast && badge_sz > 10 * s {
                    tint_glass(fb, w, h, total, (bx + 4 * s, by + 2 * s, badge_sz.saturating_sub(8 * s), 3 * s), 0x00FF_FFFF, 70);
                }
                let mono = app.monogram.as_bytes();
                let mono_sc = (sc * 2).min(3);
                let mw = super::glyphs::ui_width(mono, mono_sc).unwrap_or(0);
                let mh = super::glyphs::UI_H * mono_sc as usize;
                let mx = bx + badge_sz.saturating_sub(mw) / 2;
                let my = by + badge_sz.saturating_sub(mh) / 2;
                draw_text(fb, w, h, total, mono, mx, my, 0x00FF_FFFF, mono_sc, badge_sz);
            }

            // Crisp app label centered beneath the icon
            let name = app.name.as_bytes();
            let nw = super::glyphs::ui_width(name, sc).unwrap_or(0);
            let max_nw = tr.2.saturating_sub(8 * s);
            let nx = tr.0 + tr.2.saturating_sub(nw.min(max_nw)) / 2;
            let ny = by + badge_sz + icon_gap;
            draw_text(fb, w, h, total, name, nx, ny, p.ink, sc, max_nw);
        }
    }

    // 5. Footer Shortcut Bar: "Arrows Select   Enter Open   Tab Filter   Esc Close"
    let ft = l.footer;
    fill(fb, w, h, total, (ft.0, ft.1, ft.2, s), p.divider);
    let hints = if st.results > 0 { FOOTER_RESULTS.as_bytes() } else { FOOTER_HINTS.as_bytes() };
    let hw = super::glyphs::ui_body_width(hints, sc).unwrap_or(0);
    let hx = ft.0 + ft.2.saturating_sub(hw.min(ft.2)) / 2;
    let hy = ft.1 + ft.3.saturating_sub(line_h) / 2;
    draw_body_text(fb, w, h, total, hints, hx, hy, p.subtext, sc, ft.2);
}

// ── Notification Center (Super+N, bell chip) ───────────────────────────────
use sex_pdx::spotlight::notify_center as nc;

static mut CENTER: nc::State = nc::State::CLOSED;
static mut CARD_TEXTS: [[[u8; ROW_TEXT]; 3]; nc::ROWS] = [[[0; ROW_TEXT]; 3]; nc::ROWS];
static mut CARD_LENS: [[u8; 3]; nc::ROWS] = [[0; 3]; nc::ROWS];

/// Handle `OP_NOTIFY_CENTER` from Shell.
pub fn receive_center(caller: u32, w: u64) -> bool {
    if caller != SHELL_PD {
        return false;
    }
    let Some(next) = nc::State::decode(w) else { return false };
    unsafe {
        if CENTER == next {
            return false;
        }
        CENTER = next;
    }
    sex_pdx::serial_record!("[display.notify_center] open={} count={} sel={} total={}", next.open as u8, next.count, next.selected, next.total);
    true
}

/// Handle `OP_NOTIFY_CENTER_ROW` from Shell: one part of one card's text.
pub fn receive_card(caller: u32, a0: u64, a1: u64, a2: u64) -> bool {
    if caller != SHELL_PD {
        return false;
    }
    let Some((row, field, part, len, bytes)) = spotlight::decode_row_part(a0, a1, a2) else { return false };
    unsafe {
        let start = part * 16;
        let end = (start + 16).min(ROW_TEXT);
        CARD_TEXTS[row][field][start..end].copy_from_slice(&bytes[..end - start]);
        CARD_LENS[row][field] = len as u8;
        CENTER.open && (CENTER.count as usize) > row
    }
}

fn card_text(row: usize, field: usize) -> &'static [u8] {
    unsafe {
        let t = &*core::ptr::addr_of!(CARD_TEXTS[row][field]);
        &t[..(CARD_LENS[row][field] as usize).min(ROW_TEXT)]
    }
}

/// Frosted panel rectangle while the Notification Center is open.
pub fn center_glass_rect(w: usize, h: usize, bar: usize, scale: u32) -> Option<Rect> {
    if !unsafe { CENTER.open } {
        return None;
    }
    nc::Layout::new(w, h, bar, scale).map(|l| l.panel)
}

/// Notification cards in the same frosted Noir style as Spotlight and the Control Hub.
pub fn draw_center(fb: *mut u32, w: usize, h: usize, total: usize, scale: u32, bar: usize) {
    let st = unsafe { CENTER };
    if !st.open {
        return;
    }
    let Some(l) = nc::Layout::new(w, h, bar, scale) else { return };
    let sc = l.scale;
    let s = sc as usize;
    let p = palette();
    let line_h = super::glyphs::UI_H * s;
    let inner = crate::frost::inside(l.panel, s);
    crate::frost::glass_or(fb, w, h, total, crate::frost::Panel::Spotlight, inner, sc, bar, p.bg);
    if desk().mode != Mode::HighContrast {
        tint_glass(fb, w, h, total, inner, p.bg, if desk().mode == Mode::Dark { 104 } else { 84 });
        tint_glass(fb, w, h, total, (inner.0, inner.1, inner.2, s), p.specular, if desk().mode == Mode::Dark { 34 } else { 80 });
    }
    crate::frost::rim(fb, w, h, total, l.panel, s, p.rim);

    // Header: title and a count pill.
    let hd = l.header;
    let ty = hd.1 + hd.3.saturating_sub(line_h) / 2;
    draw_text(fb, w, h, total, nc::TITLE.as_bytes(), hd.0 + 4 * s, ty, p.ink, sc, hd.2 / 2);
    if st.total > 0 {
        let mut buf = [0u8; 8];
        let mut n = 0;
        let mut v = st.total;
        let mut digits = [0u8; 5];
        let mut dn = 0;
        loop { digits[dn] = b'0' + (v % 10) as u8; dn += 1; v /= 10; if v == 0 { break; } }
        while dn > 0 { dn -= 1; buf[n] = digits[dn]; n += 1; }
        let tw = super::glyphs::ui_width(&buf[..n], sc).unwrap_or(0);
        let pw = tw + 16 * s;
        let ph = line_h + 8 * s;
        let px = hd.0 + hd.2.saturating_sub(pw);
        let py = hd.1 + hd.3.saturating_sub(ph) / 2;
        fill_rounded(fb, w, h, total, (px, py, pw, ph), ph / 2, p.pill_active);
        draw_text(fb, w, h, total, &buf[..n], px + 8 * s, py + 4 * s, p.on_active, sc, tw + 2 * s);
    }
    fill(fb, w, h, total, (hd.0, hd.1 + hd.3 - s, hd.2, s), p.divider);

    if st.count == 0 {
        let msg = nc::EMPTY.as_bytes();
        let mw = super::glyphs::ui_body_width(msg, sc).unwrap_or(0);
        let area_top = l.rows[0].1;
        let area_h = l.footer.1.saturating_sub(area_top);
        draw_body_text(fb, w, h, total, msg, hd.0 + hd.2.saturating_sub(mw) / 2, area_top + area_h.saturating_sub(line_h) / 2, p.subtext, sc, hd.2);
    }
    for i in 0..(st.count as usize).min(nc::ROWS) {
        let r = l.rows[i];
        let selected = i == st.selected as usize;
        fill_rounded(fb, w, h, total, r, 12 * s, if selected { p.tile_sel } else { p.tile_bg });
        stroke_rounded(fb, w, h, total, r, 12 * s, if selected { 2 * s } else { s }, if selected { p.accent } else { p.divider });
        let bsz = (36 * s).min(r.3.saturating_sub(16 * s));
        let bx = r.0 + 12 * s;
        let by = r.1 + r.3.saturating_sub(bsz) / 2;
        fill_rounded(fb, w, h, total, (bx, by, bsz, bsz), bsz / 2, p.pill_active);
        let badge = card_text(i, 2);
        let bw = super::glyphs::ui_width(badge, sc).unwrap_or(0);
        draw_text(fb, w, h, total, badge, bx + bsz.saturating_sub(bw) / 2, by + bsz.saturating_sub(line_h) / 2, p.on_active, sc, bsz);
        let tx = bx + bsz + 12 * s;
        let tw = (r.0 + r.2).saturating_sub(tx + 12 * s);
        let two = 2 * line_h + 4 * s;
        let ty = r.1 + r.3.saturating_sub(two) / 2;
        draw_text(fb, w, h, total, card_text(i, 0), tx, ty, p.ink, sc, tw);
        draw_body_text(fb, w, h, total, card_text(i, 1), tx, ty + line_h + 4 * s, p.subtext, sc, tw);
    }

    let ft = l.footer;
    fill(fb, w, h, total, (ft.0, ft.1, ft.2, s), p.divider);
    let hints = nc::FOOTER.as_bytes();
    let hw = super::glyphs::ui_body_width(hints, sc).unwrap_or(0);
    draw_body_text(fb, w, h, total, hints, ft.0 + ft.2.saturating_sub(hw.min(ft.2)) / 2, ft.1 + ft.3.saturating_sub(line_h) / 2, p.subtext, sc, ft.2);
}
