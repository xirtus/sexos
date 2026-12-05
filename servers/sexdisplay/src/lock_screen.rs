// SPDX-License-Identifier: GPL-3.0-only
//! The lock surface: while the Shell says the session is locked, it covers the whole
//! frame, so no window, title or notice shows. It is a sign-in card in the macOS manner
//! with our own brand: the lips above a round avatar with the account's initial, the
//! name, one rounded password field with a dot per typed character, and one line that
//! says what to do or why the last try failed. The Shell keeps the keys and fetches the
//! name from Files; Display only paints (`sex_pdx::screen_state`).
//!
//! With a phone on the account the card also offers "Sign In with Phone...", and while a
//! phone sign-in runs the Leeloo Multipass sheet covers the card: the Wink code, what is
//! happening, Use Password and Try Again (`sex_pdx::wink_lock`, laid out by
//! [`sex_pdx::wink_lock::layout`] so the Shell's clicks land on what is painted here).
use sex_pdx::screen_state::{self as s, Lock};
use sex_pdx::wink_lock::{self as wl, phase, Sheet, GOLD, NAVY, QR_INK, QR_PAPER as PAPER};

static mut SHEET: Sheet = Sheet { phone: false, focus: false, phase: phase::NONE, why: 0, seconds: 0 };
static mut PARTS: wl::Assembler<{ wl::MODULES_MAX }> = wl::Assembler::new();
/// The code's modules as the Shell packed them (`wink_lock::pack_modules`); 0 = none.
static mut CODE: [u8; wl::MODULES_MAX] = [0; wl::MODULES_MAX];
static mut CODE_LEN: usize = 0;
fn code() -> Option<wl::Modules<'static>> {
    let n = unsafe { CODE_LEN };
    let m = wl::Modules(unsafe { &(&*core::ptr::addr_of!(CODE))[..n] });
    (m.size() > 0).then_some(m)
}

/// `OP_LOCK_WINK` from the Shell: whether the card changed. None for a bad message.
pub fn wink(arg0: u64, arg1: u64, arg2: u64) -> Option<bool> {
    let (kind, _, _) = wl::decode(arg0)?;
    unsafe {
        match kind {
            wl::STATE => {
                let new = Sheet::unpack(arg1)?;
                let sheet = &mut *core::ptr::addr_of_mut!(SHEET);
                let changed = *sheet != new;
                // A closed sheet forgets its code.
                if !new.open() { CODE_LEN = 0; }
                *sheet = new;
                Some(changed)
            }
            wl::MODULES => {
                let Some(m) = (*core::ptr::addr_of_mut!(PARTS)).push(arg0, arg1, arg2) else { return Some(false) };
                let n = m.len();
                if wl::Modules(m).size() == 0 { return None; }
                let mut copy = [0u8; wl::MODULES_MAX];
                copy[..n].copy_from_slice(m);
                *core::ptr::addr_of_mut!(CODE) = copy;
                CODE_LEN = n;
                sex_pdx::serial_record!("[display.lock.wink.code] size={}", wl::Modules(&copy[..n]).size());
                Some(true)
            }
            _ => None,
        }
    }
}
fn sheet() -> Sheet { unsafe { *core::ptr::addr_of!(SHEET) } }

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

/// A rectangle with corners of radius `r`, x0..x1, y0..y1 (exclusive).
fn rounded(t: &Target, x0: i64, y0: i64, x1: i64, y1: i64, r: i64, ink: u32, alpha: u8) {
    let r16 = r * 16;
    let (mut l, mut rr, mut tp, mut b) = (x0 * 16 + r16, x1 * 16 - r16, y0 * 16 + r16, y1 * 16 - r16);
    // Narrower than its corners: they meet in the middle.
    if l > rr { l = (x0 + x1) * 8; rr = l; }
    if tp > b { tp = (y0 + y1) * 8; b = tp; }
    let inside = |px: i64, py: i64| {
        if px < x0 * 16 || px >= x1 * 16 || py < y0 * 16 || py >= y1 * 16 { return false; }
        let dx = px - px.clamp(l, rr);
        let dy = py - py.clamp(tp, b);
        dx * dx + dy * dy <= r16 * r16
    };
    for y in y0.max(0)..y1 {
        for x in x0.max(0)..x1 {
            // Away from the corners every sample is in: skip the 16 samples.
            let edge = (x - x0 < r + 1 || x1 - x <= r + 1) && (y - y0 < r + 1 || y1 - y <= r + 1);
            let c = if edge { coverage(x, y, &inside) } else { 255 };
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
    let sheet = sheet();
    let l = wl::layout(w, h, scale, sheet.phone);
    let unit = l.unit;
    let cx = w / 2;
    let r = l.r;
    let title_scale = l.title_scale;
    let title_h = l.title_h;
    let top = if sheet.open() { l.sheet.y0 + unit } else { l.top };

    // The lips, above the card (or the sheet).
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
    if sheet.open() {
        draw_sheet(&t, &l, sheet, name, scale);
        return true;
    }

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
    let name_y = l.name_y;
    text(&t, if name.is_empty() { b"Locked" } else { name }, cx, name_y, title_scale, INK, false);

    // The password field: a frosted pill with one dot per character typed.
    let _ = title_h;
    let field_y = l.field.y0;
    let field_h = l.field.height();
    let field_w = l.field.width();
    let (fx0, fx1) = (l.field.x0 as i64, l.field.x1 as i64);
    pill(&t, fx0, field_y as i64, fx1, field_h as i64, WHITE, if sheet.focus { 30 } else { 44 });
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
    text(&t, say, cx, l.say_y, scale, if lock.say == s::SAY_WRONG { WARN } else { SOFT }, true);
    if sheet.phone { phone_button(&t, &l, sheet.focus, scale); }
    true
}

/// A small phone outline: a rounded body with a screen inside, `hgt` tall, its top left at (x, y).
fn phone_mark(t: &Target, x: i64, y: i64, hgt: i64, ink: u32) {
    let wd = (hgt * 5 / 8).max(6);
    let rad = (hgt / 6).max(2);
    let line = (hgt / 12).max(1);
    rounded(t, x, y, x + wd, y + hgt, rad, ink, 230);
    rounded(t, x + line, y + line * 2, x + wd - line, y + hgt - line * 3, (rad - line).max(1), 0x0030_3644, 255);
    // The home bar.
    rounded(t, x + wd / 3, y + hgt - line * 2, x + wd - wd / 3, y + hgt - line, line, 0x0030_3644, 255);
}

/// "Sign In with Phone..." under the password: a frosted pill like the field, with a
/// ring when the keyboard is on it.
fn phone_button(t: &Target, l: &wl::Layout, focus: bool, scale: u32) {
    let b = l.button;
    let (x0, y0, x1, hh) = (b.x0 as i64, b.y0 as i64, b.x1 as i64, b.height() as i64);
    if focus {
        let ring = (l.unit / 8).max(2) as i64;
        pill(t, x0 - ring, y0 - ring, x1 + ring, hh + 2 * ring, 0x00C9_D6F2, 150);
        pill(t, x0, y0, x1, hh, 0x0026_2B36, 255);
    }
    pill(t, x0, y0, x1, hh, WHITE, if focus { 70 } else { 34 });
    let label: &[u8] = b"Sign In with Phone...";
    let tw = super::glyphs::ui_body_width(label, scale).unwrap_or(0);
    let mark_h = (l.unit as i64 * 9 / 10).max(10);
    let mark_w = (mark_h * 5 / 8).max(6);
    let gap = (l.unit / 2) as i64;
    let total = mark_w + gap + tw as i64;
    let start = (x0 + x1) / 2 - total / 2;
    phone_mark(t, start, y0 + (hh - mark_h) / 2, mark_h, INK);
    let tx = start + mark_w + gap + tw as i64 / 2;
    text(t, label, tx.max(0) as usize, (y0 + (hh - l.unit as i64) / 2) as usize, scale, INK, true);
}

/// A button on the sheet: navy with a gold edge; `primary` fills it gold.
fn sheet_button(t: &Target, r: wl::Rect, label: &[u8], primary: bool, scale: u32) {
    let (x0, y0, x1, y1) = (r.x0 as i64, r.y0 as i64, r.x1 as i64, r.y1 as i64);
    let rad = r.height() as i64 / 2;
    rounded(t, x0, y0, x1, y1, rad, GOLD, 255);
    if !primary { rounded(t, x0 + 1, y0 + 1, x1 - 1, y1 - 1, rad - 1, 0x0017_2438, 255); }
    let unit = super::glyphs::UI_H * scale as usize;
    text(t, label, r.x0 + r.width() / 2, r.y0 + (r.height().saturating_sub(unit)) / 2, scale, if primary { NAVY } else { 0x00F3_EAD2 }, false);
}

/// The Leeloo Multipass sheet: navy card, double gold frame, square-Kufic bands, the
/// Wink code on ivory, and what is happening under it.
fn draw_sheet(t: &Target, l: &wl::Layout, sheet: Sheet, name: &[u8], scale: u32) {
    let sh = l.sheet;
    let (x0, y0, x1, y1) = (sh.x0 as i64, sh.y0 as i64, sh.x1 as i64, sh.y1 as i64);
    let unit = l.unit as i64;
    // A soft shadow, then the card.
    rounded(t, x0 - 2, y0 + unit / 4, x1 + 2, y1 + unit / 3, 20, 0, 90);
    rounded(t, x0, y0, x1, y1, 18, NAVY, 255);
    for (inset, rad, ink) in [(8i64, 13i64, GOLD), (12, 10, 0x0064_5838)] {
        rounded(t, x0 + inset, y0 + inset, x1 - inset, y1 - inset, rad, ink, 255);
        rounded(t, x0 + inset + 1, y0 + inset + 1, x1 - inset - 1, y1 - inset - 1, rad - 1, NAVY, 255);
    }
    // Square-Kufic bands along the top and (mirrored) the foot.
    let cell = (unit / 4).max(3);
    let cells = ((sh.width() as i64 - 8 * unit) / cell).max(4) as usize;
    let bx = x0 + (sh.width() as i64 - cells as i64 * cell) / 2;
    for (cx, cy) in wl::kufic_band(cells) {
        let (px, py) = (bx + cx as i64 * cell, y0 + unit + cy as i64 * cell);
        rounded(t, px, py, px + cell, py + cell, 0, GOLD, 255);
        let fy = y1 - unit - (cy as i64 + 1) * cell;
        rounded(t, px, fy, px + cell, fy + cell, 0, GOLD, 120);
    }
    let mid = sh.x0 + sh.width() / 2;
    let title_y = (y0 + unit + 3 * cell + unit / 3) as usize;
    text(t, b"L E E L O O   M U L T I P A S S", mid, title_y, scale, GOLD, false);
    let wink_y = title_y + l.unit + l.unit / 4;
    let wink: &[u8] = b"W I N K";
    text(t, wink, mid, wink_y, scale, GOLD, true);
    if let Some(ww) = super::glyphs::ui_body_width(wink, scale) {
        let rule_y = (wink_y + l.unit / 2) as i64;
        let len = 2 * unit;
        rounded(t, mid as i64 - ww as i64 / 2 - unit / 2 - len, rule_y, mid as i64 - ww as i64 / 2 - unit / 2, rule_y + 1, 0, GOLD, 255);
        rounded(t, mid as i64 + ww as i64 / 2 + unit / 2, rule_y, mid as i64 + ww as i64 / 2 + unit / 2 + len, rule_y + 1, 0, GOLD, 255);
    }

    // The code on ivory in a gold frame.
    let q = l.qr;
    let (qx, qy, qpx) = (q.x0 as i64, q.y0 as i64, q.width());
    rounded(t, qx - 8, qy - 8, qx + qpx as i64 + 8, qy + qpx as i64 + 8, 6, GOLD, 255);
    rounded(t, qx - 7, qy - 7, qx + qpx as i64 + 7, qy + qpx as i64 + 7, 5, 0x000D_1626, 255);
    let live = sheet.phase == phase::CODE;
    match code() {
        Some(code) if sheet.phase != phase::STARTING => {
            for y in 0..qpx {
                for x in 0..qpx {
                    let k = wl::panel_ink(code, qpx, x, y) as u32;
                    let mix = |a: u32, b: u32, sh: u32| (((a >> sh & 255) * (255 - k) + (b >> sh & 255) * k) / 255) << sh;
                    let mut c = mix(PAPER, QR_INK, 16) | mix(PAPER, QR_INK, 8) | mix(PAPER, QR_INK, 0);
                    // Once the phone is in, the code fades: it has done its job.
                    if !live { c = ((c >> 2) & 0x003F_3F3F) + 0x0060_5E58; }
                    t.blend(q.x0 + x, q.y0 + y, c, 255);
                }
            }
        }
        _ => rounded(t, qx, qy, qx + qpx as i64, qy + qpx as i64, 0, 0x0076_7468, 255),
    }
    if !live {
        // A plain badge over the faded code says where things are.
        let msg: &[u8] = match sheet.phase {
            phase::STARTING => b"Getting a code ready...",
            phase::CONNECTING => b"Connecting...",
            phase::APPROVE => b"Approve on your phone",
            phase::CHECKING => b"Checking...",
            phase::DONE => b"Signed in",
            _ => b"That didn't work",
        };
        let (bw, bh) = (qpx as i64 - 2 * unit, 3 * unit);
        let (bx0, by0) = (qx + unit, qy + qpx as i64 / 2 - bh / 2);
        rounded(t, bx0, by0, bx0 + bw, by0 + bh, unit / 2, NAVY, 240);
        rounded(t, bx0 + 1, by0 + 1, bx0 + bw - 1, by0 + bh - 1, unit / 2 - 1, 0x0017_2438, 240);
        let ink = match sheet.phase { phase::DONE => 0x0098_E2B4, phase::FAILED => WARN, _ => 0x00F3_EAD2 };
        text(t, msg, q.x0 + qpx / 2, (by0 + (bh - unit) / 2) as usize, scale, ink, false);
    }

    // Who is signing in, and what to do now.
    let mut who = [0u8; 13 + s::NAME_MAX];
    let lead = b"Sign in as ";
    let n = name.len().min(s::NAME_MAX);
    who[..lead.len()].copy_from_slice(lead);
    who[lead.len()..lead.len() + n].copy_from_slice(&name[..n]);
    // The badge over the code says the step; this line says who (or why it failed).
    let line1: &[u8] = if sheet.phase == phase::FAILED { wl::why_text(sheet.why) } else if n > 0 { &who[..lead.len() + n] } else { wl::phase_text(sheet.phase) };
    text(t, line1, mid, l.status_y, scale, if sheet.phase == phase::FAILED { WARN } else { INK }, true);
    let line2_y = l.status_y + l.unit + l.unit / 3;
    match sheet.phase {
        phase::CODE => {
            text(t, b"Open your phone's camera and point it at the code.", mid, line2_y, scale, SOFT, true);
            let mut tl = *b"A new code in 0:00";
            let left = sheet.seconds.min(599);
            tl[14] = b'0' + (left / 60) as u8;
            tl[16] = b'0' + (left % 60 / 10) as u8;
            tl[17] = b'0' + (left % 10) as u8;
            text(t, &tl, mid, line2_y + l.unit + l.unit / 3, scale, GOLD, true);
        }
        phase::CONNECTING => text(t, b"Keep your phone close: Bluetooth shows it is here.", mid, line2_y, scale, SOFT, true),
        phase::APPROVE => text(t, b"Use Face ID, your fingerprint or your phone's PIN.", mid, line2_y, scale, SOFT, true),
        _ => {}
    }
    let failed = sheet.phase == phase::FAILED;
    sheet_button(t, l.use_password(failed), b"Use Password", false, scale);
    if failed { sheet_button(t, l.again, b"Try Again", true, scale); }
}
