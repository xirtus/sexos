// SPDX-License-Identifier: GPL-3.0-only
//! Drawing Dreamroot's views. The Gregorian ones, month page and week and day
//! hour grids, carry the Maya count on every day (tone and day sign, a ribbon
//! per 13-day wave spell, gates and portals) unless the Maya layer is off. The
//! Maya ones are first-class beside them: the wave spell as the 13 Moon charts
//! draw it (a U of 13 day cards to plan in), the 260-day Tzolk'in round as the
//! Harmonic Module, and the Long Count with its winal of 20 days and the tun,
//! k'atun and b'ak'tun turning above it. Then the clock and the calendars, the
//! tab row, the side panel (the chosen day's kin, Long Count, oracle cross and
//! wave spell, then its events) and the bottom line.
use crate::draw::{clip, Canvas, Face};
use crate::maya::{self, layout, Glyphs, Kin};
use crate::{chrome, when, App, View};
use sex_office::{form, Pen};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use sex_app::Window;
use sex_calendar::{clock, tz, Date, Event as Entry, MonthGrid, PartStat, MONTH_NAMES, WEEKDAY_NAMES};
use sex_theme::candy_ui::{
    draw_candy_badge, draw_candy_panel, draw_candy_selection_row, draw_candy_tab,
    draw_candy_toolbar, fill_rounded_rect, ButtonState, CandyPalette,
};

const PAL: CandyPalette = CandyPalette::dark();
const BACK: u32 = PAL.bg;
const PANEL: u32 = PAL.panel;
const CELL: u32 = PAL.card;
const CELL_OUT: u32 = PAL.well;
/// Dreamroot's own colour (sage) marks the chosen day and the open tab.
const ACCENT: u32 = maya::SAGE;
const TODAY: u32 = PAL.danger;
const TEXT: u32 = PAL.text;
const DIM: u32 = PAL.text_dim;
const SELECT: u32 = PAL.selection;
const LINE: u32 = PAL.hairline;

pub struct Faces { pub small: Face, pub tiny: Face, pub big: Face, pub pen: Pen, pub bold: Pen, pub glyphs: Glyphs }

/// The views' room: the window below the menu bar and toolbar.
pub fn body_size((w, h): (usize, usize)) -> (usize, usize) { (w, h.saturating_sub(chrome::TOP as usize)) }

pub const TABS: [&str; 8] = ["Month", "Week", "Day", "Wave Spell", "260 Kin", "Long Count", "Clock", "Calendars"];
/// The view each tab opens.
pub const TAB_VIEWS: [View; 8] = [View::Month, View::Week, View::Day, View::Wave, View::Round, View::Count, View::Clock, View::Calendars];

/// Where the parts of the window are.
pub struct Layout { pub w: i32, pub h: i32, pub grid_x: i32, pub grid_y: i32, pub cell_w: i32, pub cell_h: i32, pub side_x: i32, pub tab_w: i32 }

/// The Maya views' room: the window left of the side panel, under the tabs.
#[derive(Clone, Copy)]
pub struct Area { pub x: i32, pub y: i32, pub w: i32, pub h: i32 }

impl Layout {
    pub const WEEK_W: i32 = 34;
    const TAB_Y: i32 = 40;
    const TAB_H: i32 = 22;
    pub const HOUR_H: i32 = 40;
    pub const ALL_DAY_H: i32 = 36;
    pub const ROW_H: i32 = 44;
    pub fn new((w, h): (usize, usize)) -> Layout {
        let (w, h) = (w.max(360) as i32, h.max(260) as i32);
        // The side panel holds the day's oracle cross and wave spell: give it room.
        let side_w = (w * 3 / 10).clamp(180, 380);
        let side_x = w - side_w;
        let grid_x = 8 + Self::WEEK_W;
        let grid_y = 96;
        let cell_w = (side_x - grid_x - 8) / 7;
        let cell_h = (h - grid_y - 30) / 6;
        let tab_w = ((side_x - 16) / TABS.len() as i32).clamp(40, 104);
        Layout { w, h, grid_x, grid_y, cell_w, cell_h, side_x, tab_w }
    }
    pub fn tab_at(&self, x: i32, y: i32) -> Option<usize> {
        if !(Self::TAB_Y..Self::TAB_Y + Self::TAB_H).contains(&y) || x < 8 { return None; }
        let i = ((x - 8) / self.tab_w) as usize;
        (i < TABS.len()).then_some(i)
    }
    /// Room for the wave spell, 260 and Long Count views.
    pub fn area(&self) -> Area { Area { x: 8, y: self.grid_y - 24, w: self.side_x - 16, h: self.h - 30 - (self.grid_y - 24) } }
    /// The wave spell card under the pointer: its day 1..=13.
    pub fn wave_at(&self, x: i32, y: i32) -> Option<u8> {
        let (a, (cw, ch)) = (self.area(), wave_card(self.area()));
        if x < a.x || y < a.y { return None; }
        let (col, row) = (((x - a.x) / cw) as u8, ((y - a.y) / ch) as u8);
        (1..=13u8).find(|&t| layout::wave_slot(t) == (col, row))
    }
    /// The kin (1..=260) under the pointer in the Harmonic Module.
    pub fn module_at(&self, x: i32, y: i32) -> Option<u16> {
        let m = Module::new(self.area());
        if x < m.x || y < m.y { return None; }
        let (col, row) = ((x - m.x) / m.cw, (y - m.y) / m.ch);
        (col < 13 && row < 20).then(|| (col * 20 + row + 1) as u16)
    }
    /// The day of the winal (0..=19) under the pointer in the Long Count view.
    pub fn winal_at(&self, x: i32, y: i32) -> Option<i64> {
        let r = winal_strip(self.area());
        if y < r.y || y >= r.y + r.h || x < r.x { return None; }
        let i = (x - r.x) / (r.w / 10);
        let row = (y - r.y) / (r.h / 2);
        let i = (row * 10 + i) as i64;
        (i < 20).then_some(i)
    }
    pub fn cell_at(&self, x: i32, y: i32) -> Option<usize> {
        if x < self.grid_x || y < self.grid_y { return None; }
        let (c, r) = ((x - self.grid_x) / self.cell_w, (y - self.grid_y) / self.cell_h);
        (c < 7 && r < 6).then_some((r * 7 + c) as usize)
    }
    fn col_w(&self, cols: i32) -> i32 { (self.side_x - self.grid_x - 8) / cols }
    fn hours_y(&self) -> i32 { self.grid_y + Self::ALL_DAY_H }
    fn hours_shown(&self) -> i32 { ((self.h - 30 - self.hours_y()) / Self::HOUR_H).max(1) }
    /// The column and hour (None: the all-day strip) under the pointer.
    pub fn hour_at(&self, x: i32, y: i32, cols: i32, first_hour: u16) -> Option<(usize, Option<u16>)> {
        if x < self.grid_x || y < self.grid_y || x >= self.grid_x + self.col_w(cols) * cols { return None; }
        let col = ((x - self.grid_x) / self.col_w(cols)) as usize;
        if y < self.hours_y() { return Some((col, None)); }
        let hour = first_hour as i32 + (y - self.hours_y()) / Self::HOUR_H;
        (hour < 24).then_some((col, Some(hour as u16)))
    }
    pub fn row_at(&self, y: i32) -> Option<usize> { (y >= self.grid_y).then(|| ((y - self.grid_y) / Self::ROW_H) as usize) }
}

/// The Monday on or before `day`.
pub fn week_start(day: Date) -> Date { day.add_days(-(day.weekday() as i64)) }

fn color_of(app: &App, e: &Entry) -> u32 { app.cal.calendars.iter().find(|c| c.id == e.calendar).map_or_else(|| app.cal.info(e.calendar).color, |c| c.color) }
fn dim(color: u32) -> u32 { (color >> 2) & 0x003F_3F3F | 0x0010_1010 }

pub fn render(window: &mut Window, app: &mut App, f: &mut Faces) {
    let size = window.size();
    if let Some((w, h)) = paint(window.pixels(), size, app, f) { window.show_pixels(w, h); }
}

/// Draws the whole window for a `size` window into `all`; the size drawn, or
/// None when `all` is too small.
pub fn paint(all: &mut [u32], (full_w, full_h): (usize, usize), app: &mut App, f: &mut Faces) -> Option<(usize, usize)> {
    let l = Layout::new(body_size((full_w, full_h)));
    let (w, h) = (l.w as usize, l.h as usize);
    let top = chrome::TOP as usize;
    if all.len() < w * (h + top) { return None; }
    {
    let app: &App = app;
    let mut c = Canvas { px: &mut all[top * w..(top + h) * w], w, h };
    c.fill(0, 0, l.w, l.h, BACK);
    draw_candy_toolbar(c.px, c.w, c.h, 0, 0, l.side_x, 68, &PAL);
    let title = match app.view {
        View::Month => format!("{} {}", MONTH_NAMES[app.selected.month as usize - 1], app.selected.year),
        View::Week => { let s = week_start(app.selected); format!("Week {} of {}", s.iso_week().1, s.iso_week().0) }
        View::Day => format!("{} {} {}", WEEKDAY_NAMES[app.selected.weekday() as usize], app.selected.day, MONTH_NAMES[app.selected.month as usize - 1]),
        View::Wave => { let k = maya::kin(app.selected); format!("Wave spell {}: {} wave", k.wave_number(), k.wave_spell().seal_parts().1) }
        View::Round => String::from("The 260 kin of the Tzolk'in"),
        View::Count => maya::maya(app.selected).map_or_else(|| String::from("Long Count"), |m| format!("Long Count {}", m.long_count)),
        View::Clock => String::from("Clock"),
        View::Calendars => String::from("Calendars"),
    };
    c.text(&mut f.big, 12, 6, &title, TEXT, l.side_x - 20);
    let current = TAB_VIEWS.iter().position(|v| *v == app.view).unwrap_or(0);
    for (i, name) in TABS.iter().enumerate() {
        let x = 8 + i as i32 * l.tab_w;
        if x + l.tab_w > l.side_x { break; }
        let on = i == current;
        draw_candy_tab(c.px, c.w, c.h, x + 2, Layout::TAB_Y, l.tab_w - 4, Layout::TAB_H, on, ButtonState::Rest, &PAL);
        let label = clip(name, ((l.tab_w - 8) / f.tiny.w as i32).max(1) as usize);
        c.centred(&mut f.tiny, x + 2, Layout::TAB_Y, l.tab_w - 4, Layout::TAB_H, label, if on { TEXT } else { DIM });
        if on { c.fill(x + 12, Layout::TAB_Y + Layout::TAB_H - 2, l.tab_w - 24, 2, ACCENT); }
    }
    match app.view {
        View::Month => month(&mut c, app, &l, f),
        View::Week => hours(&mut c, app, &l, f, week_start(app.selected), 7),
        View::Day => hours(&mut c, app, &l, f, app.selected, 1),
        View::Wave => wave(&mut c, app, &l, f),
        View::Round => module(&mut c, app, &l, f),
        View::Count => count(&mut c, app, &l, f),
        View::Clock => clock_view(&mut c, app, &l, f),
        View::Calendars => calendars(&mut c, app, &l, f),
    }
    side(&mut c, app, &l, f);
    if let Some(b) = &app.banner {
        draw_candy_badge(c.px, c.w, c.h, 8, 4, l.side_x - 16, 32, TODAY, &PAL);
        c.text(&mut f.small, 16, 10, b, 0x00FF_FFFF, l.side_x - 32);
    }
    // The bottom line: what just happened, or the new event's calendar.
    let bottom = if !app.status.is_empty() { app.status.clone() } else {
        format!("New events go to {}. F1 lists the keys.", app.cal.info(app.target).name)
    };
    c.text(&mut f.small, 12, l.h - 26, &bottom, DIM, l.side_x - 20);
    }
    // The menu bar and toolbar over the top, then an open menu, dialog or card.
    let mut canvas = sex_office::Canvas::new(&mut all[..w * (h + top)], w, h + top);
    let colors = chrome::Colors { bar: PAL.panel, tool: PAL.panel, ink: TEXT, dim: DIM, line: LINE, accent: ACCENT, on_accent: 0x00FF_FFFF, hover: PAL.selection, shadow: 0x0005_0508 };
    app.chrome.draw(&mut canvas, &mut f.pen, colors, l.w, (h + top) as i32, &[], "");
    app.chrome.draw_menu(&mut canvas, &mut f.pen, colors, false);
    let card = form::Colors { card: PAL.card, field: PAL.well, ink: TEXT, dim: DIM, line: LINE, accent: ACCENT, on_accent: 0x00FF_FFFF, error: TODAY, shadow: 0x0005_0508 };
    if let Some((form, _)) = app.form.as_mut() { form.draw(&mut canvas, &mut f.pen, &mut f.bold, card, l.w, (h + top) as i32); }
    if app.help { let _ = sex_office::dialog::draw(&mut canvas, "Keyboard Shortcuts", chrome::SHORTCUT_TEXT, &["Close"], 0); }
    Some((w, h + top))
}

fn month(c: &mut Canvas, app: &App, l: &Layout, f: &mut Faces) {
    let grid = MonthGrid::of(app.selected);
    for (i, name) in WEEKDAY_NAMES.iter().enumerate() {
        c.centred(&mut f.small, l.grid_x + i as i32 * l.cell_w, l.grid_y - 24, l.cell_w, 20, name, if i >= 5 { DIM } else { TEXT });
    }
    let counts = app.cal.counts(&grid);
    let th = f.tiny.h as i32;
    let titles_fit = ((l.cell_h - 22) / th).max(0) as usize;
    // The kin, top right of each day: its tone over its sign.
    let gs = if app.maya { (l.cell_h * 3 / 5).min(l.cell_w * 2 / 5).clamp(0, 64) } else { 0 };
    let show_kin = gs >= 18;
    for row in 0..6 {
        let y = l.grid_y + row as i32 * l.cell_h;
        c.centred(&mut f.tiny, 8, y + 4, Layout::WEEK_W - 4, th, &format!("W{}", grid.week_number(row)), DIM);
        for col in 0..7 {
            let i = row * 7 + col;
            let day = grid.cell(i);
            let x = l.grid_x + col as i32 * l.cell_w;
            let inside = grid.in_month(day);
            fill_rounded_rect(c.px, c.w, c.h, x + 1, y + 1, l.cell_w - 2, l.cell_h - 2, 6, if inside { CELL } else { CELL_OUT });
            let k = maya::kin(day);
            let alpha = if inside { 255 } else { 110 };
            if app.maya {
                // The wave spell's ribbon: one colour per 13-day wave, a thread
                // through the weeks; a gate (days 1, 5, 9, 13) wears a bead.
                let wave = maya::mix(CELL, maya::wave_colour(k), if inside { 220 } else { 90 });
                c.fill(x + 7, y + 1, l.cell_w - 14, 3, wave);
                if layout::is_gate(k.tone()) { fill_rounded_rect(c.px, c.w, c.h, x + 3, y, 7, 7, 3, wave); }
            }
            if day == app.today { fill_rounded_rect(c.px, c.w, c.h, x + 3, y + 5, f.small.w as i32 * 2 + 8, f.small.h as i32 + 2, 6, TODAY); }
            if day == app.selected { c.outline(x + 1, y + 1, l.cell_w - 2, l.cell_h - 2, 2, ACCENT); }
            c.text(&mut f.small, x + 7, y + 6, &format!("{:2}", day.day), if inside || day == app.today { TEXT } else { DIM }, l.cell_w);
            let (gx, gy) = (x + l.cell_w - gs - 6, y + 7);
            if show_kin {
                maya::kin_cell(c, &mut f.glyphs, k, gx, gy, gs, true, if inside { TEXT } else { DIM }, alpha);
                if layout::is_portal(k.number()) { c.outline(gx - 3, gy - 3, gs + 6, gs + 6, 1, maya::mix(CELL, ACCENT, alpha)); }
            }
            // The first day of a wave names it under the date.
            let mut top = y + 26;
            if app.maya && k.tone() == 1 && l.cell_h > 64 {
                let words = format!("{} wave", k.seal_parts().1);
                c.text(&mut f.tiny, x + 7, top, &words, maya::mix(CELL, maya::wave_colour(k), alpha), l.cell_w - gs - 16);
                top += th;
            }
            let n = counts[i] as usize;
            if n == 0 { continue; }
            // As many titles as the cell holds, each in its calendar's colour, then how many more;
            // beside the kin while level with it, the cell's width under it.
            let fit = ((y + l.cell_h - 4 - top) / th).max(0) as usize;
            let titles_fit = titles_fit.min(fit);
            let events = if titles_fit > 0 { app.cal.on_day(day) } else { Vec::new() };
            let shown = if n > titles_fit { titles_fit.saturating_sub(1) } else { n };
            for (k, e) in events.iter().take(shown).enumerate() {
                let ey = top + k as i32 * th;
                let room = if show_kin && ey < gy + gs { l.cell_w - gs - 18 } else { l.cell_w - 12 };
                let chars = ((room - 6) / f.tiny.w as i32).max(0) as usize;
                let color = color_of(app, e);
                c.fill(x + 4, ey + 2, 3, th - 4, color);
                c.text(&mut f.tiny, x + 9, ey, clip(&e.title, chars), color, room);
            }
            if shown < n {
                let more = format!("+{}", n - shown);
                let at = if titles_fit == 0 { x + 7 } else { x + 4 };
                let my = if titles_fit == 0 { y + l.cell_h - th - 4 } else { top + shown as i32 * th };
                c.text(&mut f.tiny, at, my, &more, DIM, l.cell_w);
            }
        }
    }
}

/// The week (7 columns from `first`) or a day (1 column) as an hour grid with an
/// all-day strip on top.
fn hours(c: &mut Canvas, app: &App, l: &Layout, f: &mut Faces, first: Date, cols: i32) {
    let col_w = l.col_w(cols);
    let top = l.hours_y();
    let shown = l.hours_shown();
    let first_hour = (app.first_hour as i32).min(24 - shown).max(0);
    for k in 0..cols {
        let day = first.add_days(k as i64);
        let x = l.grid_x + k * col_w;
        let label = if cols == 1 { format!("{} {}", WEEKDAY_NAMES[day.weekday() as usize], day) } else { format!("{} {}", WEEKDAY_NAMES[day.weekday() as usize], day.day) };
        c.fill(x + 1, l.grid_y - 26, col_w - 2, 22, if day == app.today { TODAY } else if day == app.selected { SELECT } else { BACK });
        if app.maya {
            // The day's kin at the head of its column, over its wave's ribbon.
            let k = maya::kin(day);
            c.fill(x + 1, l.grid_y - 4, col_w - 2, 3, maya::mix(BACK, maya::wave_colour(k), 220));
            f.glyphs.kin(c, k, x + 4, l.grid_y - 25, 20, 255);
            let label = if cols == 1 { format!("{label}  ·  {}  ·  Kin {}", maya::kin_name(k), k.number()) } else { format!("{label} · {}", k.tone()) };
            c.centred(&mut f.small, x + 22, l.grid_y - 25, col_w - 24, 20, &label, TEXT);
        } else {
            c.centred(&mut f.small, x, l.grid_y - 25, col_w, 20, &label, TEXT);
        }
        c.fill(x + 1, l.grid_y, col_w - 2, Layout::ALL_DAY_H - 2, CELL_OUT);
        c.fill(x + 1, top, col_w - 2, shown * Layout::HOUR_H, if day == app.selected { SELECT } else { CELL });
    }
    for r in 0..=shown {
        let y = top + r * Layout::HOUR_H;
        c.fill(l.grid_x, y, col_w * cols, 1, LINE);
        if r < shown && first_hour + r < 24 { c.text(&mut f.tiny, 1, y + 2, &format!("{:02}:00", first_hour + r), DIM, Layout::WEEK_W + 8); }
    }
    let (tw, th) = (f.tiny.w as i32, f.tiny.h as i32);
    let chars = |px: i32| ((px - 8) / tw).max(0) as usize;
    for k in 0..cols {
        let day = first.add_days(k as i64);
        let x = l.grid_x + k * col_w;
        let events = app.cal.on_day(day);
        let mut all_day = 0;
        for e in &events {
            let color = color_of(app, e);
            match e.time {
                None => {
                    if all_day < 2 {
                        let y = l.grid_y + 1 + all_day * (th + 1);
                        c.fill(x + 3, y, col_w - 6, th, dim(color));
                        let t = clip(&e.title, chars(col_w - 4));
                        c.text(&mut f.tiny, x + 6, y, t, color, col_w - 8);
                    }
                    all_day += 1;
                }
                Some((a, b)) => {
                    // An event that runs past midnight fills the rest of its first day.
                    let end = if b > a && e.span <= 1 { b } else { 24 * 60 };
                    let (a, end) = (a as i32 - first_hour * 60, end as i32 - first_hour * 60);
                    if end <= 0 || a >= shown * 60 { continue; }
                    let y0 = top + a.max(0) * Layout::HOUR_H / 60;
                    let y1 = (top + end.min(shown * 60) * Layout::HOUR_H / 60).max(y0 + th);
                    c.fill(x + 3, y0 + 1, col_w - 6, y1 - y0 - 2, dim(color));
                    c.fill(x + 3, y0 + 1, 3, y1 - y0 - 2, color);
                    let line = if cols == 1 { format!("{} {}{}", when(e), e.title, if e.location.is_empty() { String::new() } else { format!(" - {}", e.location) }) } else { e.title.clone() };
                    c.text(&mut f.tiny, x + 9, y0 + 2, clip(&line, chars(col_w - 8)), TEXT, col_w - 12);
                    if cols > 1 && y1 - y0 > 2 * th { c.text(&mut f.tiny, x + 9, y0 + 2 + th, &when(e), DIM, col_w - 12); }
                }
            }
        }
        if all_day > 2 { c.text(&mut f.tiny, x + col_w - 26, l.grid_y + 1, &format!("+{}", all_day - 2), DIM, 24); }
        // The time now, as a line across today.
        if day == app.today && app.now_ms > 0 {
            let m = ((app.now_ms / 60_000) as i64 + app.local_offset() as i64).rem_euclid(1440) as i32 - first_hour * 60;
            if (0..shown * 60).contains(&m) { c.fill(x + 1, top + m * Layout::HOUR_H / 60, col_w - 2, 2, TODAY); }
        }
    }
}

/// One wave spell card's size: the view is a 5 x 5 grid, the U on its rim.
pub fn wave_card(a: Area) -> (i32, i32) { ((a.w / 5).max(8), (a.h / 5).max(8)) }

fn short_date(d: Date) -> String { format!("{} {} {}", WEEKDAY_NAMES[d.weekday() as usize], d.day, &MONTH_NAMES[d.month as usize - 1][..3]) }

/// A rounded card; `frame` draws its outline in that colour.
fn card(c: &mut Canvas, x: i32, y: i32, w: i32, h: i32, fill: u32, frame: Option<u32>) {
    if let Some(f) = frame { fill_rounded_rect(c.px, c.w, c.h, x - 2, y - 2, w + 4, h + 4, 10, f); }
    fill_rounded_rect(c.px, c.w, c.h, x, y, w, h, 8, fill);
}

/// The chosen day's wave spell, laid out like the 13 Moon charts: its 13 days
/// down the left (1-5), along the bottom (6-9), up the right (10-12) and 13
/// back in beside 12, each a card to plan in (date, tone, sign, events); in
/// the U, the wave's own sign, its dates, castle and the gates' powers.
fn wave(c: &mut Canvas, app: &App, l: &Layout, f: &mut Faces) {
    let a = l.area();
    let (cw, ch) = wave_card(a);
    let k = maya::kin(app.selected);
    let first = k.wave_spell();
    let day1 = maya::date_of(first, app.selected);
    let (th, sh) = (f.tiny.h as i32, f.small.h as i32);
    for t in 1..=13u8 {
        let Some(kin) = Kin::new(first.number() + t as u16 - 1) else { continue };
        let day = maya::date_of(kin, day1);
        let (col, row) = layout::wave_slot(t);
        let (x, y, w, h) = (a.x + col as i32 * cw + 3, a.y + row as i32 * ch + 3, cw - 6, ch - 6);
        let gate = layout::is_gate(t);
        let fill = if gate { maya::mix(CELL, maya::wave_colour(first), 40) } else { CELL };
        let frame = if day == app.selected { Some(ACCENT) } else if day == app.today { Some(TODAY) } else { None };
        card(c, x, y, w, h, fill, frame);
        // The kin on the left: tone over sign.
        // A small window: a bigger share for the sign, the date in short words.
        let narrow = w < 150;
        let side = (h - 10).min(if narrow { w / 2 } else { w * 2 / 5 }).max(8);
        maya::kin_cell(c, &mut f.glyphs, kin, x + 6, y + 5, side, true, TEXT, 255);
        let tx = x + side + 12;
        let tw = x + w - tx - 4;
        let (date, face) = if narrow {
            (format!("{} {}", day.day, &MONTH_NAMES[day.month as usize - 1][..3]), &mut f.tiny)
        } else { (short_date(day), &mut f.small) };
        let line_h = face.h as i32;
        c.text(face, tx, y + 4, &date, if day == app.today { TODAY } else { TEXT }, tw);
        let mut ty = y + 4 + line_h;
        let tone = if narrow { format!("{t} {}", &WEEKDAY_NAMES[day.weekday() as usize]) } else { format!("{} {}", t, maya::dreamspell::TONES[t as usize - 1]) };
        c.text(&mut f.tiny, tx, ty, &tone, DIM, tw);
        ty += th;
        if narrow {
            // No room for titles: one dot per event in its calendar's colour.
            for (i, e) in app.cal.on_day(day).iter().take(4).enumerate() {
                fill_rounded_rect(c.px, c.w, c.h, tx + i as i32 * 7, (ty + th + 2).min(y + h - 8), 5, 5, 2, color_of(app, e));
            }
            continue;
        }
        if gate && ty + th <= y + h { c.text(&mut f.tiny, tx, ty, "gate", maya::mix(CELL, maya::wave_colour(first), 230), tw); ty += th; }
        let events = app.cal.on_day(day);
        let fit = ((y + h - 4 - ty) / th).max(0) as usize;
        let shown = if events.len() > fit { fit.saturating_sub(1) } else { events.len() };
        let chars = ((tw - 6) / f.tiny.w as i32).max(0) as usize;
        for e in events.iter().take(shown) {
            let color = color_of(app, e);
            c.fill(tx, ty + 2, 3, th - 4, color);
            c.text(&mut f.tiny, tx + 5, ty, clip(&e.title, chars), color, tw - 5);
            ty += th;
        }
        if events.len() > shown { c.text(&mut f.tiny, tx, ty, &format!("+{} more", events.len() - shown), DIM, tw); }
    }
    // Inside the U (columns 1-2, rows 0-3): the wave itself.
    let (ix, iy, iw, ih) = (a.x + cw + 10, a.y + 6, 2 * cw - 20, 4 * ch - 12);
    let big = (ih / 2).min(iw / 2).min(150).max(16);
    let gx = ix + (iw - big) / 2;
    f.glyphs.kin(c, first, gx, iy + 4, big, 255);
    let mut y = iy + big + 14;
    let line = |c: &mut Canvas, face: &mut Face, y: &mut i32, text: &str, color: u32| {
        if *y + face.h as i32 > iy + ih { return; }
        c.centred(face, ix, *y, iw, face.h as i32, text, color);
        *y += face.h as i32 + 2;
    };
    let title = format!("{} wave spell", first.seal_name());
    if fits(&f.small, &title, iw) { line(c, &mut f.small, &mut y, &title, TEXT); } else { line(c, &mut f.tiny, &mut y, &title, TEXT); }
    let last = maya::date_of(Kin::new(first.number() + 12).unwrap_or(first), day1);
    line(c, &mut f.tiny, &mut y, &format!("{} - {}", short_date(day1), short_date(last)), DIM);
    let castle = format!("Wave {} of 20 · {}", k.wave_number(), first.castle());
    let castle = if fits(&f.tiny, &castle, iw) { castle } else { String::from(first.castle()) };
    line(c, &mut f.tiny, &mut y, &castle, DIM);
    y += 6;
    // The four gates: purpose, challenge, service, transcendence.
    for (t, power) in [(1u8, "purpose"), (5, "challenge"), (9, "service"), (13, "transcendence")] {
        let Some(g) = Kin::new(first.number() + t as u16 - 1) else { continue };
        let gate = format!("{t:>2} {power}: {}", g.seal_name());
        let gate = if fits(&f.tiny, &gate, iw) { gate } else { format!("{t:>2} {}", g.seal_parts().1) };
        line(c, &mut f.tiny, &mut y, &gate, maya::mix(BACK, maya::colour(g.colour()), 200));
    }
}

/// The Harmonic Module's grid inside an area.
pub struct Module { pub x: i32, pub y: i32, pub cw: i32, pub ch: i32, pub glyph: i32 }
impl Module {
    pub fn new(a: Area) -> Module {
        let ch = ((a.h - 18) / 20).max(6);
        let glyph = (ch - 2).min(30).max(6);
        let x = a.x + glyph + 8;
        Module { x, y: a.y + 18, cw: ((a.w - glyph - 8) / 13).max(6), ch, glyph }
    }
}

/// The 260-day round as the Harmonic Module: 13 columns of 20 kin, the day
/// signs down the side; each kin shows its tone and the civil date it falls
/// on this round, a dot when it has events. The chosen day's wave spell is
/// tinted, the 52 portal days are filled sage, today is marked.
fn module(c: &mut Canvas, app: &App, l: &Layout, f: &mut Faces) {
    let m = Module::new(l.area());
    let k = maya::kin(app.selected);
    let dates = maya::round(app.selected);
    let today = maya::kin(app.today);
    let wave = k.wave_spell().number();
    let th = f.tiny.h as i32;
    for col in 0..13 {
        c.centred(&mut f.tiny, m.x + col * m.cw, m.y - 18, m.cw, 16, &format!("{}", col + 1), DIM);
    }
    for row in 0..20u8 {
        f.glyphs.sign(c, row + 1, m.x - m.glyph - 6, m.y + row as i32 * m.ch + (m.ch - m.glyph) / 2, m.glyph, maya::colour(Kin::new(row as u16 + 1).map_or(maya::Colour::Red, |k| k.colour())), maya::INK, 255);
    }
    for n in 1..=260u16 {
        let Some(kin) = Kin::new(n) else { continue };
        let (col, row) = layout::module_cell(n);
        let (x, y) = (m.x + col as i32 * m.cw, m.y + row as i32 * m.ch);
        let day = dates[n as usize - 1];
        let in_wave = (wave..wave + 13).contains(&n);
        let fill = if layout::is_portal(n) { maya::mix(CELL, ACCENT, 120) } else if in_wave { maya::mix(CELL, maya::wave_colour(k), 70) } else { CELL };
        fill_rounded_rect(c.px, c.w, c.h, x + 1, y + 1, m.cw - 2, m.ch - 2, 3, fill);
        if kin == k { c.outline(x + 1, y + 1, m.cw - 2, m.ch - 2, 2, ACCENT); }
        let tone = format!("{}", kin.tone());
        c.text(&mut f.tiny, x + 4, y + (m.ch - th) / 2, &tone, if kin == today { TODAY } else { TEXT }, m.cw);
        if m.cw >= 9 * f.tiny.w as i32 {
            let d = format!("{} {}", day.day, &MONTH_NAMES[day.month as usize - 1][..3]);
            let dw = d.len() as i32 * f.tiny.w as i32;
            c.text(&mut f.tiny, x + m.cw - dw - 4, y + (m.ch - th) / 2, &d, DIM, dw);
        }
        if kin == today { fill_rounded_rect(c.px, c.w, c.h, x + m.cw - 7, y + 3, 4, 4, 2, TODAY); }
        if !app.cal.on_day(day).is_empty() { fill_rounded_rect(c.px, c.w, c.h, x + 3, y + m.ch - 6, 4, 4, 2, ACCENT); }
    }
}

/// Whether `text` fits `w` pixels in `face`.
fn fits(face: &Face, text: &str, w: i32) -> bool { (text.chars().count() * face.w) as i32 <= w }

/// "1st", "2nd", "13th".
fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) { (_, 11..=13) => "th", (1, _) => "st", (2, _) => "nd", (3, _) => "rd", _ => "th" };
    format!("{n}{suffix}")
}

/// Where the winal's 20 days go in the Long Count view: two rows of ten.
pub fn winal_strip(a: Area) -> Area {
    let h = (a.h * 2 / 5).clamp(80, 260);
    Area { x: a.x, y: a.y + a.h - h, w: a.w, h }
}

/// The Long Count: the day as a stela of five places in Maya numerals, how far
/// it stands in each turning cycle (the winal of 20 days in a tun of 18, the
/// tun of 360 days in a k'atun of 20, the k'atun in a b'ak'tun, the b'ak'tun
/// in the era of 13), and the 20 days of its winal with their traditional
/// Tzolk'in signs to pick from.
fn count(c: &mut Canvas, app: &App, l: &Layout, f: &mut Faces) {
    let a = l.area();
    let Some(m) = maya::maya(app.selected) else {
        c.text(&mut f.small, a.x, a.y, "Before the Long Count began (11 August 3114 BCE).", DIM, a.w);
        return;
    };
    let lc = m.long_count;
    let days = lc.days().unwrap_or(0);
    let places = lc.places();
    let strip = winal_strip(a);
    let (th, sh) = (f.tiny.h as i32, f.small.h as i32);
    // The stela: five columns, numeral over name.
    let stela_h = ((strip.y - a.y) / 2).clamp(70, 150);
    let col_w = (a.w / 5).min(170);
    let x0 = a.x + (a.w - 5 * col_w) / 2;
    for i in 0..5 {
        let x = x0 + i as i32 * col_w;
        card(c, x + 4, a.y, col_w - 8, stela_h, CELL, None);
        let d = ((stela_h - 2 * sh - 16) / 8).clamp(3, 9);
        let v = if i == 0 { (lc.baktun % 20) as u8 } else { places[i] };
        maya::numeral(c, v, x + col_w / 2, a.y + stela_h - 2 * sh - 10, d, maya::mix(CELL, maya::SAGE, 255));
        c.centred(&mut f.small, x, a.y + stela_h - 2 * sh - 6, col_w, sh, &format!("{}", if i == 0 { lc.baktun } else { places[i] as u64 }), TEXT);
        c.centred(&mut f.tiny, x, a.y + stela_h - sh - 2, col_w, th, maya::PLACE_NAMES[i], DIM);
    }
    // The cycles, longest first: the piktun of 20 b'ak'tuns, then each place's own
    // cycle with the part of it the day is in. One segment per part, those behind filled.
    let cycles = maya::Cycle::of(days);
    let mut y = a.y + stela_h + 10;
    let row_h = ((strip.y - 8 - y) / 5).clamp(20, 56);
    let label_w = 30 * f.tiny.w as i32;
    let unix = |lc_days: i64| sex_calendar::Date::from_days(lc_days - dreamroot_core::maya::UNIX_EPOCH_LONG_COUNT_DAYS);
    for row in 0..5usize {
        if y + row_h > strip.y { break; }
        let (name, at, of, part, span) = if row == 0 {
            ("Piktun", lc.baktun.min(19) as u8, 20u8, maya::PLACE_NAMES[0], String::from("The 13th b'ak'tun began 21 Dec 2012 (13.0.0.0.0)"))
        } else {
            let cy = cycles[row - 1];
            let (at, of) = cy.step();
            let (start, end) = (unix(cy.start), unix(cy.start + cy.length - 1));
            (maya::PLACE_NAMES[row - 1], at, of, maya::PLACE_NAMES[row], format!("day {} of {} · {} - {}", cy.done + 1, cy.length, start, end))
        };
        c.text(&mut f.small, a.x, y, name, TEXT, label_w);
        c.text(&mut f.tiny, a.x, y + sh, &format!("{part} {at}: {} of {of}", ordinal(at as u32 + 1)), DIM, label_w);
        let bx = a.x + label_w;
        let bw = a.w - label_w;
        let seg = (bw / of as i32).max(2);
        let bh = (row_h - th - 8).clamp(6, 18);
        for s in 0..of as i32 {
            let col = if s < at as i32 { maya::mix(CELL, ACCENT, 200) } else if s == at as i32 { ACCENT } else { CELL };
            fill_rounded_rect(c.px, c.w, c.h, bx + s * seg + 1, y + 2, seg - 2, bh, 3, col);
        }
        c.text(&mut f.tiny, bx, y + 4 + bh, &span, DIM, bw);
        y += row_h;
    }
    // The winal: its 20 days, k'in 0 to 19, in two rows of ten.
    let first = unix(cycles[3].start);
    let (dw, dh) = (strip.w / 10, strip.h / 2);
    c.text(&mut f.tiny, strip.x + 3, strip.y - th - 2, "The winal's 20 days in the traditional Tzolk'in (GMT 584283); the wave spell and 260 views count the Dreamspell.", DIM, strip.w);
    for i in 0..20i64 {
        let day = first.add_days(i);
        let Some(dm) = maya::maya(day) else { continue };
        let (x, y) = (strip.x + (i % 10) as i32 * dw + 3, strip.y + (i / 10) as i32 * dh + 3);
        let (w, h) = (dw - 6, dh - 6);
        let frame = if day == app.selected { Some(ACCENT) } else if day == app.today { Some(TODAY) } else { None };
        card(c, x, y, w, h, CELL, frame);
        let side = (h - 2 * th - 14).min(w - 12).max(6);
        let seal = maya::tzolkin_seal(dm.tzolkin.name);
        let sc = maya::colour(Kin::new(seal as u16).map_or(maya::Colour::Red, |k| k.colour()));
        let nd = (side / 9).max(2);
        let nh = maya::numeral_h(13, nd) + 4;
        let s = (side - nh).max(6);
        maya::numeral(c, dm.tzolkin.number, x + w / 2, y + 4 + nh - 2, nd, TEXT);
        f.glyphs.sign(c, seal, x + (w - s) / 2, y + 4 + nh, s, sc, maya::INK, 255);
        let label = format!("{} {}", dm.tzolkin.number, dm.tzolkin.name());
        c.centred(&mut f.tiny, x, y + h - 2 * th - 4, w, th, &label, TEXT);
        let date = format!("{} {}", day.day, &MONTH_NAMES[day.month as usize - 1][..3]);
        c.centred(&mut f.tiny, x, y + h - th - 3, w, th, &date, if day == app.today { TODAY } else { DIM });
        if !app.cal.on_day(day).is_empty() { fill_rounded_rect(c.px, c.w, c.h, x + w - 9, y + 5, 5, 5, 2, ACCENT); }
    }
}

fn hhmm(m: u16) -> String { format!("{:02}:{:02}", m / 60, m % 60) }

fn clock_view(c: &mut Canvas, app: &App, l: &Layout, f: &mut Faces) {
    let minute = (app.now_ms / 60_000) as i64;
    let seconds = app.now_ms / 1000 % 60;
    let home = app.clock.home_zone();
    let (day, m) = home.local(minute);
    c.text(&mut f.small, l.grid_x, l.grid_y - 26, &format!("{} {}:{:02}  {} ({} {})", day, hhmm(m), seconds, home.city, tz::format_offset(home.offset(minute)), home.name), TEXT, l.side_x - l.grid_x);
    let mut row = 0usize;
    let width = l.side_x - l.grid_x - 8;
    let line = |c: &mut Canvas, f: &mut Faces, text: &str, sub: &str, color: u32, row: usize| {
        let y = l.grid_y + row as i32 * Layout::ROW_H;
        if y + Layout::ROW_H > l.h - 30 { return; }
        if row == app.picked {
            draw_candy_selection_row(c.px, c.w, c.h, l.grid_x, y + 2, width, Layout::ROW_H - 4, 8, &PAL);
        } else {
            draw_candy_panel(c.px, c.w, c.h, l.grid_x, y + 2, width, Layout::ROW_H - 4, 8, &PAL);
        }
        c.text(&mut f.small, l.grid_x + 10, y + 4, text, color, width - 18);
        c.text(&mut f.tiny, l.grid_x + 10, y + 4 + f.small.h as i32, sub, DIM, width - 18);
    };
    for a in &app.clock.alarms {
        let days: String = if a.days == 0 { String::from("once") } else { (0..7).filter(|i| a.days & (1 << i) != 0).map(|i| WEEKDAY_NAMES[i]).collect::<Vec<_>>().join(" ") };
        line(c, f, &format!("Alarm {}  {}", hhmm(a.minute), a.label), &format!("{} - {}", days, if a.enabled { "on" } else { "off" }), if a.enabled { TEXT } else { DIM }, row);
        row += 1;
    }
    for t in &app.clock.timers {
        let left = t.ends_ms.saturating_sub(app.now_ms) / 1000;
        line(c, f, &format!("Timer {}  {}", clock::format_duration(left), t.label), &format!("of {}", clock::format_duration(t.seconds as u64)), TODAY, row);
        row += 1;
    }
    for z in app.clock.world() {
        let (zd, zm) = z.local(minute);
        let diff = zd.days() - day.days();
        let rel = match diff { 0 => String::from("today"), 1 => String::from("tomorrow"), -1 => String::from("yesterday"), d => format!("{d:+} days") };
        line(c, f, &format!("{}  {}", hhmm(zm), z.city), &format!("{rel}, UTC{} {}", tz::format_offset(z.offset(minute)), z.name), TEXT, row);
        row += 1;
    }
}

fn calendars(c: &mut Canvas, app: &App, l: &Layout, f: &mut Faces) {
    let width = l.side_x - l.grid_x - 8;
    for (row, info) in app.cal.all_calendars().iter().enumerate() {
        let y = l.grid_y + row as i32 * Layout::ROW_H;
        if y + Layout::ROW_H > l.h - 30 { break; }
        if row == app.picked {
            draw_candy_selection_row(c.px, c.w, c.h, l.grid_x, y + 2, width, Layout::ROW_H - 4, 8, &PAL);
        } else {
            draw_candy_panel(c.px, c.w, c.h, l.grid_x, y + 2, width, Layout::ROW_H - 4, 8, &PAL);
        }
        // Rounded pill swatch: filled when visible, outlined when hidden.
        if info.visible {
            fill_rounded_rect(c.px, c.w, c.h, l.grid_x + 10, y + 11, 20, 20, 6, info.color);
        } else {
            c.outline(l.grid_x + 10, y + 11, 20, 20, 2, info.color);
        }
        let count = app.cal.events.iter().filter(|e| e.calendar == info.id).count();
        let mark = if info.id == app.target { "  (new events go here)" } else { "" };
        c.text(&mut f.small, l.grid_x + 40, y + 3, &format!("{}{mark}", info.name), if info.visible { TEXT } else { DIM }, width - 48);
        let sub = if info.url.is_empty() { format!("{count} events, on this machine") } else { format!("{count} events, CalDAV {}", info.url) };
        c.text(&mut f.tiny, l.grid_x + 40, y + 3 + f.small.h as i32, &sub, DIM, width - 48);
    }
}

/// The chosen day in the Maya counts, from `y` down the side panel: its kin
/// (sign, name, number, day of its wave), the Long Count and Calendar Round,
/// then its oracle cross (guide above, antipode left, the day, analog right,
/// occult below) beside its wave spell's U, as the Silkbar clock draws them.
/// Returns where the panel goes on.
fn day_kin(c: &mut Canvas, app: &App, l: &Layout, f: &mut Faces, mut y: i32) -> i32 {
    let (x0, w) = (l.side_x + 10, l.w - l.side_x - 20);
    let (th, sh) = (f.tiny.h as i32, f.small.h as i32);
    let k = maya::kin(app.selected);
    let big = 56;
    maya::kin_cell(c, &mut f.glyphs, k, x0, y, big, true, TEXT, 255);
    let name = maya::kin_name(k);
    let tw = w - big - 10;
    let portal = if layout::is_portal(k.number()) { " · portal" } else { "" };
    let colour = maya::mix(PANEL, maya::colour(k.colour()), 255);
    if fits(&f.small, &name, tw) {
        c.text(&mut f.small, x0 + big + 10, y + 2, &name, colour, tw);
        c.text(&mut f.tiny, x0 + big + 10, y + 4 + sh, &format!("Kin {} · day {} of 13{portal}", k.number(), k.wave_day()), DIM, tw);
        c.text(&mut f.tiny, x0 + big + 10, y + 4 + sh + th, &format!("{} wave spell", k.wave_spell().seal_name()), DIM, tw);
    } else {
        // A narrow panel: the name a word a line beside the sign.
        let (colour_word, animal) = k.seal_parts();
        for (i, word) in [colour_word, k.tone_name(), animal].into_iter().enumerate() {
            c.text(&mut f.small, x0 + big + 10, y + i as i32 * sh, word, colour, tw);
        }
        y += 3 * sh - big + 2;
        c.text(&mut f.tiny, x0, y + big, &format!("Kin {} · {}/13{portal}", k.number(), k.wave_day()), DIM, w);
        y += th;
    }
    y += big + 8;
    if let Some(m) = maya::maya(app.selected) {
        c.text(&mut f.small, x0, y, &format!("{}", m.long_count), ACCENT, w);
        y += sh;
        let round = format!("Tzolk'in {} · Haab' {}", m.tzolkin, m.haab);
        if fits(&f.tiny, &round, w) { c.text(&mut f.tiny, x0, y, &round, DIM, w); } else {
            c.text(&mut f.tiny, x0, y, &format!("Tzolk'in {}", m.tzolkin), DIM, w);
            y += th;
            c.text(&mut f.tiny, x0, y, &format!("Haab' {}", m.haab), DIM, w);
        }
        y += th + 8;
    }
    // The oracle cross on the left, the wave spell's U on the right.
    // The cross's signs the largest, the wave's days about seven tenths of them.
    let cell = ((w - 10) * 2 / 13).clamp(18, 64);
    let t = ((w - 3 * cell - 10) / 5).clamp(12, cell);
    let band = 5 * t;
    let cy = y + (band - 3 * cell) / 2;
    let or = k.oracle();
    for (i, o) in [or.guide, or.antipode, or.destiny, or.analog, or.occult].into_iter().enumerate() {
        let (col, row) = layout::CROSS[i];
        let (x, yy) = (x0 + col as i32 * cell, cy + row as i32 * cell);
        if i == layout::DESTINY { fill_rounded_rect(c.px, c.w, c.h, x, yy, cell, cell, 6, maya::mix(PANEL, ACCENT, 255)); }
        maya::kin_cell(c, &mut f.glyphs, o, x + 3, yy + 2, cell - 5, true, TEXT, 255);
    }
    let wx = x0 + w - 5 * t;
    let first = k.wave_spell().number();
    for d in 1..=13u8 {
        let Some(wk) = Kin::new(first + d as u16 - 1) else { continue };
        let (col, row) = layout::wave_slot(d);
        let (x, yy) = (wx + col as i32 * t, y + row as i32 * t);
        if wk == k { fill_rounded_rect(c.px, c.w, c.h, x, yy, t, t, 5, maya::mix(PANEL, ACCENT, 255)); }
        else if layout::is_gate(d) { fill_rounded_rect(c.px, c.w, c.h, x, yy, t, t, 5, maya::mix(PANEL, TEXT, 30)); }
        f.glyphs.kin(c, wk, x + 2, yy + 2, t - 4, 255);
    }
    c.centred(&mut f.tiny, wx + t, y + t / 2 - th / 2, 3 * t, th, &format!("Wave {}", k.wave_number()), DIM);
    c.centred(&mut f.tiny, wx + t, y + 2 * t, 2 * t, th, &format!("Kin {}", k.number()), TEXT);
    c.centred(&mut f.tiny, wx + t, y + 2 * t + th, 2 * t, th, &format!("{}/13", k.wave_day()), DIM);
    y + band + 6
}

/// The chosen day's events beside the views.
fn side(c: &mut Canvas, app: &App, l: &Layout, f: &mut Faces) {
    c.fill(l.side_x, 0, l.w - l.side_x, l.h, PANEL);
    c.fill(l.side_x, 0, 1, l.h, LINE);
    let side_w = l.w - l.side_x - 16;
    let cols = (side_w / f.small.w as i32) as usize;
    let weekday = WEEKDAY_NAMES[app.selected.weekday() as usize];
    c.text(&mut f.small, l.side_x + 10, 12, &format!("{weekday} {}", app.selected), TEXT, side_w);
    let (year, week) = app.selected.iso_week();
    c.text(&mut f.tiny, l.side_x + 10, 34, &format!("ISO week {week} of {year}"), DIM, side_w);
    let events = app.cal.on_day(app.selected);
    let timed_agenda: Vec<crate::rrule::AgendaEvent> = events
        .iter()
        .enumerate()
        .filter_map(|(k, e)| {
            let (start, end) = e.time?;
            let end = if end > start { end } else { start.saturating_add(1) };
            Some(crate::rrule::AgendaEvent {
                id: k as u64,
                start_min: start as i64,
                end_min: end as i64,
            })
        })
        .collect();
    let conflict_ids = crate::rrule::conflicting_event_ids(&timed_agenda);
    let mut y = day_kin(c, app, l, f, 56) + 8;
    c.fill(l.side_x + 10, y - 6, side_w, 1, LINE);
    if events.is_empty() { c.text(&mut f.small, l.side_x + 10, y, "No events", DIM, side_w); }
    for (k, e) in events.iter().enumerate() {
        if y + f.small.h as i32 > l.h - 30 { break; }
        if app.agenda && k == app.picked {
            draw_candy_selection_row(c.px, c.w, c.h, l.side_x + 6, y - 2, l.w - l.side_x - 12, 76, 8, &PAL);
        }
        let color = color_of(app, e);
        fill_rounded_rect(c.px, c.w, c.h, l.side_x + 6, y, 3, f.tiny.h as i32 + f.small.h as i32, 2, color);
        let mut head = when(e);
        if e.rule.is_some() { head.push_str(" (repeats)"); }
        if !e.alarms.is_empty() { head.push_str(" (reminder)"); }
        if conflict_ids.binary_search(&(k as u64)).is_ok() { head.push_str(" [conflict]"); }
        c.text(&mut f.tiny, l.side_x + 10, y, &head, DIM, side_w);
        y += f.tiny.h as i32;
        c.text(&mut f.small, l.side_x + 10, y, clip(&e.title, cols), color, side_w);
        y += f.small.h as i32;
        if app.agenda {
            let mut detail = e.location.clone();
            if let Some(me) = e.my_attendee(&[]).map(|i| e.attendees[i].partstat) {
                let state = match me { PartStat::NeedsAction => "invitation: a accepts, x declines", PartStat::Accepted => "accepted", PartStat::Declined => "declined", PartStat::Tentative => "maybe" };
                if !detail.is_empty() { detail.push_str(" - "); }
                detail.push_str(state);
            }
            c.text(&mut f.tiny, l.side_x + 10, y, clip(&detail, cols + 2), TEXT, side_w);
            y += f.tiny.h as i32;
            c.text(&mut f.tiny, l.side_x + 10, y, clip(&app.cal.info(e.calendar).name, cols + 2), DIM, side_w);
            y += f.tiny.h as i32;
        } else if e.invitation {
            c.text(&mut f.tiny, l.side_x + 10, y, "invitation", TODAY, side_w);
            y += f.tiny.h as i32;
        }
        y += 6;
    }
}
