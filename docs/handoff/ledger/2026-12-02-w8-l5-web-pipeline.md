# Wave 8, Lane 5 — Unified `sex-web` PagePipeline

- **Date**: 2026-12-02
- **Branch**: `next-wave/w8-l5-web-pipeline`
- **Scope**: `crates/sex-web/` (`src/page_pipeline.rs`, `src/cache.rs`, `src/lib.rs`)

## Summary of Changes

1. **Unified Fast-Path Web Pipeline (`crates/sex-web/src/page_pipeline.rs`, re-exported from `sex_web`)**:
   - `#![no_std]` + `alloc` `PagePipeline` connecting Waves 1–7 `sex-web` subsystems (`DomainBlocker`, `SiteCompatRules`, `AssetCache`, `extract_yt_player_metadata`, `extract_reader_article`, `sex_html::parse::parse`, and `QualityRung` ABR bridging).
   - `before_request(page_url, resource_url, now_ms) -> RequestAction`:
     1. Evaluates `DomainBlocker` first -> instant `RequestAction::Block` on trackers/ad networks with zero I/O or cache lookup.
     2. Applies `SiteCompatRules` -> rewrites short URLs (e.g., `youtu.be` -> `www.youtube.com/watch?v=...`), strips tracking query parameters (`si`, `utm_*`, etc.), and attaches `ResolvedSiteCompat` (`User-Agent`, consent bypass, Qupid handoff hint).
     3. Checks `AssetCache` on the canonicalized URL -> returns `RequestAction::CacheHit` when fresh, `RequestAction::Revalidate { if_none_match }` when stale with a stored ETag, or `RequestAction::Fetch` otherwise.
   - `record_response` & `record_not_modified`: complete HTTP response caching (`Cache-Control` `no-store` / `no-cache` / `max-age`) and `304 Not Modified` ETag revalidation keyed by canonical URL.
   - `process_document(url, html, prefer_reader) -> DocumentOutcome`:
     1. Detects YouTube / SPA player metadata via `extract_yt_player_metadata` -> `DocumentOutcome::NativeMedia(YtVideoInfo)` (paired with `select_yt_format_for_rung` to bridge directly into `AbrController` / `SourceBuffer` or Qupid).
     2. When `prefer_reader` is `true`, extracts a structured `ReaderArticle` via `extract_reader_article` -> `DocumentOutcome::Reader(ReaderArticle)` (gracefully falling back to standard DOM preparation on non-article pages).
     3. Otherwise parses HTML into `DocumentOutcome::Standard(PreparedPage)` with `<title>` extraction, `sex_html::dom::Dom`, and `compat` policy.
   - Live `PipelineStats` (`requests_seen`, `blocked`, `url_rewrites`, `cache_hits`, `cache_revalidations`, `network_fetches`, `documents_processed`, `native_media_handoffs`, `reader_extractions`, `standard_pages`) and `on_spa_navigation` helper for SPA `pushState` routing.

2. **AssetCache Metadata Helper (`crates/sex-web/src/cache.rs`)**:
   - Added `AssetCache::content_type_of(&self, url: &str) -> Option<&str>` so `RequestAction::CacheHit` surfaces the cached `Content-Type`.

## Verification

Command:
```sh
cargo test --locked -p sex-web
```

Results (0 warnings in `sex-web`, 0 failures):
- Unit tests (`src/lib.rs`): **71 passed, 0 failed** (including 5 new end-to-end `page_pipeline` tests covering tracker blocking + site exceptions, compat URL rewriting + canonical cache hits + 304 ETag revalidation + `no-store`, YouTube native media handoff + ABR/SourceBuffer bridge + SPA `pushState`, Reader Mode + standard HTML fallback, and full session `PipelineStats` accounting)
- Integration tests: **29 passed, 0 failed** (`avif`: 2, `canvas`: 4, `chrome`: 7, `paint_culling`: 4, `reader`: 3, `svg`: 3, `transform`: 5, `viewport`: 1)
- Total: **100 passed, 0 failed**
