// SPDX-License-Identifier: GPL-3.0-only
//! The lock surface: while the Shell says the session is locked, it covers the whole
//! frame, so no window, title or notice shows. It is a sign-in card in the macOS manner
//! with our own brand: the lips above a round avatar with the account's initial, the
//! name, one rounded password field with a dot per typed character, and one line that
//! says what to do or why the last try failed. The Shell keeps the keys and fetches the
//! name from Files; Display only paints (`sex_pdx::screen_state`).
use sex_pdx::screen_state::{self as s, Lock};

// The SexOS wallpaper's charcoal, with the lips above the card (sex_pdx::brand).
const TOP: u32 = sex_pdx::brand::WALL_TOP;
const BOTTOM: u32 = sex_pdx::brand::WALL_BOTTOM;
const INK: u32 = 0x00E8_ECF4;
const SOFT: u32 = 0x00A0_A8BC;
const WARN: u32 = 0x00FF_9C8A;
const WHITE: u32 = 0x00FF_FFFF;

struct Target { fb: *mut u32, w: usize, h: usize, total: usize }
impl Target {
    #[inline]
    fn blend(&self, x: usize, y: usize, ink: u32, alpha: u8) {
        if alpha == 0 || x >= self.w || y >= self.h { return; }
        let at = y * self.w + x;
        if at >= self.total { return; }
        unsafe {
            let p = self.fb.add(at);
            core::ptr::write_volatile(p, super::coverage_blend(ink, core::ptr::read_volatile(p), alpha));
        }
    }
}

/// How much of pixel (x, y) a shape covers, from 4x4 samples; `inside` takes sample
/// points in sixteenths of a pixel.
#[inline]
fn coverage(x: i64, y: i64, inside: &impl Fn(i64, i64) -> bool) -> u8 {
    let mut n = 0u32;
    for sy in 0..4 { for sx in 0..4 { if inside(x * 16 + sx * 4 + 2, y * 16 + sy * 4 + 2) { n += 1; } } }
    (n * 255 / 16) as u8
}

/// A disc of radius `r` centred on (cx, cy), shaded top to bottom.
fn disc(t: &Target, cx: i64, cy: i64, r: i64, top: u32, bottom: u32, alpha: u8) {
    let r16 = r * 16;
    let inside = |px: i64, py: i64| { let (dx, dy) = (px - cx * 16, py - cy * 16); dx * dx + dy * dy <= r16 * r16 };
    for y in (cy - r - 1).max(0)..=(cy + r + 1) {
        let color = super::vertical_gradient_xrgb((y - (cy - r)).max(0) as usize, (2 * r) as usize, top, bottom);
        for x in (cx - r - 1).max(0)..=(cx + r + 1) {
            let c = coverage(x, y, &inside);
            if c != 0 { t.blend(x as usize, y as usize, color, ((c as u32 * alpha as u32) / 255) as u8); }
        }
    }
}

/// A pill (rounded ends) from x0 to x1 (exclusive), y0 to y0 + height.
fn pill(t: &Target, x0: i64, y0: i64, x1: i64, height: i64, ink: u32, alpha: u8) {
    let r = height * 8; // half the height, in sixteenths
    let cy = y0 * 16 + r;
    let (left, right) = (x0 * 16 + r, x1 * 16 - r);
    let inside = |px: i64, py: i64| { let dx = px - px.clamp(left, right); let dy = py - cy; dx * dx + dy * dy <= r * r };
    for y in y0.max(0)..y0 + height {
        for x in x0.max(0)..x1 {
            let c = coverage(x, y, &inside);
            if c != 0 { t.blend(x as usize, y as usize, ink, ((c as u32 * alpha as u32) / 255) as u8); }
        }
    }
}

/// One line of UI text centred on `cx`, its top at `y0`.
fn text(t: &Target, words: &[u8], cx: usize, y0: usize, scale: u32, ink: u32, body: bool) {
    let Some(width) = (if body { super::glyphs::ui_body_width(words, scale) } else { super::glyphs::ui_width(words, scale) }) else { return };
    let x0 = cx.saturating_sub(width / 2);
    let lh = super::glyphs::UI_H * scale as usize;
    for y in 0..lh {
        if y0 + y >= t.h { return; }
        for x in 0..width + 1 {
            let cov = if body { super::glyphs::ui_body_coverage(words, x as i32, y, scale) } else { super::glyphs::ui_coverage(words, x as i32, y, scale) };
            let Some(alpha) = cov else { return };
            t.blend(x0 + x, y0 + y, ink, alpha);
        }
    }
}

/// The first character of `name`, upper-cased when it is a plain letter.
fn initial(name: &[u8], out: &mut [u8; 4]) -> usize {
    let Some(&first) = name.first() else { return 0 };
    let len = match first { 0..=0x7F => 1, 0xC0..=0xDF => 2, 0xE0..=0xEF => 3, 0xF0..=0xF7 => 4, _ => 1 }.min(name.len());
    out[..len].copy_from_slice(&name[..len]);
    out[0] = out[0].to_ascii_uppercase();
    len
}

/// The brand lips in white across the middle of the avatar.
fn lips(t: &Target, cx: i64, cy: i64, r: i64) {
    let mw = (r * 13 / 10).clamp(16, 1024) as u32;
    let mh = sex_pdx::brand::height_for(mw) as i64;
    let (x0, y0) = (cx - mw as i64 / 2, cy - mh / 2);
    let mut row = [0u8; 1024];
    for y in 0..mh {
        sex_pdx::brand::coverage_row(mw, y as u32, &mut row);
        for x in 0..mw as i64 {
            let (px, py) = (x0 + x, y0 + y);
            if px >= 0 && py >= 0 { t.blend(px as usize, py as usize, WHITE, row[x as usize]); }
        }
    }
}

/// A head and shoulders, for a card without a name yet.
fn silhouette(t: &Target, cx: i64, cy: i64, r: i64) {
    let ink = 0x00DD_E2EC;
    disc(t, cx, cy - r / 4, r * 2 / 7, ink, ink, 230);
    // Shoulders: the top of a larger disc, cut by the avatar's edge.
    let (sr, scy) = (r * 4 / 7, cy + r * 3 / 5);
    let outer = r * 16;
    let inside = |px: i64, py: i64| {
        let (dx, dy) = (px - cx * 16, py - scy * 16);
        let (ex, ey) = (px - cx * 16, py - cy * 16);
        dx * dx + dy * dy <= sr * sr * 256 && ex * ex + ey * ey <= outer * outer
    };
    for y in (scy - sr).max(0)..=(cy + r) {
        for x in (cx - sr).max(0)..=(cx + sr) {
            let c = coverage(x, y, &inside);
            if c != 0 { t.blend(x as usize, y as usize, ink, ((c as u32 * 230) / 255) as u8); }
        }
    }
}

/// Paints the lock surface over the whole target when locked; false otherwise.
pub fn draw(fb: *mut u32, w: usize, h: usize, total: usize) -> bool {
    let lock: Lock = s::lock();
    if !lock.locked || w == 0 || h == 0 { return false; }
    for y in 0..h {
        let color = super::vertical_gradient_xrgb(y, h, TOP, BOTTOM);
        for x in 0..w {
            let at = y * w + x;
            if at >= total { break; }
            unsafe { core::ptr::write_volatile(fb.add(at), color) };
        }
    }
    let t = Target { fb, w, h, total };
    let scale = sex_pdx::desktop_style::ui_scale().clamp(1, 3);
    let unit = super::glyphs::UI_H * scale as usize;
    let cx = w / 2;

    // The card, top to bottom: avatar, name, field, what to do.
    let r = (3 * unit).min(h / 8).max(8);
    let title_scale = (scale * 2).min(3);
    let title_h = super::glyphs::UI_H * title_scale as usize;
    let field_h = unit * 2;
    let card_h = 2 * r + unit + title_h + unit + field_h + unit + unit;
    let top = (h / 2).saturating_sub(card_h / 2) + unit;

    // The lips, above the card.
    let mark_w = (w / 9).clamp(96, 300).min(w) as u32;
    let mark_h = sex_pdx::brand::height_for(mark_w) as usize;
    if let Some(mark_y) = top.checked_sub(mark_h + 2 * unit) {
        let mark_x = (w - mark_w as usize) / 2;
        let under = |_: u32, y: u32| super::vertical_gradient_xrgb(mark_y + y as usize, h, TOP, BOTTOM);
        sex_pdx::brand::draw(mark_w, sex_pdx::brand::Tone::Rich, under, |x, y, c| {
            let at = (mark_y + y as usize) * w + mark_x + x as usize;
            if at < total { unsafe { core::ptr::write_volatile(fb.add(at), c) }; }
        });
    }

    let mut name = [0u8; s::NAME_MAX];
    let name_len = s::name(&mut name);
    let name = &name[..name_len];

    // Avatar: a soft shadow, the disc, then the initial or a silhouette.
    let (acx, acy) = (cx as i64, (top + r) as i64);
    disc(&t, acx, acy + (unit / 6) as i64, r as i64 + 2, 0, 0, 70);
    // The colour and mark Settings picked (`sex_config::account::Picture`).
    let picture = sex_pdx::config::schema::account::Picture::from_code(s::picture());
    let (shade_top, shade_bottom) = picture.shades();
    disc(&t, acx, acy, r as i64, shade_top, shade_bottom, 255);
    let mut first = [0u8; 4];
    let n = initial(name, &mut first);
    let px = (r * 9 / 10).clamp(12, 110) as u32; // the glyph cache draws up to 144 px tall
    if picture.lips && n > 0 {
        lips(&t, acx, acy, r as i64);
    } else if let (true, Some(iw)) = (n > 0, super::glyphs::sized_width(&first[..n], px)) {
        let ih = super::glyphs::sized_height(px);
        let (x0, y0) = (cx.saturating_sub(iw / 2), (top + r).saturating_sub(ih / 2));
        'rows: for y in 0..ih {
            for x in 0..iw + 1 {
                let Some(alpha) = super::glyphs::sized_coverage(&first[..n], x as i32, y, px) else { break 'rows };
                t.blend(x0 + x, y0 + y, WHITE, alpha);
            }
        }
    } else {
        silhouette(&t, acx, acy, r as i64);
    }

    // Name, or "Locked" until an account has one.
    let name_y = top + 2 * r + unit;
    text(&t, if name.is_empty() { b"Locked" } else { name }, cx, name_y, title_scale, INK, false);

    // The password field: a frosted pill with one dot per character typed.
    let field_y = name_y + title_h + unit;
    let field_w = (unit * 14).min(w.saturating_sub(4 * unit)).max(unit * 4);
    let (fx0, fx1) = ((cx - field_w / 2) as i64, (cx + field_w / 2) as i64);
    pill(&t, fx0, field_y as i64, fx1, field_h as i64, WHITE, 44);
    let typed = lock.typed as usize;
    if typed == 0 {
        let hint: &[u8] = if lock.say == s::SAY_NO_PASSWORD { b"No password" } else { b"Enter Password" };
        text(&t, hint, cx, field_y + (field_h - unit) / 2, scale, SOFT, true);
    } else {
        let gap = (unit * 2 / 3).max(6);
        let room = (field_w.saturating_sub(field_h * 2)) / gap;
        let shown = typed.min(room.max(1));
        let dot_r = (unit / 5).max(2) as i64;
        let x0 = cx as i64 - ((shown as i64 - 1) * gap as i64) / 2;
        for i in 0..shown {
            disc(&t, x0 + (i * gap) as i64, (field_y + field_h / 2) as i64, dot_r, INK, INK, 255);
        }
        // The arrow that says Enter signs in.
        let ar = (field_h / 2 - unit / 5).max(4) as i64;
        let (ax, ay) = (fx1 - field_h as i64 / 2, (field_y + field_h / 2) as i64);
        disc(&t, ax, ay, ar, 0x00C8_CEDA, 0x0098_A0B2, 200);
        text(&t, b">", ax as usize, field_y + (field_h - unit) / 2, scale, 0x002A_2F3A, false);
    }

    let say: &[u8] = match lock.say {
        s::SAY_WRONG => b"That password is not right. Try again.",
        s::SAY_CHECKING => b"Checking...",
        s::SAY_NO_PASSWORD => b"No password is set. Press Enter to unlock; set one in Settings.",
        _ => b"Type your password and press Enter.",
    };
    text(&t, say, cx, field_y + field_h + unit, scale, if lock.say == s::SAY_WRONG { WARN } else { SOFT }, true);
    true
}
