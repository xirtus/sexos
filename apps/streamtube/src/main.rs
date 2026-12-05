// SPDX-License-Identifier: GPL-3.0-only
#![no_std]
#![no_main]

extern crate alloc;

mod captions;
mod fullscreen_ui;
mod launch;
mod native;
mod player;
mod redirect;
mod ui;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write;
use sex_app::{Event, Nav, Window, clipboard, files, net};
use sex_pdx::app_key::Key;
use sex_pdx::app_pointer::{Kind, Pointer};
use ui::{Action, ChatMode, DetailTab, PlaybackState, SearchFilter, Ui};

const DEMO: &str = "aqz-KE-bpKQ";
const MAX_QUERY: usize = 150;
const MAX_LIBRARY: usize = 32;
const SEGMENT_MS: u64 = 30_000;
const TOPICS: &[(&str, &str)] = &[
    ("Popular", "popular youtube videos this week"),
    ("Music", "official music videos new releases"),
    ("Gaming", "gaming video game trailers"),
    ("News", "latest news headlines"),
    ("Sports", "sports highlights this week"),
    ("Live", "live now news music"),
    ("Science", "science and technology documentaries"),
    ("Learning", "learn software engineering tutorials"),
];

#[derive(Clone, Copy, Eq, PartialEq)]
enum Page {
    Home,
    Search,
    Shorts,
    Subscriptions,
    Playlists,
    History,
    WatchLater,
    Favorites,
    Downloads,
    Settings,
    Detail,
}

#[derive(Clone)]
struct Video {
    id: String,
    title: String,
    channel: String,
    duration: u32,
    channel_id: String,
    live: bool,
    short: bool,
    image: Option<sex_image::Image>,
    thumb_attempted: bool,
}

impl Video {
    fn direct(id: &str) -> Self {
        Self {
            id: id.into(),
            title: if id == DEMO {
                "Big Buck Bunny".into()
            } else {
                id.into()
            },
            channel: String::new(),
            duration: 0,
            channel_id: String::new(),
            live: false,
            short: false,
            image: None,
            thumb_attempted: false,
        }
    }

    fn from_row(row: &str) -> Option<Self> {
        let mut fields = row.split('\t');
        let id = fields.next()?;
        let title = fields.next()?;
        let channel = fields.next()?;
        let duration = fields.next()?.parse().ok()?;
        if !valid_id(id) || title.is_empty() {
            return None;
        }
        Some(Self {
            id: id.into(),
            title: title.into(),
            channel: channel.into(),
            duration,
            channel_id: fields.next().unwrap_or_default().into(),
            live: fields.next() == Some("live"),
            short: fields.next() == Some("short"),
            image: None,
            thumb_attempted: false,
        })
    }

    fn from_found(row: native::Found) -> Self {
        Self {
            id: row.id,
            title: row.title,
            channel: row.channel,
            duration: row.seconds,
            channel_id: row.channel_id,
            live: row.live,
            short: row.short,
            image: None,
            thumb_attempted: false,
        }
    }

    fn copy_metadata(&self) -> Self {
        Self {
            id: self.id.clone(),
            title: self.title.clone(),
            channel: self.channel.clone(),
            duration: self.duration,
            channel_id: self.channel_id.clone(),
            live: self.live,
            short: self.short,
            image: None,
            thumb_attempted: false,
        }
    }
}

struct PendingMedia {
    video: Video,
    next_check: u64,
    deadline: u64,
    download: bool,
    stream: Option<StreamPosition>,
    quality: u16,
}

#[derive(Clone, Copy, Default)]
struct StreamPosition {
    at: u64,
    total: u64,
    fullscreen: bool,
    muted: bool,
    paused: bool,
}

impl StreamPosition {
    fn segment(self) -> u64 {
        self.at / SEGMENT_MS
    }
    fn offset(self) -> u64 {
        self.segment() * SEGMENT_MS
    }
    fn next(self) -> Option<u64> {
        let next = self.offset() + SEGMENT_MS;
        (next < self.total).then_some(next)
    }
}

struct ActiveStream {
    video: Video,
    position: StreamPosition,
    quality: u16,
    prefetch_at: Option<u64>,
}

struct Transfer {
    video: Video,
    path: String,
    next: u64,
    options: String,
    audio_only: bool,
    /// Standalone: the media address, the sound track still to fetch after it,
    /// the saved file's name, and the range request in flight.
    url: Option<String>,
    then: Option<String>,
    name: String,
    exchange: Option<net::Exchange>,
}

#[derive(Clone, Copy)]
enum Auxiliary {
    Metadata,
    Related,
    RelatedThumb(usize),
    Chat,
    Details,
    Captions,
    Transcript,
    /// A page of comments, standalone only (the bridge sends them with the details).
    Comments,
    /// DeArrow's community title, standalone only.
    Branding,
    /// SponsorBlock's skip intervals, standalone only.
    Segments,
}

struct AuxiliaryRequest {
    kind: Auxiliary,
    video_id: String,
    exchange: net::Exchange,
}

struct NativeRequest {
    exchange: net::Exchange,
    video: Option<Video>,
    url: String,
    body: Option<String>,
    redirects: u8,
    /// A further page of search results: append instead of replacing.
    append: bool,
    started: u64,
    /// A player answer that starts a download instead of playback.
    download: bool,
}

/// A small public fetch that runs beside playback and search: a thumbnail or the
/// search suggestions for one query.
struct SideRequest {
    key: String,
    exchange: net::Exchange,
}

struct App {
    page: Page,
    query: String,
    editing: bool,
    suggestions: Vec<String>,
    suggested_query: String,
    suggest_at: u64,
    status: String,
    topic: usize,
    selected: usize,
    offset: usize,
    videos: Vec<Video>,
    search_results: Vec<Video>,
    search_filter: SearchFilter,
    related: Vec<Video>,
    related_attempted: bool,
    watch_details_loaded: bool,
    live_chat: Vec<(String, String)>,
    chat_mode: ChatMode,
    chat_status: String,
    chat_next: u64,
    sponsorblock: bool,
    dearrow: bool,
    audio_only: bool,
    high_resolution: bool,
    quality: u16,
    detail: Option<usize>,
    detail_back: Page,
    metadata: Vec<(String, String)>,
    detail_tab: DetailTab,
    detail_rows: Vec<(String, String)>,
    detail_offset: usize,
    comments_new: bool,
    bridge: String,
    response: Vec<u8>,
    native_request: Option<NativeRequest>,
    /// The token for the next page of the current native search.
    search_more: Option<String>,
    /// Standalone watch data kept from the details answer: related videos, the
    /// comment pages for Top and Newest, and the English caption track per video.
    native_related: Vec<native::Found>,
    /// Followed creators whose feeds are still to fetch, and each upload's date.
    feed_queue: Vec<String>,
    feed_dates: Vec<(String, String)>,
    comment_tokens: (Option<String>, Option<String>),
    caption_url: Option<(String, String)>,
    /// SponsorBlock intervals for the open video, and those already skipped.
    skips: Vec<(u64, u64)>,
    skipped: Vec<usize>,
    /// Live chat: the Top and all-messages tokens, the token for the next poll,
    /// and the latest messages.
    chat_tokens: (Option<String>, Option<String>),
    chat_token: Option<String>,
    native_chat: Vec<(String, String)>,
    thumb_request: Option<SideRequest>,
    suggest_request: Option<SideRequest>,
    pending: Option<PendingMedia>,
    transfer: Option<Transfer>,
    engine: Option<player::Playback>,
    playing_video: Option<Video>,
    active_video: Option<Video>,
    native_refreshes: u8,
    native_resume_ms: Option<u64>,
    stream: Option<ActiveStream>,
    first_frame_seen: bool,
    inline_playback: Option<PlaybackState>,
    fullscreen_controls_until: u64,
    last_player_paint: u64,
    playback_ended: bool,
    auxiliary: Option<AuxiliaryRequest>,
    captions: Option<captions::Captions>,
    captions_on: bool,
    volume: u8,
    speed: u32,
}

impl App {
    fn new(window: &mut Window) -> Self {
        let mut args = [0; sex_pdx::fs::ARGS_MAX];
        let args = core::str::from_utf8(files::args(window, &mut args)).unwrap_or("");
        let (backend, args) = launch::parse(args);
        let override_url = (backend != launch::Backend::Native)
            .then(|| args.split_whitespace().next().and_then(bridge_origin))
            .flatten();
        let given = override_url
            .as_ref()
            .map(|_| args.split_once(' ').map_or("", |(_, tail)| tail.trim()));
        let mut config = [0; 180];
        let mut bridge = String::new();
        if let Some(url) = override_url {
            let _ = files::write(window, b"bridge.txt", url.as_bytes());
            bridge = url;
        } else if backend == launch::Backend::Bridge
            && let Ok(len) = files::read(window, b"bridge.txt", &mut config)
        {
            bridge = core::str::from_utf8(&config[..len])
                .ok()
                .and_then(bridge_origin)
                .unwrap_or_default();
        }
        let mut settings = [0; 5];
        let settings_len = files::read(window, b"settings", &mut settings).unwrap_or(0);
        Self {
            page: Page::Home,
            query: given.unwrap_or(args).into(),
            editing: false,
            suggestions: Vec::new(),
            suggested_query: String::new(),
            suggest_at: 0,
            status: String::new(),
            topic: 0,
            selected: 0,
            offset: 0,
            videos: Vec::new(),
            search_results: Vec::new(),
            search_filter: SearchFilter::All,
            related: Vec::new(),
            related_attempted: false,
            watch_details_loaded: false,
            live_chat: Vec::new(),
            chat_mode: ChatMode::Top,
            chat_status: String::new(),
            chat_next: 0,
            sponsorblock: settings_len >= 2 && settings[0] == b'1',
            dearrow: settings_len >= 2 && settings[1] == b'1',
            audio_only: settings_len >= 3 && settings[2] == b'1',
            high_resolution: settings_len >= 5 && settings[4] == b'1',
            quality: [240, 360, 480, 720, 1080]
                .get(settings[3].wrapping_sub(b'0') as usize)
                .copied()
                .unwrap_or(720),
            detail: None,
            detail_back: Page::Home,
            metadata: Vec::new(),
            detail_tab: DetailTab::Video,
            detail_rows: Vec::new(),
            detail_offset: 0,
            comments_new: false,
            bridge,
            response: vec![0; 42_000],
            native_request: None,
            search_more: None,
            native_related: Vec::new(),
            feed_queue: Vec::new(),
            feed_dates: Vec::new(),
            comment_tokens: (None, None),
            caption_url: None,
            skips: Vec::new(),
            skipped: Vec::new(),
            chat_tokens: (None, None),
            chat_token: None,
            native_chat: Vec::new(),
            thumb_request: None,
            suggest_request: None,
            pending: None,
            transfer: None,
            engine: None,
            playing_video: None,
            active_video: None,
            native_refreshes: 0,
            native_resume_ms: None,
            stream: None,
            first_frame_seen: false,
            inline_playback: None,
            fullscreen_controls_until: 0,
            last_player_paint: 0,
            playback_ended: false,
            auxiliary: None,
            captions: None,
            captions_on: false,
            volume: 100,
            speed: 100,
        }
    }

    fn request(&mut self, window: &mut Window, path: &str) -> Result<(u32, &[u8]), String> {
        if self.bridge.is_empty() {
            return Err("Set bridge address with run streamtube http://MAC-IP:8797".into());
        }
        let url = format!("{}{path}", self.bridge);
        let (code, len) = net::get(window, url.as_bytes(), &mut self.response)
            .map_err(|error| String::from_utf8_lossy(net::message(error)).into_owned())?;
        Ok((code, &self.response[..len]))
    }

    fn page(&mut self, window: &mut Window, ui: &mut Ui, page: Page) {
        self.stop(window);
        self.page = page;
        self.detail = None;
        self.selected = 0;
        self.offset = 0;
        self.editing = false;
        self.status.clear();
        self.videos.clear();
        self.search_results.clear();
        self.search_filter = SearchFilter::All;
        match page {
            Page::Home => {
                let query = TOPICS[self.topic].1;
                self.load_feed(window, ui, &format!("/search?q={}", escape(query)));
                if self.topic == 0 && !self.videos.iter().any(|v| v.id == DEMO) {
                    self.videos.push(Video::direct(DEMO));
                }
            }
            Page::Shorts => self.load_feed(window, ui, "/search?q=YouTube%20Shorts"),
            Page::Subscriptions => {
                let subscriptions = read_library(window, b"subscriptions");
                if self.bridge.is_empty() && !subscriptions.is_empty() {
                    self.status = "Looking up videos...".into();
                    self.feed_queue = subscriptions
                        .iter()
                        .rev()
                        .map(|s| s.channel_id.clone())
                        .filter(|id| !id.is_empty())
                        .take(40)
                        .collect();
                    self.feed_dates.clear();
                    self.next_feed(window);
                } else if let Some(subscription) = subscriptions.first() {
                    self.load_feed(window, ui, &format!("/channel/{}", subscription.channel_id));
                } else {
                    self.status = "Ctrl+U follows the selected creator.".into();
                }
            }
            Page::History | Page::WatchLater | Page::Favorites | Page::Downloads => {
                self.videos = read_library(window, self.library_path());
                if self.videos.is_empty() {
                    self.status = match page {
                        Page::History => "Videos you play appear here.",
                        Page::WatchLater => "Right-click a video or press Ctrl+S to save it.",
                        Page::Favorites => "Press Ctrl+B on a video to add it to Favorites.",
                        _ => "Press Ctrl+D on a video to download it.",
                    }
                    .into();
                }
            }
            Page::Playlists => {
                self.status = "Paste a YouTube playlist into search and press Enter.".into()
            }
            Page::Search | Page::Settings | Page::Detail => {}
        }
    }

    fn library_path(&self) -> &'static [u8] {
        match self.page {
            Page::WatchLater => b"watch-later",
            Page::Favorites => b"favorites",
            Page::Downloads => b"downloads",
            _ => b"history",
        }
    }

    fn load_feed(&mut self, window: &mut Window, ui: &mut Ui, route: &str) {
        self.status = "Looking up videos...".into();
        ui.draw(window, self);
        let started = sex_pdx::get_ticks();
        self.videos.clear();
        if self.bridge.is_empty() {
            if let Some(query) = route.strip_prefix("/search?q=") {
                self.search_more = None;
                let query = unescape(query);
                self.start_search(window, &query, None);
            } else {
                self.status = "Native discovery supports video search.".into();
            }
            return;
        }
        match self.request(window, route) {
            Ok((200, body)) => {
                let rows = String::from_utf8_lossy(body);
                self.videos = rows.lines().filter_map(Video::from_row).collect();
                if self.page == Page::Search {
                    self.search_results = self.videos.iter().map(Video::copy_metadata).collect();
                    self.apply_search_filter();
                }
                self.status = if self.videos.is_empty() {
                    "No results found.".into()
                } else {
                    String::new()
                };
                sex_pdx::serial_record!(
                    "[streamtube.results] count={} ms={}",
                    self.videos.len(),
                    sex_pdx::get_ticks() - started
                );
            }
            Ok((_, body)) => self.status = String::from_utf8_lossy(body).into_owned(),
            Err(error) => self.status = error,
        }
    }

    fn submit(&mut self, window: &mut Window, ui: &mut Ui) {
        self.editing = false;
        let query = self.query.trim();
        if query.is_empty() {
            self.page(window, ui, Page::Home);
            return;
        }
        if let Some(id) = video_id(query) {
            let mut video = Video::direct(id);
            video.live = from_youtube(query).is_some_and(|(_, path)| path.starts_with("live/"));
            self.stop(window);
            self.videos = vec![video.copy_metadata()];
            self.selected = 0;
            self.offset = 0;
            self.detail = Some(0);
            self.detail_back = Page::Home;
            self.detail_tab = DetailTab::Video;
            self.page = Page::Detail;
            if !self.bridge.is_empty() {
                self.start_auxiliary(window, Auxiliary::Metadata);
            }
            self.start(video, false);
            return;
        }
        let route = if let Some(id) = playlist_id(query) {
            format!("/search?list={}", escape(id))
        } else {
            format!("/search?q={}", escape(query))
        };
        self.stop(window);
        self.page = if route.starts_with("/search?list=") {
            Page::Playlists
        } else {
            Page::Search
        };
        self.detail = None;
        self.search_filter = SearchFilter::All;
        self.selected = 0;
        self.offset = 0;
        self.load_feed(window, ui, &route);
    }

    fn apply_search_filter(&mut self) {
        self.filter_results(false);
    }

    /// Rebuild the visible list from the search results, carrying over the
    /// thumbnails already decoded. `keep` holds the selection, for a further page.
    fn filter_results(&mut self, keep: bool) {
        let mut old = core::mem::take(&mut self.videos);
        self.videos = self
            .search_results
            .iter()
            .filter(|video| {
                let short = !video.live && (video.short || (1..=60).contains(&video.duration));
                match self.search_filter {
                    SearchFilter::All => true,
                    SearchFilter::Videos => !short && !video.live,
                    SearchFilter::Shorts => short,
                    SearchFilter::Live => video.live,
                }
            })
            .map(|video| {
                let mut copy = video.copy_metadata();
                if let Some(seen) = old.iter_mut().find(|seen| seen.id == video.id) {
                    copy.image = seen.image.take();
                    copy.thumb_attempted = seen.thumb_attempted;
                }
                copy
            })
            .collect();
        if keep {
            self.selected = self.selected.min(self.videos.len().saturating_sub(1));
            return;
        }
        self.selected = 0;
        self.offset = 0;
        self.status = if self.videos.is_empty() {
            "No results match this filter.".into()
        } else {
            String::new()
        };
    }

    fn start_selected(&mut self, download: bool) {
        if let Some(video) = self.videos.get(self.selected).map(Video::copy_metadata) {
            self.start(video, download);
        }
    }

    fn start(&mut self, video: Video, download: bool) {
        self.start_media(video, download, self.quality, None);
    }

    fn start_media(
        &mut self,
        video: Video,
        download: bool,
        quality: u16,
        stream: Option<StreamPosition>,
    ) {
        self.native_refreshes = 0;
        self.native_resume_ms = None;
        if download && (video.live || self.transfer.is_some()) {
            self.status = if video.live {
                "Live broadcasts cannot be downloaded."
            } else {
                "A download is already running."
            }
            .into();
            return;
        }
        let now = sex_pdx::get_ticks();
        self.status = if stream.is_some() {
            format!("Buffering stream for {}...", video.title)
        } else {
            format!("Preparing {}...", video.title)
        };
        self.pending = Some(PendingMedia {
            video,
            next_check: now,
            deadline: now + 120_000,
            download,
            stream,
            quality,
        });
    }

    fn check_playback(&mut self, window: &mut Window) -> bool {
        let now = sex_pdx::get_ticks();
        let Some(pending) = self.pending.take() else {
            return false;
        };
        if now < pending.next_check {
            self.pending = Some(pending);
            return false;
        }
        if now >= pending.deadline {
            self.status = "Video preparation timed out.".into();
            return true;
        }
        if !pending.download && pending.stream.is_none() && !self.audio_only {
            let video = saved_video_path(&pending.video.id);
            let audio = media_path(&pending.video.id, true);
            if files::size(window, video.as_bytes()).is_ok()
                && files::size(window, audio.as_bytes()).is_ok()
            {
                let pair = format!("{video}|{audio}");
                self.open_player(window, pending.video, &pair, false, None);
                return true;
            }
        }
        if !pending.download && pending.stream.is_none() {
            let audio = media_path(&pending.video.id, true);
            let video = media_path(&pending.video.id, false);
            if let Some(local) = [
                if self.audio_only { &audio } else { &video },
                &audio,
                &video,
            ]
            .into_iter()
            .find(|path| files::size(window, path.as_bytes()).is_ok())
            {
                self.open_player(window, pending.video, local, false, None);
                return true;
            }
        }
        if self.bridge.is_empty() {
            let download = pending.download;
            self.start_native(window, native::PLAYER_URL, Some(pending.video));
            if let Some(request) = self.native_request.as_mut() {
                request.download = download;
            }
            return true;
        }
        let options = if let Some(stream) = pending.stream {
            segment_options(pending.quality, stream.segment())
        } else {
            format!(
                "quality={}&skip={}&audio={}&live={}",
                pending.quality,
                u8::from(self.sponsorblock && !pending.video.live),
                u8::from(self.audio_only),
                u8::from(pending.video.live)
            )
        };
        let route = format!("/prepare/{}?{options}", pending.video.id);
        match self.request(window, &route) {
            Ok((200, _)) if pending.download => {
                let path = format!(".{}.part", pending.video.id);
                self.status = if files::write(window, path.as_bytes(), b"").is_ok() {
                    self.transfer = Some(Transfer {
                        video: pending.video,
                        path,
                        next: 0,
                        options,
                        audio_only: self.audio_only,
                        url: None,
                        then: None,
                        name: String::new(),
                        exchange: None,
                    });
                    "Downloading onto SexOS...".into()
                } else {
                    "Could not create the download file.".into()
                };
            }
            Ok((200, body)) => {
                let stream = if let Some(mut position) = pending.stream {
                    let total = core::str::from_utf8(body)
                        .ok()
                        .and_then(|value| value.parse().ok());
                    let Some(total) = total.filter(|total| *total > position.at) else {
                        self.status = "The bridge did not return a valid stream duration.".into();
                        return true;
                    };
                    position.total = total;
                    Some(ActiveStream {
                        video: pending.video.copy_metadata(),
                        position,
                        quality: pending.quality,
                        prefetch_at: Some(now),
                    })
                } else {
                    None
                };
                let media = if pending.video.live {
                    format!("{}/live/{}.webm?{options}", self.bridge, pending.video.id)
                } else {
                    format!(
                        "{}/video/{}?{options}",
                        self.bridge,
                        media_path(&pending.video.id, self.audio_only && stream.is_none())
                    )
                };
                self.open_player(window, pending.video, &media, true, None);
                if let (Some(engine), Some(state), Some(stream)) =
                    (&mut self.engine, &mut self.inline_playback, stream)
                {
                    let position = stream.position;
                    engine.seek(position.at - position.offset());
                    engine.set_muted(position.muted);
                    if position.paused {
                        engine.toggle_pause();
                    }
                    state.position_ms = position.at;
                    state.duration_ms = position.total;
                    state.fullscreen = position.fullscreen;
                    state.paused = position.paused;
                    state.muted = position.muted;
                    sex_pdx::serial_record!(
                        "[streamtube.segment] n={} at_ms={} total_ms={}",
                        position.segment(),
                        position.at,
                        position.total
                    );
                    self.stream = Some(stream);
                }
            }
            Ok((202 | 503, _)) => {
                self.pending = Some(PendingMedia {
                    next_check: sex_pdx::get_ticks() + 900,
                    ..pending
                })
            }
            Ok((_, body)) => self.status = String::from_utf8_lossy(body).into_owned(),
            Err(error) => self.status = error,
        }
        true
    }

    fn open_player(
        &mut self,
        window: &mut Window,
        video: Video,
        source: &str,
        network: bool,
        audio: Option<&str>,
    ) {
        self.stop_engine_inner(window, false);
        self.editing = false;
        self.detail_tab = DetailTab::Video;
        let result = if let Some(playlist) = source.strip_prefix("hls:") {
            Ok(player::Playback::open_hls(playlist))
        } else if network {
            player::Playback::open(window, source, audio, video.live)
        } else if let Some((video_path, audio_path)) = source.split_once('|') {
            player::Playback::open_files(window, video_path.as_bytes(), audio_path.as_bytes())
        } else {
            player::Playback::open_file(window, source.as_bytes())
        };
        match result {
            Ok(mut engine) => {
                engine.set_high_resolution(self.high_resolution);
                engine.set_volume(self.volume);
                engine.set_speed(self.speed);
                self.status = format!("Buffering {}", video.title);
                self.inline_playback = Some(PlaybackState {
                    position_ms: 0,
                    duration_ms: 0,
                    paused: false,
                    muted: false,
                    fullscreen: window.fullscreen(),
                    seekable: !video.live,
                });
                self.active_video = Some(video.copy_metadata());
                self.playing_video = Some(video);
                self.engine = Some(engine);
                self.playback_ended = false;
            }
            Err(error) => self.status = error,
        }
    }

    fn stop_engine(&mut self, window: &mut Window) {
        self.stop_engine_inner(window, true);
    }

    fn stop_engine_inner(&mut self, window: &mut Window, exit_fullscreen: bool) {
        if exit_fullscreen && window.fullscreen() {
            let _ = window.request_fullscreen(false);
        }
        if let Some(mut engine) = self.engine.take() {
            engine.cancel(window);
        }
        self.playing_video = None;
        self.active_video = None;
        self.stream = None;
        self.inline_playback = None;
        self.first_frame_seen = false;
        self.playback_ended = false;
    }

    fn start_native(&mut self, window: &mut Window, url: &str, video: Option<Video>) {
        if let Some(mut request) = self.native_request.take() {
            request.exchange.cancel(window);
        }
        let body = video.as_ref().map(|v| native::player_body(&v.id));
        self.request_native(window, url, video, body, 0, false);
    }

    /// Native search through YouTube's compact JSON search service; with a
    /// continuation token, the next page of the same search.
    fn start_search(&mut self, window: &mut Window, query: &str, more: Option<&str>) {
        if let Some(mut request) = self.native_request.take() {
            request.exchange.cancel(window);
        }
        let body = native::search_body(query, more);
        self.request_native(window, native::SEARCH_URL, None, Some(body), 0, more.is_some());
    }

    /// The next followed creator's public upload feed.
    fn next_feed(&mut self, window: &mut Window) {
        while let Some(channel) = self.feed_queue.pop() {
            if let Some(url) = native::channel_feed_url(&channel) {
                self.request_native(window, &url, None, None, 0, true);
                return;
            }
        }
    }

    /// Fetch the next page when the selection nears the end of the results.
    fn more_results(&mut self, window: &mut Window) -> bool {
        if !self.bridge.is_empty()
            || self.native_request.is_some()
            || self.search_results.len() >= native::MAX_RESULTS
            || !matches!(self.page, Page::Search | Page::Home | Page::Shorts)
            || self.selected + 12 < self.videos.len()
        {
            return false;
        }
        let Some(token) = self.search_more.take() else {
            return false;
        };
        self.start_search(window, "", Some(&token));
        false
    }

    fn request_native(
        &mut self,
        window: &mut Window,
        url: &str,
        video: Option<Video>,
        body: Option<String>,
        redirects: u8,
        append: bool,
    ) {
        let player_headers = [
            ("Content-Type", "application/json"),
            ("User-Agent", native::CLIENT_USER_AGENT),
            ("X-Youtube-Client-Name", native::CLIENT_NAME),
            ("X-Youtube-Client-Version", native::CLIENT_VERSION),
        ];
        let search_headers = [
            ("Content-Type", "application/json"),
            ("Accept-Language", "en-US"),
            ("X-Youtube-Client-Name", native::WEB_CLIENT_NAME),
            ("X-Youtube-Client-Version", native::WEB_CLIENT_VERSION),
        ];
        let request = sex_fetch::Request {
            method: if body.is_some() { "POST" } else { "GET" },
            url,
            headers: match (&body, &video) {
                (Some(_), Some(_)) => &player_headers,
                (Some(_), None) => &search_headers,
                (None, Some(_)) => &[],
                _ => &[("Accept-Language", "en-US")],
            },
            body: body.as_deref().unwrap_or("").as_bytes(),
            trusted_origin: false,
            referrer: None,
        };
        let max = if video.is_some() {
            native::MAX_WATCH_DATA
        } else {
            native::MAX_SEARCH_DATA
        };
        match net::Exchange::start(window, &request, None, max) {
            Ok(exchange) => self.native_request = Some(NativeRequest {
                exchange,
                video,
                url: url.into(),
                body,
                redirects,
                append,
                started: sex_pdx::get_ticks(),
                download: false,
            }),
            Err(e) => self.status = String::from_utf8_lossy(net::message(e)).into_owned(),
        }
    }

    fn poll_native(&mut self, window: &mut Window) -> bool {
        let Some(mut request) = self.native_request.take() else {
            return false;
        };
        let reply = match request.exchange.poll(window) {
            Ok(false) => {
                self.native_request = Some(request);
                return false;
            }
            Ok(true) => request.exchange.finish(),
            Err(e) => Err(e),
        };
        if let Ok(reply) = &reply {
            match redirect::target(&request.url, &reply.head, request.redirects) {
                Ok(Some(url)) => {
                    sex_pdx::serial_record!(
                        "[streamtube.native.redirect] status={} hop={}",
                        reply.head.status,
                        request.redirects + 1
                    );
                    let body = request
                        .body
                        .filter(|_| redirect::keeps_post(reply.head.status));
                    self.request_native(
                        window,
                        &url,
                        request.video,
                        body,
                        request.redirects + 1,
                        request.append,
                    );
                    if let Some(next) = self.native_request.as_mut() {
                        next.download = request.download;
                    }
                    return false;
                }
                Err(error) => {
                    self.status = error.into();
                    return true;
                }
                Ok(None) => {}
            }
        }
        match reply {
            Ok(reply) if reply.head.status == 200 => {
                let html = String::from_utf8_lossy(&reply.body);
                if let Some(mut video) = request.video {
                    if request.body.is_none() {
                        // The live stream's master playlist: play its best H.264 variant.
                        match native::hls_variant(&html, &request.url, self.quality) {
                            Some(playlist) => {
                                sex_pdx::serial_record!(
                                    "[streamtube.live.variant] id={} quality={}",
                                    video.id,
                                    self.quality
                                );
                                self.open_player(window, video, &format!("hls:{playlist}"), true, None);
                            }
                            None => self.status = "The live stream has no H.264 picture.".into(),
                        }
                        return true;
                    }
                    if video.live {
                        match native::hls_url(&html, &video.id) {
                            Ok((master, title)) => {
                                video.title = title;
                                sex_pdx::serial_record!("[streamtube.live.master] id={}", video.id);
                                self.request_native(window, &master, Some(video), None, 0, false);
                                return false;
                            }
                            Err(e) => self.status = e.into(),
                        }
                        return true;
                    }
                    if request.download {
                        match native::source(&html, &video.id, self.quality, self.audio_only) {
                            Ok(media) => self.start_native_download(window, video, media),
                            Err(e) => self.status = e.into(),
                        }
                        return true;
                    }
                    match native::source(&html, &video.id, self.quality, self.audio_only) {
                        Ok(media) => {
                            video.title = media.title;
                            self.caption_url = media.captions.map(|url| (video.id.clone(), url));
                            sex_pdx::serial_record!("[streamtube.native.source] id={}", video.id);
                            self.open_player(
                                window,
                                video,
                                &media.video,
                                true,
                                media.audio.as_deref(),
                            );
                            if let (Some(at), Some(engine)) =
                                (self.native_resume_ms.take(), self.engine.as_mut())
                            {
                                engine.seek(at);
                                if let Some(state) = self.inline_playback.as_mut() {
                                    state.position_ms = at;
                                }
                                sex_pdx::serial_record!("[streamtube.native.resume] at_ms={}", at);
                            }
                        }
                        Err(e) => self.status = e.into(),
                    }
                } else {
                    if let Some(channel) = request.url.split_once("/feeds/videos.xml?channel_id=").map(|(_, c)| c) {
                        let rows = native::channel_feed(&html, channel);
                        sex_pdx::serial_record!("[streamtube.native.feed] count={}", rows.len());
                        for row in rows {
                            if !self.search_results.iter().any(|v| v.id == row.id) {
                                self.feed_dates.push((row.id.clone(), row.published.clone()));
                                self.search_results.push(Video::from_found(row));
                            }
                        }
                        let dates = &self.feed_dates;
                        let date = |id: &str| {
                            dates.iter().find(|(v, _)| v == id).map_or("", |(_, d)| d.as_str())
                        };
                        let mut order: Vec<(String, usize)> = self
                            .search_results
                            .iter()
                            .enumerate()
                            .map(|(i, v)| (String::from(date(&v.id)), i))
                            .collect();
                        order.sort_by(|a, b| b.0.cmp(&a.0));
                        let mut old: Vec<Option<Video>> =
                            core::mem::take(&mut self.search_results).into_iter().map(Some).collect();
                        self.search_results = order.into_iter().filter_map(|(_, i)| old[i].take()).collect();
                        self.filter_results(true);
                        self.status.clear();
                        self.next_feed(window);
                        return true;
                    }
                    let mut page = native::search_page(&html);
                    // Regular videos first, then Shorts, as YouTube's own shelf order
                    // would otherwise bury videos under a Shorts row.
                    page.rows.sort_by_key(|row| row.short);
                    let fresh: Vec<Video> = page
                        .rows
                        .into_iter()
                        .filter(|row| !self.search_results.iter().any(|v| v.id == row.id))
                        .map(Video::from_found)
                        .collect();
                    sex_pdx::serial_record!(
                        "[streamtube.native.search] count={} append={} bytes={} ms={}",
                        fresh.len(),
                        request.append,
                        reply.body.len(),
                        sex_pdx::get_ticks() - request.started
                    );
                    self.search_more = page.more;
                    if !request.append {
                        self.search_results.clear();
                        self.videos.clear();
                        if self.page == Page::Home
                            && self.topic == 0
                            && !fresh.iter().any(|v| v.id == DEMO)
                        {
                            self.search_results.push(Video::direct(DEMO));
                        }
                    }
                    self.search_results.extend(fresh);
                    self.filter_results(request.append);
                    self.status = if self.videos.is_empty() && self.search_more.is_none() {
                        "YouTube returned no video results.".into()
                    } else {
                        String::new()
                    };
                }
            }
            Ok(reply) => self.status = format!("YouTube returned HTTP {}.", reply.head.status),
            Err(e) => self.status = String::from_utf8_lossy(net::message(e)).into_owned(),
        }
        true
    }

    fn stop(&mut self, window: &mut Window) {
        self.skips.clear();
        self.skipped.clear();
        self.chat_tokens = (None, None);
        self.chat_token = None;
        self.native_chat.clear();
        if let Some(mut request) = self.native_request.take() {
            request.exchange.cancel(window);
        }
        if let Some(mut request) = self.thumb_request.take() {
            request.exchange.cancel(window);
            if let Some(video) = self.videos.iter_mut().find(|v| v.id == request.key) {
                video.thumb_attempted = false;
            }
        }
        if let Some(mut request) = self.auxiliary.take() {
            request.exchange.cancel(window);
        }
        self.captions = None;
        self.captions_on = false;
        self.related.clear();
        self.related_attempted = false;
        self.watch_details_loaded = false;
        self.live_chat.clear();
        self.chat_status.clear();
        self.chat_next = 0;
        self.chat_mode = ChatMode::Top;
        if self.pending.as_ref().is_some_and(|entry| !entry.download) {
            self.pending = None;
        }
        self.stop_engine(window);
    }

    fn toggle_pause(&mut self, window: &mut Window) {
        if self.playback_ended && self.stream.is_some() {
            self.jump_stream(window, 0, false);
            return;
        }
        if let Some(engine) = &mut self.engine {
            if self.playback_ended {
                engine.seek(0);
                if engine.paused() {
                    engine.toggle_pause();
                }
                self.playback_ended = false;
            } else {
                engine.toggle_pause();
            }
            if let Some(state) = &mut self.inline_playback {
                state.paused = engine.paused();
            }
        }
    }

    fn seek(&mut self, window: &mut Window, time_ms: u64) {
        let mut offset = 0;
        if let Some(stream) = &self.stream {
            let at = time_ms.min(stream.position.total - 1);
            offset = stream.position.offset();
            if at / SEGMENT_MS != stream.position.segment() {
                self.jump_stream(window, at, true);
                return;
            }
        }
        if let (Some(engine), Some(state)) = (&mut self.engine, &mut self.inline_playback)
            && state.seekable
            && state.duration_ms > 0
        {
            let time_ms = time_ms.min(state.duration_ms);
            engine.seek(time_ms.saturating_sub(offset));
            state.position_ms = time_ms;
            self.playback_ended = false;
        }
    }

    fn mute(&mut self) {
        if let (Some(engine), Some(state)) = (&mut self.engine, &mut self.inline_playback) {
            state.muted = !state.muted;
            engine.set_muted(state.muted);
        }
    }

    fn jump_stream(&mut self, window: &mut Window, at: u64, keep_pause: bool) {
        if let (Some(stream), Some(state)) = (self.stream.take(), self.inline_playback.as_ref()) {
            let position = StreamPosition {
                at,
                total: stream.position.total,
                fullscreen: state.fullscreen,
                muted: state.muted,
                paused: keep_pause && state.paused,
            };
            self.stop_engine(window);
            self.start_media(stream.video, false, stream.quality, Some(position));
        }
    }

    fn prefetch_segment(&mut self, window: &mut Window) {
        let now = sex_pdx::get_ticks();
        let Some(stream) = &self.stream else {
            return;
        };
        if !stream.prefetch_at.is_some_and(|at| now >= at) {
            return;
        }
        let Some(next) = stream.position.next() else {
            return;
        };
        let options = segment_options(stream.quality, next / SEGMENT_MS);
        let route = format!("/prepare/{}?{options}", stream.video.id);
        let retry = !matches!(self.request(window, &route), Ok((200 | 202, _)));
        if let Some(stream) = &mut self.stream {
            stream.prefetch_at = retry.then_some(now + 2_000);
        }
    }

    fn source_quality(&self) -> Option<(u32, u32)> {
        self.engine.as_ref()?.source_quality()
    }

    fn picture(&self) -> Option<(&[u32], usize, usize)> {
        self.engine.as_ref()?.picture()
    }

    fn fullscreen(&mut self, window: &Window) {
        if self.engine.is_some() {
            let enabled = !window.fullscreen();
            let delivered = window.request_fullscreen(enabled);
            sex_pdx::serial_record!(
                "[streamtube.fullscreen.request] enabled={} delivered={}",
                enabled as u8,
                delivered as u8
            );
        }
    }

    fn fullscreen_state(&mut self, active: bool) {
        if let Some(state) = &mut self.inline_playback {
            state.fullscreen = active;
            if active {
                self.fullscreen_controls_until = sex_pdx::get_ticks()
                    .saturating_add(fullscreen_ui::CONTROLS_IDLE_MS);
            }
        }
    }

    fn fullscreen_controls_visible(&self) -> bool {
        self.inline_playback.as_ref().is_some_and(|state| {
            fullscreen_ui::controls_visible(
                state.fullscreen,
                state.paused,
                self.playback_ended,
                sex_pdx::get_ticks(),
                self.fullscreen_controls_until,
            )
        })
    }

    fn reveal_fullscreen_controls(&mut self, window: &Window) -> bool {
        if !window.fullscreen() || self.engine.is_none() {
            return false;
        }
        let was_hidden = !self.fullscreen_controls_visible();
        self.fullscreen_controls_until = sex_pdx::get_ticks()
            .saturating_add(fullscreen_ui::CONTROLS_IDLE_MS);
        was_hidden
    }

    /// Save a video on SexOS straight from YouTube's media servers: the picture and
    /// its separate sound track one after the other, or one combined file.
    fn start_native_download(&mut self, window: &mut Window, video: Video, media: native::Media) {
        let (url, then, name) = match (self.audio_only, media.audio) {
            (true, _) => (media.video, None, media_path(&video.id, true)),
            (false, Some(audio)) => (media.video, Some(audio), saved_video_path(&video.id)),
            (false, None) => (media.video, None, media_path(&video.id, false)),
        };
        let path = format!(".{name}.part");
        if files::write(window, path.as_bytes(), b"").is_err() {
            self.status = "Could not create the download file.".into();
            return;
        }
        sex_pdx::serial_record!("[streamtube.native.download] id={} parts={}", video.id, 1 + usize::from(then.is_some()));
        self.status = "Downloading onto SexOS...".into();
        self.transfer = Some(Transfer {
            video,
            path,
            next: 0,
            options: String::new(),
            audio_only: self.audio_only,
            url: Some(url),
            then,
            name,
            exchange: None,
        });
    }

    fn native_download(&mut self, window: &mut Window, mut transfer: Transfer) -> bool {
        const STEP: u64 = 1024 * 1024;
        let Some(url) = transfer.url.clone() else {
            return false;
        };
        if transfer.exchange.is_none() {
            let range = format!("bytes={}-{}", transfer.next, transfer.next + STEP - 1);
            let headers = [("Range", range.as_str())];
            let request = sex_fetch::Request {
                method: "GET",
                url: &url,
                headers: &headers,
                body: &[],
                trusted_origin: false,
                referrer: None,
            };
            match net::Exchange::start(window, &request, None, STEP as usize) {
                Ok(exchange) => transfer.exchange = Some(exchange),
                Err(_) => return self.download_failed(window, transfer),
            }
        }
        match transfer.exchange.as_mut().unwrap().poll(window) {
            Ok(false) => {
                self.transfer = Some(transfer);
                return false;
            }
            Ok(true) => {}
            Err(_) => return self.download_failed(window, transfer),
        }
        let reply = transfer.exchange.take().unwrap().finish();
        let piece = reply.ok().filter(|r| r.head.status == 206).and_then(|r| {
            let (start, end, total) = r
                .head
                .get("content-range")
                .and_then(sex_fetch::pieces::content_range)?;
            (start == transfer.next && end - start + 1 == r.body.len() as u64)
                .then_some((r.body, end + 1, total?))
        });
        let Some((body, next, total)) = piece else {
            return self.download_failed(window, transfer);
        };
        if files::write_at(window, transfer.path.as_bytes(), transfer.next, &body).ok() != Some(body.len()) {
            return self.download_failed(window, transfer);
        }
        transfer.next = next;
        let part = if transfer.then.is_some() { " (picture)" } else { "" };
        if next < total {
            self.status = format!("Downloading {}%{part} · {}", next * 100 / total, transfer.video.title);
            self.transfer = Some(transfer);
            return true;
        }
        if files::rename(window, transfer.path.as_bytes(), transfer.name.as_bytes()).is_err() {
            return self.download_failed(window, transfer);
        }
        if let Some(audio) = transfer.then.take() {
            let name = media_path(&transfer.video.id, true);
            transfer.path = format!(".{name}.part");
            if files::write(window, transfer.path.as_bytes(), b"").is_err() {
                return self.download_failed(window, transfer);
            }
            transfer.name = name;
            transfer.url = Some(audio);
            transfer.next = 0;
            self.status = format!("Downloading sound · {}", transfer.video.title);
            self.transfer = Some(transfer);
            return true;
        }
        self.status = if store_video(window, b"downloads", &transfer.video, false) {
            if self.page == Page::Downloads {
                self.videos = read_library(window, b"downloads");
            }
            format!("Downloaded {}", transfer.video.title)
        } else {
            "Could not finish saving the download.".into()
        };
        true
    }

    fn download_failed(&mut self, window: &mut Window, transfer: Transfer) -> bool {
        let _ = files::remove(window, transfer.path.as_bytes());
        self.status = "Download interrupted. Try again.".into();
        true
    }

    fn download(&mut self, window: &mut Window) -> bool {
        let Some(mut transfer) = self.transfer.take() else {
            return false;
        };
        if transfer.url.is_some() {
            return self.native_download(window, transfer);
        }
        let filename = media_path(&transfer.video.id, transfer.audio_only);
        let url = format!("{}/download/{filename}?{}", self.bridge, transfer.options);
        let result = net::fetch_range(
            window,
            url.as_bytes(),
            transfer.next,
            transfer.next + 32_767,
            &mut self.response,
        );
        let outcome = result.ok().and_then(|reply| {
            if reply.status != 206 {
                return None;
            }
            let value =
                core::str::from_utf8(reply.header(&self.response, b"Content-Range")?).ok()?;
            let (range, total) = value.strip_prefix("bytes ")?.split_once('/')?;
            let (start, end) = range.split_once('-')?;
            let start: u64 = start.parse().ok()?;
            let end: u64 = end.parse().ok()?;
            let total: u64 = total.parse().ok()?;
            let body = &self.response[reply.body..reply.end];
            if start != transfer.next
                || end >= total
                || end.checked_sub(start)? + 1 != body.len() as u64
            {
                return None;
            }
            let written =
                files::write_at(window, transfer.path.as_bytes(), transfer.next, body).ok()?;
            (written == body.len()).then_some((end + 1, total))
        });
        match outcome {
            Some((next, total)) if next < total => {
                self.status = format!(
                    "Downloading {}% · {}",
                    next * 100 / total,
                    transfer.video.title
                );
                transfer.next = next;
                self.transfer = Some(transfer);
            }
            Some(_) => {
                if files::rename(window, transfer.path.as_bytes(), filename.as_bytes()).is_ok()
                    && store_video(window, b"downloads", &transfer.video, false)
                {
                    self.status = format!("Downloaded {}", transfer.video.title);
                    if self.page == Page::Downloads {
                        self.videos = read_library(window, b"downloads");
                    }
                } else {
                    self.status = "Could not finish saving the download.".into();
                    let _ = files::remove(window, transfer.path.as_bytes());
                }
            }
            None => {
                self.status = "Download interrupted. Try again.".into();
                let _ = files::remove(window, transfer.path.as_bytes());
            }
        }
        true
    }

    fn open_detail(&mut self, window: &mut Window, ui: &mut Ui, index: usize) {
        if self.detail == Some(index) {
            if self.engine.is_some() {
                self.toggle_pause(window);
            } else {
                self.start_selected(false);
            }
            return;
        }
        self.stop(window);
        if self.page != Page::Detail {
            self.detail_back = self.page;
        }
        self.page = Page::Detail;
        self.detail = Some(index);
        self.selected = index;
        self.editing = false;
        self.status.clear();
        self.metadata.clear();
        self.detail_tab = DetailTab::Video;
        self.detail_rows.clear();
        self.detail_offset = 0;
        ui.draw(window, self);
        self.start_auxiliary(window, Auxiliary::Metadata);
        self.start_selected(false);
    }

    fn detail_tab(&mut self, tab: DetailTab) {
        self.detail_tab = tab;
        self.detail_offset = 0;
        self.status.clear();
    }

    fn change_comment_sort(&mut self, window: &mut Window) {
        self.comments_new = !self.comments_new;
        self.detail_offset = 0;
        self.watch_details_loaded = false;
        self.detail_rows.retain(|(key, _)| key != "comment");
        if self.bridge.is_empty() {
            self.watch_details_loaded = true;
            self.start_auxiliary(window, Auxiliary::Comments);
        } else {
            self.start_auxiliary(window, Auxiliary::Details);
        }
    }

    fn start_auxiliary(&mut self, window: &mut Window, kind: Auxiliary) {
        let Some(video) = self.detail.and_then(|index| self.videos.get(index)) else {
            return;
        };
        if self.bridge.is_empty() {
            self.start_native_auxiliary(window, kind);
            return;
        }
        let id = video.id.clone();
        let comments = if !video.live {
            if self.comments_new { "new" } else { "top" }
        } else {
            ""
        };
        let path = match kind {
            Auxiliary::Metadata => format!("/metadata/{id}?dearrow={}", u8::from(self.dearrow)),
            Auxiliary::Related => format!("/related/{id}"),
            Auxiliary::RelatedThumb(index) => format!(
                "/thumb/{}?dearrow={}",
                self.related[index].id,
                u8::from(self.dearrow)
            ),
            Auxiliary::Chat => format!(
                "/chat/{id}?mode={}",
                if self.chat_mode == ChatMode::Top {
                    "top"
                } else {
                    "all"
                }
            ),
            Auxiliary::Details => format!("/details/{id}?comments={comments}"),
            Auxiliary::Captions => format!("/captions/{id}.srt?lang=en"),
            Auxiliary::Transcript => format!("/transcript/{id}.txt?lang=en"),
            Auxiliary::Comments | Auxiliary::Branding | Auxiliary::Segments => return,
        };
        if let Some(mut request) = self.auxiliary.take() {
            request.exchange.cancel(window);
        }
        let url = format!("{}{path}", self.bridge);
        let request = sex_fetch::Request {
            method: "GET",
            url: &url,
            headers: &[],
            body: &[],
            trusted_origin: false,
            referrer: None,
        };
        let max = if matches!(kind, Auxiliary::Captions | Auxiliary::Transcript) {
            2 * 1024 * 1024
        } else {
            42_000
        };
        match net::Exchange::start(window, &request, None, max) {
            Ok(exchange) => {
                self.auxiliary = Some(AuxiliaryRequest {
                    exchange,
                    kind,
                    video_id: id,
                })
            }
            Err(error) => {
                self.watch_details_loaded |= matches!(kind, Auxiliary::Details);
                self.status = String::from_utf8_lossy(net::message(error)).into_owned();
            }
        }
    }

    /// The watch page's companion data straight from YouTube and the public
    /// services the bridge used, answered in the bridge's own row format.
    fn start_native_auxiliary(&mut self, window: &mut Window, kind: Auxiliary) {
        let Some(video) = self.detail.and_then(|index| self.videos.get(index)) else {
            return;
        };
        let id = video.id.clone();
        let (url, body) = match kind {
            Auxiliary::Metadata => (native::votes_url(&id), None),
            Auxiliary::Related => {
                self.related = core::mem::take(&mut self.native_related)
                    .into_iter()
                    .filter(|row| row.id != id)
                    .take(16)
                    .map(Video::from_found)
                    .collect();
                return;
            }
            Auxiliary::RelatedThumb(index) => match self.related.get(index) {
                Some(related) => (native::thumbnail_url(&related.id), None),
                None => return,
            },
            Auxiliary::Branding => (native::branding_url(&id), None),
            Auxiliary::Segments => (native::segments_url(&id), None),
            Auxiliary::Chat => {
                let token = self.chat_token.clone().or_else(|| {
                    if self.chat_mode == ChatMode::Top {
                        self.chat_tokens.0.clone()
                    } else {
                        self.chat_tokens.1.clone().or_else(|| self.chat_tokens.0.clone())
                    }
                });
                match token {
                    Some(token) => (native::LIVE_CHAT_URL.into(), Some(native::chat_body(&token))),
                    None if !self.watch_details_loaded => {
                        // The chat's first token comes with the watch page's details.
                        self.start_native_auxiliary(window, Auxiliary::Details);
                        return;
                    }
                    None => {
                        self.chat_status = "Live chat is unavailable for this video.".into();
                        return;
                    }
                }
            }
            Auxiliary::Details => (native::NEXT_URL.into(), Some(native::next_body(&id, None))),
            Auxiliary::Comments => {
                let token = if self.comments_new {
                    self.comment_tokens.1.clone()
                } else {
                    self.comment_tokens.0.clone()
                };
                let Some(token) = token else {
                    return;
                };
                (native::NEXT_URL.into(), Some(native::next_body(&id, Some(&token))))
            }
            Auxiliary::Captions | Auxiliary::Transcript => {
                match self.caption_url.as_ref().filter(|(video, _)| *video == id) {
                    Some((_, url)) => (url.clone(), None),
                    None => {
                        self.status = if matches!(kind, Auxiliary::Captions) {
                            "English captions are unavailable."
                        } else {
                            "An English transcript is unavailable."
                        }
                        .into();
                        return;
                    }
                }
            }
        };
        if let Some(mut request) = self.auxiliary.take() {
            request.exchange.cancel(window);
        }
        let headers = [
            ("Content-Type", "application/json"),
            ("Accept-Language", "en-US"),
            ("X-Youtube-Client-Name", native::WEB_CLIENT_NAME),
            ("X-Youtube-Client-Version", native::WEB_CLIENT_VERSION),
        ];
        let request = sex_fetch::Request {
            method: if body.is_some() { "POST" } else { "GET" },
            url: &url,
            headers: if body.is_some() { &headers } else { &[] },
            body: body.as_deref().unwrap_or("").as_bytes(),
            trusted_origin: false,
            referrer: None,
        };
        let max = match kind {
            Auxiliary::Details | Auxiliary::Comments => native::MAX_NEXT_DATA,
            Auxiliary::Captions | Auxiliary::Transcript => 2 * 1024 * 1024,
            _ => 64 * 1024,
        };
        match net::Exchange::start(window, &request, None, max) {
            Ok(exchange) => {
                self.auxiliary = Some(AuxiliaryRequest {
                    exchange,
                    kind,
                    video_id: id,
                })
            }
            Err(error) => {
                self.watch_details_loaded |= matches!(kind, Auxiliary::Details);
                self.status = String::from_utf8_lossy(net::message(error)).into_owned();
            }
        }
    }

    /// Standalone metadata comes from three public services in turn: Return YouTube
    /// Dislike's votes, DeArrow's title, then SponsorBlock's skip intervals.
    fn next_native_metadata(&mut self, window: &mut Window, done: Auxiliary) {
        if !self.bridge.is_empty() || self.auxiliary.is_some() {
            return;
        }
        let live = self.detail.and_then(|i| self.videos.get(i)).is_some_and(|v| v.live);
        let next = match done {
            Auxiliary::Metadata if self.dearrow => Some(Auxiliary::Branding),
            Auxiliary::Metadata | Auxiliary::Branding if self.sponsorblock && !live => {
                Some(Auxiliary::Segments)
            }
            _ => None,
        };
        if let Some(next) = next {
            self.start_auxiliary(window, next);
        }
    }

    /// Jump over a SponsorBlock interval the playback has entered, once each.
    fn sponsor_skip(&mut self, window: &mut Window) {
        if !self.bridge.is_empty() || !self.sponsorblock || self.skips.is_empty() {
            return;
        }
        let Some(position) = self.inline_playback.as_ref().map(|s| s.position_ms) else {
            return;
        };
        let hit = self.skips.iter().enumerate().find(|(i, (start, end))| {
            *start <= position && position + 500 < *end && !self.skipped.contains(i)
        });
        if let Some((i, &(_, end))) = hit {
            self.skipped.push(i);
            sex_pdx::serial_record!("[streamtube.native.skip] from_ms={} to_ms={}", position, end);
            self.status = "Skipped a sponsor segment.".into();
            self.seek(window, end);
        }
    }

    /// Turn a standalone answer into the rows the bridge would have sent.
    fn native_rows(&mut self, kind: Auxiliary, body: &[u8]) -> Vec<u8> {
        let text = String::from_utf8_lossy(body);
        match kind {
            Auxiliary::Details => {
                let next = native::watch_next(&text);
                self.native_related = next.related;
                self.comment_tokens = (next.comments_top, next.comments_new);
                self.chat_tokens = native::chat_tokens(&text);
                next.details.into_bytes()
            }
            Auxiliary::Branding => {
                let id = self.detail.and_then(|i| self.videos.get(i)).map(|v| v.id.clone()).unwrap_or_default();
                native::branding_title(&text, &id)
                    .map(|title| format!("dearrow\t{title}\n").into_bytes())
                    .unwrap_or_default()
            }
            Auxiliary::Segments => {
                let id = self.detail.and_then(|i| self.videos.get(i)).map(|v| v.id.clone()).unwrap_or_default();
                self.skips = native::segments(&text, &id);
                self.skipped.clear();
                sex_pdx::serial_record!("[streamtube.native.sponsorblock] segments={}", self.skips.len());
                Vec::new()
            }
            Auxiliary::Chat => {
                let (rows, next) = native::chat_page(&text);
                if next.is_some() {
                    self.chat_token = next;
                }
                self.native_chat.extend(rows);
                let excess = self.native_chat.len().saturating_sub(25);
                self.native_chat.drain(..excess);
                let mut out = String::new();
                for (author, message) in &self.native_chat {
                    out.push_str(&format!("{author}\t{message}\n"));
                }
                out.into_bytes()
            }
            Auxiliary::Comments => native::comments(&text, 20).into_bytes(),
            Auxiliary::Metadata => native::votes(&text).into_bytes(),
            Auxiliary::Transcript => native::transcript(&text).into_bytes(),
            _ => body.to_vec(),
        }
    }

    fn check_auxiliary(&mut self, window: &mut Window, ui: &Ui) -> bool {
        let Some(mut request) = self.auxiliary.take() else {
            self.plan_watch_data(window, ui);
            return false;
        };
        let response = match request.exchange.poll(window) {
            Ok(false) => {
                self.auxiliary = Some(request);
                return false;
            }
            Ok(true) => request.exchange.finish(),
            Err(error) => Err(error),
        };
        let Some(index) = self.detail else {
            return false;
        };
        if self.videos[index].id != request.video_id {
            return false;
        }
        self.watch_details_loaded |= matches!(request.kind, Auxiliary::Details);
        let mut response = match response {
            Ok(reply) if reply.head.status == 200 => reply,
            _ if matches!(
                request.kind,
                Auxiliary::Metadata
                    | Auxiliary::Related
                    | Auxiliary::RelatedThumb(_)
                    | Auxiliary::Comments
                    | Auxiliary::Branding
                    | Auxiliary::Segments
            ) =>
            {
                self.next_native_metadata(window, request.kind);
                return false;
            }
            _ if matches!(request.kind, Auxiliary::Chat) => {
                self.chat_status = "Live chat is unavailable.".into();
                return true;
            }
            _ => {
                self.status = match request.kind {
                    Auxiliary::Captions => "English captions are unavailable.",
                    Auxiliary::Transcript => "An English transcript is unavailable.",
                    _ => "YouTube did not return these details.",
                }
                .into();
                return true;
            }
        };
        if self.bridge.is_empty() {
            response.body = self.native_rows(request.kind, &response.body);
        }
        self.next_native_metadata(window, request.kind);
        match request.kind {
            Auxiliary::Segments => {}
            Auxiliary::Branding => {
                if let Some(title) = String::from_utf8_lossy(&response.body)
                    .lines()
                    .find_map(|l| l.strip_prefix("dearrow\t"))
                    && self.dearrow
                {
                    self.videos[index].title = title.into();
                }
            }
            Auxiliary::Comments => {
                self.detail_rows.retain(|(key, _)| key != "comment");
                self.detail_rows.extend(
                    String::from_utf8_lossy(&response.body)
                        .lines()
                        .filter_map(|line| line.split_once('\t'))
                        .map(|(key, value)| (key.into(), value.into())),
                );
            }
            Auxiliary::Metadata => {
                for line in String::from_utf8_lossy(&response.body).lines() {
                    let Some((key, value)) = line.split_once('\t') else {
                        continue;
                    };
                    match key {
                        "dearrow" if self.dearrow => self.videos[index].title = value.into(),
                        "likes" => self.metadata.push(("Likes".into(), value.into())),
                        "dislikes" => self
                            .metadata
                            .push(("Dislikes · Return YouTube Dislike".into(), value.into())),
                        "views" => self.metadata.push(("Views".into(), value.into())),
                        _ => {}
                    }
                }
            }
            Auxiliary::Related => {
                self.related = String::from_utf8_lossy(&response.body)
                    .lines()
                    .filter_map(Video::from_row)
                    .filter(|video| video.id != request.video_id)
                    .take(16)
                    .collect();
            }
            Auxiliary::RelatedThumb(index) => {
                let limits = sex_image::Limits {
                    max_width: 320,
                    max_height: 180,
                    max_pixels: 57_600,
                    max_input_bytes: 40_000,
                };
                if let Some(video) = self.related.get_mut(index) {
                    video.image = sex_image::decode(&response.body, &limits).ok();
                }
            }
            Auxiliary::Chat => {
                let chat: Vec<_> = String::from_utf8_lossy(&response.body)
                    .lines()
                    .filter_map(|line| line.split_once('\t'))
                    .map(|(author, message)| (String::from(author), String::from(message)))
                    .collect();
                if !chat.is_empty() {
                    self.live_chat = chat;
                    self.chat_status.clear();
                } else if self.live_chat.is_empty() {
                    self.chat_status = "Waiting for messages…".into();
                }
            }
            Auxiliary::Details => {
                self.detail_rows = String::from_utf8_lossy(&response.body)
                    .lines()
                    .filter_map(|line| line.split_once('\t'))
                    .map(|(key, value)| (key.into(), value.into()))
                    .collect();
                if let Some((_, title)) = self.detail_rows.iter().find(|(key, _)| key == "title")
                    && self.videos[index].title == self.videos[index].id
                {
                    self.videos[index].title = title.clone();
                }
                if self.detail_tab != DetailTab::Video {
                    self.status.clear();
                }
                if self.bridge.is_empty() && !self.videos[index].live {
                    self.start_auxiliary(window, Auxiliary::Comments);
                }
            }
            Auxiliary::Captions => {
                self.captions = captions::Captions::parse(&response.body);
                self.captions_on = self.captions.is_some();
                self.status = if self.captions_on {
                    "English captions on."
                } else {
                    "English captions are unavailable."
                }
                .into();
            }
            Auxiliary::Transcript => {
                let filename = format!("{}.txt", request.video_id);
                self.status = if files::write(window, filename.as_bytes(), &response.body).is_ok() {
                    format!("Saved transcript to /data/streamtube/{filename}")
                } else {
                    "Could not save the transcript.".into()
                };
            }
        }
        true
    }

    fn plan_watch_data(&mut self, window: &mut Window, ui: &Ui) {
        if self.page != Page::Detail {
            return;
        }
        let Some(video) = self.detail.and_then(|index| self.videos.get(index)) else {
            return;
        };
        let now = sex_pdx::get_ticks();
        if video.live && now >= self.chat_next {
            self.chat_next = now + 4800;
            if self.live_chat.is_empty() {
                self.chat_status = "Connecting to live chat…".into();
            }
            self.start_auxiliary(window, Auxiliary::Chat);
        } else if !self.watch_details_loaded {
            self.start_auxiliary(window, Auxiliary::Details);
        } else if !self.related_attempted {
            self.related_attempted = true;
            self.start_auxiliary(window, Auxiliary::Related);
        } else if let Some(index) = ui.visible_related().find(|&index| {
            self.related
                .get(index)
                .is_some_and(|video| !video.thumb_attempted)
        }) {
            self.related[index].thumb_attempted = true;
            self.start_auxiliary(window, Auxiliary::RelatedThumb(index));
        }
    }

    fn change_chat(&mut self, window: &mut Window, mode: ChatMode) {
        if self.chat_mode == mode {
            return;
        }
        self.chat_mode = mode;
        self.chat_next = sex_pdx::get_ticks() + 4800;
        self.live_chat.clear();
        self.chat_token = None;
        self.native_chat.clear();
        self.chat_status = "Connecting to live chat…".into();
        self.start_auxiliary(window, Auxiliary::Chat);
    }

    fn open_related(&mut self, window: &mut Window, ui: &mut Ui, index: usize) {
        let Some(video) = self.related.get(index) else {
            return;
        };
        let index = if let Some(index) = self.videos.iter().position(|item| item.id == video.id) {
            index
        } else {
            self.videos.push(video.clone());
            self.videos.len() - 1
        };
        self.open_detail(window, ui, index);
    }

    fn toggle_captions(&mut self, window: &mut Window) {
        if self.captions.is_some() {
            self.captions_on = !self.captions_on;
            return;
        }
        if self.sponsorblock && self.stream.is_none() && !self.bridge.is_empty() {
            self.status = "Captions require the original timeline. Disable SponsorBlock and reopen the video.".into();
            return;
        }
        self.status = "Loading English captions...".into();
        self.start_auxiliary(window, Auxiliary::Captions);
    }

    fn caption(&self) -> Option<&str> {
        if !self.captions_on {
            return None;
        }
        let playback = self.inline_playback.as_ref()?;
        self.captions.as_ref()?.active(playback.position_ms)
    }

    fn volume(&mut self, delta: i16) {
        self.volume = (i16::from(self.volume) + delta).clamp(0, 100) as u8;
        if let Some(engine) = &mut self.engine {
            engine.set_volume(self.volume);
        }
        self.status = format!("Volume {}%", self.volume);
    }

    fn speed(&mut self, delta: i32) {
        self.speed = (self.speed as i32 + delta).clamp(25, 300) as u32;
        if let Some(engine) = &mut self.engine {
            engine.set_speed(self.speed);
        }
        self.status = format!("Speed {}.{:02}x", self.speed / 100, self.speed % 100);
    }

    fn scroll_detail(&mut self, delta: isize) {
        let comments = self
            .detail_rows
            .iter()
            .filter(|(key, _)| key == "comment")
            .count();
        self.detail_offset = self
            .detail_offset
            .saturating_add_signed(delta)
            .min(comments.saturating_sub(1));
    }

    fn back(&mut self, window: &mut Window) {
        if self.page == Page::Detail {
            self.stop(window);
            self.page = self.detail_back;
            self.detail = None;
            self.metadata.clear();
            self.detail_rows.clear();
            self.status.clear();
        }
    }

    fn subscribe(&mut self, window: &mut Window) {
        let Some(video) = self.videos.get(self.selected) else {
            return;
        };
        if video.channel_id.is_empty() {
            self.status = "Creator information is unavailable for this video.".into();
            return;
        }
        let mut subscriptions = read_library(window, b"subscriptions");
        if let Some(index) = subscriptions
            .iter()
            .position(|item| item.channel_id == video.channel_id)
        {
            subscriptions.remove(index);
            self.status = format!("Unfollowed {}", video.channel);
        } else {
            subscriptions.insert(0, video.copy_metadata());
            self.status = format!("Following {}", video.channel);
        }
        if !write_library(window, b"subscriptions", &subscriptions) {
            self.status = "Could not save the subscription.".into();
        }
    }

    fn copy_link(&mut self, window: &mut Window) {
        if let Some(video) = self.videos.get(self.selected) {
            let link = format!("https://www.youtube.com/watch?v={}", video.id);
            self.status = if clipboard::copy(window, &link).is_ok() {
                "YouTube link copied.".into()
            } else {
                "Could not copy the link.".into()
            };
        }
    }

    fn check_player(&mut self, window: &mut Window, ui: &Ui) -> bool {
        if self.engine.is_some() {
            self.sponsor_skip(window);
        }
        let Some(engine) = &mut self.engine else {
            return false;
        };
        let update = engine.step(window);
        let now = sex_pdx::get_ticks();
        let state = self.inline_playback.as_mut().unwrap();
        if let Some(stream) = &self.stream {
            state.position_ms =
                (stream.position.offset() + engine.position_ms()).min(stream.position.total);
            state.duration_ms = stream.position.total;
        } else {
            state.position_ms = engine.position_ms();
            state.duration_ms = engine.duration_ms();
        }
        state.paused = engine.paused() || self.playback_ended;
        let mut dirty = false;
        match update {
            player::Update::Frame => {
                if let Some((_, width, height)) = engine.picture() {
                    if !self.first_frame_seen {
                        self.first_frame_seen = true;
                        sex_pdx::serial_record!(
                            "[streamtube.inline.frame] w={} h={} duration_ms={}",
                            width,
                            height,
                            state.duration_ms
                        );
                        self.status.clear();
                    }
                    dirty = ui.has_inline_player() || state.fullscreen;
                }
            }
            player::Update::Failed(error) => {
                if self.bridge.is_empty()
                    && error == "Media server returned HTTP 403."
                    && self.native_refreshes == 0
                    && let Some(video) = self.active_video.as_ref().map(Video::copy_metadata)
                {
                    let resume_ms = state.position_ms;
                    self.native_refreshes = 1;
                    self.stop_engine_inner(window, false);
                    self.native_resume_ms = Some(resume_ms);
                    self.status = "Refreshing the video connection...".into();
                    sex_pdx::serial_record!(
                        "[streamtube.native.refresh] id={} at_ms={} attempt=1",
                        video.id,
                        resume_ms
                    );
                    self.start_native(window, native::PLAYER_URL, Some(video));
                    return true;
                }
                if self.bridge.is_empty() && error == "Media server returned HTTP 403." {
                    sex_pdx::serial_record!(
                        "[streamtube.native.fail] id={} status=403 at_ms={} refreshes={}",
                        self.active_video.as_ref().map_or("unknown", |video| video.id.as_str()),
                        state.position_ms,
                        self.native_refreshes
                    );
                }
                self.status = error;
                self.stop_engine(window);
                return true;
            }
            player::Update::Ended if !self.playback_ended => {
                if let Some(next) = self
                    .stream
                    .as_ref()
                    .and_then(|stream| stream.position.next())
                {
                    self.jump_stream(window, next, false);
                    return true;
                }
                self.status = "Playback finished.".into();
                state.paused = true;
                self.playback_ended = true;
                dirty = true;
            }
            _ => {}
        }
        if (self.first_frame_seen || engine.position_ms() > 0)
            && let Some(video) = self.playing_video.take()
        {
            let _ = store_video(window, b"history", &video, false);
            self.status.clear();
            dirty = true;
        }
        if !state.paused && now - self.last_player_paint >= 300 {
            self.last_player_paint = now;
            dirty = true;
        }
        dirty
    }

    fn thumbnail(&mut self, window: &mut Window, ui: &Ui) -> bool {
        if self.bridge.is_empty() {
            return self.native_thumbnail(window, ui);
        }
        if self.pending.is_some() || self.engine.is_some() {
            return false;
        }
        let Some(index) = ui
            .visible()
            .find(|i| self.videos.get(*i).is_some_and(|v| !v.thumb_attempted))
        else {
            return false;
        };
        self.videos[index].thumb_attempted = true;
        let route = format!(
            "/thumb/{}?dearrow={}",
            self.videos[index].id,
            u8::from(self.dearrow)
        );
        let limits = sex_image::Limits {
            max_width: 320,
            max_height: 180,
            max_pixels: 57_600,
            max_input_bytes: 40_000,
        };
        if let Ok((200, body)) = self.request(window, &route) {
            self.videos[index].image = sex_image::decode(body, &limits).ok();
            return self.videos[index].image.is_some();
        }
        false
    }

    /// Thumbnails straight from YouTube's image host, one at a time beside
    /// whatever else runs, for the cards on screen first and then the next few.
    fn native_thumbnail(&mut self, window: &mut Window, ui: &Ui) -> bool {
        if let Some(mut request) = self.thumb_request.take() {
            let reply = match request.exchange.poll(window) {
                Ok(false) => {
                    self.thumb_request = Some(request);
                    return false;
                }
                Ok(true) => request.exchange.finish(),
                Err(e) => Err(e),
            };
            let limits = sex_image::Limits {
                max_width: 480,
                max_height: 360,
                max_pixels: 480 * 360,
                max_input_bytes: native::MAX_THUMBNAIL,
            };
            let image = match reply {
                Ok(reply) if reply.head.status == 200 => sex_image::decode(&reply.body, &limits).ok(),
                _ => None,
            };
            let Some(image) = image else {
                return false;
            };
            if let Some(video) = self.videos.iter_mut().find(|v| v.id == request.key) {
                video.image = Some(image);
                return ui.visible().any(|i| self.videos.get(i).is_some_and(|v| v.id == request.key));
            }
            return false;
        }
        // Keep decoded pictures near the view only, so long result lists stay small.
        let first = ui.visible().next().unwrap_or(self.offset);
        let keep = first.saturating_sub(24)..first + 60;
        for (index, video) in self.videos.iter_mut().enumerate() {
            if !keep.contains(&index) && video.thumb_attempted {
                video.image = None;
                video.thumb_attempted = false;
            }
        }
        if self.page == Page::Detail || self.engine.is_some() {
            return false;
        }
        let next = ui.visible().chain(ui.visible().max().map_or(0, |i| i + 1)..first + 24)
            .find(|i| self.videos.get(*i).is_some_and(|v| !v.thumb_attempted));
        let Some(index) = next else {
            return false;
        };
        self.videos[index].thumb_attempted = true;
        let id = self.videos[index].id.clone();
        let url = native::thumbnail_url(&id);
        let request = sex_fetch::Request::get(&url);
        if let Ok(exchange) = net::Exchange::start(window, &request, None, native::MAX_THUMBNAIL) {
            self.thumb_request = Some(SideRequest { key: id, exchange });
        }
        false
    }

    fn save_selected(&mut self, window: &mut Window, path: &'static [u8], success: &'static str) {
        if let Some(video) = self.videos.get(self.selected) {
            self.status = if store_video(window, path, video, true) {
                success.into()
            } else {
                "Could not save the library.".into()
            };
            if matches!(self.page, Page::Favorites | Page::WatchLater)
                && self.library_path() == path
            {
                self.videos = read_library(window, path);
                self.selected = self.selected.min(self.videos.len().saturating_sub(1));
            }
        }
    }

    fn setting(&mut self, window: &mut Window, sponsor: bool) {
        if sponsor {
            self.sponsorblock = !self.sponsorblock;
        } else {
            self.dearrow = !self.dearrow;
        }
        self.save_settings(window);
    }

    fn save_settings(&mut self, window: &mut Window) {
        let quality = [240, 360, 480, 720, 1080]
            .iter()
            .position(|value| *value == self.quality)
            .unwrap_or(1);
        let settings = [
            b'0' + u8::from(self.sponsorblock),
            b'0' + u8::from(self.dearrow),
            b'0' + u8::from(self.audio_only),
            b'0' + quality as u8,
            b'0' + u8::from(self.high_resolution),
        ];
        if files::write(window, b"settings", &settings).is_err() {
            self.status = "Could not save settings.".into();
        }
    }

    fn select(&mut self, delta: isize, ui: &Ui) {
        if self.page == Page::Detail {
            if self.detail_tab == DetailTab::Comments {
                self.scroll_detail(delta);
            }
            return;
        }
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.videos.len().saturating_sub(1));
        let shown = ui.visible().count().max(1);
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if self.selected >= self.offset + shown {
            self.offset = self.selected + 1 - shown;
        }
    }

    fn poll_suggestions(&mut self, window: &mut Window) -> bool {
        let Some(mut request) = self.suggest_request.take() else {
            return false;
        };
        let reply = match request.exchange.poll(window) {
            Ok(false) => {
                self.suggest_request = Some(request);
                return false;
            }
            Ok(true) => request.exchange.finish(),
            Err(e) => Err(e),
        };
        if !self.editing || self.query.trim() != request.key {
            return false;
        }
        match reply {
            Ok(reply) if reply.head.status == 200 => {
                self.suggestions = native::suggestions(&String::from_utf8_lossy(&reply.body));
                !self.suggestions.is_empty()
            }
            _ => false,
        }
    }

    fn maybe_suggest(&mut self, window: &mut Window) -> bool {
        let query = self.query.trim();
        if !self.editing
            || !(2..=100).contains(&query.len())
            || query.contains("://")
            || self.suggested_query == query
            || sex_pdx::get_ticks() < self.suggest_at
        {
            return false;
        }
        self.suggested_query = query.into();
        if self.bridge.is_empty() {
            let url = format!("{}{}", native::SUGGEST_URL, escape(query));
            if let Some(mut request) = self.suggest_request.take() {
                request.exchange.cancel(window);
            }
            if let Ok(exchange) =
                net::Exchange::start(window, &sex_fetch::Request::get(&url), None, 64 * 1024)
            {
                self.suggest_request = Some(SideRequest { key: query.into(), exchange });
            }
            return false;
        }
        let path = format!("/suggest?q={}", escape(query));
        if let Ok((200, body)) = self.request(window, &path) {
            self.suggestions = String::from_utf8_lossy(body)
                .lines()
                .take(5)
                .map(String::from)
                .collect();
        }
        true
    }

    fn key(&mut self, window: &mut Window, ui: &mut Ui, key: Key) {
        self.suggest_at = sex_pdx::get_ticks() + 500;
        self.suggestions.clear();
        self.suggested_query.clear();
        if key.control {
            match key.code {
                0x21 => self.editing = true,
                0x1e if self.editing => self.query.clear(),
                0x2f => {
                    if let Ok(value) = clipboard::paste(window) {
                        self.editing = true;
                        self.query = value
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(MAX_QUERY)
                            .collect();
                        while self.query.len() > MAX_QUERY {
                            self.query.pop();
                        }
                    }
                }
                0x1f => self.save_selected(window, b"watch-later", "Watch later updated."),
                0x30 => self.save_selected(window, b"favorites", "Favorites updated."),
                0x16 => self.subscribe(window),
                0x20 => self.start_selected(true),
                0x14 if self.page == Page::Detail => {
                    self.status = "Saving an English transcript...".into();
                    self.start_auxiliary(window, Auxiliary::Transcript);
                }
                0x23 => self.page(window, ui, Page::History),
                0x13 => self.page(window, ui, Page::Home),
                _ => {}
            }
            return;
        }
        match key.code {
            0x01 => {
                if self
                    .inline_playback
                    .as_ref()
                    .is_some_and(|state| state.fullscreen)
                {
                    self.fullscreen(window);
                } else if let Some(transfer) = self.transfer.take() {
                    let _ = files::remove(window, transfer.path.as_bytes());
                    self.status = "Download cancelled.".into();
                } else if self.pending.take().is_some() {
                    self.status = "Playback request cancelled.".into();
                } else {
                    self.back(window);
                }
                self.editing = false;
            }
            0x1c | 0x60 => {
                if self.editing {
                    self.submit(window, ui);
                } else if self.page == Page::Detail {
                    if self.engine.is_some() {
                        self.toggle_pause(window);
                    } else {
                        self.start_selected(false);
                    }
                } else if self.selected < self.videos.len() {
                    self.open_detail(window, ui, self.selected);
                }
            }
            0x39 if self.engine.is_some() && !self.editing => self.toggle_pause(window),
            0x32 if self.engine.is_some() && !self.editing => self.mute(),
            0x21 if self.engine.is_some() && !self.editing => self.fullscreen(window),
            0x2e if self.engine.is_some() && !self.editing => self.toggle_captions(window),
            0x1a if self.engine.is_some() && !self.editing => self.speed(-25),
            0x1b if self.engine.is_some() && !self.editing => self.speed(25),
            0x48 | 0x67
                if self.engine.is_some()
                    && self.detail_tab == DetailTab::Video
                    && !self.editing =>
            {
                self.volume(5)
            }
            0x50 | 0x6c
                if self.engine.is_some()
                    && self.detail_tab == DetailTab::Video
                    && !self.editing =>
            {
                self.volume(-5)
            }
            0x4b | 0x69 if self.engine.is_some() && !self.editing => {
                if let Some(state) = self.inline_playback.as_ref() {
                    self.seek(window, state.position_ms.saturating_sub(5000));
                }
            }
            0x4d | 0x6a if self.engine.is_some() && !self.editing => {
                if let Some(state) = self.inline_playback.as_ref() {
                    self.seek(window, state.position_ms.saturating_add(5000));
                }
            }
            0x0e if self.editing => {
                self.query.pop();
            }
            _ if self.editing => {
                if let Some(c) = sex_app::text(key).filter(|c| !c.is_control()) {
                    if self.query.len() + c.len_utf8() <= MAX_QUERY {
                        self.query.push(c);
                    }
                }
            }
            _ => match sex_app::nav(key) {
                Some(Nav::Left) => self.select(-1, ui),
                Some(Nav::Right) => self.select(1, ui),
                Some(Nav::Up) => self.select(-(ui.columns() as isize), ui),
                Some(Nav::Down) => self.select(ui.columns() as isize, ui),
                Some(Nav::Home) => self.select(-(self.selected as isize), ui),
                Some(Nav::End) => self.select(self.videos.len() as isize, ui),
                _ => {
                    if let Some(c) = sex_app::text(key).filter(|c| !c.is_control()) {
                        self.editing = true;
                        self.query.clear();
                        self.query.push(c);
                    }
                }
            },
        }
    }

    fn pointer(&mut self, window: &mut Window, ui: &mut Ui, pointer: Pointer) -> bool {
        match pointer.kind {
            Kind::Wheel { steps } => {
                if ui.comments_at(i32::from(pointer.x), i32::from(pointer.y)) {
                    self.scroll_detail(-isize::from(steps));
                } else {
                    self.select(-isize::from(steps) * ui.columns() as isize, ui);
                }
                return true;
            }
            Kind::Down { button: 0 | 2 } => {}
            _ => return false,
        }
        let Some(action) = ui.hit(i32::from(pointer.x), i32::from(pointer.y)) else {
            return false;
        };
        match action {
            Action::SearchField => self.editing = true,
            Action::Suggestion(index) => {
                if let Some(suggestion) = self.suggestions.get(index) {
                    self.query = suggestion.clone();
                    self.suggestions.clear();
                    self.submit(window, ui);
                }
            }
            Action::Submit => self.submit(window, ui),
            Action::SearchFilter(filter) => {
                if self.page == Page::Search {
                    self.search_filter = filter;
                    self.apply_search_filter();
                }
            }
            Action::Related(index) => self.open_related(window, ui, index),
            Action::ChatMode(mode) => self.change_chat(window, mode),
            Action::Page(page) => self.page(window, ui, page),
            Action::Topic(topic) => {
                self.topic = topic;
                self.page(window, ui, Page::Home);
            }
            Action::Video(index) => {
                self.selected = index;
                self.editing = false;
                if matches!(pointer.kind, Kind::Down { button: 2 }) {
                    self.save_selected(window, b"watch-later", "Watch later updated.");
                } else {
                    self.open_detail(window, ui, index);
                }
            }
            Action::Play => {
                if self.engine.is_some() {
                    self.toggle_pause(window);
                } else {
                    self.start_selected(false);
                }
            }
            Action::Stream => {
                if let Some(video) = self.videos.get(self.selected).filter(|video| !video.live) {
                    let video = video.copy_metadata();
                    self.stop_engine(window);
                    self.start_media(video, false, self.quality, Some(StreamPosition::default()));
                }
            }
            Action::Save => self.save_selected(window, b"watch-later", "Watch later updated."),
            Action::Favorite => self.save_selected(window, b"favorites", "Favorites updated."),
            Action::CopyLink => self.copy_link(window),
            Action::Subscribe => self.subscribe(window),
            Action::DetailTab(tab) => self.detail_tab(tab),
            Action::DetailScroll(delta) => self.scroll_detail(delta),
            Action::ToggleCommentSort => self.change_comment_sort(window),
            Action::Download => self.start_selected(true),
            Action::Back => self.back(window),
            Action::PauseResume => self.toggle_pause(window),
            Action::SeekTo(ms) => self.seek(window, ms),
            Action::ToggleMute => self.mute(),
            Action::ToggleCaptions => self.toggle_captions(window),
            Action::ToggleFullscreen => self.fullscreen(window),
            Action::StopPlayback => {
                self.stop(window);
                self.status.clear();
            }
            Action::ToggleAudio => {
                self.audio_only = !self.audio_only;
                self.save_settings(window);
            }
            Action::ToggleHighResolution => {
                self.high_resolution = !self.high_resolution;
                self.save_settings(window);
            }
            Action::CycleQuality => {
                self.quality = match self.quality {
                    240 => 360,
                    360 => 480,
                    480 => 720,
                    720 => 1080,
                    _ => 240,
                };
                self.save_settings(window);
                if let (Some(stream), Some(state)) = (&mut self.stream, &self.inline_playback) {
                    stream.quality = self.quality;
                    let at = state.position_ms.min(stream.position.total - 1);
                    self.jump_stream(window, at, true);
                } else if self.page == Page::Detail {
                    self.status = format!("Next online playback: up to {}p", self.quality);
                }
            }
            Action::ToggleSponsorBlock => self.setting(window, true),
            Action::ToggleDeArrow => self.setting(window, false),
        }
        true
    }
}

fn segment_options(quality: u16, segment: u64) -> String {
    format!("quality={quality}&segment={segment}")
}

fn read_library(window: &mut Window, path: &[u8]) -> Vec<Video> {
    let mut buf = vec![0; 28_000];
    let Ok(len) = files::read(window, path, &mut buf) else {
        return Vec::new();
    };
    String::from_utf8_lossy(&buf[..len])
        .lines()
        .filter_map(Video::from_row)
        .take(MAX_LIBRARY)
        .collect()
}

fn store_video(window: &mut Window, path: &[u8], video: &Video, toggle: bool) -> bool {
    let mut videos = read_library(window, path);
    let previous = videos.iter().position(|item| item.id == video.id);
    if let Some(index) = previous {
        videos.remove(index);
    }
    if !toggle || previous.is_none() {
        videos.insert(0, video.copy_metadata());
    }
    write_library(window, path, &videos)
}

fn write_library(window: &mut Window, path: &[u8], videos: &[Video]) -> bool {
    let mut text = String::new();
    for video in videos.iter().take(MAX_LIBRARY) {
        let _ = writeln!(
            text,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}",
            video.id,
            video.title,
            video.channel,
            video.duration,
            video.channel_id,
            if video.live { "live" } else { "" },
            if video.short { "short" } else { "" }
        );
    }
    files::write(window, path, text.as_bytes()).is_ok()
}

/// A standalone download's picture, saved beside its sound track `{id}.m4a`.
fn saved_video_path(id: &str) -> String {
    format!("{id}.v.mp4")
}

fn media_path(id: &str, audio: bool) -> String {
    format!("{id}.{}", if audio { "m4a" } else { "mp4" })
}

fn bridge_origin(value: &str) -> Option<String> {
    let value = value.trim().trim_end_matches('/');
    let host = value
        .strip_prefix("http://")
        .or_else(|| value.strip_prefix("https://"))?;
    if host.is_empty()
        || host.len() > 115
        || !host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-:".contains(&byte))
    {
        return None;
    }
    Some(value.into())
}

fn valid_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn from_youtube(url: &str) -> Option<(&str, &str)> {
    let url = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let (host, path) = url.split_once('/')?;
    matches!(
        host,
        "youtu.be" | "www.youtu.be" | "youtube.com" | "www.youtube.com" | "m.youtube.com"
    )
    .then_some((host, path.split('#').next()?))
}

fn video_id(query: &str) -> Option<&str> {
    if valid_id(query) {
        return Some(query);
    }
    let (host, path) = from_youtube(query)?;
    let id = if matches!(host, "youtu.be" | "www.youtu.be") {
        path.split('?').next()?
    } else if let Some((name, args)) = path.split_once('?')
        && name == "watch"
    {
        args.split('&').find_map(|pair| pair.strip_prefix("v="))?
    } else {
        let (kind, rest) = path.split_once('/')?;
        if !matches!(kind, "shorts" | "live" | "embed") {
            return None;
        }
        rest.split('?').next()?
    };
    valid_id(id).then_some(id)
}

fn playlist_id(query: &str) -> Option<&str> {
    let (host, path) = from_youtube(query)?;
    let (kind, args) = path.split_once('?')?;
    if !host.ends_with("youtube.com") || kind != "playlist" {
        return None;
    }
    let id = args
        .split('&')
        .find_map(|pair| pair.strip_prefix("list="))?;
    ((12..=80).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)))
    .then_some(id)
}

/// Undo [`escape`]: the query a native search route carries.
fn unescape(input: &str) -> String {
    let bytes = input.as_bytes();
    let hex = |b: u8| char::from(b).to_digit(16);
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn escape(input: &str) -> String {
    let mut result = String::new();
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            result.push(char::from(byte));
        } else {
            let _ = write!(result, "%{byte:02X}");
        }
    }
    result
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    sex_pdx::serial_record!("[streamtube.fatal] {}", info);
    sex_pdx::task_finish(1)
}

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    sex_app::with_stack(512 * 1024, run)
}

extern "C" fn run() -> ! {
    let mut window = Window::open();
    window.title(b"Stream Tube");
    let mut ui = Ui::new();
    let mut app = App::new(&mut window);
    sex_pdx::serial_record!(
        "[streamtube.ready] target={} task={}",
        window.target,
        window.task
    );
    if app.query.is_empty() {
        app.page(&mut window, &mut ui, Page::Home);
    } else {
        app.submit(&mut window, &mut ui);
    }
    ui.draw(&mut window, &app);
    loop {
        let delay = if app.engine.is_some() && !app.playback_ended {
            5
        } else if app.transfer.is_some()
            || app.auxiliary.is_some()
            || app.native_request.is_some()
            || app.thumb_request.is_some()
            || app.suggest_request.is_some()
        {
            10
        } else {
            100
        };
        let mut used_video_redraw = false;
        let dirty = match window.next_within(delay) {
            Some(Event::Close) => {
                if let Some(transfer) = app.transfer.take() {
                    let _ = files::remove(&mut window, transfer.path.as_bytes());
                }
                app.stop(&mut window);
                window.close()
            }
            Some(Event::Key(key)) => {
                app.reveal_fullscreen_controls(&window);
                app.key(&mut window, &mut ui, key);
                true
            }
            Some(Event::Pointer(pointer)) => {
                let revealed = app.reveal_fullscreen_controls(&window);
                if revealed { true } else { app.pointer(&mut window, &mut ui, pointer) }
            }
            Some(Event::Resize { .. }) => {
                app.fullscreen_state(window.fullscreen());
                true
            }
            Some(_) => false,
            None => {
                app.prefetch_segment(&mut window);
                let status = app.status.clone();
                let auxiliary = app.check_auxiliary(&mut window, &ui);
                let player = app.check_player(&mut window, &ui);
                if auxiliary {
                    true
                } else if player {
                    if status == app.status {
                        used_video_redraw = ui.redraw_video(&mut window, &app);
                    }
                    true
                } else {
                    app.more_results(&mut window);
                    app.poll_native(&mut window)
                        || app.poll_suggestions(&mut window)
                        || app.check_playback(&mut window)
                        || app.download(&mut window)
                        || app.maybe_suggest(&mut window)
                        || app.thumbnail(&mut window, &ui)
                }
            }
        };
        if dirty && !used_video_redraw {
            ui.draw(&mut window, &app);
        }
    }
}
