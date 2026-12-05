// SPDX-License-Identifier: GPL-3.0-only
//! Pages on screen: measures text for `sex-html` layout with Geist (Sans for text,
//! Mono for code) and paints a laid-out [`Page`] into a 0x00RRGGBB pixel buffer.
//!
//! Everything is integer arithmetic: glyphs come from `sex-font`'s integer rasterizer
//! through its glyph cache, boxes and rounded corners are filled here with 4x4
//! supersampled edges, scaled pictures are filtered from `sex-image` output.
//! Text widths used for layout and the pen positions used for painting come from the
//! same function, so runs land exactly where layout put them.
#![no_std]
extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use sex_font::cache::{GlyphCache, Key};
use sex_font::{Font, GlyphId};
use sex_html::layout::{Bullet, FontKey, Host, Item, Page};
pub use sex_html;

pub mod accessibility_ime;
pub mod autofill_passkey;
pub mod blocker;
pub mod bookmarks;
pub mod cache;
pub mod canvas;
pub mod chrome;
pub mod cinema_handoff;
pub mod client_hints_shields;
pub mod collar_web_permissions;
pub mod devtools;
pub mod devtools_profiler;
pub mod downloads;
pub mod fetch_streams;
pub mod find_in_page;
pub mod frame_scheduler;
pub mod history_clipboard;
pub mod media_session;
pub mod memory_compactor;
pub mod mv3_extensions;
pub mod oauth_auth_flow;
pub mod oopif_isolation;
pub mod reader_mode;
pub mod service_worker;
pub mod smooth_scroll;
pub mod spa_navigation;
pub mod svg;
pub mod tab_suspend;
pub mod mse;
pub mod mse_buffer;
pub mod page_pipeline;
pub mod pku_tab_sandbox;
pub mod privacy_shields;
pub mod pwa_manifest;
pub mod media_source;
pub mod reader;
pub mod selftest;
pub mod download_history;
pub mod download_pause;
pub mod download_promotion;
pub mod download_resume;
pub mod private_diagnostics;
pub mod site_data;
pub mod site_scripts;
pub mod session;
pub mod session_tabs;
pub mod sxui_bridge;
pub mod web_workers;
pub mod webauthn;
pub mod webrtc;
pub mod webrtc_realtime;
pub mod websocket_client;
pub mod yt_compat;
pub use page_pipeline::{
    select_yt_format_for_rung, DocumentOutcome, PagePipeline, PipelineStats, PreparedPage,
    RequestAction, DEFAULT_CACHE_BUDGET_BYTES, DEFAULT_CACHE_MAX_AGE_MS,
};
pub use mse_buffer::{
    coalesce_ranges, AbrConfig, AbrController, AbrDecision, AbrReason, AppendResult, MediaSegment,
    QualityRung, SourceBuffer, SourceBufferError, TimeRange, DEFAULT_GAP_TOLERANCE_MS,
};
pub use yt_compat::{
    extract_yt_player_metadata, parse_description_chapters, ConsentBypassHint, MediaHandoffTarget,
    ResolvedSiteCompat, SiteCompatRule, SiteCompatRules, SpaRoutingMode, UserAgentProfile,
    YtCaptionTrack, YtChapter, YtFormat, YtVideoInfo,
};
pub use session_tabs::{
    decode_session, encode_session, ClosedTab, GroupColor, GroupId, SessionDecodeError,
    SessionTab, SessionTabError, TabGroup as SessionTabGroup, TabId, TabSession, MAX_CLOSED,
};
pub use blocker::{
    extract_host, fnv1a_domain, fnv1a_lower_bytes, BlockDecision, BlockStats, DomainBlocker,
    DEFAULT_TRACKER_RULES,
};
pub use bookmarks::{
    compute_frecency, normalize_url_key, recency_weight, Bookmark, BookmarkError, BookmarkFolder,
    BookmarkId, BookmarkStore as BookmarkLibrary, FolderId, HistoryEntry, OmniboxIndex,
    OmniboxSource, OmniboxSuggestion, ROOT_FOLDER_ID,
};
pub use downloads::{
    sanitize_filename, DigestStatus, DownloadError, DownloadId, DownloadItem, DownloadManager,
    DownloadState, ExpectedDigest, Fnv1a64Hasher, Sha256Hasher,
};
pub use find_in_page::{
    paint_find_highlights, FindMatch, FindState, ACTIVE_MATCH_BORDER, ACTIVE_MATCH_COLOR,
    MATCH_HIGHLIGHT_COLOR,
};
pub use reader_mode::{
    extract_reader_article, extract_reader_article_from_dom, ReaderArticle, ReaderBlock,
};
pub use smooth_scroll::{SmoothScroll, SmoothScrollConfig};
pub use tab_suspend::{
    SuspendDecision, SuspendReason, TabRecord, TabState, TabSuspendConfig, TabSuspender,
};
pub use frame_scheduler::{
    clamp_refresh_hz, frame_period_us_for_hz, FramePhase, FrameReport, FrameScheduler,
    FrameTelemetry, IdleCallback, IdleCallbackId, IdleDeadline, IdleDispatchOutcome,
    InputEventKind, PendingInput, PhaseBudgetWeights, PhaseBudgets, PhaseTimings, RafCallback,
    RafId, DEFAULT_REFRESH_HZ, MAX_REFRESH_HZ, MIN_REFRESH_HZ,
};
pub use memory_compactor::{
    CompactionReport, CompactorConfig, CompactorStats, EvictionAction, EvictionAuditEntry,
    EvictionTier, MemoryPressure, TabLifecycle, TabMemoryCompactor, TabMemoryProfile,
    DEFAULT_MAX_AUDIT_ENTRIES,
};
pub use pku_tab_sandbox::{
    pkru_allows_read, pkru_allows_write, pkru_for_chrome, pkru_for_origin_key, pkru_with_key,
    AccessKind, EvictedOrigin, PkuKeySlot, PkuTabSandbox, QuotaEnforcementReport, SandboxConfig,
    SandboxError, SandboxStats, SiteOrigin, SwitchResult, DEFAULT_ORIGIN_QUOTA_BYTES,
    DEFAULT_TOTAL_SANDBOX_QUOTA_BYTES, PKRU_AD_BIT, PKRU_DENY_ALL, PKRU_READ_ONLY,
    PKRU_READ_WRITE, PKRU_WD_BIT, PKU_KEY_CHROME, PKU_KEY_FIRST_ORIGIN, PKU_KEY_LAST_ORIGIN,
    PKU_KEY_SHARED_RO, PKU_ORIGIN_KEY_COUNT,
};
pub use devtools::{
    BoxModel, BoxRect, ConsoleEntry, ConsoleLevel, ConsoleRing, DevTools, DomBoxInspector,
    EdgeInsets, FlameProfiler, FlameSlice, Hotspot, NetworkEntry, NetworkSummary,
    NetworkWaterfall, ResourceKind, DEFAULT_CONSOLE_CAPACITY, DEFAULT_FLAME_CAPACITY,
    DEFAULT_NETWORK_CAPACITY, OVERLAY_BORDER_COLOR, OVERLAY_CONTENT_COLOR, OVERLAY_MARGIN_COLOR,
    OVERLAY_PADDING_COLOR,
};
pub use service_worker::{
    fetch_with_strategy, normalize_cache_key, normalize_scope, CacheBucket, CacheStorage,
    CachedResponse, FetchError, FetchOutcome, FetchSource, FetchStrategy, RouteRule,
    ServiceWorkerEngine, ServiceWorkerRegistration, ServiceWorkerRegistry, SwError, SwState,
    SwStats, DEFAULT_SW_CACHE_NAME,
};
pub use pwa_manifest::{
    evaluate_installability, evaluate_installability_with_registry, extract_origin, is_in_scope,
    is_secure_context, parse_css_color, resolve_scope, resolve_start_url, resolve_url,
    select_best_icon, DisplayMode, DisplayOverride, IconPurpose, IconSize, InstallabilityIssue,
    InstallabilityReport, ManifestError, ManifestIcon, ManifestShortcut, WebAppManifest,
    MIN_INSTALLABLE_ICON_PX,
};
pub use sxui_bridge::{
    contrasting_foreground, derive_pwa_app_id, BridgeError, CollarCapabilityProfile,
    LauncherDesktopEntry, LauncherShortcut, NotificationPermission, PwaNotification,
    PwaWindowDescriptor, SxuiAppBridge, SxuiChromeStyle, DEFAULT_MAX_NOTIFICATION_QUEUE,
    DEFAULT_TITLEBAR_ACCENT_COLOR, DEFAULT_WINDOW_BACKGROUND_COLOR,
};
pub use media_session::{
    ActionDispatchResult, ActionHandlerId, ArtworkSize, MediaArtwork, MediaMetadata,
    MediaPositionState, MediaSession, MediaSessionAction, MediaSessionActionDetails,
    MediaSessionError, MediaSessionHub, PlaybackState, DEFAULT_SEEK_OFFSET_MS, LIVE_DURATION_MS,
    NORMAL_PLAYBACK_RATE_MILLI,
};
pub use cinema_handoff::{
    decode_cinema_handoff, encode_cinema_handoff, AbrVariant, CinemaChapter, CinemaHandoffPayload,
    HandoffError, HandoffSecurityScope, StreamFormat, MAX_HANDOFF_CHAPTERS, MAX_SXCH_PACKET_BYTES,
    SXCH_MAGIC, SXCH_VERSION_V1,
};
pub use chrome::{select_omnibox, omnibox_selected,
    bookmark_hit_at, bookmark_pills, build_context_menu, chrome_height, context_menu_contains,
    context_menu_hit_at, context_menu_rect, default_bookmarks, encode_query, frame_with,
    group_name, merge_bookmarks, permission_contains, permission_hit, permission_rects, resolve_omnibox_input, shields_pill_width, side_row_at,
    strip_slots, suggestion_at, tab_chips, tab_close_rect, tab_hit_at, tab_strip_layout,
    toolbar_hit_at, toolbar_layout, BookmarkItem, BookmarkStore, Chrome, ContextAction,
    ContextMenu, ContextMenuItem, PermissionPrompt, Slot, TabGroup, TabHit, TabStripState, ToolbarHit, ToolbarLayout,
    BAR, BOOKMARKS_H, CONTEXT_MENU_ROW, CONTEXT_MENU_SEP, CONTEXT_MENU_W, GROUP_COLOURS, SIDE,
    SIDE_ROW, SUGGESTION_ROW, TOP_BAR_H,
};
pub use autofill_passkey::{
    has_non_ascii_host, has_punycode_label, AutofillCandidate, AutofillController, AutofillError,
    AutofillFillOutcome, AutofillFillRequest, AutofillPolicy, AutofillStats, CandidateKind,
    CandidateQueryResult, FormFieldDescriptor, FormFieldKind, PasswordCredential, PhishingWarning,
};
pub use privacy_shields::{
    etld_plus_one, BouncePurgeEntry, FingerprintGuard, FingerprintSurface, PrivacyShields,
    RedirectHop, ShieldConfig, ShieldLevel, ShieldRequestDecision, ShieldStats,
    DEFAULT_BOUNCE_GRACE_MS, DEFAULT_CNAME_TRACKER_RULES, SEC_GPC_HEADER_NAME,
    SEC_GPC_HEADER_VALUE,
};
pub use fetch_streams::{
    is_cors_safelisted_method, is_cors_safelisted_request_header, is_forbidden_method,
    is_forbidden_request_header, is_forbidden_response_header, parse_url_origin, AbortController,
    AbortListenerId, AbortSignal, CorsMode, CredentialsMode, FetchApiError, FetchRequest,
    FetchResponse, HeaderGuard, Headers, HeadersError, ReadableStream, ReadableStreamController,
    RedirectAction, RedirectMode, ResponseType, StreamError, StreamQueue, StreamState,
    WritableStream, DEFAULT_HIGH_WATER_MARK, DEFAULT_MAX_REDIRECTS,
};
pub use websocket_client::{
    apply_xor_mask, base64_encode, compute_sec_websocket_accept, is_valid_wire_close_code,
    sha1_digest, verify_sec_websocket_accept, WsClient, WsError, WsEvent, WsFrame, WsOpcode,
    WsState, CLOSE_GOING_AWAY, CLOSE_INTERNAL_ERROR, CLOSE_INVALID_PAYLOAD,
    CLOSE_MANDATORY_EXTENSION, CLOSE_MESSAGE_TOO_BIG, CLOSE_NORMAL, CLOSE_POLICY_VIOLATION,
    CLOSE_PROTOCOL_ERROR, CLOSE_UNSUPPORTED_DATA, DEFAULT_MAX_MESSAGE_BYTES,
    MAX_CONTROL_PAYLOAD_BYTES, WS_GUID,
};
pub use mv3_extensions::{
    is_privileged_scheme, is_privileged_url, CollarExtensionGrant, ContentScriptSpec, DnrAction,
    DnrEvaluation, DnrRequest, DnrResourceType, DnrRule, ExtensionError, ExtensionManifest,
    ExtensionRegistry, ExtensionStats, HeaderModification, HeaderOperation, HostPermission,
    PatternHost, PatternScheme, RunAt, ScheduledContentScript, PRIVILEGED_SCHEMES,
};
pub use history_clipboard::{
    percent_decode_form, percent_encode_form, ClipboardAccessKind, ClipboardApi, ClipboardContext,
    ClipboardError, ClipboardLease, ClipboardStats, HistoryError, HistoryStack, PopStateEvent,
    ScrollRestoration, SessionHistoryEntry, UrlSearchParams, DEFAULT_MAX_CLIPBOARD_BYTES,
    DEFAULT_MAX_HISTORY_ENTRIES,
};
pub use web_workers::{
    resolve_same_origin_script_url, BroadcastChannelId, BroadcastHub, BroadcastMessage,
    MessageChannel, MessagePayload, MessagePort, PortId, SharedWorkerId, SharedWorkerKey,
    SharedWorkerRegistry, TransferableBuffer, WebWorker, WorkerError, WorkerId, WorkerMessage,
    WorkerPool, WorkerState, MAX_WORKERS_PER_ORIGIN,
};
pub use accessibility_ime::{
    AnnounceOutcome, Announcement, AriaLive, CandidateList, CandidatePopupRect, CaretAnchorRect,
    ElementKind, FocusError, FocusManager, FocusModality, FocusRingState, FocusableNode,
    ImeBridgeEvent, ImeCandidate, ImeCandidateBridge, ImeCompositionState, LiveRegionAnnouncer,
    LiveRegionConfig, LiveRegionId, LiveRegionStats, NodeId, PopupPlacement, PopupSize,
    ViewportSize, DEFAULT_DEDUP_WINDOW_MS, DEFAULT_IME_PAGE_SIZE, DEFAULT_IME_POPUP_GAP_PX,
    DEFAULT_IME_VIEWPORT_MARGIN_PX, DEFAULT_MAX_ANNOUNCEMENT_QUEUE,
};
pub use sex_image::Image;

/// Glyph bitmaps kept between paints.
type Cache = GlyphCache<4096, { 768 * 1024 }>;
const SANS: u8 = 0;
const MONO: u8 = 1;
/// Largest text drawn at its own size; bigger text is drawn at this size.
const MAX_SIZE: i32 = 96;

/// Direct-mapped text width cache slots inside [`Fonts`].
const TEXT_WIDTH_SLOTS: usize = 512;
const TEXT_WIDTH_MAX_LEN: usize = 64;

#[inline]
fn hash_font_text(text: &str, font: FontKey) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: u64, b: u8| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
    for b in font.size.to_le_bytes() { h = mix(h, b); }
    let flags = (font.bold as u8) | ((font.italic as u8) << 1) | ((font.mono as u8) << 2);
    h = mix(h, flags);
    h = mix(h, font.face);
    for &b in text.as_bytes() { h = mix(h, b); }
    h
}

pub struct Fonts {
    sans: Font<'static>,
    mono: Font<'static>,
    /// Web fonts (`@font-face`) loaded so far; `FontKey::face` n is `web[n - 1]`. They
    /// stay for the program's life, so glyphs cached for one never belong to another.
    web: Vec<Font<'static>>,
    cache: Box<Cache>,
    acc: Vec<i32>,
    /// Reusable scratch buffer for `text_run` so painting avoids per-run Vec allocations.
    glyph_scratch: Vec<(u8, GlyphId, char, i32)>,
    /// Direct-mapped cache for `Host::text_width`.
    width_cache: core::cell::RefCell<Vec<Option<(u64, FontKey, String, i32)>>>,
    /// Decoded pictures by address, for layout sizes and painting.
    /// Decoded pictures by `src` (`canvas:<node>` for canvases), shared with scripts.
    pub images: Vec<(String, alloc::rc::Rc<Image>)>,
    /// SVG pictures by `src`: their text and own size, redrawn at the size laid out.
    pub svgs: Vec<(String, alloc::rc::Rc<str>, (i32, i32))>,
    /// Animated GIF and WebP pictures; each frame replaces its entry in `images`.
    pub moving: Vec<Moving>,
    /// Frames of animated pictures shown since the page loaded.
    pub frames_shown: u64,
}

/// Most animated pictures a page plays at once; the rest show their first frame.
const MAX_MOVING: usize = 16;

/// An animated picture: its frames and the canvas they draw on.
pub struct Moving {
    src: String,
    animation: sex_image::Animation<alloc::rc::Rc<[u8]>>,
    canvas: Vec<u32>,
    fit: (usize, usize),
    due: u64,
    shown: u64,
}

impl Fonts {
    pub fn new() -> Option<Self> {
        let sans = Font::new(sex_font::GEIST_SANS)?;
        let mono = Font::new(sex_font::GEIST_MONO)?;
        // The cache is all zeroes when empty; allocate it zeroed rather than build it on the stack.
        let cache = unsafe {
            let layout = core::alloc::Layout::new::<Cache>();
            let ptr = alloc::alloc::alloc_zeroed(layout) as *mut Cache;
            if ptr.is_null() { return None; }
            Box::from_raw(ptr)
        };
        Some(Fonts {
            sans,
            mono,
            web: Vec::new(),
            cache,
            acc: alloc::vec![0; sex_font::raster::scratch_len(256, 256)],
            glyph_scratch: Vec::with_capacity(64),
            width_cache: core::cell::RefCell::new(alloc::vec![None; TEXT_WIDTH_SLOTS]),
            images: Vec::new(),
            svgs: Vec::new(),
            moving: Vec::new(),
            frames_shown: 0,
        })
    }

    fn faces(&self) -> Faces<'_> { Faces { sans: &self.sans, mono: &self.mono, web: &self.web } }

    /// Most web fonts kept.
    pub const MAX_WEB_FONTS: usize = 64;

    /// Adds a web font (TrueType or OpenType bytes): its `FontKey::face` number, or None
    /// when the bytes are not a font or there are already [`Self::MAX_WEB_FONTS`].
    pub fn add_face(&mut self, data: Vec<u8>) -> Option<u8> {
        if self.web.len() >= Self::MAX_WEB_FONTS { return None; }
        ttf_check(&data)?;
        // Kept for good: see `web`.
        let data: &'static [u8] = Box::leak(data.into_boxed_slice());
        self.web.push(Font::new(data)?);
        Some(self.web.len() as u8)
    }


    fn draw_size(size: i32) -> i32 { size.clamp(1, MAX_SIZE) }

    fn advances(&self, text: &str, font: FontKey, each: impl FnMut(char, Option<(u8, GlyphId)>, i32)) -> i32 {
        self.faces().advances(text, font, each)
    }
}

/// The two faces, for measuring without a glyph cache.
struct Faces<'a> { sans: &'a Font<'static>, mono: &'a Font<'static>, web: &'a [Font<'static>] }

/// Whether `data` parses as a font (before it is kept).
fn ttf_check(data: &[u8]) -> Option<()> { Font::new(data).map(|_| ()) }

/// Text width in pixels, as layout measures it, without a [`Fonts`].
pub fn measure(text: &str, font: FontKey) -> i32 {
    let (Some(sans), Some(mono)) = (Font::new(sex_font::GEIST_SANS), Font::new(sex_font::GEIST_MONO)) else { return 0 };
    let faces = Faces { sans: &sans, mono: &mono, web: &[] };
    let mut any = false;
    let pen = faces.advances(text, font, |_, _, _| any = true);
    let bold = if font.bold && any { font.size * 256 / 24 } else { 0 };
    (pen - bold + 255) / 256
}

/// Face codes from here up are faces of the shared stack (`sex_font::stack`).
const STACK: u8 = 200;

impl<'a> Faces<'a> {
    /// A face by its code: SANS, MONO, or 2 + a web font's index.
    fn face(&self, code: u8) -> &'a Font<'static> {
        match code {
            SANS => self.sans,
            MONO => self.mono,
            STACK.. => sex_font::stack::picked(code - STACK).unwrap_or(self.sans),
            n => self.web.get(n as usize - 2).unwrap_or(self.sans),
        }
    }

    /// The face a key draws with first.
    fn first(&self, font: FontKey) -> u8 {
        if font.face > 0 && (font.face as usize) <= self.web.len() { font.face + 1 } else if font.mono { MONO } else { SANS }
    }

    /// The glyph for `c`: from the requested face, else the built-in ones. Spaces that
    /// should not show are mapped to the space glyph.
    fn glyph(&self, c: char, font: FontKey) -> Option<(u8, GlyphId)> {
        let c = match c { '\u{A0}' | '\u{2002}' | '\u{2003}' | '\u{2009}' => ' ', '\u{2212}' => '-', c => c };
        let first = self.first(font);
        let (a, b) = if font.mono { (MONO, SANS) } else { (SANS, MONO) };
        for f in [first, a, b] {
            if let Some(g) = self.face(f).glyph(c as u32) { return Some((f, g)); }
        }
        // Scripts the built-in faces lack (Georgian, Greek, Hebrew, CJK): the shared stack.
        match sex_font::stack::pick(self.sans, c, font.bold) {
            Some((_, g, n)) if n > 0 => Some((STACK + n, g)),
            _ => None,
        }
    }

    /// Pen advances, in 1/256 pixel, for each character of `text`: what layout measures
    /// and where painting puts glyphs.
    fn advances(&self, text: &str, font: FontKey, mut each: impl FnMut(char, Option<(u8, GlyphId)>, i32)) -> i32 {
        let size = (Fonts::draw_size(font.size) * 64) as u32;
        let scale = |v: i32| if font.size > MAX_SIZE { v * font.size / MAX_SIZE } else { v };
        let bold = if font.bold { font.size * 256 / 24 } else { 0 };
        let mut pen = 0;
        let mut prev: Option<(u8, GlyphId)> = None;
        for c in text.chars() {
            if c == '\u{AD}' || c == '\u{200B}' || c == '\u{200C}' || c == '\u{200D}' || c == '\u{FE0F}' { continue; }
            let g = self.glyph(c, font);
            let adv = match g {
                Some((f, id)) => {
                    let face = self.face(f);
                    let kern = match prev { Some((pf, pid)) if pf == f => face.kerning(pid, id, size), _ => 0 };
                    pen += scale(kern);
                    scale(face.advance(id, size)) + bold
                }
                None => font.size * 256 * 6 / 10,
            };
            each(c, g, pen);
            pen += adv;
            prev = g;
        }
        pen
    }
}

impl Host for Fonts {
    fn text_width(&self, text: &str, font: FontKey) -> i32 {
        if text.is_empty() { return 0; }
        if text.len() <= TEXT_WIDTH_MAX_LEN {
            let hash = hash_font_text(text, font);
            let slot = (hash as usize) & (TEXT_WIDTH_SLOTS - 1);
            {
                let cache = self.width_cache.borrow();
                if let Some((h, f, ref s, w)) = cache[slot] {
                    if h == hash && f == font && s == text {
                        return w;
                    }
                }
            }
            let mut any = false;
            let pen = self.advances(text, font, |_, _, _| any = true);
            let bold = if font.bold && any { font.size * 256 / 24 } else { 0 };
            let w = (pen - bold + 255) / 256;
            self.width_cache.borrow_mut()[slot] = Some((hash, font, String::from(text), w));
            return w;
        }
        // Synthetic bold widens each glyph's advance; the last one needs no room after it.
        let mut any = false;
        let pen = self.advances(text, font, |_, _, _| any = true);
        let bold = if font.bold && any { font.size * 256 / 24 } else { 0 };
        (pen - bold + 255) / 256
    }
    fn metrics(&self, font: FontKey) -> (i32, i32) {
        let size = (Self::draw_size(font.size) * 64) as u32;
        let faces = self.faces();
        let face = faces.face(faces.first(font));
        let up = |v: i32| (v * font.size.max(1) / Self::draw_size(font.size) + 255) / 256;
        (up(face.ascender(size)), up(-face.descender(size)))
    }
    fn image_size(&self, src: &str) -> Option<(i32, i32)> {
        if let Some((_, _, size)) = self.svgs.iter().find(|(s, _, _)| s == src) { return Some(*size); }
        self.images.iter().find(|(s, _)| s == src).map(|(_, i)| (i.width as i32, i.height as i32))
    }
}

/// A clipped view onto a pixel buffer, scrolled by `scroll` page pixels.
pub struct Target<'a> {
    pub pixels: &'a mut [u32],
    pub width: i32,
    pub height: i32,
    /// Page y shown at the target's top row.
    pub scroll: i32,
    /// Words are premultiplied with alpha (a canvas), not opaque screen pixels.
    pub premul: bool,
    /// Target row where the page starts (room for a toolbar above).
    pub top: i32,
    /// Page rectangle (x, y, width, height) drawing is limited to, if any.
    pub clip: Option<[i32; 4]>,
    /// Words from one row to the next: `width`, or more when the target is a
    /// column of a wider buffer (the page beside the vertical tab strip).
    pub stride: i32,
}

/// Source-over onto a premultiplied word, alpha included (canvas surfaces).
fn blend_premul(dst: u32, src: u32, alpha: u32) -> u32 {
    if alpha == 0 { return dst; }
    let src = (src & 0x00FF_FFFF) | 0xFF00_0000;
    let mix = |s: u32| ((((src >> s) & 0xFF) * alpha + ((dst >> s) & 0xFF) * (255 - alpha) + 127) / 255) << s;
    mix(24) | mix(16) | mix(8) | mix(0)
}

fn blend(dst: u32, src: u32, alpha: u32) -> u32 {
    if alpha >= 255 { return src & 0x00FF_FFFF; }
    if alpha == 0 { return dst; }
    let mix = |s: u32| ((((src >> s) & 0xFF) * alpha + ((dst >> s) & 0xFF) * (255 - alpha) + 127) / 255) << s;
    mix(16) | mix(8) | mix(0)
}

impl Target<'_> {
    /// Screen pixels drawing may touch: x0, y0, x1, y1.
    fn bounds(&self) -> (i32, i32, i32, i32) {
        let (mut x0, mut y0, mut x1, mut y1) = (0, self.top, self.width, self.height);
        if let Some([cx, cy, cw, ch]) = self.clip {
            let cy = cy - self.scroll + self.top;
            x0 = x0.max(cx); y0 = y0.max(cy); x1 = x1.min(cx + cw); y1 = y1.min(cy + ch);
        }
        (x0, y0, x1, y1)
    }

    /// Fills a page rectangle, rounding its corners by `radius`, at `color`'s alpha.
    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32, radius: i32) {
        let a = color >> 24;
        if a == 0 || w <= 0 || h <= 0 { return; }
        let y = y - self.scroll + self.top;
        let (bx0, by0, bx1, by1) = self.bounds();
        let (x0, y0) = (x.max(bx0), y.max(by0));
        let (x1, y1) = ((x + w).min(bx1), (y + h).min(by1));
        if x0 >= x1 || y0 >= y1 { return; }
        let r = radius.min(w / 2).min(h / 2).max(0);
        let opaque_rgb = color & 0x00FF_FFFF;
        let premul = self.premul;
        if r == 0 {
            if a == 255 && !premul {
                let (ux0, ux1) = (x0 as usize, x1 as usize);
                for py in y0..y1 {
                    let row = (py * self.stride) as usize;
                    self.pixels[row + ux0..row + ux1].fill(opaque_rgb);
                }
            } else if !premul {
                let (ux0, ux1) = (x0 as usize, x1 as usize);
                for py in y0..y1 {
                    let row = (py * self.stride) as usize;
                    for p in &mut self.pixels[row + ux0..row + ux1] {
                        *p = blend(*p, color, a);
                    }
                }
            } else {
                let (ux0, ux1) = (x0 as usize, x1 as usize);
                for py in y0..y1 {
                    let row = (py * self.stride) as usize;
                    for p in &mut self.pixels[row + ux0..row + ux1] {
                        *p = blend_premul(*p, color, a);
                    }
                }
            }
            return;
        }
        let mid_y0 = (y + r).clamp(y0, y1);
        let mid_y1 = (y + h - r).clamp(mid_y0, y1);
        let left_x1 = (x + r).clamp(x0, x1);
        let right_x0 = (x + w - r).clamp(left_x1, x1);
        for py in y0..y1 {
            let row = (py * self.stride) as usize;
            if py >= mid_y0 && py < mid_y1 {
                let (ux0, ux1) = (x0 as usize, x1 as usize);
                if a == 255 && !premul {
                    self.pixels[row + ux0..row + ux1].fill(opaque_rgb);
                } else if !premul {
                    for p in &mut self.pixels[row + ux0..row + ux1] { *p = blend(*p, color, a); }
                } else {
                    for p in &mut self.pixels[row + ux0..row + ux1] { *p = blend_premul(*p, color, a); }
                }
                continue;
            }
            let dy = if py < y + r { y + r - py } else { py - (y + h - r) + 1 };
            // Left corner arc.
            for px in x0..left_x1 {
                let dx = x + r - px;
                let cover = corner_cover(dx, dy, r);
                if cover == 0 { continue; }
                let p = &mut self.pixels[row + px as usize];
                *p = if premul { blend_premul(*p, color, a * cover / 16) } else { blend(*p, color, a * cover / 16) };
            }
            // Flat middle span between corners.
            if left_x1 < right_x0 {
                let (ux0, ux1) = (left_x1 as usize, right_x0 as usize);
                if a == 255 && !premul {
                    self.pixels[row + ux0..row + ux1].fill(opaque_rgb);
                } else if !premul {
                    for p in &mut self.pixels[row + ux0..row + ux1] { *p = blend(*p, color, a); }
                } else {
                    for p in &mut self.pixels[row + ux0..row + ux1] { *p = blend_premul(*p, color, a); }
                }
            }
            // Right corner arc.
            for px in right_x0..x1 {
                let dx = px - (x + w - r) + 1;
                let cover = corner_cover(dx, dy, r);
                if cover == 0 { continue; }
                let p = &mut self.pixels[row + px as usize];
                *p = if premul { blend_premul(*p, color, a * cover / 16) } else { blend(*p, color, a * cover / 16) };
            }
        }
    }

    /// Blends a coverage bitmap. `smear` thickens strokes (synthetic bold); `slant`
    /// is the bitmap row of the baseline when rows above it lean right (synthetic italic).
    fn coverage(&mut self, x: i32, y: i32, w: usize, h: usize, bits: &[u8], color: u32, smear: i32, slant: Option<i32>) {
        let a = color >> 24;
        if a == 0 || w == 0 || h == 0 { return; }
        let (bx0, by0, bx1, by1) = self.bounds();
        let gy0 = (by0 - y).max(0);
        let gy1 = (by1 - y).min(h as i32);
        if gy0 >= gy1 { return; }
        let premul = self.premul;
        if smear == 0 {
            for gy in gy0..gy1 {
                let py = y + gy;
                let rx = x + slant.map_or(0, |base| (((base - gy) * 13) >> 6) - ((base * 13) >> 7));
                let gx0 = (bx0 - rx).max(0);
                let gx1 = (bx1 - rx).min(w as i32);
                if gx0 >= gx1 { continue; }
                let row = (py * self.stride) as usize;
                let brow = gy as usize * w;
                if !premul {
                    for gx in gx0..gx1 {
                        let c = bits[brow + gx as usize] as u32;
                        if c == 0 { continue; }
                        let p = &mut self.pixels[row + (rx + gx) as usize];
                        *p = blend(*p, color, c * a / 255);
                    }
                } else {
                    for gx in gx0..gx1 {
                        let c = bits[brow + gx as usize] as u32;
                        if c == 0 { continue; }
                        let p = &mut self.pixels[row + (rx + gx) as usize];
                        *p = blend_premul(*p, color, c * a / 255);
                    }
                }
            }
            return;
        }
        for gy in gy0..gy1 {
            let py = y + gy;
            let rx = x + slant.map_or(0, |base| (((base - gy) * 13) >> 6) - ((base * 13) >> 7));
            let gx0 = (bx0 - rx).max(0);
            let gx1 = (bx1 - rx).min(w as i32 + smear);
            if gx0 >= gx1 { continue; }
            let row = (py * self.stride) as usize;
            let brow = gy as usize * w;
            for gx in gx0..gx1 {
                let mut c = 0u32;
                let s0 = (gx - (w as i32 - 1)).max(0);
                let s1 = smear.min(gx);
                for s in s0..=s1 {
                    c = c.max(bits[brow + (gx - s) as usize] as u32);
                }
                if c == 0 { continue; }
                let p = &mut self.pixels[row + (rx + gx) as usize];
                *p = if premul { blend_premul(*p, color, c * a / 255) } else { blend(*p, color, c * a / 255) };
            }
        }
    }
}

/// Sixteenths of pixel (`dx`, `dy`) covered by a quarter circle of radius `r`;
/// `dx`/`dy` count pixels from the corner's centre outwards, starting at 1.
fn corner_cover(dx: i32, dy: i32, r: i32) -> u32 {
    let mut n = 0;
    let r2 = (r * 8) * (r * 8);
    for sy in 0..4 {
        for sx in 0..4 {
            // Sample centres in 1/8 pixel, measured from the circle's centre.
            let fx = (dx - 1) * 8 + sx * 2 + 1;
            let fy = (dy - 1) * 8 + sy * 2 + 1;
            if fx * fx + fy * fy <= r2 { n += 1; }
        }
    }
    n
}

/// Counters from a [`paint_stats`] pass, for telemetry and culling tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaintStats {
    pub total: usize,
    pub drawn: usize,
    pub culled_vertical: usize,
    pub culled_horizontal: usize,
    pub culled_clip: usize,
}

#[inline]
fn intersect_rect(a: [i32; 4], b: [i32; 4]) -> Option<[i32; 4]> {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
    (x0 < x1 && y0 < y1).then_some([x0, y0, x1 - x0, y1 - y0])
}

/// Paints `page` into `target`. `focus` outlines that link.
pub fn paint(page: &Page, fonts: &mut Fonts, target: &mut Target, focus: Option<usize>) {
    let _ = paint_stats(page, fonts, target, focus);
}

/// Paints `page` into `target` and overlays any Find-in-Page match highlights.
pub fn paint_with_find(
    page: &Page,
    fonts: &mut Fonts,
    target: &mut Target,
    focus: Option<usize>,
    find: Option<&FindState>,
) -> PaintStats {
    let stats = paint_stats(page, fonts, target, focus);
    if let Some(state) = find {
        paint_find_highlights(state, target);
    }
    stats
}

/// Paints `page` into `target`, culling off-screen and outside-dirty-rect items, and
/// returns culling statistics. Respects `target.clip` as a dirty rect when set.
pub fn paint_stats(page: &Page, fonts: &mut Fonts, target: &mut Target, focus: Option<usize>) -> PaintStats {
    let mut stats = PaintStats { total: page.items.len(), ..PaintStats::default() };
    let bg = page.background;
    let (bx0, by0, bx1, by1) = target.bounds();
    let (cx0, cy0) = (bx0.max(0), by0.max(0));
    let (cx1, cy1) = (bx1.min(target.width), by1.min(target.height));
    if cx0 >= cx1 || cy0 >= cy1 {
        stats.culled_clip = page.items.len();
        return stats;
    }
    let bg_rgb = bg & 0x00FF_FFFF;
    let (ux0, ux1) = (cx0 as usize, cx1 as usize);
    for y in cy0..cy1 {
        let row = (y * target.stride) as usize;
        target.pixels[row + ux0..row + ux1].fill(bg_rgb);
    }
    let page_x0 = cx0;
    let page_x1 = cx1;
    let page_y0 = cy0 + target.scroll - target.top;
    let page_y1 = cy1 + target.scroll - target.top;
    let view_page = [page_x0, page_y0, page_x1 - page_x0, page_y1 - page_y0];
    let outer = target.clip;
    let sticky = !page.item_sticky.is_empty();
    let turned = !page.item_transform.is_empty();
    let mut moved;
    let mut i = 0;
    while i < page.items.len() {
        // Rotated, scaled or skewed: the run of items under one transform paints apart.
        if turned && page.item_transform[i] != 0 {
            let k = page.item_transform[i];
            let end = (i..page.items.len()).find(|&j| page.item_transform[j] != k).unwrap_or(page.items.len());
            paint_turned(page, fonts, target, i..end, page.transforms[k as usize], outer);
            stats.drawn += end - i;
            i = end;
            continue;
        }
        let idx = i;
        let item = &page.items[idx];
        i += 1;
        // A sticky box's items follow the scroll.
        let dy = if sticky { page.sticky_shift(idx, target.scroll) } else { 0 };
        let item = if dy != 0 { moved = item.clone(); moved.offset(0, dy); &moved } else { item };
        let (a, b) = item.vertical_span();
        if b <= page_y0 || a >= page_y1 {
            stats.culled_vertical += 1;
            continue;
        }
        let horiz_off = match item {
            Item::Rect { x, w, .. } | Item::Image { x, w, .. } => *w <= 0 || *x + *w <= page_x0 || *x >= page_x1,
            Item::Bullet { x, size, .. } => *size <= 0 || *x + *size <= page_x0 || *x >= page_x1,
            Item::Text { x, .. } => *x >= page_x1,
        };
        if horiz_off {
            stats.culled_horizontal += 1;
            continue;
        }
        let item_clip = match (page.clip_of(idx), outer) {
            (Some(ic), Some(oc)) => match intersect_rect(ic, oc) {
                Some(r) => Some(r),
                None => { stats.culled_clip += 1; continue; }
            },
            (Some(ic), None) => {
                if intersect_rect(ic, view_page).is_none() { stats.culled_clip += 1; continue; }
                Some(ic)
            }
            (None, oc) => oc,
        };
        target.clip = item_clip;
        draw_item(target, fonts, item, bg);
        stats.drawn += 1;
    }
    target.clip = outer;
    if let Some(l) = focus.and_then(|f| page.links.get(f)) {
        let ring = 0xFF0B_57D0;
        target.fill(l.x - 2, l.y - 1, l.w + 4, 2, ring, 0);
        target.fill(l.x - 2, l.y + l.h - 1, l.w + 4, 2, ring, 0);
        target.fill(l.x - 2, l.y - 1, 2, l.h + 2, ring, 0);
        target.fill(l.x + l.w, l.y - 1, 2, l.h + 2, ring, 0);
    }
    stats
}

/// The page rectangle an item covers: x0, y0, x1, y1.
fn item_extent(fonts: &mut Fonts, item: &Item) -> (i32, i32, i32, i32) {
    match item {
        Item::Rect { x, y, w, h, .. } | Item::Image { x, y, w, h, .. } => (*x, *y, x + w, y + h),
        Item::Bullet { x, y, size, .. } => (*x, *y, x + size, y + size),
        Item::Text { x, baseline, font, text, .. } => (*x, baseline - font.size * 5 / 4, x + fonts.text_width(text, *font), baseline + font.size / 2),
    }
}

/// Paints items `run` (one rotated, scaled or skewed box's) into a layer of their own,
/// then maps it onto the target through `m` with bilinear sampling. Only the part of the
/// layer that lands in view is drawn.
fn paint_turned(page: &Page, fonts: &mut Fonts, target: &mut Target, run: core::ops::Range<usize>, m: [f32; 6], outer: Option<[i32; 4]>) {
    let [a, b, c, d, e, f] = m;
    let det = a * d - b * c;
    if det.abs() < 1e-6 { return; }
    let inv = [d / det, -b / det, -c / det, a / det];
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for item in &page.items[run.clone()] {
        let (p, q, r, s) = item_extent(fonts, item);
        x0 = x0.min(p); y0 = y0.min(q); x1 = x1.max(r); y1 = y1.max(s);
    }
    if x0 >= x1 || y0 >= y1 { return; }
    let map = |x: f32, y: f32| (a * x + c * y + e, b * x + d * y + f);
    let unmap = |x: f32, y: f32| { let (x, y) = (x - e, y - f); (inv[0] * x + inv[2] * y, inv[1] * x + inv[3] * y) };
    // Where the layer lands on the page, cut to the view (and the outer clip).
    let corners = [map(x0 as f32, y0 as f32), map(x1 as f32, y0 as f32), map(x0 as f32, y1 as f32), map(x1 as f32, y1 as f32)];
    let (vx0, vy0, vx1, vy1) = target.bounds();
    let to_page = |v: i32| v + target.scroll - target.top;
    let (mut px0, mut py0, mut px1, mut py1) = (vx0 as f32, to_page(vy0) as f32, vx1 as f32, to_page(vy1) as f32);
    if let Some([cx, cy, cw, ch]) = outer { px0 = px0.max(cx as f32); py0 = py0.max(cy as f32); px1 = px1.min((cx + cw) as f32); py1 = py1.min((cy + ch) as f32); }
    let dx0 = libm::floorf(corners.iter().map(|p| p.0).fold(f32::MAX, f32::min).max(px0)) as i32;
    let dx1 = libm::ceilf(corners.iter().map(|p| p.0).fold(f32::MIN, f32::max).min(px1)) as i32;
    let dy0 = libm::floorf(corners.iter().map(|p| p.1).fold(f32::MAX, f32::min).max(py0)) as i32;
    let dy1 = libm::ceilf(corners.iter().map(|p| p.1).fold(f32::MIN, f32::max).min(py1)) as i32;
    if dx0 >= dx1 || dy0 >= dy1 { return; }
    // The layer pixels those page pixels come from.
    let back = [unmap(dx0 as f32, dy0 as f32), unmap(dx1 as f32, dy0 as f32), unmap(dx0 as f32, dy1 as f32), unmap(dx1 as f32, dy1 as f32)];
    let sx0 = (libm::floorf(back.iter().map(|p| p.0).fold(f32::MAX, f32::min)) as i32 - 1).max(x0);
    let sx1 = (libm::ceilf(back.iter().map(|p| p.0).fold(f32::MIN, f32::max)) as i32 + 1).min(x1);
    let sy0 = (libm::floorf(back.iter().map(|p| p.1).fold(f32::MAX, f32::min)) as i32 - 1).max(y0);
    let sy1 = (libm::ceilf(back.iter().map(|p| p.1).fold(f32::MIN, f32::max)) as i32 + 1).min(y1);
    let (sw, sh) = (sx1 - sx0, sy1 - sy0);
    // A layer bigger than this is not drawn (a huge scale-down of a huge box).
    if sw <= 0 || sh <= 0 || sw as i64 * sh as i64 > 16 << 20 { return; }
    let mut layer = alloc::vec![0u32; (sw * sh) as usize];
    {
        let mut t = Target { pixels: &mut layer, width: sw, height: sh, scroll: 0, top: 0, premul: true, clip: None, stride: sw };
        for i in run.clone() {
            let mut item = page.items[i].clone();
            item.offset(-sx0, -sy0);
            t.clip = page.clip_of(i).map(|[x, y, w, h]| [x - sx0, y - sy0, w, h]);
            draw_item(&mut t, fonts, &item, 0);
        }
    }
    let at = |x: i32, y: i32| if x < 0 || y < 0 || x >= sw || y >= sh { 0 } else { layer[(y * sw + x) as usize] };
    for py in dy0..dy1 {
        let ty = py - target.scroll + target.top;
        let row = (ty * target.stride) as usize;
        for px in dx0..dx1 {
            let (u, v) = unmap(px as f32 + 0.5, py as f32 + 0.5);
            let (u, v) = (u - sx0 as f32 - 0.5, v - sy0 as f32 - 0.5);
            let (iu, iv) = (libm::floorf(u) as i32, libm::floorf(v) as i32);
            if iu < -1 || iv < -1 || iu >= sw || iv >= sh { continue; }
            let (fu, fv) = (((u - iu as f32) * 256.0) as u32, ((v - iv as f32) * 256.0) as u32);
            let (p00, p10, p01, p11) = (at(iu, iv), at(iu + 1, iv), at(iu, iv + 1), at(iu + 1, iv + 1));
            if p00 | p10 | p01 | p11 == 0 { continue; }
            let lerp = |s: u32| {
                let ch = |p: u32| (p >> s) & 0xFF;
                let top = ch(p00) * (256 - fu) + ch(p10) * fu;
                let low = ch(p01) * (256 - fu) + ch(p11) * fu;
                ((top * (256 - fv) + low * fv) >> 16) & 0xFF
            };
            let (sa, sr, sg, sb) = (lerp(24), lerp(16), lerp(8), lerp(0));
            if sa == 0 { continue; }
            let dst = &mut target.pixels[row + px as usize];
            let mix = |d: u32, s: u32| (s + d * (255 - sa) / 255).min(255);
            *dst = mix((*dst >> 16) & 0xFF, sr) << 16 | mix((*dst >> 8) & 0xFF, sg) << 8 | mix(*dst & 0xFF, sb);
        }
    }
}

/// Draws one item.
fn draw_item(target: &mut Target, fonts: &mut Fonts, item: &Item, bg: u32) {
        match item {
            Item::Rect { x, y, w, h, color, radius } => target.fill(*x, *y, *w, *h, *color, *radius),
            Item::Bullet { x, y, size, color, kind } => match kind {
                Bullet::Disc => target.fill(*x, *y, *size, *size, *color, *size / 2),
                Bullet::Square => target.fill(*x, *y, *size, *size, *color, 0),
                Bullet::Circle => {
                    target.fill(*x, *y, *size, *size, *color, *size / 2);
                    let t = (*size / 4).max(1);
                    target.fill(*x + t, *y + t, *size - 2 * t, *size - 2 * t, bg, (*size - 2 * t) / 2);
                }
            },
            Item::Image { x, y, w, h, src, alt, pixelated } => image(target, fonts, *x, *y, *w, *h, src, alt, *pixelated),
            Item::Text { x, baseline, font, color, text, underline, strike } => {
                let width = text_run_measured(target, fonts, *x, *baseline, *font, *color, text);
                if *underline || *strike {
                    let thick = (font.size / 14).max(1);
                    if *underline { target.fill(*x, *baseline + (font.size / 8).max(1), width, thick, *color, 0); }
                    if *strike { target.fill(*x, *baseline - font.size * 3 / 10, width, thick, *color, 0); }
                }
            }
        }
}

/// Draws only the pictures named in `changed` (canvases that drew) over the last frame,
/// when each is opaque and so covers what was under it. False when that can't stand in
/// for a full `frame`. The page sits in window columns `x` .. `x + w` (beside the
/// vertical tab strip, or in one half of a split view).
pub fn repaint_pictures(page: &Page, fonts: &mut Fonts, pixels: &mut [u32], width: i32, height: i32, scroll: i32, x: i32, w: i32, changed: &[String]) -> bool {
    // Sticky boxes move with the scroll and turned boxes paint as layers: only a whole frame does those.
    if !page.item_sticky.is_empty() || !page.item_transform.is_empty() { return false; }
    let Some(mut t) = column(pixels, width, height, scroll, x, w) else { return false };
    let (top, bottom) = (scroll, scroll + height - BAR);
    let mut items: Vec<(i32, i32, i32, i32, &str, bool, Option<[i32; 4]>)> = Vec::new();
    for (i, item) in page.items.iter().enumerate() {
        let Item::Image { x, y, w, h, src, pixelated, .. } = item else { continue };
        if !changed.iter().any(|c| c == src) || y + h <= top || *y >= bottom { continue; }
        // Anything painted later over the picture (a block pulled up by a negative
        // margin, say) would be lost: draw the whole frame then.
        let over = page.items[i + 1..].iter().any(|later| {
            let (a, b) = later.vertical_span();
            if b <= *y || a >= y + h { return false; }
            match later {
                Item::Rect { x: lx, w: lw, .. } | Item::Image { x: lx, w: lw, .. } => *lx < x + w && lx + lw > *x,
                Item::Bullet { x: lx, size, .. } => *lx < x + w && lx + size > *x,
                // A run's width isn't kept: any text starting left of the picture's
                // right edge may reach it.
                Item::Text { x: lx, .. } => *lx < x + w,
            }
        });
        if over { return false; }
        items.push((*x, *y, *w, *h, src.as_str(), *pixelated, page.clip_of(i)));
    }
    let opaque = |src: &str| fonts.images.iter().find(|(s, _)| s == src).is_some_and(|(_, img)| img.pixels.iter().all(|p| p >> 24 == 255));
    if !items.iter().all(|i| opaque(i.4)) { return false; }
    for (x, y, w, h, src, pixelated, clip) in items { t.clip = clip; image(&mut t, fonts, x, y, w, h, src, "", pixelated); }
    true
}

/// A target for window columns `x` .. `x + w` under the default bar, `None` when that is empty.
pub fn column(pixels: &mut [u32], width: i32, height: i32, scroll: i32, x: i32, w: i32) -> Option<Target<'_>> {
    column_below(pixels, width, height, scroll, x, w, BAR)
}

/// A target for window columns `x` .. `x + w` below `top` pixels of chrome, `None` when empty.
pub fn column_below(pixels: &mut [u32], width: i32, height: i32, scroll: i32, x: i32, w: i32, top: i32) -> Option<Target<'_>> {
    let x = x.clamp(0, width);
    let w = w.clamp(0, width - x);
    if w == 0 { return None; }
    Some(Target { pixels: &mut pixels[x as usize..], width: w, height, scroll, top, premul: false, clip: None, stride: width })
}

fn image(target: &mut Target, fonts: &mut Fonts, x: i32, y: i32, w: i32, h: i32, src: &str, alt: &str, pixelated: bool) {
    let Some((_, img)) = fonts.images.iter().find(|(s, _)| s == src) else {
        if src.starts_with("canvas:") { return; }
        // A video with no picture yet is black, as in other browsers.
        if src.starts_with("video:") { target.fill(x, y, w, h, 0xFF00_0000, 0); return; }
        target.fill(x, y, w, h, 0xFFF1_F3F4, 0);
        target.fill(x, y, w, 1, 0xFFC4_C7C5, 0);
        target.fill(x, y + h - 1, w, 1, 0xFFC4_C7C5, 0);
        target.fill(x, y, 1, h, 0xFFC4_C7C5, 0);
        target.fill(x + w - 1, y, 1, h, 0xFFC4_C7C5, 0);
        if !alt.is_empty() && h > 16 {
            let font = FontKey { size: 13, bold: false, italic: false, mono: false, face: 0 };
            text_run(target, fonts, x + 4, y + 15, font, 0xFF5F_6368, alt);
        }
        return;
    };
    paint_image_as(target, img, x, y, w, h, pixelated);
}

/// Scales a decoded picture into the target with the same filtering as page images.
pub fn paint_image(target: &mut Target, img: &Image, x: i32, y: i32, w: i32, h: i32) {
    paint_image_as(target, img, x, y, w, h, false);
}

fn paint_image_as(target: &mut Target, img: &Image, x: i32, y: i32, w: i32, h: i32, pixelated: bool) {
    let (iw, ih) = (img.width as i64, img.height as i64);
    if iw == 0 || ih == 0 || w <= 0 || h <= 0 { return; }
    let sy0 = y - target.scroll + target.top;
    let (bx0, by0, bx1, by1) = target.bounds();
    let ty0 = sy0.max(by0);
    let ty1 = (sy0 + h).min(by1);
    let tx0 = x.max(bx0);
    let tx1 = (x + w).min(bx1);
    if tx0 >= tx1 || ty0 >= ty1 { return; }
    let premul = target.premul;
    let w64 = w as i64;
    // A scaled picture is filtered (videos, canvases, photos) unless the page asks
    // for hard pixels.
    if !pixelated && (w64 != iw || h as i64 != ih) {
        let columns: Vec<_> = (tx0..tx1).map(|tx| filter_axis(tx - x, iw, w)).collect();
        for ty in ty0..ty1 {
            let (y0, y1, fy) = filter_axis(ty - sy0, ih, h);
            let row0 = &img.pixels[y0 * img.width..][..img.width];
            let row1 = &img.pixels[y1 * img.width..][..img.width];
            let start = (ty * target.stride + tx0) as usize;
            for (dst, &(x0, x1, fx)) in target.pixels[start..].iter_mut().zip(&columns) {
                let src = filtered_pixel([row0[x0], row0[x1], row1[x0], row1[x1]], fx, fy);
                *dst = if premul { blend_premul(*dst, src, src >> 24) } else { blend(*dst, src, src >> 24) };
            }
        }
        return;
    }
    if w64 == iw {
        let sx_off = (tx0 - x) as usize;
        let span = (tx1 - tx0) as usize;
        for ty in ty0..ty1 {
            let srow = ((ty - sy0) as i64 * ih / h as i64) as usize * img.width + sx_off;
            let row = (ty * target.stride) as usize + tx0 as usize;
            let src_slice = &img.pixels[srow..srow + span];
            let dst_slice = &mut target.pixels[row..row + span];
            if !premul {
                for (dst, &s) in dst_slice.iter_mut().zip(src_slice.iter()) {
                    let a = s >> 24;
                    if a == 255 { *dst = s & 0x00FF_FFFF; }
                    else if a != 0 { *dst = blend(*dst, s, a); }
                }
            } else {
                for (dst, &s) in dst_slice.iter_mut().zip(src_slice.iter()) {
                    *dst = blend_premul(*dst, s, s >> 24);
                }
            }
        }
        return;
    }
    let start_num = (tx0 - x) as i64 * iw;
    let sx_start = (start_num / w64) as usize;
    let rem_start = start_num % w64;
    let step_q = (iw / w64) as usize;
    let step_r = iw % w64;
    for ty in ty0..ty1 {
        let srow = ((ty - sy0) as i64 * ih / h as i64) as usize * img.width;
        let row = (ty * target.stride) as usize;
        let mut sx = sx_start;
        let mut rem = rem_start;
        if !premul {
            for tx in tx0..tx1 {
                let s = img.pixels[srow + sx];
                let a = s >> 24;
                if a == 255 {
                    target.pixels[row + tx as usize] = s & 0x00FF_FFFF;
                } else if a != 0 {
                    let p = &mut target.pixels[row + tx as usize];
                    *p = blend(*p, s, a);
                }
                sx += step_q;
                rem += step_r;
                if rem >= w64 { rem -= w64; sx += 1; }
            }
        } else {
            for tx in tx0..tx1 {
                let s = img.pixels[srow + sx];
                let p = &mut target.pixels[row + tx as usize];
                *p = blend_premul(*p, s, s >> 24);
                sx += step_q;
                rem += step_r;
                if rem >= w64 { rem -= w64; sx += 1; }
            }
        }
    }
}

// Map destination pixel centers to source centers in 8-bit fixed point.
fn filter_axis(offset: i32, source: i64, dest: i32) -> (usize, usize, u32) {
    let pos = (((2 * offset as i64 + 1) * source * 128 / dest as i64) - 128)
        .clamp(0, (source - 1) * 256);
    let lo = pos / 256;
    (lo as usize, (lo + 1).min(source - 1) as usize, (pos % 256) as u32)
}

fn filtered_pixel(taps: [u32; 4], fx: u32, fy: u32) -> u32 {
    let mut weights = [(256 - fx) * (256 - fy), fx * (256 - fy), (256 - fx) * fy, fx * fy];
    // Video frames and JPEGs have full coverage. Fixed-point normalization saves
    // three variable divisions per output pixel and keeps the same rounding.
    if taps[0] & taps[1] & taps[2] & taps[3] >= 0xff00_0000 {
        let channel = |shift: u32| -> u32 {
            let total: u32 = (0..4).map(|i| ((taps[i] >> shift) & 255) * weights[i]).sum();
            (total + 32768) >> 16
        };
        return 0xff00_0000 | (channel(16) << 16) | (channel(8) << 8) | channel(0);
    }
    // Weight colors by coverage so a transparent texel cannot introduce a fringe.
    for (weight, pixel) in weights.iter_mut().zip(taps) { *weight *= pixel >> 24; }
    let sum: u32 = weights.iter().sum();
    if sum == 0 { return 0; }
    let alpha = (sum + 32768) >> 16;
    let channel = |shift: u32| -> u32 {
        let total: u32 = (0..4).map(|i| ((taps[i] >> shift) & 255) * weights[i]).sum();
        (total + sum / 2) / sum
    };
    (alpha << 24) | (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// Draws `text` with its pen starting at page (`x`, `baseline`).
pub fn text_run(target: &mut Target, fonts: &mut Fonts, x: i32, baseline: i32, font: FontKey, color: u32, text: &str) {
    let _ = text_run_measured(target, fonts, x, baseline, font, color, text);
}

/// Draws `text` with its pen starting at page (`x`, `baseline`) and returns its advance width.
fn text_run_measured(target: &mut Target, fonts: &mut Fonts, x: i32, baseline: i32, font: FontKey, color: u32, text: &str) -> i32 {
    let screen_base = baseline - target.scroll + target.top;
    let size = Fonts::draw_size(font.size);
    let (bx0, by0, bx1, by1) = target.bounds();
    if screen_base + font.size < by0 || screen_base - font.size * 2 > by1 || x >= bx1 {
        return fonts.text_width(text, font);
    }
    let pad = 2 + size / 6;
    let (asc, desc) = fonts.metrics(FontKey { size, ..font });
    let h = (asc + desc + 2 * pad).min(255) as usize;
    let smear = if font.bold { if font.size >= 28 { 2 } else { 1 } } else { 0 };
    let mut glyphs = core::mem::take(&mut fonts.glyph_scratch);
    glyphs.clear();
    let mut any = false;
    let pen = fonts.advances(text, font, |c, g, pen| {
        any = true;
        if let Some((f, id)) = g {
            if !c.is_whitespace() { glyphs.push((f, id, c, pen)); }
        }
    });
    let bold_extra = if font.bold && any { font.size * 256 / 24 } else { 0 };
    let width = (pen - bold_extra + 255) / 256;
    let x256 = x * 256;
    let size64 = (size * 64) as u32;
    let slant = font.italic.then_some(asc + pad);
    let italic_pad = if font.italic { ((asc + pad) * 13) >> 6 } else { 0 };
    for &(f, id, c, gpen) in &glyphs {
        let at = x256 + gpen;
        let gx = (at >> 8) - pad;
        let face = fonts.faces().face(f);
        let adv = (face.advance(id, size64) + 255) / 256;
        let w = (adv + 2 * pad).clamp(1, 255) as usize;
        if gx + w as i32 + smear + italic_pad <= bx0 || gx - italic_pad >= bx1 { continue; }
        let phase = ((at & 255) / 64) as u8;
        let key = Key { font: f, scalar: c as u32, size: size as u16, phase, w: w as u8, h: h as u8 };
        let (sans, mono, web, acc) = (&fonts.sans, &fonts.mono, &fonts.web, &mut fonts.acc);
        let face = Faces { sans, mono, web }.face(f);
        let bits = fonts.cache.get(key, |out| {
            face.draw(id, size64, pad * 256 + phase as i32 * 64, (pad + asc) * 256, w, h, acc, out)
        });
        let Some(bits) = bits else { continue };
        target.coverage(gx, screen_base - asc - pad, w, h, bits, color, smear, slant);
    }
    fonts.glyph_scratch = glyphs;
    width
}

impl Fonts {
    /// Decodes the picture `src` from `bytes` (fitted within `max_w` x `max_h`) and keeps it
    /// for layout and painting.
    pub fn add_picture(&mut self, src: &str, bytes: &[u8], max_w: usize, max_h: usize) {
        let Some(img) = decode_image(bytes, max_w, max_h) else { return };
        if svg::is_svg(bytes) {
            if let Ok(text) = core::str::from_utf8(bytes) { self.svgs.push((String::from(src), alloc::rc::Rc::from(text), (img.width as i32, img.height as i32))); }
        }
        self.images.push((String::from(src), alloc::rc::Rc::new(img)));
        if self.moving.len() < MAX_MOVING && matches!(sex_image::sniff(bytes), Some(sex_image::Format::Gif | sex_image::Format::Webp)) {
            let Ok(animation) = sex_image::Animation::open(alloc::rc::Rc::from(bytes), &PICTURE_LIMITS) else { return };
            if animation.frames() < 2 { return; }
            let count = animation.width * animation.height;
            let mut canvas = Vec::new();
            if canvas.try_reserve_exact(count).is_err() { return; }
            canvas.resize(count, 0);
            self.moving.push(Moving { src: String::from(src), animation, canvas, fit: (max_w, max_h), due: 0, shown: 0 });
        }
    }

    /// Shows each animated picture's next frame when it is due, at `now` (ms).
    /// Returns whether any picture changed, and when the next frame is due.
    pub fn step_pictures(&mut self, now: u64) -> (bool, Option<u64>) {
        let (mut changed, mut next) = (false, None::<u64>);
        let Fonts { moving, images, frames_shown, .. } = self;
        moving.retain_mut(|m| {
            if now >= m.due {
                let frames = m.animation.frames() as u64;
                if m.animation.loops().is_some_and(|loops| m.shown >= frames * (loops as u64 + 1)) { return false; }
                let Ok(delay) = m.animation.next_into(&mut m.canvas) else { return false };
                let frame = Image { width: m.animation.width, height: m.animation.height, pixels: m.canvas.clone() };
                let Ok(frame) = frame.fit_within(m.fit.0, m.fit.1) else { return false };
                if let Some(slot) = images.iter_mut().find(|(s, _)| *s == m.src) { slot.1 = alloc::rc::Rc::new(frame); }
                m.shown += 1;
                *frames_shown += 1;
                // Browsers hold each frame at least 20 ms.
                m.due = now + (delay as u64).max(20);
                changed = true;
            }
            next = Some(next.map_or(m.due, |n| n.min(m.due)));
            true
        });
        (changed, next)
    }
}

/// Returns the encoded raster image carried in a data URL. Callers pass its
/// bytes to the same bounded image decoder used for network responses.
pub fn data_image_bytes(url: &str) -> Option<Vec<u8>> {
    let url = url.trim();
    if !url.get(..5)?.eq_ignore_ascii_case("data:") { return None; }
    let data = &url[5..];
    let (header, payload) = data.split_once(',')?;
    let payload = payload.split('#').next()?.as_bytes();
    if header.len() > 256 || payload.len() > 6 << 20 { return None; }
    let mut params = header.split(';');
    let mime = params.next()?.trim();
    let base64 = params.next_back().is_some_and(|s| s.eq_ignore_ascii_case("base64"));
    let mut unescaped = Vec::new();
    let payload = if payload.contains(&b'%') {
        let mut bytes = payload.iter().copied();
        while let Some(b) = bytes.next() {
            unescaped.push(if b == b'%' {
                let high = (bytes.next()? as char).to_digit(16)?;
                let low = (bytes.next()? as char).to_digit(16)?;
                ((high << 4) | low) as u8
            } else { b });
        }
        &unescaped
    } else { payload };
    let bytes = if base64 {
        if payload.len() > PICTURE_LIMITS.max_input_bytes.div_ceil(3) * 4 { return None; }
        sex_js::decode_base64(payload)?
    } else {
        if payload.len() > PICTURE_LIMITS.max_input_bytes { return None; }
        payload.to_vec()
    };
    if bytes.len() > PICTURE_LIMITS.max_input_bytes { return None; }
    let actual = match sex_image::sniff(&bytes) {
        Some(sex_image::Format::Png) => "image/png",
        Some(sex_image::Format::Jpeg) => "image/jpeg",
        Some(sex_image::Format::Gif) => "image/gif",
        Some(sex_image::Format::Webp) => "image/webp",
        None if is_avif(&bytes) => "image/avif",
        None => return None,
    };
    mime.eq_ignore_ascii_case(actual).then_some(bytes)
}

/// Decodes a picture for a page, shrunk to at most `max_w` x `max_h`.
pub fn decode_image(bytes: &[u8], max_w: usize, max_h: usize) -> Option<Image> {
    if svg::is_svg(bytes) {
        return svg::decode(core::str::from_utf8(bytes).ok()?, max_w, max_h);
    }
    if sex_image::sniff(bytes).is_none() && is_avif(bytes) {
        // Safety: set once at start, before any page loads; programs are single-threaded here.
        let decode = unsafe { AVIF_DECODER }?;
        return decode(bytes, max_w, max_h);
    }
    let limits = match sex_image::sniff(bytes) {
        Some(sex_image::Format::Jpeg | sex_image::Format::Png) => &STILL_PICTURE_LIMITS,
        _ => &PICTURE_LIMITS,
    };
    sex_image::decode(bytes, limits).ok()?.fit_within(max_w, max_h).ok()
}

/// Decodes an AVIF picture fitted within a box. sex-image does not read AV1, so a
/// program that links a video decoder (Web, through sex-media) hands one in.
pub type AvifDecoder = fn(&[u8], usize, usize) -> Option<Image>;
static mut AVIF_DECODER: Option<AvifDecoder> = None;

/// Sets the decoder [`decode_image`] uses for AVIF pictures.
pub fn set_avif_decoder(decode: AvifDecoder) {
    unsafe { AVIF_DECODER = Some(decode) };
}

/// Whether `bytes` start like an AVIF file: an ISO `ftyp` box whose major or a
/// compatible brand is `avif` (a still picture) or `avis` (a picture sequence).
pub fn is_avif(bytes: &[u8]) -> bool {
    if bytes.len() < 16 || &bytes[4..8] != b"ftyp" { return false; }
    let size = (u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize).clamp(16, bytes.len().min(256));
    let brand = |b: &[u8]| b == b"avif" || b == b"avis";
    brand(&bytes[8..12]) || bytes[16..size].chunks_exact(4).any(brand)
}

/// What a page's picture may be.
const PICTURE_LIMITS: sex_image::Limits = sex_image::Limits { max_width: 4096, max_height: 4096, max_pixels: 2_000_000, max_input_bytes: 4 << 20 };
// A 4K equirectangular sky or square 2K material fits in this many RGBA pixels.
const STILL_PICTURE_LIMITS: sex_image::Limits = sex_image::Limits { max_pixels: 4096 * 2048, ..PICTURE_LIMITS };

/// Retain the intrinsic dimensions of script-created still images while the document's
/// decoded pictures fit in 192 MiB. HTML layout can choose its own smaller paint size.
pub fn script_picture_fit(bytes: &[u8], retained_pixels: usize) -> Option<(usize, usize)> {
    let (format, w, h) = sex_image::dimensions(bytes).ok()?;
    if !matches!(format, sex_image::Format::Jpeg | sex_image::Format::Png) { return None; }
    let pixels = w.checked_mul(h)?;
    (pixels <= STILL_PICTURE_LIMITS.max_pixels && retained_pixels.checked_add(pixels)? <= 48 * 1024 * 1024)
        .then_some((w, h))
}


/// The whole window: modern chrome showing `bar_text` (the address, or what is being typed,
/// with a caret when `editing`), then `page` scrolled by `scroll`.
pub fn frame(page: &Page, fonts: &mut Fonts, pixels: &mut [u32], width: i32, height: i32, scroll: i32, focus: Option<usize>, bar_text: &str, editing: bool) {
    let (tab_label, omni_text) = if let Some((title, url)) = bar_text.split_once(" \u{2014} ") {
        (String::from(title), url)
    } else if !page.title.is_empty() {
        (page.title.clone(), bar_text)
    } else {
        let lbl = if bar_text.is_empty() { "New tab" } else { bar_text.trim_start_matches("https://").trim_start_matches("http://") };
        (String::from(lbl), bar_text)
    };
    let tabs = [tab_label];
    let chrome = Chrome {
        text: omni_text,
        editing,
        tabs: &tabs,
        active: 0,
        shields: Some((true, 0)),
        ..Chrome::default()
    };
    frame_with(page, fonts, pixels, width, height, scroll, focus, &chrome);
}

/// Find in page: the page rectangles (x, y, w, h) of each place `query` shows in the
/// page's text, in reading order, ignoring case, with the number of the match each
/// belongs to (a match across a line wrap has a rectangle on each line). Runs of
/// white space count as one space.
pub fn find_marks(page: &Page, fonts: &mut Fonts, query: &str) -> Vec<[i32; 5]> {
    let mut out = Vec::new();
    let q: Vec<char> = query.split_whitespace().collect::<Vec<_>>().join(" ").chars().flat_map(char::to_lowercase).collect();
    if q.is_empty() { return out; }
    // The page's text as one stream, lowercased, each char with its item and byte. Runs
    // on one line join as they sit (a gap reads as a space); a new line reads as a space,
    // so a phrase is found across a wrap.
    let mut chars: Vec<(char, usize, usize)> = Vec::new();
    let mut last: Option<(i32, i32)> = None;
    for (n, item) in page.items.iter().enumerate() {
        let Item::Text { x, baseline, font, text, .. } = item else { continue };
        if let Some((b, end)) = last {
            let gap = *baseline != b || *x > end + font.size / 8;
            if gap && chars.last().map_or(false, |c| c.0 != ' ') { chars.push((' ', usize::MAX, 0)); }
        }
        for (i, c) in text.char_indices() {
            for l in c.to_lowercase() {
                let l = if l.is_whitespace() { ' ' } else { l };
                if l == ' ' && chars.last().map_or(true, |c| c.0 == ' ') { continue; }
                chars.push((l, n, i));
            }
        }
        last = Some((*baseline, x + fonts.text_width(text, *font)));
    }
    let mut found = 0;
    let mut i = 0;
    while i + q.len() <= chars.len() {
        if !chars[i..i + q.len()].iter().map(|c| c.0).eq(q.iter().copied()) { i += 1; continue; }
        // One mark for each item the match touches.
        let mut k = i;
        while k < i + q.len() {
            let n = chars[k].1;
            if n == usize::MAX { k += 1; continue; }
            let mut e = k;
            while e + 1 < i + q.len() && chars[e + 1].1 == n { e += 1; }
            let Item::Text { x, baseline, font, text, .. } = &page.items[n] else { unreachable!() };
            let start = chars[k].2;
            let end = chars.get(e + 1).filter(|c| c.1 == n).map_or_else(|| text[chars[e].2..].chars().next().map_or(text.len(), |c| chars[e].2 + c.len_utf8()), |c| c.2);
            let x0 = x + fonts.text_width(&text[..start], *font);
            let w = fonts.text_width(&text[start..end], *font).max(2);
            out.push([x0 - 1, baseline - font.size + font.size / 8, w + 2, font.size * 5 / 4, found]);
            k = e + 1;
        }
        found += 1;
        if found >= 1000 { return out; }
        i += q.len();
    }
    out
}

#[cfg(test)]
mod strip_tests {
    use super::*;
    fn group(folded: bool) -> TabGroup { TabGroup { colour: GROUP_COLOURS[1], name: String::from("news"), folded } }

    #[test]
    fn a_group_label_comes_before_its_tabs_and_folding_hides_them() {
        let of = [None, Some(0), Some(0), None];
        assert_eq!(strip_slots(&of, &[group(false)]), [Slot::Tab(0), Slot::Group(0), Slot::Tab(1), Slot::Tab(2), Slot::Tab(3)]);
        assert_eq!(strip_slots(&of, &[group(true)]), [Slot::Tab(0), Slot::Group(0), Slot::Tab(3)]);
    }

    #[test]
    fn one_tab_in_a_group_still_shows_the_strip() {
        assert!(tab_chips(1000, &[Slot::Tab(0)], &[]).is_empty());
        let slots = strip_slots(&[Some(0)], &[group(false)]);
        let chips = tab_chips(1000, &slots, &[group(false)]);
        assert_eq!(chips.len(), 2);
        assert_eq!(chips[0], (6, 22 + 4 * 7));
        assert_eq!(chips[1].0, 6 + 22 + 4 * 7 + 2);
    }

    #[test]
    fn groups_are_named_for_their_site() {
        assert_eq!(group_name("https://www.news.example.com/a"), "example");
        assert_eq!(group_name("https://github.com/x"), "github");
        assert_eq!(group_name("http://10.0.2.2:8080/p/a"), "10.0.2.2");
        assert_eq!(group_name("about:blank"), "");
        assert_eq!(group_name("https://www.bbc.co.uk/news"), "bbc");
    }
}
