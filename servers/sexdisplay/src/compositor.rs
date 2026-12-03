// SPDX-License-Identifier: GPL-3.0-only
//! Compositor blending, overlay passes, HUD, and SIMD-accelerated drawing helpers
//! extracted from `main.rs`.

use sex_pdx::serial_println;

use crate::{
    chrome_candy, desk_theme, dreamspell_cross, frost, glass, glyphs, noir_spaces, pacing, scene,
    simd_blit,
    surface_lifecycle::MAX_SURFACES,
    ATLAS_CARD_BORDER_COLOR, ATLAS_CARD_BORDER_PX, ATLAS_CARD_MAX_CARDS,
    ATLAS_PHASE_C_RENDER_STUB_PROOF_ENABLED, ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_ENABLED,
    ATLAS_PREVIEW_ACTIVE_COLOR, ATLAS_PREVIEW_INNER_MARGIN, ATLAS_PREVIEW_MAX_PREVIEWS,
    ATLAS_PREVIEW_VISIBLE_COLOR, CURSOR_SURFACE_ID, FRAME_METER, LAUNCHER_PANEL_SURFACE_ID,
    SCREENSHOT_UI, SILKBAR_ANIM, TRAY_LABEL, TRAY_STATUS, TRAY_VIEW, WINDOW_SWITCHER,
    composite_pixel_selected, coverage_blend, sample_bar_blur_bg_xrgb, scalar_glyph,
    switcher_title, ui_label_at_scaled,
};

// ── Blending & Glass Helpers ─────────────────────────────────────────────────

/// Alpha-blend an XRGB foreground over an XRGB background.
/// alpha=0 -> bg, alpha=255 -> fg. Result is opaque XRGB.
/// Uses integer arithmetic only; no framebuffer read.
#[inline]
pub fn alpha_blend_xrgb_over_xrgb(fg: u32, bg: u32, alpha: u8) -> u32 {
    if alpha == 0 { return bg; }
    if alpha == 255 { return fg; }
    let a = alpha as u32;
    let inv = 255 - a;
    let fr = (fg & 0xFF) as u32;
    let fg_ = ((fg >> 8) & 0xFF) as u32;
    let fb = ((fg >> 16) & 0xFF) as u32;
    let br = (bg & 0xFF) as u32;
    let bg_ = ((bg >> 8) & 0xFF) as u32;
    let bb = ((bg >> 16) & 0xFF) as u32;
    let r = (fr * a + br * inv) / 255;
    let g = (fg_ * a + bg_ * inv) / 255;
    let b = (fb * a + bb * inv) / 255;
    0xFF000000 | (b << 16) | (g << 8) | r
}

/// Alpha-blend a glass fg over the desktop background gradient.
/// Uses scene height; alpha controls translucency.
#[inline]
pub fn glass_over_bg(fg: u32, x: usize, y: usize, alpha: u8, scene: &scene::SceneSnapshot) -> u32 {
    let fb_w = scene.width as u32;
    let fb_h = scene.height as u32;
    if fb_h == 0 { return fg; }
    let bg = sample_bar_blur_bg_xrgb(x as u32, y as u32, fb_w, fb_h, scene);
    alpha_blend_xrgb_over_xrgb(fg, bg, alpha)
}

/// Linear edge glow alpha: distance 0 -> max_alpha, distance >= spread -> 0.
#[inline]
pub fn glow_edge_alpha(dist: u32, spread: u32, max_alpha: u8) -> u8 {
    if spread == 0 || dist >= spread { return 0; }
    (max_alpha as u32 * (spread - dist) / spread) as u8
}

/// Blend a premultiplied ARGB8888 source rectangle over `fb` using SIMD.
///
/// # Safety
/// `fb` must be valid for `total` pixels; `src` must have at least `h * src_pitch` pixels.
#[allow(dead_code)]
pub unsafe fn src_over_premul_rect(
    fb: *mut u32,
    fb_w: usize,
    fb_h: usize,
    total: usize,
    dst_x: usize,
    dst_y: usize,
    src: *const u32,
    src_pitch: usize,
    w: usize,
    h: usize,
) {
    let x1 = dst_x.saturating_add(w).min(fb_w);
    let y1 = dst_y.saturating_add(h).min(fb_h);
    if dst_x >= x1 || dst_y >= y1 {
        return;
    }
    let copy_w = x1 - dst_x;
    for row in 0..(y1 - dst_y) {
        let base = (dst_y + row) * fb_w + dst_x;
        if base + copy_w > total {
            break;
        }
        let d = core::slice::from_raw_parts_mut(fb.add(base), copy_w);
        let s = core::slice::from_raw_parts(src.add(row * src_pitch), copy_w);
        simd_blit::src_over_premul_span(d, s);
    }
}

/// Blend a 1x-scaled published bitmap row into `out` via SIMD straight-alpha blending,
/// falling back to scalar `PublishedStores::blend_row` for scaled bitmaps.
#[allow(dead_code)]
pub fn blend_bitmap_row<const N: usize>(
    bitmaps: &crate::bitmap_stores::PublishedStores<N>,
    owner: u32,
    sid: u64,
    view: crate::bitmap_transaction::Viewport,
    x0: usize,
    y: usize,
    out: &mut [u32],
) {
    if let Some((off, src)) = bitmaps.row_span_1x(owner, sid, view, x0, y, out.len()) {
        simd_blit::blend_straight_over_xrgb_span(&mut out[off..off + src.len()], src);
    } else {
        bitmaps.blend_row(owner, sid, view, x0, y, out);
    }
}

/// SIMD-backed subtle dimming (8–12%) for one horizontal pixel row of an
/// inactive window via `chrome_candy::dim_inactive_row` (`simd_blit::mix_uniform_span`).
#[inline]
#[allow(dead_code)]
pub fn dim_inactive_row(row: &mut [u32], mode_id: u8) {
    chrome_candy::dim_inactive_row(row, mode_id);
}

/// Applies SIMD-backed subtle inactive-window dimming (8–12%) across a clipped
/// framebuffer rectangle so unfocused windows visually recede without hurting readability.
///
/// # Safety
/// `fb` must be valid for `total` pixels (`fb_w * fb_h <= total` or clipped to `total`).
#[allow(dead_code)]
pub unsafe fn dim_inactive_rect(
    fb: *mut u32,
    fb_w: usize,
    fb_h: usize,
    total: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    mode_id: u8,
) {
    let x1 = x.saturating_add(w).min(fb_w);
    let y1 = y.saturating_add(h).min(fb_h);
    if x >= x1 || y >= y1 {
        return;
    }
    let span = x1 - x;
    for row_y in y..y1 {
        let base = row_y * fb_w + x;
        if base + span > total {
            break;
        }
        let slice = core::slice::from_raw_parts_mut(fb.add(base), span);
        chrome_candy::dim_inactive_row(slice, mode_id);
    }
}

/// Draws the active-window candy focus glow around `rect` `(rx, ry, rw, rh)`:
/// a crisp 2 logical-px outer accent halo plus a 1 logical-px inner specular rim.
///
/// # Safety
/// `fb` must be valid for `total` pixels.
#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_active_border_glow(
    fb: *mut u32,
    fb_w: usize,
    fb_h: usize,
    total: usize,
    rect: (usize, usize, usize, usize),
    scale: usize,
    candy_hue: u32,
    mode_id: u8,
) {
    let (rx, ry, rw, rh) = rect;
    if rw == 0 || rh == 0 || fb_w == 0 || fb_h == 0 {
        return;
    }
    let s = scale.max(1);
    let outer_px = chrome_candy::ACTIVE_GLOW_OUTER_PX * s;
    let inner_px = chrome_candy::ACTIVE_GLOW_INNER_PX * s;
    let gx0 = rx.saturating_sub(outer_px);
    let gy0 = ry.saturating_sub(outer_px);
    let gx1 = rx.saturating_add(rw).saturating_add(outer_px).min(fb_w);
    let gy1 = ry.saturating_add(rh).saturating_add(outer_px).min(fb_h);
    let ix0 = rx.saturating_add(inner_px);
    let iy0 = ry.saturating_add(inner_px);
    let ix1 = rx.saturating_add(rw).saturating_sub(inner_px);
    let iy1 = ry.saturating_add(rh).saturating_sub(inner_px);

    let blend_pixel = |px: usize, py: usize, dist_logical: usize| {
        let idx = py * fb_w + px;
        if idx >= total {
            return;
        }
        let bg = core::ptr::read_volatile(fb.add(idx));
        if let Some(c) = chrome_candy::active_border_glow_color(dist_logical, candy_hue, mode_id, bg) {
            core::ptr::write_volatile(fb.add(idx), c);
        }
    };

    for py in gy0..gy1 {
        let dy_outer = py.saturating_sub(gy0).min(gy1.saturating_sub(1).saturating_sub(py));
        for px in gx0..gx1 {
            // Skip interior inside the 1px inner specular rim.
            if px >= ix0 && px < ix1 && py >= iy0 && py < iy1 {
                continue;
            }
            let dx_outer = px.saturating_sub(gx0).min(gx1.saturating_sub(1).saturating_sub(px));
            let dist_px = dx_outer.min(dy_outer);
            let dist_logical = dist_px / s;
            if dist_logical < chrome_candy::ACTIVE_GLOW_TOTAL_PX {
                blend_pixel(px, py, dist_logical);
            }
        }
    }
}

// ── Frame-Time Meter HUD ─────────────────────────────────────────────────────

/// Lightweight toggleable frame-time meter HUD (Super+Shift+F).
/// Zero cost when disabled; draws a compact pill + 48-frame bar sparkline in the top-right.
pub fn draw_frame_meter_hud(fb: *mut u32, w: usize, h: usize, total: usize, scene: &scene::SceneSnapshot) {
    let meter = unsafe { &*core::ptr::addr_of!(FRAME_METER) };
    if !meter.hud_enabled() { return; }
    let s = scene.metrics.scale().max(1) as usize;
    let bar_y = scene.metrics.bar() as usize;
    let pad = 6 * s;
    let pw = 220 * s;
    let ph = 38 * s;
    if w < pw + pad * 2 || h < bar_y + ph + pad * 2 { return; }
    let ox = w - pw - pad;
    let oy = bar_y + pad;
    let bg_col = 0x0011_151Cu32;
    let border_col = 0x0034_4154u32;
    unsafe {
        simd_blit::fill_rect(fb, w, ox, oy, pw, ph, w, h, total, bg_col);
        simd_blit::fill_rect(fb, w, ox, oy, pw, 1, w, h, total, border_col);
        simd_blit::fill_rect(fb, w, ox, oy + ph - 1, pw, 1, w, h, total, border_col);
        simd_blit::fill_rect(fb, w, ox, oy, 1, ph, w, h, total, border_col);
        simd_blit::fill_rect(fb, w, ox + pw - 1, oy, 1, ph, w, h, total, border_col);
    }
    // Format compact ASCII summary: "FT 00ms P95:00 P99:00 S:0"
    let mut txt = [b' '; 36];
    let mut pos = 0usize;
    let push_bytes = |buf: &mut [u8], p: &mut usize, src: &[u8]| {
        for &b in src { if *p < buf.len() { buf[*p] = b; *p += 1; } }
    };
    let push_u64 = |buf: &mut [u8], p: &mut usize, mut v: u64| {
        let mut tmp = [0u8; 20];
        let mut n = 0usize;
        if v == 0 { tmp[0] = b'0'; n = 1; } else { while v > 0 && n < tmp.len() { tmp[n] = b'0' + (v % 10) as u8; v /= 10; n += 1; } }
        while n > 0 { n -= 1; if *p < buf.len() { buf[*p] = tmp[n]; *p += 1; } }
    };
    push_bytes(&mut txt, &mut pos, b"FT ");
    push_u64(&mut txt, &mut pos, meter.last_ms() as u64);
    push_bytes(&mut txt, &mut pos, b"MS P95:");
    push_u64(&mut txt, &mut pos, meter.percentile(95) as u64);
    push_bytes(&mut txt, &mut pos, b" P99:");
    push_u64(&mut txt, &mut pos, meter.percentile(99) as u64);
    push_bytes(&mut txt, &mut pos, b" S:");
    push_u64(&mut txt, &mut pos, meter.slow_frames().min(999));
    let tx0 = ox + 6 * s;
    let ty0 = oy + 5 * s;
    let fg_col = if meter.last_ms() >= 20 { 0x00F3_8BA8 } else if meter.last_ms() >= pacing::SLOW_THRESHOLD_MS { 0x00F9_E2AF } else { 0x00A6_E3A1 };
    for (ci, &ch) in txt[..pos].iter().enumerate() {
        let glyph = scalar_glyph(ch as u32);
        let gx = tx0 + ci * 6 * s;
        if gx + 5 * s >= ox + pw { break; }
        for gy in 0..7 {
            let bits = glyph[gy];
            if bits == 0 { continue; }
            for px in 0..5 {
                if (bits >> (4 - px)) & 1 != 0 {
                    for sy in 0..s {
                        for sx in 0..s {
                            let idx = (ty0 + gy * s + sy) * w + (gx + px * s + sx);
                            if idx < total { unsafe { *fb.add(idx) = fg_col; } }
                        }
                    }
                }
            }
        }
    }
    // 48-bar sparkline (0..32 ms mapped to bar height)
    let mut recent = [0u16; 48];
    let n = meter.recent(&mut recent);
    let gx0 = ox + 6 * s;
    let gy_base = oy + ph - 5 * s;
    let max_bar = 16 * s;
    let max_x = ox + pw - 2 * s;
    for i in 0..n {
        let ms = recent[i];
        let bh = ((ms.min(32) as usize) * max_bar / 32).max(s);
        let col = if ms >= 20 { 0x00F3_8BA8 } else if ms >= pacing::SLOW_THRESHOLD_MS { 0x00F9_E2AF } else { 0x00A6_E3A1 };
        let bx = gx0 + i * 4 * s;
        let bw = (3 * s).min(max_x.saturating_sub(bx));
        if bw > 0 {
            let by0 = gy_base.saturating_sub(bh);
            unsafe { simd_blit::fill_rect(fb, w, bx, by0, bw, gy_base - by0, w, h, total, col); }
        }
    }
}

// ── Window Switcher Overlay ──────────────────────────────────────────────────

/// Alt+Tab switcher & Mission Control overview overlay.
pub fn draw_window_switcher(fb: *mut u32, w: usize, h: usize, total_pixels: usize, scene: &scene::SceneSnapshot) {
    use sex_pdx::window_switcher::Layout;
    let state = unsafe { WINDOW_SWITCHER };
    if !state.visible() { return; }
    let scale = scene.metrics.scale();
    let grid_top = sex_pdx::space_slide::MissionControlLayout::new(w, h, scene.metrics.bar() as usize, scale)
        .map_or(scene.metrics.bar() as usize, |mc| mc.content_top);
    let layout = if state.grid { Layout::grid(w, h, grid_top, state.count as usize, scale) }
        else { Layout::new(w, h, state.count as usize, scale) };
    let Some(layout) = layout else { return; };
    let d = desk_theme::current();
    let (panel, card_idle, card_selected) = (d.menu, desk_theme::blend(d.menu, d.menu_picked, 0.5), d.menu_picked);
    let ring = d.focus;
    let at = |x: usize, y: usize| -> Option<usize> { let i = y * w + x; (x < w && y < h && i < total_pixels).then_some(i) };
    let (px, py, pw, ph) = layout.panel;
    let (radius, shade) = if state.grid { (0, 200) } else { (10 * scale as usize, 225) };
    let frosted = !state.grid && switcher_frost(fb, w, h, total_pixels, layout.panel, radius, scale, scene.metrics.bar() as usize);
    if !frosted {
        if radius == 0 {
            let x1 = (px + pw).min(w);
            let y1 = (py + ph).min(h);
            for y in py..y1 {
                let base = y * w + px;
                let span = x1.saturating_sub(px);
                if base + span <= total_pixels && span > 0 {
                    let row = unsafe { core::slice::from_raw_parts_mut(fb.add(base), span) };
                    // SIMD uniform tint mix over the existing framebuffer row.
                    for chunk in row.chunks_mut(256) {
                        let mut tmp = [0u32; 256];
                        let n = chunk.len();
                        simd_blit::mix_uniform_span(&mut tmp[..n], chunk, panel, shade);
                        simd_blit::blit_span(chunk, &tmp[..n]);
                    }
                }
            }
        } else {
            for y in py..py + ph {
                for x in px..px + pw {
                    let dx = if x < px + radius { px + radius - x } else if x >= px + pw - radius { x + radius + 1 - (px + pw) } else { 0 };
                    let dy = if y < py + radius { py + radius - y } else if y >= py + ph - radius { y + radius + 1 - (py + ph) } else { 0 };
                    if dx * dx + dy * dy > radius * radius { continue; }
                    let Some(i) = at(x, y) else { continue };
                    unsafe {
                        let under = core::ptr::read_volatile(fb.add(i));
                        core::ptr::write_volatile(fb.add(i), alpha_blend_xrgb_over_xrgb(panel, under, shade));
                    }
                }
            }
        }
    }
    for (index, sid) in state.ids().enumerate() {
        let selected = index == state.selected as usize;
        let (cx, cy, cw, ch) = layout.card(index);
        let card = if selected { card_selected } else { card_idle };
        let rim = if selected { 3 * scale as usize } else { 0 };
        unsafe {
            simd_blit::fill_rect(fb, w, cx, cy, cw, ch, w, h, total_pixels, card);
            if rim > 0 {
                frost::rim(fb, w, h, total_pixels, (cx, cy, cw, ch), rim, ring);
            }
        }
        // Thumbnail: the window's rectangle fitted into the card's top, keeping its shape.
        let pad = 6 * scale as usize;
        let (bx, by, bw, bh) = (cx + pad, cy + pad, cw.saturating_sub(2 * pad), layout.thumb_h.saturating_sub(pad));
        let source = scene.surfaces.iter().find(|s| s.active && s.surface_id == sid);
        if let Some(surf) = source {
            let (sx, sy, sw, sh) = scene.groups.rect(surf, w, h);
            if sw > 0 && sh > 0 && bw > 0 && bh > 0 {
                let (tw, th) = if sw * bh >= sh * bw { (bw, (sh * bw / sw).max(1)) } else { ((sw * bh / sh).max(1), bh) };
                let (ox, oy) = (bx + (bw - tw) / 2, by + (bh - th) / 2);
                for ty in 0..th {
                    let src_y = sy + ty * sh / th;
                    for tx in 0..tw {
                        let src_x = sx + tx * sw / tw;
                        let c = composite_pixel_selected(src_x, src_y, w, h, card, sid, Some(sid), scene);
                        if let Some(i) = at(ox + tx, oy + ty) { unsafe { core::ptr::write_volatile(fb.add(i), c); } }
                    }
                }
            }
        }
        // Title, centred under the thumbnail and cut to the card.
        let title = switcher_title(sid);
        let line = glyphs::UI_H * scale as usize;
        let ly = cy + layout.thumb_h + layout.gap + (layout.label_h.saturating_sub(line)) / 2;
        let tw = glyphs::ui_width(title, scale).unwrap_or(0).min(cw.saturating_sub(2 * pad));
        let lx = cx + (cw - tw) / 2;
        for y in 0..line {
            for x in 0..tw {
                if let Some(c) = ui_label_at_scaled(title, x, y, card, scale) {
                    if let Some(i) = at(lx + x, ly + y) { unsafe { core::ptr::write_volatile(fb.add(i), c); } }
                }
            }
        }
    }
    if state.grid {
        noir_spaces::draw_mission_control(fb, w, h, total_pixels, scene);
    }
    unsafe {
        static mut SWITCHER_DRAW_BUDGET: u32 = 16;
        if SWITCHER_DRAW_BUDGET > 0 {
            SWITCHER_DRAW_BUDGET -= 1;
            sex_pdx::serial_record!("[display.switcher.draw] count={} selected={} grid={} cols={} panel={}x{}+{}+{}", state.count, state.selected, state.grid as u8, layout.cols, pw, ph, px, py);
        }
    }
}

/// The Alt+Tab panel as frosted glass (S6b) with its rounded corners: the
/// body outside the corner arcs is kept as it was. False when glass is off.
fn switcher_frost(fb: *mut u32, w: usize, h: usize, total: usize, r: glass::Rect, radius: usize, scale: u32, bar: usize) -> bool {
    const MAX_R: usize = 10 * glass::MAX_SCALE as usize;
    static mut CORNERS: [u32; 4 * MAX_R * MAX_R] = [0; 4 * MAX_R * MAX_R];
    let radius = radius.min(MAX_R).min(r.2 / 2).min(r.3 / 2);
    let (px, py, pw, ph) = r;
    let corner = |k: usize| (if k & 1 == 0 { px } else { px + pw - radius }, if k & 2 == 0 { py } else { py + ph - radius });
    let outside = |x: usize, y: usize| {
        let dx = if x < px + radius { px + radius - x } else if x >= px + pw - radius { x + radius + 1 - (px + pw) } else { 0 };
        let dy = if y < py + radius { py + radius - y } else if y >= py + ph - radius { y + radius + 1 - (py + ph) } else { 0 };
        dx * dx + dy * dy > radius * radius
    };
    let corners = unsafe { &mut *core::ptr::addr_of_mut!(CORNERS) };
    for k in 0..4 {
        let (cx, cy) = corner(k);
        for j in 0..radius { for i in 0..radius {
            let at = (cy + j) * w + cx + i;
            corners[(k * MAX_R + j) * MAX_R + i] = if at < total { unsafe { core::ptr::read_volatile(fb.add(at)) } } else { 0 };
        } }
    }
    if !frost::glass(fb, w, h, total, frost::Panel::Switcher, r, scale, bar) { return false; }
    for k in 0..4 {
        let (cx, cy) = corner(k);
        for j in 0..radius { for i in 0..radius {
            let (x, y) = (cx + i, cy + j);
            let at = y * w + x;
            if at < total && outside(x, y) { unsafe { core::ptr::write_volatile(fb.add(at), corners[(k * MAX_R + j) * MAX_R + i]); } }
        } }
    }
    true
}

// ── Tray Menu Overlay ────────────────────────────────────────────────────────

fn tray_text_weight(fb: *mut u32, w: usize, h: usize, total: usize, text: &[u8], x0: usize, y0: usize, bg: u32, scale: u32, max_w: usize, body: bool) -> usize {
    let tw = if body {
        glyphs::ui_body_width(text, scale)
    } else {
        glyphs::ui_width(text, scale)
    }.unwrap_or(0).min(max_w);
    let line = glyphs::UI_H * scale as usize;
    let ink = sex_pdx::desktop_style::contrast_ink(bg);
    for y in 0..line {
        for x in 0..tw {
            let cov = if body {
                glyphs::ui_body_coverage(text, x as i32, y, scale)
            } else {
                glyphs::ui_coverage(text, x as i32, y, scale)
            };
            let Some(alpha) = cov else { continue };
            if alpha == 0 { continue; }
            let (px, py) = (x0 + x, y0 + y);
            let i = py * w + px;
            if px < w && py < h && i < total { unsafe {
                let p = fb.add(i);
                core::ptr::write_volatile(p, coverage_blend(ink, core::ptr::read_volatile(p), alpha));
            } }
        }
    }
    tw
}

pub fn tray_text(fb: *mut u32, w: usize, h: usize, total: usize, text: &[u8], x0: usize, y0: usize, bg: u32, scale: u32, max_w: usize) -> usize {
    tray_text_weight(fb, w, h, total, text, x0, y0, bg, scale, max_w, false)
}

fn tray_body_text(fb: *mut u32, w: usize, h: usize, total: usize, text: &[u8], x0: usize, y0: usize, bg: u32, scale: u32, max_w: usize) -> usize {
    tray_text_weight(fb, w, h, total, text, x0, y0, bg, scale, max_w, true)
}

pub fn tray_fill(fb: *mut u32, w: usize, h: usize, total: usize, r: (usize, usize, usize, usize), c: u32) {
    unsafe { simd_blit::fill_rect(fb, w, r.0, r.1, r.2, r.3, w, h, total, c); }
}

/// The open tray menu's rectangle, for its glass.
pub fn tray_menu_rect(w: usize, bar: usize, scale: u32) -> Option<glass::Rect> {
    use sex_pdx::tray::{self, Menu};
    let s = scale as usize;
    let slide = unsafe { (*core::ptr::addr_of!(SILKBAR_ANIM)).menu_slide_offset(s) };
    let y_bar = bar.saturating_add(slide);
    match unsafe { TRAY_VIEW }.menu {
        Menu::Quick => tray::Quick::new(w, y_bar, s).map(|q| q.panel),
        Menu::Calendar => tray::Calendar::new(w, y_bar, s).map(|c| c.panel),
        Menu::None => None,
    }
}

static mut TRAY_CAL_LOGGED: Option<(u32, u32, bool)> = None;

pub fn draw_tray_menu(fb: *mut u32, w: usize, h: usize, total: usize, scene: &scene::SceneSnapshot) {
    use sex_pdx::tray::{self, Menu};
    let view = unsafe { TRAY_VIEW };
    if view.menu != Menu::Calendar { unsafe { TRAY_CAL_LOGGED = None; } }
    if view.menu == Menu::None { return; }
    let scale = scene.metrics.scale();
    let s = scale as usize;
    let bar = scene.metrics.bar() as usize;
    let slide = unsafe { (*core::ptr::addr_of!(SILKBAR_ANIM)).menu_slide_offset(s) };
    let y_bar = bar.saturating_add(slide);
    let line = glyphs::UI_H * s;
    let d = desk_theme::current();
    let active_ring = desk_theme::resolved_accent();
    let (bg, rim, track, ring) = match d.mode {
        sex_theme::Mode::Dark => (
            sex_theme::noir::DARK_MENU_BG & 0x00FF_FFFF,
            sex_theme::noir::DARK_MENU_RIM & 0x00FF_FFFF,
            sex_theme::noir::DARK_MENU_HOVER & 0x00FF_FFFF,
            active_ring,
        ),
        sex_theme::Mode::Light => (
            sex_theme::noir::LIGHT_MENU_BG & 0x00FF_FFFF,
            sex_theme::noir::LIGHT_MENU_RIM & 0x00FF_FFFF,
            sex_theme::noir::LIGHT_MENU_HOVER & 0x00FF_FFFF,
            active_ring,
        ),
        sex_theme::Mode::HighContrast => (d.menu, d.menu_rim, d.menu_picked, d.focus),
    };
    let panel = |r: (usize, usize, usize, usize)| {
        frost::glass_or(fb, w, h, total, frost::Panel::TrayMenu, frost::inside(r, s), scale, bar, bg);
        frost::rim(fb, w, h, total, r, s, rim);
    };
    let status = unsafe { TRAY_STATUS };
    match view.menu {
        Menu::Quick => {
            let Some(q) = tray::Quick::new(w, y_bar, s) else { return };
            panel(q.panel);
            let mid = |r: (usize, usize, usize, usize)| r.1 + r.3.saturating_sub(line) / 2;
            let r0 = q.rows[0];
            tray_text(fb, w, h, total, b"Volume", r0.0, mid(r0), bg, scale, 80 * s);
            let (sx, sy, sw, sh) = q.slider;
            tray_fill(fb, w, h, total, (sx, sy + sh / 3, sw, sh / 3), track);
            let filled = sw * status.volume as usize / 100;
            tray_fill(fb, w, h, total, (sx, sy + sh / 3, filled, sh / 3), if status.muted { d.menu_dim } else { ring });
            tray_fill(fb, w, h, total, (sx + filled.min(sw.saturating_sub(sh / 2)), sy, sh / 2, sh), d.menu_ink);
            let m = q.mute;
            let mbg = if status.muted { desk_theme::blend(bg, d.menu_close, 0.35) } else { track };
            tray_fill(fb, w, h, total, m, mbg);
            let word: &[u8] = if status.muted { b"Muted" } else { b"Mute" };
            let tw = glyphs::ui_width(word, scale).unwrap_or(0);
            tray_text(fb, w, h, total, word, m.0 + m.2.saturating_sub(tw) / 2, mid(m), mbg, scale, m.2);
            let r1 = q.rows[1];
            tray_text(fb, w, h, total, tray::wifi_text(status.wifi).as_bytes(), r1.0, mid(r1), bg, scale, r1.2);
            let r2 = q.rows[2];
            let mut text = [0u8; 32];
            let n = tray::battery_text(&status, &mut text);
            tray_text(fb, w, h, total, &text[..n], r2.0, mid(r2), bg, scale, r2.2);
            let r3 = q.rows[3];
            let mut label = [0u8; 8];
            let ln = tray::label_decode(unsafe { TRAY_LABEL }, &mut label);
            let x = r3.0 + tray_text(fb, w, h, total, b"Keyboard: ", r3.0, mid(r3), bg, scale, r3.2);
            let x = x + tray_text(fb, w, h, total, &label[..ln], x, mid(r3), bg, scale, r3.2);
            tray_body_text(fb, w, h, total, b"  (click to switch)", x, mid(r3), bg, scale, (r3.0 + r3.2).saturating_sub(x));
            for r in &q.rows[1..] { tray_fill(fb, w, h, total, (r.0, r.1, r.2, s), track); }
        }
        Menu::Calendar => {
            let Some(c) = tray::Calendar::new(w, y_bar, s) else { return };
            panel(c.panel);
            let local = (scene.bar.civil_enabled && scene.bar.civil_clock.seconds() != 0).then(|| {
                let utc = scene.bar.civil_clock.seconds() as i64;
                utc + sex_time::zone::zone(sex_pdx::clock_zone::zone()).offset_at(utc).0 as i64
            });
            let today = local.and_then(|l| sex_time::SexTimestamp::from_unix(l, 0)).and_then(sex_time::Gregorian::from_timestamp);
            let Some(today) = today else {
                tray_text(fb, w, h, total, b"Date unknown", c.header.0, c.header.1, bg, scale, c.header.2);
                return;
            };
            if let Some(kin) = local.and_then(sex_time::dreamspell::Kin::from_unix_seconds) {
                dreamspell_cross::draw(fb, w, h, total, c.oracle, s, scale, kin, bg);
            }
            let (year, month) = tray::shift_month(today.year, today.month, view.month_offset as i32);
            let mut head = [0u8; 24];
            let name = tray::MONTH_NAMES[month as usize - 1].as_bytes();
            head[..name.len()].copy_from_slice(name);
            let mut n = name.len();
            head[n] = b' '; n += 1;
            let y4 = year.clamp(0, 9999) as u32;
            for d in [1000, 100, 10, 1] { head[n] = b'0' + (y4 / d % 10) as u8; n += 1; }
            let hm = c.header.1 + c.header.3.saturating_sub(line) / 2;
            let tw = glyphs::ui_width(&head[..n], scale).unwrap_or(0);
            tray_text(fb, w, h, total, &head[..n], c.header.0 + c.header.2.saturating_sub(tw) / 2, hm, bg, scale, c.header.2);
            for (r, t) in [(c.prev, b"<"), (c.next, b">")] {
                tray_fill(fb, w, h, total, r, track);
                let tw = glyphs::ui_width(t, scale).unwrap_or(0);
                tray_text(fb, w, h, total, t, r.0 + r.2.saturating_sub(tw) / 2, hm, track, scale, r.2);
            }
            let (cw, ch) = c.cell;
            for (i, d) in tray::WEEKDAYS.iter().enumerate() {
                let tw = glyphs::ui_body_width(d.as_bytes(), scale).unwrap_or(0);
                tray_body_text(fb, w, h, total, d.as_bytes(), c.grid.0 + i * cw + cw.saturating_sub(tw) / 2, c.grid.1 - ch + ch.saturating_sub(line) / 2, bg, scale, cw);
            }
            let first = tray::weekday(year, month, 1);
            let days = tray::days_in_month(year, month);
            let this_month = view.month_offset == 0;
            for day in 1..=days {
                let r = c.day_cell(first, day);
                let is_today = this_month && day == today.day;
                let bg = if is_today { ring } else { bg };
                if is_today { tray_fill(fb, w, h, total, (r.0 + 2 * s, r.1 + s, r.2 - 4 * s, r.3 - 2 * s), ring); }
                let digits = [b'0' + day / 10, b'0' + day % 10];
                let t: &[u8] = if day < 10 { &digits[1..] } else { &digits };
                let tw = glyphs::ui_width(t, scale).unwrap_or(0);
                tray_text(fb, w, h, total, t, r.0 + r.2.saturating_sub(tw) / 2, r.1 + r.3.saturating_sub(line) / 2, bg, scale, r.2);
            }
            let maya_day = if this_month { Some(today) } else {
                Some(sex_time::Gregorian { year, month, day: 1, hour: 0, minute: 0, second: 0 })
            };
            let maya = maya_day.and_then(|g| g.to_timestamp()).and_then(sex_time::long_count_days).and_then(sex_time::MayaDate::from_days);
            let mut foot = [0u8; 48];
            let mut n = 0;
            let label: &[u8] = if this_month { b"Today " } else { &tray::MONTH_NAMES[month as usize - 1].as_bytes()[..3] };
            foot[..label.len()].copy_from_slice(label); n += label.len();
            if !this_month { foot[n..n + 3].copy_from_slice(b" 1 "); n += 3; }
            match maya {
                Some(d) => {
                    n += d.write_long_count(&mut foot[n..]);
                    if n + 2 <= foot.len() { foot[n..n + 2].copy_from_slice(b"  "); n += 2; }
                    n += d.write_calendar_round(&mut foot[n..]);
                }
                None => { let t = b"Maya date unknown"; let k = t.len().min(foot.len() - n); foot[n..n + k].copy_from_slice(&t[..k]); n += k; }
            }
            let m = c.maya;
            tray_fill(fb, w, h, total, (m.0, m.1, m.2, s), track);
            let tw = glyphs::ui_width(&foot[..n], scale).unwrap_or(0);
            tray_text(fb, w, h, total, &foot[..n], m.0 + m.2.saturating_sub(tw) / 2, m.1 + m.3.saturating_sub(line) / 2, bg, scale, m.2);
            unsafe {
                static mut CAL_BUDGET: u32 = 8;
                let shown = Some((year as u32, month as u32, this_month));
                if TRAY_CAL_LOGGED != shown && CAL_BUDGET > 0 { TRAY_CAL_LOGGED = shown; CAL_BUDGET -= 1; sex_pdx::serial_record!("[display.tray.calendar] year={} month={} first={} days={} today={}", year, month, first, days, if this_month { today.day } else { 0 }); }
            }
        }
        Menu::None => {}
    }
    unsafe {
        static mut TRAY_DRAW_BUDGET: u32 = 16;
        if TRAY_DRAW_BUDGET > 0 { TRAY_DRAW_BUDGET -= 1; sex_pdx::serial_record!("[display.tray.draw] menu={} volume={} muted={}", view.wire() & 0xFF, status.volume, status.muted as u8); }
    }
}

// ── Screenshot Selection Overlay ─────────────────────────────────────────────

/// Dim a horizontal span of `fb` toward black (`alpha = 110`) via SIMD.
unsafe fn dim_span(fb: *mut u32, base: usize, len: usize, total: usize, alpha: u8) {
    if len == 0 || base >= total { return; }
    let n = len.min(total - base);
    let slice = core::slice::from_raw_parts_mut(fb.add(base), n);
    let mut tmp = [0u32; 256];
    for chunk in slice.chunks_mut(256) {
        let c = chunk.len();
        simd_blit::mix_uniform_span(&mut tmp[..c], chunk, 0, alpha);
        simd_blit::blit_span(chunk, &tmp[..c]);
    }
}

/// Print: the desktop dimmed except the selection, which is ringed, and a hint
/// pill at the top. Before a drag starts the whole desktop is dimmed.
pub fn draw_screenshot_ui(fb: *mut u32, w: usize, h: usize, total_pixels: usize, scene: &scene::SceneSnapshot) {
    let Some(sel) = (unsafe { SCREENSHOT_UI }) else { return };
    let scale = scene.metrics.scale() as usize;
    let at = |x: usize, y: usize| -> Option<usize> { let i = y * w + x; (x < w && y < h && i < total_pixels).then_some(i) };
    let empty = sel.w == 0 || sel.h == 0;
    let (sx, sy) = ((sel.x as usize).min(w), (sel.y as usize).min(h));
    let (ex, ey) = ((sx + sel.w as usize).min(w), (sy + sel.h as usize).min(h));
    unsafe {
        for y in 0..h {
            let row_base = y * w;
            if empty || y < sy || y >= ey {
                dim_span(fb, row_base, w, total_pixels, 110);
            } else {
                dim_span(fb, row_base, sx, total_pixels, 110);
                dim_span(fb, row_base + ex, w.saturating_sub(ex), total_pixels, 110);
            }
        }
    }
    if !empty {
        let ring = desk_theme::current().focus;
        let t = 2 * scale;
        let rx = sx.saturating_sub(t);
        let ry = sy.saturating_sub(t);
        let rw = (ex + t).min(w).saturating_sub(rx);
        let rh = (ey + t).min(h).saturating_sub(ry);
        frost::rim(fb, w, h, total_pixels, (rx, ry, rw, rh), t, ring);
    }
    const HINT: &[u8] = b"Screenshot: drag a region, click a window, Enter for the whole screen, Esc to cancel";
    let pill = desk_theme::current().menu;
    let line = glyphs::UI_H * scale;
    let tw = glyphs::ui_width(HINT, scale as u32).unwrap_or(0).min(w.saturating_sub(16 * scale));
    let pad = 10 * scale;
    let (pw, ph) = (tw + 2 * pad, line + pad);
    let (px, py) = (w.saturating_sub(pw) / 2, scene.metrics.bar() as usize + 12 * scale);
    unsafe { simd_blit::fill_rect(fb, w, px, py, pw, ph, w, h, total_pixels, pill); }
    for y in 0..line {
        for x in 0..tw {
            if let Some(c) = ui_label_at_scaled(HINT, x, y, pill, scale as u32) {
                if let Some(i) = at(px + pad + x, py + pad / 2 + y) { unsafe { core::ptr::write_volatile(fb.add(i), c); } }
            }
        }
    }
    unsafe {
        static mut SCREENSHOT_DRAW_BUDGET: u32 = 16;
        if SCREENSHOT_DRAW_BUDGET > 0 {
            SCREENSHOT_DRAW_BUDGET -= 1;
            sex_pdx::serial_record!("[display.screenshot.draw] x={} y={} w={} h={} hint={}x{}+{}+{}", sel.x, sel.y, sel.w, sel.h, pw, ph, px, py);
        }
    }
}

// ── Launcher Panel & Atlas Stub Passes ───────────────────────────────────────

pub fn draw_launcher_panel(fb: *mut u32, w: usize, h: usize, total_pixels: usize, scene: &scene::SceneSnapshot) {
    unsafe {
        for surf in scene.surfaces.iter() {
            if !surf.active || surf.surface_id != LAUNCHER_PANEL_SURFACE_ID { continue; }
            let (sx, sy, sw, sh) = scene.groups.rect(surf, w, h);
            if sw == 0 || sh == 0 { break; }
            const LAUNCHER_PANEL_COLOR: u32 = 0x00203058;
            const LAUNCHER_BORDER_COLOR: u32 = 0x00405880;
            {
                static mut LAUNCHER_PANEL_DRAW_BUDGET: u32 = 8;
                let b = &mut *core::ptr::addr_of_mut!(LAUNCHER_PANEL_DRAW_BUDGET);
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[sexdisplay.launcher_panel.draw] id={:#x} x={} y={} w={} h={}",
                        LAUNCHER_PANEL_SURFACE_ID, sx, sy, sw, sh);
                }
            }
            simd_blit::fill_rect(fb, w, sx, sy, sw, sh, w, h, total_pixels, LAUNCHER_PANEL_COLOR);
            frost::rim(fb, w, h, total_pixels, (sx, sy, sw, sh), 1, LAUNCHER_BORDER_COLOR);
            break;
        }
    }
    noir_spaces::apply_slide_to_fb(fb, w, h, total_pixels, scene, sex_pdx::get_ticks());
    noir_spaces::draw_snap_preview(fb, w, h, total_pixels, scene);
    if noir_spaces::mission_only_open(unsafe { WINDOW_SWITCHER.visible() }) {
        noir_spaces::draw_mission_control(fb, w, h, total_pixels, scene);
    }
}

pub fn draw_atlas_cards_pass(fb: *mut u32, w: usize, h: usize, total_pixels: usize, scene: &scene::SceneSnapshot) {
    if !ATLAS_PHASE_C_RENDER_STUB_PROOF_ENABLED {
        return;
    }
    if h < 52 {
        return;
    }
    let mut card_count: u32 = 0;
    unsafe {
        static mut ATLAS_CARD_PASS_BUDGET: u32 = 16;
        let b = &mut *core::ptr::addr_of_mut!(ATLAS_CARD_PASS_BUDGET);
        if *b > 0 { *b -= 1; }
    }
    unsafe {
        for si in 0..MAX_SURFACES {
            if card_count >= ATLAS_CARD_MAX_CARDS as u32 { break; }
            let surf = &scene.surfaces[si];
            if !surf.active { continue; }
            if surf.surface_id == CURSOR_SURFACE_ID || surf.surface_id == LAUNCHER_PANEL_SURFACE_ID {
                static mut ATLAS_CARD_SKIP_BUDGET: u32 = 8;
                let b = &mut *core::ptr::addr_of_mut!(ATLAS_CARD_SKIP_BUDGET);
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[sexdisplay.atlas.card.skip] scene={} reason=cursor_or_launcher", si as u32);
                }
                continue;
            }
            let (sx, sy, sw, sh) = scene.groups.rect(surf, w, h);
            if sw == 0 || sh == 0 {
                static mut ATLAS_CARD_SKIP_BUDGET: u32 = 8;
                let b = &mut *core::ptr::addr_of_mut!(ATLAS_CARD_SKIP_BUDGET);
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[sexdisplay.atlas.card.skip] scene={} reason=zero_area_clamped", si as u32);
                }
                continue;
            }
            if sy < scene.metrics.bar() as usize {
                static mut ATLAS_CARD_SKIP_BUDGET: u32 = 8;
                let b = &mut *core::ptr::addr_of_mut!(ATLAS_CARD_SKIP_BUDGET);
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[sexdisplay.atlas.card.skip] scene={} reason=overlaps_top_strip sy={}", si as u32, sy);
                }
                continue;
            }
            let active_flag: u8 = if surf.surface_id == scene.focus { 1 } else { 0 };
            {
                static mut ATLAS_CARD_LAYOUT_BUDGET: u32 = 32;
                let b = &mut *core::ptr::addr_of_mut!(ATLAS_CARD_LAYOUT_BUDGET);
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[sexdisplay.atlas.card.layout] scene={} x={} y={} w={} h={} active={}", si as u32, sx, sy, sw, sh, active_flag);
                }
            }
            let right = sx.saturating_add(sw).min(w);
            let bottom = sy.saturating_add(sh).min(h);
            if right <= sx || bottom <= sy { continue; }
            frost::rim(fb, w, h, total_pixels, (sx, sy, right - sx, bottom - sy), ATLAS_CARD_BORDER_PX, ATLAS_CARD_BORDER_COLOR);
            {
                static mut ATLAS_CARD_DRAW_BUDGET: u32 = 32;
                let b = &mut *core::ptr::addr_of_mut!(ATLAS_CARD_DRAW_BUDGET);
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[sexdisplay.atlas.card.draw] scene={} ok=1", si as u32);
                }
            }
            card_count = card_count.saturating_add(1);
        }
    }
    unsafe {
        static mut ATLAS_CARD_DONE_BUDGET: u32 = 16;
        let b = &mut *core::ptr::addr_of_mut!(ATLAS_CARD_DONE_BUDGET);
        if *b > 0 {
            *b -= 1;
            serial_println!("[sexdisplay.atlas.phase_c.done] cards={} ok=1", card_count);
        }
    }
}

pub fn draw_atlas_frame_previews_pass(fb: *mut u32, w: usize, h: usize, total_pixels: usize, scene: &scene::SceneSnapshot) {
    if !ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_ENABLED {
        return;
    }
    if h < 52 {
        return;
    }
    let mut preview_count: u32 = 0;
    unsafe {
        static mut ATLAS_PREVIEW_PASS_BUDGET: u32 = 8;
        let b = &mut *core::ptr::addr_of_mut!(ATLAS_PREVIEW_PASS_BUDGET);
        if *b > 0 {
            *b -= 1;
            let mut eligible: u32 = 0;
            for si in 0..MAX_SURFACES {
                if eligible >= ATLAS_PREVIEW_MAX_PREVIEWS as u32 { break; }
                let surf = &scene.surfaces[si];
                if !surf.active { continue; }
                if surf.surface_id == CURSOR_SURFACE_ID || surf.surface_id == LAUNCHER_PANEL_SURFACE_ID { continue; }
                let (_, sy, sw, sh) = scene.groups.rect(surf, w, h);
                if sw == 0 || sh == 0 || sy < scene.metrics.bar() as usize { continue; }
                let inner_w = sw.saturating_sub(2 * ATLAS_PREVIEW_INNER_MARGIN);
                let inner_h = sh.saturating_sub(2 * ATLAS_PREVIEW_INNER_MARGIN);
                if inner_w < 4 || inner_h < 4 { continue; }
                eligible = eligible.saturating_add(1);
            }
            serial_println!("[sexdisplay.atlas.phase_d.begin] cards={} mode=interior_stub", eligible);
        }
    }
    unsafe {
        for si in 0..MAX_SURFACES {
            if preview_count >= ATLAS_PREVIEW_MAX_PREVIEWS as u32 { break; }
            let surf = &scene.surfaces[si];
            if !surf.active { continue; }
            if surf.surface_id == CURSOR_SURFACE_ID || surf.surface_id == LAUNCHER_PANEL_SURFACE_ID { continue; }
            let (sx, sy, sw, sh) = scene.groups.rect(surf, w, h);
            if sw == 0 || sh == 0 {
                static mut ATLAS_PREVIEW_SKIP_BUDGET: u32 = 8;
                let b = &mut *core::ptr::addr_of_mut!(ATLAS_PREVIEW_SKIP_BUDGET);
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[sexdisplay.atlas.frame.preview.skip] scene={} frame=0 reason=zero_area_clamped", si as u32);
                }
                continue;
            }
            if sy < scene.metrics.bar() as usize {
                static mut ATLAS_PREVIEW_SKIP_BUDGET: u32 = 8;
                let b = &mut *core::ptr::addr_of_mut!(ATLAS_PREVIEW_SKIP_BUDGET);
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[sexdisplay.atlas.frame.preview.skip] scene={} frame=0 reason=overlaps_top_strip sy={}", si as u32, sy);
                }
                continue;
            }
            let margin = ATLAS_PREVIEW_INNER_MARGIN;
            let inner_x = sx.saturating_add(margin);
            let inner_y = sy.saturating_add(margin);
            let inner_w = sw.saturating_sub(2 * margin);
            let inner_h = sh.saturating_sub(2 * margin);
            if inner_w < 4 || inner_h < 4 {
                static mut ATLAS_PREVIEW_SKIP_BUDGET: u32 = 8;
                let b = &mut *core::ptr::addr_of_mut!(ATLAS_PREVIEW_SKIP_BUDGET);
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[sexdisplay.atlas.frame.preview.skip] scene={} frame=0 reason=inner_area_too_small", si as u32);
                }
                continue;
            }
            let inner_right = inner_x.saturating_add(inner_w).min(w);
            let inner_bottom = inner_y.saturating_add(inner_h).min(h);
            if inner_right <= inner_x || inner_bottom <= inner_y { continue; }
            let is_active = surf.surface_id == scene.focus;
            let (preview_color, state) = if is_active {
                (ATLAS_PREVIEW_ACTIVE_COLOR, "active")
            } else {
                (ATLAS_PREVIEW_VISIBLE_COLOR, "visible")
            };
            {
                static mut ATLAS_PREVIEW_LAYOUT_BUDGET: u32 = 32;
                let b = &mut *core::ptr::addr_of_mut!(ATLAS_PREVIEW_LAYOUT_BUDGET);
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[sexdisplay.atlas.frame.preview.layout] scene={} frame=0 x={} y={} w={} h={} state={} source=local_stub",
                        si as u32, inner_x, inner_y, inner_w, inner_h, state);
                }
            }
            let y0 = inner_y.max(scene.metrics.bar() as usize);
            if y0 < inner_bottom {
                simd_blit::fill_rect(fb, w, inner_x, y0, inner_right - inner_x, inner_bottom - y0, w, h, total_pixels, preview_color);
            }
            {
                static mut ATLAS_PREVIEW_DRAW_BUDGET: u32 = 32;
                let b = &mut *core::ptr::addr_of_mut!(ATLAS_PREVIEW_DRAW_BUDGET);
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[sexdisplay.atlas.frame.preview.draw] scene={} frame=0 ok=1", si as u32);
                }
            }
            preview_count = preview_count.saturating_add(1);
        }
    }
    unsafe {
        static mut ATLAS_PREVIEW_DONE_BUDGET: u32 = 8;
        let b = &mut *core::ptr::addr_of_mut!(ATLAS_PREVIEW_DONE_BUDGET);
        if *b > 0 {
            *b -= 1;
            serial_println!("[sexdisplay.atlas.phase_d.done] previews={} ok=1", preview_count);
        }
    }
}
