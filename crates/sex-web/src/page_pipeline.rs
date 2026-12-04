// SPDX-License-Identifier: GPL-3.0-only
//! Unified fast-path web pipeline (`#![no_std]` + `alloc`).
//!
//! Connects Waves 1–7 `sex-web` subsystems into a single cohesive [`PagePipeline`]:
//!
//! - **Pre-request fast path ([`PagePipeline::before_request`])**:
//!   1. Filters trackers and ad networks via [`DomainBlocker`] (`RequestAction::Block`).
//!   2. Applies declarative [`SiteCompatRules`] (short-URL rewriting, tracking query
//!      parameter stripping, `User-Agent` / consent hints, Qupid media-handoff detection).
//!   3. Checks the bounded LRU [`AssetCache`] for an instant [`RequestAction::CacheHit`]
//!      or conditional `If-None-Match` [`RequestAction::Revalidate`].
//! - **Document processing fast path ([`PagePipeline::process_document`])**:
//!   1. Detects YouTube/SPA media pages via [`extract_yt_player_metadata`] and returns
//!      [`DocumentOutcome::NativeMedia`] ready for [`crate::mse_buffer::SourceBuffer`],
//!      [`crate::mse_buffer::AbrController`], or Qupid native handoff.
//!   2. When `prefer_reader` is requested, extracts a clean [`ReaderArticle`] via
//!      [`extract_reader_article`].
//!   3. Otherwise parses and prepares a standard [`PreparedPage`] DOM with live
//!      [`PipelineStats`].

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use sex_html::dom::Dom;

use crate::blocker::DomainBlocker;
use crate::cache::{parse_cache_control, AssetCache};
use crate::mse_buffer::QualityRung;
use crate::reader_mode::{extract_reader_article, ReaderArticle};
use crate::yt_compat::{
    extract_yt_player_metadata, ResolvedSiteCompat, SiteCompatRules, YtFormat, YtVideoInfo,
};

/// Default bounded byte budget for [`PagePipeline`]'s [`AssetCache`] (16 MiB).
pub const DEFAULT_CACHE_BUDGET_BYTES: usize = 16 * 1024 * 1024;

/// Default freshness window (5 minutes) when `Cache-Control` omits `max-age`.
pub const DEFAULT_CACHE_MAX_AGE_MS: u64 = 300_000;

/// Live end-to-end telemetry counters for [`PagePipeline`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PipelineStats {
    pub requests_seen: u64,
    pub blocked: u64,
    pub url_rewrites: u64,
    pub cache_hits: u64,
    pub cache_revalidations: u64,
    pub network_fetches: u64,
    pub documents_processed: u64,
    pub native_media_handoffs: u64,
    pub reader_extractions: u64,
    pub standard_pages: u64,
}

/// Decision returned by [`PagePipeline::before_request`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestAction {
    /// Request matched [`DomainBlocker`] and must be aborted immediately without I/O.
    Block,
    /// Fresh response served directly from [`AssetCache`].
    CacheHit {
        url: String,
        content_type: String,
        body: Rc<[u8]>,
        compat: Option<ResolvedSiteCompat>,
    },
    /// Cached entry is stale but carries an `ETag`; issue conditional `If-None-Match`.
    Revalidate {
        url: String,
        if_none_match: String,
        compat: Option<ResolvedSiteCompat>,
    },
    /// Proceed with a network fetch using the cleaned/rewritten `url` and optional `compat` hints.
    Fetch {
        url: String,
        compat: Option<ResolvedSiteCompat>,
    },
}

impl RequestAction {
    /// Returns `true` if the request was blocked by the privacy filter.
    #[inline]
    pub const fn is_blocked(&self) -> bool {
        matches!(self, RequestAction::Block)
    }

    /// Returns `true` if the request was satisfied directly from cache.
    #[inline]
    pub const fn is_cache_hit(&self) -> bool {
        matches!(self, RequestAction::CacheHit { .. })
    }

    /// Returns the effective (possibly rewritten) URL, or `None` if blocked.
    pub fn effective_url(&self) -> Option<&str> {
        match self {
            RequestAction::Block => None,
            RequestAction::CacheHit { url, .. }
            | RequestAction::Revalidate { url, .. }
            | RequestAction::Fetch { url, .. } => Some(url.as_str()),
        }
    }

    /// Returns the matched [`ResolvedSiteCompat`] policy, if any.
    pub fn compat(&self) -> Option<&ResolvedSiteCompat> {
        match self {
            RequestAction::Block => None,
            RequestAction::CacheHit { compat, .. }
            | RequestAction::Revalidate { compat, .. }
            | RequestAction::Fetch { compat, .. } => compat.as_ref(),
        }
    }

    /// Returns `true` when [`SiteCompatRules`] marked this request ready for Qupid handoff.
    pub fn qupid_handoff_ready(&self) -> bool {
        self.compat().is_some_and(|c| c.qupid_handoff_ready)
    }
}

/// Parsed and prepared standard HTML page returned inside [`DocumentOutcome::Standard`].
pub struct PreparedPage {
    pub url: String,
    pub title: Option<String>,
    pub dom: Dom,
    pub compat: Option<ResolvedSiteCompat>,
}

impl PreparedPage {
    /// Total number of nodes in the parsed [`Dom`].
    #[inline]
    pub fn node_count(&self) -> usize {
        self.dom.nodes.len()
    }
}

impl fmt::Debug for PreparedPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedPage")
            .field("url", &self.url)
            .field("title", &self.title)
            .field("node_count", &self.dom.nodes.len())
            .field("compat", &self.compat)
            .finish()
    }
}

/// Result of processing an HTML document through [`PagePipeline::process_document`].
pub enum DocumentOutcome {
    /// YouTube / SPA media metadata extracted without executing heavy page JS,
    /// ready for [`crate::mse_buffer::SourceBuffer`] / [`crate::mse_buffer::AbrController`]
    /// or direct Qupid native media handoff.
    NativeMedia(YtVideoInfo),
    /// Clean structured article extracted for Reader Mode.
    Reader(ReaderArticle),
    /// Standard parsed HTML DOM page.
    Standard(PreparedPage),
}

impl DocumentOutcome {
    #[inline]
    pub const fn is_native_media(&self) -> bool {
        matches!(self, DocumentOutcome::NativeMedia(_))
    }

    #[inline]
    pub const fn is_reader(&self) -> bool {
        matches!(self, DocumentOutcome::Reader(_))
    }

    #[inline]
    pub const fn is_standard(&self) -> bool {
        matches!(self, DocumentOutcome::Standard(_))
    }
}

impl fmt::Debug for DocumentOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DocumentOutcome::NativeMedia(info) => {
                f.debug_tuple("NativeMedia").field(info).finish()
            }
            DocumentOutcome::Reader(article) => f.debug_tuple("Reader").field(article).finish(),
            DocumentOutcome::Standard(page) => f.debug_tuple("Standard").field(page).finish(),
        }
    }
}

/// Unified fast-path web pipeline combining privacy blocking, site compatibility
/// rewriting, bounded LRU asset caching, native media extraction, and Reader Mode.
pub struct PagePipeline {
    blocker: DomainBlocker,
    compat: SiteCompatRules,
    cache: AssetCache,
    default_max_age_ms: u64,
    stats: PipelineStats,
}

impl Default for PagePipeline {
    fn default() -> Self {
        Self::new(DEFAULT_CACHE_BUDGET_BYTES)
    }
}

impl PagePipeline {
    /// Creates a pipeline preloaded with default tracker rules, default site
    /// compatibility rules, and an [`AssetCache`] bounded to `cache_budget_bytes`.
    pub fn new(cache_budget_bytes: usize) -> Self {
        Self {
            blocker: DomainBlocker::with_default_rules(),
            compat: SiteCompatRules::with_defaults(),
            cache: AssetCache::new(cache_budget_bytes),
            default_max_age_ms: DEFAULT_CACHE_MAX_AGE_MS,
            stats: PipelineStats::default(),
        }
    }

    /// Creates a pipeline from explicitly configured subsystems.
    pub fn with_components(
        blocker: DomainBlocker,
        compat: SiteCompatRules,
        cache: AssetCache,
        default_max_age_ms: u64,
    ) -> Self {
        Self {
            blocker,
            compat,
            cache,
            default_max_age_ms,
            stats: PipelineStats::default(),
        }
    }

    /// Read-only access to the underlying [`DomainBlocker`].
    #[inline]
    pub const fn blocker(&self) -> &DomainBlocker {
        &self.blocker
    }

    /// Mutable access to the underlying [`DomainBlocker`].
    #[inline]
    pub fn blocker_mut(&mut self) -> &mut DomainBlocker {
        &mut self.blocker
    }

    /// Read-only access to the underlying [`SiteCompatRules`].
    #[inline]
    pub const fn compat(&self) -> &SiteCompatRules {
        &self.compat
    }

    /// Mutable access to the underlying [`SiteCompatRules`].
    #[inline]
    pub fn compat_mut(&mut self) -> &mut SiteCompatRules {
        &mut self.compat
    }

    /// Read-only access to the underlying [`AssetCache`].
    #[inline]
    pub const fn cache(&self) -> &AssetCache {
        &self.cache
    }

    /// Mutable access to the underlying [`AssetCache`].
    #[inline]
    pub fn cache_mut(&mut self) -> &mut AssetCache {
        &mut self.cache
    }

    /// Updates the default cache `max-age` (ms) used when `Cache-Control` omits `max-age`.
    #[inline]
    pub fn set_default_max_age_ms(&mut self, max_age_ms: u64) {
        self.default_max_age_ms = max_age_ms;
    }

    /// Returns a snapshot of live [`PipelineStats`].
    #[inline]
    pub const fn stats(&self) -> PipelineStats {
        self.stats
    }

    /// Resets pipeline telemetry counters to zero.
    #[inline]
    pub fn reset_stats(&mut self) {
        self.stats = PipelineStats::default();
    }

    /// Resolves `resource_url` through `SiteCompatRules`, returning `(effective_url, compat)`.
    fn canonicalize_url(&self, resource_url: &str) -> (String, Option<ResolvedSiteCompat>) {
        if let Some(resolved) = self.compat.resolve_url(resource_url) {
            let effective = resolved.rewritten_url.clone();
            (effective, Some(resolved))
        } else {
            (resource_url.to_string(), None)
        }
    }

    /// Runs the pre-request fast path for `resource_url` requested by optional `page_url`:
    ///
    /// 1. Checks [`DomainBlocker`] -> immediate [`RequestAction::Block`] on trackers.
    /// 2. Applies [`SiteCompatRules`] -> rewrites short URLs, strips tracking params,
    ///    and attaches UA / consent / Qupid handoff hints.
    /// 3. Checks [`AssetCache`] using the canonicalized URL -> [`RequestAction::CacheHit`]
    ///    if fresh, [`RequestAction::Revalidate`] if stale with an `ETag`, or
    ///    [`RequestAction::Fetch`] otherwise.
    pub fn before_request(
        &mut self,
        page_url: Option<&str>,
        resource_url: &str,
        now_ms: u64,
    ) -> RequestAction {
        self.stats.requests_seen = self.stats.requests_seen.saturating_add(1);

        // 1. Privacy/tracker blocklist check (zero allocations on hot path).
        if self.blocker.check(resource_url, page_url).is_blocked() {
            self.stats.blocked = self.stats.blocked.saturating_add(1);
            return RequestAction::Block;
        }

        // 2. Site compatibility rewrite / param stripping / Qupid handoff hint.
        let (effective_url, compat) = self.canonicalize_url(resource_url);
        if effective_url != resource_url {
            self.stats.url_rewrites = self.stats.url_rewrites.saturating_add(1);
        }

        // 3. Asset cache check (fresh hit or conditional If-None-Match revalidation).
        if let Some(body) = self.cache.get_fresh(&effective_url, now_ms) {
            self.stats.cache_hits = self.stats.cache_hits.saturating_add(1);
            let content_type = self
                .cache
                .content_type_of(&effective_url)
                .unwrap_or("application/octet-stream")
                .to_string();
            return RequestAction::CacheHit {
                url: effective_url,
                content_type,
                body,
                compat,
            };
        }

        if let Some(etag) = self.cache.etag_of(&effective_url) {
            self.stats.cache_revalidations = self.stats.cache_revalidations.saturating_add(1);
            return RequestAction::Revalidate {
                url: effective_url,
                if_none_match: etag.to_string(),
                compat,
            };
        }

        self.stats.network_fetches = self.stats.network_fetches.saturating_add(1);
        RequestAction::Fetch {
            url: effective_url,
            compat,
        }
    }

    /// Stores a fetched HTTP response in [`AssetCache`] (keyed by its canonical URL)
    /// honoring `Cache-Control` directives (`no-store`, `no-cache`, `max-age`).
    ///
    /// Returns `true` if the response was cached, `false` if skipped (`no-store` or
    /// body exceeds cache budget).
    pub fn record_response(
        &mut self,
        resource_url: &str,
        content_type: &str,
        body: Vec<u8>,
        cache_control: Option<&str>,
        etag: Option<String>,
        now_ms: u64,
    ) -> bool {
        let max_age_ms = match cache_control {
            Some(header) => match parse_cache_control(header, self.default_max_age_ms) {
                Some(ms) => ms,
                None => return false, // `no-store`
            },
            None => self.default_max_age_ms,
        };
        let (effective_url, _) = self.canonicalize_url(resource_url);
        self.cache
            .insert(effective_url, content_type, body, etag, now_ms, max_age_ms)
    }

    /// Completes a conditional `304 Not Modified` revalidation, refreshing the cached
    /// entry's freshness window and returning its cached body if present.
    pub fn record_not_modified(
        &mut self,
        resource_url: &str,
        cache_control: Option<&str>,
        now_ms: u64,
    ) -> Option<Rc<[u8]>> {
        let max_age_ms = match cache_control {
            Some(header) => parse_cache_control(header, self.default_max_age_ms)?,
            None => self.default_max_age_ms,
        };
        let (effective_url, _) = self.canonicalize_url(resource_url);
        if !self.cache.revalidate(&effective_url, now_ms, max_age_ms) {
            return None;
        }
        self.cache.get_fresh(&effective_url, now_ms)
    }

    /// Processes a fetched HTML document through the unified fast path:
    ///
    /// 1. Detects YouTube / SPA player metadata via [`extract_yt_player_metadata`] ->
    ///    [`DocumentOutcome::NativeMedia`].
    /// 2. If `prefer_reader` is `true`, extracts a [`ReaderArticle`] via
    ///    [`extract_reader_article`] -> [`DocumentOutcome::Reader`] (falling back to
    ///    standard DOM preparation if the page has no extractable article).
    /// 3. Otherwise parses HTML via `sex_html::parse::parse` -> [`DocumentOutcome::Standard`].
    pub fn process_document(
        &mut self,
        url: &str,
        html: &str,
        prefer_reader: bool,
    ) -> DocumentOutcome {
        self.stats.documents_processed = self.stats.documents_processed.saturating_add(1);
        let (effective_url, compat) = self.canonicalize_url(url);

        // 1. Native media extraction fast path (bypasses heavy JS video players).
        if let Some(video_info) = extract_yt_player_metadata(html) {
            self.stats.native_media_handoffs = self.stats.native_media_handoffs.saturating_add(1);
            return DocumentOutcome::NativeMedia(video_info);
        }

        // 2. Reader Mode extraction when requested and article prose is present.
        if prefer_reader {
            if let Some(article) = extract_reader_article(html) {
                self.stats.reader_extractions = self.stats.reader_extractions.saturating_add(1);
                return DocumentOutcome::Reader(article);
            }
        }

        // 3. Standard HTML parse & prepare.
        let dom = sex_html::parse::parse(html);
        let title = extract_dom_title(&dom);
        self.stats.standard_pages = self.stats.standard_pages.saturating_add(1);
        DocumentOutcome::Standard(PreparedPage {
            url: effective_url,
            title,
            dom,
            compat,
        })
    }

    /// Resolves a client-side SPA `history.pushState` / `replaceState` transition
    /// against [`SiteCompatRules`].
    pub fn on_spa_navigation(
        &self,
        current_url: &str,
        next_path_or_url: &str,
    ) -> Option<ResolvedSiteCompat> {
        self.compat
            .resolve_spa_push_state(current_url, next_path_or_url)
    }
}

/// Bridges [`DocumentOutcome::NativeMedia`] into [`crate::mse_buffer::AbrController`]
/// by picking the best matching [`YtFormat`] for the requested [`QualityRung`].
pub fn select_yt_format_for_rung<'a>(
    info: &'a YtVideoInfo,
    rung: QualityRung,
) -> Option<&'a YtFormat> {
    info.best_video_format(rung.height())
}

/// Extracts the trimmed `<title>` text from a parsed [`Dom`], if present and non-empty.
fn extract_dom_title(dom: &Dom) -> Option<String> {
    for id in dom.descendants(Dom::ROOT) {
        if dom.tag(id) == Some("title") {
            let text = dom.text_content(id);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mse_buffer::{AbrConfig, AbrController, MediaSegment, SourceBuffer};
    use alloc::vec;

    const SAMPLE_YT_HTML: &str = r#"<!doctype html>
<html>
<head><title>Kaleidoscope 4K Demo - YouTube</title></head>
<body>
<script>
var ytInitialPlayerResponse = {
  "videoDetails": {
    "videoId": "kaleid04k99",
    "title": "Kaleidoscope Native 4K Demo",
    "author": "SexOS Labs",
    "lengthSeconds": "360",
    "isLiveContent": false,
    "shortDescription": "0:00 Intro\n1:30 Architecture\n4:00 Benchmarks"
  },
  "streamingData": {
    "adaptiveFormats": [
      {
        "itag": 248,
        "mimeType": "video/webm; codecs=\"vp9\"",
        "width": 1920,
        "height": 1080,
        "bitrate": 4800000,
        "fps": 60,
        "url": "https://rr1.googlevideo.com/videoplayback?itag=248"
      },
      {
        "itag": 313,
        "mimeType": "video/webm; codecs=\"vp9\"",
        "width": 3840,
        "height": 2160,
        "bitrate": 18000000,
        "fps": 60,
        "url": "https://rr1.googlevideo.com/videoplayback?itag=313"
      },
      {
        "itag": 251,
        "mimeType": "audio/webm; codecs=\"opus\"",
        "bitrate": 160000,
        "url": "https://rr1.googlevideo.com/videoplayback?itag=251"
      }
    ]
  }
};
</script>
</body>
</html>"#;

    const SAMPLE_ARTICLE_HTML: &str = r#"<!doctype html>
<html>
<head><title>Zero-Copy Microkernel Rendering</title></head>
<body>
  <header><nav><a href="/">Home</a> <a href="/docs">Docs</a></nav></header>
  <main>
    <article>
      <h1>Zero-Copy Microkernel Rendering</h1>
      <p>Modern operating systems waste significant memory bandwidth copying pixel buffers
         between applications, compositors, and display controllers on every single frame.</p>
      <p>By unifying capability-scoped shared memory rings with deterministic integer layout,
         the browser can stream glyphs, vector paths, and decoded media directly to the
         compositor without intermediate allocations or garbage collection pauses.</p>
      <p>In practice, this keeps frame pacing locked even on modest hardware while leaving
         ample headroom for adaptive video playback and instant tab switching.</p>
    </article>
  </main>
  <footer><p>Copyright 2026</p></footer>
</body>
</html>"#;

    #[test]
    fn before_request_blocks_trackers_and_respects_site_exceptions() {
        let mut pipe = PagePipeline::new(1024 * 1024);

        // Default tracker rules block analytics and ad networks immediately.
        let act = pipe.before_request(
            Some("https://news.example.com/story"),
            "https://www.google-analytics.com/g/collect?v=2",
            1_000,
        );
        assert_eq!(act, RequestAction::Block);
        assert!(act.is_blocked());
        assert_eq!(act.effective_url(), None);

        let sub = pipe.before_request(
            Some("https://news.example.com/story"),
            "https://pubads.g.doubleclick.net/gampad/ads",
            1_000,
        );
        assert_eq!(sub, RequestAction::Block);
        assert_eq!(pipe.stats().blocked, 2);
        assert_eq!(pipe.stats().network_fetches, 0);

        // Adding a per-site exception allows requests on that site.
        pipe.blocker_mut().add_site_exception("news.example.com");
        let allowed = pipe.before_request(
            Some("https://news.example.com/story"),
            "https://www.google-analytics.com/g/collect?v=2",
            1_000,
        );
        assert!(matches!(allowed, RequestAction::Fetch { .. }));
        assert_eq!(pipe.stats().blocked, 2);
        assert_eq!(pipe.stats().network_fetches, 1);
    }

    #[test]
    fn before_request_rewrites_compat_urls_and_deduplicates_cache_and_304_revalidation() {
        let mut pipe = PagePipeline::new(1024 * 1024);

        // Short YouTube URL with tracking params -> rewritten + Qupid handoff hint.
        let raw_url = "https://youtu.be/kaleid04k99?si=trackme&utm_source=share";
        let first = pipe.before_request(None, raw_url, 1_000);
        match &first {
            RequestAction::Fetch { url, compat } => {
                assert_eq!(url, "https://www.youtube.com/watch?v=kaleid04k99");
                let c = compat.as_ref().expect("youtube compat rule");
                assert!(c.qupid_handoff_ready);
                assert!(c.skip_heavy_scripts);
            }
            other => panic!("expected Fetch, got {other:?}"),
        }
        assert!(first.qupid_handoff_ready());
        assert_eq!(pipe.stats().url_rewrites, 1);

        // Store response under the raw URL with max-age=10s and an ETag.
        assert!(pipe.record_response(
            raw_url,
            "text/html",
            b"<html>cached</html>".to_vec(),
            Some("public, max-age=10"),
            Some(String::from("\"etag-v1\"")),
            1_000,
        ));

        // Requesting the canonical URL (or a differently-tracked URL) hits the cache!
        let hit = pipe.before_request(
            None,
            "https://www.youtube.com/watch?v=kaleid04k99&si=different",
            5_000,
        );
        match hit {
            RequestAction::CacheHit {
                url,
                content_type,
                body,
                compat,
            } => {
                assert_eq!(url, "https://www.youtube.com/watch?v=kaleid04k99");
                assert_eq!(content_type, "text/html");
                assert_eq!(&*body, b"<html>cached</html>");
                assert!(compat.as_ref().is_some_and(|c| c.qupid_handoff_ready));
            }
            other => panic!("expected CacheHit, got {other:?}"),
        }
        assert_eq!(pipe.stats().cache_hits, 1);

        // Once stale (t = 20_000 > 1_000 + 10_000), pipeline requests conditional revalidation.
        let reval = pipe.before_request(
            None,
            "https://www.youtube.com/watch?v=kaleid04k99",
            20_000,
        );
        match reval {
            RequestAction::Revalidate {
                url,
                if_none_match,
                ..
            } => {
                assert_eq!(url, "https://www.youtube.com/watch?v=kaleid04k99");
                assert_eq!(if_none_match, "\"etag-v1\"");
            }
            other => panic!("expected Revalidate, got {other:?}"),
        }
        assert_eq!(pipe.stats().cache_revalidations, 1);

        // Server responds 304 Not Modified -> refreshes freshness window and returns body.
        let refreshed = pipe
            .record_not_modified(
                "https://www.youtube.com/watch?v=kaleid04k99",
                Some("public, max-age=60"),
                20_000,
            )
            .expect("304 should refresh existing entry");
        assert_eq!(&*refreshed, b"<html>cached</html>");

        // Subsequent request at t = 50_000 is a fresh CacheHit again.
        let hit2 = pipe.before_request(
            None,
            "https://www.youtube.com/watch?v=kaleid04k99",
            50_000,
        );
        assert!(hit2.is_cache_hit());
        assert_eq!(pipe.stats().cache_hits, 2);

        // `Cache-Control: no-store` is never inserted into the cache.
        assert!(!pipe.record_response(
            "https://bank.example.com/account",
            "text/html",
            b"secret".to_vec(),
            Some("private, no-store"),
            None,
            50_000,
        ));
        assert!(matches!(
            pipe.before_request(None, "https://bank.example.com/account", 50_000),
            RequestAction::Fetch { .. }
        ));
    }

    #[test]
    fn process_document_hands_off_youtube_to_native_media_and_mse_abr() {
        let mut pipe = PagePipeline::default();

        // Even with prefer_reader=true, YouTube watch HTML triggers native media fast path.
        let outcome = pipe.process_document(
            "https://www.youtube.com/watch?v=kaleid04k99&si=abc",
            SAMPLE_YT_HTML,
            true,
        );
        assert!(outcome.is_native_media());
        let info = match outcome {
            DocumentOutcome::NativeMedia(info) => info,
            other => panic!("expected NativeMedia, got {other:?}"),
        };
        assert_eq!(info.video_id, "kaleid04k99");
        assert_eq!(info.title, "Kaleidoscope Native 4K Demo");
        assert_eq!(info.chapters.len(), 3);
        assert_eq!(pipe.stats().native_media_handoffs, 1);
        assert_eq!(pipe.stats().reader_extractions, 0);

        // Bridge directly into AbrController + SourceBuffer.
        let mut abr = AbrController::new(QualityRung::P1080, AbrConfig::default());
        abr.record_sample(4_000_000, 1_000);
        let decision = abr.select_quality(15_000);
        let chosen_fmt =
            select_yt_format_for_rung(&info, decision.selected).expect("matching yt format");
        assert!(chosen_fmt.is_video());
        assert!(chosen_fmt.height.unwrap() <= decision.selected.height());

        let mut sb = SourceBuffer::new(1024 * 1024, 10_000);
        sb.append_segment(
            MediaSegment::new(0, 4_000, chosen_fmt.itag, true, vec![0u8; 4096]),
            0,
        )
        .expect("segment append");
        assert_eq!(sb.buffered_ahead_ms(0), 4_000);

        // SPA pushState navigation resolves the next watch URL cleanly.
        let next = pipe
            .on_spa_navigation(
                "https://www.youtube.com/watch?v=kaleid04k99",
                "/watch?v=nextVid1234&pp=ygU",
            )
            .expect("spa pushState resolution");
        assert_eq!(
            next.rewritten_url,
            "https://www.youtube.com/watch?v=nextVid1234"
        );
        assert!(next.qupid_handoff_ready);
    }

    #[test]
    fn process_document_reader_mode_and_standard_html_fallback() {
        let mut pipe = PagePipeline::default();

        // Reader mode extracts structured article prose.
        let reader_out = pipe.process_document(
            "https://blog.example.com/zero-copy",
            SAMPLE_ARTICLE_HTML,
            true,
        );
        assert!(reader_out.is_reader());
        match reader_out {
            DocumentOutcome::Reader(article) => {
                assert_eq!(article.title, "Zero-Copy Microkernel Rendering");
                assert!(article.word_count >= 50);
                assert!(article.reading_time_min >= 1);
            }
            other => panic!("expected Reader, got {other:?}"),
        }
        assert_eq!(pipe.stats().reader_extractions, 1);

        // When prefer_reader is false, the same HTML goes through the standard DOM pipeline.
        let std_out = pipe.process_document(
            "https://blog.example.com/zero-copy",
            SAMPLE_ARTICLE_HTML,
            false,
        );
        assert!(std_out.is_standard());
        match std_out {
            DocumentOutcome::Standard(page) => {
                assert_eq!(page.url, "https://blog.example.com/zero-copy");
                assert_eq!(
                    page.title.as_deref(),
                    Some("Zero-Copy Microkernel Rendering")
                );
                assert!(page.node_count() > 10);
                assert!(page.compat.is_none());
            }
            other => panic!("expected Standard, got {other:?}"),
        }

        // When prefer_reader is true on a non-article stub, gracefully fall back to Standard.
        let stub_out = pipe.process_document(
            "https://app.example.com/login",
            "<html><head><title>Sign In</title></head><body><form><input name='u'></form></body></html>",
            true,
        );
        match stub_out {
            DocumentOutcome::Standard(page) => {
                assert_eq!(page.title.as_deref(), Some("Sign In"));
            }
            other => panic!("expected Standard fallback, got {other:?}"),
        }
        assert_eq!(pipe.stats().standard_pages, 2);
        assert_eq!(pipe.stats().documents_processed, 3);
    }

    #[test]
    fn end_to_end_session_stats_accounting() {
        let mut pipe = PagePipeline::default();
        let page = "https://blog.example.com/zero-copy";

        // 1. Subresource requests: 1 tracker blocked, 1 stylesheet fetched & cached, 1 cache hit.
        assert!(pipe
            .before_request(Some(page), "https://cdn.taboola.com/libtrc/impl.js", 100)
            .is_blocked());
        assert!(matches!(
            pipe.before_request(Some(page), "https://blog.example.com/app.css", 100),
            RequestAction::Fetch { .. }
        ));
        assert!(pipe.record_response(
            "https://blog.example.com/app.css",
            "text/css",
            b"body { color: #111; }".to_vec(),
            Some("max-age=60"),
            None,
            100,
        ));
        assert!(pipe
            .before_request(Some(page), "https://blog.example.com/app.css", 200)
            .is_cache_hit());

        // 2. Documents: 1 YouTube native handoff, 1 reader article, 1 standard page.
        assert!(pipe
            .process_document("https://www.youtube.com/watch?v=kaleid04k99", SAMPLE_YT_HTML, false)
            .is_native_media());
        assert!(pipe
            .process_document(page, SAMPLE_ARTICLE_HTML, true)
            .is_reader());
        assert!(pipe
            .process_document(
                "https://example.com/",
                "<html><head><title>Home</title></head><body><p>Hello</p></body></html>",
                false
            )
            .is_standard());

        let s = pipe.stats();
        assert_eq!(s.requests_seen, 3);
        assert_eq!(s.blocked, 1);
        assert_eq!(s.network_fetches, 1);
        assert_eq!(s.cache_hits, 1);
        assert_eq!(s.documents_processed, 3);
        assert_eq!(s.native_media_handoffs, 1);
        assert_eq!(s.reader_extractions, 1);
        assert_eq!(s.standard_pages, 1);

        pipe.reset_stats();
        assert_eq!(pipe.stats(), PipelineStats::default());
    }
}
