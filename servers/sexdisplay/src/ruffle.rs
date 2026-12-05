// SPDX-License-Identifier: GPL-3.0-only
//! Ruffle, the one context menu (`sex_pdx::ruffle`): Display draws it above every
//! window, so a program's menu is never cut off by its window and every menu in
//! SexOS looks the same. The Shell sends the menu (`OP_RUFFLE_VIEW` pieces) and
//! then state words (which panels are open, which rows are lit); the panels are
//! placed with the shared `Geometry`, so the Shell's clicks land on the rows here.
//!
//! The look, KDE Plasma/macOS style: frosted glass with rounded corners, a soft
//! shadow and a hairline rim; each row a line icon (or check mark, radio dot or
//! colour swatch), its label, a shortcut hint on the right and a chevron for a
//! submenu; the lit row a rounded pill in the owner's accent colour.
use sex_pdx::ruffle::{self as rf, Geometry, Menu, Nav, Receiver, Received, Screen, View};
use sex_theme::Mode;
use crate::desk_theme::current as desk;
use crate::frost;

const SHELL_PD: u32 = 3;

/// The menu shows from the receiver's own copy (`rx.menu`) once committed: Display's
/// writable pages sit near the kernel's restart limit (service_restart MAX_PAGES), so
/// nothing here keeps a second copy, and caches live on the stack.
struct State {
    rx: Receiver,
    shown: bool,
    view: Option<View>,
}

static mut STATE: State = State { rx: Receiver::new(), shown: false, view: None };
/// What the last draw receipt said (depth, lit row, main panel).
static mut LAST: (u8, u8, rf::Rect) = (0, 0, (0, 0, 0, 0));

fn st() -> &'static mut State { unsafe { &mut *core::ptr::addr_of_mut!(STATE) } }

/// One `OP_RUFFLE_VIEW` call from the Shell. True when what shows changed.
pub fn receive(caller: u32, w: [u64; 3]) -> bool {
    if caller != SHELL_PD { return false; }
    let s = st();
    match s.rx.push(w) {
        Received::Piece => {
            // A new menu is arriving over the one showing: that one is gone.
            let was = s.shown && s.view.is_some();
            s.shown = false;
            s.view = None;
            was
        }
        Received::Menu => {
            s.shown = true;
            // A new menu shows once its first state word arrives.
            s.view = None;
            false
        }
        Received::State(v) => {
            if !s.shown || s.view == Some(v) { return false; }
            let first = s.view.is_none();
            s.view = Some(v);
            if first { log_shown(); }
            true
        }
        Received::Hide => {
            let was = s.view.is_some();
            s.shown = false;
            s.view = None;
            unsafe { LAST = (0, 0, (0, 0, 0, 0)); }
            if was { log_line("[display.ruffle] shown=0"); }
            was
        }
        Received::Close(_) => false,
        Received::Bad => {
            log_line("[display.ruffle] bad_piece=1");
            false
        }
    }
}

fn log_line(s: &str) {
    static mut BUDGET: u32 = 64;
    unsafe {
        if BUDGET == 0 { return; }
        BUDGET -= 1;
    }
    sex_pdx::serial_record!("{}", s);
}

fn log_shown() {
    static mut BUDGET: u32 = 64;
    let s = st();
    let (true, Some(v)) = (s.shown, s.view) else { return };
    let m = &s.rx.menu;
    unsafe {
        if BUDGET == 0 { return; }
        BUDGET -= 1;
    }
    sex_pdx::serial_record!("[display.ruffle] shown=1 rows={} token={} x={} y={} depth={}", m.count, m.token, m.anchor.x, m.anchor.y, v.nav.depth);
}


fn geometry(w: usize, h: usize, scale: u32) -> Option<(&'static Menu, Nav, Geometry)> {
    let s = st();
    let v = s.view?;
    if !s.shown { return None; }
    let m = &s.rx.menu;
    let g = Geometry::new(m, &v.nav, Screen { w: w as i32, h: h as i32, top: v.top as i32, scale: scale.clamp(1, 3) as i32 });
    Some((m, v.nav, g))
}

const PANEL_KINDS: [frost::Panel; rf::MAX_DEPTH] = [frost::Panel::Ruffle, frost::Panel::RuffleSub, frost::Panel::RuffleSub2];

/// The open panels, for their frosted glass (`glass_panels`).
pub fn glass_rects(w: usize, h: usize, scale: u32) -> [Option<(frost::Panel, (usize, usize, usize, usize))>; rf::MAX_DEPTH] {
    let mut out = [None; rf::MAX_DEPTH];
    if let Some((_, _, g)) = geometry(w, h, scale) {
        for (l, p) in g.panels.iter().enumerate() {
            if let Some(p) = p { out[l] = Some((PANEL_KINDS[l], urect(p.rect))); }
        }
    }
    out
}

fn urect(r: rf::Rect) -> (usize, usize, usize, usize) { (r.0.max(0) as usize, r.1.max(0) as usize, r.2.max(0) as usize, r.3.max(0) as usize) }

// ── Pixels ──────────────────────────────────────────────────────────────────

struct Fb { fb: *mut u32, w: usize, h: usize, total: usize }

impl Fb {
    #[inline]
    fn get(&self, x: i32, y: i32) -> Option<u32> {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h { return None; }
        let i = y as usize * self.w + x as usize;
        (i < self.total).then(|| unsafe { core::ptr::read_volatile(self.fb.add(i)) })
    }
    #[inline]
    fn put(&self, x: i32, y: i32, c: u32) {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h { return; }
        let i = y as usize * self.w + x as usize;
        if i < self.total { unsafe { core::ptr::write_volatile(self.fb.add(i), c & 0x00FF_FFFF); } }
    }
    #[inline]
    fn blend(&self, x: i32, y: i32, c: u32, a: u8) {
        if a == 0 { return; }
        if let Some(under) = self.get(x, y) { self.put(x, y, if a == 255 { c } else { mix(under, c, a) }); }
    }
}

#[inline]
fn mix(a: u32, b: u32, t: u8) -> u32 { crate::chrome_candy::mix_u8(a, b, t) }

/// Coverage (0..=255) of pixel (lx, ly) in a `w` x `h` rectangle with corners of
/// radius `r`, 4x4 supersampled near the corners.
fn round_cov(lx: i32, ly: i32, w: i32, h: i32, r: i32) -> u8 {
    if lx < 0 || ly < 0 || lx >= w || ly >= h { return 0; }
    let r = r.min(w / 2).min(h / 2);
    if r <= 0 { return 255; }
    let cx = if lx < r { r } else if lx >= w - r { w - r } else { return 255 };
    let cy = if ly < r { r } else if ly >= h - r { h - r } else { return 255 };
    // Centre of the corner circle in quarter pixels; samples at 1/8, 3/8, ...
    let (ccx, ccy) = (cx * 8, cy * 8);
    let rr = (r * 8) * (r * 8);
    let mut n = 0;
    for sy in 0..4 {
        for sx in 0..4 {
            let px = lx * 8 + 1 + 2 * sx;
            let py = ly * 8 + 1 + 2 * sy;
            let dx = if lx < r { ccx - px } else { px - ccx };
            let dy = if ly < r { ccy - py } else { py - ccy };
            let (dx, dy) = (dx.max(0), dy.max(0));
            if dx * dx + dy * dy <= rr { n += 1; }
        }
    }
    (n * 255 / 16) as u8
}

// Corners up to scale 2 (larger scales draw a slightly smaller radius); Display's writable
// pages are near the restart limit (kernel service_restart MAX_PAGES), so caches stay small.
const MAX_R: usize = 2 * rf::RADIUS as usize;
type Corners = [u32; 4 * MAX_R * MAX_R];

/// The pixels under a panel's four corners, before its glass covers them.
fn save_corners(f: &Fb, r: rf::Rect, rad: i32, c: &mut Corners) {
    let rad = rad.min(MAX_R as i32);
    for (k, (ox, oy)) in [(0, 0), (r.2 - rad, 0), (0, r.3 - rad), (r.2 - rad, r.3 - rad)].into_iter().enumerate() {
        for y in 0..rad {
            for x in 0..rad {
                c[k * MAX_R * MAX_R + (y * rad + x) as usize] = f.get(r.0 + ox + x, r.1 + oy + y).unwrap_or(0);
            }
        }
    }
}

/// Puts back what was under the corners outside the rounded edge.
fn round_corners(f: &Fb, r: rf::Rect, rad: i32, c: &Corners) {
    let rad = rad.min(MAX_R as i32);
    for (k, (ox, oy)) in [(0, 0), (r.2 - rad, 0), (0, r.3 - rad), (r.2 - rad, r.3 - rad)].into_iter().enumerate() {
        for y in 0..rad {
            for x in 0..rad {
                let cov = round_cov(ox + x, oy + y, r.2, r.3, rad);
                if cov == 255 { continue; }
                let under = c[k * MAX_R * MAX_R + (y * rad + x) as usize];
                let (px, py) = (r.0 + ox + x, r.1 + oy + y);
                if let Some(now) = f.get(px, py) { f.put(px, py, mix(under, now, cov)); }
            }
        }
    }
}

fn isqrt(v: i32) -> i32 {
    if v <= 0 { return 0; }
    let mut x = v;
    let mut y = (x + 1) / 2;
    while y < x { x = y; y = (x + v / x) / 2; }
    x
}

/// A soft shadow under a rounded panel, a little lower than it: alpha falls off
/// with the square of the distance from the panel's rounded edge.
fn shadow(f: &Fb, r: rf::Rect, rad: i32, s: i32, dark: bool) {
    let spread = rf::SHADOW * s;
    let off = 4 * s;
    let max: i32 = if dark { 110 } else { 60 };
    let (x0, y0, x1, y1) = (r.0, r.1 + off, r.0 + r.2, r.1 + off + r.3);
    for y in y0 - spread..y1 + spread {
        for x in x0 - spread..x1 + spread {
            // Inside the panel the glass covers it.
            if round_cov(x - r.0, y - r.1, r.2, r.3, rad) == 255 { continue; }
            let dx = (x0 + rad - x).max(x - (x1 - 1 - rad)).max(0);
            let dy = (y0 + rad - y).max(y - (y1 - 1 - rad)).max(0);
            let d = (isqrt(dx * dx + dy * dy) - rad).max(0);
            if d >= spread { continue; }
            let k = spread - d;
            let a = max * k * k / (spread * spread);
            f.blend(x, y, 0, a as u8);
        }
    }
}

/// A rounded hairline rim `t` thick just inside the panel's edge.
fn rim(f: &Fb, r: rf::Rect, rad: i32, t: i32, c: u32, a: u8) {
    let band = rad + t;
    for ly in 0..r.3 {
        let full = ly < band || ly >= r.3 - band;
        let mut lx = 0;
        while lx < r.2 {
            if !full && lx == band { lx = r.2 - band; continue; }
            let outer = round_cov(lx, ly, r.2, r.3, rad) as i32;
            let inner = round_cov(lx - t, ly - t, r.2 - 2 * t, r.3 - 2 * t, (rad - t).max(0)) as i32;
            let cov = (outer - inner).max(0) as u32;
            if cov > 0 { f.blend(r.0 + lx, r.1 + ly, c, (cov * a as u32 / 255) as u8); }
            lx += 1;
        }
    }
}

/// A rounded pill of `c` at alpha `a`.
fn pill(f: &Fb, r: rf::Rect, rad: i32, c: u32, a: u8) {
    for ly in 0..r.3 {
        for lx in 0..r.2 {
            let cov = round_cov(lx, ly, r.2, r.3, rad) as u32;
            if cov > 0 { f.blend(r.0 + lx, r.1 + ly, c, (cov * a as u32 / 255) as u8); }
        }
    }
}

/// A filled anti-aliased dot of diameter `d` centred in the `side` square at (x, y).
fn dot(f: &Fb, x: i32, y: i32, side: i32, d: i32, c: u32, ring: Option<u32>) {
    let off = (side - d) / 2;
    pill(f, (x + off, y + off, d, d), d / 2, c, 255);
    if let Some(rc) = ring { rim(f, (x + off, y + off, d, d), d / 2, 1.max(d / 12), rc, 140); }
}

// ── Icons ───────────────────────────────────────────────────────────────────

const ICON_CAP: usize = 32;

/// Draws line icon `n` in `ink` in a `side` square at (x, y). Rasterised at each draw
/// into stack buffers (menus redraw rarely; no cache in Display's writable pages).
fn draw_icon(f: &Fb, n: u8, x: i32, y: i32, side: i32, ink: u32) {
    let side_u = (side.max(1) as usize).min(ICON_CAP);
    let Some(data) = sex_icons::find(sex_icons::Kind::Line, rf::icon::name(n)) else { return };
    let place = sex_icons::Place::square(side_u);
    let width = (2.0 * place.scale).max(1.3) / place.scale;
    let mut acc = [0i32; sex_font::raster::scratch_len(ICON_CAP, ICON_CAP)];
    let mut buf = [0u8; ICON_CAP * ICON_CAP];
    let mask = &mut buf[..side_u * side_u];
    if !sex_icons::coverage(data, place, width, side_u, side_u, &mut acc, mask) { return; }
    for gy in 0..side_u {
        for gx in 0..side_u {
            let a = mask[gy * side_u + gx];
            if a != 0 { f.blend(x + gx as i32, y + gy as i32, ink, a); }
        }
    }
}

// ── Text ────────────────────────────────────────────────────────────────────

fn text_width(t: &[u8], scale: u32, bold: bool) -> usize {
    if bold { super::glyphs::ui_width(t, scale) } else { super::glyphs::ui_body_width(t, scale) }.unwrap_or(0)
}

/// `t`, cut with an ellipsis so it fits in `max` pixels.
fn fit<'a>(t: &'a [u8], buf: &'a mut [u8; rf::LABEL_BYTES + 3], max: usize, scale: u32, bold: bool) -> &'a [u8] {
    if text_width(t, scale, bold) <= max { return t; }
    let mut cut = t.len();
    while cut > 0 {
        cut -= 1;
        while cut > 0 && t[cut] & 0xC0 == 0x80 { cut -= 1; }
        let n = cut;
        buf[..n].copy_from_slice(&t[..n]);
        buf[n..n + 3].copy_from_slice("…".as_bytes());
        if text_width(&buf[..n + 3], scale, bold) <= max { return &buf[..n + 3]; }
    }
    &buf[..0]
}

fn text(f: &Fb, t: &[u8], x0: i32, y0: i32, ink: u32, scale: u32, bold: bool) {
    let width = text_width(t, scale, bold) as i32;
    let lh = (super::glyphs::UI_H * scale as usize) as i32;
    for y in 0..lh {
        for x in 0..width {
            let cov = if bold { super::glyphs::ui_coverage(t, x, y as usize, scale) } else { super::glyphs::ui_body_coverage(t, x, y as usize, scale) };
            let Some(a) = cov else { break };
            if a != 0 {
                let (px, py) = (x0 + x, y0 + y);
                if let Some(under) = f.get(px, py) { f.put(px, py, super::coverage_blend(ink, under, a)); }
            }
        }
    }
}

// ── Colours ─────────────────────────────────────────────────────────────────

struct Colours { bg: u32, rim: u32, ink: u32, soft: u32, dim: u32, danger: u32, line: u32, accent: u32, on_accent: u32, dark: bool }

fn colours(m: &Menu) -> Colours {
    let d = desk();
    let accent = if d.mode == Mode::HighContrast { d.focus } else if m.accent >> 24 != 0 { m.accent & 0xFF_FFFF } else { crate::desk_theme::resolved_accent() };
    let (r, g, b) = ((accent >> 16) & 0xFF, (accent >> 8) & 0xFF, accent & 0xFF);
    let light_accent = (r * 299 + g * 587 + b * 114) / 1000 > 170;
    let dark = d.mode != Mode::Light;
    Colours {
        bg: d.menu,
        rim: d.menu_rim,
        ink: d.menu_ink,
        soft: d.menu_soft,
        dim: d.menu_dim,
        danger: d.menu_close,
        line: mix(d.menu, d.menu_rim, 200),
        accent,
        on_accent: if light_accent { 0x0014_1218 } else { 0x00FF_FFFF },
        dark,
    }
}

// ── Drawing ─────────────────────────────────────────────────────────────────

/// Draws the open menu, if any, over everything but the lock screen.
pub fn draw(fb: *mut u32, w: usize, h: usize, total: usize, scale: u32, bar: usize) {
    let Some((m, nav, g)) = geometry(w, h, scale) else { return };
    let f = Fb { fb, w, h, total };
    let s = g.scale;
    let sc = s as u32;
    let c = colours(m);
    let rad = rf::RADIUS * s;
    for level in 0..rf::MAX_DEPTH {
        let Some(p) = g.panels[level] else { continue };
        let r = p.rect;
        shadow(&f, r, rad, s, c.dark);
        let mut corners: Corners = [0; 4 * MAX_R * MAX_R];
        save_corners(&f, r, rad, &mut corners);
        frost::glass_or(fb, w, h, total, PANEL_KINDS[level], urect(r), sc, bar, c.bg);
        round_corners(&f, r, rad, &corners);
        // A light specular sheen at the top and a hairline rim.
        rim(&f, r, rad, s, c.rim, if c.dark { 200 } else { 150 });
        let lit_here = nav.hover[level];
        let open_here = if (nav.depth as usize) > level + 1 { nav.levels[level + 1] } else { rf::NONE };
        for (i, rr) in g.rows(m, level) {
            let it = &m.items[i as usize];
            if it.is_line() {
                let y = rr.1 + rr.3 / 2;
                for x in rr.0 + (rf::INSET + 6) * s..rr.0 + rr.2 - (rf::INSET + 6) * s {
                    for k in 0..s.max(1) / 2 + 1 { f.blend(x, y + k, c.line, if k == 0 { 255 } else { 90 }); }
                }
                continue;
            }
            let lit = (i == lit_here || i == open_here) && it.selectable();
            let body = (rr.0 + rf::INSET * s, rr.1 + s / 2, rr.2 - 2 * rf::INSET * s, rr.3 - s);
            if lit { pill(&f, body, rf::ROW_RADIUS * s, c.accent, if i == lit_here { 235 } else { 120 }); }
            let ink = if lit && i == lit_here { c.on_accent }
                else if it.has(rf::HEADER) || !it.selectable() { if it.has(rf::HEADER) { c.soft } else { c.dim } }
                else if it.has(rf::DANGER) { c.danger }
                else { c.ink };
            let soft = if lit && i == lit_here { c.on_accent } else { c.soft };
            let line = (super::glyphs::UI_H * sc as usize) as i32;
            let ty = rr.1 + (rr.3 - line) / 2;
            let icon = rf::ICON * s;
            let left = body.0 + if p.icons { rf::ICON_COL * s - rf::INSET * s } else { rf::TEXT_LEFT * s - rf::INSET * s };
            if p.icons && !it.has(rf::HEADER) {
                let ix = body.0 + (rf::ICON_COL * s - rf::INSET * s - icon) / 2 + s;
                let iy = rr.1 + (rr.3 - icon) / 2;
                if it.swatch >> 24 != 0 {
                    dot(&f, ix, iy, icon, icon * 3 / 4, it.swatch & 0xFF_FFFF, it.has(rf::CHECKED).then_some(ink));
                } else if it.has(rf::CHECKED) && it.has(rf::RADIO) {
                    dot(&f, ix, iy, icon, icon * 2 / 5, ink, None);
                } else if it.has(rf::CHECKED) {
                    draw_icon(&f, rf::icon::CHECK, ix, iy, icon, ink);
                } else if it.icon != 0 {
                    draw_icon(&f, it.icon, ix, iy, icon, if it.has(rf::DANGER) && !lit { c.danger } else { ink });
                }
            }
            // Right side: the submenu chevron, or the shortcut hint.
            let mut right = body.0 + body.2 - (rf::TEXT_RIGHT - rf::INSET) * s;
            if it.has(rf::SUBMENU) {
                let side = 12 * s;
                right -= side;
                draw_icon(&f, rf::icon::CHEVRON_RIGHT, right, rr.1 + (rr.3 - side) / 2, side, soft);
                right -= 6 * s;
            } else if !it.hint.is_empty() {
                let hw = text_width(it.hint.as_bytes(), sc, false) as i32;
                right -= hw;
                text(&f, it.hint.as_bytes(), right, ty, soft, sc, false);
                right -= 16 * s;
            }
            let max = (right - left).max(0) as usize;
            let bold = it.has(rf::DEFAULT);
            let mut buf = [0u8; rf::LABEL_BYTES + 3];
            let label = fit(it.label.as_bytes(), &mut buf, max, sc, bold);
            text(&f, label, left, ty, ink, sc, bold);
        }
    }
    // One line per change of what shows (not per frame).
    static mut DRAW_BUDGET: u32 = 256;
    let p = g.panels[0].map_or((0, 0, 0, 0), |p| p.rect);
    let now = (nav.depth, nav.lit(), p);
    unsafe {
        if LAST != now && DRAW_BUDGET > 0 {
            LAST = now;
            DRAW_BUDGET -= 1;
            let lit = if nav.lit() == rf::NONE { -1 } else { nav.lit() as i32 };
            sex_pdx::serial_record!("[display.ruffle.draw] depth={} lit={} panel={}x{}+{}+{}", nav.depth, lit, p.2, p.3, p.0, p.1);
        }
    }
}
