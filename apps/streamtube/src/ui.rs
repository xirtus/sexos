// SPDX-License-Identifier: GPL-3.0-only

use alloc::format;
use alloc::vec::Vec;
use sex_app::Window;
use sex_theme::candy_ui::CandyPalette;
use sex_theme::noir_chrome::{Canvas, Face, Ink, Rect, Touch, icon_button};

use super::{App, Page, TOPICS, Video};

const BACK: u32 = 0x131418;
const CHROME: u32 = 0x191b21;
const PANEL: u32 = 0x21242c;
const LINE: u32 = 0x30343e;
const TEXT: u32 = 0xf6f4f3;
const MUTED: u32 = 0xb4b8c6;
const ACCENT: u32 = 0xff7b71;
const ACCENT_BACK: u32 = 0x462d33;
const INK: u32 = 0x211417;
const FIELD: u32 = 0x0f1014;
const CARD_HOVER: u32 = 0x252832;
const PAD: i32 = 18;
const HEADER: i32 = 62;
const FOOTER: i32 = 27;
const INLINE_CONTROLS: i32 = 41;
const MIN_WATCH_PICTURE: i32 = 120;

const PAGES: &[(Page, &str, &str)] = &[
    (Page::Home, "Home", "home"),
    (Page::Shorts, "Shorts", "play"),
    (Page::Subscriptions, "Subscriptions", "bell"),
    (Page::History, "History", "undo"),
    (Page::Playlists, "Playlists", "list"),
    (Page::WatchLater, "Watch later", "pin"),
    (Page::Favorites, "Favorites", "heart"),
    (Page::Downloads, "Downloads", "download"),
    (Page::Settings, "Settings", "settings"),
];

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum DetailTab {
    Video,
    Details,
    Comments,
    Chat,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ChatMode {
    Top,
    All,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum SearchFilter {
    All,
    Videos,
    Shorts,
    Live,
}

pub struct PlaybackState {
    pub position_ms: u64,
    pub duration_ms: u64,
    pub paused: bool,
    pub muted: bool,
    pub fullscreen: bool,
    pub seekable: bool,
}

#[derive(Clone, Copy)]
pub enum Action {
    SearchField,
    Submit,
    Suggestion(usize),
    Page(Page),
    Topic(usize),
    SearchFilter(SearchFilter),
    Video(usize),
    Related(usize),
    Play,
    Stream,
    PauseResume,
    SeekTo(u64),
    ToggleMute,
    ToggleCaptions,
    ToggleFullscreen,
    StopPlayback,
    Save,
    Favorite,
    Subscribe,
    CopyLink,
    Download,
    Back,
    DetailTab(DetailTab),
    ChatMode(ChatMode),
    DetailScroll(isize),
    ToggleCommentSort,
    ToggleSponsorBlock,
    ToggleDeArrow,
    ToggleAudio,
    ToggleHighResolution,
    CycleQuality,
}

#[derive(Clone, Copy)]
struct InlineLayout {
    picture: Rect,
    controls: Rect,
}

pub struct Ui {
    ink: Ink,
    hits: Vec<(Rect, Action)>,
    visible: Vec<usize>,
    visible_related: Vec<usize>,
    columns: usize,
    inline: Option<InlineLayout>,
    inline_hits: Vec<(Rect, Action)>,
    skipped_presentations: u64,
    seek: Option<(Rect, u64)>,
    comments_bounds: Option<Rect>,
}

impl Ui {
    pub fn new() -> Self {
        Self {
            ink: Ink::new(),
            hits: Vec::with_capacity(40),
            visible: Vec::with_capacity(16),
            visible_related: Vec::with_capacity(8),
            columns: 1,
            inline: None,
            inline_hits: Vec::with_capacity(5),
            skipped_presentations: 0,
            seek: None,
            comments_bounds: None,
        }
    }

    pub fn hit(&self, x: i32, y: i32) -> Option<Action> {
        self.hits
            .iter()
            .rev()
            .chain(self.inline_hits.iter().rev())
            .find_map(|(bounds, action)| bounds.contains(x, y).then_some(*action))
            .or_else(|| {
                let (bounds, duration) = self.seek?;
                bounds.contains(x, y).then(|| {
                    let position = duration.saturating_mul((x - bounds.x) as u64)
                        / (bounds.w - 1).max(1) as u64;
                    Action::SeekTo(position)
                })
            })
    }

    pub fn visible(&self) -> impl Iterator<Item = usize> + '_ {
        self.visible.iter().copied()
    }

    pub fn visible_related(&self) -> impl Iterator<Item = usize> + '_ {
        self.visible_related.iter().copied()
    }

    pub fn has_inline_player(&self) -> bool {
        self.inline.is_some()
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    pub fn comments_at(&self, x: i32, y: i32) -> bool {
        self.comments_bounds
            .is_some_and(|bounds| bounds.contains(x, y))
    }

    pub fn draw(&mut self, window: &mut Window, app: &App) {
        self.hits.clear();
        self.visible.clear();
        self.visible_related.clear();
        self.columns = 1;
        self.inline = None;
        self.inline_hits.clear();
        self.seek = None;
        self.comments_bounds = None;
        let (width, height) = window.size();
        let frame = window.frame(width, height);
        let Some(mut canvas) = Canvas::new(frame, width, height) else {
            return;
        };
        let (w, h) = (width as i32, height as i32);
        canvas.fill(Rect::new(0, 0, w, h), BACK);
        if let Some(playback) = app
            .inline_playback
            .as_ref()
            .filter(|state| state.fullscreen)
        {
            let controls_h = if app.fullscreen_controls_visible() { 48.min(h) } else { 0 };
            let layout = InlineLayout {
                picture: Rect::new(0, 0, w, h),
                controls: Rect::new(0, h - controls_h, w, controls_h),
            };
            self.inline = Some(layout);
            self.inline_picture(
                &mut canvas,
                layout,
                app.picture(),
                playback,
                app.audio_only,
                app.caption(),
                app.captions_on,
            );
            window.show_frame(width, height);
            return;
        }
        let side = if app.page == Page::Detail && w >= 760 {
            57
        } else if w >= 880 {
            185
        } else if w >= 535 {
            150
        } else {
            48
        };
        let content_width = (w - side - 2 * PAD).min(1660);
        let gap = ((w - side - content_width) / 2).max(PAD);
        let content = Rect::new(side + gap, HEADER, content_width, h - HEADER - FOOTER);
        self.header(&mut canvas, app, side, w);
        self.sidebar(&mut canvas, app, side, h);
        if !content.is_empty() {
            self.content(&mut canvas, app, content);
        }
        self.footer(&mut canvas, app, w, h);
        self.suggestions(&mut canvas, app, side, w, h);
        window.show_frame(width, height);
    }

    /// Present a decoded frame without rewriting the thumbnail grid and text.
    pub fn redraw_video(&mut self, window: &mut Window, app: &App) -> bool {
        let (Some(layout), Some(playback)) = (self.inline, app.inline_playback.as_ref()) else {
            return false;
        };
        if playback.fullscreen && (layout.controls.h != 0) != app.fullscreen_controls_visible() {
            return false;
        }
        if !playback.fullscreen && app.editing && !app.suggestions.is_empty() {
            return false;
        }
        if !window.ready() {
            self.skipped_presentations += 1;
            if self.skipped_presentations == 1 || self.skipped_presentations % 150 == 0 {
                sex_pdx::serial_record!(
                    "[streamtube.present.busy] skips={}",
                    self.skipped_presentations
                );
            }
            return true;
        }
        let (w, h) = window.size();
        let Some(mut canvas) = Canvas::new(window.pixels(), w, h) else {
            return false;
        };
        self.inline_picture(
            &mut canvas,
            layout,
            app.picture(),
            playback,
            app.audio_only,
            app.caption(),
            app.captions_on,
        );
        window.show_frame(w, h);
        true
    }

    fn header(&mut self, canvas: &mut Canvas, app: &App, side: i32, width: i32) {
        canvas.fill(Rect::new(0, 0, width, HEADER), CHROME);
        canvas.hline(0, HEADER - 1, width, LINE);
        let brand = Rect::new(15, 17, 33, 28);
        canvas.round(brand, 9, ACCENT);
        for dx in 0..10 {
            let half_height = (10 - dx) * 5 / 10;
            canvas.fill(
                Rect::new(28 + dx, 31 - half_height, 1, 2 * half_height + 1),
                INK,
            );
        }
        let brand_w = if width >= 550 { 157 } else { 42 };
        if brand_w > 42 {
            self.ink.label(
                canvas,
                Rect::new(56, 0, 111, HEADER),
                0,
                16,
                Face::SemiBold,
                TEXT,
                "Stream Tube",
            );
        }
        self.hits
            .push((Rect::new(8, 9, brand_w, 44), Action::Page(Page::Home)));

        let Some((field, submit)) = search_bounds(side, width) else {
            return;
        };
        let bar = Rect::new(field.x, field.y, submit.right() - field.x, field.h);
        canvas.ring(bar, 18, 1, if app.editing { ACCENT } else { LINE }, FIELD);
        let separator = if app.editing { ACCENT } else { LINE };
        canvas.vline(submit.x, submit.y + 7, submit.h - 14, separator);
        self.icon(
            canvas,
            submit,
            "search",
            if app.editing { ACCENT } else { TEXT },
        );
        self.hits.push((field, Action::SearchField));
        self.hits.push((submit, Action::Submit));

        let placeholder = app.query.is_empty() && !app.editing;
        let mut query = if placeholder {
            "Search or paste a YouTube link"
        } else {
            &app.query
        };
        let inner = field.inset(15, 0);
        let font = if width >= 900 { 15 } else { 14 };
        if app.editing {
            while self.ink.measure(Face::Regular, font, query) > inner.w - 6 {
                let Some(ch) = query.chars().next() else {
                    break;
                };
                query = &query[ch.len_utf8()..];
            }
        }
        let line = self.ink.line_height(Face::Regular, font);
        let end = self.ink.text_fit(
            canvas,
            inner.x,
            field.y + (field.h - line) / 2,
            inner.w - 3,
            font,
            Face::Regular,
            if placeholder { MUTED } else { TEXT },
            query,
        );
        if app.editing && end < inner.right() - 1 {
            canvas.vline(end + 1, field.y + 11, 17, ACCENT);
        }

        if width >= 815 {
            for (slot, (icon, page)) in
                [("download", Page::Downloads), ("settings", Page::Settings)]
                    .into_iter()
                    .enumerate()
            {
                let action = Rect::new(width - 104 + slot as i32 * 43, 13, 37, 37);
                canvas.round(
                    action,
                    11,
                    if app.page == page { ACCENT_BACK } else { PANEL },
                );
                self.icon(
                    canvas,
                    action,
                    icon,
                    if app.page == page { ACCENT } else { TEXT },
                );
                self.hits.push((action, Action::Page(page)));
            }
        }
    }

    fn suggestions(&mut self, canvas: &mut Canvas, app: &App, side: i32, width: i32, height: i32) {
        if !app.editing || app.suggestions.is_empty() {
            return;
        }
        let Some((field, submit)) = search_bounds(side, width) else {
            return;
        };
        let y = field.bottom() + 4;
        let row_h = 30;
        let count = ((height - FOOTER - y - 8) / row_h).clamp(0, 6) as usize;
        let count = count.min(app.suggestions.len());
        if count == 0 {
            return;
        }
        let panel = Rect::new(
            field.x,
            y,
            submit.right() - field.x,
            8 + count as i32 * row_h,
        );
        canvas.shadow(panel, 8, 4, 150);
        canvas.ring(panel, 8, 1, LINE, CHROME);
        for (index, suggestion) in app.suggestions.iter().take(count).enumerate() {
            let row = Rect::new(
                panel.x + 5,
                panel.y + 4 + index as i32 * row_h,
                panel.w - 10,
                row_h,
            );
            if index != 0 {
                canvas.hline(row.x + 7, row.y, row.w - 14, LINE);
            }
            self.icon(
                canvas,
                Rect::new(row.x + 2, row.y, 24, row.h),
                "search",
                MUTED,
            );
            self.ink
                .label(canvas, row, 30, 13, Face::Regular, TEXT, suggestion);
            self.hits.push((row, Action::Suggestion(index)));
        }
    }

    fn sidebar(&mut self, canvas: &mut Canvas, app: &App, side: i32, height: i32) {
        canvas.fill(Rect::new(0, HEADER, side, height - HEADER), CHROME);
        canvas.vline(side - 1, HEADER, height - HEADER, LINE);
        let available = height - HEADER - FOOTER - 14;
        let row_height = (available / PAGES.len() as i32).clamp(16, 36);
        let grouped = side >= 110 && available >= 388;
        let gap = if available >= 345 { 10 } else { 0 };
        let mut y = HEADER + 8;
        for (index, &(page, label, icon)) in PAGES.iter().enumerate() {
            if gap > 0 && (index == 3 || index == PAGES.len() - 1) {
                canvas.hline(13, y + 2, side - 26, LINE);
                y += gap;
                if grouped && index == 3 {
                    self.ink.label(
                        canvas,
                        Rect::new(17, y, side - 25, 24),
                        0,
                        11,
                        Face::SemiBold,
                        MUTED,
                        "Library",
                    );
                    y += 25;
                }
            }
            let row = Rect::new(7, y, side - 14, row_height - 2);
            if row.bottom() > height - FOOTER {
                break;
            }
            let active = app.page == page;
            if active {
                canvas.round(row, 7, ACCENT_BACK);
                canvas.round(Rect::new(row.x, row.y + 4, 3, row.h - 8), 2, ACCENT);
            }
            self.icon(
                canvas,
                Rect::new(row.x + 2, row.y, 29, row.h),
                icon,
                if active { ACCENT } else { MUTED },
            );
            if side >= 110 {
                self.ink.label(
                    canvas,
                    row,
                    35,
                    13,
                    if active { Face::SemiBold } else { Face::Medium },
                    if active { TEXT } else { MUTED },
                    label,
                );
            }
            self.hits.push((row, Action::Page(page)));
            y += row_height;
        }
    }

    fn content(&mut self, canvas: &mut Canvas, app: &App, bounds: Rect) {
        if app.page == Page::Settings {
            self.settings(canvas, app, bounds);
            return;
        }
        if app.page == Page::Detail {
            self.detail(canvas, app, bounds);
            return;
        }
        let mut y = bounds.y + 13;
        if app.page == Page::Home {
            y = self.topics(canvas, app, bounds, y);
        } else {
            let title = page_title(app.page);
            let title_width = self.ink.measure(Face::SemiBold, 22, title);
            self.ink.text_fit(
                canvas,
                bounds.x,
                y,
                bounds.w,
                22,
                Face::SemiBold,
                TEXT,
                title,
            );
            if !app.videos.is_empty() {
                self.ink.label(
                    canvas,
                    Rect::new(
                        bounds.x + title_width + 10,
                        y + 2,
                        bounds.w - title_width - 10,
                        24,
                    ),
                    0,
                    12,
                    Face::Medium,
                    MUTED,
                    &format!("{} videos", app.videos.len()),
                );
            }
            y += 37;
            if app.page == Page::Search {
                y = self.search_filters(canvas, app, bounds, y);
            }
        }
        if app.videos.is_empty() {
            if app.status.is_empty() {
                self.ink.text_fit(
                    canvas,
                    bounds.x,
                    y + 10,
                    bounds.w,
                    14,
                    Face::Regular,
                    MUTED,
                    empty_text(app.page),
                );
            }
            return;
        }
        let remaining = Rect::new(bounds.x, y, bounds.w, bounds.bottom() - y);
        if app.page == Page::Search {
            self.results(canvas, app, remaining);
        } else {
            self.grid(canvas, app, remaining);
        }
    }

    fn topics(&mut self, canvas: &mut Canvas, app: &App, bounds: Rect, mut y: i32) -> i32 {
        let mut x = bounds.x;
        for (index, &(label, _)) in TOPICS.iter().enumerate() {
            let compact = bounds.w < 550;
            let font = if compact { 12 } else { 13 };
            let width = if compact { 17 } else { 20 };
            let wide = (self.ink.measure(Face::Medium, font, label) + width).min(bounds.w);
            if x > bounds.x && x + wide > bounds.right() {
                x = bounds.x;
                y += 34;
            }
            let chip = Rect::new(x, y, wide, 29);
            if chip.bottom() > bounds.bottom() {
                break;
            }
            self.chip(
                canvas,
                chip,
                label,
                index == app.topic,
                Action::Topic(index),
            );
            x += wide + 6;
        }
        y + 40
    }

    fn search_filters(&mut self, canvas: &mut Canvas, app: &App, bounds: Rect, y: i32) -> i32 {
        let mut x = bounds.x;
        for (label, filter) in [
            ("All", SearchFilter::All),
            ("Videos", SearchFilter::Videos),
            ("Shorts", SearchFilter::Shorts),
            ("Live", SearchFilter::Live),
        ] {
            let width = self.ink.measure(Face::Medium, 13, label) + 24;
            if x + width > bounds.right() {
                break;
            }
            let chip = Rect::new(x, y, width, 28);
            self.chip(
                canvas,
                chip,
                label,
                app.search_filter == filter,
                Action::SearchFilter(filter),
            );
            x += width + 7;
        }
        y + 39
    }

    fn chip(
        &mut self,
        canvas: &mut Canvas,
        bounds: Rect,
        label: &str,
        selected: bool,
        action: Action,
    ) {
        canvas.round(bounds, 9, if selected { TEXT } else { PANEL });
        self.ink.centered(
            canvas,
            bounds,
            13,
            Face::Medium,
            if selected { FIELD } else { TEXT },
            label,
        );
        self.hits.push((bounds, action));
    }

    fn grid(&mut self, canvas: &mut Canvas, app: &App, bounds: Rect) {
        let gap = if bounds.w >= 750 { 17 } else { 13 };
        let columns = match bounds.w {
            0..=343 => 1,
            344..=719 => 2,
            720..=1249 => 3,
            _ => 4,
        };
        self.columns = columns as usize;
        let wide = (bounds.w - (columns - 1) * gap) / columns;
        let image_height = (wide * 9 / 16).clamp(0, (bounds.h - 67).max(0));
        let card_height = image_height + 65;
        for (slot, (index, video)) in app.videos.iter().enumerate().skip(app.offset).enumerate() {
            let slot = slot as i32;
            let x = bounds.x + (slot % columns) * (wide + gap);
            let y = bounds.y + (slot / columns) * (card_height + gap);
            if y + card_height > bounds.bottom() {
                break;
            }
            let card = Rect::new(x, y, wide, card_height);
            let selected = app.selected == index && !app.editing;
            let thumb = Rect::new(x, y, wide, image_height);
            if selected {
                canvas.round(
                    Rect::new(x - 2, y - 2, wide + 4, image_height + 4),
                    10,
                    ACCENT,
                );
            }
            self.image(canvas, thumb, video);
            self.title_at(
                canvas,
                Rect::new(x + 1, y + image_height + 8, wide - 4, 39),
                &video.title,
                if wide >= 275 { 16 } else { 14 },
            );
            self.ink.text_fit(
                canvas,
                x + 1,
                y + image_height + 47,
                wide - 4,
                12,
                Face::Regular,
                MUTED,
                &video.channel,
            );
            self.hits.push((card, Action::Video(index)));
            self.visible.push(index);
        }
    }

    fn results(&mut self, canvas: &mut Canvas, app: &App, bounds: Rect) {
        // Size rows so at least four results show at once, even in a short window;
        // larger windows keep the full-size thumbnails.
        let widest = (bounds.w * 2 / 5).clamp(0, 282);
        let fit = ((bounds.h + 8) / 4 - 8).max(65);
        let height = (widest * 9 / 16 + 6).min(fit).max(65);
        let thumb_width = ((height - 6) * 16 / 9).min(widest);
        for (slot, (index, video)) in app.videos.iter().enumerate().skip(app.offset).enumerate() {
            let y = bounds.y + slot as i32 * (height + 8);
            if y + height > bounds.bottom() {
                break;
            }
            let row = Rect::new(bounds.x, y, bounds.w, height);
            let selected = app.selected == index && !app.editing;
            if selected {
                canvas.round(row, 9, CARD_HOVER);
            }
            self.image(
                canvas,
                Rect::new(row.x + 3, y + 3, thumb_width, height - 6),
                video,
            );
            let text_x = row.x + thumb_width + 19;
            let text_w = row.right() - text_x - 6;
            self.title_at(
                canvas,
                Rect::new(text_x, y + 6, text_w, 43),
                &video.title,
                if bounds.w >= 650 { 17 } else { 14 },
            );
            self.ink.text_fit(
                canvas,
                text_x,
                y + 46,
                text_w,
                12,
                Face::Regular,
                MUTED,
                &video.channel,
            );
            self.hits.push((row, Action::Video(index)));
            self.visible.push(index);
        }
    }

    fn title_at(&mut self, canvas: &mut Canvas, bounds: Rect, title: &str, size: i32) {
        let face = Face::SemiBold;
        if self.ink.measure(face, size, title) <= bounds.w {
            self.ink.text(
                canvas, bounds.x, bounds.y, bounds.w, size, face, TEXT, title,
            );
            return;
        }
        let mut line_end = 0;
        for (i, _) in title.match_indices(' ') {
            if self.ink.measure(face, size, &title[..i]) > bounds.w {
                break;
            }
            line_end = i;
        }
        if line_end == 0 {
            self.ink.text_fit(
                canvas, bounds.x, bounds.y, bounds.w, size, face, TEXT, title,
            );
            return;
        }
        self.ink.text(
            canvas,
            bounds.x,
            bounds.y,
            bounds.w,
            size,
            face,
            TEXT,
            &title[..line_end],
        );
        self.ink.text_fit(
            canvas,
            bounds.x,
            bounds.y + size + 3,
            bounds.w,
            size,
            face,
            TEXT,
            title[line_end..].trim_start(),
        );
    }

    fn image(&mut self, canvas: &mut Canvas, bounds: Rect, video: &Video) {
        if bounds.is_empty()
            || bounds.x < 0
            || bounds.y < 0
            || bounds.right() > canvas.w as i32
            || bounds.bottom() > canvas.h as i32
        {
            return;
        }
        if let Some(image) = &video.image {
            let (w, h) = (bounds.w as usize, bounds.h as usize);
            let crop_w = image.width.min(image.height.saturating_mul(w) / h).max(1);
            let crop_h = image.height.min(image.width.saturating_mul(h) / w).max(1);
            let source_x = (image.width - crop_w) / 2;
            let source_y = (image.height - crop_h) / 2;
            // Keep the thumbnail corners from painting over the rounded tile.
            const CORNER: [usize; 8] = [7, 4, 3, 2, 1, 1, 0, 0];
            for y in 0..h {
                let sy = (source_y + y * crop_h / h) * image.width;
                let dy = (bounds.y as usize + y) * canvas.w + bounds.x as usize;
                let edge = y.min(h - 1 - y);
                let margin = if w >= 16 && h >= 16 {
                    CORNER.get(edge).copied().unwrap_or(0)
                } else {
                    0
                };
                for x in margin..w - margin {
                    canvas.px[dy + x] = image.pixels[sy + source_x + x * crop_w / w] & 0x00ff_ffff;
                }
            }
        } else {
            canvas.round(bounds, 8, LINE);
            self.icon(canvas, bounds, "play", MUTED);
        }
        if video.live {
            let badge = Rect::new(bounds.right() - 42, bounds.bottom() - 23, 36, 17);
            canvas.round(badge, 4, ACCENT);
            self.ink
                .centered(canvas, badge, 10, Face::SemiBold, INK, "LIVE");
        } else if video.duration > 0 {
            let seconds = video.duration % 60;
            let minutes = video.duration / 60;
            let label = if minutes >= 60 {
                format!("{}:{:02}:{seconds:02}", minutes / 60, minutes % 60)
            } else {
                format!("{minutes}:{seconds:02}")
            };
            let wide = self.ink.measure(Face::Mono, 10, &label) + 10;
            let badge = Rect::new(bounds.right() - wide - 5, bounds.bottom() - 21, wide, 16);
            canvas.round(badge, 4, BACK);
            self.ink
                .centered(canvas, badge, 10, Face::Mono, TEXT, &label);
        }
    }

    fn icon(&mut self, canvas: &mut Canvas, bounds: Rect, name: &str, color: u32) {
        let mut palette = CandyPalette::noir();
        palette.text = color;
        palette.text_dim = color;
        icon_button(canvas, &mut self.ink, &palette, bounds, name, Touch::REST);
    }

    fn detail(&mut self, canvas: &mut Canvas, app: &App, bounds: Rect) {
        let Some((index, video)) = app
            .detail
            .and_then(|index| app.videos.get(index).map(|video| (index, video)))
        else {
            return;
        };
        let back = Rect::new(bounds.x, bounds.y + 8, 50, 25);
        self.button(canvas, back, "Back", Action::Back, false);
        let mut toolbar_end = bounds.right();
        if bounds.w >= 130 && !app.audio_only {
            let requested = format!("≤{}p", app.quality);
            let label =
                if let Some((height, fps)) = app.source_quality().filter(|_| bounds.w >= 420) {
                    let separator = if bounds.w >= 540 { " / " } else { "/" };
                    if fps > 0 {
                        format!("{height}p{fps}{separator}{requested}")
                    } else {
                        format!("{height}p{separator}{requested}")
                    }
                } else {
                    requested
                };
            let width = self.ink.measure(Face::Medium, 12, &label).max(43)
                + if bounds.w >= 540 { 18 } else { 10 };
            let quality = Rect::new(toolbar_end - width, back.y, width, back.h);
            self.button(canvas, quality, &label, Action::CycleQuality, false);
            toolbar_end = quality.x - 8;
            if bounds.w >= 320 && !video.live {
                let stream = Rect::new(toolbar_end - 63, back.y, 63, back.h);
                self.button(canvas, stream, "Stream", Action::Stream, false);
                toolbar_end = stream.x - 8;
            }
        }
        let top = back.bottom() + 10;
        let space = Rect::new(bounds.x, top, bounds.w, bounds.bottom() - top);
        let below_player = space.w >= 790 && space.h >= 500;
        let show_rail =
            space.w >= 660 && (video.live || !app.related.is_empty() || app.videos.len() > 1);
        let rail_width = if show_rail {
            (space.w / 4).clamp(225, 365)
        } else {
            0
        };
        let gap = if show_rail { 19 } else { 0 };
        let main = Rect::new(space.x, space.y, space.w - rail_width - gap, space.h);
        if !below_player {
            self.watch_tabs(
                canvas,
                app,
                Rect::new(
                    back.right() + 8,
                    back.y,
                    toolbar_end - back.right() - 8,
                    back.h,
                ),
                video.live && (!show_rail || app.detail_tab == DetailTab::Chat),
            );
            if app.detail_tab != DetailTab::Video {
                if app.detail_tab == DetailTab::Chat {
                    self.chat(canvas, app, space);
                } else {
                    self.detail_information(canvas, app, space, video, true);
                }
                return;
            }
        }
        self.visible.push(index);
        let player_active = app.inline_playback.is_some();
        let actions_height = if main.w >= 510 { 109 } else { 105 };
        let minimum_poster = (main.w * 9 / 16).min(MIN_WATCH_PICTURE + INLINE_CONTROLS);
        let show_actions = !player_active || main.h >= minimum_poster + actions_height;
        let player_room = main.h - if show_actions { actions_height } else { 0 };
        let info_room = if player_active {
            (player_room - minimum_poster).max(0)
        } else {
            player_room.max(0)
        };
        let overview_fits = if player_active {
            info_room >= 194
        } else {
            space.h >= 365
        };
        let compact_overview =
            !below_player && !video.live && overview_fits && app.detail_tab == DetailTab::Video;
        let info_height = if compact_overview {
            194
        } else if !below_player {
            0
        } else if app.detail_tab == DetailTab::Video {
            if video.live { 123 } else { 236 }
        } else if app.detail_tab == DetailTab::Details && !video.live {
            (space.h / 3).clamp(248, 280)
        } else {
            (space.h / 3).clamp(190, 280)
        };
        let poster_h = (main.w * 9 / 16).min((player_room - info_height.min(info_room)).max(0));
        if poster_h < 36 && !player_active {
            self.title_at(
                canvas,
                Rect::new(main.x, main.y, main.w, 40),
                &video.title,
                16,
            );
            let (label, action) = match &app.inline_playback {
                Some(state) if state.paused => ("Resume", Action::PauseResume),
                Some(_) => ("Pause", Action::PauseResume),
                None => ("Watch", Action::Play),
            };
            self.button(
                canvas,
                Rect::new(main.x, main.y + 45, 83, 29),
                label,
                action,
                true,
            );
            return;
        }
        let poster = Rect::new(main.x, main.y, main.w, poster_h);
        if let Some(playback) = app.inline_playback.as_ref() {
            let controls_h = INLINE_CONTROLS.min(poster_h / 2);
            let layout = InlineLayout {
                picture: Rect::new(poster.x, poster.y, poster.w, poster.h - controls_h),
                controls: Rect::new(poster.x, poster.bottom() - controls_h, poster.w, controls_h),
            };
            self.inline = Some(layout);
            self.inline_picture(
                canvas,
                layout,
                app.picture(),
                playback,
                app.audio_only,
                app.caption(),
                app.captions_on,
            );
        } else {
            self.image(canvas, poster, video);
            canvas.tint(poster, BACK, 38);
            self.hits.push((poster, Action::Play));
            self.pill(
                canvas,
                Rect::new(
                    poster.x + (poster.w - 105) / 2,
                    poster.y + (poster.h - 38) / 2,
                    105,
                    38,
                ),
                "Watch",
                Some("play"),
                Action::Play,
                true,
            );
        }

        let info_y = if show_actions {
            self.watch_actions(canvas, app, video, poster, player_active)
        } else {
            poster.bottom()
        };
        if below_player && main.bottom() - info_y > 50 {
            let tabs = Rect::new(main.x, info_y, main.w, 27);
            self.watch_tabs(canvas, app, tabs, video.live && !show_rail);
            let info = Rect::new(
                main.x,
                tabs.bottom() + 11,
                main.w,
                main.bottom() - tabs.bottom() - 11,
            );
            if app.detail_tab == DetailTab::Video {
                self.watch_overview(canvas, app, info, video.live);
            } else if app.detail_tab == DetailTab::Chat {
                self.chat(canvas, app, info);
            } else {
                self.detail_information(canvas, app, info, video, false);
            }
        }
        if compact_overview {
            self.watch_overview(
                canvas,
                app,
                Rect::new(main.x, info_y, main.w, main.bottom() - info_y),
                false,
            );
        }
        if show_rail {
            let rail = Rect::new(main.right() + gap, main.y, rail_width, main.h);
            if video.live {
                self.chat(canvas, app, rail);
            } else {
                self.related(canvas, app, rail, index);
            }
        }
    }

    fn watch_tabs(&mut self, canvas: &mut Canvas, app: &App, bounds: Rect, allow_chat: bool) {
        let mut x = bounds.x;
        for (tab, label) in [
            (DetailTab::Video, "Video"),
            (DetailTab::Details, "Details"),
            (DetailTab::Comments, "Comments"),
            (DetailTab::Chat, "Live chat"),
        ] {
            if tab == DetailTab::Chat && !allow_chat {
                continue;
            }
            let width = self.ink.measure(Face::Medium, 13, label) + 19;
            if x + width > bounds.right() {
                break;
            }
            self.chip(
                canvas,
                Rect::new(x, bounds.y, width, bounds.h),
                label,
                app.detail_tab == tab,
                Action::DetailTab(tab),
            );
            x += width + 6;
        }
    }

    fn watch_actions(
        &mut self,
        canvas: &mut Canvas,
        app: &App,
        video: &Video,
        poster: Rect,
        player_active: bool,
    ) -> i32 {
        let title_y = poster.bottom() + 8;
        self.ink.text_fit(
            canvas,
            poster.x,
            title_y,
            poster.w,
            if poster.w >= 540 { 21 } else { 17 },
            Face::SemiBold,
            TEXT,
            &video.title,
        );

        let creator_row_y = title_y + if poster.w >= 540 { 30 } else { 25 };
        let mut next_x = poster.x;
        if !video.channel.is_empty() {
            self.avatar(
                canvas,
                Rect::new(next_x, creator_row_y, 26, 26),
                &video.channel,
            );
            next_x += 34;
            let width = (poster.w / 3).min(210);
            self.ink.label(
                canvas,
                Rect::new(next_x, creator_row_y, width, 26),
                0,
                13,
                Face::SemiBold,
                TEXT,
                &video.channel,
            );
            next_x += self
                .ink
                .measure(Face::SemiBold, 13, &video.channel)
                .min(width)
                + 11;
        }
        if next_x + 63 <= poster.right() {
            self.pill(
                canvas,
                Rect::new(next_x, creator_row_y, 63, 26),
                "Follow",
                None,
                Action::Subscribe,
                true,
            );
            next_x += 72;
        }
        // Counts share the creator row where there's room. On a narrow panel the controls stay visible.
        for (label, value) in &app.metadata {
            let pretty = match label.as_str() {
                "Dislikes · Return YouTube Dislike" => "Dislikes",
                _ => label,
            };
            let text = format!("{pretty} {value}");
            let width = self.ink.measure(Face::Medium, 11, &text);
            if next_x + width > poster.right() {
                break;
            }
            self.ink.label(
                canvas,
                Rect::new(next_x, creator_row_y, width + 1, 26),
                0,
                11,
                Face::Medium,
                MUTED,
                &text,
            );
            next_x += width + 11;
        }
        let y = creator_row_y + 31;
        let mut x = poster.x;
        for (label, icon, action) in [
            ("Watch later", "pin", Action::Save),
            ("Favorite", "heart", Action::Favorite),
            ("Share", "link", Action::CopyLink),
            ("Download", "download", Action::Download),
        ] {
            let width = self.ink.measure(Face::Medium, 12, label) + 34;
            if x + width > poster.right() {
                break;
            }
            self.pill(
                canvas,
                Rect::new(x, y, width, 27),
                label,
                Some(icon),
                action,
                false,
            );
            x += width + 6;
        }
        let pad = if player_active { 11 } else { 13 };
        y + 27 + pad
    }

    fn watch_overview(&mut self, canvas: &mut Canvas, app: &App, bounds: Rect, live: bool) {
        let mut comments_y = bounds.y;
        if let Some((_, description)) = app.detail_rows.iter().find(|(key, _)| key == "description")
        {
            let height = bounds.h.min(if live { 77 } else { 61 });
            if height < 18 {
                return;
            }
            let card = Rect::new(bounds.x, bounds.y, bounds.w, height);
            canvas.round(card, 8, PANEL);
            let inner = card.inset(13, 10);
            self.paragraph(
                canvas,
                inner,
                description,
                (inner.h / 16).clamp(1, 3) as usize,
            );
            self.hits
                .push((card, Action::DetailTab(DetailTab::Details)));
            comments_y = card.bottom() + 11;
        }
        let comments_h = bounds.bottom() - comments_y;
        if !live && comments_h >= 75 {
            self.comments(
                canvas,
                app,
                Rect::new(bounds.x, comments_y, bounds.w, comments_h),
            );
        }
    }

    fn avatar(&mut self, canvas: &mut Canvas, bounds: Rect, name: &str) {
        let colors = [0x3e3b62, 0x61404e, 0x294d4a, 0x55482e, 0x3e4a64];
        let checksum = name
            .bytes()
            .fold(0usize, |sum, byte| sum.wrapping_add(byte as usize));
        canvas.round(bounds, bounds.h / 2, colors[checksum % colors.len()]);
        if let Some(letter) = name.trim_start_matches('@').chars().next() {
            let mut data = [0; 4];
            let text = letter
                .to_uppercase()
                .next()
                .unwrap_or(letter)
                .encode_utf8(&mut data);
            self.ink.centered(
                canvas,
                bounds,
                (bounds.h / 2).clamp(9, 14),
                Face::SemiBold,
                TEXT,
                text,
            );
        }
    }

    fn pill(
        &mut self,
        canvas: &mut Canvas,
        bounds: Rect,
        label: &str,
        icon: Option<&str>,
        action: Action,
        primary: bool,
    ) {
        canvas.round(bounds, bounds.h / 2, if primary { ACCENT } else { PANEL });
        let color = if primary { INK } else { TEXT };
        if let Some(icon) = icon {
            self.icon(
                canvas,
                Rect::new(bounds.x + 6, bounds.y, 22, bounds.h),
                icon,
                color,
            );
            self.ink
                .label(canvas, bounds, 28, 12, Face::Medium, color, label);
        } else {
            self.ink
                .centered(canvas, bounds, 12, Face::SemiBold, color, label);
        }
        self.hits.push((bounds, action));
    }

    fn chat(&mut self, canvas: &mut Canvas, app: &App, bounds: Rect) {
        if bounds.w < 130 || bounds.h < 89 {
            return;
        }
        canvas.ring(bounds, 11, 1, LINE, CHROME);
        let header = Rect::new(bounds.x + 12, bounds.y + 6, bounds.w - 24, 33);
        canvas.round(Rect::new(header.x, header.y + 13, 7, 7), 3, ACCENT);
        self.ink.label(
            canvas,
            Rect::new(header.x + 14, header.y, header.w - 108, header.h),
            0,
            15,
            Face::SemiBold,
            TEXT,
            "Live chat",
        );
        for (index, (mode, label)) in [(ChatMode::Top, "Top"), (ChatMode::All, "All")]
            .into_iter()
            .enumerate()
        {
            let chip = Rect::new(
                header.right() - 81 + index as i32 * 42,
                header.y + 4,
                39,
                26,
            );
            self.chip(
                canvas,
                chip,
                label,
                app.chat_mode == mode,
                Action::ChatMode(mode),
            );
        }
        canvas.hline(bounds.x + 1, header.bottom() + 4, bounds.w - 2, LINE);
        let footer_y = bounds.bottom() - 29;
        let start_y = header.bottom() + 12;
        let row_h = 53;
        let count = ((footer_y - start_y) / row_h).max(0) as usize;
        if app.live_chat.is_empty() {
            let status = if app.chat_status.is_empty() {
                "Waiting for public messages"
            } else {
                &app.chat_status
            };
            self.paragraph(
                canvas,
                Rect::new(bounds.x + 13, start_y, bounds.w - 26, 49),
                status,
                3,
            );
        } else {
            let skip = app.live_chat.len().saturating_sub(count);
            for (index, (author, message)) in app.live_chat.iter().skip(skip).enumerate() {
                let y = start_y + index as i32 * row_h;
                self.avatar(canvas, Rect::new(bounds.x + 12, y, 25, 25), author);
                let x = bounds.x + 46;
                let w = bounds.right() - x - 12;
                self.ink
                    .text_fit(canvas, x, y, w, 11, Face::SemiBold, MUTED, author);
                self.paragraph(canvas, Rect::new(x, y + 15, w, 32), message, 2);
            }
        }
        canvas.hline(bounds.x + 1, footer_y, bounds.w - 2, LINE);
        self.ink.label(
            canvas,
            Rect::new(bounds.x + 11, footer_y + 1, bounds.w - 23, 26),
            0,
            11,
            Face::Regular,
            MUTED,
            "Public chat · read only",
        );
    }

    fn inline_picture(
        &mut self,
        canvas: &mut Canvas,
        layout: InlineLayout,
        image: Option<(&[u32], usize, usize)>,
        playback: &PlaybackState,
        audio_only: bool,
        caption: Option<&str>,
        captions_on: bool,
    ) {
        self.inline_hits.clear();
        self.seek = None;
        let mut picture = layout.picture;
        if !picture.is_empty() {
            if let Some((pixels, width, height)) = image {
                blit_contained(canvas, picture, pixels, width, height);
                if let Some(caption) = caption {
                    self.caption(canvas, picture, layout.controls.y, caption);
                }
            } else {
                canvas.fill(picture, 0);
                self.ink.centered(
                    canvas,
                    picture,
                    13,
                    Face::Medium,
                    MUTED,
                    if audio_only {
                        "Audio only"
                    } else {
                        "Waiting for video"
                    },
                );
            }
            picture.h = (layout.controls.y - picture.y).min(picture.h);
            self.inline_hits.push((picture, Action::PauseResume));
        }
        self.inline_controls(canvas, layout.controls, playback, captions_on);
    }

    fn caption(&mut self, canvas: &mut Canvas, picture: Rect, controls_y: i32, text: &str) {
        let size = (picture.w / 38).clamp(12, 25);
        let line_height = self.ink.line_height(Face::Medium, size);
        let max_width = picture.w - 26;
        let lines: Vec<_> = text.lines().take(3).collect();
        let y = picture.bottom().min(controls_y) - line_height * lines.len() as i32 - 14;
        for (index, text) in lines.into_iter().enumerate() {
            let width = (self.ink.measure(Face::Medium, size, text) + 14).min(max_width);
            if width <= 0 {
                continue;
            }
            let bounds = Rect::new(
                picture.x + (picture.w - width) / 2,
                y + index as i32 * line_height,
                width,
                line_height,
            );
            if bounds.y < picture.y {
                continue;
            }
            canvas.tint(bounds, 0, 210);
            self.ink
                .centered(canvas, bounds, size, Face::Medium, TEXT, text);
        }
    }

    fn inline_controls(
        &mut self,
        canvas: &mut Canvas,
        bounds: Rect,
        playback: &PlaybackState,
        captions_on: bool,
    ) {
        if bounds.w < 30 || bounds.h < 20 {
            return;
        }
        let duration = playback.duration_ms;
        let progress = Rect::new(bounds.x + 10, bounds.y + 1, bounds.w - 20, 12);
        canvas.fill(bounds, CHROME);
        canvas.hline(bounds.x, bounds.y, bounds.w, LINE);
        if playback.seekable && duration > 0 && bounds.h >= 35 && !progress.is_empty() {
            let bar = Rect::new(progress.x, progress.y + 5, progress.w, 3);
            let seen = playback.position_ms.min(duration);
            let filled = (seen.saturating_mul(bar.w as u64) / duration) as i32;
            canvas.round(bar, 1, LINE);
            canvas.round(Rect::new(bar.x, bar.y, filled, bar.h), 1, ACCENT);
            let marker = (bar.x + filled - 3).clamp(bar.x, bar.right() - 6);
            canvas.round(Rect::new(marker, bar.y - 2, 6, 7), 3, ACCENT);
            self.seek = Some((progress, duration));
        }
        let button_h = (bounds.h - 16).clamp(14, 26);
        let y = bounds.bottom() - button_h - 3;
        let mut x = bounds.x + 7;
        for (icon, action) in [
            (
                if playback.paused { "play" } else { "pause" },
                Action::PauseResume,
            ),
            (
                if playback.muted {
                    "volume-off"
                } else {
                    "volume"
                },
                Action::ToggleMute,
            ),
            ("stop", Action::StopPlayback),
        ] {
            let button = Rect::new(x, y, 27, button_h);
            if button.right() + 28 >= bounds.right() {
                break;
            }
            canvas.round(button, 5, PANEL);
            self.icon(canvas, button, icon, TEXT);
            self.inline_hits.push((button, action));
            x += 31;
        }
        if x + 67 < bounds.right() {
            let cc = Rect::new(x, y, 28, button_h);
            canvas.round(cc, 5, if captions_on { ACCENT } else { PANEL });
            self.ink.centered(
                canvas,
                cc,
                11,
                Face::SemiBold,
                if captions_on { 0x101015 } else { TEXT },
                "CC",
            );
            self.inline_hits.push((cc, Action::ToggleCaptions));
            x += 32;
        }
        let enlarge = Rect::new(bounds.right() - 29, y, 24, button_h);
        canvas.round(enlarge, 5, PANEL);
        if playback.fullscreen {
            self.icon(canvas, enlarge, "close", TEXT);
        } else {
            let shape = Rect::new(
                enlarge.x + (enlarge.w - 13) / 2,
                enlarge.y + (enlarge.h - 13) / 2,
                13,
                13,
            );
            for y in [shape.y, shape.bottom() - 1] {
                canvas.hline(shape.x, y, 4, TEXT);
                canvas.hline(shape.right() - 4, y, 4, TEXT);
            }
            for x in [shape.x, shape.right() - 1] {
                canvas.vline(x, shape.y, 4, TEXT);
                canvas.vline(x, shape.bottom() - 4, 4, TEXT);
            }
        }
        self.inline_hits.push((enlarge, Action::ToggleFullscreen));

        let time = if playback.seekable && duration > 0 {
            format!(
                "{} / {}",
                clock_label(playback.position_ms),
                clock_label(duration)
            )
        } else if playback.seekable || duration > 0 {
            clock_label(playback.position_ms)
        } else {
            format!("Live  ·  {}", clock_label(playback.position_ms))
        };
        self.ink.label(
            canvas,
            Rect::new(x + 3, y, enlarge.x - x - 8, button_h),
            0,
            11,
            Face::Mono,
            MUTED,
            &time,
        );
    }

    fn detail_information(
        &mut self,
        canvas: &mut Canvas,
        app: &App,
        bounds: Rect,
        video: &Video,
        show_title: bool,
    ) {
        if show_title {
            self.ink.text_fit(
                canvas,
                bounds.x,
                bounds.y,
                bounds.w,
                19,
                Face::SemiBold,
                TEXT,
                &video.title,
            );
        }
        let y = bounds.y + if show_title { 31 } else { 0 };
        if app.detail_tab == DetailTab::Comments {
            self.comments(
                canvas,
                app,
                Rect::new(bounds.x, y, bounds.w, bounds.bottom() - y),
            );
            return;
        }
        if app.detail_rows.is_empty() {
            let message = if app.status.is_empty() {
                "No public video details are available."
            } else {
                &app.status
            };
            self.ink.text_fit(
                canvas,
                bounds.x,
                y,
                bounds.w,
                13,
                Face::Regular,
                MUTED,
                message,
            );
            return;
        }
        let mut y = y;
        if let Some((_, description)) = app.detail_rows.iter().find(|(key, _)| key == "description")
        {
            self.ink.text_fit(
                canvas,
                bounds.x,
                y,
                bounds.w,
                13,
                Face::SemiBold,
                TEXT,
                "Description",
            );
            self.paragraph(
                canvas,
                Rect::new(bounds.x, y + 23, bounds.w, 47),
                description,
                3,
            );
            y += 80;
        }
        let chapters: Vec<_> = app
            .detail_rows
            .iter()
            .filter(|(key, _)| key == "chapter")
            .filter_map(|(_, row)| {
                let (start, rest) = row.split_once('\t')?;
                let (_, name) = rest.split_once('\t')?;
                Some((start.parse::<u64>().ok()? / 1000, name))
            })
            .collect();
        if chapters.is_empty() && !video.live && bounds.bottom() - y >= 115 {
            self.comments(
                canvas,
                app,
                Rect::new(bounds.x, y, bounds.w, bounds.bottom() - y),
            );
        } else if !chapters.is_empty() && bounds.bottom() > y + 44 {
            self.ink.text_fit(
                canvas,
                bounds.x,
                y,
                bounds.w,
                13,
                Face::SemiBold,
                TEXT,
                "Chapters",
            );
            y += 22;
            let pager = bounds.bottom() - 26;
            let row_height = 23;
            let count = ((pager - y) / row_height).max(1) as usize;
            for (slot, &(start, title)) in chapters
                .iter()
                .skip(app.detail_offset)
                .take(count)
                .enumerate()
            {
                let row = Rect::new(
                    bounds.x,
                    y + slot as i32 * row_height,
                    bounds.w,
                    row_height - 2,
                );
                if row.bottom() > pager {
                    break;
                }
                canvas.round(row, 4, PANEL);
                let time = format!("{}:{:02}", start / 60, start % 60);
                self.ink.label(
                    canvas,
                    Rect::new(row.x, row.y, 66, row.h),
                    8,
                    11,
                    Face::Mono,
                    ACCENT,
                    &time,
                );
                self.ink.label(
                    canvas,
                    Rect::new(row.x + 68, row.y, row.w - 76, row.h),
                    0,
                    12,
                    Face::Medium,
                    TEXT,
                    title,
                );
            }
            self.pager(
                canvas,
                Rect::new(bounds.x, pager, bounds.w, 24),
                app.detail_offset,
                count,
                chapters.len(),
            );
        }
    }

    fn comments(&mut self, canvas: &mut Canvas, app: &App, bounds: Rect) {
        self.comments_bounds = Some(bounds);
        self.ink.text_fit(
            canvas,
            bounds.x,
            bounds.y + 4,
            bounds.w - 126,
            15,
            Face::SemiBold,
            TEXT,
            "Comments",
        );
        if bounds.w >= 185 {
            let right = bounds.right();
            for (label, chip, newest) in [
                ("Top", Rect::new(right - 114, bounds.y, 42, 25), false),
                ("Newest", Rect::new(right - 66, bounds.y, 66, 25), true),
            ] {
                if app.comments_new == newest {
                    canvas.round(chip, 8, TEXT);
                    self.ink
                        .centered(canvas, chip, 12, Face::SemiBold, FIELD, label);
                } else {
                    self.chip(canvas, chip, label, false, Action::ToggleCommentSort);
                }
            }
        }
        let rows: Vec<_> = app
            .detail_rows
            .iter()
            .filter(|(key, _)| key == "comment")
            .filter_map(|(_, value)| {
                let mut fields = value.splitn(5, '\t');
                let _id = fields.next()?;
                let parent = fields.next()?;
                let author = fields.next()?;
                let likes = fields.next()?;
                let text = fields.next()?;
                Some((parent, author, likes, text))
            })
            .collect();
        let start = bounds.y + 33;
        if rows.is_empty() {
            let message = if app.watch_details_loaded {
                "No public comments are available."
            } else {
                "Loading comments…"
            };
            self.ink.text_fit(
                canvas,
                bounds.x,
                start,
                bounds.w,
                13,
                Face::Regular,
                MUTED,
                message,
            );
            return;
        }
        let slot_height = 62;
        let pager = bounds.bottom() - 26;
        let count = ((pager - start) / slot_height).max(1) as usize;
        for (slot, &(parent, author, likes, text)) in
            rows.iter().skip(app.detail_offset).take(count).enumerate()
        {
            let indent = if parent.is_empty() || parent == "root" {
                0
            } else {
                17
            };
            let row = Rect::new(
                bounds.x + indent,
                start + slot as i32 * slot_height,
                bounds.w - indent,
                slot_height - 6,
            );
            if row.bottom() > pager {
                break;
            }
            self.avatar(canvas, Rect::new(row.x + 2, row.y + 3, 28, 28), author);
            let x = row.x + 40;
            let heading = match likes {
                "0" => author.into(),
                "1" => format!("{author}  ·  1 like"),
                _ => format!("{author}  ·  {likes} likes"),
            };
            self.ink.text_fit(
                canvas,
                x,
                row.y + 2,
                row.w - 44,
                12,
                Face::SemiBold,
                MUTED,
                &heading,
            );
            self.paragraph(canvas, Rect::new(x, row.y + 20, row.w - 44, 33), text, 2);
        }
        self.pager(
            canvas,
            Rect::new(bounds.x, pager, bounds.w, 24),
            app.detail_offset,
            count,
            rows.len(),
        );
    }

    fn paragraph(&mut self, canvas: &mut Canvas, bounds: Rect, mut text: &str, lines: usize) {
        for line in 0..lines {
            if text.is_empty() {
                break;
            }
            let y = bounds.y + line as i32 * 16;
            if line + 1 == lines || self.ink.measure(Face::Regular, 12, text) <= bounds.w {
                self.ink
                    .text_fit(canvas, bounds.x, y, bounds.w, 12, Face::Regular, TEXT, text);
                break;
            }
            let mut cut = 0;
            for (index, _) in text.match_indices(' ') {
                if self.ink.measure(Face::Regular, 12, &text[..index]) > bounds.w {
                    break;
                }
                cut = index;
            }
            if cut == 0 {
                self.ink
                    .text_fit(canvas, bounds.x, y, bounds.w, 12, Face::Regular, TEXT, text);
                break;
            }
            self.ink.text(
                canvas,
                bounds.x,
                y,
                bounds.w,
                12,
                Face::Regular,
                TEXT,
                &text[..cut],
            );
            text = text[cut..].trim_start();
        }
    }

    fn pager(
        &mut self,
        canvas: &mut Canvas,
        bounds: Rect,
        offset: usize,
        count: usize,
        total: usize,
    ) {
        if offset > 0 {
            self.button(
                canvas,
                Rect::new(bounds.x, bounds.y, 70, bounds.h),
                "Previous",
                Action::DetailScroll(-(count as isize)),
                false,
            );
        }
        if offset + count < total {
            self.button(
                canvas,
                Rect::new(bounds.x + 76, bounds.y, 62, bounds.h),
                "Next",
                Action::DetailScroll(count as isize),
                false,
            );
        }
    }

    fn related(&mut self, canvas: &mut Canvas, app: &App, bounds: Rect, current: usize) {
        self.ink.text_fit(
            canvas,
            bounds.x,
            bounds.y + 2,
            bounds.w,
            16,
            Face::SemiBold,
            TEXT,
            "Up next",
        );
        let thumb_w = (bounds.w * 43 / 100).clamp(92, 145);
        let thumb_h = thumb_w * 9 / 16;
        let row_h = thumb_h + 12;
        let rows = ((bounds.h - 29) / row_h).max(0) as usize;
        let use_related = !app.related.is_empty();
        let source = if use_related {
            &app.related
        } else {
            &app.videos
        };
        for (slot, (index, video)) in source
            .iter()
            .enumerate()
            .filter(|(index, _)| use_related || *index != current)
            .take(rows)
            .enumerate()
        {
            let row = Rect::new(
                bounds.x,
                bounds.y + 29 + slot as i32 * row_h,
                bounds.w,
                row_h - 4,
            );
            self.image(canvas, Rect::new(row.x, row.y, thumb_w, thumb_h), video);
            let text_x = row.x + thumb_w + 10;
            let text_w = row.right() - text_x - 2;
            self.title_at(
                canvas,
                Rect::new(text_x, row.y + 1, text_w, 40),
                &video.title,
                13,
            );
            if thumb_h >= 56 {
                self.ink.text_fit(
                    canvas,
                    text_x,
                    row.y + 37,
                    text_w,
                    11,
                    Face::Regular,
                    MUTED,
                    &video.channel,
                );
            }
            if use_related {
                self.hits.push((row, Action::Related(index)));
                self.visible_related.push(index);
            } else {
                self.hits.push((row, Action::Video(index)));
                self.visible.push(index);
            }
        }
    }

    fn button(
        &mut self,
        canvas: &mut Canvas,
        bounds: Rect,
        label: &str,
        action: Action,
        primary: bool,
    ) {
        canvas.round(bounds, 6, if primary { ACCENT } else { PANEL });
        self.ink.centered(
            canvas,
            bounds,
            12,
            Face::Medium,
            if primary { INK } else { TEXT },
            label,
        );
        self.hits.push((bounds, action));
    }

    fn settings(&mut self, canvas: &mut Canvas, app: &App, bounds: Rect) {
        let y = bounds.y + 16;
        self.ink.text_fit(
            canvas,
            bounds.x,
            y,
            bounds.w,
            22,
            Face::SemiBold,
            TEXT,
            "Settings",
        );
        self.ink.text_fit(
            canvas,
            bounds.x,
            y + 37,
            bounds.w,
            14,
            Face::SemiBold,
            MUTED,
            "Video services",
        );
        let options = [
            (
                "SponsorBlock",
                "Skip sponsored segments when available",
                Some(app.sponsorblock),
                Action::ToggleSponsorBlock,
            ),
            (
                "DeArrow",
                "Use community video branding when available",
                Some(app.dearrow),
                Action::ToggleDeArrow,
            ),
            (
                "Audio only",
                "Play audio without fetching a video track",
                Some(app.audio_only),
                Action::ToggleAudio,
            ),
            (
                "Video quality",
                "Maximum source resolution",
                None,
                Action::CycleQuality,
            ),
            (
                "High-resolution output",
                "Render up to 1080p when the playback window is large enough",
                Some(app.high_resolution),
                Action::ToggleHighResolution,
            ),
        ];
        let first_y = y + 62;
        let gap = 7;
        let rows = options.len() as i32;
        let row_height = ((bounds.bottom() - first_y - gap * (rows - 1)) / rows).clamp(27, 61);
        for (index, (label, detail, enabled, action)) in options.into_iter().enumerate() {
            let row = Rect::new(
                bounds.x,
                first_y + index as i32 * (row_height + gap),
                bounds.w,
                row_height,
            );
            if row.bottom() > bounds.bottom() {
                break;
            }
            canvas.ring(row, 9, 1, LINE, PANEL);
            let text = Rect::new(
                row.x,
                row.y,
                row.w - 72,
                if row_height >= 47 { 28 } else { row_height },
            );
            self.ink
                .label(canvas, text, 12, 14, Face::SemiBold, TEXT, label);
            if row_height >= 47 {
                self.ink.text_fit(
                    canvas,
                    row.x + 12,
                    row.y + 27,
                    row.w - 80,
                    12,
                    Face::Regular,
                    MUTED,
                    detail,
                );
            }
            let control = Rect::new(row.right() - 61, row.y + (row_height - 23) / 2, 48, 23);
            if let Some(enabled) = enabled {
                canvas.round(control, 11, if enabled { ACCENT } else { LINE });
                let dot = Rect::new(
                    control.x + if enabled { 27 } else { 4 },
                    control.y + 3,
                    17,
                    17,
                );
                canvas.round(dot, 8, if enabled { INK } else { MUTED });
            } else {
                canvas.round(control, 6, LINE);
                let label = format!("{}p", app.quality);
                self.ink
                    .centered(canvas, control, 11, Face::SemiBold, TEXT, &label);
            }
            self.hits.push((row, action));
        }
    }

    fn footer(&mut self, canvas: &mut Canvas, app: &App, width: i32, height: i32) {
        let bounds = Rect::new(0, height - FOOTER, width, FOOTER);
        canvas.fill(bounds, CHROME);
        canvas.hline(0, bounds.y, width, LINE);
        let media_quality =
            app.source_quality()
                .zip(app.picture())
                .map(|((source, _), (_, w, h))| {
                    format!("Source {source}p · Video buffer {w}×{h} · F to fill the window")
                });
        let text = if !app.status.is_empty() {
            app.status.as_str()
        } else if app.editing {
            "Enter to search · Esc to leave search"
        } else if let Some(quality) = media_quality.as_deref() {
            quality
        } else if app.inline_playback.is_some() {
            "Space to pause or play · M to mute · F to fill the window"
        } else if app.page == Page::Detail {
            "Enter to watch · Esc to return"
        } else {
            "Enter to open · Ctrl+F to search · Right-click a video to save"
        };
        self.ink.label(
            canvas,
            bounds.inset(12, 0),
            0,
            11,
            Face::Medium,
            MUTED,
            text,
        );
    }
}

fn clock_label(milliseconds: u64) -> alloc::string::String {
    let seconds = milliseconds / 1000;
    let minutes = seconds / 60;
    if minutes < 60 {
        format!("{minutes}:{:02}", seconds % 60)
    } else {
        format!("{}:{:02}:{:02}", minutes / 60, minutes % 60, seconds % 60)
    }
}

fn blit_contained(
    canvas: &mut Canvas,
    bounds: Rect,
    pixels: &[u32],
    source_w: usize,
    source_h: usize,
) {
    if source_w == 0
        || source_h == 0
        || source_w.saturating_mul(source_h) > pixels.len()
        || bounds.is_empty()
        || bounds.x < 0
        || bounds.y < 0
        || bounds.right() > canvas.w as i32
        || bounds.bottom() > canvas.h as i32
    {
        canvas.fill(bounds, 0);
        return;
    }
    let (width, height) = (bounds.w as usize, bounds.h as usize);
    let fit_width = width.min(height.saturating_mul(source_w) / source_h).max(1);
    let fit_height = height.min(width.saturating_mul(source_h) / source_w).max(1);
    let x = bounds.x as usize + (width - fit_width) / 2;
    let y = bounds.y as usize + (height - fit_height) / 2;
    if fit_width < width || fit_height < height {
        canvas.fill(bounds, 0);
    }
    let x_step = ((source_w as u64) << 16) / fit_width as u64;
    let y_step = ((source_h as u64) << 16) / fit_height as u64;
    for row in 0..fit_height {
        let source = ((row as u64 * y_step) >> 16) as usize * source_w;
        let dest = (y + row) * canvas.w + x;
        let row_pixels = &mut canvas.px[dest..dest + fit_width];
        for (column, pixel) in row_pixels.iter_mut().enumerate() {
            let index = source + ((column as u64 * x_step) >> 16) as usize;
            *pixel = pixels[index] & 0x00ff_ffff;
        }
    }
}

fn search_bounds(side: i32, width: i32) -> Option<(Rect, Rect)> {
    let pre = if width >= 550 {
        (side + PAD).max(174)
    } else {
        side + PAD
    };
    let post = if width >= 815 { 124 } else { PAD };
    let free = width - pre - post;
    let total_width = free.min(735);
    if total_width <= 50 {
        return None;
    }
    let left = pre + (free - total_width) / 2;
    let submit_w = if total_width < 210 { 37 } else { 55 };
    let field = Rect::new(left, 12, total_width - submit_w, 38);
    let submit = Rect::new(field.right(), 12, submit_w, 38);
    Some((field, submit))
}

fn page_title(page: Page) -> &'static str {
    PAGES
        .iter()
        .find_map(|&(item, label, _)| (item == page).then_some(label))
        .unwrap_or("Search results")
}

fn empty_text(page: Page) -> &'static str {
    match page {
        Page::History => "Videos you watch will appear here.",
        Page::WatchLater => "Save a video to watch it later.",
        Page::Favorites => "Your favorite videos will appear here.",
        Page::Subscriptions => "Subscribed channels will appear here.",
        Page::Playlists => "Paste a YouTube playlist link to browse its videos.",
        Page::Downloads => "Downloaded videos will appear here.",
        _ => "Try a search or paste a YouTube link.",
    }
}
