// SPDX-License-Identifier: GPL-3.0-only
//! Kaleidoscope Live End-to-End Fetch & Streaming Redirect Pipeline
//! (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`).
//!
//! Orchestrates full WHATWG Fetch / RFC 9110 / RFC 9111 / RFC 6797 semantics
//! over any [`FetchTransport`] implementation:
//! 1. **HSTS Automatic Upgrade** ([`HstsStore`]): upgrades `http://` -> `https://`
//!    for preloaded and dynamically learned HSTS hosts (including after redirects),
//!    and ingests `Strict-Transport-Security` headers on HTTPS responses.
//! 2. **RFC 9111 HTTP Cache** ([`HttpCache`]): instant 0 ms `Fresh` cache hits,
//!    automatic `If-None-Match` / `If-Modified-Since` injection + `304 Not Modified`
//!    revalidation, and `no-store` bypass.
//! 3. **CORS Preflight & Response Validation** ([`CorsPolicy`], [`CorsPreflightCache`]):
//!    automatic `OPTIONS` preflight for cross-origin non-safelisted methods/headers,
//!    preflight caching, and strict refusal of `Access-Control-Allow-Origin: *` when
//!    credentials are included.
//! 4. **Redirect Following** (`301`/`302`/`303`/`307`/`308`): loop/hop cap
//!    ([`MAX_REDIRECTS`] = 20), `303` POST->GET downgrade (and `301`/`302` POST->GET),
//!    `307`/`308` method & body preservation, and cross-origin `Authorization` /
//!    `Cookie` / `Proxy-Authorization` header stripping.
//! 5. **Streaming `206 Partial Content` & Content-Encoding Decompression**:
//!    `RangeAssembler`-backed multi-chunk range streaming and `gzip`/`deflate`/
//!    `brotli`/`zstd` decoding with decompression-bomb protection ([`DecoderLimits`]).
//! 6. **Mid-Flight Cancellation** ([`AbortController`], [`AbortSignal`]): atomic
//!    cancellation checked before and after every network step, preflight, redirect
//!    hop, and range chunk.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use sex_http::http_cache_compress::{
    decode_content_chain, parse_content_encoding_header, parse_content_range, CacheControl,
    CacheLookup, CachedResponse, ContentRange, DecodeError, DecoderLimits, HttpCache,
    RangeAssembler, RangeError,
};
use sex_http::tls13_trust_hsts::HstsStore;
use sex_http::web_security_policy::{
    CorsCredentialsMode, CorsDecision, CorsPolicy, CorsPreflightCache, CorsRejectionReason,
    CorsRequest, Origin, ParsedUrl,
};

/// Maximum number of redirect hops allowed per WHATWG Fetch Standard §4.4.
pub const MAX_REDIRECTS: usize = 20;

/// Default RFC 9111 HTTP cache capacity (16 MiB).
pub const DEFAULT_HTTP_CACHE_BYTES: usize = 16 * 1024 * 1024;

// ============================================================================
// AbortController / AbortSignal (Mid-Flight Cancellation)
// ============================================================================

/// Shared atomic cancellation signal checked throughout [`LiveFetchPipeline`].
#[derive(Clone, Debug)]
pub struct AbortSignal {
    aborted: Arc<AtomicBool>,
}

impl AbortSignal {
    /// Returns `true` if cancellation has been triggered.
    #[inline]
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::Acquire)
    }
}

/// Controller paired with one or more [`AbortSignal`] clones to cancel fetches mid-flight.
#[derive(Clone, Debug)]
pub struct AbortController {
    aborted: Arc<AtomicBool>,
}

impl AbortController {
    /// Creates a new non-aborted [`AbortController`].
    pub fn new() -> Self {
        Self {
            aborted: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Produces a clonable [`AbortSignal`] bound to this controller.
    pub fn signal(&self) -> AbortSignal {
        AbortSignal {
            aborted: Arc::clone(&self.aborted),
        }
    }

    /// Triggers cancellation for all fetches observing this controller's signal.
    pub fn abort(&self) {
        self.aborted.store(true, Ordering::Release);
    }

    /// Returns `true` if [`Self::abort`] has been called.
    #[inline]
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::Acquire)
    }
}

impl Default for AbortController {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// Redirect Policy, Request, Response & Error Types
// ============================================================================

/// Controls how [`LiveFetchPipeline`] handles HTTP `3xx` redirect responses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedirectPolicy {
    /// Automatically follow `301`/`302`/`303`/`307`/`308` up to `max_redirects`.
    Follow,
    /// Return the `3xx` response directly without following `Location`.
    Manual,
    /// Fail immediately with [`FetchError::RedirectDisallowed`] on any redirect.
    Error,
}

impl Default for RedirectPolicy {
    fn default() -> Self {
        Self::Follow
    }
}

/// Cache disposition recorded for a completed [`FetchResponse`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchCacheStatus {
    /// Served directly from [`HttpCache`] with 0 network round-trips.
    FreshHit,
    /// Validated with `If-None-Match` / `If-Modified-Since` and refreshed via `304 Not Modified`.
    Revalidated304,
    /// Fetched from the network (and stored if cacheable).
    Network,
    /// Cache bypassed due to `Cache-Control: no-store` on request or response.
    BypassNoStore,
}

/// Outgoing Fetch request descriptor.
#[derive(Clone, Debug)]
pub struct FetchRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Requesting document origin. When `Some`, cross-origin requests enforce CORS.
    pub origin: Option<Origin>,
    /// Credentials policy for CORS evaluation (`Omit`, `SameOrigin`, `Include`).
    pub credentials: CorsCredentialsMode,
    /// Redirect handling mode (`Follow`, `Manual`, `Error`).
    pub redirect_policy: RedirectPolicy,
    /// Maximum redirect hops when `redirect_policy == RedirectPolicy::Follow`.
    pub max_redirects: usize,
    /// Optional cancellation signal checked before and after every network step.
    pub abort_signal: Option<AbortSignal>,
}

impl FetchRequest {
    /// Creates a `GET` request with default Fetch policies (`Follow`, `MAX_REDIRECTS`, `SameOrigin`).
    pub fn get(url: &str) -> Self {
        Self {
            url: url.to_string(),
            method: String::from("GET"),
            headers: Vec::new(),
            body: Vec::new(),
            origin: None,
            credentials: CorsCredentialsMode::SameOrigin,
            redirect_policy: RedirectPolicy::Follow,
            max_redirects: MAX_REDIRECTS,
            abort_signal: None,
        }
    }

    /// Creates a request with an explicit HTTP method.
    pub fn with_method(method: &str, url: &str) -> Self {
        let mut req = Self::get(url);
        req.method = method.trim().to_ascii_uppercase();
        req
    }

    /// Appends a request header.
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    /// Sets the request body.
    pub fn body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }

    /// Sets the requesting origin for CORS enforcement.
    pub fn origin(mut self, origin: Origin) -> Self {
        self.origin = Some(origin);
        self
    }

    /// Sets the CORS credentials mode.
    pub fn credentials(mut self, credentials: CorsCredentialsMode) -> Self {
        self.credentials = credentials;
        self
    }

    /// Sets the redirect policy.
    pub fn redirect_policy(mut self, policy: RedirectPolicy) -> Self {
        self.redirect_policy = policy;
        self
    }

    /// Attaches an [`AbortSignal`] for mid-flight cancellation.
    pub fn abort_signal(mut self, signal: AbortSignal) -> Self {
        self.abort_signal = Some(signal);
        self
    }
}

/// Completed Fetch response produced by [`LiveFetchPipeline`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchResponse {
    /// Final resolved URL after HSTS upgrades and redirect hops.
    pub final_url: String,
    /// HTTP status code (e.g. `200`, `206`, or `3xx` under [`RedirectPolicy::Manual`]).
    pub status: u16,
    /// Response headers (with `Content-Encoding` stripped once decoded).
    pub headers: Vec<(String, String)>,
    /// Final decoded (and, for ranged streams, assembled) response body.
    pub body: Vec<u8>,
    /// `true` if the response was satisfied from [`HttpCache`] (`FreshHit` or `Revalidated304`).
    pub from_cache: bool,
    /// `true` if a stale cache entry was revalidated via `304 Not Modified`.
    pub revalidated: bool,
    /// Detailed cache disposition.
    pub cache_status: FetchCacheStatus,
    /// `true` if any hop was automatically upgraded from `http://` to `https://` via HSTS.
    pub hsts_upgraded: bool,
    /// Ordered list of URLs visited (initial upgraded URL followed by each redirect target).
    pub redirect_chain: Vec<String>,
    /// `true` if sensitive headers (`Authorization`/`Cookie`/`Proxy-Authorization`) were stripped
    /// on a cross-origin redirect.
    pub stripped_sensitive_headers: bool,
    /// Headers exposed to cross-origin callers via `Access-Control-Expose-Headers`.
    pub cors_exposed_headers: Vec<String>,
    /// Parsed `Content-Range` header when `status == 206`.
    pub content_range: Option<ContentRange>,
    /// Number of `206 Partial Content` chunks assembled (1+ for ranged streaming, 0 otherwise).
    pub chunks_assembled: usize,
}

impl FetchResponse {
    /// Case-insensitive lookup for the first matching response header value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Errors returned by [`LiveFetchPipeline`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    /// URL could not be parsed or had an invalid redirect target.
    InvalidUrl(String),
    /// Request was cancelled via [`AbortSignal`] before or during flight.
    Aborted,
    /// CORS preflight or actual response check was rejected.
    CorsRejected(CorsRejectionReason),
    /// CORS `OPTIONS` preflight returned a non-2xx HTTP status.
    CorsPreflightFailed { status: u16 },
    /// Redirect encountered while [`RedirectPolicy::Error`] was active.
    RedirectDisallowed { status: u16 },
    /// Redirect response was missing a `Location` header.
    MissingRedirectLocation,
    /// Redirect chain exceeded the configured hop cap (default [`MAX_REDIRECTS`] = 20).
    TooManyRedirects { max: usize },
    /// Compressed response exceeded [`DecoderLimits`] (decompression bomb refused).
    DecompressionBomb,
    /// Content-Encoding header or compressed stream failed decoding.
    DecodeFailed(DecodeError),
    /// `Range` / `Content-Range` / `206 Partial Content` assembly error.
    RangeFailed(RangeError),
    /// Underlying network transport failure.
    Transport(String),
}

// ============================================================================
// Pluggable Network Transport Trait
// ============================================================================

/// Wire-level HTTP request passed from [`LiveFetchPipeline`] to a [`FetchTransport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawNetworkRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl RawNetworkRequest {
    /// Case-insensitive lookup for a request header value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Wire-level HTTP response returned by a [`FetchTransport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawNetworkResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Abstract network transport (H1/H2/H3 socket pool in production, deterministic mock in tests).
pub trait FetchTransport {
    fn send(&mut self, request: &RawNetworkRequest) -> Result<RawNetworkResponse, String>;
}

// ============================================================================
// LiveFetchPipeline
// ============================================================================

/// End-to-end Fetch, HSTS, RFC 9111 Cache, CORS, Redirect, Range & Decompression pipeline.
#[derive(Clone, Debug)]
pub struct LiveFetchPipeline {
    hsts: HstsStore,
    http_cache: HttpCache,
    preflight_cache: CorsPreflightCache,
    decoder_limits: DecoderLimits,
}

impl LiveFetchPipeline {
    /// Creates a pipeline with built-in HSTS preloads, 16 MiB HTTP cache, and default bomb limits.
    pub fn new() -> Self {
        Self {
            hsts: HstsStore::new(),
            http_cache: HttpCache::new(DEFAULT_HTTP_CACHE_BYTES),
            preflight_cache: CorsPreflightCache::new(),
            decoder_limits: DecoderLimits::default(),
        }
    }

    /// Creates a pipeline with custom HTTP cache capacity and decompression bomb limits.
    pub fn with_config(cache_max_bytes: usize, decoder_limits: DecoderLimits) -> Self {
        Self {
            hsts: HstsStore::new(),
            http_cache: HttpCache::new(cache_max_bytes),
            preflight_cache: CorsPreflightCache::new(),
            decoder_limits,
        }
    }

    /// Mutable access to the HSTS store (e.g. for custom dynamic policies or expiration).
    pub fn hsts_mut(&mut self) -> &mut HstsStore {
        &mut self.hsts
    }

    /// Read-only access to the HSTS store.
    pub fn hsts(&self) -> &HstsStore {
        &self.hsts
    }

    /// Read-only access to the RFC 9111 HTTP cache.
    pub fn http_cache(&self) -> &HttpCache {
        &self.http_cache
    }

    /// Read-only access to the CORS preflight cache.
    pub fn preflight_cache(&self) -> &CorsPreflightCache {
        &self.preflight_cache
    }

    /// Updates the decompression bomb protection limits.
    pub fn set_decoder_limits(&mut self, limits: DecoderLimits) {
        self.decoder_limits = limits;
    }

    /// Executes a full end-to-end Fetch request at Unix timestamp `now_secs`.
    pub fn fetch<T: FetchTransport>(
        &mut self,
        request: FetchRequest,
        now_secs: u64,
        transport: &mut T,
    ) -> Result<FetchResponse, FetchError> {
        check_aborted(&request.abort_signal)?;

        // 1. Initial HSTS upgrade (`http://` -> `https://`)
        let initial_upgraded = self.hsts.upgrade_url(&request.url, now_secs);
        let mut hsts_upgraded = initial_upgraded != request.url;
        let mut current_url = initial_upgraded;
        let mut current_parsed =
            ParsedUrl::parse(&current_url).ok_or_else(|| FetchError::InvalidUrl(current_url.clone()))?;

        let mut current_method = request.method.trim().to_ascii_uppercase();
        if current_method.is_empty() {
            current_method = String::from("GET");
        }
        let mut current_headers = request.headers;
        let mut current_body = request.body;
        let mut redirect_chain = vec![current_url.clone()];
        let mut redirect_count: usize = 0;
        let mut stripped_sensitive_headers = false;

        loop {
            check_aborted(&request.abort_signal)?;

            let req_no_store = request_has_no_store(&current_headers);
            let has_range_header = find_header(&current_headers, "range").is_some();
            let cacheable_method = current_method == "GET" || current_method == "HEAD";
            let can_consult_cache = cacheable_method && !req_no_store && !has_range_header;

            // 2. RFC 9111 HTTP Cache lookup (before hitting network)
            let mut revalidating = false;
            let mut outgoing_headers = current_headers.clone();

            if can_consult_cache {
                let lookup = self
                    .http_cache
                    .lookup(&current_url, &current_headers, now_secs);
                match lookup {
                    CacheLookup::Fresh { response, .. } => {
                        let cors_exposed = evaluate_cors_actual_if_needed(
                            &request.origin,
                            request.credentials,
                            &current_parsed,
                            &current_method,
                            &current_headers,
                            &response.headers,
                        )?;
                        return Ok(FetchResponse {
                            final_url: current_url,
                            status: response.status,
                            headers: response.headers,
                            body: response.body,
                            from_cache: true,
                            revalidated: false,
                            cache_status: FetchCacheStatus::FreshHit,
                            hsts_upgraded,
                            redirect_chain,
                            stripped_sensitive_headers,
                            cors_exposed_headers: cors_exposed,
                            content_range: None,
                            chunks_assembled: 0,
                        });
                    }
                    CacheLookup::RevalidateWithEtag { .. }
                    | CacheLookup::StaleWhileRevalidate { .. } => {
                        for (k, v) in lookup.conditional_request_headers() {
                            if find_header(&outgoing_headers, &k).is_none() {
                                outgoing_headers.push((k, v));
                            }
                        }
                        revalidating = true;
                    }
                    CacheLookup::Miss => {}
                }
            }

            // 3. CORS preflight (`OPTIONS`) if cross-origin & required
            let cors_req = request.origin.as_ref().map(|origin| CorsRequest {
                origin: origin.clone(),
                target_url: current_parsed.clone(),
                method: current_method.clone(),
                headers: outgoing_headers.clone(),
                credentials: request.credentials,
            });

            if let Some(ref creq) = cors_req {
                if creq.is_cross_origin() {
                    if CorsPolicy::check_preflight_requirement(
                        creq,
                        Some(&self.preflight_cache),
                        now_secs,
                    )
                    .is_some()
                    {
                        check_aborted(&request.abort_signal)?;
                        let preflight_req = RawNetworkRequest {
                            url: current_url.clone(),
                            method: String::from("OPTIONS"),
                            headers: creq.build_preflight_headers(),
                            body: Vec::new(),
                        };
                        let preflight_resp = transport
                            .send(&preflight_req)
                            .map_err(FetchError::Transport)?;
                        check_aborted(&request.abort_signal)?;

                        if !(200..=299).contains(&preflight_resp.status) {
                            return Err(FetchError::CorsPreflightFailed {
                                status: preflight_resp.status,
                            });
                        }
                        let hdr_refs: Vec<(&str, &str)> = preflight_resp
                            .headers
                            .iter()
                            .map(|(k, v)| (k.as_str(), v.as_str()))
                            .collect();
                        let policy = CorsPolicy::from_headers(&hdr_refs);
                        match policy.evaluate_preflight(creq) {
                            CorsDecision::Allowed { .. } => {
                                self.preflight_cache.insert(creq, &policy, now_secs);
                            }
                            CorsDecision::Rejected(reason) => {
                                return Err(FetchError::CorsRejected(reason));
                            }
                            CorsDecision::PreflightRequired { .. } => {
                                return Err(FetchError::CorsPreflightFailed {
                                    status: preflight_resp.status,
                                });
                            }
                        }
                    }

                    // Attach `Origin` header to cross-origin actual request if missing.
                    if find_header(&outgoing_headers, "origin").is_none() {
                        outgoing_headers.push((String::from("Origin"), creq.origin.serialize()));
                    }
                }
            }

            // Send actual network request
            check_aborted(&request.abort_signal)?;
            let wire_req = RawNetworkRequest {
                url: current_url.clone(),
                method: current_method.clone(),
                headers: outgoing_headers,
                body: current_body.clone(),
            };
            let raw_resp = transport.send(&wire_req).map_err(FetchError::Transport)?;
            check_aborted(&request.abort_signal)?;

            // Learn dynamic HSTS header on HTTPS responses (RFC 6797 §8.1)
            if current_parsed.scheme == "https" {
                if let Some(hsts_val) = find_header(&raw_resp.headers, "strict-transport-security") {
                    let _ = self
                        .hsts
                        .apply_header(&current_parsed.host, hsts_val, true, now_secs);
                }
            }

            // Handle `304 Not Modified` cache revalidation
            if raw_resp.status == 304 && revalidating {
                let cors_exposed = evaluate_cors_actual_if_needed(
                    &request.origin,
                    request.credentials,
                    &current_parsed,
                    &current_method,
                    &current_headers,
                    &raw_resp.headers,
                )?;
                if let Some(refreshed) = self.http_cache.revalidate_304(
                    &current_url,
                    &current_headers,
                    &raw_resp.headers,
                    now_secs,
                ) {
                    return Ok(FetchResponse {
                        final_url: current_url,
                        status: refreshed.status,
                        headers: refreshed.headers,
                        body: refreshed.body,
                        from_cache: true,
                        revalidated: true,
                        cache_status: FetchCacheStatus::Revalidated304,
                        hsts_upgraded,
                        redirect_chain,
                        stripped_sensitive_headers,
                        cors_exposed_headers: cors_exposed,
                        content_range: None,
                        chunks_assembled: 0,
                    });
                }
            }

            // 4. Redirect handling (`301`/`302`/`303`/`307`/`308`)
            if is_redirect_status(raw_resp.status) {
                // Cross-origin redirects must still satisfy CORS if origin is set.
                let _ = evaluate_cors_actual_if_needed(
                    &request.origin,
                    request.credentials,
                    &current_parsed,
                    &current_method,
                    &current_headers,
                    &raw_resp.headers,
                )?;

                match request.redirect_policy {
                    RedirectPolicy::Manual => {
                        return Ok(FetchResponse {
                            final_url: current_url,
                            status: raw_resp.status,
                            headers: raw_resp.headers,
                            body: raw_resp.body,
                            from_cache: false,
                            revalidated: false,
                            cache_status: FetchCacheStatus::Network,
                            hsts_upgraded,
                            redirect_chain,
                            stripped_sensitive_headers,
                            cors_exposed_headers: Vec::new(),
                            content_range: None,
                            chunks_assembled: 0,
                        });
                    }
                    RedirectPolicy::Error => {
                        return Err(FetchError::RedirectDisallowed {
                            status: raw_resp.status,
                        });
                    }
                    RedirectPolicy::Follow => {
                        if redirect_count >= request.max_redirects {
                            return Err(FetchError::TooManyRedirects {
                                max: request.max_redirects,
                            });
                        }
                        let location = find_header(&raw_resp.headers, "location")
                            .ok_or(FetchError::MissingRedirectLocation)?;
                        let resolved = resolve_redirect_url(&current_parsed, location)
                            .ok_or_else(|| FetchError::InvalidUrl(location.to_string()))?;

                        // Re-apply HSTS upgrade to redirect target!
                        let upgraded_next = self.hsts.upgrade_url(&resolved, now_secs);
                        if upgraded_next != resolved {
                            hsts_upgraded = true;
                        }
                        let next_parsed = ParsedUrl::parse(&upgraded_next)
                            .ok_or_else(|| FetchError::InvalidUrl(upgraded_next.clone()))?;

                        // Cross-origin redirect: strip Authorization / Cookie / Proxy-Authorization
                        if !current_parsed.origin().is_same_origin(&next_parsed.origin()) {
                            let before_len = current_headers.len();
                            current_headers.retain(|(k, _)| !is_sensitive_cross_origin_header(k));
                            if current_headers.len() < before_len {
                                stripped_sensitive_headers = true;
                            }
                        }

                        // Method & body rewrite per Fetch §4.4:
                        // - 303: downgrade non-GET/HEAD to GET and clear body
                        // - 301/302: downgrade POST to GET and clear body
                        // - 307/308: preserve method & body
                        let downgrade_to_get = (raw_resp.status == 303
                            && current_method != "GET"
                            && current_method != "HEAD")
                            || (matches!(raw_resp.status, 301 | 302) && current_method == "POST");
                        if downgrade_to_get {
                            current_method = String::from("GET");
                            current_body.clear();
                            current_headers.retain(|(k, _)| {
                                !k.eq_ignore_ascii_case("content-type")
                                    && !k.eq_ignore_ascii_case("content-length")
                                    && !k.eq_ignore_ascii_case("content-encoding")
                            });
                        }

                        redirect_count += 1;
                        current_url = upgraded_next;
                        current_parsed = next_parsed;
                        redirect_chain.push(current_url.clone());
                        continue;
                    }
                }
            }

            // CORS validation on actual response
            let cors_exposed = evaluate_cors_actual_if_needed(
                &request.origin,
                request.credentials,
                &current_parsed,
                &current_method,
                &current_headers,
                &raw_resp.headers,
            )?;

            // 5. Content-Encoding decompression with decompression-bomb protection
            let (decoded_body, final_headers) =
                self.decode_response_body(&raw_resp.headers, &raw_resp.body)?;

            // Parse `Content-Range` when `206 Partial Content`
            let content_range = if raw_resp.status == 206 {
                match find_header(&final_headers, "content-range") {
                    Some(cr_hdr) => Some(
                        parse_content_range(cr_hdr).map_err(FetchError::RangeFailed)?,
                    ),
                    None => None,
                }
            } else {
                None
            };

            // RFC 9111 HTTP Cache store (for cacheable 200 OK responses without `no-store`)
            let resp_no_store = response_has_no_store(&final_headers);
            let cache_status = if req_no_store || resp_no_store {
                FetchCacheStatus::BypassNoStore
            } else {
                if cacheable_method && raw_resp.status == 200 && !has_range_header {
                    let cached = CachedResponse::from_response(
                        raw_resp.status,
                        final_headers.clone(),
                        decoded_body.clone(),
                        now_secs,
                    );
                    let _ = self
                        .http_cache
                        .store(&current_url, &current_headers, cached, now_secs);
                }
                FetchCacheStatus::Network
            };

            return Ok(FetchResponse {
                final_url: current_url,
                status: raw_resp.status,
                headers: final_headers,
                body: decoded_body,
                from_cache: false,
                revalidated: false,
                cache_status,
                hsts_upgraded,
                redirect_chain,
                stripped_sensitive_headers,
                cors_exposed_headers: cors_exposed,
                content_range,
                chunks_assembled: 0,
            });
        }
    }

    /// Streams a media/file resource via chunked `206 Partial Content` `Range` requests,
    /// assembling all chunks into a contiguous payload via [`RangeAssembler`].
    ///
    /// Checks [`AbortSignal`] before every chunk request. If the origin responds with
    /// `200 OK` on the first request (ranges unsupported), returns that full response directly.
    pub fn fetch_ranged_stream<T: FetchTransport>(
        &mut self,
        base_request: FetchRequest,
        chunk_size: u64,
        max_total_bytes: usize,
        now_secs: u64,
        transport: &mut T,
    ) -> Result<FetchResponse, FetchError> {
        if chunk_size == 0 {
            return Err(FetchError::RangeFailed(RangeError::InvalidSyntax));
        }
        check_aborted(&base_request.abort_signal)?;

        let mut assembler = RangeAssembler::new(None, max_total_bytes);
        let mut chunks_assembled: usize = 0;
        let mut next_start: u64 = 0;
        let mut last_meta: Option<FetchResponse> = None;

        while !assembler.is_complete() {
            check_aborted(&base_request.abort_signal)?;

            let end = match assembler.total_length() {
                Some(total) if total > 0 => {
                    next_start.saturating_add(chunk_size - 1).min(total - 1)
                }
                _ => next_start.saturating_add(chunk_size - 1),
            };

            let mut chunk_req = base_request.clone();
            chunk_req
                .headers
                .retain(|(k, _)| !k.eq_ignore_ascii_case("range"));
            chunk_req.headers.push((
                String::from("Range"),
                format!("bytes={}-{}", next_start, end),
            ));

            let resp = self.fetch(chunk_req, now_secs, transport)?;

            if resp.status == 200 && chunks_assembled == 0 {
                // Origin ignored Range and returned the full representation.
                return Ok(resp);
            }
            if resp.status == 416 {
                return Err(FetchError::RangeFailed(RangeError::Unsatisfiable));
            }
            if resp.status != 206 {
                return Err(FetchError::RangeFailed(RangeError::InvalidSyntax));
            }

            let cr = resp
                .content_range
                .ok_or(FetchError::RangeFailed(RangeError::InvalidSyntax))?;
            let prev_received = assembler.received_bytes();
            assembler
                .insert_chunk(&cr, &resp.body)
                .map_err(FetchError::RangeFailed)?;
            chunks_assembled += 1;

            if assembler.received_bytes() == prev_received && !assembler.is_complete() {
                return Err(FetchError::RangeFailed(RangeError::Unsatisfiable));
            }

            last_meta = Some(resp);

            if !assembler.is_complete() {
                let missing = assembler.missing_ranges();
                if let Some(first_gap) = missing.first() {
                    next_start = first_gap.start;
                } else {
                    // Total length not yet known; advance past what we just received.
                    next_start = end.saturating_add(1);
                }
            }
        }

        let assembled = assembler
            .assemble()
            .ok_or(FetchError::RangeFailed(RangeError::Unsatisfiable))?;

        let mut final_resp = last_meta.unwrap_or(FetchResponse {
            final_url: base_request.url,
            status: 200,
            headers: Vec::new(),
            body: Vec::new(),
            from_cache: false,
            revalidated: false,
            cache_status: FetchCacheStatus::Network,
            hsts_upgraded: false,
            redirect_chain: Vec::new(),
            stripped_sensitive_headers: false,
            cors_exposed_headers: Vec::new(),
            content_range: None,
            chunks_assembled: 0,
        });
        final_resp.status = 200;
        final_resp.body = assembled;
        final_resp.chunks_assembled = chunks_assembled;
        final_resp.content_range = None;
        final_resp
            .headers
            .retain(|(k, _)| !k.eq_ignore_ascii_case("content-range"));
        Ok(final_resp)
    }

    fn decode_response_body(
        &self,
        headers: &[(String, String)],
        raw_body: &[u8],
    ) -> Result<(Vec<u8>, Vec<(String, String)>), FetchError> {
        let mut encoding_values: Vec<&str> = Vec::new();
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("content-encoding") {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    encoding_values.push(trimmed);
                }
            }
        }

        if encoding_values.is_empty() {
            return Ok((raw_body.to_vec(), headers.to_vec()));
        }

        let joined = encoding_values.join(", ");
        let encodings = parse_content_encoding_header(&joined).map_err(FetchError::DecodeFailed)?;
        let decoded = decode_content_chain(&encodings, raw_body, &self.decoder_limits).map_err(
            |e| match e {
                DecodeError::BombDetected => FetchError::DecompressionBomb,
                other => FetchError::DecodeFailed(other),
            },
        )?;

        let cleaned_headers: Vec<(String, String)> = headers
            .iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case("content-encoding"))
            .cloned()
            .collect();
        Ok((decoded, cleaned_headers))
    }
}

impl Default for LiveFetchPipeline {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// Internal Helpers
// ============================================================================

#[inline]
fn check_aborted(signal: &Option<AbortSignal>) -> Result<(), FetchError> {
    if let Some(sig) = signal {
        if sig.is_aborted() {
            return Err(FetchError::Aborted);
        }
    }
    Ok(())
}

#[inline]
fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

#[inline]
fn is_sensitive_cross_origin_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("cookie")
        || name.eq_ignore_ascii_case("proxy-authorization")
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn combined_cache_control(headers: &[(String, String)]) -> CacheControl {
    let mut combined = String::new();
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("cache-control") {
            if !combined.is_empty() {
                combined.push(',');
            }
            combined.push_str(v);
        }
    }
    CacheControl::parse(&combined)
}

fn request_has_no_store(headers: &[(String, String)]) -> bool {
    combined_cache_control(headers).no_store
}

fn response_has_no_store(headers: &[(String, String)]) -> bool {
    combined_cache_control(headers).no_store
}

fn evaluate_cors_actual_if_needed(
    origin: &Option<Origin>,
    credentials: CorsCredentialsMode,
    target_url: &ParsedUrl,
    method: &str,
    req_headers: &[(String, String)],
    resp_headers: &[(String, String)],
) -> Result<Vec<String>, FetchError> {
    let Some(ref orig) = origin else {
        return Ok(Vec::new());
    };
    let creq = CorsRequest {
        origin: orig.clone(),
        target_url: target_url.clone(),
        method: method.to_string(),
        headers: req_headers.to_vec(),
        credentials,
    };
    if !creq.is_cross_origin() {
        return Ok(Vec::new());
    }
    let hdr_refs: Vec<(&str, &str)> = resp_headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let policy = CorsPolicy::from_headers(&hdr_refs);
    match policy.evaluate_actual(&creq) {
        CorsDecision::Allowed {
            exposed_headers, ..
        } => Ok(exposed_headers),
        CorsDecision::Rejected(reason) => Err(FetchError::CorsRejected(reason)),
        CorsDecision::PreflightRequired { .. } => Ok(Vec::new()),
    }
}

/// Resolves an HTTP `Location` header (absolute, scheme-relative, root-relative, or relative)
/// against `base`.
fn resolve_redirect_url(base: &ParsedUrl, location: &str) -> Option<String> {
    let loc = location.trim();
    if loc.is_empty() {
        return None;
    }
    if loc.contains("://") {
        let parsed = ParsedUrl::parse(loc)?;
        return Some(parsed.without_fragment());
    }
    if loc.starts_with("//") {
        let candidate = format!("{}:{}", base.scheme, loc);
        let parsed = ParsedUrl::parse(&candidate)?;
        return Some(parsed.without_fragment());
    }
    let origin_str = base.origin().serialize();
    if loc.starts_with('/') {
        let candidate = format!("{}{}", origin_str, loc);
        let parsed = ParsedUrl::parse(&candidate)?;
        return Some(parsed.without_fragment());
    }
    let base_dir = match base.path.rfind('/') {
        Some(idx) => &base.path[..=idx],
        None => "/",
    };
    let candidate = format!("{}{}{}", origin_str, base_dir, loc);
    let parsed = ParsedUrl::parse(&candidate)?;
    Some(parsed.without_fragment())
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::boxed::Box;
    use sex_http::http_cache_compress::{
        encode_gzip_stored, format_content_range, parse_range_header, resolve_byte_ranges,
        ContentRange,
    };

    /// Deterministic closure-backed mock transport recording every wire request sent.
    struct MockTransport {
        sent: Vec<RawNetworkRequest>,
        handler: Box<dyn FnMut(&RawNetworkRequest, usize) -> Result<RawNetworkResponse, String>>,
    }

    impl MockTransport {
        fn new<F>(f: F) -> Self
        where
            F: FnMut(&RawNetworkRequest, usize) -> Result<RawNetworkResponse, String> + 'static,
        {
            Self {
                sent: Vec::new(),
                handler: Box::new(f),
            }
        }
    }

    impl FetchTransport for MockTransport {
        fn send(&mut self, request: &RawNetworkRequest) -> Result<RawNetworkResponse, String> {
            let idx = self.sent.len();
            self.sent.push(request.clone());
            (self.handler)(request, idx)
        }
    }

    fn ok_resp(body: &[u8], headers: &[(&str, &str)]) -> RawNetworkResponse {
        RawNetworkResponse {
            status: 200,
            headers: headers
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            body: body.to_vec(),
        }
    }

    #[test]
    fn test_01_hsts_preload_and_dynamic_http_to_https_upgrade() {
        let mut pipeline = LiveFetchPipeline::new();
        let mut transport = MockTransport::new(|req, _| {
            if req.url == "https://github.com/sexos/kaleidoscope" {
                Ok(ok_resp(b"preloaded-ok", &[]))
            } else if req.url == "https://dynamic.example/seed" {
                Ok(ok_resp(
                    b"seeded",
                    &[(
                        "Strict-Transport-Security",
                        "max-age=86400; includeSubDomains",
                    )],
                ))
            } else if req.url == "https://sub.dynamic.example/app" {
                Ok(ok_resp(b"sub-upgraded", &[]))
            } else {
                Err(format!("unexpected url: {}", req.url))
            }
        });

        // Built-in HSTS preload upgrades `http://github.com/...` -> `https://github.com/...`
        let r1 = pipeline
            .fetch(
                FetchRequest::get("http://github.com/sexos/kaleidoscope"),
                1_000,
                &mut transport,
            )
            .unwrap();
        assert!(r1.hsts_upgraded);
        assert_eq!(r1.final_url, "https://github.com/sexos/kaleidoscope");
        assert_eq!(r1.body, b"preloaded-ok");
        assert_eq!(transport.sent[0].url, "https://github.com/sexos/kaleidoscope");

        // Dynamic HSTS header learned on HTTPS upgrades subsequent subdomain HTTP request
        let r2 = pipeline
            .fetch(
                FetchRequest::get("https://dynamic.example/seed"),
                1_000,
                &mut transport,
            )
            .unwrap();
        assert!(!r2.hsts_upgraded);

        let r3 = pipeline
            .fetch(
                FetchRequest::get("http://sub.dynamic.example/app"),
                1_050,
                &mut transport,
            )
            .unwrap();
        assert!(r3.hsts_upgraded);
        assert_eq!(r3.final_url, "https://sub.dynamic.example/app");
        assert_eq!(r3.body, b"sub-upgraded");
    }

    #[test]
    fn test_02_rfc9111_cache_fresh_hit_and_no_store_bypass() {
        let mut pipeline = LiveFetchPipeline::new();
        let mut transport = MockTransport::new(|req, _| {
            if req.url.ends_with("/static.js") {
                Ok(ok_resp(
                    b"console.log('cached');",
                    &[("Cache-Control", "public, max-age=120")],
                ))
            } else {
                Ok(ok_resp(
                    b"secret-banking-balance",
                    &[("Cache-Control", "no-store")],
                ))
            }
        });

        // First request populates cache
        let first = pipeline
            .fetch(
                FetchRequest::get("https://cdn.example/static.js"),
                5_000,
                &mut transport,
            )
            .unwrap();
        assert!(!first.from_cache);
        assert_eq!(first.cache_status, FetchCacheStatus::Network);
        assert_eq!(transport.sent.len(), 1);

        // Second request within max-age=120 is an instant 0 ms FreshHit (no network call)
        let second = pipeline
            .fetch(
                FetchRequest::get("https://cdn.example/static.js"),
                5_060,
                &mut transport,
            )
            .unwrap();
        assert!(second.from_cache);
        assert!(!second.revalidated);
        assert_eq!(second.cache_status, FetchCacheStatus::FreshHit);
        assert_eq!(second.body, b"console.log('cached');");
        assert_eq!(transport.sent.len(), 1);

        // `no-store` response is never stored; every fetch hits the network
        let ns1 = pipeline
            .fetch(
                FetchRequest::get("https://bank.example/balance"),
                5_060,
                &mut transport,
            )
            .unwrap();
        assert_eq!(ns1.cache_status, FetchCacheStatus::BypassNoStore);
        let ns2 = pipeline
            .fetch(
                FetchRequest::get("https://bank.example/balance"),
                5_061,
                &mut transport,
            )
            .unwrap();
        assert_eq!(ns2.cache_status, FetchCacheStatus::BypassNoStore);
        assert!(!ns2.from_cache);
        assert_eq!(transport.sent.len(), 3);
    }

    #[test]
    fn test_03_rfc9111_etag_revalidation_304_not_modified() {
        let mut pipeline = LiveFetchPipeline::new();
        let mut transport = MockTransport::new(|req, _| {
            if let Some(inm) = req.header("if-none-match") {
                assert_eq!(inm, "\"etag-v1\"");
                Ok(RawNetworkResponse {
                    status: 304,
                    headers: vec![
                        (String::from("ETag"), String::from("\"etag-v1\"")),
                        (String::from("Cache-Control"), String::from("max-age=300")),
                    ],
                    body: Vec::new(),
                })
            } else {
                Ok(ok_resp(
                    b"article-body-v1",
                    &[
                        ("ETag", "\"etag-v1\""),
                        ("Cache-Control", "max-age=10"),
                    ],
                ))
            }
        });

        let r1 = pipeline
            .fetch(
                FetchRequest::get("https://news.example/story"),
                1_000,
                &mut transport,
            )
            .unwrap();
        assert_eq!(r1.body, b"article-body-v1");
        assert_eq!(transport.sent.len(), 1);

        // At t = 1_050 (stale), pipeline injects If-None-Match and handles 304 Not Modified
        let r2 = pipeline
            .fetch(
                FetchRequest::get("https://news.example/story"),
                1_050,
                &mut transport,
            )
            .unwrap();
        assert_eq!(r2.status, 200);
        assert_eq!(r2.body, b"article-body-v1");
        assert!(r2.from_cache);
        assert!(r2.revalidated);
        assert_eq!(r2.cache_status, FetchCacheStatus::Revalidated304);
        assert_eq!(transport.sent.len(), 2);
        assert_eq!(transport.sent[1].header("if-none-match"), Some("\"etag-v1\""));

        // Refreshed max-age=300 means t = 1_200 is now a FreshHit with 0 network calls
        let r3 = pipeline
            .fetch(
                FetchRequest::get("https://news.example/story"),
                1_200,
                &mut transport,
            )
            .unwrap();
        assert_eq!(r3.cache_status, FetchCacheStatus::FreshHit);
        assert_eq!(transport.sent.len(), 2);
    }

    #[test]
    fn test_04_cors_preflight_options_and_cache_reuse() {
        let mut pipeline = LiveFetchPipeline::new();
        let mut transport = MockTransport::new(|req, _| {
            if req.method == "OPTIONS" {
                assert_eq!(req.header("origin"), Some("https://app.example"));
                assert_eq!(req.header("access-control-request-method"), Some("PUT"));
                assert_eq!(
                    req.header("access-control-request-headers"),
                    Some("x-api-token")
                );
                Ok(RawNetworkResponse {
                    status: 204,
                    headers: vec![
                        (
                            String::from("Access-Control-Allow-Origin"),
                            String::from("https://app.example"),
                        ),
                        (
                            String::from("Access-Control-Allow-Methods"),
                            String::from("PUT, PATCH"),
                        ),
                        (
                            String::from("Access-Control-Allow-Headers"),
                            String::from("x-api-token"),
                        ),
                        (String::from("Access-Control-Max-Age"), String::from("600")),
                    ],
                    body: Vec::new(),
                })
            } else {
                Ok(ok_resp(
                    b"updated",
                    &[
                        ("Access-Control-Allow-Origin", "https://app.example"),
                        ("Access-Control-Expose-Headers", "X-Request-Id"),
                    ],
                ))
            }
        });

        let origin = Origin::tuple("https", "app.example", None);
        let req1 = FetchRequest::with_method("PUT", "https://api.other/items/1")
            .origin(origin.clone())
            .header("X-Api-Token", "tok-123")
            .body(b"{\"name\":\"test\"}".to_vec());

        let r1 = pipeline.fetch(req1, 2_000, &mut transport).unwrap();
        assert_eq!(r1.status, 200);
        assert_eq!(r1.body, b"updated");
        assert_eq!(r1.cors_exposed_headers, vec![String::from("x-request-id")]);
        // OPTIONS preflight + PUT actual = 2 wire requests
        assert_eq!(transport.sent.len(), 2);
        assert_eq!(transport.sent[0].method, "OPTIONS");
        assert_eq!(transport.sent[1].method, "PUT");

        // Second PUT within Access-Control-Max-Age=600 skips OPTIONS preflight
        let req2 = FetchRequest::with_method("PUT", "https://api.other/items/1")
            .origin(origin)
            .header("X-Api-Token", "tok-123")
            .body(b"{\"name\":\"test2\"}".to_vec());
        let r2 = pipeline.fetch(req2, 2_100, &mut transport).unwrap();
        assert_eq!(r2.status, 200);
        assert_eq!(transport.sent.len(), 3);
        assert_eq!(transport.sent[2].method, "PUT");
    }

    #[test]
    fn test_05_cors_wildcard_with_credentials_rejected() {
        let mut pipeline = LiveFetchPipeline::new();
        let mut transport = MockTransport::new(|_, _| {
            Ok(ok_resp(
                b"private-data",
                &[
                    ("Access-Control-Allow-Origin", "*"),
                    ("Access-Control-Allow-Credentials", "true"),
                ],
            ))
        });

        let req = FetchRequest::get("https://api.other/me")
            .origin(Origin::tuple("https", "app.example", None))
            .credentials(CorsCredentialsMode::Include);

        let err = pipeline.fetch(req, 3_000, &mut transport).unwrap_err();
        assert_eq!(
            err,
            FetchError::CorsRejected(CorsRejectionReason::WildcardOriginWithCredentials)
        );
    }

    #[test]
    fn test_06_redirect_chain_303_post_to_get_and_cross_origin_header_stripping() {
        let mut pipeline = LiveFetchPipeline::new();
        let mut transport = MockTransport::new(|req, _| match req.url.as_str() {
            "https://origin-a.example/submit" => Ok(RawNetworkResponse {
                status: 307,
                headers: vec![(String::from("Location"), String::from("/step2"))],
                body: Vec::new(),
            }),
            "https://origin-a.example/step2" => {
                // Same-origin 307 preserves POST, body, Authorization, and Cookie
                assert_eq!(req.method, "POST");
                assert_eq!(req.body, b"form=1");
                assert_eq!(req.header("authorization"), Some("Bearer top-secret"));
                assert_eq!(req.header("cookie"), Some("sid=xyz"));
                Ok(RawNetworkResponse {
                    status: 303,
                    headers: vec![(
                        String::from("Location"),
                        String::from("https://origin-b.other/done"),
                    )],
                    body: Vec::new(),
                })
            }
            "https://origin-b.other/done" => {
                // Cross-origin 303 downgrades POST -> GET, clears body, strips Authorization & Cookie
                assert_eq!(req.method, "GET");
                assert!(req.body.is_empty());
                assert_eq!(req.header("authorization"), None);
                assert_eq!(req.header("cookie"), None);
                assert_eq!(req.header("accept"), Some("application/json"));
                Ok(ok_resp(b"{\"ok\":true}", &[]))
            }
            other => Err(format!("unexpected url: {}", other)),
        });

        let req = FetchRequest::with_method("POST", "https://origin-a.example/submit")
            .header("Authorization", "Bearer top-secret")
            .header("Cookie", "sid=xyz")
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(b"form=1".to_vec());

        let resp = pipeline.fetch(req, 4_000, &mut transport).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.final_url, "https://origin-b.other/done");
        assert!(resp.stripped_sensitive_headers);
        assert_eq!(
            resp.redirect_chain,
            vec![
                String::from("https://origin-a.example/submit"),
                String::from("https://origin-a.example/step2"),
                String::from("https://origin-b.other/done"),
            ]
        );
    }

    #[test]
    fn test_07_redirect_loop_refused_at_max_redirects() {
        let mut pipeline = LiveFetchPipeline::new();
        let mut transport = MockTransport::new(|req, _| {
            let next = if req.url.ends_with("/a") { "/b" } else { "/a" };
            Ok(RawNetworkResponse {
                status: 302,
                headers: vec![(String::from("Location"), next.to_string())],
                body: Vec::new(),
            })
        });

        let err = pipeline
            .fetch(
                FetchRequest::get("https://loop.example/a"),
                5_000,
                &mut transport,
            )
            .unwrap_err();
        assert_eq!(err, FetchError::TooManyRedirects { max: MAX_REDIRECTS });
        // Initial request + 20 followed hops = 21 total wire requests before refusing hop 21
        assert_eq!(transport.sent.len(), MAX_REDIRECTS + 1);
    }

    #[test]
    fn test_08_206_partial_content_chunked_media_streaming() {
        let media_bytes: Vec<u8> = b"KALEIDOSCOPE-4K60-MEDIA!!".to_vec();
        assert_eq!(media_bytes.len(), 25);
        let media_clone = media_bytes.clone();

        let mut pipeline = LiveFetchPipeline::new();
        let mut transport = MockTransport::new(move |req, _| {
            let range_hdr = req.header("range").expect("Range header expected");
            let specs = parse_range_header(range_hdr).unwrap();
            let resolved = resolve_byte_ranges(&specs, media_clone.len() as u64).unwrap();
            let r = resolved[0];
            let slice = media_clone[r.start as usize..=r.end as usize].to_vec();
            let cr = ContentRange::Satisfied {
                range: r,
                complete_length: Some(media_clone.len() as u64),
            };
            Ok(RawNetworkResponse {
                status: 206,
                headers: vec![
                    (String::from("Content-Range"), format_content_range(&cr)),
                    (String::from("Content-Type"), String::from("video/mp4")),
                ],
                body: slice,
            })
        });

        let resp = pipeline
            .fetch_ranged_stream(
                FetchRequest::get("https://media.example/video.mp4"),
                8,
                1024,
                6_000,
                &mut transport,
            )
            .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, media_bytes);
        assert_eq!(resp.chunks_assembled, 4);
        assert_eq!(transport.sent.len(), 4);
    }

    #[test]
    fn test_09_gzip_decompression_and_bomb_refusal() {
        let mut pipeline = LiveFetchPipeline::with_config(
            DEFAULT_HTTP_CACHE_BYTES,
            DecoderLimits {
                max_output_bytes: 16 * 1024,
                max_expansion_ratio: 20,
            },
        );

        let plaintext = b"Hello from Kaleidoscope live GZIP pipeline!";
        let gzipped = encode_gzip_stored(plaintext);

        // Craft a 12-byte Zstd RLE bomb claiming 100,000 bytes of 0x00 (ratio > 8000x).
        let mut zstd_bomb = Vec::new();
        zstd_bomb.extend_from_slice(&0xFD2F_B528u32.to_le_bytes());
        zstd_bomb.push((2 << 6) | (1 << 5));
        zstd_bomb.extend_from_slice(&(100_000u32).to_le_bytes());
        let bh: u32 = (100_000u32 << 3) | (1 << 1) | 1;
        zstd_bomb.extend_from_slice(&[bh as u8, (bh >> 8) as u8, (bh >> 16) as u8, 0x00]);

        let gz_clone = gzipped.clone();
        let bomb_clone = zstd_bomb.clone();
        let mut transport = MockTransport::new(move |req, _| {
            if req.url.ends_with("/ok.gz") {
                Ok(RawNetworkResponse {
                    status: 200,
                    headers: vec![(String::from("Content-Encoding"), String::from("gzip"))],
                    body: gz_clone.clone(),
                })
            } else {
                Ok(RawNetworkResponse {
                    status: 200,
                    headers: vec![(String::from("Content-Encoding"), String::from("zstd"))],
                    body: bomb_clone.clone(),
                })
            }
        });

        let ok = pipeline
            .fetch(
                FetchRequest::get("https://assets.example/ok.gz"),
                7_000,
                &mut transport,
            )
            .unwrap();
        assert_eq!(ok.body, plaintext);
        assert_eq!(ok.header("content-encoding"), None);

        let err = pipeline
            .fetch(
                FetchRequest::get("https://evil.example/bomb.zst"),
                7_000,
                &mut transport,
            )
            .unwrap_err();
        assert_eq!(err, FetchError::DecompressionBomb);
    }

    #[test]
    fn test_10_abort_signal_pre_and_mid_flight_cancellation() {
        let mut pipeline = LiveFetchPipeline::new();

        // Case A: pre-aborted signal never invokes transport
        let ctrl_pre = AbortController::new();
        ctrl_pre.abort();
        let mut transport_pre = MockTransport::new(|_, _| Ok(ok_resp(b"never", &[])));
        let err_pre = pipeline
            .fetch(
                FetchRequest::get("https://slow.example/data").abort_signal(ctrl_pre.signal()),
                8_000,
                &mut transport_pre,
            )
            .unwrap_err();
        assert_eq!(err_pre, FetchError::Aborted);
        assert!(transport_pre.sent.is_empty());

        // Case B: mid-flight abort triggered during hop 1 of a redirect stops before hop 2
        let ctrl_mid = AbortController::new();
        let ctrl_trigger = ctrl_mid.clone();
        let mut transport_mid = MockTransport::new(move |_, hop| {
            if hop == 0 {
                ctrl_trigger.abort();
                Ok(RawNetworkResponse {
                    status: 302,
                    headers: vec![(String::from("Location"), String::from("/hop2"))],
                    body: Vec::new(),
                })
            } else {
                Ok(ok_resp(b"should-not-run", &[]))
            }
        });

        let err_mid = pipeline
            .fetch(
                FetchRequest::get("https://slow.example/hop1").abort_signal(ctrl_mid.signal()),
                8_000,
                &mut transport_mid,
            )
            .unwrap_err();
        assert_eq!(err_mid, FetchError::Aborted);
        assert_eq!(transport_mid.sent.len(), 1);
    }
}
