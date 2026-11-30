//! AppKit hosts the window; QuickJS, layout, painting and WebGL run here.
use super::{
    browser::{
        youtube_comments::Comments,
        youtube_gallery::{watch_id, Gallery, WatchDetails},
        History,
    },
    source::NAV_PENDING,
};
use sex_js::document::{HistoryRequest, PageHistory};
use sex_js::{Document, Script};
use sex_web::sex_html::layout::{Item, Page};
use sex_web::{sex_html, Fonts, Target};
use std::io::{self, BufRead, Write};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};

pub(super) enum Navigation {
    To(String),
    Reload,
    Quit,
}

pub(super) struct Viewer {
    events: Receiver<String>,
    queued_input: Option<String>,
    output: io::BufWriter<io::Stdout>,
    pub size: (i32, i32),
    backing_scale: Option<i32>,
    announced: Option<((i32, i32), i32)>,
    pub action: Option<Navigation>,
    pub history: History,
    pub(super) gallery: Gallery,
    pub(super) comments: Comments,
    watch_details: Option<WatchDetails>,
    metadata_painted: bool,
    pub storage: std::rc::Rc<std::cell::RefCell<sex_js::storage::WebStorage>>,
    pixels: Vec<u32>,
    timeline: sex_html::Timeline,
    title: Option<String>,
    first_frame: bool,
    animating: bool,
    native_video: bool,
    open_watch_page: bool,
    pub load_failed: bool,
    scroll: i32,
    height: i32,
    pressed_link: Option<String>,
}

impl Viewer {
    pub(super) fn new(size: (i32, i32), url: String) -> Self {
        let (sender, events) = mpsc::channel();
        std::thread::spawn(move || {
            for line in io::stdin().lock().lines().map_while(Result::ok) {
                if is_navigation(&line) {
                    NAV_PENDING.fetch_add(1, Ordering::Release);
                }
                if sender.send(line).is_err() {
                    return;
                }
            }
            NAV_PENDING.fetch_add(1, Ordering::Release);
            let _ = sender.send("quit".into());
        });
        Self {
            events,
            queued_input: None,
            output: io::BufWriter::new(io::stdout()),
            size,
            backing_scale: std::env::var("SITE_MAC_BACKING_SCALE")
                .ok()
                .and_then(|scale| parse_scale(&scale)),
            announced: None,
            action: None,
            history: History::new(url),
            gallery: Gallery::default(),
            comments: Comments::default(),
            watch_details: None,
            metadata_painted: false,
            storage: Default::default(),
            pixels: Vec::new(),
            timeline: sex_html::Timeline::starting_at(0),
            title: None,
            first_frame: true,
            animating: false,
            native_video: false,
            open_watch_page: false,
            load_failed: false,
            scroll: 0,
            height: 0,
            pressed_link: None,
        }
    }

    pub(super) fn message(&mut self, kind: u8, data: &[u8]) {
        if packet(&mut self.output, kind, data).is_err() {
            self.action = Some(Navigation::Quit);
        }
    }

    pub(super) fn begin(&mut self) {
        self.gallery.clear();
        self.comments.clear();
        self.open_watch_page = false;
        self.watch_details = None;
        self.metadata_painted = false;
        self.title = None;
        self.first_frame = true;
        self.animating = false;
        self.scroll = 0;
        self.pressed_link = None;
        self.timeline = sex_html::Timeline::starting_at(0);
    }

    pub(super) fn input(&mut self, script: &mut Script<Document>) -> bool {
        self.apply_history(script);
        if self.action.is_some() {
            return false;
        }
        while let Some(line) = self
            .queued_input
            .take()
            .or_else(|| self.events.try_recv().ok())
        {
            if is_navigation(&line) {
                NAV_PENDING.fetch_sub(1, Ordering::AcqRel);
            }
            let fields: Vec<_> = line.split('\t').collect();
            match fields.as_slice() {
                ["watch-comments", id] => {
                    if let Some(packet) = self.comments.open(id) {
                        self.message(b'C', packet.as_bytes());
                    }
                }
                ["watch-webpage", id]
                    if watch_id(&self.history.current().url) == Some(*id)
                        || self.history.current().url == *id
                            && self.history.current().url.contains("/results?") =>
                {
                    self.open_watch_page = true;
                }
                ["host-location", url]
                    if super::browser::google_page(&self.history.current().url)
                        && super::browser::google_page(url) =>
                {
                    self.history.replace((*url).to_owned(), 0);
                    script.page_mut().url = (*url).to_owned();
                }
                ["video-pane", active @ ("0" | "1")] => {
                    self.native_video = *active == "1";
                    script.page_mut().dirty = true;
                }
                ["quit"] => self.action = Some(Navigation::Quit),
                ["navigate", url] => self.action = Some(Navigation::To(url.to_string())),
                ["back"] => self.traverse(script, -1),
                ["forward"] => self.traverse(script, 1),
                ["reload"] => self.action = Some(Navigation::Reload),
                ["resize", w, h] => self.resize(script, w, h, self.backing_scale),
                ["resize", w, h, scale] if self.backing_scale.is_some() => {
                    if let Some(scale) = parse_scale(scale) {
                        self.resize(script, w, h, Some(scale));
                    }
                }
                ["mouse", kind, x, y, button, buttons, steps] => {
                    let (Ok(px), Ok(py)) = (x.parse(), y.parse::<i32>()) else {
                        continue;
                    };
                    let hit = script.page().node_at(px, py.saturating_add(self.scroll));
                    let mut element = hit;
                    let dom = &script.page().dom;
                    let mut link = None;
                    while let Some(n) = element {
                        if dom.tag(n) == Some("a") {
                            link = dom.attr(n, "href").map(str::to_owned);
                            break;
                        }
                        element = dom.nodes[n].parent;
                    }
                    script.page_mut().dirty = true;
                    script.page_mut().dom.hover = if *kind == "leave" { None } else { hit };
                    let node = hit.map(|n| n.to_string()).unwrap_or_default();
                    let handled = script
                        .dispatch(&format!(
                            "mouse\t{kind}\t{node}\t{x}\t{y}\t{button}\t{buttons}\t{steps}"
                        ))
                        .is_ok_and(|value| value == 1);
                    if *button == "0" && *kind == "down" {
                        self.pressed_link = link.clone();
                    }
                    if *button == "0"
                        && *kind == "up"
                        && self.pressed_link.take() == link
                        && !handled
                    {
                        if let Some(href) = link {
                            if let Some(url) = sex_html::url::resolve(&script.page().url, &href) {
                                self.action = Some(Navigation::To(url));
                            }
                        }
                    }
                    if *kind == "wheel" && !handled {
                        let distance = steps.parse::<i32>().unwrap_or(0).saturating_mul(64);
                        self.scroll = self
                            .scroll
                            .saturating_sub(distance)
                            .clamp(0, (self.height - self.size.1).max(0));
                        let _ = script.dispatch(&format!("scroll\t{}", self.scroll));
                    }
                }
                ["key", ..] => {
                    let _ = script.dispatch(&line);
                }
                _ => {}
            }
            if self.action.is_none() {
                self.apply_history(script);
            }
            if self.action.is_some() {
                return false;
            }
        }
        if let Some(reply) = self.gallery.poll() {
            if let Some(details) = reply.details {
                self.publish_watch_details(details);
                script.page_mut().dirty = true;
            }
            if let Some(gallery) = reply.gallery {
                self.message(b'G', gallery.as_bytes());
            }
        }
        if let Some(packet) = self.comments.poll() {
            self.message(b'C', packet.as_bytes());
        }
        self.action.is_none()
    }

    pub(super) fn publish_watch_details(&mut self, details: WatchDetails) {
        if self.watch_details.is_none()
            && watch_id(&self.history.current().url) == Some(&details.id)
        {
            self.message(b'I', details.packet().as_bytes());
            self.watch_details = Some(details);
        }
    }

    pub(super) fn has_watch_details(&self) -> bool {
        self.watch_details.is_some()
    }

    /// Serve the native watch controls from the already-fetched document. Enter
    /// the full renderer when the user opens the webpage, reusing the same HTML.
    pub(super) fn wait_for_host_page(&mut self, url: &str) {
        self.message(b'S', b"ready");
        // The empty document lets history, input and background requests use the
        // usual event loop without running the site's bootstrap or laying it out.
        let doc = Document::new(sex_html::parse::parse(""), url, self.size, super::clock);
        let Ok(mut controls) = Script::new(doc, sex_js::Limits::default()) else {
            return;
        };
        self.configure_script(&mut controls);
        while self.input(&mut controls) && !self.open_watch_page {
            // An idle native tab blocks until input. Only in-flight network jobs
            // need a short timeout so their results can be pumped to AppKit.
            self.queued_input = if self.gallery.busy() || self.comments.busy() {
                match self
                    .events
                    .recv_timeout(std::time::Duration::from_millis(32))
                {
                    Ok(line) => Some(line),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => Some("quit".into()),
                }
            } else {
                Some(self.events.recv().unwrap_or_else(|_| "quit".into()))
            };
        }
        if self.action.is_none() {
            self.message(b'S', b"loading");
        }
    }

    pub(super) fn announce_history(&mut self) {
        let url = self.history.current().url.clone();
        self.message(b'U', url.as_bytes());
        self.message(
            b'H',
            &[
                b'0' + (self.history.cursor > 0) as u8,
                b'0' + (self.history.cursor + 1 < self.history.len()) as u8,
            ],
        );
    }

    fn apply_history(&mut self, script: &mut Script<Document>) {
        let requests = script
            .page_mut()
            .history
            .as_mut()
            .map(PageHistory::take_requests)
            .unwrap_or_default();
        let mut traversals = Vec::new();
        let mut changed = false;
        for request in requests {
            match request {
                HistoryRequest::Push(url, state) => {
                    let forgotten = self.history.push(url, state);
                    if !forgotten.is_empty() {
                        let mut message = String::from("history-forget");
                        for id in forgotten {
                            message.push_str(&format!("\t{id}"));
                        }
                        let _ = script.dispatch(&message);
                    }
                    changed = true;
                }
                HistoryRequest::Replace(url, state) => {
                    self.history.replace(url, state);
                    changed = true;
                }
                HistoryRequest::Go(delta) => traversals.push(delta),
            }
        }
        if changed {
            self.announce_same_document();
        }
        for delta in traversals {
            self.traverse(script, delta);
            if self.action.is_some() {
                break;
            }
        }
    }

    fn announce_same_document(&mut self) {
        self.announce_history();
        self.comments.location_changed(&self.history.current().url);
        if self.gallery.location_changed(&self.history.current().url) {
            self.watch_details = None;
            self.metadata_painted = false;
            self.message(b'G', b"[]");
        }
    }

    fn traverse(&mut self, script: &mut Script<Document>, delta: isize) {
        if delta == 0 {
            self.action = Some(Navigation::Reload);
            return;
        }
        match self.history.traverse(delta) {
            None => {}
            Some(false) => self.action = Some(Navigation::Reload),
            Some(true) => {
                let entry = self.history.current();
                script.page_mut().url.clone_from(&entry.url);
                if let Some(history) = &mut script.page_mut().history {
                    history.set_position(self.history.cursor, self.history.len());
                }
                let state = entry.state;
                self.announce_same_document();
                let _ = script.dispatch(&format!("history-traverse\t{state}"));
            }
        }
    }

    fn scale(&self) -> i32 {
        let requested = self.backing_scale.unwrap_or(1);
        let (w, h) = self.size;
        if valid_size(w * requested, h * requested) {
            requested
        } else {
            1
        }
    }

    pub(super) fn configure_script(&self, script: &mut Script<Document>) {
        script.page_mut().history = Some(PageHistory::new(self.history.cursor, self.history.len()));
        if self.backing_scale.is_some() {
            let _ = script.eval(
                &format!("window.devicePixelRatio = {}", self.scale()),
                "mac-viewport.js",
            );
        }
    }

    fn resize(
        &mut self,
        script: &mut Script<Document>,
        w: &str,
        h: &str,
        backing_scale: Option<i32>,
    ) {
        let (Ok(w), Ok(h)) = (w.parse(), h.parse()) else {
            return;
        };
        if !valid_size(w, h) {
            return;
        }
        let old_size = self.size;
        let old_scale = self.scale();
        self.size = (w, h);
        self.backing_scale = backing_scale;
        let scale_changed = old_scale != self.scale();
        if scale_changed {
            self.configure_script(script);
        }
        if old_size != self.size || scale_changed {
            script.page_mut().dirty = true;
            script.page_mut().viewport = self.size;
            let _ = script.dispatch("resize");
        }
    }

    pub(super) fn draw(
        &mut self,
        script: &mut Script<Document>,
        fonts: &mut Fonts,
        sheets: &[String],
        now_ms: u64,
        pixels_changed: bool,
    ) -> bool {
        if !self.first_frame && !self.animating && !script.page().dirty && !pixels_changed {
            return true;
        }
        let (w, h) = self.size;
        let mut refs: Vec<_> = sheets.iter().map(String::as_str).collect();
        if self.native_video
            && super::browser::youtube_gallery::watch_id(&script.page().url).is_some()
        {
            // The host has attached the watch video above this document. Keep
            // the description, comments, links, and controls for the rest of the page.
            refs.push("ytd-watch-flexy #player-container-outer, ytd-watch-flexy #full-bleed-container, ytd-watch-flexy #player-theater-container, ytd-watch-flexy #player, ytd-player, #movie_player {display:none !important}");
        }
        let (styles, animating) =
            sex_html::styles_at(&script.page().dom, &refs, w, h, now_ms, &mut self.timeline);
        self.animating = animating;
        let mut page = sex_html::layout::layout_in(&script.page().dom, &styles, w, h, fonts);
        let doc = script.page_mut();
        doc.dirty = false;
        doc.set_boxes(&page.boxes);
        doc.set_pointer_styles(&styles);
        doc.set_layers(&page.layers);
        self.height = page.height;
        if self.title.as_deref() != Some(page.title.as_str()) {
            self.message(b'T', page.title.as_bytes());
            self.title = Some(std::mem::take(&mut page.title));
        }
        let visible_metadata = (!self.metadata_painted)
            .then(|| self.watch_details.as_ref())
            .flatten()
            .filter(|details| {
                watch_id(&doc.url) == Some(details.id.as_str())
                    && details.metadata_visible(&doc.dom, &page, self.size, self.scroll)
            })
            .map(|details| details.id.clone());
        let scale = self.scale();
        let (pixel_w, pixel_h) = (w * scale, h * scale);
        if scale > 1 {
            scale_paint_geometry(&mut page, scale);
        }
        self.pixels.resize((pixel_w * pixel_h) as usize, 0);
        sex_web::paint(
            &page,
            fonts,
            &mut Target {
                pixels: &mut self.pixels,
                width: pixel_w,
                height: pixel_h,
                scroll: self.scroll.saturating_mul(scale),
                top: 0,
                premul: false,
                clip: None,
                stride: pixel_w,
            },
            None,
        );
        let dimensions = (self.size, scale);
        if self.announced != Some(dimensions) {
            let mut dims = pixel_w.to_le_bytes().to_vec();
            dims.extend(pixel_h.to_le_bytes());
            if self.backing_scale.is_some() {
                dims.extend(w.to_le_bytes());
                dims.extend(h.to_le_bytes());
            }
            self.message(b'D', &dims);
            self.announced = Some(dimensions);
        }
        // AppKit consumes little-endian 0xAARRGGBB pixels on this same host.
        let bytes = unsafe {
            std::slice::from_raw_parts(self.pixels.as_ptr().cast::<u8>(), self.pixels.len() * 4)
        };
        if packet(&mut self.output, b'F', bytes).is_err() {
            self.action = Some(Navigation::Quit);
        } else if let Some(id) = visible_metadata {
            self.metadata_painted = true;
            self.message(b'J', id.as_bytes());
        }
        if self.first_frame {
            self.first_frame = false;
            self.message(b'S', if self.load_failed { b"error" } else { b"ready" });
        }
        self.action.is_none()
    }
}
// CSS layout and DOM hit testing use points. Only the display list and its paint
// metadata need to use the backing buffer's coordinate space.
fn scale_paint_geometry(page: &mut Page, scale: i32) {
    let scale_pixels = |values: &mut [&mut i32]| {
        for value in values {
            **value = value.saturating_mul(scale);
        }
    };
    for item in &mut page.items {
        match item {
            Item::Rect {
                x, y, w, h, radius, ..
            } => scale_pixels(&mut [x, y, w, h, radius]),
            Item::Image { x, y, w, h, .. } => scale_pixels(&mut [x, y, w, h]),
            Item::Bullet { x, y, size, .. } => scale_pixels(&mut [x, y, size]),
            Item::Text {
                x, baseline, font, ..
            } => scale_pixels(&mut [x, baseline, &mut font.size]),
        }
    }
    for rect in page.clips.iter_mut().chain(&mut page.stickies) {
        for value in rect {
            *value = value.saturating_mul(scale);
        }
    }
    for matrix in &mut page.transforms {
        matrix[4] *= scale as f32;
        matrix[5] *= scale as f32;
    }
}

fn parse_scale(value: &str) -> Option<i32> {
    value.parse().ok().filter(|scale| (1..=2).contains(scale))
}

pub(super) fn valid_size(w: i32, h: i32) -> bool {
    (1..=8192).contains(&w) && (1..=8192).contains(&h) && i64::from(w) * i64::from(h) <= 16_777_216
}

fn packet(out: &mut impl Write, kind: u8, data: &[u8]) -> io::Result<()> {
    out.write_all(&[kind])?;
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(data)?;
    out.flush()
}

fn is_navigation(line: &str) -> bool {
    matches!(line, "quit" | "back" | "forward" | "reload") || line.starts_with("navigate\t")
}
