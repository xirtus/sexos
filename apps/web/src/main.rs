// SPDX-License-Identifier: GPL-3.0-only
//! Kaleidoscope (formerly Web): the graphical browser. `run kaleidoscope` shows its welcome page, `run +net kaleidoscope
//! https://example.com` opens a site, `run kaleidoscope @page.html` a file in its folder.
//!
//! Pages are parsed, styled and laid out here by sex-html and drawn by sex-web
//! (Geist text, boxes, PNG/JPEG pictures) into the window's pixel surface. All of it
//! runs inside this program's own confinement: a hostile page can only crash this
//! window. Page scripts run in QuickJS on wasmi (sex-js), confined again inside that
//! interpreter. Keys: Up/Down/Space/PgUp/PgDn/Home/End scroll, Right/Left pick a link
//! or button, Enter opens it, Backspace goes back, `/` types an address, F11 closes.
//! A page's own key handlers see each key first and may keep it.
#![no_std]
#![no_main]

extern crate alloc;

static PRIVATE_DIAGNOSTICS: sex_web::private_diagnostics::Policy = sex_web::private_diagnostics::Policy::new();

/// Content-bearing browser diagnostics stop for this process after a private
/// tab opens. A deferred callback can outlive its tab and run after a switch.
macro_rules! web_record {
    ($($arg:tt)*) => {
        if crate::PRIVATE_DIAGNOSTICS.allow_content() { sex_pdx::serial_record!($($arg)*); }
    };
}

mod download;
mod watch_playback;
mod webfont;
mod media;
mod fullscreen;
mod capture;
mod rtc;
mod webaudio;
mod recorder;
mod mse;
mod keys;
mod profile;
mod state_file;
mod shields;
mod extensions;
mod tabs;
mod panel;
mod session;
mod viewport;
mod websocket;
mod code_store;
mod http_cache;
mod selftest;
mod agent;
mod agent_selftest;
mod watch_data;
mod watch_network;
mod watch_ui;
mod site_settings;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use sex_app::{files, nav, net, Event, Nav, Window};
use sex_web::sex_html::{self, layout::Page, Host};
use sex_js::{Document, Script};
use sex_web::{Fonts, BAR};

/// Narrowest half of a split view.
const SPLIT_MIN: i32 = 320;
/// The line between the halves of a split view.
const SPLIT_GAP: i32 = 2;
/// The side panel's width, at the right of the window.
const PANEL_W: i32 = 360;

const WELCOME: &str = include_str!("welcome.html");
/// Pages built into the program, by `about:` address. The games are plain HTML and
/// JavaScript on Canvas 2D, so they exercise the same engine as any web page.
const BUILT_IN: &[(&str, &str)] = &[
    ("about:welcome", WELCOME),
    ("about:shortcuts", include_str!("shortcuts.html")),
    ("about:blank", "<title></title>"),
    ("about:games", include_str!("games/index.html")),
    ("about:solitaire", include_str!("games/solitaire.html")),
    ("about:chess", include_str!("games/chess.html")),
    ("about:maze", include_str!("games/maze.html")),
    ("about:chess3d", include_str!("games/chess3d.html")),
    ("about:pinball", include_str!("games/pinball.html")),
    // Scripts the built-in pages load by relative `src`.
    ("about:chess-engine.js", include_str!("games/chess-engine.js")),
    ("about:three.cjs", include_str!("games/three.cjs")),
];
fn built_in(url: &str) -> Option<&'static str> { BUILT_IN.iter().find(|(a, _)| *a == url).map(|(_, p)| *p) }
/// The page a run without arguments opens: this program is also built as `solitaire`
/// `chess`, `maze`, `chess3d` and `pinball`, which start on their game.
fn first_page() -> &'static str {
    match env!("CARGO_BIN_NAME") { "solitaire" => "about:solitaire", "chess" => "about:chess", "maze" => "about:maze", "chess3d" => "about:chess3d", "pinball" => "about:pinball", _ => "about:welcome" }
}
const SOURCE_MAX: usize = 4 << 20;
const MAX_SHEETS: usize = 8;
const MAX_IMAGES: usize = 128;
/// Quick images can appear in the first paint; slower ones join the page later.
const INITIAL_PICTURE_GRACE_MS: u64 = 250;
const INITIAL_PICTURE_FLOWS: usize = 4;
const MAX_REDIRECTS: usize = 6;
const MAX_SCRIPTS: usize = 128;
/// Most ES modules one page may load.
const MAX_MODULES: usize = 256;
/// Largest body a script's `fetch` may load (a game's data file, say).
const FETCH_MAX: usize = 32 << 20;
const PREFLIGHT_MAX: usize = 64 * 1024;
/// Most bytes one script or module may have: app bundles (YouTube's is about 10 MB) run
/// past what an HTML page or style sheet needs.
const SCRIPT_MAX: usize = 32 << 20;
/// Largest video or sound file: it plays while it downloads, but is kept whole so
/// it can be seeked back through.
const MEDIA_MAX: usize = 256 << 20;
/// How long one tick may spend taking in media downloads.
const MEDIA_LOAD_BUDGET_MS: u64 = 4;
/// How long one tick may spend polling script `fetch`/XHR requests.
const FETCH_BUDGET_MS: u64 = 4;
/// How often a running CSS animation is drawn (about 30 a second).
const ANIMATION_FRAME_MS: u64 = 33;
/// What a load the person stopped ends with.
const STOPPED: &[u8] = b"Stopped.";
/// How long page timers wait after an address-bar key, and for how long in a row.
const BAR_HOLD_MS: u64 = 120;
const BAR_HOLD_MAX_MS: u64 = 1000;

/// Frames put on screen, counted for the `[web.pace]` line.
static FRAMES_SHOWN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// Why the page polls (see `Pace::report`), packed by `tick_inner`.
static PACE_WHY: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// How smoothly the window ran: once a second with any work in it, one `[web.pace]`
/// line says how many frames were shown, how long the loop was busy, and the longest
/// single stretch spent on an input event and on a timer tick. Input waits behind
/// whichever is running, so the worst stretch is the worst delay a key or click saw.
#[derive(Default)]
struct Pace { since: u64, busy: u64, worst_event: u64, worst_tick: u64, events: u32, ticks: u32 }

impl Pace {
    fn event(&mut self, began: u64) { let d = sex_pdx::get_ticks() - began; self.busy += d; self.worst_event = self.worst_event.max(d); self.events += 1; self.report(); }
    fn tick(&mut self, began: u64) { let d = sex_pdx::get_ticks() - began; self.busy += d; self.worst_tick = self.worst_tick.max(d); self.ticks += 1; self.report(); }
    fn report(&mut self) {
        let now = sex_pdx::get_ticks();
        if self.since == 0 { self.since = now; }
        if now - self.since < 1000 { return; }
        let frames = FRAMES_SHOWN.swap(0, core::sync::atomic::Ordering::Relaxed);
        if frames > 0 || self.busy > 0 {
            // What kept the page's timer short at the last tick: media loads, script fetches
            // (going+waiting), late pictures (going+waiting), media waiting or asked.
            let why = PACE_WHY.load(core::sync::atomic::Ordering::Relaxed);
            web_record!("[web.pace] ms={} frames={} busy_ms={} events={} worst_event_ms={} ticks={} worst_tick_ms={} poll=m{}/f{}+{}/p{}+{}/w{}", now - self.since, frames, self.busy, self.events, self.worst_event, self.ticks, self.worst_tick,
                why >> 24 & 15, why >> 20 & 15, why >> 16 & 15, why >> 12 & 15, why >> 4 & 255, why & 15);
        }
        *self = Pace { since: now, ..Default::default() };
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    web_record!("[web.fatal] {}", info);
    sex_pdx::task_finish(1);
}

fn clock() -> u64 { sex_pdx::get_ticks().saturating_mul(1_000_000) }

/// Stop asked while a page's own scripts run (see `script_stop`); cleared with
/// `Browser::stop` when the main loop takes its next event.
static SCRIPT_STOP: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// That Stop was a click in the bar: if it was on the Stop button, it is not also a Reload.
static STOP_PRESS: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static URGENT_AT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// The window (target, task) and the height of its bar, for `script_stop`.
static WINDOW_IS: [core::sync::atomic::AtomicU32; 3] = [const { core::sync::atomic::AtomicU32::new(0) }; 3];

/// The browser whose page script is being evaluated right now, for `script_stop` to
/// keep its address bar alive (`Browser::serve_bar`); null otherwise.
static SERVING: core::sync::atomic::AtomicPtr<Browser> = core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());
/// The script being served is a loaded page's timers, not a loading page's own scripts:
/// Escape and the Reload button then mean what they usually do.
static SERVING_LOADED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Lends the browser to `script_stop` for the length of one script evaluation.
struct Serving;
impl Serving {
    fn arm(browser: &mut Browser) -> Self { SERVING.store(browser, core::sync::atomic::Ordering::Relaxed); Serving }
}
impl Drop for Serving {
    fn drop(&mut self) { SERVING.store(core::ptr::null_mut(), core::sync::atomic::Ordering::Relaxed); }
}

/// The script engine asks this each time it reads its clock, so also in the middle of
/// one long script: Escape, a Control or Alt shortcut, a click in the bar or tabs, or
/// closing the window ends the page's loading scripts. What was pressed stays queued
/// for the main loop, so the click or the shortcut then does its own work.
fn script_stop() -> bool {
    use core::sync::atomic::Ordering::Relaxed;
    if SCRIPT_STOP.load(Relaxed) { return true; }
    let now = sex_pdx::get_ticks();
    if now < URGENT_AT.load(Relaxed) + 16 { return false; }
    URGENT_AT.store(now, Relaxed);
    let browser = SERVING.load(Relaxed);
    if !browser.is_null() {
        // Armed by `Serving::arm` around one script evaluation: the browser is not
        // otherwise touched until that evaluation returns.
        if unsafe { (*browser).serve_bar() } { SCRIPT_STOP.store(true, Relaxed); return true; }
        return false;
    }
    let seen = sex_app::urgent(WINDOW_IS[0].load(Relaxed), WINDOW_IS[1].load(Relaxed));
    let press = seen.press.is_some_and(|(_, y)| y < WINDOW_IS[2].load(Relaxed) as i32);
    if !(seen.escape || seen.shortcut || seen.close || press) { return false; }
    if press { STOP_PRESS.store(true, Relaxed); }
    SCRIPT_STOP.store(true, Relaxed);
    sex_pdx::serial_record!("[web.stop] script=1 escape={} press={}", seen.escape as u8, press as u8);
    true
}
/// Seconds since the Unix epoch, for cookie expiry.
fn wall() -> u64 { sex_pdx::civil_time_ms().unwrap_or(0) / 1000 }

/// A loaded reply: final address, status, header lines for scripts, body.
struct Loaded { url: String, status: u16, headers: String, body: Vec<u8> }

/// Network requests a page's scripts may have going at once. The network service makes
/// flows as they are asked for; this keeps one page from asking for hundreds.
const PARALLEL: usize = 16;
/// Pictures scripts add after loading: at most this many per page, this many at once.
const MAX_LATE_PICTURES: usize = 512;
const PICTURES_PARALLEL: usize = 8;
/// The size a late picture is fitted within when where it shows is not known yet.
const LATE_PICTURE_FIT: (usize, usize) = (640, 640);
/// `send`'s word that the service has no flow free right now.
const BUSY: &[u8] = b"busy";
fn pause() { let until = sex_pdx::get_ticks() + 5; while sex_pdx::get_ticks() < until { sex_pdx::sys_yield(); } }
fn failed(url: &str) -> Loaded { Loaded { url: String::from(url), status: 0, headers: String::new(), body: Vec::new() } }

/// A request on its way: where it is now (after any redirects) and what to send there.
/// A video or sound source on its way in.
struct MediaLoad {
    node: sex_html::dom::NodeId,
    p: Pending,
    ex: net::Exchange,
    body: alloc::rc::Rc<core::cell::RefCell<sex_media::Growing>>,
    /// The reply is a success that can be used as it comes (else it is read whole).
    streaming: bool,
    /// A first try to open before the end failed; try again at the end.
    retry_at_end: bool,
    opened: bool,
    /// The piece asked for begins here (a `Range` request after a seek).
    from: Option<u64>,
    /// Nothing coming, but the server takes Range requests and some bytes are missing:
    /// kept for the next piece the decoder wants.
    idle: bool,
}

struct FetchStream {
    chunks: sex_fetch::ChunkScan,
    bytes: usize,
}

struct Pending {
    allow_stream: bool,
    stream: Option<FetchStream>,
    classic: Option<sex_js::ClassicScript>,
    secure_only: bool,
    id: u32, asked: String, since: u64, begun: u64, hops: usize,
    method: String, url: String, headers: Vec<(String, String)>, body: Vec<u8>, max: usize, script: Option<String>,
    /// What the request is for, for Shields; worked out at its first hop when `None`.
    kind: Option<sex_shields::Kind>,
    /// Script requested cross-origin credentials (`credentials: 'include'` / `withCredentials`).
    credentials: bool,
    /// True while this hop is executing a CORS `OPTIONS` preflight.
    preflight: bool,
    /// True once a CORS `OPTIONS` preflight succeeded for this hop.
    preflight_done: bool,
}
impl Pending {
    fn log_fetch_error(&self, phase: &str, why: &'static [u8], preflight: bool, received: usize) {
        sex_pdx::serial_record!("[web.fetch.error] id={} phase={} preflight={} request_body={} received={} limit={} why={}",
            self.id, phase, preflight as u8, self.body.len(), received, if preflight { PREFLIGHT_MAX } else { self.max }, core::str::from_utf8(why).unwrap_or("?"));
    }

    fn new(id: u32, method: &str, url: &str, headers: &[(&str, &str)], body: &[u8], max: usize, script: Option<&str>) -> Pending {
        Pending {
            allow_stream: false, stream: None, classic: None, id, asked: String::from(url), since: sex_pdx::get_ticks(), begun: 0, hops: 0, secure_only: false,
            method: String::from(if method.is_empty() { "GET" } else { method }), url: String::from(sex_html::url::fragment(url).0),
            headers: headers.iter().map(|(k, v)| (String::from(*k), String::from(*v))).collect(), body: Vec::from(body), max, script: script.map(String::from),
            kind: None, credentials: false, preflight: false, preflight_done: false,
        }
    }
}

fn cors_origin_allowed(head: &sex_fetch::Head, origin: &str, credentials: bool) -> bool {
    let allowed = head.get("access-control-allow-origin").map(str::trim);
    if credentials {
        allowed == Some(origin) && head.get("access-control-allow-credentials").map(str::trim) == Some("true")
    } else {
        allowed == Some("*") || allowed == Some(origin)
    }
}

/// Whether `method` is a CORS-safelisted method (does not by itself trigger preflight).
fn cors_simple_method(method: &str) -> bool {
    method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD") || method.eq_ignore_ascii_case("POST")
}

/// Non-safelisted header names (lowercased, deduplicated, sorted) for a CORS preflight.
/// Returns `Some(acrh)` when a cross-origin request requires an `OPTIONS` preflight
/// (`acrh` may be empty when only the method is non-simple), or `None` for simple requests.
fn cors_preflight_headers(method: &str, headers: &[(String, String)]) -> Option<Vec<String>> {
    let mut non_simple: Vec<String> = Vec::new();
    for (k, v) in headers {
        if sex_fetch::forbidden_header(k) { continue; }
        let kl = k.to_ascii_lowercase();
        let safe = match kl.as_str() {
            "accept" | "accept-language" | "content-language" => true,
            "content-type" => {
                let mime = v.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
                matches!(mime.as_str(), "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain")
            }
            _ => false,
        };
        if !safe && !non_simple.iter().any(|h| h == &kl) { non_simple.push(kl); }
    }
    non_simple.sort();
    if !cors_simple_method(method) || !non_simple.is_empty() { Some(non_simple) } else { None }
}

/// The page's tree, with the script engine that owns it when the page has scripts.
enum Doc {
    Plain(Document),
    /// Boxed: the engine is large, and programs have small stacks.
    Scripted(alloc::boxed::Box<Script<Document>>),
}
impl Doc {
    fn get(&mut self) -> &mut Document { match self { Doc::Plain(d) => d, Doc::Scripted(s) => s.page_mut() } }
    fn get_ref(&self) -> &Document { match self { Doc::Plain(d) => d, Doc::Scripted(s) => s.page() } }
    fn script(&mut self) -> Option<&mut Script<Document>> { match self { Doc::Scripted(s) => Some(s), _ => None } }
}

/// One script of a page, ready to run.
/// A script to run; `node` is its element, for `document.currentScript` (classic scripts only).
/// Most bytecode the browser keeps for pages it may open again (GitHub's modules
/// take about 10 MiB).
const CODE_CACHE_BYTES: usize = 48 << 20;

/// `world` is the script world it runs in: 0 the page's own, another an extension's
/// isolated world (content scripts).
struct PageScript { source: String, name: String, module: bool, node: Option<usize>, external: bool, world: u8 }

/// The late images requested by one document. Each request and reply stays with
/// the tab or iframe that owns it, including while another page is being painted.
#[derive(Default)]
struct Pictures {
    asked: Vec<String>,
    waiting: Vec<(String, Option<(usize, usize)>, Pending)>,
    going: Vec<(String, Option<(usize, usize)>, Pending, net::Exchange)>,
    /// A layout changed; scan for connected image elements on the next tick.
    scan: bool,
    /// Last painted scroll offset of a native watch page.
    watch_scroll: Option<i32>,
    /// Images already attempted during initial loading, including failed loads.
    tried: Vec<String>,
}

impl Pictures {
    fn cancel(&mut self, window: &mut Window) {
        for (_, _, _, mut ex) in core::mem::take(&mut self.going) { ex.cancel(window); }
        *self = Self::default();
    }
}

/// Per-document layout pacing. A postponed reflow belongs to the page that owes it.
#[derive(Default)]
struct LayoutPacing {
    at: u64,
    ms: u64,
    owed: bool,
}

struct Browser {
    fullscreen_video: Option<fullscreen::Video>,
    fullscreen_pending: Option<fullscreen::Request>,
    fullscreen_gesture: bool,
    fullscreen_active: bool,
    fullscreen_clicks: fullscreen::Clicks,
    fullscreen_f_down: bool,
    #[cfg(feature = "baseline-jit")]
    jit_enabled: bool,
    /// Compiled scripts and modules, shared by every page and frame this session
    /// (sex_js::CodeCache): a site's libraries are parsed once, not on each page.
    code_cache: alloc::rc::Rc<core::cell::RefCell<sex_js::CodeCache>>,
    window: Window,
    /// Physical pixels within this window's held grant; never swapped into an iframe.
    surface: viewport::Surface,
    reported_size: (usize, usize),
    fonts: Fonts,
    page: Page,
    doc: Doc,
    sheets: Vec<String>,
    /// When the page's next timer or animation frame is due, in ticks.
    timer: Option<u64>,
    /// When each CSS animation on the page started.
    timeline: sex_html::Timeline,
    /// A CSS animation is running: style and draw the page again soon.
    animating: bool,
    /// The page's Canvas 2D surfaces.
    canvases: sex_web::canvas::PageCanvases,
    /// The page's video and audio elements, each with its player once loaded.
    media: Vec<media::Media>,
    /// The page asked its media for something since the last tick.
    media_asked: bool,
    watch_runtime: Option<watch_network::WatchRuntime>,
    /// Media sources downloading; each plays as soon as enough has come.
    media_loads: Vec<MediaLoad>,
    /// Script `fetch`/XHR requests waiting for a free network flow.
    fetch_waiting: Vec<Pending>,
    /// Script `fetch`/XHR requests currently in flight, polled incrementally per tick.
    fetch_going: Vec<(Pending, net::Exchange)>,
    pictures: Pictures,
    url: String,
    history: Vec<String>,
    scroll: i32,
    focus: Option<usize>,
    editing: Option<String>,
    status: Option<&'static str>,
    buf: Vec<u8>,
    /// The shown tab's cookies, shared with page scripts (`document.cookie`).
    jar: alloc::rc::Rc<core::cell::RefCell<sex_fetch::Jar>>,
    /// The shown tab's `localStorage`.
    storage: alloc::rc::Rc<core::cell::RefCell<sex_js::storage::WebStorage>>,
    /// Which box the shown tab's cookies and storage come from.
    jarbox: profile::Jarbox,
    /// The window shows no full frame of the page yet, so pictures alone can't update it.
    full_redraw: bool,
    /// The link node a left press started on: a release follows a link only if it
    /// ends over that same link, as a click does.
    press_link: Option<usize>,
    /// The page's style sheets use `:hover`: pointer moves restyle it.
    hover_css: bool,
    /// A form's POST body for the next page `open` loads.
    post: Option<(String, String)>,
    /// The import map of the page being loaded, until its scripts start.
    import_map: Vec<(String, String)>,
    /// The scroll offset the page script last heard (`window.scrollY`).
    script_scroll: i32,
    /// The current page's viewport: the window below the bar, or an iframe's box.
    view: (i32, i32),
    /// The page around the current one when it is in an iframe (its address).
    parent: Option<String>,
    /// The shown page's iframes, each a page of its own (see [`Frame`]).
    frames: Vec<Frame>,
    /// The iframe element whose page is the current one, while the browser works on it.
    in_frame: Option<usize>,
    /// A page in a frame changed: draw the window again once back at the top.
    frame_dirty: bool,
    /// The page the next `open` comes from (its `Referer`).
    referrer_next: Option<String>,
    /// A reader page made from the live document, consumed by the next navigation.
    reader_pending: Option<(String, String)>,
    /// While a page loads (`Some`): the page it was opened from, for its requests'
    /// `Referer`, or `None` when it has none (a typed address, `no-referrer`).
    nav_from: Option<Option<String>>,
    /// The shown page was laid out again: its iframes may have come, gone or moved.
    frames_check: bool,
    /// Every tab; `tabs[active]` is a stand-in while its page is in the fields above.
    tabs: Vec<tabs::Tab>,
    active: usize,
    /// Pages to go forward to (Shift+Backspace) after going back.
    forward: Vec<String>,
    /// History, bookmarks, cookies and storage kept in Files.
    profile: profile::Profile,
    /// The compiled-script cache's copy in Files.
    code_store: code_store::CodeStore,
    /// Reusable replies kept on disk (scripts, style sheets, pictures).
    http_cache: http_cache::HttpCache,
    /// Page resources fetched side by side before the page's loading code asks for them.
    prefetched: Vec<(String, Result<Loaded, &'static [u8]>)>,
    /// Critical exchanges still live at the end of the look-ahead window.
    prefetch_going: Vec<(Pending, net::Exchange)>,
    /// Addresses offered while typing in the bar, and the one chosen with the arrows.
    suggestions: Vec<String>,
    chosen: Option<usize>,
    /// Find in page (Ctrl+F): what is searched (`Some` while the find bar shows),
    /// the current match, and every match's rectangle.
    find: Option<String>,
    find_at: usize,
    marks: Vec<[i32; 5]>,
    /// The find bar has the keys.
    finding: bool,
    /// The zoom the shown page was laid out at.
    laid_zoom: u32,
    /// When the last layout finished and how long it took: while a page is loading,
    /// a big page (YouTube: ~2,000 boxes, ~300 ms on the x17) is laid out again at
    /// most every couple of layouts' time, not after each icon or reply that lands,
    /// so its requests and the person's typing are not stuck behind layouts.
    layout_pacing: LayoutPacing,
    /// The person asked to stop the load under way (see `stop_asked`); cleared when
    /// the main loop takes its next event.
    stop: bool,
    stop_looked: u64,
    /// Events read while a load was waiting on the network, for the main loop.
    backlog: Vec<Event>,
    /// Inside `tick` (timers, landed requests), where layouts may wait.
    in_tick: bool,
    /// Every page's WebSockets (each knows its page).
    sockets: Vec<websocket::Conn>,
    /// This window's finished downloads, and the one running (for the bar).
    downloads: Vec<download::Done>,
    /// Strongly validated hidden parts that can survive a failed transfer.
    download_resumes: Vec<sex_web::download_resume::Record>,
    /// Failed transfers shown in the downloads panel with a retry link.
    download_failures: Vec<download::Failure>,
    /// Input received while a streaming download owns this task.
    download_events: Vec<Event>,
    /// Web font files loaded, by address, with their font number (None: unreadable).
    web_fonts: Vec<(String, Option<u8>)>,
    download_status: Option<String>,
    /// Ad and tracker blocking.
    shields: shields::Shields,
    /// Person-chosen exact-origin JavaScript setting.
    site_scripts: sex_web::site_scripts::Policy,
    /// Tabs down the left side instead of across the bar (Ctrl+Shift+,).
    vertical: bool,
    /// Tab groups; each tab slot names its own.
    groups: Vec<sex_web::TabGroup>,
    /// Two tabs side by side (left, right), the shown one with the keyboard (Ctrl+Shift+\).
    split: Option<(usize, usize)>,
    /// The side panel is open (Ctrl+Shift+B): its page waits in the last tab slot,
    /// out of the strip, as the right of a split.
    panel: bool,
    /// Keep the window's tabs for next time (Kaleidoscope itself, not the games).
    keep_session: bool,
    /// The waiting half of a split (or the side panel) is in the fields for its timers;
    /// drawing paints only its column.
    visiting: bool,
    /// A group's name being typed in the bar (right-click on its label), with its old name.
    naming: Option<(usize, String)>,
    /// The session as last kept, so an unchanged one isn't written again.
    session_saved: String,
    /// Installed extensions.
    extensions: extensions::Extensions,
    /// The camera and microphone pages asked for, and the question card.
    capture: capture::Capture,
    /// Pages' WebRTC peer connections: their sockets and codecs.
    rtc: rtc::Rtc,
    /// The camera picture last given to the senders (`capture.seq`).
    rtc_camera_seq: u32,
    rtc_screen_seq: u32,
    /// The pages' Web Audio graphs, and the sound ring when they play.
    webaudio: webaudio::WebAudio,
    /// Pages' MediaRecorders, and what this build can record (sex-js `Recorders::codecs`).
    recorders: recorder::Recorders,
    recorder_codecs: u8,
    /// Agent control: Vegavis driving a tab the person watches (see `agent`).
    agent: agent::Agent,
    /// Requests Shields blocked for the shown page (and its frames).
    blocked: u32,
    /// What the next request is for, when the code making it knows (see `send`).
    next_kind: Option<sex_shields::Kind>,
    /// Hosts the person let load over plain HTTP this run, after HTTPS-only mode found
    /// no secure version of them.
    http_ok: Vec<String>,
    /// Failure count from the most recent `about:selftest` / `--selftest` run.
    last_selftest_failed: Option<usize>,
    /// Open floating frosted lavender context / browser menu, if any.
    context_menu: Option<sex_web::ContextMenu>,
    /// Whether the optional clickable bookmarks bar is shown beneath the Helium top bar.
    show_bookmarks_bar: bool,
}

/// Most iframes a page loads; more show as empty boxes.
const MAX_FRAMES: usize = 4;

/// A page in an iframe. It has everything a page has (tree, scripts, timers, fetches,
/// media, pictures), kept here while the browser works on another page; to work on it,
/// the browser swaps it in as its current page (`enter`) and back (`leave`). Its
/// requests carry the page around it as `Referer`, and the two talk by `postMessage`.
struct Frame {
    node: usize,
    src: String,
    /// The iframe's box on the page around it (x, y, w, h).
    rect: [i32; 4],
    page: Page,
    doc: Doc,
    sheets: Vec<String>,
    timer: Option<u64>,
    timeline: sex_html::Timeline,
    animating: bool,
    canvases: sex_web::canvas::PageCanvases,
    media: Vec<media::Media>,
    media_asked: bool,
    media_loads: Vec<MediaLoad>,
    fetch_waiting: Vec<Pending>,
    fetch_going: Vec<(Pending, net::Exchange)>,
    pictures: Pictures,
    layout_pacing: LayoutPacing,
    url: String,
    scroll: i32,
    focus: Option<usize>,
    hover_css: bool,
    import_map: Vec<(String, String)>,
    script_scroll: i32,
    view: (i32, i32),
    parent: Option<String>,
    images: Vec<(String, alloc::rc::Rc<sex_web::Image>)>,
    svgs: Vec<(String, alloc::rc::Rc<str>, (i32, i32))>,
    moving: Vec<sex_web::Moving>,
    frames_shown: u64,
}

/// Text from bytes: UTF-8 when valid, otherwise read as Latin-1.
fn text_of(bytes: &[u8]) -> String {
    match core::str::from_utf8(bytes) {
        Ok(s) => String::from(s),
        Err(e) if e.error_len().is_none() && e.valid_up_to() + 4 > bytes.len() => String::from(core::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or("")),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

/// Keep a fetched script's allocation when its body is already UTF-8.
fn script_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|err| text_of(err.as_bytes()))
}

/// The file a relative address names on a page opened from a file (`@dir/page.html`).
fn local_path(base: &str, url: &str) -> Option<String> {
    if let Some(p) = url.strip_prefix('@') { return Some(String::from(p)); }
    let page = base.strip_prefix('@')?;
    if url.contains("://") || url.starts_with("about:") || url.starts_with('/') { return None; }
    let dir = &page[..page.rfind('/').map_or(0, |i| i + 1)];
    Some(alloc::format!("{}{}", dir, url.trim_start_matches("./")))
}

fn message_page(title: &str, text: &str, url: &str) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;");
    alloc::format!(
        "<title>{}</title><body style='margin:24px;font-size:15px'><h2 style='color:#b3261e'>{}</h2><p>{}</p><p style='color:#5f6368'>{}</p><p><a href='about:welcome'>Welcome page</a></p>",
        esc(title), esc(title), esc(text), esc(url)
    )
}

/// Brave's default: while Shields are up for the tab's site, cookies go only to that
/// site (first party). A request to another site (a tracker's pixel, an ad frame)
/// neither sends nor sets them. The tab's own page is always first party.
fn cookie_ok(shields: &shields::Shields, top: &str, target: &sex_fetch::Url, kind: sex_shields::Kind) -> bool {
    if kind == sex_shields::Kind::Document { return true; }
    // Built-in pages, files and extension pages have no site of their own.
    let Ok(top_url) = sex_fetch::Url::parse(top) else { return true };
    !shields.up(top) || sex_fetch::same_site(&top_url.host, &target.host)
}

/// What HTTPS-only mode shows when a site has no secure version.
fn https_only_page(url: &str) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('\'', "&#39;");
    let enc: String = url.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/' | b':') { (b as char).to_string() } else { alloc::format!("%{:02X}", b) }).collect();
    alloc::format!(
        "<title>Not secure</title><body style='margin:24px;font-size:15px'><h2 style='color:#b3261e'>This site has no secure connection</h2>\
         <p>Kaleidoscope tried HTTPS and the site didn't answer over it. Over plain HTTP, others on the network can see and change the page.</p>\
         <p style='color:#5f6368'>{}</p><p><a href='about:http?url={}'>Continue to the site over HTTP</a> &nbsp; <a href='about:welcome'>Go back to safety</a></p>",
        esc(url), enc)
}

/// The origin of an http(s) address, as `postMessage` and `ancestorOrigins` name it.
fn origin_of(url: &str) -> Option<String> { sex_fetch::Url::parse(url).ok().map(|u| u.origin()) }

impl Browser {
    fn fullscreen_picture(&self) -> Option<(&alloc::rc::Rc<sex_web::Image>, fullscreen::Rect)> {
        let video = self.fullscreen_video?;
        if video.owner != self.doc.get_ref().owner() { return None; }
        let m = self.media.iter().find(|m| m.node == video.node)?;
        let name = m.picture_name();
        let (_, image) = self.fonts.images.iter().find(|(s, _)| *s == name)?;
        let rect = fullscreen::fit((self.surface.w, self.surface.h), (image.width, image.height))?;
        Some((image, rect))
    }

    fn report_video_fullscreen(&mut self, request: u32, video: Option<fullscreen::Video>, success: bool) {
        let node = video.map_or_else(String::new, |video| video.node.to_string());
        if let Some(script) = self.doc.script() {
            let _ = script.dispatch(&alloc::format!("video-fullscreen\t{request}\t{node}\t{}", success as u8));
            self.timers_changed();
        }
    }

    fn sync_fullscreen(&mut self) {
        let active = self.window.fullscreen();
        if let Some(video) = self.fullscreen_video {
            let doc = self.doc.get_ref();
            if doc.owner() != video.owner || !doc.dom.contains(sex_html::dom::Dom::ROOT, video.node) {
                self.abandon_video_fullscreen();
            } else if let Some(request) = self.fullscreen_pending {
                let deadline = request.deadline <= sex_pdx::get_ticks();
                if active == request.entering || deadline {
                    self.fullscreen_pending = None;
                    if !active { self.fullscreen_video = None; }
                    if deadline && !active && request.entering { let _ = self.window.request_fullscreen(false); }
                    self.report_video_fullscreen(request.id, self.fullscreen_video, active == request.entering);
                }
            } else if self.fullscreen_active && !active {
                self.fullscreen_video = None;
                self.report_video_fullscreen(0, None, true);
            }
        }
        if self.fullscreen_active != active {
            self.fullscreen_active = active;
            self.fullscreen_clicks.cancel();
            self.frame_dirty = true;
            self.full_redraw = true;
        }
    }

    fn abandon_video_fullscreen(&mut self) {
        if let Some(video) = self.fullscreen_video.take() {
            let pending = self.fullscreen_pending.take();
            self.fullscreen_clicks.cancel();
            let _ = self.window.request_fullscreen(false);
            if video.owner == self.doc.get_ref().owner() {
                self.report_video_fullscreen(pending.map_or(0, |r| r.id), None, false);
            }
            self.frame_dirty = true;
        }
    }

    fn request_video_fullscreen(&mut self, video: fullscreen::Video, entering: bool, id: u32) {
        let doc = self.doc.get_ref();
        let valid = !self.visiting && self.in_frame.is_none() && video.owner == doc.owner()
            && doc.dom.tag(video.node) == Some("video") && doc.dom.contains(sex_html::dom::Dom::ROOT, video.node);
        let current = self.fullscreen_video.filter(|_| self.window.fullscreen());
        let allowed = if entering {
            (id == 0 || self.fullscreen_gesture) && current.is_none_or(|shown| shown == video)
        } else {
            current == Some(video)
        };
        if !valid || !allowed || self.fullscreen_pending.is_some() || !self.window.request_fullscreen(entering) {
            if id != 0 {
                let same_document = current.filter(|shown| shown.owner == doc.owner());
                self.report_video_fullscreen(id, same_document, false);
            }
            return;
        }
        self.fullscreen_video = Some(video);
        self.fullscreen_pending = Some(fullscreen::Request {
            id, entering, deadline: sex_pdx::get_ticks().saturating_add(1000),
        });
        self.frame_dirty = true;
    }

    fn toggle_video_fullscreen(&mut self, video: fullscreen::Video) {
        self.request_video_fullscreen(video, !self.window.fullscreen() || self.fullscreen_video != Some(video), 0);
    }

    fn video_fullscreen_target(&self, x: i32, y: i32, exclusive: bool) -> Option<fullscreen::Target> {
        let doc = self.doc.get_ref();
        let node = if exclusive { self.fullscreen_video?.node } else { doc.node_at(x, y)? };
        let media = self.media.iter().find(|m| m.node == node && !m.audio)?;
        let video = fullscreen::Video { owner: doc.owner(), node };
        let rect = if exclusive {
            self.fullscreen_picture()?.1
        } else {
            let name = media.picture_name();
            let sex_html::layout::Item::Image { x, y, w, h, .. } = self.page.items.iter().find(|item| {
                matches!(item, sex_html::layout::Item::Image { src, .. } if *src == name)
            })? else { return None };
            fullscreen::Rect { x: *x, y: *y, w: *w, h: *h }
        };
        if !rect.contains(x, y) { return None; }
        let button = media.controls && media.player.is_some() && media.frames > 0 && self.fonts.images.iter().any(|(name, image)| {
            *name == media.picture_name() && media::fullscreen_button((image.width, image.height),
                (x - rect.x, y - rect.y), (rect.w, rect.h))
        });
        Some(if button { fullscreen::Target::Button(video) } else { fullscreen::Target::Picture(video) })
    }

    /// Handle a complete native video click after the page has handled DOM input.
    fn video_fullscreen_pointer(&mut self, p: sex_pdx::app_pointer::Pointer, x: i32, y: i32, kept: bool, exclusive: bool) -> bool {
        use sex_pdx::app_pointer::Kind;
        if self.visiting || self.in_frame.is_some() { return false; }
        if kept || p.mods != 0 || matches!(p.kind, Kind::Leave | Kind::Down { button: 1 | 2 }) {
            self.fullscreen_clicks.cancel();
            return false;
        }
        match p.kind {
            Kind::Down { button: 0 } => {
                self.fullscreen_clicks.press(self.video_fullscreen_target(x, y, exclusive));
            }
            Kind::Up { button: 0 } => {
                let at = self.video_fullscreen_target(x, y, exclusive);
                if let Some(video) = self.fullscreen_clicks.release(at, x, y, sex_pdx::get_ticks()) {
                    self.toggle_video_fullscreen(video);
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    /// Apply only a Window-authenticated notice that fits the actual pixel grant.
    /// Updating the document before dispatch lets resize handlers observe the
    /// new innerWidth/innerHeight and the new layout, including iframe boxes.
    fn resize(&mut self, width: usize, height: usize) {
        if self.reported_size == (width, height) { return; }
        self.reported_size = (width, height);
        let capacity = self.window.room();
        let Some(surface) = viewport::Surface::checked(width, height, capacity) else {
            web_record!("[web.viewport.rejected] w={} h={} capacity={}", width, height, capacity);
            return;
        };
        if self.surface == surface { return; }
        self.surface = surface;
        self.view = self.page_view();
        let doc = match &mut self.doc { Doc::Plain(d) => d, Doc::Scripted(s) => s.page_mut() };
        doc.viewport = self.view;
        self.full_redraw = true;
        self.press_link = None;
        self.focus = None;
        self.relayout();
        if let Some(script) = self.doc.script() { let _ = script.dispatch("resize"); }
        self.after_script(false);
        self.timers_changed();
        self.frame_dirty = true;
        self.settle();
        web_record!("[web.viewport] target={} task={} w={} h={} view_w={} view_h={} capacity={} applied=1",
            self.window.target, self.window.task, surface.w, surface.h, self.view.0, self.view.1, capacity);
    }
    /// Swaps frame `i`'s page with the current one.
    fn swap_frame(&mut self, i: usize) {
        use core::mem::swap;
        let f = &mut self.frames[i];
        swap(&mut self.page, &mut f.page); swap(&mut self.doc, &mut f.doc); swap(&mut self.sheets, &mut f.sheets);
        swap(&mut self.timer, &mut f.timer); swap(&mut self.timeline, &mut f.timeline); swap(&mut self.animating, &mut f.animating);
        swap(&mut self.canvases, &mut f.canvases); swap(&mut self.media, &mut f.media); swap(&mut self.media_asked, &mut f.media_asked);
        swap(&mut self.media_loads, &mut f.media_loads); swap(&mut self.fetch_waiting, &mut f.fetch_waiting); swap(&mut self.fetch_going, &mut f.fetch_going);
        swap(&mut self.pictures, &mut f.pictures);
        swap(&mut self.layout_pacing, &mut f.layout_pacing);
        swap(&mut self.url, &mut f.url); swap(&mut self.scroll, &mut f.scroll);
        swap(&mut self.focus, &mut f.focus); swap(&mut self.hover_css, &mut f.hover_css); swap(&mut self.import_map, &mut f.import_map);
        swap(&mut self.script_scroll, &mut f.script_scroll); swap(&mut self.view, &mut f.view); swap(&mut self.parent, &mut f.parent);
        swap(&mut self.fonts.images, &mut f.images); swap(&mut self.fonts.svgs, &mut f.svgs); swap(&mut self.fonts.moving, &mut f.moving);
        swap(&mut self.fonts.frames_shown, &mut f.frames_shown);
    }

    /// Makes frame `i`'s page the current one, until `leave`. Only the shown page has
    /// frames: frames inside frames are not loaded.
    fn enter(&mut self, i: usize) { self.code_site(); self.swap_frame(i); self.in_frame = Some(self.frames[i].node); }

    /// Compiled scripts from now on belong to the shown top-level page's site (frames
    /// included). Called before any of its or its frames' scripts run.
    pub(crate) fn code_site(&mut self) {
        // A private tab's scripts are compiled in memory only, never kept in Files.
        let url = if self.jarbox == profile::Jarbox::Private { "" } else { self.url.as_str() };
        if self.in_frame.is_none() { self.code_store.open(&mut self.window, &mut self.code_cache.borrow_mut(), url); }
    }
    fn leave(&mut self, i: usize) { self.swap_frame(i); self.in_frame = None; }

    /// Stops a frame's downloads as it goes.
    fn close_frame(&mut self, mut f: Frame) {
        self.cancel_all(core::mem::take(&mut f.fetch_going));
        f.fetch_waiting.clear();
        f.pictures.cancel(&mut self.window);
        for mut l in core::mem::take(&mut f.media_loads) { l.ex.cancel(&mut self.window); }
        web_record!("[web.frame.closed] node={}", f.node);
    }

    fn drop_frames(&mut self) {
        if self.in_frame.is_some() { return; }
        for f in core::mem::take(&mut self.frames) { self.close_frame(f); }
    }

    /// Brings the shown page's frames in line with its iframes: loads new ones (an
    /// iframe with an http(s) `src`, up to `MAX_FRAMES`), closes those whose element
    /// left or changed address, and follows their boxes.
    #[inline(never)]
    fn sync_frames(&mut self) {
        if self.in_frame.is_some() { return; }
        let base = self.url.clone();
        let doc = self.doc.get();
        let wanted: Vec<(usize, String, bool)> = doc.dom.descendants(sex_html::dom::Dom::ROOT).into_iter()
            .filter(|&n| doc.dom.tag(n) == Some("iframe"))
            .filter_map(|n| {
                let src = sex_html::url::resolve(&base, doc.dom.attr(n, "src")?.trim())?;
                src.starts_with("http").then(|| (n, src, doc.dom.attr(n, "referrerpolicy").is_some_and(|p| p.trim().eq_ignore_ascii_case("no-referrer"))))
            })
            .take(MAX_FRAMES).collect();
        let mut i = 0;
        while i < self.frames.len() {
            if wanted.iter().any(|(n, src, _)| *n == self.frames[i].node && *src == self.frames[i].src) { i += 1; continue; }
            let f = self.frames.remove(i);
            self.close_frame(f);
            self.frame_dirty = true;
        }
        for i in 0..self.frames.len() {
            // No box (hidden, `display: none`): nothing drawn, no pointer, until it has one.
            let b = self.page.boxes.get(self.frames[i].node).copied().flatten().unwrap_or([0; 4]);
            if b == self.frames[i].rect { continue; }
            self.frames[i].rect = b;
            self.frame_dirty = true;
            if (b[2], b[3]) != self.frames[i].view && b[2] > 0 && b[3] > 0 {
                self.enter(i);
                self.view = (b[2], b[3]);
                let doc = match &mut self.doc { Doc::Plain(d) => d, Doc::Scripted(s) => s.page_mut() };
                doc.viewport = self.view;
                self.relayout();
                if let Some(script) = self.doc.script() { let _ = script.dispatch("resize"); }
                self.after_script(false);
                self.timers_changed();
                self.leave(i);
            }
        }
        for (node, src, no_referrer) in wanted {
            if self.frames.iter().any(|f| f.node == node) { continue; }
            let Some(Some(b)) = self.page.boxes.get(node).copied() else { continue };
            if b[2] <= 0 || b[3] <= 0 { continue; }
            let page = sex_html::render("", b[2], b[3], &self.fonts as &dyn Host);
            self.frames.push(Frame {
                node, src: src.clone(), rect: b, page, doc: Doc::Plain(Document::new(sex_html::dom::Dom::new(), "", (b[2], b[3]), clock)),
                sheets: Vec::new(), timer: None, timeline: Default::default(), animating: false, canvases: sex_web::canvas::PageCanvases::new(),
                media: Vec::new(), media_asked: false, media_loads: Vec::new(), fetch_waiting: Vec::new(), fetch_going: Vec::new(), pictures: Default::default(), layout_pacing: Default::default(), url: String::new(), scroll: 0, focus: None, hover_css: false,
                import_map: Vec::new(), script_scroll: 0, view: (b[2], b[3]), parent: Some(base.clone()),
                images: Vec::new(), svgs: Vec::new(), moving: Vec::new(), frames_shown: 0,
            });
            let i = self.frames.len() - 1;
            web_record!("[web.frame] node={} w={} h={} url={}", node, b[2], b[3], src);
            self.enter(i);
            // The iframe's request comes from the page around it.
            self.referrer_next = if no_referrer { None } else { Some(base.clone()) };
            self.open(&src, false);
            let (items, scripted, referrer) = (self.page.items.len(), matches!(self.doc, Doc::Scripted(_)), self.doc.get().referrer.clone());
            self.leave(i);
            web_record!("[web.frame.loaded] node={} items={} scripted={} referrer={}", node, items, scripted as u8, if referrer.is_empty() { "-" } else { &referrer });
            self.frame_dirty = true;
            if let Some(script) = self.doc.script() { let _ = script.dispatch(&alloc::format!("frameload\t{node}")); }
            // Its handler may have sent the page elsewhere, taking its frames.
            if self.after_script(true) && self.url != base { return; }
        }
    }

    /// Carries `postMessage` calls between the shown page and its frames. A message
    /// goes only to the origin its sender named (or any, for `*`).
    #[inline(never)]
    fn deliver(&mut self) {
        let top_url = self.url.clone();
        let top_origin = origin_of(&top_url).unwrap_or_else(|| String::from("null"));
        let fits = |target: &str, origin: &str| target == "*" || origin_of(target).as_deref() == Some(origin);
        for _ in 0..16 {
            let mut any = false;
            let out = core::mem::take(&mut self.doc.get().outbox);
            for (to, data, target) in out {
                let Some(i) = self.frames.iter().position(|f| f.node as i64 == to) else { continue };
                let origin = origin_of(&self.frames[i].url).unwrap_or_else(|| String::from("null"));
                if !fits(&target, &origin) { web_record!("[web.message] dropped to={} target={}", origin, target); continue; }
                self.enter(i);
                if let Some(script) = self.doc.script() { let _ = script.dispatch(&alloc::format!("message\tparent\t{top_origin}\t{data}")); }
                self.after_script(true);
                self.leave(i);
                web_record!("[web.message] down node={} bytes={}", to, data.len());
                any = true;
            }
            let mut i = 0;
            while i < self.frames.len() {
                let out = core::mem::take(&mut self.frames[i].doc.get().outbox);
                let (node, origin) = (self.frames[i].node, origin_of(&self.frames[i].url).unwrap_or_else(|| String::from("null")));
                i += 1;
                for (to, data, target) in out {
                    if to != -1 || !fits(&target, &top_origin) { continue; }
                    if let Some(script) = self.doc.script() { let _ = script.dispatch(&alloc::format!("message\t{node}\t{origin}\t{data}")); }
                    web_record!("[web.message] up node={} bytes={}", node, data.len());
                    any = true;
                    // The page may have gone elsewhere, taking its frames.
                    if self.after_script(true) && self.url != top_url { return; }
                }
            }
            if !any { break; }
        }
    }

    /// Paint child documents into bounded private scratch and clip them to the
    /// current physical window, leaving the toolbar and offscreen pixels alone.
    fn paint_frames(&mut self) {
        let bar_h = self.bar_h();
        for i in 0..self.frames.len() {
            let Some(copy) = viewport::Frame::visible(self.surface, self.frames[i].rect,
                self.scroll, bar_h, self.pane(), self.window.room()) else { continue; };
            let mut tmp = alloc::vec![0xFFFF_FFFFu32; copy.source.pixels];
            self.enter(i);
            sex_web::paint(&self.page, &mut self.fonts, &mut sex_web::Target { pixels: &mut tmp,
                width: copy.source.w, height: copy.source.h, scroll: self.scroll, top: 0,
                premul: false, clip: None, stride: copy.source.w }, self.focus);
            self.leave(i);
            let destination = &mut self.window.pixels()[..self.surface.pixels];
            let _ = copy.copy(self.surface, destination, &tmp);
        }
    }

    /// When the next timer of any page (shown or framed) is due.
    fn next_due(&self) -> Option<u64> {
        self.frames.iter().filter_map(|f| f.timer).chain(self.timer).chain(self.waiting_half().and_then(|o| self.tabs[o].timer())).chain(self.profile.due).chain(self.code_store.due).chain(self.ws_due()).chain(self.backgrounds_due()).min()
    }

    /// Runs the timers that are due, on every page.
    fn tick_all(&mut self) {
        self.ws_poll();
        let now = sex_pdx::get_ticks();
        if self.profile.due.is_some_and(|d| d <= now) { self.profile.save(&mut self.window, wall(), false); }
        self.code_store.later(&self.code_cache.borrow());
        if self.code_store.due.is_some_and(|d| d <= now) { self.code_store.save(&mut self.window, &mut self.code_cache.borrow_mut()); }
        if self.timer.is_some_and(|t| t <= now) { self.tick(); }
        if self.backgrounds_due().is_some_and(|t| t <= now) { self.backgrounds_tick(); }
        // The other half of a split view, or the side panel, keeps running beside the page.
        if let Some(o) = self.waiting_half().filter(|o| self.tabs[*o].timer().is_some_and(|t| t <= now)) { self.visit(o, |b| b.tick()); }
        let mut i = 0;
        while i < self.frames.len() {
            if self.frames[i].timer.is_some_and(|t| t <= now) { self.enter(i); self.tick(); self.leave(i); }
            i += 1;
        }
        self.settle();
    }

    /// After any work: frames follow the page, messages are delivered, and a frame's
    /// change shows.
    fn settle(&mut self) {
        self.sync_fullscreen();
        self.ws_asks();
        self.profile.touched();
        if self.in_frame.is_none() { self.ext_pump(); }
        if core::mem::take(&mut self.frames_check) { self.sync_frames(); }
        if !self.frames.is_empty() { self.deliver(); }
        if core::mem::take(&mut self.frame_dirty) { self.draw(); }
    }

    /// The vertical tab strip's width: none while off, inside a frame's page, or
    /// when the window is too narrow to give it room.
    fn side(&self) -> i32 {
        if !self.vertical || self.in_frame.is_some() || self.surface.w < sex_web::SIDE * 3 { 0 } else { sex_web::SIDE }
    }

    /// The two tabs of a split view (left, right), while the window has room for both.
    fn split_pair(&self) -> Option<(usize, usize)> {
        let need = if self.panel { SPLIT_MIN + SPLIT_GAP + PANEL_W } else { 2 * SPLIT_MIN };
        self.split.filter(|_| self.surface.w - self.side() >= need)
    }

    /// The window columns (x, width) of a split's left and right, while there is one:
    /// halves, or the page beside the side panel.
    fn columns(&self) -> Option<((i32, i32), (i32, i32))> {
        self.split_pair()?;
        let side = self.side();
        let rest = (self.surface.w - side).max(0);
        let w = if self.panel { rest - SPLIT_GAP - PANEL_W } else { (rest - SPLIT_GAP) / 2 };
        Some(((side, w), (side + w + SPLIT_GAP, rest - w - SPLIT_GAP)))
    }

    /// The window columns (x, width) the shown page takes: right of the tab strip,
    /// or its half of a split view.
    fn pane(&self) -> (i32, i32) {
        let side = self.side();
        match (self.split_pair(), self.columns()) {
            (Some((_, r)), Some((left, right))) => if self.active == r { right } else { left },
            _ => (side, (self.surface.w - side).max(0)),
        }
    }

    /// Effective top chrome height (38px compact single-row Helium bar, +26px when bookmarks bar is shown).
    fn bar_h(&self) -> i32 {
        sex_web::chrome_height(self.show_bookmarks_bar)
    }

    /// The page's own size: its pane less the bar.
    fn page_view(&self) -> (i32, i32) {
        let (_, h) = self.surface.document(self.bar_h());
        (self.pane().1, h)
    }

    /// Lays the shown page out again when its pane changed size.
    fn refit(&mut self) {
        let want = self.page_view();
        self.full_redraw = true;
        if self.view != want {
            self.view = want;
            self.doc.get().viewport = want;
            self.relayout();
            if let Some(script) = self.doc.script() { let _ = script.dispatch("resize"); }
            self.after_script(false);
        }
        self.draw();
    }

    /// Ctrl+Shift+\: the shown tab and the next one side by side, or back to one.
    fn toggle_split(&mut self) {
        if self.in_frame.is_some() { return; }
        // The side panel makes way for a split view.
        if self.panel { self.close_panel(); }
        if self.split.take().is_some() {
            web_record!("[web.split] on=0 shown={}", self.active);
            return self.refit();
        }
        if self.tabs.len() < 2 { return; }
        let other = if self.active + 1 < self.tabs.len() { self.active + 1 } else { self.active - 1 };
        let back = self.active;
        self.split = Some((back.min(other), back.max(other)));
        if self.split_pair().is_none() { self.split = None; return; }
        // Both halves lay out to their new width; the keyboard stays where it was.
        self.refit();
        self.show_tab(other);
        self.show_tab(back);
        web_record!("[web.split] on=1 left={} right={} shown={} w={}", back.min(other), back.max(other), self.active, self.view.0);
    }

    /// Ctrl+Shift+,: tabs down the side, or back across the bar. Kept for next time.
    fn set_vertical(&mut self, on: bool) {
        self.vertical = on;
        profile::set_vertical_tabs(&mut self.window, on);
        web_record!("[web.tabs.vertical] on={} side={}", on as u8, self.side());
        // In a split, the half that waits lays out again when it shows.
        self.refit();
    }

    fn bookmarks_bar_items(&self) -> Vec<sex_web::BookmarkItem> {
        sex_web::merge_bookmarks(&sex_web::default_bookmarks(), &self.profile.bookmarks)
    }

    fn go_back(&mut self) {
        if let Some(prev) = self.history.pop() {
            let here = self.url.clone();
            self.open(&prev, false);
            self.forward.push(here);
        }
    }

    fn go_forward(&mut self) {
        if let Some(next) = self.forward.pop() {
            let here = self.url.clone();
            self.open(&next, false);
            self.history.push(here);
        }
    }

    fn reload_page(&mut self) {
        let u = self.url.clone();
        self.open(&u, false);
    }

    fn toggle_current_bookmark(&mut self) {
        let title = self.page.title.clone();
        let url = self.url.clone();
        let on = self.profile.toggle_bookmark(&url, &title);
        sex_pdx::serial_record!("[web.bookmark] on={} count={} url={}", on as u8, self.profile.bookmarks.len(), url);
        self.draw();
    }

    fn toggle_current_shields(&mut self) {
        let url = self.url.clone();
        if url.starts_with("http") {
            self.shields.toggle(&mut self.window, &url);
            self.open(&url, false);
        } else {
            self.open("about:shields", true);
        }
    }

    fn toggle_bookmarks_bar(&mut self) {
        self.show_bookmarks_bar = !self.show_bookmarks_bar;
        self.refit();
    }

    fn open_context_menu(&mut self, x: i32, y: i32) {
        self.context_menu = Some(sex_web::build_context_menu(
            x,
            y,
            self.surface.w,
            self.surface.h,
            !self.history.is_empty(),
            !self.forward.is_empty(),
            self.profile.bookmarked(&self.url),
            self.show_bookmarks_bar,
            self.shields.up(&self.url),
        ));
        if let Some(m) = self.context_menu.as_mut() {
            let label = if self.agent.on() { alloc::format!("Stop {} Using This Window", agent::NAME) } else { alloc::format!("Let {} Use This Window", agent::NAME) };
            let web = sex_fetch::Url::parse(&self.url).is_ok() || site_settings::target(&self.url).is_some();
            m.items.push(sex_web::ContextMenuItem { action: sex_web::ContextAction::SiteSettings, label: String::from("Site Settings\u{2026}"), enabled: web, separator_before: false });
            m.items.push(sex_web::ContextMenuItem { action: sex_web::ContextAction::Downloads, label: String::from("Downloads"), enabled: true, separator_before: false });
            m.items.push(sex_web::ContextMenuItem { action: sex_web::ContextAction::ToggleAgent, label, enabled: self.jarbox != profile::Jarbox::Private, separator_before: true });
            let [_, _, mw, mh] = sex_web::context_menu_rect(m);
            m.x = m.x.clamp(4, (self.surface.w - mw - 4).max(4));
            m.y = m.y.clamp(4, (self.surface.h - mh - 4).max(4));
        }
        self.draw();
    }

    fn run_context_action(&mut self, action: sex_web::ContextAction) {
        match action {
            sex_web::ContextAction::Back => self.go_back(),
            sex_web::ContextAction::Forward => self.go_forward(),
            sex_web::ContextAction::Reload => self.reload_page(),
            sex_web::ContextAction::NewTab => {
                let b = if self.jarbox == profile::Jarbox::Private { profile::Jarbox::Private } else { profile::Jarbox::Own };
                self.new_tab(None, b);
            }
            sex_web::ContextAction::ToggleBookmark => self.toggle_current_bookmark(),
            sex_web::ContextAction::ToggleBookmarksBar => self.toggle_bookmarks_bar(),
            sex_web::ContextAction::CopyUrl => {
                let url = self.url.clone();
                let _ = sex_app::clipboard::copy(&mut self.window, &url);
            }
            sex_web::ContextAction::SelectAll => {
                self.editing = Some(self.url.clone()); sex_web::select_omnibox(true);
                self.suggestions.clear();
                self.chosen = None;
                self.draw();
            }
            sex_web::ContextAction::ToggleShields => self.toggle_current_shields(),
            sex_web::ContextAction::ToggleAgent => self.agent_toggle(),
            sex_web::ContextAction::Downloads => self.open("about:downloads", true),
            sex_web::ContextAction::SiteSettings => {
                let url = self.url.clone();
                if let Some(site) = site_settings::target(&url) { self.open(&site, true); }
                else if sex_fetch::Url::parse(&url).is_ok() { self.open(&site_settings::address(&url), true); }
            }
        }
    }

    fn draw(&mut self) {
        // A page in a frame is drawn as part of the page around it.
        if self.in_frame.is_some() { self.frame_dirty = true; return; }
        if self.surface.empty() { return; }
        if self.pictures.watch_scroll.is_some_and(|previous| previous != self.scroll) {
            self.pictures.watch_scroll = Some(self.scroll);
            self.pictures.scan = true;
            self.timer = Some(sex_pdx::get_ticks());
        }
        if self.fullscreen_active && self.fullscreen_video.is_some() {
            if self.visiting { return; }
            // Borrow the picture and the pixel surface independently.
            let picture = self.fullscreen_picture().map(|(image, rect)| (image.clone(), rect));
            let pixels = &mut self.window.pixels()[..self.surface.pixels];
            pixels.fill(0);
            if let Some((image, rect)) = picture {
                let mut target = sex_web::Target { pixels, width: self.surface.w, height: self.surface.h,
                    scroll: 0, top: 0, premul: false, clip: None, stride: self.surface.w };
                sex_web::paint_image(&mut target, &image, rect.x, rect.y, rect.w, rect.h);
            }
            { FRAMES_SHOWN.fetch_add(1, core::sync::atomic::Ordering::Relaxed); } self.window.show_pixels(self.surface.w as usize, self.surface.h as usize);
            return;
        }
        // The waiting half of a split, visited for its timers: just its column.
        if self.visiting {
            let (x, w) = self.pane();
            let bar_h = self.bar_h();
            let pixels = &mut self.window.pixels()[..self.surface.pixels];
            if let Some(mut t) = sex_web::column_below(pixels, self.surface.w, self.surface.h, self.scroll, x, w, bar_h) { sex_web::paint(&self.page, &mut self.fonts, &mut t, None); }
            { FRAMES_SHOWN.fetch_add(1, core::sync::atomic::Ordering::Relaxed); } self.window.show_pixels(self.surface.w as usize, self.surface.h as usize);
            return;
        }
        let start = sex_pdx::get_ticks();
        self.paint_split();
        let bar = match (&self.editing, self.status) {
            (None, _) if self.download_status.is_some() => self.download_status.clone().unwrap_or_default(),
            (Some(t), _) if self.naming.is_some() => alloc::format!("Group name: {t}"),
            (Some(t), _) => t.clone(),
            (None, Some(s)) => alloc::format!("{}  {}", s, self.url),
            (None, None) => if self.url.is_empty() { String::from("Search or enter address") } else { self.url.clone() },
        };
        let labels = self.tab_labels();
        let colours = self.tab_colours();
        let group_of = self.group_of();
        let bookmarks_bar = if self.show_bookmarks_bar { self.bookmarks_bar_items() } else { Vec::new() };
        let bookmarked = self.profile.bookmarked(&self.url);
        // A private or container tab says so in the omnibox.
        let held = match self.jarbox.name() { Some(n) if self.editing.is_none() => alloc::format!("{n} · "), _ => String::new() };
        // The agent's tab says who is using it.
        let held = if self.editing.is_none() && self.agent_shown() { alloc::format!("{} is using this tab · {held}", agent::NAME) } else { held };
        let bar = alloc::format!("{held}{bar}");
        let prompt = self.capture.prompt().or_else(|| self.handoff_card());
        // Drawn from `serve_bar` in the middle of a page script, the document is in
        // the script's hands: use what the last ordinary draw saw.
        static CAPTURING: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
        let capturing = if !SERVING.load(core::sync::atomic::Ordering::Relaxed).is_null() {
            let seen = CAPTURING.load(core::sync::atomic::Ordering::Relaxed);
            (seen & 1 != 0, seen & 2 != 0)
        } else {
            let now = if self.capture.owner() == self.doc.get().owner() { self.capture.using } else { (false, false) };
            CAPTURING.store(now.0 as u8 | (now.1 as u8) << 1, core::sync::atomic::Ordering::Relaxed);
            now
        };
        // A single pane repaints every pixel, including the sidebar and chrome.
        // Split views need the other pane's pixels carried into the back buffer.
        let pane = if self.split_pair().is_some() { self.pane() } else { (0, 0) };
        let chrome = sex_web::Chrome {
            text: &bar, editing: self.editing.is_some(), tabs: &labels, colours: &colours, active: self.active,
            suggestions: &self.suggestions, chosen: self.chosen,
            find: self.find.as_deref().map(|q| (q, self.find_at, self.matches())), marks: &self.marks,
            zoom: sex_html::style::zoom(),
            shields: Some((self.shields.up(&self.url), self.blocked)),
            side: self.side(),
            pane,
            group_of: &group_of, groups: &self.groups,
            can_back: !self.history.is_empty(),
            can_forward: !self.forward.is_empty(),
            loading: self.status.is_some(),
            bookmarked,
            show_bookmarks_bar: self.show_bookmarks_bar,
            bookmarks: &bookmarks_bar,
            context_menu: self.context_menu.as_ref(),
            permission: prompt.as_ref(),
            capturing: capturing,
        };
        let pixels = if pane.1 > 0 {
            &mut self.window.pixels()[..self.surface.pixels]
        } else {
            self.window.frame(self.surface.w as usize, self.surface.h as usize)
        };
        sex_web::frame_with(&self.page, &mut self.fonts, pixels, self.surface.w, self.surface.h, self.scroll, self.focus, &chrome);
        self.paint_frames();
        self.paint_agent_frame();
        { FRAMES_SHOWN.fetch_add(1, core::sync::atomic::Ordering::Relaxed); } self.window.show_pixels(self.surface.w as usize, self.surface.h as usize);
        self.full_redraw = false;
        web_record!("[web.shown] w={} h={} scroll={} focus={} items={} ticks={}", self.surface.w, self.surface.h, self.scroll, self.focus.map_or(-1, |f| f as i64), self.page.items.len(), sex_pdx::get_ticks() - start);
    }

    /// Fetches `url` into `self.buf`, following redirects. Returns the final address
    /// and the body's range, or a message.
    fn fetch(&mut self, url: &str) -> Result<(String, core::ops::Range<usize>), &'static [u8]> { self.fetch_up_to(url, SOURCE_MAX) }

    fn fetch_up_to(&mut self, url: &str, max: usize) -> Result<(String, core::ops::Range<usize>), &'static [u8]> {
        let (url, status, body) = self.fetch_status(url, max)?;
        if status >= 400 { return Err(b"The site answered with an error."); }
        Ok((url, body))
    }

    /// Like `fetch`, also giving the status, and taking an error answer as an answer.
    fn fetch_status(&mut self, url: &str, max: usize) -> Result<(String, u16, core::ops::Range<usize>), &'static [u8]> {
        let r = self.page_get(url, max)?;
        self.buf = r.body;
        Ok((r.url, r.status, 0..self.buf.len()))
    }

    /// Whether replies may be kept on disk (not in a private tab).
    fn caching(&self) -> bool { self.jarbox != profile::Jarbox::Private }

    /// Whether Shields or an extension would block `url` as the next request's kind.
    /// Quiet: the request is logged and counted once, when it is actually made.
    fn blocked_now(&self, url: &str, kind: Option<sex_shields::Kind>) -> bool {
        let Some(kind) = kind.filter(|k| *k != sex_shields::Kind::Document) else { return false };
        self.shields.would_block(url, &self.url, kind) || self.extensions.would_block(url, &self.url, kind)
    }

    /// A GET for the page's own loading: from what was fetched ahead, else a fresh kept
    /// reply, else the network (keeping the reply when the site allows).
    fn page_get(&mut self, url: &str, max: usize) -> Result<Loaded, &'static [u8]> {
        if let Some(r) = self.take_prefetched(url, max) {
            self.next_kind = None;
            return r;
        }
        let kind = self.next_kind;
        if self.caching() && !self.blocked_now(url, kind) {
            if let Some((u, status, headers, body)) = self.http_cache.get(&mut self.window, url) {
                if body.len() <= max { self.next_kind = None; return Ok(Loaded { url: u, status, headers, body }); }
            }
        }
        let response = if let Some(i) = self.prefetch_going.iter().position(|(p, _)| p.asked == url && p.max == max) {
            self.next_kind = None;
            let (p, ex) = self.prefetch_going.swap_remove(i);
            let path = p.asked.split(['?', '#']).next().unwrap_or("");
            sex_pdx::serial_record!("[web.prefetch.resume] ticks={} url={}", sex_pdx::get_ticks() - p.since, path);
            self.http_pending_from(p, Some(ex))
        } else {
            self.http("GET", url, &[], &[], max, None)
        };
        let r = response?;
        if self.caching() && r.body.len() < max { self.http_cache.put(&mut self.window, url, &r.url, r.status, &r.headers, &r.body); }
        Ok(r)
    }

    fn take_prefetched(&mut self, url: &str, max: usize) -> Option<Result<Loaded, &'static [u8]>> {
        let i = self.prefetched.iter().position(|(u, _)| u == url)?;
        let (_, response) = self.prefetched.swap_remove(i);
        (!matches!(&response, Ok(l) if l.body.len() > max)).then_some(response)
    }

    /// Fetches a page's style sheets, pictures and scripts side by side (up to
    /// `PARALLEL` at once) into `prefetched`, where `page_get` finds them. The page's
    /// loading code still asks for them one by one, in its order, but no longer waits
    /// for each round trip in turn. Images get a short head start alongside CSS and
    /// scripts, and load through the page's normal image queue after that. Styles and
    /// scripts still coming at `deadline` keep their progress until `page_get` needs them.
    fn prefetch(&mut self, items: Vec<(String, sex_shields::Kind, usize)>, deadline: u64) {
        self.prefetched.clear();
        let start = sex_pdx::get_ticks();
        let mut waiting: Vec<Pending> = Vec::new();
        for (url, kind, max) in items {
            if waiting.iter().any(|p| p.asked == url) || self.blocked_now(&url, Some(kind)) { continue; }
            let mut p = Pending::new(0, "GET", &url, &[], &[], max, None);
            p.kind = Some(kind);
            waiting.push(p);
        }
        let asked = waiting.len();
        let mut going: Vec<(Pending, net::Exchange)> = Vec::new();
        let picture = |p: &Pending| p.kind == Some(sex_shields::Kind::Image);
        let stylesheet = |p: &Pending| p.kind == Some(sex_shields::Kind::Stylesheet);
        let image_grace = start.saturating_add(INITIAL_PICTURE_GRACE_MS);
        while (!waiting.is_empty() || !going.is_empty()) && sex_pdx::get_ticks() < deadline && !self.stop_asked() {
            if sex_pdx::get_ticks() >= image_grace
                && !waiting.iter().any(stylesheet) && !going.iter().any(|(p, _)| stylesheet(p)) { break; }
            let mut images_going = going.iter().filter(|(p, _)| picture(p)).count();
            while going.len() < PARALLEL && !waiting.is_empty() {
                if picture(&waiting[0]) && images_going >= INITIAL_PICTURE_FLOWS { break; }
                let mut p = waiting.remove(0);
                if p.hops == 0 && self.caching() {
                    if let Some((u, status, headers, body)) = self.http_cache.get(&mut self.window, &p.asked) {
                        if body.len() <= p.max { self.prefetched.push((p.asked.clone(), Ok(Loaded { url: u, status, headers, body }))); continue; }
                    }
                }
                match self.send(&mut p, false) {
                    Ok(ex) => {
                        images_going += picture(&p) as usize;
                        going.push((p, ex));
                    }
                    Err(BUSY) => { waiting.insert(0, p); break; }
                    Err(e) => self.prefetched.push((p.asked.clone(), Err(e))),
                }
            }
            let mut progressed = false;
            let mut i = 0;
            while i < going.len() {
                let step = going[i].1.poll(&mut self.window);
                if let Ok(false) = step { i += 1; continue; }
                progressed = true;
                let (mut p, ex) = going.remove(i);
                let landed = match step {
                    Ok(_) => match ex.finish() { Ok(r) => self.landed(&mut p, r), Err(e) => Some(Err(net::message(e))) },
                    Err(e) => Some(Err(net::message(e))),
                };
                match landed {
                    None => waiting.insert(0, p),
                    Some(r) => {
                        if let Ok(l) = &r { if self.caching() && l.body.len() < p.max { self.http_cache.put(&mut self.window, &p.asked, &l.url, l.status, &l.headers, &l.body); } }
                        self.prefetched.push((p.asked.clone(), r));
                    }
                }
            }
            if !progressed { if going.iter().all(|(_, ex)| ex.idle() > 64) { pause() } else { sex_pdx::sys_yield() } }
        }
        let left = waiting.len() + going.len();
        for (p, mut ex) in going {
            if picture(&p) { ex.cancel(&mut self.window); }
            else { self.prefetch_going.push((p, ex)); }
        }
        sex_pdx::serial_record!("[web.prefetch] asked={} done={} left={} cache_hits={} ticks={} retained={}", asked, self.prefetched.len(), left, self.http_cache.hits, sex_pdx::get_ticks() - start, self.prefetch_going.len());
    }

    /// One HTTP/1.1 exchange, following redirects, with the window's cookies.
    ///
    /// `script` is the requesting page's origin for a script's request. Then cookies
    /// go only to (and come only from) that same origin, a request elsewhere says
    /// where it comes from (`Origin`), and its reply reaches the script only if the
    /// site allows that origin (`Access-Control-Allow-Origin`). So a page can't read
    /// another site's private pages with the person's cookies.
    fn http(&mut self, method: &str, url: &str, headers: &[(&str, &str)], body: &[u8], max: usize, script: Option<&str>) -> Result<Loaded, &'static [u8]> {
        if url.starts_with(extensions::SCHEME) {
            let body = self.extension_file(url).ok_or(&b"That extension file was not found."[..])?;
            return Ok(Loaded { url: String::from(url), status: 200, headers: String::new(), body });
        }
        self.http_pending(Pending::new(0, method, url, headers, body, max, script))
    }

    /// While a load waits on the network the window still listens: Escape, the Stop
    /// button, a click on the tabs or toolbar, a Control or Alt shortcut, or closing the
    /// window ends the wait. Everything read meanwhile (but Escape and Stop themselves)
    /// is kept for the main loop, so a new address typed during a slow load is not lost.
    fn on_reload_button(&self, wx: i32, wy: i32) -> bool {
        let shields_w = sex_web::shields_pill_width(Some((self.shields.up(&self.url), self.blocked)));
        matches!(sex_web::toolbar_hit_at(self.surface.w, shields_w, self.side() > 0, wx, wy), Some(sex_web::ToolbarHit::Reload))
    }

    /// The window's turn in the middle of a page script (from `script_stop`, at most
    /// every 16 ms): typing in the address bar and a click into it work and are drawn
    /// while the script goes on. True ends the script: Escape, the Stop button, Enter
    /// in the bar, a shortcut, a click on the toolbar or tabs, closing the window.
    /// Whatever is not handled here waits in `backlog` for the main loop, in order.
    fn serve_bar(&mut self) -> bool {
        let mut stop = false;
        let loaded = SERVING_LOADED.load(core::sync::atomic::Ordering::Relaxed);
        while let Some(event) = self.window.poll() {
            let plain = self.in_frame.is_none() && !self.finding && self.naming.is_none() && self.context_menu.is_none();
            let keep = match &event {
                Event::Close => { stop = true; true }
                Event::Key(k) if k.code == 0x01 && self.editing.is_none() && !loaded => { stop = true; false }
                Event::Key(k) if plain && self.editing.is_some() && !k.control && !k.alt && k.code != 0x1C => { self.key(*k); false }
                Event::Key(k) => { stop |= k.control || k.alt || self.editing.is_some(); true }
                Event::Pointer(p) if matches!(p.kind, sex_pdx::app_pointer::Kind::Down { button: 0 }) && self.in_frame.is_none() => {
                    let (wx, wy) = (p.x as i32, p.y as i32);
                    let shields_w = sex_web::shields_pill_width(Some((self.shields.up(&self.url), self.blocked)));
                    match sex_web::toolbar_hit_at(self.surface.w, shields_w, self.side() > 0, wx, wy) {
                        Some(sex_web::ToolbarHit::Reload) => { stop = true; loaded }
                        Some(sex_web::ToolbarHit::Omnibox) if plain => {
                            if self.editing.is_none() { self.editing = Some(self.url.clone()); sex_web::select_omnibox(true); self.suggestions.clear(); self.chosen = None; self.draw(); }
                            false
                        }
                        Some(_) => { stop = true; true }
                        None => { stop |= self.tab_hit(shields_w, wx, wy).is_some(); true }
                    }
                }
                Event::Pointer(p) if matches!(p.kind, sex_pdx::app_pointer::Kind::Move) => false,
                _ => true,
            };
            if keep && self.backlog.len() < 64 { self.backlog.push(event); }
            if stop { break; }
        }
        if stop { sex_pdx::serial_record!("[web.stop] script=1 kept={}", self.backlog.len()); }
        stop
    }

    fn stop_asked(&mut self) -> bool {
        if self.stop || SCRIPT_STOP.load(core::sync::atomic::Ordering::Relaxed) { self.stop = true; return true; }
        let now = sex_pdx::get_ticks();
        if now < self.stop_looked + 10 { return false; }
        self.stop_looked = now;
        while let Some(event) = self.window.poll() {
            let (stop, keep) = match &event {
                Event::Close => (true, true),
                // Escape stops a page load; with none under way it is the page's own key.
                Event::Key(k) if k.code == 0x01 => (self.status.is_some(), self.status.is_none()),
                Event::Key(k) => (k.control || k.alt, true),
                Event::Pointer(p) if matches!(p.kind, sex_pdx::app_pointer::Kind::Down { button: 0 }) && self.in_frame.is_none() => {
                    let (wx, wy) = (p.x as i32, p.y as i32);
                    let shields_w = sex_web::shields_pill_width(Some((self.shields.up(&self.url), self.blocked)));
                    match sex_web::toolbar_hit_at(self.surface.w, shields_w, self.side() > 0, wx, wy) {
                        Some(sex_web::ToolbarHit::Reload) => (true, false),
                        Some(_) => (true, true),
                        None => (self.tab_hit(shields_w, wx, wy).is_some(), true),
                    }
                }
                Event::Pointer(p) if matches!(p.kind, sex_pdx::app_pointer::Kind::Move) => (false, false),
                _ => (false, true),
            };
            if keep && self.backlog.len() < 64 { self.backlog.push(event); }
            if stop {
                self.stop = true;
                web_record!("[web.stop] kept={}", self.backlog.len());
                return true;
            }
        }
        false
    }

    fn http_pending(&mut self, p: Pending) -> Result<Loaded, &'static [u8]> {
        self.http_pending_from(p, None)
    }

    fn http_pending_from(&mut self, mut p: Pending, mut active: Option<net::Exchange>) -> Result<Loaded, &'static [u8]> {
        loop {
            if self.stop_asked() { return Err(STOPPED); }
            let mut ex = match active.take() {
                Some(ex) => ex,
                None => self.send(&mut p, true)?,
            };
            while !ex.poll(&mut self.window).map_err(net::message)? {
                if self.stop_asked() { return Err(STOPPED); }
                if ex.idle() > 64 { pause() } else if ex.idle() > 0 { sex_pdx::sys_yield() }
            }
            let r = ex.finish().map_err(net::message)?;
            if let Some(done) = self.landed(&mut p, r) { return done; }
        }
    }

    /// The address of the tab's own page, for whether a request is first party: the page
    /// around a frame while in one (or while a frame loads), else the shown page.
    fn top_url(&self, kind: sex_shields::Kind) -> String {
        if self.in_frame.is_some() || (kind == sex_shields::Kind::Subdocument && self.nav_from.is_some()) { self.parent.clone().unwrap_or_default() } else { self.url.clone() }
    }

    /// The HTTPS address to try first for a plain-HTTP page, when HTTPS-only mode wants
    /// one (not for local hosts, or ones the person let use HTTP).
    fn https_first(&self, url: &str) -> Option<String> {
        let rest = url.strip_prefix("http://")?;
        let u = sex_fetch::Url::parse(url).ok()?;
        (sex_fetch::upgradable(&u.host) && !self.http_ok.contains(&u.host)).then(|| alloc::format!("https://{rest}"))
    }

    /// Starts `p`'s current hop. `patient` waits while every flow is someone else's.
    fn send(&mut self, p: &mut Pending, patient: bool) -> Result<net::Exchange, &'static [u8]> {
        if p.hops >= MAX_REDIRECTS { return Err(b"Too many redirects."); }
        let target = sex_fetch::Url::parse(&p.url).map_err(|_| net::message(net::Error::Address))?;
        if p.hops == 0 && p.kind.is_none() {
            let hint = self.next_kind.take();
            p.kind = Some(match hint {
                Some(k) => k,
                // A page itself loading: a tab's page, or a frame's.
                None if self.nav_from.is_some() => if self.in_frame.is_some() { sex_shields::Kind::Subdocument } else { sex_shields::Kind::Document },
                None if p.script.is_some() => sex_shields::Kind::Xhr,
                None => sex_shields::Kind::guess(&p.url),
            });
        }
        // Every hop is judged: a first-party address may redirect to a tracker.
        let kind = p.kind.unwrap_or(sex_shields::Kind::Other);
        if kind != sex_shields::Kind::Document {
            let page = if kind == sex_shields::Kind::Subdocument && self.nav_from.is_some() { self.parent.clone().unwrap_or_default() } else { self.url.clone() };
            if self.shields.blocks(&p.url, &page, kind) || self.extensions.blocks(&p.url, &page, kind).is_some() { self.blocked += 1; return Err(shields::BLOCKED); }
        }
        if p.secure_only && !target.secure { return Err(b"An HTTPS page cannot load an insecure script."); }
        let cross = p.script.as_deref().filter(|o| *o != target.origin());
        // The page's own address, or while a page loads the one it was opened from.
        let from = match &self.nav_from { Some(loading) => loading.as_deref(), None => Some(self.url.as_str()) };
        let referrer = from.and_then(|f| sex_fetch::referrer(f, &target));
        if let Some(acrh_list) = cross.filter(|_| !p.preflight_done).and_then(|_| cors_preflight_headers(&p.method, &p.headers)) {
            p.preflight = true;
            let acrh = acrh_list.join(", ");
            let req_method = p.method.to_ascii_uppercase();
            let mut sent: Vec<(&str, &str)> = Vec::new();
            sent.push(("Sec-GPC", "1"));
            if let Some(o) = cross { sent.push(("Origin", o)); }
            sent.push(("Access-Control-Request-Method", &req_method));
            if !acrh.is_empty() { sent.push(("Access-Control-Request-Headers", &acrh)); }
            let req = sex_fetch::Request { method: "OPTIONS", url: &p.url, headers: &sent, body: &[], trusted_origin: true, referrer: referrer.as_deref() };
            p.begun = sex_pdx::get_ticks();
            let started = if patient { net::Exchange::start_patiently(&mut self.window, &req, None, PREFLIGHT_MAX) } else { net::Exchange::start(&mut self.window, &req, None, PREFLIGHT_MAX) };
            return started.map_err(|e| if e == net::Error::Busy { BUSY } else { net::message(e) });
        }
        p.preflight = false;
        let first = cookie_ok(&self.shields, &self.top_url(kind), &target, kind);
        let send_cookie = match cross { None => first, Some(_) => p.credentials && first };
        let cookie = if send_cookie { self.jar.borrow().header(&target, wall()) } else { None };
        let mut sent: Vec<(&str, &str)> = p.headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).filter(|(k, _)| !sex_fetch::forbidden_header(k)).collect();
        // Global Privacy Control, as Brave sends it: don't sell or share my data.
        sent.push(("Sec-GPC", "1"));
        if let Some(o) = cross { sent.push(("Origin", o)); }
        let req = sex_fetch::Request { method: &p.method, url: &p.url, headers: &sent, body: &p.body, trusted_origin: cross.is_some(), referrer: referrer.as_deref() };
        p.begun = sex_pdx::get_ticks();
        let started = if patient { net::Exchange::start_patiently(&mut self.window, &req, cookie.as_deref(), p.max) } else { net::Exchange::start(&mut self.window, &req, cookie.as_deref(), p.max) };
        started.map_err(|e| if e == net::Error::Busy { BUSY } else { net::message(e) })
    }

    /// Takes the reply to `p`'s current hop: its cookies, then either the final answer
    /// or, for a redirect or approved CORS preflight, `None` with `p` aimed at the next step.
    fn landed(&mut self, p: &mut Pending, r: net::Response) -> Option<Result<Loaded, &'static [u8]>> {
        let Ok(target) = sex_fetch::Url::parse(&p.url) else { return Some(Err(net::message(net::Error::Address))) };
        let cross = p.script.as_deref().filter(|o| *o != target.origin()).map(String::from);
        let kind = p.kind.unwrap_or(sex_shields::Kind::Other);
        if p.preflight {
            p.preflight = false;
            sex_pdx::serial_record!("[web.http] method=OPTIONS status={} bytes={} encoding={} chunked={} cookies={} ticks={} url={}", r.head.status, r.body.len(),
                r.head.get("content-encoding").unwrap_or("none"), r.head.get("transfer-encoding").is_some_and(|t| t.contains("chunked")) as u8, self.jar.borrow().len(), sex_pdx::get_ticks() - p.begun, p.url.split(['?', '#']).next().unwrap_or(""));
            if let Some(o) = cross {
                let status_ok = (200..300).contains(&r.head.status);
                let acao = r.head.get("access-control-allow-origin").map(str::trim);
                let acac = r.head.get("access-control-allow-credentials").map(str::trim) == Some("true");
                let origin_ok = if p.credentials { acao == Some(o.as_str()) && acac } else { acao == Some("*") || acao == Some(o.as_str()) };
                let method_ok = cors_simple_method(&p.method)
                    || r.head.all("access-control-allow-methods").flat_map(|v| v.split(',')).map(str::trim)
                        .any(|m| m.eq_ignore_ascii_case(&p.method) || (!p.credentials && m == "*"));
                let needed = cors_preflight_headers(&p.method, &p.headers).unwrap_or_default();
                let allowed_hdrs: Vec<String> = r.head.all("access-control-allow-headers").flat_map(|v| v.split(',')).map(|h| h.trim().to_ascii_lowercase()).collect();
                let wildcard_hdr = !p.credentials && allowed_hdrs.iter().any(|h| h == "*");
                let headers_ok = needed.iter().all(|h| wildcard_hdr || allowed_hdrs.iter().any(|a| a == h));
                if !status_ok || !origin_ok || !method_ok || !headers_ok {
                    sex_pdx::serial_record!("[web.cors] preflight blocked status={} origin={} creds={} url={}", r.head.status, o, p.credentials as u8, p.url.split(['?', '#']).next().unwrap_or(""));
                    return Some(Err(b"The site doesn't let this page make that request."));
                }
            }
            p.preflight_done = true;
            return None;
        }
        if cross.is_none() && cookie_ok(&self.shields, &self.top_url(kind), &target, kind) {
            let mut jar = self.jar.borrow_mut();
            for c in r.head.all("set-cookie") { jar.store(&target, c, wall()); }
        }
        web_record!("[web.http] method={} status={} bytes={} encoding={} chunked={} cookies={} ticks={} url={}", p.method, r.head.status, r.body.len(),
            r.head.get("content-encoding").unwrap_or("none"), r.head.get("transfer-encoding").is_some_and(|t| t.contains("chunked")) as u8, self.jar.borrow().len(), sex_pdx::get_ticks() - p.begun, p.url.split(['?', '#']).next().unwrap_or(""));
        if r.head.is_redirect() {
            if let Some(next) = r.head.get("location").and_then(|l| sex_fetch::join(&p.url, l)) {
                // 303, and 301/302 after a POST, continue as a GET without the body.
                if r.head.status == 303 || (matches!(r.head.status, 301 | 302) && p.method == "POST") { p.method = String::from("GET"); p.body.clear(); }
                p.url = String::from(sex_html::url::fragment(&next).0);
                p.hops += 1;
                p.preflight_done = false;
                return None;
            }
        }
        if let Some(o) = cross {
            if !cors_origin_allowed(&r.head, &o, p.credentials) {
                web_record!("[web.cors] blocked origin={} creds={} url={}", o, p.credentials as u8, p.url.split(['?', '#']).next().unwrap_or(""));
                return Some(Err(b"The site doesn't let this page read it."));
            }
            if p.credentials && cookie_ok(&self.shields, &self.top_url(kind), &target, kind) {
                let mut jar = self.jar.borrow_mut();
                for c in r.head.all("set-cookie") { jar.store(&target, c, wall()); }
            }
        }
        let lines = r.head.lines(true);
        Some(Ok(Loaded { url: core::mem::take(&mut p.url), status: r.head.status, headers: lines, body: r.body }))
    }

    // Only a top-level navigation owns the status displayed in the address bar.
    fn loading_status(&mut self, text: &'static str) {
        if self.in_frame.is_none() { self.status = Some(text); }
    }

    fn open(&mut self, url: &str, remember: bool) {
        if self.in_frame.is_none() && self.url == "about:downloads" {
            if let Some(index) = url.strip_prefix("about:downloads?forget=").and_then(|s| s.parse::<usize>().ok()) {
                return self.forget_download(index);
            }
        }
        // "Continue to the site" on the HTTPS-only page: this host may use plain HTTP
        // for the rest of the run.
        if let Some(target) = url.strip_prefix("about:http?url=") {
            let target = extensions::decode(target);
            if let Ok(u) = sex_fetch::Url::parse(&target) { if !self.http_ok.contains(&u.host) { self.http_ok.push(u.host.clone()); } }
            web_record!("[web.https.allowed] url={}", target);
            return self.open(&target, false);
        }
        // The side panel's address opens it (or changes what it shows) instead.
        if let Some(what) = url.strip_prefix("about:sidepanel").filter(|_| !self.visiting) {
            let what = what.strip_prefix("?url=").map(extensions::decode).unwrap_or_else(|| String::from(panel::BOOKMARKS));
            return self.panel_show(&what);
        }
        let post = self.post.take();
        // The page this one is opened from, for its `Referer`: a link or script on it,
        // or the page around an iframe. A typed address has none.
        let from = self.referrer_next.take();
        if remember && !self.url.is_empty() && self.in_frame.is_none() { self.history.push(self.url.clone()); self.forward.clear(); }
        if self.in_frame.is_none() { self.find = None; self.finding = false; self.marks.clear(); }
        // Same page, other fragment: just scroll.
        let (here, _) = sex_html::url::fragment(&self.url);
        let (there, frag) = sex_html::url::fragment(url);
        if post.is_none() && !here.is_empty() && here == there && frag.is_some() {
            self.url = String::from(url);
            self.scroll_to(frag);
            return;
        }
        #[cfg(feature = "baseline-jit")]
        if let Doc::Scripted(script) = &mut self.doc {
            if let Ok([hits, misses, concat, compare]) = script.guest_fast_path_stats() {
                web_record!("[web.object-cache.departure] hits={} misses={} concat={} compare={} url={}", hits, misses, concat, compare, self.url);
            }
            #[cfg(feature = "jit-profile")]
            {
                for (selector, calls, ns) in &script.page().query_profile {
                    web_record!("[web.profile.query] calls={} elapsed_ns={} selector={:?}", calls, ns, selector);
                }
                let p = script.execution_profile();
                let host_ns: u64 = p.host_ns.iter().copied().sum();
                web_record!("[web.profile] vm_ns={} host_ns={} jit_ns={} jit_calls={} url={}", script.execution_ns(), host_ns, p.jit_ns, p.jit_calls, self.url);
                for i in 0..128 {
                    if p.calls[i] != 0 { web_record!("[web.profile.host] op={} calls={} elapsed_ns={}", i, p.calls[i], p.host_ns[i]); }
                }
            }
            let s = script.jit_stats();
            web_record!("[web.jit.departure] enabled={} compiled={} executed={} considered={} non_scalar={} cache_full={} unsupported={} hottest={} captured={} execution_ns={} url={}", self.jit_enabled as u8, s.compiled, s.executed, s.considered, s.non_scalar, s.cache_full, s.unsupported, s.hottest, s.compiled_captured, script.execution_ns(), self.url);
        }
        if self.in_frame.is_none() && !self.visiting {
            self.abandon_video_fullscreen();
            self.fullscreen_clicks.cancel();
        }
        self.loading_status("Loading…");
        self.url = String::from(url);
        // Leaving the page stops its sound and pictures, and their downloads, and its
        // frames and sockets.
        let owner = self.doc.get().owner();
        self.ws_close_page(owner);
        if self.in_frame.is_none() { self.cancel_watch_network(); }
        self.clear_prefetch();
        self.drop_frames();
        self.cancel_fetches();
        self.clear_media();
        for mut l in core::mem::take(&mut self.media_loads) { l.ex.cancel(&mut self.window); }
        self.draw();
        let begun = sex_pdx::get_ticks();
        let referrer = from.as_deref().zip(sex_fetch::Url::parse(url).ok()).and_then(|(f, t)| sex_fetch::referrer(f, &t)).unwrap_or_default();
        self.nav_from = Some(from);
        if self.in_frame.is_none() { self.blocked = 0; }
        let mut inline_media = None;
        // A paired bridge can supply the public watch response without changing
        // the address, link resolution or history of the page it represents.
        let watch_endpoint = (post.is_none() && self.in_frame.is_none())
            .then(|| watch_ui::watch_id(url))
            .flatten()
            .and_then(|id| watch_playback::watch_document(&mut self.window, id));
        let bridge_origin = watch_endpoint.as_deref().and_then(|endpoint| {
            sex_fetch::Url::parse(endpoint).ok().map(|parsed| parsed.origin())
        });
        let bridged_watch = watch_endpoint.as_deref().and_then(|endpoint| {
            let reply = self.http("GET", endpoint, &[], &[], SOURCE_MAX, None).ok()?;
            if !(200..300).contains(&reply.status) || reply.url != endpoint { return None; }
            watch_data::parse(url, &text_of(&reply.body))
        });
        let thumbnails_bridge = bridged_watch.is_some().then(|| bridge_origin.as_deref()).flatten();
        let (mut html, base) = if bridged_watch.is_some() {
            (String::new(), String::from(url))
        } else if url == "about:downloads" {
            (self.downloads_page(), String::from(url))
        } else if url == "about:selftest" || url == "about:selftest-net" {
            let (html, summary) = selftest::run(self, url == "about:selftest-net");
            self.last_selftest_failed = Some(summary.failed);
            (html, String::from(url))
        } else if url.starts_with("about:site?") {
            (self.site_settings_page(url), String::from("about:site"))
        } else if url == "about:shields" || url == "about:shields?update" {
            (self.shields_page(url), String::from("about:shields"))
        } else if url == panel::BOOKMARKS {
            (self.bookmarks_page(), String::from(url))
        } else if url == "about:extensions" || url.starts_with("about:extensions?") {
            (self.extensions_page(url), String::from("about:extensions"))
        } else if let Some(page) = built_in(if url.is_empty() { "about:welcome" } else { url }) {
            (String::from(page), String::from(if url.is_empty() { "about:welcome" } else { url }))
        } else if let Some(file) = url.strip_prefix('@') {
            self.buf.resize(SOURCE_MAX, 0);
            match files::read(&mut self.window, file.as_bytes(), &mut self.buf) {
                Ok(n) => (text_of(&self.buf[..n]), String::from(url)),
                Err(e) => (message_page("Can't open that file", core::str::from_utf8(files::message(e)).unwrap_or(""), url), String::from(url)),
            }
        } else if let Some(target) = url.strip_prefix("about:reader?url=") {
            // Reader view: the page's article on a quiet page of its own.
            let target = extensions::decode(target);
            if let Some((source, page)) = self.reader_pending.take().filter(|(source, _)| source == &target) {
                web_record!("[web.reader.current] url={}", source);
                (page, String::from("about:reader"))
            } else {
                let got = if target.starts_with("http://") || target.starts_with("https://") { self.fetch(&target).map(|(u, body)| (u, text_of(&self.buf[body]))) } else { Err(&b"Reader view needs a web address."[..]) };
                match got {
                    Ok((final_url, html)) => {
                        let dom = sex_html::parse::parse(&html);
                        match sex_web::reader::article(&dom, &final_url) {
                            Some(a) => {
                                web_record!("[web.reader] words={} title={} url={}", a.words, a.title, final_url);
                                (sex_web::reader::page(&a, &final_url), String::from("about:reader"))
                            }
                            None => {
                                web_record!("[web.reader] words=0 url={}", final_url);
                                (message_page("No reader view", "This page has no article to show on its own.", &final_url), String::from("about:reader"))
                            }
                        }
                    }
                    Err(why) => (message_page("Can't open this page", core::str::from_utf8(why).unwrap_or(""), &target), String::from("about:reader")),
                }
            }
        } else if url.starts_with(extensions::SCHEME) {
            // An extension's own page (its popup or options page), while it is on.
            match self.extension_file(url) {
                Some(b) => (text_of(&b), String::from(url)),
                None => (message_page("Can't open this extension page", "The extension is off, removed, or has no such page.", url), String::from(url)),
            }
        } else if url.starts_with("http://") || url.starts_with("https://") {
            let got = match &post {
                // A form's POST: the answer is the next page.
                Some((body, ty)) => self.http("POST", url, &[("Content-Type", if ty.is_empty() { "application/x-www-form-urlencoded" } else { ty.as_str() })], body.as_bytes(), SOURCE_MAX, None)
                    .and_then(|r| if r.status >= 400 { Err(&b"The site answered with an error."[..]) } else { self.buf = r.body; Ok((r.url, 0..self.buf.len())) }),
                // HTTPS-only: a page asked for over plain HTTP is tried over HTTPS first.
                None if self.in_frame.is_none() && self.https_first(url).is_some() => {
                    let secure = self.https_first(url).unwrap_or_default();
                    match self.fetch_or_download(&secure, &mut inline_media) {
                        Ok(r) => { web_record!("[web.https.upgraded] url={}", secure); self.url = secure.clone(); Ok(r.unwrap_or_else(|| (String::from("about:downloads"), 0..0))) }
                        Err(why) if why == shields::BLOCKED => Err(why),
                        Err(_) => {
                            web_record!("[web.https.unavailable] url={}", url);
                            self.buf = https_only_page(url).into_bytes();
                            Ok((String::from(url), 0..self.buf.len()))
                        }
                    }
                }
                // A plain load may turn out to be a download, saved to Files as it comes.
                None => self.fetch_or_download(url, &mut inline_media).map(|r| r.unwrap_or_else(|| (String::from("about:downloads"), 0..0))),
            };
            match got {
                Ok((done, _)) if done == "about:downloads" => { self.url = done.clone(); (self.downloads_page(), done) }
                Ok((final_url, body)) => { let t = text_of(&self.buf[body]); (t, final_url) }
                // A frame Shields stopped stays an empty box.
                Err(why) if why == shields::BLOCKED => (String::from("<title></title>"), String::from(url)),
                Err(why) => (message_page("Can't open this page", core::str::from_utf8(why).unwrap_or(""), url), String::from(url)),
            }
        } else {
            (message_page("Can't open that address", "Addresses start with https://, http://, or @ for a file.", url), String::from(url))
        };
        self.buf = Vec::new();
        self.nav_from = None;
        if base.starts_with("http") { self.url = base.clone() + frag.map(|f| alloc::format!("#{}", f)).as_deref().unwrap_or(""); }
        let mut native_watch = false;
        let mut watch_resources = None;
        if post.is_none() && self.in_frame.is_none() {
            if let Some(mut watch) = bridged_watch.or_else(|| watch_data::parse(&base, &html)) {
                let source = watch.playback_url.clone().or_else(|| {
                    watch_playback::source(&mut self.window, &watch.id, watch.is_live)
                });
                html = watch_ui::document(&watch, source.as_deref(), thumbnails_bridge);
                native_watch = true;
                let transcript = if watch.transcript.is_empty() { watch.transcript_url.take() } else { None };
                watch_resources = Some((watch.chat.take(), transcript, bridge_origin));
                sex_pdx::serial_record!("[web.watch] id={} live={} related={} playable={} ticks={}",
                    watch.id, watch.is_live as u8, watch.recommendations.len(), source.is_some() as u8,
                    sex_pdx::get_ticks().saturating_sub(begun));
            }
        }
        let dom = sex_html::parse::parse(&html);
        drop(html);
        let fetched = sex_pdx::get_ticks();
        // Style sheets and pictures from the network, within limits.
        let mut sheets: Vec<String> = Vec::new();
        let mut faces: Vec<(String, sex_html::css::FontFace)> = Vec::new();
        self.canvases = sex_web::canvas::PageCanvases::new();
        self.fonts.images.clear();
        self.pictures.cancel(&mut self.window);
        self.pictures.watch_scroll = native_watch.then_some(self.scroll);
        self.layout_pacing = Default::default();
        self.fonts.svgs.clear();
        self.fonts.moving.clear();
        self.fonts.frames_shown = 0;
        // An extension's page: its style sheets come from the extension.
        if base.starts_with(extensions::SCHEME) {
            for h in sex_html::stylesheet_links(&dom).into_iter().take(MAX_SHEETS) {
                if let Some(text) = extension_url(&base, h).and_then(|u| self.extension_file(&u)) { sheets.push(text_of(&text)); }
            }
        }
        // The native watch page paints immediately. Its pictures join through
        // the existing late image queue once the document owns a viewport.
        if base.starts_with("http") && !native_watch {
            let mut items: Vec<(String, sex_shields::Kind, usize)> = Vec::new();
            for h in sex_html::stylesheet_links(&dom).into_iter().take(MAX_SHEETS) {
                if let Some(u) = sex_html::url::resolve(&base, h) { items.push((u, sex_shields::Kind::Stylesheet, SOURCE_MAX)); }
            }
            for n in dom.descendants(sex_html::dom::Dom::ROOT) {
                if dom.tag(n) != Some("script") { continue; }
                let ty = dom.attr(n, "type").unwrap_or("").trim().to_ascii_lowercase();
                if !(ty.is_empty() || ty.contains("javascript") || ty == "module" || ty.contains("ecmascript")) || (ty != "module" && dom.attr(n, "nomodule").is_some()) { continue; }
                if let Some(u) = dom.attr(n, "src").and_then(|src| sex_html::url::resolve(&base, src)).filter(|u| u.starts_with("http")) { items.push((u, sex_shields::Kind::Script, SCRIPT_MAX)); }
                if items.len() >= MAX_SHEETS + MAX_SCRIPTS { break; }
            }
            let mut pictures = 0;
            for src in sex_html::image_sources(&dom) {
                if pictures >= MAX_IMAGES { break; }
                if let Some(u) = sex_html::url::resolve(&base, src) { items.push((u, sex_shields::Kind::Image, SOURCE_MAX)); pictures += 1; }
            }
            self.loading_status("Loading…");
            self.draw();
            self.prefetch(items, sex_pdx::get_ticks().saturating_add(20_000));
        }
        // A reader page's pictures come from the article's site.
        if base.starts_with("http") || base == "about:reader" {
            let css_deadline = sex_pdx::get_ticks().saturating_add(4_000);
            let links: Vec<String> = sex_html::stylesheet_links(&dom).into_iter().take(MAX_SHEETS).filter_map(|h| sex_html::url::resolve(&base, h)).collect();
            for (i, link) in links.iter().enumerate() {
                if i > 0 && sex_pdx::get_ticks() >= css_deadline { break; }
                self.loading_status("Loading style…");
                if i == 0 { self.draw(); }
                self.next_kind = Some(sex_shields::Kind::Stylesheet);
                if let Ok((_, body)) = self.fetch(link) {
                    let text = text_of(&self.buf[body]);
                    faces.extend(sex_html::font_faces(&text, self.view.0).into_iter().map(|f| (link.clone(), f)));
                    sheets.push(text);
                }
            }
            faces.extend(sex_html::page_font_faces(&dom, self.view.0).into_iter().map(|f| (base.clone(), f)));
            if sex_pdx::get_ticks() >= css_deadline {
                faces.clear();
            }
            let img_deadline = sex_pdx::get_ticks().saturating_add(4_000);
            let sources: Vec<String> = sex_html::image_sources(&dom).into_iter().map(String::from).collect();
            let mut seen: Vec<&str> = Vec::new();
            for src in sources.iter() {
                if seen.len() >= MAX_IMAGES || seen.contains(&src.as_str()) { continue; }
                if !seen.is_empty() && sex_pdx::get_ticks() >= img_deadline { break; }
                seen.push(src);
                if src.trim().is_empty() { continue; }
                if let Some(body) = sex_web::data_image_bytes(src) {
                    self.fonts.add_picture(src, &body, self.view.0.saturating_sub(16).max(1) as usize, 2000);
                    continue;
                }
                let Some(abs) = sex_html::url::resolve(&base, src.trim()) else { continue };
                let response = if base.starts_with("http") {
                    // Only consume finished look-ahead replies. The image queue will
                    // pick up the rest after the first layout, including on plain pages.
                    let Some(response) = self.take_prefetched(&abs, SOURCE_MAX) else { continue };
                    response
                } else {
                    self.loading_status("Loading pictures…");
                    self.next_kind = Some(sex_shields::Kind::Image);
                    self.page_get(&abs, SOURCE_MAX)
                };
                self.pictures.tried.push(src.clone());
                if let Ok(l) = response {
                    if (200..300).contains(&l.status) {
                        self.allow_canvas_picture(src, &abs, &l.url);
                        self.fonts.add_picture(src, &l.body, self.view.0.saturating_sub(16).max(1) as usize, 2000);
                    }
                }
            }
            self.buf = Vec::new();
        }
        // Shields' hiding rules for what is on this page.
        if let Some(css) = self.shields.css(&base, &dom) { sheets.push(css); }
        // Extensions' content scripts: their style sheets, and scripts before (at
        // `document_start`) or after the page's own.
        // Like other browsers, extensions stay out of private tabs.
        let (ext_css, early, late) = if self.jarbox == profile::Jarbox::Private { Default::default() } else { self.extensions.content(&mut self.window, &base, self.in_frame.is_some()) };
        sheets.extend(ext_css);
        let scripts_enabled = self.site_scripts.enabled(&base);
        let mut scripts = if scripts_enabled { early } else { Vec::new() };
        if scripts_enabled { scripts.extend(self.scripts(&dom, &base)); scripts.extend(late); }
        // Inline handlers (`onclick="..."`), `javascript:` links and forms need the engine too.
        let handlers = scripts_enabled && dom.descendants(sex_html::dom::Dom::ROOT).into_iter().any(|n| match &dom.nodes[n].kind {
            sex_html::dom::Kind::Element { tag, attrs, .. } => matches!(tag.as_str(), "input" | "textarea" | "select" | "form")
                || attrs.iter().any(|(k, v)| k.starts_with("on") || (k == "href" && v.trim_start().starts_with("javascript:"))),
            _ => false,
        });
        self.sheets = sheets;
        self.timer = None;
        self.timeline = sex_html::Timeline::default();
        let mut doc = Document::new(dom, &base, self.view, clock);
        // YouTube moves between its pages with history.pushState. Its address changes
        // are followed (see `after_script`) so a video opened from the home or search
        // page becomes a real visit to the watch address, which gets the native player.
        if self.in_frame.is_none() && watch_ui::watch_id(&alloc::format!("{}/watch?v=00000000000", sex_fetch::Url::parse(&base).map(|u| u.origin()).unwrap_or_default())).is_some() {
            doc.history = Some(sex_js::PageHistory::new(0, 1));
        }
        #[cfg(feature = "gl-profile")]
        { doc.gl.profile_clock = Some(clock); }
        doc.measure = sex_web::canvas::measure_css;
        // A frame from another site than the tab's page gets no `document.cookie`.
        let frame_ok = self.in_frame.is_none() || sex_fetch::Url::parse(&base).is_ok_and(|t| cookie_ok(&self.shields, self.parent.as_deref().unwrap_or(""), &t, sex_shields::Kind::Subdocument));
        doc.cookies = frame_ok.then(|| self.jar.clone());
        doc.storage = Some(self.storage.clone());
        doc.capture = Some(self.capture.shared.clone());
        doc.audio = Some(self.webaudio.hub.clone());
        doc.recorders.codecs = self.recorder_codecs;
        // The page before lets go of the camera and microphone, its recorders end, its sound stops and its peer connections close.
        if self.in_frame.is_none() { let old = self.doc.get().owner(); self.capture.page_left(old); self.recorders.page_left(old); self.webaudio.hub.borrow_mut().page_left(old); self.rtc.page_left(old); }
        doc.rtc = Some(self.rtc.hook());
        doc.wall = wall;
        doc.clock_epoch_ns = sex_pdx::civil_time_ms().unwrap_or(0).saturating_mul(1_000_000).saturating_sub(clock());
        doc.referrer = referrer;
        doc.parent_origin = self.parent.as_deref().and_then(|p| sex_fetch::Url::parse(p).ok()).map(|u| u.origin());
        doc.pictures = self.fonts.images.clone();
        self.canvases.connect(&mut doc);
        self.doc = Doc::Plain(doc);
        if self.in_frame.is_none() {
            self.watch_runtime = watch_resources.and_then(|(chat, transcript, bridge)| {
                watch_network::WatchRuntime::new(self.doc.get().owner(), chat, transcript, bridge)
            });
            if self.watch_runtime.is_some() {
                self.timer = Some(sex_pdx::get_ticks());
            }
        }
        // Use available fonts for the first paint while a web font or a script
        // can still block. Update script-visible geometry when fonts arrive.
        let early_paint = (!scripts.is_empty() || !faces.is_empty()) && self.in_frame.is_none() && !self.surface.empty()
            && (base.starts_with("https://") || base.starts_with("http://"));
        if early_paint {
            self.scroll = 0;
            self.focus = None;
            self.relayout();
            self.draw();
            sex_pdx::serial_record!("[web.paint.before_scripts] items={} ticks={}",
                self.page.items.len(), sex_pdx::get_ticks().saturating_sub(begun));
        }
        if !faces.is_empty() && self.load_fonts(faces) && early_paint && (!scripts.is_empty() || handlers) {
            self.relayout();
        }
        let script_begun = sex_pdx::get_ticks();
        if !scripts_enabled { web_record!("[web.site.script.blocked] origin={}", sex_fetch::Url::parse(&base).map(|u| u.origin()).unwrap_or_default()); }
        if !scripts.is_empty() || handlers { self.run_scripts(scripts); }
        let laid = sex_pdx::get_ticks();
        self.media_scan();
        if let Some((p, mut ex)) = inline_media {
            if let Some(m) = self.media.iter_mut().find(|m| m.src == p.url && m.state == media::State::Waiting) {
                m.state = media::State::Loading;
                m.events.push("loadstart");
                self.media_loads.push(MediaLoad { node: m.node, p, ex, body: sex_media::Growing::shared(),
                    streaming: false, retry_at_end: false, opened: false, from: None, idle: false });
            } else { ex.cancel(&mut self.window); }
        }
        if !self.fonts.moving.is_empty() { self.timer = Some(sex_pdx::get_ticks()); }
        web_record!("[web.pictures] count={} moving={}", self.fonts.images.len(), self.fonts.moving.len());
        self.relayout();
        if base.starts_with("http") && self.timer.is_none() { self.timer = Some(sex_pdx::get_ticks()); }
        sex_pdx::serial_record!("[web.loaded] bytes_ok=1 items={} links={} height={} sheets={} images={} fetch_ticks={} layout_ticks={} script_ticks={} scripted={}",
            self.page.items.len(), self.page.links.len(), self.page.height, self.sheets.len(), self.fonts.images.len(), script_begun - begun,
            sex_pdx::get_ticks() - laid, laid - script_begun, matches!(self.doc, Doc::Scripted(_)) as u8);
        // Anything fetched ahead that the page never asked for is let go.
        self.clear_prefetch();
        let _ = fetched;
        self.scroll = 0;
        self.focus = None;
        if self.in_frame.is_some() { return; }
        self.status = None;
        self.save_session();
        // A private tab leaves no history.
        if self.jarbox != profile::Jarbox::Private {
            self.profile.visit(&self.url);
            self.profile.titled(&self.url, &self.page.title);
        }
        let title: Vec<u8> = self.page.title.bytes().take(16).collect();
        self.window.title(if title.is_empty() { b"Kaleidoscope" } else { &title });
        self.scroll_to(frag);
        self.sync_frames();
    }

    /// The page's scripts in the order they run: classic scripts as they appear, then
    /// deferred ones (`defer` and modules) in document order. Inline text, or fetched
    /// from `src`. Classic scripts marked `nomodule` are skipped, as module browsers do.
    #[inline(never)]
    fn scripts(&mut self, dom: &sex_html::dom::Dom, base: &str) -> Vec<PageScript> {
        let mut now = Vec::new();
        let mut later = Vec::new();
        for n in dom.descendants(sex_html::dom::Dom::ROOT) {
            if now.len() + later.len() >= MAX_SCRIPTS { break; }
            if dom.tag(n) != Some("script") { continue; }
            let ty = dom.attr(n, "type").unwrap_or("").trim().to_ascii_lowercase();
            let module = ty == "module";
            if ty == "importmap" { self.import_map.extend(sex_js::document::import_map(base, &dom.text_content(n))); continue; }
            if !(ty.is_empty() || ty.contains("javascript") || module || ty.contains("ecmascript")) { continue; }
            if !module && dom.attr(n, "nomodule").is_some() { continue; }
            let deferred = module || (dom.attr(n, "defer").is_some() && dom.attr(n, "src").is_some());
            let got = match dom.attr(n, "src") {
                // A built-in page's scripts are built in too.
                Some(src) if base.starts_with("about:") => built_in(&alloc::format!("about:{}", src.trim_start_matches("./"))).map(|code| (String::from(code), alloc::format!("about:{}", src))),
                Some(src) if base.starts_with('@') => {
                    let Some(path) = local_path(base, src) else { continue };
                    self.buf.resize(SOURCE_MAX, 0);
                    let r = files::read(&mut self.window, path.as_bytes(), &mut self.buf).ok().map(|n| (text_of(&self.buf[..n]), alloc::format!("@{}", path)));
                    self.buf = Vec::new();
                    r
                }
                // An extension's page loads its scripts from the extension.
                Some(src) if base.starts_with(extensions::SCHEME) => {
                    let Some(abs) = extension_url(base, src) else { continue };
                    self.extension_file(&abs).map(|b| (text_of(&b), abs))
                }
                Some(src) => {
                    let Some(abs) = sex_html::url::resolve(base, src) else { continue };
                    if !abs.starts_with("http") { continue; }
                    // Fetch at execution position below. Fetching every external
                    // script here made a slow later resource hold up earlier inline
                    // bootstrap code, despite the parallel look-ahead requests.
                    Some((String::new(), abs))
                }
                None => Some((dom.text_content(n), alloc::format!("{}#script{}", base.split('#').next().unwrap_or(base), now.len() + later.len() + 1))),
            };
            let Some((source, name)) = got else { continue };
            let s = PageScript { source, name, module, node: (!module).then_some(n), external: dom.attr(n, "src").is_some(), world: 0 };
            if deferred { later.push(s) } else { now.push(s) }
        }
        now.extend(later);
        now
    }

    #[inline(never)]
    fn run_scripts(&mut self, scripts: Vec<PageScript>) {
        // A single admission point also covers later explicit injection into
        // a plain page, not just the scripts gathered during navigation.
        if !self.site_scripts.enabled(&self.url) { return; }
        let Doc::Plain(mut doc) = core::mem::replace(&mut self.doc, Doc::Plain(Document::new(sex_html::dom::Dom::new(), "", self.view, clock))) else { return };
        doc.import_map = core::mem::take(&mut self.import_map);
        doc.code_cache = Some(self.code_cache.clone());
        self.code_site();
        // The page's own world gets the extension key only on an extension's own page;
        // content scripts get it in their isolated worlds (below).
        if self.extensions.any() && (self.url.starts_with("http") || self.url.starts_with(extensions::SCHEME)) {
            if self.url.starts_with(extensions::SCHEME) { doc.ext_key = self.extensions.key.clone(); }
            doc.ext_tab = self.ext_tab_json();
        }
        let ext_key = self.extensions.key.clone();
        let started = sex_pdx::get_ticks();
        let mut script = match Script::new(doc, sex_js::Limits::default()) {
            Ok(s) => s,
            Err(e) => {
                web_record!("[web.script] engine={:?}", e);
                return;
            }
        };
        if self.in_frame.is_none() {
            let _ = script.dispatch("video-fullscreen-support");
        }
        #[cfg(feature = "baseline-jit")]
        script.set_jit_enabled(self.jit_enabled);
        web_record!("[web.script] engine_ticks={} memory={}", sex_pdx::get_ticks() - started, script.memory_bytes());
        #[cfg(feature = "baseline-jit")]
        let scripts_started = sex_pdx::get_ticks();
        WINDOW_IS[2].store(self.bar_h().max(0) as u32, core::sync::atomic::Ordering::Relaxed);
        script.page_mut().stop = Some(script_stop);
        for (index, s) in scripts.iter().enumerate() {
            if self.stop_asked() { break; }
            let step_started = sex_pdx::get_ticks();
            // Keep the beginning in the bounded boot log even if evaluation never
            // returns. A completed page's aggregate script_ticks cannot name a
            // stalled external script or module graph.
            sex_pdx::serial_record!("[web.script.begin] index={} total={} bytes={} module={} name={}",
                index, scripts.len(), s.source.len(), s.module as u8,
                s.name.split(['?', '#']).next().unwrap_or(""));
            let fetched_source = if s.external && s.world == 0 && s.name.starts_with("http") {
                self.loading_status("Loading scripts…");
                self.next_kind = Some(sex_shields::Kind::Script);
                let got = self.page_get(&s.name, SCRIPT_MAX).ok()
                    .filter(|r| r.status < 400)
                    .map(|r| (script_text(r.body), r.url));
                self.buf = Vec::new();
                if got.is_none() {
                    sex_pdx::serial_record!("[web.script.fetch] index={} ok=0 ticks={}",
                        index, sex_pdx::get_ticks().saturating_sub(step_started));
                    continue;
                }
                got
            } else { None };
            let (source, name) = fetched_source.as_ref().map(|(source, name)| (source.as_str(), name.as_str()))
                .unwrap_or((&s.source, &s.name));
            let r = if s.world != 0 {
                // A content script: its extension's isolated world, made (with the key
                // for its `chrome`) the first time.
                let key = ext_key.clone();
                let r = { let _serving = Serving::arm(self); script.in_world(s.world, |p| p.ext_key = key, |sc, _| sc.eval(source, name)).and_then(|r| r) };
                // Only the new world's own start may take the key.
                script.page_mut().ext_key.clear();
                r
            } else if s.module {
                self.load_modules(&mut script, source, name);
                let _serving = Serving::arm(self);
                script.eval_module(source, name)
            } else {
                if let Some(n) = s.node { let _ = script.dispatch(&alloc::format!("script\t{}", n)); }
                let r = { let _serving = Serving::arm(self); script.eval(source, name) };
                if let Some(n) = s.node {
                    let _ = script.dispatch("script\t");
                    // A fetched resource loads even when executing it throws.
                    // Restore currentScript before delivering its load event.
                    if s.external && !matches!(&r, Err(sex_js::Error::Trapped(_))) { let _ = script.dispatch(&alloc::format!("scriptload\t{}", n)); }
                }
                r
            };
            let step_ticks = sex_pdx::get_ticks().saturating_sub(step_started);
            if step_ticks >= 1_000 || index < 8 {
                web_record!("[web.script.end] index={} ticks={} trapped={}",
                    index, step_ticks, matches!(&r, Err(sex_js::Error::Trapped(_))) as u8);
            }
            // Show earlier script output even while a later resource is pending.
            for (level, text) in script.page_mut().log.drain(..) {
                for line in text.lines().take(8) { web_record!("[web.console] level={} {}", level, line); }
            }
            if let Err(sex_js::Error::Trapped(why)) = &r { web_record!("[web.script] trapped={}", why); break; }
        }
        sex_pdx::serial_record!("[web.script.ready.begin] count={}", scripts.len());
        let ready_started = sex_pdx::get_ticks();
        if !SCRIPT_STOP.load(core::sync::atomic::Ordering::Relaxed) { let _ = script.dispatch("ready"); }
        script.page_mut().stop = None;
        sex_pdx::serial_record!("[web.script.ready.end] ticks={}", sex_pdx::get_ticks().saturating_sub(ready_started));
        self.code_store.later(&self.code_cache.borrow());
        #[cfg(feature = "baseline-jit")]
        {
            if let Ok([hits, misses, concat, compare]) = script.guest_fast_path_stats() {
                web_record!("[web.object-cache] hits={} misses={} concat={} compare={}", hits, misses, concat, compare);
            }
            let stats = script.jit_stats();
            if self.jit_enabled {
                web_record!("[web.jit.admission] considered={} non_scalar={} cache_full={} unsupported={} hottest={} rejected_len={} prefix={:?}", stats.considered, stats.non_scalar, stats.cache_full, stats.unsupported, stats.hottest, stats.rejected_len, stats.rejected_prefix);
            }
            web_record!("[web.jit] enabled={} compiled={} executed={} bailouts={} refused={} ticks={} script_ticks={} native={} url={}", self.jit_enabled as u8, stats.compiled, stats.executed, stats.bailouts, stats.refused, sex_pdx::get_ticks() - started, sex_pdx::get_ticks() - scripts_started, Script::<Document>::NATIVE as u8, self.url);
        }
        self.script_scroll = 0;
        self.doc = Doc::Scripted(alloc::boxed::Box::new(script));
        self.after_script(false);
    }

    /// Fetches every module a module script imports, a level of the graph at a time,
    /// until the engine is missing none (or `MAX_MODULES` are loaded). One that will not
    /// load is left out; importing it is then the script's error.
    #[inline(never)]
    fn load_modules(&mut self, script: &mut Script<Document>, source: &str, name: &str) {
        for _ in 0..MAX_MODULES {
            let Ok(need) = script.module_needs(source, name) else { return };
            if need.is_empty() { return; }
            for url in need {
                if script.page().modules.len() >= MAX_MODULES { return; }
                self.loading_status("Loading scripts…");
                self.next_kind = Some(sex_shields::Kind::Script);
                let body = if url.starts_with("http") {
                    self.fetch_up_to(&url, SCRIPT_MAX).ok().map(|(final_url, b)| {
                        script.page_mut().keep_source_policy(&url, &final_url);
                        text_of(&self.buf[b])
                    })
                } else if url.starts_with(extensions::SCHEME) { self.extension_file(&url).map(|b| text_of(&b)) } else { None };
                self.buf = Vec::new();
                web_record!("[web.module] ok={} bytes={} url={}", body.is_some() as u8, body.as_ref().map_or(0, |b| b.len()), url);
                // A failed one is still recorded, so it is not asked for again.
                script.page_mut().modules.insert(url.clone(), body.unwrap_or_else(|| sex_js::document::failed_module(&url)));
            }
        }
    }

    /// After any script ran: print its console, take a navigation, and lay out again
    /// when it changed the page. Returns true if it drew.
    #[inline(never)]
    fn after_script(&mut self, draw: bool) -> bool {
        self.media_requests();
        self.capture_requests();
        let doc = self.doc.get();
        #[cfg(feature = "gl-profile")]
        for (node, canvas) in &mut doc.gl.by_node {
            let profile = &mut canvas.profile;
            let elapsed: u64 = profile.stages.values().map(|(_, ns)| *ns).sum();
            // Batch output outside the command loop. The guest clock has millisecond precision.
            if elapsed >= 500_000_000 {
                let (blocks, steps) = canvas.ctx.take_native_counts();
                if blocks != 0 {
                    sex_pdx::serial_record!("[web.gl.native.profile] node={} frame={} blocks={} steps={}",
                        node, canvas.ctx.frame, blocks, steps);
                }
                for (stage, (calls, ns)) in &profile.stages {
                    sex_pdx::serial_record!("[web.gl.profile] node={} frame={} batches={} stage={} calls={} ms={}",
                        node, canvas.ctx.frame, profile.batches, stage, calls, ns / 1_000_000);
                }
                profile.stages.clear();
                profile.batches = 0;
            }
        }
        for (stage, detail) in doc.mse_trace.drain(..) {
            sex_pdx::serial_record!("[web.mse.js] stage={} detail={}", stage, detail);
        }
        for (level, text) in doc.log.drain(..) {
            for line in text.lines().take(8) { web_record!("[web.console] level={} {}", level, line); }
        }
        if let Some(history) = doc.history.as_mut() {
            for request in history.take_requests() {
                let (sex_js::HistoryRequest::Push(address, _) | sex_js::HistoryRequest::Replace(address, _)) = request else { continue };
                if doc.navigate.is_none() && watch_ui::watch_id(&address).is_some() && watch_ui::watch_id(&self.url) != watch_ui::watch_id(&address) {
                    sex_pdx::serial_record!("[web.watch.pushed] from_page=1");
                    doc.navigate = Some(address);
                }
            }
        }
        if let Some(url) = doc.navigate.take() {
            self.post = doc.navigate_post.take().map(|b| (b, core::mem::take(&mut doc.navigate_type)));
            self.referrer_next = Some(self.url.clone());
            self.open(&url, true);
            return true;
        }
        // Fetches are served on the next tick, once this script has returned.
        if (!doc.fetches.is_empty() || !doc.modules_wanted.is_empty() || !doc.classic_scripts.is_empty()) && matches!(self.doc, Doc::Scripted(_)) { self.timer = Some(sex_pdx::get_ticks()); }
        let doc = self.doc.get();
        let dirty = core::mem::take(&mut doc.dirty);
        let doc = match &mut self.doc { Doc::Plain(d) => d, Doc::Scripted(s) => s.page_mut() };
        let mut changed = self.canvases.present(&mut self.fonts, doc);
        changed.extend(sex_web::canvas::present_gl_nodes(&mut self.fonts, &mut doc.gl));
        if !changed.is_empty() { self.recorders.drawn(&changed); }
        let mut dirty = dirty || self.layout_pacing.owed;
        if dirty && self.in_tick && self.layout_pacing.ms > 16 {
            let due = self.layout_pacing.at + 2 * self.layout_pacing.ms;
            if sex_pdx::get_ticks() < due {
                self.layout_pacing.owed = true;
                self.timer = Some(self.timer.map_or(due, |t| t.min(due)));
                dirty = false;
            }
        }
        if dirty { self.relayout(); }
        if !draw || (!dirty && changed.is_empty()) { return false; }
        // Only canvases drew: put just them over the last frame when that is enough.
        if !dirty && !self.full_redraw && !self.fullscreen_active && self.in_frame.is_none() && !self.surface.empty() {
            let names: Vec<String> = changed.iter().map(|n| alloc::format!("canvas:{n}")).collect();
            let start = sex_pdx::get_ticks();
            let (px, pw) = self.pane();
            let pixels = &mut self.window.pixels()[..self.surface.pixels];
            if sex_web::repaint_pictures(&self.page, &mut self.fonts, pixels, self.surface.w, self.surface.h, self.scroll, px, pw, &names) {
                { FRAMES_SHOWN.fetch_add(1, core::sync::atomic::Ordering::Relaxed); } self.window.show_pixels(self.surface.w as usize, self.surface.h as usize);
                web_record!("[web.shown] w={} h={} scroll={} focus={} items={} ticks={} canvases={}", self.surface.w, self.surface.h, self.scroll, self.focus.map_or(-1, |f| f as i64), self.page.items.len(), sex_pdx::get_ticks() - start, names.len());
                return true;
            }
        }
        self.draw();
        true
    }

    /// Styles and lays the page out again from the tree.
    #[inline(never)]
    fn relayout(&mut self) {
        let began = sex_pdx::get_ticks();
        self.layout_pacing.owed = false;
        self.relayout_now();
        self.layout_pacing.at = sex_pdx::get_ticks();
        self.layout_pacing.ms = self.layout_pacing.at - began;
        if self.layout_pacing.ms > 50 { sex_pdx::serial_record!("[web.layout] ms={} items={}", self.layout_pacing.ms, self.page.items.len()); }
    }

    fn relayout_now(&mut self) {
        let sheet_refs: Vec<&str> = self.sheets.iter().map(|s| s.as_str()).collect();
        let doc = match &mut self.doc { Doc::Plain(d) => d, Doc::Scripted(s) => s.page_mut() };
        let (styles, animating) = sex_html::styles_at(&doc.dom, &sheet_refs, self.view.0, self.view.1, sex_pdx::get_ticks(), &mut self.timeline);
        self.animating = animating;
        self.hover_css = sheet_refs.iter().any(|s| s.contains(":hover"))
            || doc.dom.descendants(sex_html::dom::Dom::ROOT).into_iter().any(|i| doc.dom.tag(i) == Some("style") && doc.dom.text_content(i).contains(":hover"));
        self.page = sex_html::layout::layout_in(&doc.dom, &styles, self.view.0, self.view.1, &self.fonts);
        sex_web::svg::draw_inline(&self.page, &doc.dom, &styles, &mut self.fonts);
        doc.set_boxes(&self.page.boxes);
        doc.set_layers(&self.page.layers);
        doc.set_pointer_styles(&styles);
        self.pictures.scan = true;
        if self.in_frame.is_none() { self.frames_check = true; }
        self.scroll = self.scroll.min(self.max_scroll());
        if self.focus.map_or(false, |f| f >= self.page.links.len()) { self.focus = None; }
        if self.in_frame.is_none() { self.laid_zoom = sex_html::style::zoom(); if self.find.is_some() { self.refind(); } }
        // Ask for the next tick soon: the change may have started timers.
        if (matches!(self.doc, Doc::Scripted(_)) || self.pictures.watch_scroll.is_some()) && self.timer.is_none() {
            self.timer = Some(sex_pdx::get_ticks());
        }
        self.next_frame();
    }

    // Transport can wake the browser every two milliseconds. Sample CSS at its own
    // deadline, leaving CPU for input and network when a full layout is costly.
    fn animation_due(&self) -> u64 {
        self.layout_pacing.at.saturating_add(ANIMATION_FRAME_MS.max(self.layout_pacing.ms.saturating_mul(2)))
    }

    /// Schedule the next CSS animation sample.
    fn next_frame(&mut self) {
        if self.animating {
            let frame = self.animation_due();
            self.timer = Some(self.timer.map_or(frame, |t| t.min(frame)));
        }
    }

    /// Runs due timers and animation frames.
    #[inline(never)]
    fn tick(&mut self) {
        self.in_tick = true;
        self.tick_inner();
        self.in_tick = false;
    }

    fn tick_inner(&mut self) {
        self.ws_asks();
        self.serve_imports();
        self.serve_fetches();
        self.serve_pictures();
        self.serve_classic_scripts();
        self.sync_scroll();
        self.media_requests();
        let capture_next = self.capture_tick();
        let audio_next = self.webaudio_tick();
        let recorder_next = self.recorder_tick();
        let rtc_next = self.rtc_tick();
        let capture_next = [recorder_next, rtc_next].into_iter().flatten().fold(capture_next, |c, n| Some(c.map_or(n, |c| c.min(n))));
        let media_next = self.media_tick();
        let soonest = |a: Option<u64>, b: Option<u64>| match (a, b) { (Some(a), Some(b)) => Some(a.min(b)), (a, b) => a.or(b) };
        let media_next = soonest(soonest(media_next, capture_next), audio_next);
        let media_next = soonest(media_next, self.watch_network_tick());
        let (moved, pictures_next) = self.fonts.step_pictures(sex_pdx::get_ticks());
        if moved && !self.animating { self.draw(); }
        if moved && self.fonts.frames_shown <= 8 { web_record!("[web.picture.frames] n={}", self.fonts.frames_shown); }
        if self.animating && sex_pdx::get_ticks() >= self.animation_due() {
            self.timer = None;
            self.relayout();
            self.draw();
        }
        if self.doc.script().is_some() {
            // The page's timers run with the window still served (`serve_bar`). Both the
            // script and the bar reach the browser through this one pointer, and touch
            // different parts of it: the bar never reads the document.
            let this: *mut Browser = self;
            let next = unsafe {
                let script = (*this).doc.script().expect("checked above");
                script.page_mut().stop = Some(script_stop);
                SERVING_LOADED.store(true, core::sync::atomic::Ordering::Relaxed);
                SERVING.store(this, core::sync::atomic::Ordering::Relaxed);
                let next = script.dispatch("tick");
                SERVING.store(core::ptr::null_mut(), core::sync::atomic::Ordering::Relaxed);
                SERVING_LOADED.store(false, core::sync::atomic::Ordering::Relaxed);
                script.page_mut().stop = None;
                next
            };
            self.timer = match next { Ok(ms) if ms >= 0 => Some(sex_pdx::get_ticks() + ms as u64), _ => None };
            self.next_frame();
            if let Err(sex_js::Error::Trapped(why)) = next { web_record!("[web.script] trapped={}", why); self.doc = Doc::Plain(Document::new(sex_html::dom::Dom::new(), "", self.view, clock)); }
            self.after_script(true);
        } else {
            self.timer = None;
            self.next_frame();
        }
        // A request carried out during this tick (from a media event handler, or the
        // tick's own script) is played from the next pass.
        let asked = core::mem::take(&mut self.media_asked);
        let waiting = self.media.iter().any(|m| m.state == media::State::Waiting);
        // Downloads still coming (media or script fetches) are polled every couple of milliseconds.
        let loading = self.media_loads.iter().any(|l| !l.idle || l.body.borrow().want.is_some())
            || !self.fetch_going.is_empty() || !self.fetch_waiting.is_empty()
            || !self.pictures.going.is_empty() || !self.pictures.waiting.is_empty();
        PACE_WHY.store((self.media_loads.iter().filter(|l| !l.idle || l.body.borrow().want.is_some()).count().min(15) as u32) << 24
            | (self.fetch_going.len().min(15) as u32) << 20 | (self.fetch_waiting.len().min(15) as u32) << 16
            | (self.pictures.going.len().min(15) as u32) << 12 | (self.pictures.waiting.len().min(255) as u32) << 4
            | (waiting as u32) | (asked as u32) << 1, core::sync::atomic::Ordering::Relaxed);
        if let Some(ms) = if waiting || asked { Some(0) } else if loading { Some(media_next.map_or(2, |n| n.min(2))) } else { media_next } {
            let due = sex_pdx::get_ticks() + ms;
            self.timer = Some(self.timer.map_or(due, |t| t.min(due)));
        }
        // Animated GIF and WebP pictures.
        if let Some(due) = pictures_next { self.timer = Some(self.timer.map_or(due, |t| t.min(due))); }
    }

    /// Takes the page's `getUserMedia` calls and which devices its tracks still use.
    fn capture_requests(&mut self) {
        let framed = self.in_frame.is_some();
        let doc = self.doc.get();
        let owner = doc.owner();
        let asks = core::mem::take(&mut doc.capture_asks);
        let uses = doc.capture_use.take();
        let screen = doc.screen_use.take();
        if let Some((a, v)) = uses { self.capture.uses(owner, a, v); }
        if let Some(on) = screen { self.capture.uses_screen(owner, on); }
        if asks.is_empty() && uses.is_none() && screen.is_none() { return; }
        let shown = self.capture.take(owner, asks, framed);
        if let Some(card) = self.capture.prompt().filter(|_| shown) {
            let (r, b) = sex_web::permission_rects(&card, self.surface.w, self.show_bookmarks_bar);
            let at = |i: usize| b.get(i).map_or((0, 0), |r| (r[0] + r[2] / 2, r[1] + r[3] / 2));
            sex_pdx::serial_record!("[web.capture.card] x={} y={} w={} h={} allow={},{} block={},{}", r[0], r[1], r[2], r[3], at(0).0, at(0).1, at(1).0, at(1).1);
        }
        self.timer = Some(sex_pdx::get_ticks());
        if shown || uses.is_some() { self.full_redraw = true; self.frame_dirty = true; }
    }

    /// Answers the page, shows the camera in its stream elements, and keeps the
    /// microphone flowing. Returns how soon to come back.
    #[inline(never)]
    fn capture_tick(&mut self) -> Option<u64> {
        let ((fresh, fresh_screen), card, next) = self.capture.tick(sex_pdx::get_ticks());
        if card { self.frame_dirty = true; }
        let owner = self.doc.get().owner();
        let answers: Vec<String> = self.capture.answers.drain(..).filter(|(o, _)| *o == owner).map(|(_, t)| t).collect();
        if !answers.is_empty() {
            if let Some(script) = self.doc.script() {
                for a in &answers {
                    if let Err(sex_js::Error::Trapped(why)) = script.dispatch(a) { sex_pdx::serial_record!("[web.script] trapped={}", why); break; }
                }
                self.after_script(true);
            }
        }
        // Elements that stopped showing the camera drop its picture.
        let mut relayout = false;
        for m in self.media.iter_mut() {
            if core::mem::take(&mut m.blank) && m.live.is_none() {
                m.size = (0, 0);
                let name = m.picture_name();
                self.fonts.images.retain(|(s, _)| *s != name);
                relayout = true;
            }
        }
        let mut changed: Vec<String> = Vec::new();
        // Each stream element shows its own source: the camera or the shared screen.
        if (fresh || fresh_screen) && self.capture.owner() == owner {
            let camera = self.capture.picture.clone().filter(|_| fresh).map(|p| (p, self.capture.seq));
            let screen = self.capture.screen_picture.clone().filter(|_| fresh_screen).map(|p| (p, self.capture.screen_seq));
            for m in self.media.iter_mut() {
                if m.live_src != "video" && m.live_src != "screen" { continue; }
                let Some((pic, seq)) = (if m.live_screen { screen.as_ref() } else { camera.as_ref() }) else { continue };
                if m.live_step(&mut self.fonts, pic, *seq) { changed.push(m.picture_name()); }
                relayout |= core::mem::take(&mut m.resized);
            }
        }
        if !changed.is_empty() { self.doc.get().pictures = self.fonts.images.clone(); }
        if relayout {
            self.relayout();
            self.draw();
        } else if !changed.is_empty() {
            let (px, pw) = self.pane();
            let pixels = &mut self.window.pixels()[..self.surface.pixels];
            if !self.full_redraw && !self.fullscreen_active && self.in_frame.is_none() && !self.surface.empty() && sex_web::repaint_pictures(&self.page, &mut self.fonts, pixels, self.surface.w, self.surface.h, self.scroll, px, pw, &changed) {
                { FRAMES_SHOWN.fetch_add(1, core::sync::atomic::Ordering::Relaxed); } self.window.show_pixels(self.surface.w as usize, self.surface.h as usize);
            } else {
                self.draw();
            }
        }
        if !changed.is_empty() || !answers.is_empty() { self.media_asked |= !answers.is_empty(); }
        next
    }

    /// Runs the pages' Web Audio graphs and tells the shown page what ended.
    #[inline(never)]
    fn webaudio_tick(&mut self) -> Option<u64> {
        let media = self.media.iter().any(|m| m.sounding());
        let (next, want) = self.webaudio.tick(sex_pdx::get_ticks(), media);
        if want {
            // Web Audio has sound and no element plays: it takes the ring.
            for m in self.media.iter_mut() { m.hush(); }
            self.webaudio.take_ring();
        }
        let owner = self.doc.get().owner();
        let events = self.webaudio.events(owner);
        if !events.is_empty() {
            if let Some(script) = self.doc.script() {
                for e in &events {
                    if let Err(sex_js::Error::Trapped(why)) = script.dispatch(e) { sex_pdx::serial_record!("[web.script] trapped={}", why); break; }
                }
                self.after_script(true);
            }
        }
        next
    }

    /// Takes the page's MediaRecorder calls, records what is due, and hands the page its
    /// pieces. Returns how soon to come back.
    #[inline(never)]
    fn recorder_tick(&mut self) -> Option<u64> {
        let owner = self.doc.get().owner();
        let asks = core::mem::take(&mut self.doc.get().recorders.asks);
        if asks.is_empty() && !self.recorders.active() { return None; }
        let now = sex_pdx::get_ticks();
        let mut out = Vec::new();
        self.recorders.take(owner, asks, now, &mut out);
        let held = self.capture.owner() == owner;
        let src = recorder::Sources {
            owner,
            camera: self.capture.picture.as_deref().filter(|_| held).map(|p| (p, self.capture.seq)),
            mic: held.then_some(self.capture.heard_now.as_slice()),
            fonts: &self.fonts,
        };
        let next = self.recorders.tick(now, &src, &mut out);
        if out.is_empty() { return next; }
        let mut said: Vec<String> = Vec::new();
        for o in out {
            match o {
                recorder::Out::Piece(o, id, bytes) if o == owner => {
                    let n = bytes.len();
                    let doc = self.doc.get();
                    if doc.recorders.give(id, bytes) { said.push(alloc::format!("recorder\t{id}\tdata\t{n}")); } else {
                        sex_pdx::serial_record!("[web.recorder.overflow] id={}", id);
                        doc.recorders.ended(id);
                        said.push(alloc::format!("recorder\t{id}\terror\tUnknownError"));
                    }
                }
                recorder::Out::Event(o, text) if o == owner => {
                    if text.ends_with("\tstop") { if let Some(id) = text.split('\t').nth(1).and_then(|i| i.parse().ok()) { self.doc.get().recorders.ended(id); } }
                    said.push(text);
                }
                _ => {}
            }
        }
        if let Some(script) = self.doc.script() {
            for a in &said {
                if let Err(sex_js::Error::Trapped(why)) = script.dispatch(a) { sex_pdx::serial_record!("[web.script] trapped={}", why); break; }
            }
            self.after_script(true);
        }
        Some(next.map_or(0, |n| n.min(10)))
    }

    /// Peer connections: sockets, the camera and microphone to the senders, and remote
    /// pictures into the stream elements that show them. Returns how soon to come back.
    #[inline(never)]
    fn rtc_tick(&mut self) -> Option<u64> {
        let idle = self.rtc.idle();
        self.capture.keep_heard = !idle;
        if idle { self.capture.heard.clear(); }
        let camera = if self.capture.seq != self.rtc_camera_seq { self.rtc_camera_seq = self.capture.seq; self.capture.picture.clone() } else { None };
        let screen = if self.capture.screen_seq != self.rtc_screen_seq { self.rtc_screen_seq = self.capture.screen_seq; self.capture.screen_picture.clone() } else { None };
        let mic = core::mem::take(&mut self.capture.heard);
        self.rtc.audible = self.media.iter().filter(|m| !m.live_sound.is_empty() && !m.muted && m.want_play).map(|m| m.live_sound.clone()).collect();
        let (events, next) = self.rtc.tick(&mut self.window, camera.as_ref(), screen.as_ref(), &mic);
        let owner = self.doc.get().owner();
        let mine: Vec<String> = events.into_iter().filter(|(o, _)| *o == owner).map(|(_, t)| t).collect();
        if !mine.is_empty() {
            if let Some(script) = self.doc.script() {
                for e in &mine {
                    if let Err(sex_js::Error::Trapped(why)) = script.dispatch(e) { sex_pdx::serial_record!("[web.script] trapped={}", why); break; }
                }
                self.after_script(true);
            }
        }
        // Remote pictures into the elements showing them.
        let mut changed: Vec<String> = Vec::new();
        let mut relayout = false;
        for m in self.media.iter_mut() {
            if m.live.is_none() || !m.live_src.starts_with("rtc:") { continue; }
            if let Some((pic, seq)) = self.rtc.picture(&m.live_src) {
                if m.live_step(&mut self.fonts, &pic, seq) { changed.push(m.picture_name()); }
                relayout |= core::mem::take(&mut m.resized);
            }
        }
        if !changed.is_empty() {
            self.doc.get().pictures = self.fonts.images.clone();
            if relayout {
                self.relayout();
                self.draw();
            } else {
                let (px, pw) = self.pane();
                let pixels = &mut self.window.pixels()[..self.surface.pixels];
                if !self.full_redraw && !self.fullscreen_active && self.in_frame.is_none() && !self.surface.empty() && sex_web::repaint_pictures(&self.page, &mut self.fonts, pixels, self.surface.w, self.surface.h, self.scroll, px, pw, &changed) {
                    { FRAMES_SHOWN.fetch_add(1, core::sync::atomic::Ordering::Relaxed); } self.window.show_pixels(self.surface.w as usize, self.surface.h as usize);
                } else {
                    self.draw();
                }
            }
            self.media_asked = true;
        }
        if !mine.is_empty() { self.media_asked = true; }
        next
    }

    /// The person answered the browser's question card (None: Escape).
    fn capture_answered(&mut self, button: Option<usize>) {
        self.capture.answered(button);
        self.capture.save(&mut self.window);
        self.timer = Some(sex_pdx::get_ticks());
        self.draw();
    }

    /// Finds the page's video and audio elements and shows their posters.
    #[inline(never)]
    fn media_scan(&mut self) {
        let nodes = media::elements(&self.doc.get().dom);
        for node in nodes {
            if self.media.iter().any(|m| m.node == node) { continue; }
            let m = media::Media::new(&self.doc.get().dom, node);
            let poster = if m.audio { None } else { self.doc.get().dom.attr(node, "poster").map(String::from) };
            if let Some(poster) = poster.filter(|p| !p.trim().is_empty()) {
                self.next_kind = Some(sex_shields::Kind::Image);
                let (status, body) = self.load_get(poster.trim());
                if (200..300).contains(&status) {
                    if let Some(img) = sex_web::decode_image(&body, media::MAX_W, media::MAX_H) { media::Media::poster(&mut self.fonts, &m.picture_name(), img); }
                }
            }
            self.media.push(m);
        }
        if self.media.iter().any(|m| m.state == media::State::Waiting) { self.timer = Some(sex_pdx::get_ticks()); }
    }

    /// Takes the page's requests to its video and audio elements.
    fn media_requests(&mut self) {
        let asked = core::mem::take(&mut self.doc.get().media);
        let appends = core::mem::take(&mut self.doc.get().media_bytes);
        if asked.is_empty() && appends.is_empty() { return; }
        for (node, verb, arg) in asked {
            if matches!(verb.as_str(), "fullscreen-enter" | "fullscreen-exit") {
                if let Ok(id) = arg.parse::<u32>() {
                    if id != 0 {
                        let video = fullscreen::Video { owner: self.doc.get_ref().owner(), node };
                        self.request_video_fullscreen(video, verb == "fullscreen-enter", id);
                    }
                }
                continue;
            }
            let dom = &self.doc.get().dom;
            let i = match self.media.iter().position(|m| m.node == node) {
                Some(i) => i,
                None => { self.media.push(media::Media::new(dom, node)); self.media.len() - 1 }
            };
            if verb == "play" { self.hush_media(i); }
            let dom = &self.doc.get().dom;
            self.media[i].request(dom, &verb, &arg);
        }
        for (node, index, bytes) in appends {
            let Some(m) = self.media.iter_mut().find(|m| m.node == node) else { continue };
            // A Blob's bytes ("blob" came first): played as a file.
            if index == sex_js::document::MEDIA_FILE {
                sex_pdx::serial_record!("[web.media.blob] node={} bytes={}", node, bytes.len());
                if m.state == media::State::Loading && m.src == "blob" { m.resized |= m.open(bytes); }
                continue;
            }
            let Some(mse) = m.mse.as_mut() else { continue };
            mse.append(node, index as usize, &bytes);
        }
        self.media_asked = true;
        self.timer = Some(sex_pdx::get_ticks());
    }

    /// Loads, plays and shows the page's media; tells the page what happened. Returns
    /// how soon to come back.
    #[inline(never)]
    fn media_tick(&mut self) -> Option<u64> {
        if self.media.is_empty() { return None; }
        let mut relayout = false;
        for i in 0..self.media.len() {
            if self.media[i].state != media::State::Waiting { continue; }
            let node = self.media[i].node;
            // A new source replaces one still coming.
            if let Some(k) = self.media_loads.iter().position(|l| l.node == node) { let mut old = self.media_loads.remove(k); old.ex.cancel(&mut self.window); }
            let src = self.media[i].src.clone();
            if let Some(mut relay) = self.media[i].relay.take() { relay.cancel(&mut self.window); }
            if src.starts_with("kaleidoscope-watch:") {
                let relay = if self.in_frame.is_none() { watch_playback::Relay::new(&mut self.window, &self.url, &src) } else { None };
                let m = &mut self.media[i];
                if let Some(relay) = relay {
                    m.relay = Some(relay);
                    m.state = media::State::Loading;
                    m.events.push("loadstart");
                } else { m.state = media::State::Failed; m.events.push("error"); }
                continue;
            }
            let begun = sex_pdx::get_ticks();
            let ask = sex_js::FetchAsk { url: src.clone(), ..Default::default() };
            match self.local(&ask) {
                // Built-in pages and files are here at once.
                Ok(r) => {
                    web_record!("[web.media.load] node={} status={} bytes={} ticks={} src={}", node, r.status, r.body.len(), sex_pdx::get_ticks() - begun, src);
                    relayout |= self.media_loaded(i, r.status, r.body);
                }
                Err(mut p) => {
                    p.max = MEDIA_MAX;
                    // An element's load, not a script's: no CORS, and the site's cookies go.
                    p.script = None;
                    p.kind = Some(sex_shields::Kind::Media);
                    match self.send(&mut p, false) {
                        Ok(ex) => {
                            self.media[i].state = media::State::Loading;
                            self.media[i].events.push("loadstart");
                            self.media_loads.push(MediaLoad { node, p, ex, body: sex_media::Growing::shared(), streaming: false, retry_at_end: false, opened: false, from: None, idle: false });
                        }
                        // Every flow is busy: try again on a later tick.
                        Err(e) if e == BUSY => {}
                        Err(_) => { self.media[i].state = media::State::Failed; self.media[i].events.push("error"); }
                    }
                }
            }
        }
        relayout |= self.media_downloads();
        let mut next: Option<u64> = None;
        for i in 0..self.media.len() {
            let Some(relay) = self.media[i].relay.as_mut() else { continue };
            match relay.poll(&mut self.window) {
                Ok(Some((decoder, sound))) => {
                    if self.media[i].want_play { self.hush_media(i); }
                    relayout |= self.media[i].start(decoder, sound);
                }
                Ok(None) => {}
                Err(message) => {
                    let m = &mut self.media[i];
                    if let Some(mut r) = m.relay.take() { r.cancel(&mut self.window); }
                    m.player = None;
                    m.state = media::State::Failed;
                    m.events.push("error");
                    sex_pdx::serial_record!("[web.watch.error] {}",message);
                    self.loading_status("This video could not be played.");
                }
            }
            if self.media[i].relay.is_some() { next = Some(10); }
        }
        let mut changed: Vec<String> = Vec::new();
        for m in self.media.iter_mut() {
            let (drew, wait) = m.step(&mut self.fonts);
            if drew { changed.push(m.picture_name()); }
            if let Some(w) = wait { next = Some(next.map_or(w, |n| n.min(w))); }
            relayout |= core::mem::take(&mut m.resized);
            // A MediaSource still filling: look again soon.
            if (m.player.is_none() || m.pending.is_some()) && m.mse.is_some() && m.state != media::State::Failed { next = Some(next.map_or(10, |n| n.min(10))); }
        }
        if relayout {
            self.relayout();
            self.draw();
        } else if !changed.is_empty() {
            let (px, pw) = self.pane();
            let pixels = &mut self.window.pixels()[..self.surface.pixels];
            if !self.full_redraw && !self.fullscreen_active && self.in_frame.is_none() && !self.surface.empty() && sex_web::repaint_pictures(&self.page, &mut self.fonts, pixels, self.surface.w, self.surface.h, self.scroll, px, pw, &changed) {
                { FRAMES_SHOWN.fetch_add(1, core::sync::atomic::Ordering::Relaxed); } self.window.show_pixels(self.surface.w as usize, self.surface.h as usize);
            } else {
                self.draw();
            }
        }
        // Tell the page, which may answer by changing it.
        let mut reports: Vec<String> = Vec::new();
        for m in self.media.iter_mut() {
            if let Some(mse) = m.mse.as_mut() { reports.append(&mut mse.replies); }
            if let Some(r) = m.report() { reports.push(r); }
        }
        if !reports.is_empty() {
            if let Some(script) = self.doc.script() {
                for r in &reports {
                    if let Err(sex_js::Error::Trapped(why)) = script.dispatch(r) { web_record!("[web.script] trapped={}", why); break; }
                }
                self.after_script(true);
            }
        }
        next
    }

    /// Element `i` is about to play: every other one gives up the sound ring first,
    /// since a program has one.
    fn hush_media(&mut self, i: usize) {
        self.webaudio.release();
        for (j, m) in self.media.iter_mut().enumerate() {
            if j != i { m.hush(); }
        }
    }

    /// K plays or pauses the page's first video or audio, J and L go back and forward
    /// 5 s. True if there was one.
    fn media_key(&mut self, code: u8) -> bool {
        let selected = self.fullscreen_video.filter(|_| self.fullscreen_active);
        let Some(i) = self.media.iter().position(|m| m.state == media::State::Ready
            && selected.is_none_or(|video| video.node == m.node)) else { return false };
        if code == 0x25 && self.media[i].stopped() { self.hush_media(i); }
        let dom = &self.doc.get().dom;
        let m = &mut self.media[i];
        match code {
            0x25 => m.toggle(dom),
            0x24 => m.seek_by(dom, -5000),
            0x26 => m.seek_by(dom, 5000),
            _ => return false,
        }
        web_record!("[web.media.key] code={} node={}", code, m.node);
        self.timer = Some(sex_pdx::get_ticks());
        true
    }

    /// Loads the modules that `import()` calls wait for (and what those import), then
    /// lets the imports go on. A module that can't be loaded is empty, so its import fails.
    #[inline(never)]
    fn serve_imports(&mut self) {
        for _ in 0..MAX_MODULES {
            let Doc::Scripted(s) = &mut self.doc else { return };
            let wanted = s.modules_wanted();
            if wanted.is_empty() { return; }
            for url in wanted {
                let full = matches!(&self.doc, Doc::Scripted(s) if s.page().modules.len() >= MAX_MODULES);
                self.next_kind = Some(sex_shields::Kind::Script);
                let body = if url.starts_with("http") && !full { self.fetch_up_to(&url, SCRIPT_MAX).ok().map(|(_, b)| text_of(&self.buf[b])) } else { None };
                self.buf = Vec::new();
                web_record!("[web.module] import=1 ok={} bytes={} url={}", body.is_some() as u8, body.as_ref().map_or(0, |b| b.len()), url);
                let Doc::Scripted(s) = &mut self.doc else { return };
                s.page_mut().modules.insert(url.clone(), body.unwrap_or_else(|| sex_js::document::failed_module(&url)));
            }
            let Doc::Scripted(s) = &mut self.doc else { return };
            if let Err(sex_js::Error::Trapped(why)) = s.modules_ready() {
                web_record!("[web.script] trapped={}", why);
                self.doc = Doc::Plain(Document::new(sex_html::dom::Dom::new(), "", self.view, clock));
                return;
            }
        }
    }

    /// Loads connected classic script elements as private browser resources.
    /// Source never enters fetch response storage or a page's global eval hook.
    #[inline(never)]
    fn serve_classic_scripts(&mut self) {
        // A dynamic script can need the same DNS slot as a pending media POST.
        // Queue it on the normal tick-driven transport so both can advance.
        if self.fetch_going.iter().any(|(p, _)| p.classic.is_some()) || self.fetch_waiting.iter().any(|p| p.classic.is_some()) { return; }
        loop {
            let Some(script) = self.doc.script() else { return };
            if script.page().classic_scripts.is_empty() { return; }
            let ask = script.page_mut().classic_scripts.remove(0);
            if !self.doc.get().classic_script_current(&ask) { continue; }
            let base = self.url.clone();
            let Some(abs) = sex_html::url::resolve(&base, &ask.url) else { continue };
            let loaded = if abs.starts_with("http") {
                let origin = ask.cors.then(|| sex_fetch::Url::parse(&base).map(|u| u.origin()).unwrap_or_else(|_| String::from("null")));
                let mut p = Pending::new(0, "GET", &abs, &[], &[], SCRIPT_MAX, origin.as_deref());
                p.secure_only = sex_fetch::Url::parse(&base).is_ok_and(|u| u.secure);
                p.kind = Some(sex_shields::Kind::Script);
                p.classic = Some(ask);
                self.fetch_waiting.push(p);
                return;
            } else {
                let req = sex_js::FetchAsk { url: abs.clone(), ..Default::default() };
                self.local(&req).ok().filter(|r| (200..300).contains(&r.status))
            };
            self.finish_classic(&ask, loaded);
            if !self.doc.get().classic_script_owner(&ask) { return; }
        }
    }

    fn finish_classic(&mut self, ask: &sex_js::ClassicScript, loaded: Option<Loaded>) {
        if !self.doc.get().classic_script_current(ask) { return; }
        let base = self.url.clone();
        let abs = sex_html::url::resolve(&base, &ask.url).unwrap_or_else(|| ask.url.clone());
        let loaded = loaded.filter(|r| (200..300).contains(&r.status) &&
            (!abs.starts_with("http") || sex_fetch::script::allowed(&base, &r.url, &r.headers, ask.cors)));
        let ok = loaded.is_some();
        web_record!("[web.script.source] node={} ok={} url={}", ask.node, ok as u8, abs);
        let Some(script) = self.doc.script() else { return };
        if let Some(r) = loaded {
            let _ = script.dispatch(&alloc::format!("script\t{}", ask.node));
            let muted = !ask.cors && sex_fetch::Url::parse(&r.url).is_ok_and(|to| {
                sex_fetch::Url::parse(&base).map_or(true, |from| from.origin() != to.origin())
            });
            let result = script.eval_resource(&script_text(r.body), &r.url, muted);
            let _ = script.dispatch("script\t");
            if let Err(sex_js::Error::Trapped(why)) = result { web_record!("[web.script] trapped={}", why); return; }
        }
        let _ = script.dispatch(&alloc::format!("scriptend\t{}\t{}", ask.node, ok as u8));
        self.after_script(true);
    }

    fn answer_pending(&mut self, p: &Pending, result: Loaded) -> bool {
        if let Some(ask) = &p.classic {
            self.finish_classic(ask, Some(result));
            return true;
        }
        self.answer(&p.id, &p.method, &p.asked, p.since, result)
    }

    /// Publish a final, readable chunked response as its bytes arrive. Encoded
    /// bodies keep their existing decompressor and redirects stay in landed().
    fn start_fetch_stream(&mut self, index: usize) {
        let (p, exchange) = &self.fetch_going[index];
        if !p.allow_stream || p.preflight || exchange.chunked_body().is_none() { return; }
        let Some(head) = exchange.head() else { return };
        // A redirect may still lead to a streamable response on the next hop.
        if head.is_redirect() { return; }
        // Inspect these headers once, even when the response needs whole-body decoding.
        self.fetch_going[index].0.allow_stream = false;
        let p = &self.fetch_going[index].0;
        if !(200..300).contains(&head.status)
            || head.all("content-encoding").flat_map(|v| v.split(','))
                .any(|v| !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("identity")) { return; }
        let Ok(target) = sex_fetch::Url::parse(&p.url) else { return };
        let cross = p.script.as_deref().filter(|o| *o != target.origin());
        if cross.is_some_and(|o| !cors_origin_allowed(&head, o, p.credentials)) { return; }
        let kind = p.kind.unwrap_or(sex_shields::Kind::Xhr);
        if (cross.is_none() || p.credentials) && cookie_ok(&self.shields, &self.top_url(kind), &target, kind) {
            for cookie in head.all("set-cookie") { self.jar.borrow_mut().store(&target, cookie, wall()); }
        }
        let Doc::Scripted(script) = &mut self.doc else { return };
        script.page_mut().keep_head(p.id, &p.url, &head.lines(true));
        let result = script.dispatch(&alloc::format!("fetchstart\t{}\t{}", p.id, head.status));
        sex_pdx::serial_record!("[web.fetch.stream] id={} stage=head status={} type={} ticks={}", p.id, head.status,
            head.get("content-type").unwrap_or(""), sex_pdx::get_ticks() - p.since);
        self.fetch_going[index].0.stream = Some(FetchStream { chunks: Default::default(), bytes: 0 });
        if let Err(sex_js::Error::Trapped(why)) = result { sex_pdx::serial_record!("[web.script] trapped={}", why); }
    }

    /// True when the transport has completed or failed and can be removed.
    fn deliver_fetch_stream(&mut self, index: usize, step: Result<bool, net::Error>) -> bool {
        let (p, exchange) = &mut self.fetch_going[index];
        let stream = p.stream.as_mut().expect("started response");
        let mut bytes = Vec::new();
        let result = exchange.chunked_body().ok_or(sex_fetch::Error::Malformed).and_then(|raw| {
            stream.chunks.visit(raw, |data| {
                if data.len() > p.max.saturating_sub(stream.bytes) { return Err(sex_fetch::Error::TooLarge); }
                bytes.try_reserve(data.len()).map_err(|_| sex_fetch::Error::TooLarge)?;
                bytes.extend_from_slice(data);
                stream.bytes += data.len();
                Ok(())
            })
        });
        let end = match (step, result) {
            (Err(_), _) | (_, Err(_)) | (Ok(true), Ok(None)) => -1,
            (_, Ok(Some(_))) => 1,
            _ => 0,
        };
        if end < 0 { exchange.cancel(&mut self.window); bytes.clear(); }
        if end != 0 || !bytes.is_empty() {
            let n = bytes.len();
            if let Doc::Scripted(script) = &mut self.doc {
                if n != 0 { script.page_mut().keep_body(p.id, 200, bytes); }
                let _ = script.dispatch(&alloc::format!("fetchchunk\t{}\t{}\t{}", p.id, end, n));
            }
            if end != 0 || stream.bytes == n {
                sex_pdx::serial_record!("[web.fetch.stream] id={} stage=body bytes={} end={} ticks={}",
                    p.id, stream.bytes, end, sex_pdx::get_ticks() - p.since);
            }
        }
        end != 0
    }

    /// Loads what the page's scripts asked `fetch` and XHR for, and tells each script.
    /// Active requests stay on `Browser` (`fetch_waiting`/`fetch_going`) and are polled
    /// incrementally per tick within `FETCH_BUDGET_MS`, so `media_tick()`, audio, and
    /// MSE `updateend` never starve while network fetches are in flight.
    #[inline(never)]
    fn serve_fetches(&mut self) {
        let budget = sex_pdx::get_ticks() + FETCH_BUDGET_MS;
        loop {
            let (asked, aborts) = match &mut self.doc {
                Doc::Scripted(s) => {
                    let page = s.page_mut();
                    (core::mem::take(&mut page.fetches), core::mem::take(&mut page.fetch_aborts))
                }
                _ => { self.cancel_fetches(); return; }
            };
            for id in &aborts {
                if let Some(i) = self.fetch_waiting.iter().position(|p| p.classic.is_none() && p.id == *id) {
                    let p = self.fetch_waiting.remove(i);
                    sex_pdx::serial_record!("[web.fetch.abort] id={} phase=queued ticks={}", p.id, sex_pdx::get_ticks() - p.since);
                }
                if let Some(i) = self.fetch_going.iter().position(|(p, _)| p.classic.is_none() && p.id == *id) {
                    let (p, mut exchange) = self.fetch_going.remove(i);
                    sex_pdx::serial_record!("[web.fetch.abort] id={} phase={} received={} queue_ms={} active_ms={}",
                        p.id, exchange.phase(), exchange.received(), p.begun.saturating_sub(p.since), sex_pdx::get_ticks() - p.begun);
                    exchange.cancel(&mut self.window);
                }
            }
            for ask in asked {
                if aborts.contains(&ask.id) {
                    sex_pdx::serial_record!("[web.fetch.abort] id={} phase=before-start", ask.id);
                    continue;
                }
                match self.local(&ask) {
                    Ok(r) => { if !self.answer(&ask.id, &ask.method, &ask.url, sex_pdx::get_ticks(), r) { self.cancel_fetches(); return; } }
                    Err(p) => self.fetch_waiting.push(p),
                }
            }
            // Start what fits; one the service has no flow for waits for a later tick.
            while self.fetch_going.len() < PARALLEL && !self.fetch_waiting.is_empty() {
                let mut p = self.fetch_waiting.remove(0);
                match self.send(&mut p, false) {
                    Ok(ex) => self.fetch_going.push((p, ex)),
                    Err(BUSY) => { self.fetch_waiting.insert(0, p); break; }
                    Err(why) => {
                        p.log_fetch_error("start", why, p.preflight, 0);
                        if !self.answer_pending(&p, failed(&p.url)) { self.cancel_fetches(); return; }
                    }
                }
            }
            if self.fetch_going.is_empty() { return; }
            let mut progressed = false;
            let mut i = 0;
            while i < self.fetch_going.len() {
                let step = self.fetch_going[i].1.poll(&mut self.window);
                if step == Ok(false) { self.start_fetch_stream(i); }
                if self.fetch_going[i].0.stream.is_some() {
                    progressed |= self.fetch_going[i].1.idle() == 0 || step != Ok(false);
                    if self.deliver_fetch_stream(i, step) { self.fetch_going.remove(i); } else { i += 1; }
                    if sex_pdx::get_ticks() >= budget { return; }
                    continue;
                }
                let exchange = &self.fetch_going[i].1;
                if let Ok(false) = step {
                    // Setup can advance and RECEIVE can return bytes before a
                    // reply is complete. Give every flow a turn, then use the
                    // remaining budget for another sweep if any flow advanced.
                    progressed |= exchange.idle() == 0;
                    i += 1;
                    continue;
                }
                progressed = true;
                let (mut p, ex) = self.fetch_going.remove(i);
                let received = ex.received();
                let preflight = p.preflight;
                let landed = match step {
                    Ok(_) => match ex.finish() {
                        Ok(r) => self.landed(&mut p, r).map(|result| result.map_err(|why| ("response", why))),
                        Err(e) => Some(Err(("decode", net::message(e)))),
                    },
                    Err(e) => Some(Err((ex.phase(), net::message(e)))),
                };
                match landed {
                    None => self.fetch_waiting.insert(0, p),
                    Some(r) => {
                        let r = r.unwrap_or_else(|(phase, why)| {
                            p.log_fetch_error(phase, why, preflight, received);
                            failed(&p.url)
                        });
                        if !self.answer_pending(&p, r) { self.cancel_fetches(); return; }
                    }
                }
                if sex_pdx::get_ticks() >= budget { return; }
            }
            if !progressed || sex_pdx::get_ticks() >= budget { return; }
        }
    }

    /// A whole body for media element `i`: open it, or fail it.
    fn media_loaded(&mut self, i: usize, status: u16, body: Vec<u8>) -> bool {
        if (200..300).contains(&status) && !body.is_empty() {
            if self.media[i].want_play { self.hush_media(i); }
            self.media[i].open(body)
        } else {
            self.media[i].state = media::State::Failed;
            self.media[i].events.push("error");
            false
        }
    }

    /// Takes in what the media downloads have brought, for a few milliseconds, and
    /// opens each element once enough of its source is here. True when a picture size
    /// became known (lay out again).
    #[inline(never)]
    fn media_downloads(&mut self) -> bool {
        let mut relayout = false;
        let begun = sex_pdx::get_ticks();
        let mut k = 0;
        while k < self.media_loads.len() {
            // An element gone, failed or given a new source no longer wants this one.
            let Some(i) = self.media.iter().position(|m| m.node == self.media_loads[k].node && matches!(m.state, media::State::Loading | media::State::Ready)) else {
                let mut gone = self.media_loads.remove(k); gone.ex.cancel(&mut self.window); continue;
            };
            let l = &mut self.media_loads[k];
            // A seek went where nothing is coming: ask for a piece from there.
            let want = core::mem::take(&mut l.body.borrow_mut().want);
            if let Some(at) = want.filter(|_| l.opened && l.body.borrow().ranges) {
                l.ex.cancel(&mut self.window);
                l.body.borrow_mut().begin(at, MEDIA_MAX);
                l.p.headers.retain(|(k, _)| !k.eq_ignore_ascii_case("range"));
                l.p.headers.push((String::from("Range"), alloc::format!("bytes={}-", at)));
                l.p.since = sex_pdx::get_ticks();
                web_record!("[web.media.range] node={} from={} url={}", l.node, at, l.p.url);
                let mut p = core::mem::replace(&mut l.p, Pending::new(0, "", "", &[], &[], 0, None));
                let sent = self.send(&mut p, false);
                let l = &mut self.media_loads[k];
                l.p = p;
                match sent {
                    Ok(ex) => { (l.ex, l.streaming, l.from, l.idle) = (ex, false, Some(at), false); }
                    // No flow now: ask again on a later tick.
                    Err(_) => { l.body.borrow_mut().want = Some(at); l.idle = true; }
                }
            }
            let l = &mut self.media_loads[k];
            if l.idle { k += 1; continue; }
            // Read while bytes keep coming, within the budget.
            let polled = loop {
                match l.ex.poll(&mut self.window) {
                    Err(e) => break Err(e),
                    Ok(true) => break Ok(true),
                    Ok(false) if l.ex.idle() > 0 || sex_pdx::get_ticks() - begun >= MEDIA_LOAD_BUDGET_MS => break Ok(false),
                    Ok(false) => {}
                }
            };
            if !l.streaming {
                if let Some(head) = l.ex.head() {
                    // A piece must start where it was asked for; else this server does
                    // not do pieces after all, and the stream ends where it got.
                    let piece = head.get("content-range").and_then(sex_fetch::pieces::content_range);
                    if let Some(at) = l.from.filter(|at| head.status != 206 || piece.is_none_or(|p| p.0 != *at)) {
                        web_record!("[web.media.range.refused] node={} from={} status={}", l.node, at, head.status);
                        l.ex.cancel(&mut self.window);
                        let mut g = l.body.borrow_mut();
                        (g.ranges, g.done) = (false, true);
                        drop(g);
                        self.media_loads.remove(k);
                        continue;
                    }
                    if (200..300).contains(&head.status) {
                        let mut g = l.body.borrow_mut();
                        if let Some(total) = l.ex.stream(&mut g.bytes) {
                            if l.from.is_none() {
                                g.total = total;
                                g.ranges = total.is_some() && (head.status == 206 || head.get("accept-ranges").is_some_and(|v| v.trim().eq_ignore_ascii_case("bytes")));
                            }
                            l.streaming = true;
                            drop(g);
                            web_record!("[web.media.stream] node={} total={} url={}", l.node, total.map_or(-1, |t| t as i64), l.p.url);
                            if let Some(target) = sex_fetch::Url::parse(&l.p.url).ok().filter(|t| cookie_ok(&self.shields, &self.url, t, sex_shields::Kind::Media)) {
                                let mut jar = self.jar.borrow_mut();
                                for c in head.all("set-cookie") { jar.store(&target, c, wall()); }
                            }
                        }
                    }
                }
            }
            let l = &mut self.media_loads[k];
            if l.streaming {
                let ok = l.ex.stream(&mut l.body.borrow_mut().bytes).is_some();
                let done = matches!(polled, Ok(true)) || polled.is_err() || !ok;
                let have = l.body.borrow().bytes.len() as u64;
                if !l.opened { l.body.borrow_mut().want = None; }
                if done {
                    l.body.borrow_mut().done = true;
                    web_record!("[web.media.load] node={} status=200 bytes={} ticks={} streamed=1 ok={} shown={} src={}", l.node, have, sex_pdx::get_ticks() - l.p.since, (polled.is_ok() && ok) as u8, self.media[i].frames, l.p.url);
                }
                let opened = l.opened;
                let ready = done || have >= sex_media::AHEAD + 64 * 1024 || l.body.borrow().total.is_some_and(|t| have >= t);
                if !opened && ready && (!l.retry_at_end || done) {
                    let body = l.body.clone();
                    let last = done;
                    if self.media[i].want_play { self.hush_media(i); }
                    relayout |= self.media[i].open_growing(body, last);
                    let l = &mut self.media_loads[k];
                    if self.media[i].state == media::State::Ready {
                        l.opened = true;
                        web_record!("[web.media.early] node={} have={} done={}", l.node, have, done as u8);
                    } else if !last {
                        // Not enough at the front (an MP4 indexed at its end): wait for all.
                        l.retry_at_end = true;
                        self.media[i].state = media::State::Loading;
                    }
                }
                // A whole stream needs nothing more; one with gaps waits for a seek.
                let l = &mut self.media_loads[k];
                if done && (l.body.borrow().whole() || !l.body.borrow().ranges) { self.media_loads.remove(k); } else { l.idle = done; k += 1; }
                continue;
            }
            // Read whole: a redirect, an error page, or a body that must be decoded first.
            match polled {
                Ok(false) => { k += 1; }
                Err(e) => {
                    let l = self.media_loads.remove(k);
                    web_record!("[web.media.load] node={} status=0 bytes=0 ticks={} why={} src={}", l.node, sex_pdx::get_ticks() - l.p.since, core::str::from_utf8(net::message(e)).unwrap_or("?"), l.p.url);
                    self.media[i].state = media::State::Failed; self.media[i].events.push("error");
                }
                Ok(true) => {
                    let mut l = self.media_loads.remove(k);
                    let r = match l.ex.finish() { Ok(r) => r, Err(_) => { self.media[i].state = media::State::Failed; self.media[i].events.push("error"); continue; } };
                    match self.landed(&mut l.p, r) {
                        // A redirect: on to the next address.
                        None => match self.send(&mut l.p, false) {
                            Ok(ex) => { self.media_loads.insert(k, MediaLoad { ex, body: sex_media::Growing::shared(), streaming: false, retry_at_end: false, opened: false, from: None, idle: false, ..l }); k += 1; }
                            Err(_) => { self.media[i].state = media::State::Failed; self.media[i].events.push("error"); }
                        },
                        Some(Ok(done)) => {
                            web_record!("[web.media.load] node={} status={} bytes={} ticks={} streamed=0 src={}", l.node, done.status, done.body.len(), sex_pdx::get_ticks() - l.p.since, l.p.url);
                            self.media[i].state = media::State::Waiting;
                            relayout |= self.media_loaded(i, done.status, done.body);
                        }
                        Some(Err(_)) => { self.media[i].state = media::State::Failed; self.media[i].events.push("error"); }
                    }
                }
            }
        }
        relayout
    }

    /// A plain GET of a page's resource (a video, a poster): status and body. Like
    /// an element's load, it may come from another site without CORS, since the
    /// page's scripts never read the bytes.
    fn load_get(&mut self, url: &str) -> (u16, Vec<u8>) {
        let ask = sex_js::FetchAsk { url: String::from(url), ..Default::default() };
        match self.local(&ask) {
            Ok(r) => (r.status, r.body),
            Err(p) => match self.http("GET", &p.url, &[], &[], FETCH_MAX, None) { Ok(r) => (r.status, r.body), Err(_) => (0, Vec::new()) },
        }
    }

    fn clear_prefetch(&mut self) {
        self.prefetched.clear();
        let going = core::mem::take(&mut self.prefetch_going);
        self.cancel_all(going);
    }

    /// Lets go of every request still going, when the page that asked is gone.
    fn cancel_all(&mut self, going: Vec<(Pending, net::Exchange)>) { for (_, mut ex) in going { ex.cancel(&mut self.window); } }

    /// Loads the pictures scripts put into the page after it loaded, side by side, and
    /// tells the page which landed (their elements hear `load` or `error`). The page is
    /// laid out again with them on a later tick (see `after_script`).
    #[inline(never)]
    fn serve_pictures(&mut self) {
        if !self.url.starts_with("http") { return; }
        let doc = self.doc.get();
        // Each wanted with the size it is shown at, to decode it no bigger than that
        // (a page of full-size thumbnails would take hundreds of megabytes).
        // A script-created image can become a canvas source or a GPU texture. It has no layout box.
        let mut wanted: Vec<(String, Option<(usize, usize)>)> = core::mem::take(&mut doc.picture_asks).into_iter().map(|s| (s, None)).collect();
        if core::mem::take(&mut self.pictures.scan) {
            let dom = &doc.dom;
            for n in dom.descendants(sex_html::dom::Dom::ROOT) {
                if dom.tag(n) != Some("img") { continue; }
                let Some(src) = dom.attr(n, "src") else { continue };
                if src.is_empty() || self.pictures.asked.iter().any(|a| a == src) { continue; }
                let bounds = self.page.boxes.get(n).copied().flatten();
                if self.pictures.watch_scroll.is_some() && dom.attr(n, "loading") == Some("lazy")
                    && !watch_ui::thumbnail_near_view(bounds, self.scroll, self.view) { continue; }
                let fit = match bounds {
                    // Twice the box: a picture cropped to fill it (object-fit: cover) keeps its detail.
                    Some([_, _, w, h]) if w > 1 && h > 1 => ((w as usize * 2).clamp(64, self.view.0.max(64) as usize), (h as usize * 2).clamp(64, 2000)),
                    _ => LATE_PICTURE_FIT,
                };
                wanted.push((String::from(src), Some(fit)));
            }
        }
        let mut told: Vec<String> = Vec::new();
        let mut added = false;
        for (src, fit) in wanted {
            if src.is_empty() || self.pictures.asked.iter().any(|a| *a == src) { continue; }
            if self.pictures.asked.len() >= MAX_LATE_PICTURES { break; }
            self.pictures.asked.push(src.clone());
            // Loaded with the page: only the page needs telling.
            if let Some((_, img)) = self.fonts.images.iter().find(|(s, _)| *s == src) {
                told.push(alloc::format!("{src}\t1\t{}\t{}", img.width, img.height));
                continue;
            }
            if self.pictures.tried.iter().any(|t| *t == src) { told.push(alloc::format!("{src}\t0\t0\t0")); continue; }
            if src.trim().get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:")) {
                if let Some(body) = sex_web::data_image_bytes(&src) {
                    added |= self.picture_landed(&src, fit, &body, &mut told);
                } else {
                    told.push(alloc::format!("{src}\t0\t0\t0"));
                }
                continue;
            }
            match sex_html::url::resolve(&self.url, src.trim()).filter(|u| u.starts_with("http")) {
                Some(abs) => {
                    let mut p = Pending::new(0, "GET", &abs, &[], &[], SOURCE_MAX, None);
                    p.kind = Some(sex_shields::Kind::Image);
                    self.pictures.waiting.push((src, fit, p));
                }
                None => told.push(alloc::format!("{src}\t0\t0\t0")),
            }
        }
        let budget = sex_pdx::get_ticks() + FETCH_BUDGET_MS;
        // Kept replies first; the rest over the network, a few at a time.
        while self.pictures.going.len() < PICTURES_PARALLEL && !self.pictures.waiting.is_empty() {
            let (src, fit, mut p) = self.pictures.waiting.remove(0);
            if p.hops == 0 && self.caching() && !self.blocked_now(&p.asked, p.kind) {
                if let Some((final_url, _, _, body)) = self.http_cache.get(&mut self.window, &p.asked) {
                    self.allow_canvas_picture(&src, &p.asked, &final_url);
                    added |= self.picture_landed(&src, fit, &body, &mut told);
                    continue;
                }
            }
            match self.send(&mut p, false) {
                Ok(ex) => self.pictures.going.push((src, fit, p, ex)),
                Err(BUSY) => { self.pictures.waiting.insert(0, (src, fit, p)); break; }
                Err(_) => told.push(alloc::format!("{src}\t0\t0\t0")),
            }
        }
        let mut i = 0;
        while i < self.pictures.going.len() && sex_pdx::get_ticks() < budget {
            let step = self.pictures.going[i].3.poll(&mut self.window);
            if let Ok(false) = step { i += 1; continue; }
            let (src, fit, mut p, ex) = self.pictures.going.remove(i);
            let landed = match step {
                Ok(_) => match ex.finish() { Ok(r) => self.landed(&mut p, r), Err(_) => Some(Err(&b""[..])) },
                Err(_) => Some(Err(&b""[..])),
            };
            match landed {
                // Redirected: its next hop waits its turn.
                None => self.pictures.waiting.insert(0, (src, fit, p)),
                Some(Ok(l)) if (200..300).contains(&l.status) => {
                    if self.caching() && l.body.len() < p.max { self.http_cache.put(&mut self.window, &p.asked, &l.url, l.status, &l.headers, &l.body); }
                    if p.hops == 0 { self.allow_canvas_picture(&src, &p.asked, &l.url); }
                    added |= self.picture_landed(&src, fit, &l.body, &mut told);
                }
                Some(_) => told.push(alloc::format!("{src}\t0\t0\t0")),
            }
        }
        if added {
            sex_pdx::serial_record!("[web.pictures] count={} moving={}", self.fonts.images.len(), self.fonts.moving.len());
            self.doc.get().pictures = self.fonts.images.clone();
            if matches!(self.doc, Doc::Plain(_)) {
                self.relayout();
                self.draw();
            } else {
                // Let `after_script` coalesce image replies with DOM changes.
                self.layout_pacing.owed = true;
            }
        }
        if !told.is_empty() {
            sex_pdx::serial_record!("[web.pictures.late] told={} going={} waiting={} asked={} decoded={}", told.len(), self.pictures.going.len(), self.pictures.waiting.len(), self.pictures.asked.len(), added as u8);
            let msg = alloc::format!("pictures\n{}", told.join("\n"));
            if let Some(script) = self.doc.script() {
                if let Err(sex_js::Error::Trapped(why)) = script.dispatch(&msg) { sex_pdx::serial_record!("[web.script] trapped={}", why); }
            }
        }
    }

    fn allow_canvas_picture(&self, src: &str, requested: &str, final_url: &str) {
        if requested == final_url && origin_of(&self.url).is_some_and(|o| Some(o) == origin_of(final_url)) {
            self.canvases.allow_image(src);
        }
    }

    /// Decodes a picture that landed; true when it decoded.
    fn picture_landed(&mut self, src: &str, fit: Option<(usize, usize)>, body: &[u8], told: &mut Vec<String>) -> bool {
        let before = self.fonts.images.len();
        let fit = fit.unwrap_or_else(|| {
            let retained = self.fonts.images.iter().map(|(_, image)| image.pixels.len()).sum::<usize>();
            sex_web::script_picture_fit(body, retained).unwrap_or(LATE_PICTURE_FIT)
        });
        self.fonts.add_picture(src, body, fit.0, fit.1);
        match self.fonts.images.get(before) {
            Some((_, img)) => { told.push(alloc::format!("{src}\t1\t{}\t{}", img.width, img.height)); true }
            None => { told.push(alloc::format!("{src}\t0\t0\t0")); false }
        }
    }

    /// Cancels all queued and in-flight script fetches for the current page.
    pub(crate) fn cancel_fetches(&mut self) {
        self.fetch_waiting.clear();
        let going = core::mem::take(&mut self.fetch_going);
        self.cancel_all(going);
    }

    /// Tells the page one request's answer. False when the page's script fell over.
    fn answer(&mut self, id: &u32, method: &str, url: &str, since: u64, r: Loaded) -> bool {
        let n = r.body.len();
        web_record!("[web.fetch] id={} status={} bytes={} ticks={} method={} url={}", id, r.status, n, sex_pdx::get_ticks() - since, if method.is_empty() { "GET" } else { method }, url.split(['?', '#']).next().unwrap_or(""));
        let Doc::Scripted(s) = &mut self.doc else { return false };
        s.page_mut().keep_head(*id, &r.url, &r.headers);
        s.page_mut().keep_body(*id, r.status, r.body);
        if let Err(sex_js::Error::Trapped(why)) = s.dispatch(&alloc::format!("fetched\t{}\t{}\t{}", id, r.status, n)) {
            web_record!("[web.script] trapped={}", why);
            self.doc = Doc::Plain(Document::new(sex_html::dom::Dom::new(), "", self.view, clock));
            return false;
        }
        true
    }

    /// A script's request that needs no network, answered now (status 0 when it could
    /// not be loaded), or the network request to make. Pages fetch from where they came
    /// from: built in, a file (`@`), or the network.
    fn local(&mut self, ask: &sex_js::FetchAsk) -> Result<Loaded, Pending> {
        let url = ask.url.as_str();
        let base = String::from(sex_html::url::fragment(&self.url).0);
        let done = |status: u16, body: Vec<u8>| Loaded { url: String::from(url), status, headers: String::new(), body };
        if url.starts_with(extensions::SCHEME) {
            return Ok(match self.extension_file(url) { Some(body) => done(200, body), None => done(404, Vec::new()) });
        }
        if url.starts_with("about:") || (base.starts_with("about:") && !url.contains(':')) {
            let name = if url.starts_with("about:") { String::from(url) } else { alloc::format!("about:{}", url.trim_start_matches("./")) };
            return Ok(match built_in(&name) { Some(text) => done(200, Vec::from(text.as_bytes())), None => done(404, Vec::new()) });
        }
        if let Some(path) = local_path(&base, url) {
            return Ok(match files::size(&mut self.window, path.as_bytes()) {
                Ok(n) if n as usize <= FETCH_MAX => {
                    let mut body = alloc::vec![0u8; n as usize];
                    match files::read(&mut self.window, path.as_bytes(), &mut body) { Ok(got) => { body.truncate(got); done(200, body) } Err(_) => done(0, Vec::new()) }
                }
                Err(files::NOT_FOUND) => done(404, Vec::new()),
                _ => done(0, Vec::new()),
            });
        }
        let Some(abs) = sex_html::url::resolve(&base, url) else { return Ok(done(0, Vec::new())) };
        if !abs.starts_with("http") { return Ok(done(0, Vec::new())); }
        let origin = sex_fetch::Url::parse(&base).map(|u| u.origin()).unwrap_or_else(|_| String::from("null"));
        let mut p = Pending::new(ask.id, &ask.method, &abs, &ask.header_pairs(), &ask.body, FETCH_MAX, Some(&origin));
        p.asked = ask.url.clone();
        p.credentials = ask.credentials;
        p.allow_stream = ask.stream;
        Err(p)
    }

    /// Gives the page a key first. True if a handler kept it.
    /// A handler may have set a timer without changing the page: ask for a tick now,
    /// which reports when the next one is due.
    fn timers_changed(&mut self) {
        if matches!(self.doc, Doc::Scripted(_)) { self.timer = Some(sex_pdx::get_ticks()); }
    }

    #[inline(never)]
    fn page_key(&mut self, key: sex_pdx::app_key::Key, event: &str) -> bool {
        let name: String = match (nav(key), key.code) {
            (Some(Nav::Up), _) => "ArrowUp".into(),
            (Some(Nav::Down), _) => "ArrowDown".into(),
            (Some(Nav::Left), _) => "ArrowLeft".into(),
            (Some(Nav::Right), _) => "ArrowRight".into(),
            (Some(Nav::Home), _) => "Home".into(),
            (Some(Nav::End), _) => "End".into(),
            (Some(Nav::Delete), _) => "Delete".into(),
            (_, 0x1C) => "Enter".into(),
            (_, 0x0E) => "Backspace".into(),
            (_, 0x01) => "Escape".into(),
            (_, 0x39) => " ".into(),
            (_, 0x49) => "PageUp".into(),
            (_, 0x51) => "PageDown".into(),
            _ => match sex_app::text(key) { Some(c) => c.to_string(), None => return false },
        };
        let control = if key.control { "1" } else { "0" };
        self.sync_scroll();
        let Some(script) = self.doc.script() else { return false };
        let physical = sex_pdx::app_key::us_char(sex_pdx::app_key::Key::new(key.code, false, false));
        let code = match physical {
            Some(c @ b'a'..=b'z') => alloc::format!("Key{}", c.to_ascii_uppercase() as char),
            Some(c @ b'0'..=b'9') => alloc::format!("Digit{}", c as char),
            Some(b' ') => String::from("Space"),
            None => name.clone(),
            _ => String::new(),
        };
        let kept = script.dispatch(&alloc::format!("key\t{event}\t{name}\t{code}\t{control}\t{}\t{}",
            key.shift as u8, key.alt as u8)).map_or(false, |r| r == 1);
        if event == "keydown" {
            self.fullscreen_gesture = key.code != 0x01;
            self.media_requests();
            self.fullscreen_gesture = false;
        }
        self.after_script(true);
        self.timers_changed();
        kept
    }

    fn scroll_to(&mut self, frag: Option<&str>) {
        if let Some(f) = frag {
            if let Some((_, y)) = self.page.anchors.iter().find(|(id, _)| id == f) { self.scroll = (*y).min(self.max_scroll()).max(0); }
        }
        self.draw();
    }

    fn max_scroll(&self) -> i32 { (self.page.height - self.view.1).max(0) }

    fn scroll_by(&mut self, dy: i32) {
        let next = (self.scroll + dy).clamp(0, self.max_scroll());
        if next != self.scroll { self.scroll = next; self.draw(); }
    }

    /// Moves link focus forwards or back, scrolling it into view.
    fn tab(&mut self, back: bool) {
        let n = self.page.links.len();
        if n == 0 { return; }
        // Start from the first link in view when nothing is focused.
        let next = match self.focus {
            None => {
                let first = self.page.links.iter().position(|l| l.y >= self.scroll).unwrap_or(0);
                if back { first.checked_sub(1).unwrap_or(n - 1) } else { first }
            }
            Some(f) => if back { (f + n - 1) % n } else { (f + 1) % n },
        };
        self.focus = Some(next);
        let l = &self.page.links[next];
        let view = self.view.1;
        if l.y < self.scroll || l.y + l.h > self.scroll + view { self.scroll = (l.y - view / 3).clamp(0, self.max_scroll()); }
        self.draw();
    }

    fn follow(&mut self) {
        let Some(l) = self.focus.and_then(|f| self.page.links.get(f)) else { return };
        let (href, node) = (l.href.clone(), l.node);
        self.follow_link(href, node, true);
    }

    /// Mouse input over the window: the address bar takes a click; the page gets DOM
    /// mouse events, and a click it doesn't cancel follows the link under it.
    #[inline(never)]
    fn pointer(&mut self, p: sex_pdx::app_pointer::Pointer) {
        use sex_pdx::app_pointer::Kind;
        let (wx, wy) = (p.x as i32, p.y as i32);
        if self.fullscreen_active && self.fullscreen_video.is_some() {
            self.video_fullscreen_pointer(p, wx, wy, false, true);
            return;
        }
        // A release in browser chrome cannot complete a click on a page video.
        if wy < self.bar_h() {
            self.fullscreen_clicks.cancel();
        }

        // 0. The camera/microphone question: only its buttons answer it; the page
        // under it still gets everything else.
        if self.in_frame.is_none() && self.capture.prompt().is_none() {
            // The handoff card: Give Back returns the tab to the agent.
            if let Some(card) = self.handoff_card() {
                let (w, bb) = (self.surface.w, self.show_bookmarks_bar);
                if sex_web::permission_contains(&card, w, bb, wx, wy) {
                    if let (Kind::Down { button: 0 }, Some(b)) = (p.kind, sex_web::permission_hit(&card, w, bb, wx, wy)) { self.agent_card_pressed(b); }
                    return;
                }
            }
        }
        if self.in_frame.is_none() {
            if let Some(card) = self.capture.prompt() {
                let (w, bb) = (self.surface.w, self.show_bookmarks_bar);
                if sex_web::permission_contains(&card, w, bb, wx, wy) {
                    if let Kind::Down { button: 0 } = p.kind {
                        if let Some(b) = sex_web::permission_hit(&card, w, bb, wx, wy) { self.capture_answered(Some(b)); }
                    }
                    return;
                }
            }
        }
        // 1. Floating context / browser menu intercepts pointer events while open.
        if self.in_frame.is_none() && self.context_menu.is_some() {
            match p.kind {
                Kind::Move => {
                    let changed = if let Some(menu) = self.context_menu.as_mut() {
                        let next = sex_web::context_menu_hit_at(menu, wx, wy);
                        if menu.hovered != next {
                            menu.hovered = next;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if changed { self.draw(); }
                    return;
                }
                Kind::Down { button: 0 } => {
                    let hit = self.context_menu.as_ref().and_then(|m| {
                        sex_web::context_menu_hit_at(m, wx, wy).map(|i| m.items[i].action)
                    });
                    self.context_menu = None;
                    self.draw();
                    if let Some(action) = hit {
                        self.run_context_action(action);
                    }
                    return;
                }
                Kind::Down { button: 2 } => {
                    self.open_context_menu(wx, wy);
                    return;
                }
                Kind::Wheel { .. } => {
                    self.context_menu = None;
                    self.draw();
                }
                Kind::Down { .. } => {
                    self.context_menu = None;
                    self.draw();
                    return;
                }
                _ => return,
            }
        }

        let bar_h = self.bar_h();

        // 2. Vertical tab strip (when enabled via Ctrl+Shift+,).
        let side = self.side();
        if side > 0 && wx < side && wy >= bar_h {
            if let Kind::Down { button } = p.kind {
                match (self.side_at(wx, wy), button) {
                    (Some(sex_web::Slot::Tab(i)), 1) => self.close_tab_at(i),
                    (Some(sex_web::Slot::Tab(i)), 0) => self.show_tab(i),
                    (Some(sex_web::Slot::Group(g)), 0) => self.fold_group(g),
                    (Some(sex_web::Slot::Group(g)), 2) => self.start_naming(g),
                    (_, 2) => self.open_context_menu(wx, wy),
                    _ => {}
                }
            }
            return;
        }

        // 3. In a split view a press on the other half gives it the keyboard.
        let (px0, pw) = if self.in_frame.is_some() { (0, i32::MAX) } else { self.pane() };
        if self.in_frame.is_none() && wy >= bar_h && (wx < px0 || wx >= px0.saturating_add(pw)) {
            if let (Some((l, r)), Kind::Down { .. }) = (self.split_pair(), p.kind) {
                let other = if self.active == l { r } else { l };
                self.show_tab(other);
                web_record!("[web.split.focus] shown={}", self.active);
            }
            return;
        }

        // 4. Omnibox suggestions dropdown takes left clicks while editing.
        if self.in_frame.is_none() && self.editing.is_some() && matches!(p.kind, Kind::Down { button: 0 }) {
            if let Some(i) = sex_web::suggestion_at(self.surface.w, self.suggestions.len(), side > 0, wx, wy) {
                let url = self.suggestions[i].clone();
                self.editing = None;
                self.suggestions.clear();
                self.chosen = None;
                return self.open(&url, true);
            }
        }

        // 5. Top Chrome (Helium Single-Row Bar + Optional Toggleable Bookmarks Bar).
        if self.in_frame.is_none() && wy >= 0 && wy < bar_h {
            if matches!(p.kind, Kind::Down { button: 0 | 1 | 2 }) {
                if wy < sex_web::TOP_BAR_H {
                    let shields_w = sex_web::shields_pill_width(Some((self.shields.up(&self.url), self.blocked)));
                    // Check inline tabs + '+' button first.
                    if let Some(hit) = self.tab_hit(shields_w, wx, wy) {
                        match (hit, p.kind) {
                            (sex_web::TabHit::Group(g), Kind::Down { button: 2 }) => self.start_naming(g),
                            (_, Kind::Down { button: 2 }) => self.open_context_menu(wx, wy),
                            (sex_web::TabHit::Tab(i), Kind::Down { button: 1 }) => self.close_tab_at(i),
                            (sex_web::TabHit::Close(i), Kind::Down { button: 0 }) => self.close_tab_at(i),
                            (sex_web::TabHit::Tab(i), Kind::Down { button: 0 }) => self.show_tab(i),
                            (sex_web::TabHit::Group(g), Kind::Down { button: 0 }) => self.fold_group(g),
                            (sex_web::TabHit::NewTab, Kind::Down { button: 0 }) => {
                                let b = if self.jarbox == profile::Jarbox::Private { profile::Jarbox::Private } else { profile::Jarbox::Own };
                                self.new_tab(None, b);
                            }
                            _ => {}
                        }
                    } else if matches!(p.kind, Kind::Down { button: 2 }) {
                        self.open_context_menu(wx, wy);
                    } else if matches!(p.kind, Kind::Down { button: 0 }) {
                        match sex_web::toolbar_hit_at(self.surface.w, shields_w, side > 0, wx, wy) {
                            Some(sex_web::ToolbarHit::Back) => self.go_back(),
                            Some(sex_web::ToolbarHit::Forward) => self.go_forward(),
                            Some(sex_web::ToolbarHit::Reload) => self.reload_page(),
                            Some(sex_web::ToolbarHit::Omnibox) => {
                                self.editing = Some(self.url.clone()); sex_web::select_omnibox(true);
                                self.suggestions.clear();
                                self.chosen = None;
                                self.draw();
                            }
                            Some(sex_web::ToolbarHit::BookmarkStar) => self.toggle_current_bookmark(),
                            Some(sex_web::ToolbarHit::Shields) => self.toggle_current_shields(),
                            Some(sex_web::ToolbarHit::BookmarksToggle) => self.toggle_bookmarks_bar(),
                            Some(sex_web::ToolbarHit::Menu) => {
                                let l = sex_web::toolbar_layout(self.surface.w, shields_w, side > 0);
                                self.open_context_menu(
                                    l.menu[0] + l.menu[2] - sex_web::CONTEXT_MENU_W,
                                    sex_web::TOP_BAR_H + 2,
                                );
                            }
                            None => {}
                        }
                    }
                } else if self.show_bookmarks_bar {
                    // Optional Clickable Bookmarks Bar
                    if matches!(p.kind, Kind::Down { button: 2 }) {
                        self.open_context_menu(wx, wy);
                    } else if matches!(p.kind, Kind::Down { button: 0 }) {
                        let items = self.bookmarks_bar_items();
                        if let Some(idx) = sex_web::bookmark_hit_at(self.surface.w, &items, wx, wy) {
                            let url = items[idx].url.clone();
                            self.editing = None;
                            self.suggestions.clear();
                            self.chosen = None;
                            self.open(&url, true);
                        }
                    }
                }
            }
            return;
        }

        let (x, y) = (wx - px0, wy - bar_h);
        let (px, py) = (x, y + self.scroll);
        // Over a frame: the frame's page has the pointer, in its own coordinates.
        if y >= 0 && self.in_frame.is_none() {
            if let Some(i) = self.frames.iter().position(|f| self.doc.get().accepts_pointer(f.node) && px >= f.rect[0] && px < f.rect[0] + f.rect[2] && py >= f.rect[1] && py < f.rect[1] + f.rect[3]) {
                let [fx, fy, _, _] = self.frames[i].rect;
                let q = sex_pdx::app_pointer::Pointer { x: (px - fx) as i16, y: (py - fy + bar_h) as i16, buttons: p.buttons, kind: p.kind, mods: p.mods };
                self.enter(i);
                self.pointer(q);
                self.leave(i);
                return;
            }
        }
        // Links are named by node: a script's relayout rebuilds the list.
        let link = if y >= 0 { self.doc.get().pointer_link_at(px, py, &self.page.links) } else { None };
        if let (Kind::Down { button: 1 }, Some(n), None) = (p.kind, link, self.in_frame) {
            let href = self.page.links.iter().find(|l| l.node == n).map(|l| l.href.clone()).unwrap_or_default();
            if let Some(t) = (!href.starts_with("javascript:") && !href.is_empty()).then(|| sex_html::url::resolve(&self.url, &href)).flatten() {
                if t.starts_with("http") || built_in(&t).is_some() { let current = self.active; self.new_tab(Some(&t), self.jarbox); self.show_tab(current); return; }
            }
        }
        let pressed = match p.kind {
            Kind::Down { button: 0 } => { self.press_link = link; None }
            Kind::Up { button: 0 } => self.press_link.take(),
            Kind::Leave => { self.press_link = None; None }
            _ => None,
        };
        // :hover follows the pointer.
        let hovered = if self.hover_css && y >= 0 && !matches!(p.kind, Kind::Leave) { self.doc.get().node_at(px, py) } else { None };
        let hover_changed = self.hover_css && self.doc.get().dom.hover != hovered;
        self.doc.get().dom.hover = hovered;
        let mut kept = false;
        let mut video_kept = false;
        if let Doc::Scripted(_) = self.doc {
            self.sync_scroll();
            let node = if y >= 0 { self.doc.get().node_at(px, py).map_or(String::new(), |n| alloc::format!("{n}")) } else { String::new() };
            let (kind, button, steps) = match p.kind {
                Kind::Move => ("move", 0, 0),
                Kind::Down { button } => ("down", button, 0),
                Kind::Up { button } => ("up", button, 0),
                Kind::Wheel { steps } => ("wheel", 0, steps),
                Kind::Leave => ("leave", 0, 0),
            };
            let script = self.doc.script().unwrap();
            let result = script.dispatch(&alloc::format!("mouse\t{kind}\t{node}\t{x}\t{y}\t{button}\t{}\t{steps}", p.buttons)).unwrap_or(0);
            kept = result == 1;
            video_kept = result != 0;
            self.fullscreen_gesture = p.mods == 0 && matches!(p.kind, Kind::Down { button: 0 } | Kind::Up { button: 0 });
            self.media_requests();
            self.fullscreen_gesture = false;
            if self.doc.get().navigate.is_some() { self.after_script(true); return; }
            self.after_script(true);
            self.timers_changed();
        }
        if hover_changed { self.relayout(); self.draw(); }
        if self.video_fullscreen_pointer(p, px, py, video_kept, false) { return; }
        match p.kind {
            Kind::Wheel { steps } if !kept => self.scroll_by(-steps as i32 * 40),
            Kind::Up { button: 2 } if !kept && y >= 0 && self.in_frame.is_none() => {
                self.open_context_menu(wx, wy);
            }
            Kind::Up { button: 0 } if !kept && y >= 0 => {
                let i = match (link, pressed) { (Some(n), Some(m)) if n == m => self.page.links.iter().position(|l| l.node == n), _ => None };
                if let Some(i) = i {
                    self.focus = Some(i);
                    let l = &self.page.links[i];
                    let (href, node) = (l.href.clone(), l.node);
                    // The page already had its click.
                    self.follow_link(href, node, false);
                }
            }
            _ => {}
        }
    }

    /// Tells the page script the current scroll offset when it changed.
    fn sync_scroll(&mut self) {
        if self.scroll == self.script_scroll { return; }
        let y = self.scroll;
        if let Some(script) = self.doc.script() { let _ = script.dispatch(&alloc::format!("scroll\t{y}")); self.script_scroll = y; }
    }

    fn follow_link(&mut self, href: String, node: usize, click: bool) {
        if let Some(script) = self.doc.script() {
            let mut kept = click && script.dispatch(&alloc::format!("click\t{}", node)).map_or(false, |r| r == 1);
            if let (false, Some(code)) = (kept, href.strip_prefix("javascript:")) {
                let _ = script.eval(&sex_html::parse::decode(code), "javascript:");
                kept = true;
            }
            let navigated = self.doc.get().navigate.is_some();
            self.after_script(true);
            self.timers_changed();
            if kept || navigated || href.is_empty() { return; }
        }
        if href.is_empty() || href.starts_with("javascript:") { return; }
        let target = if built_in(&href).is_some() { Some(href) } else if self.url.starts_with('@') || self.url.starts_with("about:") {
            if href.starts_with("http") || href.starts_with('#') { Some(href) } else { None }
        } else { sex_html::url::resolve(&self.url, &href) };
        match target {
            Some(t) if t.starts_with('#') => { let frag = t[1..].to_string(); self.scroll_to(Some(&frag)); }
            // A link in the bookmarks panel opens in the page beside it.
            Some(t) if self.panel_shown() && self.url == panel::BOOKMARKS => self.panel_follow(&t),
            Some(t) => { self.referrer_next = Some(self.url.clone()); self.open(&t, true) }
            None => {}
        }
    }

    fn key(&mut self, key: sex_pdx::app_key::Key) {
        let view = self.view.1.max(40);
        let f = key.code == 0x21 && !key.control && !key.alt;
        let fresh_f = f && !core::mem::replace(&mut self.fullscreen_f_down, true);
        if self.fullscreen_active && self.fullscreen_video.is_some() {
            if key.code == 0x01 || fresh_f {
                if let Some(video) = self.fullscreen_video { self.request_video_fullscreen(video, false, 0); }
            }
            else if !self.page_key(key, "keydown") && !key.control && !key.alt {
                self.media_key(key.code);
            }
            return;
        }
        // Escape dismisses an open context menu first.
        if self.context_menu.is_some() && key.code == 0x01 {
            self.context_menu = None;
            self.draw();
            return;
        }
        // Escape answers the camera/microphone question "not now".
        if key.code == 0x01 && self.in_frame.is_none() && self.capture.prompt().is_some() { return self.capture_answered(None); }
        // The browser's own shortcuts come before the page's.
        // Ctrl+A in the address bar selects the whole address.
        if key.control && !key.alt && key.code == 0x1E && self.editing.is_some() && self.naming.is_none() && !self.finding {
            sex_web::select_omnibox(true);
            self.draw();
            return;
        }
        if key.control && self.in_frame.is_none() && self.shortcut(key) { return; }
        if self.finding { return self.find_key(key); }
        if self.naming.is_some() { return self.name_key(key); }
        if self.editing.is_none() && self.page_key(key, "keydown") { return; }
        if fresh_f && self.editing.is_none() {
            let doc = self.doc.get_ref();
            let video = self.media.iter().filter(|m| !m.audio
                && doc.rects.get(m.node).copied().flatten().is_some_and(|(_, y, w, h)| {
                    w > 0 && h > 0 && y < self.scroll + self.view.1 && y + h > self.scroll
                }))
                .min_by_key(|m| !m.want_play)
                .map(|m| fullscreen::Video { owner: doc.owner(), node: m.node });
            if let Some(video) = video {
                self.toggle_video_fullscreen(video);
                return;
            }
        }
        if let Some(text) = self.editing.as_mut() {
            let mut typed = true;
            match key.code {
                0x01 => { self.editing = None; self.suggestions.clear(); self.chosen = None; self.draw(); return; }
                0x1C => {
                    let raw = match self.chosen.and_then(|i| self.suggestions.get(i)) { Some(s) => s.clone(), None => self.editing.clone().unwrap() };
                    self.editing = None;
                    self.suggestions.clear();
                    self.chosen = None;
                    let url = sex_web::resolve_omnibox_input(&raw);
                    if !url.is_empty() { self.open(&url, true); } else { self.draw(); }
                    return;
                }
                0x0E => { if sex_web::omnibox_selected() { text.clear(); } else { text.pop(); } }
                _ => match nav(key) {
                    Some(Nav::Down) if !self.suggestions.is_empty() => { typed = false; self.chosen = Some(self.chosen.map_or(0, |c| (c + 1).min(self.suggestions.len() - 1))); }
                    Some(Nav::Up) => { typed = false; self.chosen = self.chosen.and_then(|c| c.checked_sub(1)); }
                    _ => match sex_app::text(key) { Some(c) => { if sex_web::omnibox_selected() { text.clear(); } text.push(c) }, None => return },
                },
            }
            sex_web::select_omnibox(false);
            if typed {
                let t = self.editing.clone().unwrap_or_default();
                self.suggestions = self.profile.suggest(&t, 6);
                self.chosen = None;
                web_record!("[web.suggest] typed={} count={} first={}", t, self.suggestions.len(), self.suggestions.first().map_or("-", |s| s.as_str()));
            }
            self.draw();
            return;
        }
        match key.code {
            0x1C => return self.follow(),
            0x0E if key.shift => { self.go_forward(); return; }
            0x0E => { self.go_back(); return; }
            0x39 => return self.scroll_by(if key.shift { -view + 40 } else { view - 40 }),
            0x49 => return self.scroll_by(-view + 40),
            0x51 => return self.scroll_by(view - 40),
            0x35 if !key.shift => { self.editing = Some(String::new()); sex_web::select_omnibox(false); self.draw(); return; }
            0x24..=0x26 if !key.control && self.media_key(key.code) => return,
            _ => {}
        }
        match nav(key) {
            Some(Nav::Up) => self.scroll_by(-40),
            Some(Nav::Down) => self.scroll_by(40),
            Some(Nav::Right) => self.tab(false),
            Some(Nav::Left) => self.tab(true),
            Some(Nav::Home) => { self.scroll = 0; self.draw(); }
            Some(Nav::End) => { self.scroll = self.max_scroll(); self.draw(); }
            _ => {}
        }
    }
}

/// How long an idle window waits before it looks for Voyeur's questions again.
const SEARCH_LOOK_MS: u64 = 250;

impl Browser {
    /// Voyeur's questions, answered from history and bookmarks; a chosen one opens
    /// here (the Shell has focused this window). Copy is the Shell's.
    fn voyeur(&mut self) {
        use sex_app::search as vs;
        while let Some((ticket, query)) = vs::asked() {
            let records: Vec<vs::Record> = self.profile.lookup(&query, vs::RESULTS_MAX).into_iter().filter_map(|(bookmark, url, title)| {
                let shown = if title.is_empty() { url } else { title };
                let mut t = shown.len().min(sex_pdx::search::TITLE_MAX);
                while !shown.is_char_boundary(t) { t -= 1; }
                let fits = url.len() <= sex_pdx::search::SUBTITLE_MAX;
                let mut u = url.len().min(sex_pdx::search::SUBTITLE_MAX - 3);
                while !url.is_char_boundary(u) { u -= 1; }
                let sub = if fits { String::from(url) } else { alloc::format!("{}\u{2026}", &url[..u]) };
                let kind = if bookmark { vs::KIND_BOOKMARK } else { vs::KIND_HISTORY };
                let r = vs::Record::new(kind, vs::ACTION_OPEN, 300, profile::key(url), &shown[..t], &sub)?;
                Some(if fits { r.with(&[vs::ACTION_COPY]) } else { r })
            }).collect();
            let sent = vs::answer(ticket, &records);
            web_record!("[web.voyeur.answer] ticket={} query={} results={} first={} sent={}", ticket, query, records.len(), records.first().map_or("-", |r| r.title()), sent as u8);
        }
        while let Some((action, key)) = vs::activated() {
            let url = self.profile.address_for(key);
            web_record!("[web.voyeur] action={} url={}", action, url.as_deref().unwrap_or("-"));
            if let (vs::ACTION_OPEN, Some(url)) = (action, url) { self.open(&url, true); }
        }
    }
}

/// Test builds: a prelude.js pushed over the Tether (`/bin/kaleidoscope-prelude.js`, or
/// `Kaleidoscope/dev/prelude.js`) replaces the built-in one, so a DOM fix is tried on
/// the machine in seconds instead of a rebuild and a 25 MB install. Removing the file
/// goes back to the built-in prelude.
fn dev_prelude(window: &mut Window) {
    for path in [&b"/bin/kaleidoscope-prelude.js"[..], b"Kaleidoscope/dev/prelude.js"] {
        let Ok(size) = files::size(window, path) else { continue };
        if size == 0 || size > 4 << 20 { continue; }
        let mut buf = alloc::vec![0u8; size as usize];
        let Ok(n) = files::read(window, path, &mut buf) else { continue };
        let Ok(text) = core::str::from_utf8(&buf[..n]) else { continue };
        sex_js::set_prelude_js(text);
        sex_pdx::serial_record!("[web.dev] prelude from {} bytes={}", core::str::from_utf8(path).unwrap_or("?"), n);
        return;
    }
}

// The stack size is linked in (build.rs): layout recurses per nesting level, and
// scripts call back into it.
#[no_mangle]
pub extern "C" fn _start() -> ! {
    let mut window = Window::open();
    WINDOW_IS[0].store(window.target, core::sync::atomic::Ordering::Relaxed);
    WINDOW_IS[1].store(window.task, core::sync::atomic::Ordering::Relaxed);
    window.title(b"Kaleidoscope");
    sex_web::set_avif_decoder(media::decode_avif);
    dev_prelude(&mut window);
    let mut args = [0u8; sex_pdx::fs::ARGS_MAX];
    let given = String::from(core::str::from_utf8(files::args(&mut window, &mut args)).unwrap_or("").trim());
    let Some(fonts) = Fonts::new() else { window.show(b"Kaleidoscope: the fonts could not be loaded."); loop { if let Event::Close = window.next() { window.close() } } };
    let (width, height) = window.size();
    let surface = viewport::Surface::checked(width, height, window.pixels().len())
        .unwrap_or(viewport::Surface::EMPTY);
    let view = surface.document(BAR);
    let page = sex_html::render("", view.0, view.1, &fonts as &dyn Host);
    let doc = Doc::Plain(Document::new(sex_html::dom::Dom::new(), "", view, clock));
    let mut b = Browser { fullscreen_video: None, fullscreen_pending: None, fullscreen_gesture: false, fullscreen_active: false,
        fullscreen_clicks: Default::default(), fullscreen_f_down: false, #[cfg(feature = "baseline-jit")] jit_enabled: !given.split_ascii_whitespace().any(|a| a == "--no-jit"), code_cache: alloc::rc::Rc::new(core::cell::RefCell::new(sex_js::CodeCache::new(CODE_CACHE_BYTES))), window, surface, reported_size: (width, height), fonts, page, doc, sheets: Vec::new(), timer: None, timeline: Default::default(), animating: false, canvases: sex_web::canvas::PageCanvases::new(), media: Vec::new(), media_asked: false, watch_runtime: None, media_loads: Vec::new(), fetch_waiting: Vec::new(), fetch_going: Vec::new(), pictures: Default::default(), url: String::new(), history: Vec::new(), scroll: 0, focus: None, editing: None, status: None, buf: Vec::new(), full_redraw: true, jar: Default::default(), storage: Default::default(), jarbox: Default::default(), press_link: None, script_scroll: 0, hover_css: false, post: None, import_map: Vec::new(), view, parent: None, frames: Vec::new(), in_frame: None, frame_dirty: false, referrer_next: None, reader_pending: None, nav_from: None, frames_check: false,
        tabs: Vec::new(), active: 0, forward: Vec::new(), profile: Default::default(), code_store: Default::default(), http_cache: Default::default(), prefetched: Vec::new(), prefetch_going: Vec::new(), suggestions: Vec::new(), chosen: None,
        find: None, find_at: 0, marks: Vec::new(), finding: false, laid_zoom: 100, layout_pacing: Default::default(), stop: false, stop_looked: 0, backlog: Vec::new(), in_tick: false, sockets: Vec::new(), downloads: Vec::new(), download_resumes: Vec::new(), download_failures: Vec::new(), download_events: Vec::new(), download_status: None, web_fonts: Vec::new(),
        shields: shields::Shields::empty(), site_scripts: Default::default(), extensions: Default::default(), blocked: 0, next_kind: None, http_ok: Vec::new(), last_selftest_failed: None, context_menu: None, show_bookmarks_bar: false, vertical: false, split: None, groups: Vec::new(), panel: false, keep_session: env!("CARGO_BIN_NAME") == "web", visiting: false, naming: None, session_saved: String::new(), capture: capture::Capture::empty(), rtc: rtc::Rtc::new(), rtc_camera_seq: 0, rtc_screen_seq: 0, recorders: Default::default(), recorder_codecs: recorder::codecs(), webaudio: webaudio::WebAudio::new(), agent: Default::default() };
    b.profile = profile::Profile::load(&mut b.window, wall());
    b.vertical = profile::vertical_tabs(&mut b.window);
    b.view = b.page_view();
    b.doc.get().viewport = b.view;
    // `--private` makes the window's first tab private (a private window).
    if given.split_ascii_whitespace().any(|a| a == "--private") {
        b.jarbox = profile::Jarbox::Private;
        PRIVATE_DIAGNOSTICS.note_private();
    }
    (b.jar, b.storage) = b.profile.store(&mut b.window, b.jarbox, wall());
    if b.jarbox != profile::Jarbox::Private { b.load_downloads(); }
    b.shields = shields::Shields::load(&mut b.window);
    b.site_scripts = site_settings::load_scripts(&mut b.window);
    b.extensions = extensions::Extensions::load(&mut b.window);
    let flag = |f: &str| given.split_ascii_whitespace().any(|a| a == f);
    b.capture = capture::Capture::new(&mut b.window, flag("--fake-media"), flag("--fake-screen"), b.jarbox == profile::Jarbox::Private);
    b.capture.mic_tap = Some(b.webaudio.hub.clone());
    let first_tab = tabs::Tab::blank(&b);
    b.tabs.push(first_tab);
    b.start_backgrounds();
    // Big WebGL draws spread over the cores, a band of rows each.
    let cores = sex_app::thread::cores();
    sex_gl::set_parallel(sex_app::thread::parallel, cores);
    web_record!("[web.cores] cores={}", cores);
    let selftest_net = given.split_ascii_whitespace().any(|a| a == "--selftest-net");
    let selftest_offline = given.split_ascii_whitespace().any(|a| a == "--selftest");
    let selftest_exit = given.split_ascii_whitespace().any(|a| a == "--selftest-exit");
    if selftest_net || selftest_offline {
        b.open(if selftest_net { "about:selftest-net" } else { "about:selftest" }, false);
        if selftest_exit {
            b.settle();
            let code = if b.last_selftest_failed.unwrap_or(1) == 0 { 0 } else { 1 };
            sex_pdx::task_finish(code);
        }
    } else {
        // Started without an address, Kaleidoscope opens the tabs it had last time.
        let address = given.split_ascii_whitespace().find(|a| !a.starts_with("--"));
        if address.is_some() || !b.keep_session || b.jarbox == profile::Jarbox::Private || !b.restore_session() {
            let first = address.unwrap_or(first_page()).to_string();
            b.open(&first, false);
        }
    }
    // `--agent`: Vegavis may drive a tab from the start (as the menu's toggle).
    if flag("--agent") || flag("--agent-selftest") { b.agent_toggle(); }
    if flag("--agent-selftest") {
        let fixture = given.split_ascii_whitespace().find(|a| !a.starts_with("--")).unwrap_or("about:blank");
        b.agent.test = Some(agent_selftest::SelfTest::new(fixture));
    }
    let registered = sex_app::search::register("kaleidoscope", &[sex_app::search::KIND_HISTORY, sex_app::search::KIND_BOOKMARK]);
    sex_pdx::serial_record!("[web.ready] target={} task={}", b.window.target, b.window.task);
    web_record!("[web.voyeur.register] sent={}", registered as u8);
    let mut queued: Option<Event> = None;
    let mut pace = Pace::default();
    // While the person types in the address bar, the page's timers wait a moment
    // after each key so the next key is taken at once, not behind page work
    // (for at most a second in a row, so the page is never starved).
    let (mut bar_until, mut bar_since) = (0u64, 0u64);
    loop {
        b.stop = false;
        SCRIPT_STOP.store(false, core::sync::atomic::Ordering::Relaxed);
        b.settle();
        // Blocking resource calls can fill the bounded held-event queue. Window
        // still tracks the latest authenticated size even when a resize event
        // itself was dropped; never replay older held dimensions over it.
        let (width, height) = b.window.size();
        b.resize(width, height);
        b.voyeur();
        b.agent_tick();
        // With agent control on the window wakes often for its requests.
        let look = if b.agent.on() { agent::POLL_MS } else { SEARCH_LOOK_MS };
        let event = if let Some(e) = queued.take().or_else(|| if b.download_events.is_empty() { None } else { Some(b.download_events.remove(0)) }) { e } else if !b.backlog.is_empty() { b.backlog.remove(0) } else { match b.next_due() {
            Some(due) => {
                let now = sex_pdx::get_ticks();
                let due = if bar_until > now && now - bar_since < BAR_HOLD_MAX_MS { due.max(bar_until) } else { due };
                // Agent control caps the wait so its requests are read; without it the
                // window sleeps until the page's next timer, as before.
                let capped = b.agent.on() && due > now && due - now > look;
                match if capped { b.window.next_within(look) } else if due > now { b.window.next_within(due - now) } else { b.window.poll() } {
                    Some(e) => e,
                    None => { if !capped { let began = sex_pdx::get_ticks(); b.tick_all(); pace.tick(began); } continue; }
                }
            }
            // Idle: wake now and then for Voyeur's questions.
            None => match b.window.next_within(look) { Some(e) => e, None => continue },
        } };
        let began = sex_pdx::get_ticks();
        match event {
            Event::Close => b.quit(),
            Event::Key(key) => b.key(key),
            Event::Resize { .. } => {
                b.sync_fullscreen();
                let (width, height) = b.window.size();
                b.resize(width, height);
            }
            Event::Pointer(mut p) => {
                // Only the newest of a run of moves matters: a slow page must not lag
                // behind the mouse.
                while matches!(p.kind, sex_pdx::app_pointer::Kind::Move) {
                    match b.window.poll() {
                        Some(Event::Pointer(q)) if matches!(q.kind, sex_pdx::app_pointer::Kind::Move) => p = q,
                        other => { queued = other; break; }
                    }
                }
                // The click that stopped a page's scripts: on the Stop button it has done
                // its work, and must not now reload the page.
                let stopping = matches!(p.kind, sex_pdx::app_pointer::Kind::Down { button: 0 })
                    && STOP_PRESS.swap(false, core::sync::atomic::Ordering::Relaxed);
                if !(stopping && b.on_reload_button(p.x as i32, p.y as i32)) { b.pointer(p); }
            }
            Event::KeyUp(key) => {
                if key.code == 0x21 { b.fullscreen_f_down = false; }
                if b.editing.is_none() && !b.finding && b.naming.is_none() { b.page_key(key, "keyup"); }
            }
            Event::Drop { .. } | Event::DragEnded { .. } | Event::Menu(_) => {}
        }
        pace.event(began);
        let now = sex_pdx::get_ticks();
        if b.editing.is_some() {
            if bar_until <= now { bar_since = now; }
            bar_until = now + BAR_HOLD_MS;
        } else {
            bar_until = 0;
        }
    }
}

/// `src` resolved against an extension page's address, staying inside that extension.
fn extension_url(base: &str, src: &str) -> Option<String> {
    let (id, path) = base.strip_prefix(extensions::SCHEME)?.split_once('/')?;
    let src = src.split(['?', '#']).next().unwrap_or(src);
    let joined = if let Some(rest) = src.strip_prefix(extensions::SCHEME) {
        let (other, p) = rest.split_once('/')?;
        if other != id { return None; }
        String::from(p)
    } else if let Some(p) = src.strip_prefix('/') {
        String::from(p)
    } else {
        let dir = path.split(['?', '#']).next().unwrap_or(path).rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        if dir.is_empty() { String::from(src) } else { alloc::format!("{}/{}", dir, src) }
    };
    // `a/../b` folds; anything climbing out is refused.
    let mut parts: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        match seg { "" | "." => {}, ".." => { parts.pop()?; } s => parts.push(s) }
    }
    let path = sex_extensions::clean_path(&parts.join("/"))?;
    Some(alloc::format!("{}{}/{}", extensions::SCHEME, id, path))
}
