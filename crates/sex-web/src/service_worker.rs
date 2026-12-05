// SPDX-License-Identifier: GPL-3.0-only
//! Service Worker & Offline Cache API (`#![no_std]` + `alloc`) for Kaleidoscope PWAs.
//!
//! Provides:
//! - [`ServiceWorkerRegistry`]: Scope-prefix URL routing (`register(scope, script_url)`)
//!   with same-origin enforcement and longest-prefix matching.
//! - [`CacheStorage`] / [`CacheBucket`]: Named cache buckets (`open`, `match_request`,
//!   `put`, `delete`, `delete_cache`) with optional byte-budget LRU eviction.
//! - [`FetchStrategy`]: Native `CacheFirst`, `NetworkFirst`, and `StaleWhileRevalidate`
//!   execution via [`fetch_with_strategy`] and [`ServiceWorkerEngine`], enabling full
//!   offline PWA operation in Kaleidoscope.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

/// Default cache bucket name assigned to registrations when not specified.
pub const DEFAULT_SW_CACHE_NAME: &str = "sw-default-v1";

// ---------------------------------------------------------------------------
// URL & Scope Normalization Helpers
// ---------------------------------------------------------------------------

/// Strips any `#fragment` from a URL.
fn strip_fragment(url: &str) -> &str {
    match url.find('#') {
        Some(i) => &url[..i],
        None => url,
    }
}

/// Strips `?query` and `#fragment` from a URL or path.
fn strip_query_and_fragment(url: &str) -> &str {
    let no_frag = strip_fragment(url);
    match no_frag.find('?') {
        Some(i) => &no_frag[..i],
        None => no_frag,
    }
}

/// Splits a URL into `(lowercase_origin, path_with_query)`.
///
/// Relative paths starting with `/` return `("", path)`.
/// Invalid/empty URLs return `None`.
fn split_origin_and_path(raw: &str) -> Option<(String, String)> {
    let trimmed = strip_fragment(raw.trim());
    if trimmed.is_empty() {
        return None;
    }
    if let Some(scheme_pos) = trimmed.find("://") {
        let scheme = &trimmed[..scheme_pos];
        if scheme.is_empty()
            || !scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
        {
            return None;
        }
        let rest = &trimmed[scheme_pos + 3..];
        let (authority, path) = match rest.find(|c| c == '/' || c == '?') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        if authority.is_empty() {
            return None;
        }
        let mut origin = String::with_capacity(scheme.len() + 3 + authority.len());
        origin.push_str(&scheme.to_ascii_lowercase());
        origin.push_str("://");
        origin.push_str(&authority.to_ascii_lowercase());
        let norm_path = if path.starts_with('/') {
            String::from(path)
        } else {
            let mut p = String::with_capacity(path.len() + 1);
            p.push('/');
            p.push_str(path);
            p
        };
        Some((origin, norm_path))
    } else if trimmed.starts_with('/') {
        Some((String::new(), String::from(trimmed)))
    } else {
        None
    }
}

/// Canonicalizes a scope URL (strips query & fragment, lowercases origin).
pub fn normalize_scope(scope: &str) -> Option<String> {
    let (origin, path_q) = split_origin_and_path(scope)?;
    let path = strip_query_and_fragment(&path_q);
    let mut out = String::with_capacity(origin.len() + path.len());
    out.push_str(&origin);
    out.push_str(path);
    Some(out)
}

/// Canonicalizes a cache key URL (strips `#fragment`, lowercases origin, preserves `?query`).
pub fn normalize_cache_key(url: &str, ignore_search: bool) -> String {
    let trimmed = strip_fragment(url.trim());
    let base = if ignore_search {
        strip_query_and_fragment(trimmed)
    } else {
        trimmed
    };
    if let Some((origin, path)) = split_origin_and_path(base) {
        let mut out = String::with_capacity(origin.len() + path.len());
        out.push_str(&origin);
        out.push_str(&path);
        out
    } else {
        String::from(base)
    }
}

/// Returns `true` if `candidate_url` falls under `normalized_scope` (same origin and
/// path-boundary prefix match).
fn scope_matches_url(normalized_scope: &str, candidate_url: &str) -> bool {
    let Some((scope_origin, scope_path)) = split_origin_and_path(normalized_scope) else {
        return false;
    };
    let Some((url_origin, url_path_q)) = split_origin_and_path(candidate_url) else {
        return false;
    };
    if scope_origin != url_origin {
        return false;
    }
    let url_path = strip_query_and_fragment(&url_path_q);
    if scope_path == "/" {
        return url_path.starts_with('/');
    }
    if scope_path.ends_with('/') {
        return url_path.starts_with(scope_path.as_str());
    }
    url_path == scope_path
        || (url_path.starts_with(scope_path.as_str())
            && url_path.as_bytes().get(scope_path.len()) == Some(&b'/'))
}

// ---------------------------------------------------------------------------
// 1. Service Worker Registration & Scope-Prefix Routing
// ---------------------------------------------------------------------------

/// Lifecycle state of a registered Service Worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwState {
    Installing,
    Installed,
    Activating,
    Activated,
    Redundant,
}

/// Errors produced during Service Worker registration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwError {
    InvalidScope,
    InvalidScriptUrl,
    CrossOriginScript,
}

/// Per-path fetch strategy override attached to a Service Worker registration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteRule {
    pub path_prefix: String,
    pub strategy: FetchStrategy,
    pub cache_name: Option<String>,
}

/// One registered Service Worker controlling a URL scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceWorkerRegistration {
    pub scope: String,
    pub script_url: String,
    pub state: SwState,
    pub strategy: FetchStrategy,
    pub cache_name: String,
    pub version: u32,
    pub routes: Vec<RouteRule>,
}

impl ServiceWorkerRegistration {
    /// Adds or replaces a path-prefix route rule on this worker.
    pub fn add_route(
        &mut self,
        path_prefix: impl Into<String>,
        strategy: FetchStrategy,
        cache_name: Option<String>,
    ) {
        let prefix = path_prefix.into();
        if let Some(existing) = self.routes.iter_mut().find(|r| r.path_prefix == prefix) {
            existing.strategy = strategy;
            existing.cache_name = cache_name;
        } else {
            self.routes.push(RouteRule {
                path_prefix: prefix,
                strategy,
                cache_name,
            });
        }
    }

    /// Resolves `(FetchStrategy, cache_name)` for `url` using longest matching route prefix,
    /// falling back to the worker's default strategy and cache bucket.
    pub fn resolve_route(&self, url: &str) -> (FetchStrategy, &str) {
        let path = split_origin_and_path(url)
            .map(|(_, p)| String::from(strip_query_and_fragment(&p)))
            .unwrap_or_else(|| String::from(strip_query_and_fragment(url)));
        let mut best: Option<&RouteRule> = None;
        for rule in &self.routes {
            if path.starts_with(rule.path_prefix.as_str()) {
                let better = best
                    .map(|b| rule.path_prefix.len() > b.path_prefix.len())
                    .unwrap_or(true);
                if better {
                    best = Some(rule);
                }
            }
        }
        match best {
            Some(r) => (r.strategy, r.cache_name.as_deref().unwrap_or(&self.cache_name)),
            None => (self.strategy, self.cache_name.as_str()),
        }
    }
}

/// Registry of Service Workers with longest-prefix scope URL routing.
#[derive(Clone, Debug, Default)]
pub struct ServiceWorkerRegistry {
    registrations: BTreeMap<String, ServiceWorkerRegistration>,
}

impl ServiceWorkerRegistry {
    pub fn new() -> Self {
        Self {
            registrations: BTreeMap::new(),
        }
    }

    /// Registers (or updates) a Service Worker for `scope` with `script_url`.
    ///
    /// Enforces same-origin between `scope` and `script_url` when explicit origins are given.
    /// Newly registered workers enter `SwState::Activated` by default.
    pub fn register(
        &mut self,
        scope: &str,
        script_url: &str,
    ) -> Result<&mut ServiceWorkerRegistration, SwError> {
        let norm_scope = normalize_scope(scope).ok_or(SwError::InvalidScope)?;
        let (scope_origin, _) =
            split_origin_and_path(&norm_scope).ok_or(SwError::InvalidScope)?;
        let (script_origin, script_path) =
            split_origin_and_path(script_url).ok_or(SwError::InvalidScriptUrl)?;
        if scope_origin != script_origin {
            return Err(SwError::CrossOriginScript);
        }
        let mut norm_script = String::with_capacity(script_origin.len() + script_path.len());
        norm_script.push_str(&script_origin);
        norm_script.push_str(&script_path);

        let entry = self
            .registrations
            .entry(norm_scope.clone())
            .and_modify(|reg| {
                reg.script_url = norm_script.clone();
                reg.state = SwState::Activated;
                reg.version = reg.version.saturating_add(1);
            })
            .or_insert_with(|| ServiceWorkerRegistration {
                scope: norm_scope.clone(),
                script_url: norm_script,
                state: SwState::Activated,
                strategy: FetchStrategy::CacheFirst,
                cache_name: String::from(DEFAULT_SW_CACHE_NAME),
                version: 1,
                routes: Vec::new(),
            });
        Ok(entry)
    }

    /// Updates the lifecycle state of a registered scope.
    pub fn set_state(&mut self, scope: &str, state: SwState) -> bool {
        let Some(norm_scope) = normalize_scope(scope) else {
            return false;
        };
        if let Some(reg) = self.registrations.get_mut(&norm_scope) {
            reg.state = state;
            true
        } else {
            false
        }
    }

    /// Unregisters the Service Worker for `scope`.
    pub fn unregister(&mut self, scope: &str) -> bool {
        let Some(norm_scope) = normalize_scope(scope) else {
            return false;
        };
        self.registrations.remove(&norm_scope).is_some()
    }

    /// Finds the controlling `Activated` Service Worker for `url` using longest-prefix match.
    pub fn match_scope(&self, url: &str) -> Option<&ServiceWorkerRegistration> {
        let mut best: Option<&ServiceWorkerRegistration> = None;
        for reg in self.registrations.values() {
            if reg.state != SwState::Activated {
                continue;
            }
            if scope_matches_url(&reg.scope, url) {
                let better = best
                    .map(|b| reg.scope.len() > b.scope.len())
                    .unwrap_or(true);
                if better {
                    best = Some(reg);
                }
            }
        }
        best
    }

    pub fn get(&self, scope: &str) -> Option<&ServiceWorkerRegistration> {
        let norm_scope = normalize_scope(scope)?;
        self.registrations.get(&norm_scope)
    }

    pub fn get_mut(&mut self, scope: &str) -> Option<&mut ServiceWorkerRegistration> {
        let norm_scope = normalize_scope(scope)?;
        self.registrations.get_mut(&norm_scope)
    }

    pub fn len(&self) -> usize {
        self.registrations.len()
    }

    pub fn is_empty(&self) -> bool {
        self.registrations.is_empty()
    }

    pub fn list(&self) -> Vec<&ServiceWorkerRegistration> {
        self.registrations.values().collect()
    }
}

// ---------------------------------------------------------------------------
// 2. Cache Storage Named Buckets
// ---------------------------------------------------------------------------

/// One HTTP response stored inside a [`CacheBucket`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedResponse {
    pub url: String,
    pub status: u16,
    pub content_type: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub stored_at_ms: u64,
    pub max_age_ms: Option<u64>,
    pub etag: Option<String>,
}

impl CachedResponse {
    pub fn new(
        url: impl Into<String>,
        status: u16,
        content_type: impl Into<String>,
        body: Vec<u8>,
        stored_at_ms: u64,
    ) -> Self {
        Self {
            url: url.into(),
            status,
            content_type: content_type.into(),
            headers: Vec::new(),
            body,
            stored_at_ms,
            max_age_ms: None,
            etag: None,
        }
    }

    pub fn with_max_age_ms(mut self, max_age_ms: u64) -> Self {
        self.max_age_ms = Some(max_age_ms);
        self
    }

    pub fn with_etag(mut self, etag: impl Into<String>) -> Self {
        self.etag = Some(etag.into());
        self
    }

    /// Returns `true` if `max_age_ms` is unset or has not elapsed at `now_ms`.
    pub fn is_fresh(&self, now_ms: u64) -> bool {
        match self.max_age_ms {
            Some(max_age) => now_ms.saturating_sub(self.stored_at_ms) <= max_age,
            None => true,
        }
    }

    /// Approximate payload byte footprint of this cached response.
    pub fn byte_size(&self) -> usize {
        self.body.len()
    }
}

#[derive(Clone, Debug)]
struct BucketEntry {
    response: CachedResponse,
    last_used: u64,
}

/// A single named Cache Storage bucket (analogous to the Web `Cache` interface).
#[derive(Clone, Debug)]
pub struct CacheBucket {
    name: String,
    max_bytes: Option<usize>,
    total_bytes: usize,
    tick: u64,
    entries: BTreeMap<String, BucketEntry>,
}

impl CacheBucket {
    pub fn new(name: impl Into<String>, max_bytes: Option<usize>) -> Self {
        Self {
            name: name.into(),
            max_bytes,
            total_bytes: 0,
            tick: 0,
            entries: BTreeMap::new(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Looks up a cached response for `url` (ignoring `#fragment`).
    pub fn match_request(&self, url: &str) -> Option<&CachedResponse> {
        let key = normalize_cache_key(url, false);
        self.entries.get(&key).map(|e| &e.response)
    }

    /// Looks up a cached response with optional `ignore_search` (ignores `?query`).
    pub fn match_with_options(&self, url: &str, ignore_search: bool) -> Option<&CachedResponse> {
        if !ignore_search {
            return self.match_request(url);
        }
        let target = normalize_cache_key(url, true);
        self.entries
            .iter()
            .find(|(k, _)| normalize_cache_key(k, true) == target)
            .map(|(_, e)| &e.response)
    }

    /// Inserts or replaces a response for `url`. Evicts LRU entries if `max_bytes` is exceeded.
    pub fn put(&mut self, url: &str, response: CachedResponse) {
        let key = normalize_cache_key(url, false);
        let new_size = response.byte_size();
        if let Some(old) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.response.byte_size());
        }
        if let Some(budget) = self.max_bytes {
            if new_size > budget {
                return;
            }
            while self.total_bytes.saturating_add(new_size) > budget {
                let Some(lru_key) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, e)| e.last_used)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                if let Some(evicted) = self.entries.remove(&lru_key) {
                    self.total_bytes = self
                        .total_bytes
                        .saturating_sub(evicted.response.byte_size());
                }
            }
        }
        self.tick = self.tick.wrapping_add(1);
        self.total_bytes = self.total_bytes.saturating_add(new_size);
        self.entries.insert(
            key,
            BucketEntry {
                response,
                last_used: self.tick,
            },
        );
    }

    /// Deletes a single cached URL from this bucket.
    pub fn delete(&mut self, url: &str) -> bool {
        let key = normalize_cache_key(url, false);
        if let Some(removed) = self.entries.remove(&key) {
            self.total_bytes = self
                .total_bytes
                .saturating_sub(removed.response.byte_size());
            true
        } else {
            false
        }
    }

    /// Returns all cached URL keys in sorted order.
    pub fn keys(&self) -> Vec<&str> {
        self.entries.keys().map(String::as_str).collect()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }
}

/// Named Cache Storage manager (analogous to `self.caches` / `window.caches`).
#[derive(Clone, Debug, Default)]
pub struct CacheStorage {
    buckets: BTreeMap<String, CacheBucket>,
    default_bucket_budget: Option<usize>,
}

impl CacheStorage {
    pub fn new() -> Self {
        Self {
            buckets: BTreeMap::new(),
            default_bucket_budget: None,
        }
    }

    /// Creates a `CacheStorage` where each opened bucket enforces a per-bucket byte budget.
    pub fn with_bucket_budget(max_bytes_per_bucket: usize) -> Self {
        Self {
            buckets: BTreeMap::new(),
            default_bucket_budget: Some(max_bytes_per_bucket),
        }
    }

    /// Opens an existing named bucket or creates it if it does not exist.
    pub fn open(&mut self, cache_name: &str) -> &mut CacheBucket {
        let budget = self.default_bucket_budget;
        self.buckets
            .entry(String::from(cache_name))
            .or_insert_with(|| CacheBucket::new(cache_name, budget))
    }

    /// Immutable reference to a named bucket, if it exists.
    pub fn get(&self, cache_name: &str) -> Option<&CacheBucket> {
        self.buckets.get(cache_name)
    }

    /// Returns `true` if a bucket with `cache_name` exists.
    pub fn has(&self, cache_name: &str) -> bool {
        self.buckets.contains_key(cache_name)
    }

    /// Stores `response` under `url` inside `cache_name` (creating the bucket if needed).
    pub fn put(&mut self, cache_name: &str, url: &str, response: CachedResponse) {
        self.open(cache_name).put(url, response);
    }

    /// Searches all named buckets in deterministic order for `url` (`caches.match(req)`).
    pub fn match_request(&self, url: &str) -> Option<&CachedResponse> {
        for bucket in self.buckets.values() {
            if let Some(resp) = bucket.match_request(url) {
                return Some(resp);
            }
        }
        None
    }

    /// Looks up `url` within a specific named bucket.
    pub fn match_in(&self, cache_name: &str, url: &str) -> Option<&CachedResponse> {
        self.buckets.get(cache_name)?.match_request(url)
    }

    /// Deletes `url` from `cache_name`. Returns `true` if an entry was removed.
    pub fn delete(&mut self, cache_name: &str, url: &str) -> bool {
        self.buckets
            .get_mut(cache_name)
            .map(|b| b.delete(url))
            .unwrap_or(false)
    }

    /// Deletes an entire named cache bucket (`caches.delete(cacheName)`).
    pub fn delete_cache(&mut self, cache_name: &str) -> bool {
        self.buckets.remove(cache_name).is_some()
    }

    /// Returns all bucket names in sorted order (`caches.keys()`).
    pub fn keys(&self) -> Vec<&str> {
        self.buckets.keys().map(String::as_str).collect()
    }

    pub fn bucket_count(&self) -> usize {
        self.buckets.len()
    }

    pub fn total_bytes(&self) -> usize {
        self.buckets
            .values()
            .fold(0usize, |acc, b| acc.saturating_add(b.total_bytes()))
    }
}

// ---------------------------------------------------------------------------
// 3. Fetch Strategies & Service Worker Engine
// ---------------------------------------------------------------------------

/// Offline-capable PWA fetch routing strategy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchStrategy {
    /// Serve from cache if present; otherwise fetch from network and populate cache.
    CacheFirst,
    /// Fetch from network and update cache; fall back to cache if offline or network fails.
    NetworkFirst,
    /// Serve cached response immediately while revalidating from network in the background;
    /// on cache miss, fetch from network and populate cache.
    StaleWhileRevalidate,
}

/// Where a [`FetchOutcome`] response was served from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchSource {
    Cache,
    Network,
    StaleCache,
}

/// Result of executing a Service Worker fetch strategy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchOutcome {
    pub response: CachedResponse,
    pub source: FetchSource,
    /// `true` if a network response was written into cache during this fetch.
    pub revalidated: bool,
    /// `true` if stale cache was served and background network revalidation did not succeed.
    pub revalidation_needed: bool,
}

/// Errors returned by Service Worker fetch execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchError {
    Offline,
    Timeout,
    HttpError(u16),
    CacheMissAndOffline,
    NoMatchingWorker,
}

/// Executes `strategy` against `cache_name` inside `caches` using `network_fetch`.
pub fn fetch_with_strategy<F>(
    caches: &mut CacheStorage,
    cache_name: &str,
    url: &str,
    strategy: FetchStrategy,
    network_fetch: F,
) -> Result<FetchOutcome, FetchError>
where
    F: FnOnce(&str) -> Result<CachedResponse, FetchError>,
{
    match strategy {
        FetchStrategy::CacheFirst => {
            if let Some(cached) = caches.match_in(cache_name, url).cloned() {
                return Ok(FetchOutcome {
                    response: cached,
                    source: FetchSource::Cache,
                    revalidated: false,
                    revalidation_needed: false,
                });
            }
            match network_fetch(url) {
                Ok(resp) => {
                    caches.put(cache_name, url, resp.clone());
                    Ok(FetchOutcome {
                        response: resp,
                        source: FetchSource::Network,
                        revalidated: true,
                        revalidation_needed: false,
                    })
                }
                Err(FetchError::Offline) => Err(FetchError::CacheMissAndOffline),
                Err(e) => Err(e),
            }
        }
        FetchStrategy::NetworkFirst => match network_fetch(url) {
            Ok(resp) => {
                caches.put(cache_name, url, resp.clone());
                Ok(FetchOutcome {
                    response: resp,
                    source: FetchSource::Network,
                    revalidated: true,
                    revalidation_needed: false,
                })
            }
            Err(err) => {
                if let Some(cached) = caches.match_in(cache_name, url).cloned() {
                    Ok(FetchOutcome {
                        response: cached,
                        source: FetchSource::Cache,
                        revalidated: false,
                        revalidation_needed: false,
                    })
                } else if err == FetchError::Offline {
                    Err(FetchError::CacheMissAndOffline)
                } else {
                    Err(err)
                }
            }
        },
        FetchStrategy::StaleWhileRevalidate => {
            if let Some(stale) = caches.match_in(cache_name, url).cloned() {
                match network_fetch(url) {
                    Ok(fresh) => {
                        caches.put(cache_name, url, fresh);
                        Ok(FetchOutcome {
                            response: stale,
                            source: FetchSource::StaleCache,
                            revalidated: true,
                            revalidation_needed: false,
                        })
                    }
                    Err(_) => Ok(FetchOutcome {
                        response: stale,
                        source: FetchSource::StaleCache,
                        revalidated: false,
                        revalidation_needed: true,
                    }),
                }
            } else {
                match network_fetch(url) {
                    Ok(resp) => {
                        caches.put(cache_name, url, resp.clone());
                        Ok(FetchOutcome {
                            response: resp,
                            source: FetchSource::Network,
                            revalidated: true,
                            revalidation_needed: false,
                        })
                    }
                    Err(FetchError::Offline) => Err(FetchError::CacheMissAndOffline),
                    Err(e) => Err(e),
                }
            }
        }
    }
}

/// Runtime telemetry counters for [`ServiceWorkerEngine`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SwStats {
    pub cache_hits: u64,
    pub network_fetches: u64,
    pub stale_serves: u64,
    pub revalidations: u64,
    pub offline_errors: u64,
}

/// Complete Kaleidoscope Service Worker runtime combining scope routing, Cache Storage,
/// offline mode toggle, and fetch strategy execution.
#[derive(Clone, Debug, Default)]
pub struct ServiceWorkerEngine {
    pub registry: ServiceWorkerRegistry,
    pub caches: CacheStorage,
    pub offline: bool,
    pub stats: SwStats,
}

impl ServiceWorkerEngine {
    pub fn new() -> Self {
        Self {
            registry: ServiceWorkerRegistry::new(),
            caches: CacheStorage::new(),
            offline: false,
            stats: SwStats::default(),
        }
    }

    /// Registers a Service Worker with an explicit default `cache_name` and `strategy`.
    pub fn register(
        &mut self,
        scope: &str,
        script_url: &str,
        cache_name: impl Into<String>,
        strategy: FetchStrategy,
    ) -> Result<&mut ServiceWorkerRegistration, SwError> {
        let reg = self.registry.register(scope, script_url)?;
        reg.cache_name = cache_name.into();
        reg.strategy = strategy;
        Ok(reg)
    }

    /// Routes `url` to its longest-prefix controlling Service Worker and executes the
    /// resolved [`FetchStrategy`]. When `self.offline` is `true`, network calls short-circuit
    /// to `Err(FetchError::Offline)` so cached PWA assets serve cleanly offline.
    pub fn fetch<F>(&mut self, url: &str, network_fetch: F) -> Result<FetchOutcome, FetchError>
    where
        F: FnOnce(&str) -> Result<CachedResponse, FetchError>,
    {
        let (strategy, cache_name) = {
            let reg = self
                .registry
                .match_scope(url)
                .ok_or(FetchError::NoMatchingWorker)?;
            let (strat, bucket) = reg.resolve_route(url);
            (strat, String::from(bucket))
        };

        let is_offline = self.offline;
        let result = fetch_with_strategy(&mut self.caches, &cache_name, url, strategy, |u| {
            if is_offline {
                Err(FetchError::Offline)
            } else {
                network_fetch(u)
            }
        });

        match &result {
            Ok(outcome) => {
                match outcome.source {
                    FetchSource::Cache => self.stats.cache_hits += 1,
                    FetchSource::Network => self.stats.network_fetches += 1,
                    FetchSource::StaleCache => self.stats.stale_serves += 1,
                }
                if outcome.revalidated {
                    self.stats.revalidations += 1;
                }
            }
            Err(FetchError::Offline | FetchError::CacheMissAndOffline) => {
                self.stats.offline_errors += 1;
            }
            Err(_) => {}
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn make_resp(url: &str, body: &[u8], ms: u64) -> CachedResponse {
        CachedResponse::new(url, 200, "text/html", body.to_vec(), ms)
    }

    #[test]
    fn scope_routing_uses_longest_prefix_and_enforces_origin_and_boundaries() {
        let mut reg = ServiceWorkerRegistry::new();
        reg.register("https://pwa.test/", "https://pwa.test/sw-root.js")
            .unwrap();
        reg.register("https://pwa.test/app/", "https://pwa.test/app/sw-app.js")
            .unwrap();
        reg.register(
            "https://pwa.test/app/docs",
            "https://pwa.test/app/docs/sw-docs.js",
        )
        .unwrap();

        // Cross-origin script is rejected.
        assert_eq!(
            reg.register("https://pwa.test/x/", "https://evil.test/sw.js"),
            Err(SwError::CrossOriginScript)
        );

        // Longest prefix match picks /app/docs for /app/docs/guide.html.
        assert_eq!(
            reg.match_scope("https://pwa.test/app/docs/guide.html?v=1#top")
                .map(|r| r.script_url.as_str()),
            Some("https://pwa.test/app/docs/sw-docs.js")
        );
        // Path boundary check: /app/docs2 must NOT match /app/docs; falls back to /app/.
        assert_eq!(
            reg.match_scope("https://pwa.test/app/docs2/index.html")
                .map(|r| r.script_url.as_str()),
            Some("https://pwa.test/app/sw-app.js")
        );
        // Root scope catches /about.
        assert_eq!(
            reg.match_scope("https://pwa.test/about")
                .map(|r| r.script_url.as_str()),
            Some("https://pwa.test/sw-root.js")
        );
        // Different origin does not match.
        assert_eq!(reg.match_scope("https://other.test/app/"), None);

        // Non-activated worker is skipped in favor of parent scope.
        assert!(reg.set_state("https://pwa.test/app/", SwState::Installing));
        assert_eq!(
            reg.match_scope("https://pwa.test/app/index.html")
                .map(|r| r.script_url.as_str()),
            Some("https://pwa.test/sw-root.js")
        );
    }

    #[test]
    fn cache_storage_named_buckets_open_match_put_delete_and_eviction() {
        let mut caches = CacheStorage::with_bucket_budget(10);

        {
            let static_bucket = caches.open("static-v1");
            static_bucket.put(
                "https://pwa.test/a.js#frag",
                make_resp("https://pwa.test/a.js", b"12345", 100),
            );
            static_bucket.put(
                "https://pwa.test/b.js",
                make_resp("https://pwa.test/b.js", b"67890", 200),
            );
            assert_eq!(static_bucket.total_bytes(), 10);
            // Adding a 6-byte item exceeds 10-byte budget and evicts LRU (a.js).
            static_bucket.put(
                "https://pwa.test/c.js",
                make_resp("https://pwa.test/c.js", b"abcdef", 300),
            );
        }

        // a.js evicted, b.js evicted too (5+6 > 10), c.js remains.
        assert!(caches.match_in("static-v1", "https://pwa.test/a.js").is_none());
        assert_eq!(
            caches
                .match_request("https://pwa.test/c.js")
                .map(|r| r.body.as_slice()),
            Some(&b"abcdef"[..])
        );

        caches.put(
            "api-v1",
            "https://pwa.test/api/user?id=7",
            make_resp("https://pwa.test/api/user?id=7", b"ok", 400),
        );
        assert_eq!(caches.keys(), vec!["api-v1", "static-v1"]);
        assert!(caches
            .get("api-v1")
            .unwrap()
            .match_with_options("https://pwa.test/api/user?id=99", true)
            .is_some());

        assert!(caches.delete("static-v1", "https://pwa.test/c.js"));
        assert!(!caches.delete("static-v1", "https://pwa.test/c.js"));
        assert!(caches.delete_cache("static-v1"));
        assert!(!caches.has("static-v1"));
    }

    #[test]
    fn fetch_strategies_cache_first_network_first_and_swr_work_online_and_offline() {
        let mut engine = ServiceWorkerEngine::new();
        {
            let reg = engine
                .register(
                    "https://pwa.test/",
                    "https://pwa.test/sw.js",
                    "app-shell-v1",
                    FetchStrategy::CacheFirst,
                )
                .unwrap();
            reg.add_route("/api/", FetchStrategy::NetworkFirst, Some(String::from("api-v1")));
            reg.add_route(
                "/feed/",
                FetchStrategy::StaleWhileRevalidate,
                Some(String::from("feed-v1")),
            );
        }

        // 1. CacheFirst: misses network once, then serves from cache without calling network.
        let mut net_calls = 0usize;
        let out1 = engine
            .fetch("https://pwa.test/index.html", |u| {
                net_calls += 1;
                Ok(make_resp(u, b"<h1>Shell v1</h1>", 100))
            })
            .unwrap();
        assert_eq!(out1.source, FetchSource::Network);
        assert_eq!(net_calls, 1);

        let out2 = engine
            .fetch("https://pwa.test/index.html", |_| {
                net_calls += 1;
                Err(FetchError::Offline)
            })
            .unwrap();
        assert_eq!(out2.source, FetchSource::Cache);
        assert_eq!(out2.response.body, b"<h1>Shell v1</h1>");
        assert_eq!(net_calls, 1); // network was never called on cache hit

        // 2. NetworkFirst: prefers live network when online, falls back to cache when offline.
        let api1 = engine
            .fetch("https://pwa.test/api/status", |u| {
                Ok(make_resp(u, b"{\"ok\":1}", 200))
            })
            .unwrap();
        assert_eq!(api1.source, FetchSource::Network);

        engine.offline = true;
        let api_offline = engine
            .fetch("https://pwa.test/api/status", |_| {
                panic!("network closure should not be called while engine.offline is true")
            })
            .unwrap();
        assert_eq!(api_offline.source, FetchSource::Cache);
        assert_eq!(api_offline.response.body, b"{\"ok\":1}");

        // Uncached URL while offline returns CacheMissAndOffline.
        assert_eq!(
            engine.fetch("https://pwa.test/api/missing", |_| Ok(make_resp("", b"", 0))),
            Err(FetchError::CacheMissAndOffline)
        );

        // 3. StaleWhileRevalidate: seeds on miss, then serves stale immediately while updating cache.
        engine.offline = false;
        let feed1 = engine
            .fetch("https://pwa.test/feed/latest", |u| {
                Ok(make_resp(u, b"v1", 300))
            })
            .unwrap();
        assert_eq!(feed1.source, FetchSource::Network);
        assert_eq!(feed1.response.body, b"v1");

        let feed2 = engine
            .fetch("https://pwa.test/feed/latest", |u| {
                Ok(make_resp(u, b"v2", 400))
            })
            .unwrap();
        assert_eq!(feed2.source, FetchSource::StaleCache);
        assert_eq!(feed2.response.body, b"v1");
        assert!(feed2.revalidated);
        assert!(!feed2.revalidation_needed);

        // Next request sees the revalidated v2 even if we go offline!
        engine.offline = true;
        let feed3 = engine
            .fetch("https://pwa.test/feed/latest", |_| Err(FetchError::Offline))
            .unwrap();
        assert_eq!(feed3.source, FetchSource::StaleCache);
        assert_eq!(feed3.response.body, b"v2");
        assert!(!feed3.revalidated);
        assert!(feed3.revalidation_needed);

        assert_eq!(engine.stats.cache_hits, 2); // index.html + offline /api/status
        assert_eq!(engine.stats.network_fetches, 3); // index.html + /api/status + /feed/latest
        assert_eq!(engine.stats.stale_serves, 2); // feed2 + feed3
        assert_eq!(engine.stats.revalidations, 4); // 3 seeds + feed2 background reval
        assert_eq!(engine.stats.offline_errors, 1); // /api/missing
    }

    #[test]
    fn relative_scopes_unregister_and_freshness_metadata_work() {
        let mut reg = ServiceWorkerRegistry::new();
        reg.register("/pwa/", "/pwa/sw.js").unwrap();
        assert_eq!(reg.get("/pwa/").map(|r| r.version), Some(1));
        // Re-registering same scope bumps version.
        reg.register("/pwa/", "/pwa/sw-v2.js").unwrap();
        assert_eq!(reg.get("/pwa/").map(|r| r.version), Some(2));
        assert_eq!(
            reg.match_scope("/pwa/dashboard").map(|r| r.script_url.as_str()),
            Some("/pwa/sw-v2.js")
        );
        assert!(reg.unregister("/pwa/"));
        assert!(reg.match_scope("/pwa/dashboard").is_none());

        let resp = CachedResponse::new("/pwa/app.js", 200, "text/javascript", b"js".to_vec(), 1000)
            .with_max_age_ms(500)
            .with_etag("\"v2\"");
        assert!(resp.is_fresh(1500));
        assert!(!resp.is_fresh(1501));
        assert_eq!(resp.etag.as_deref(), Some("\"v2\""));
    }
}
