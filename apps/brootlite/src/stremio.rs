// SPDX-License-Identifier: GPL-3.0-only
//! Stremio v3 HTTP catalog, search, and stream resolver for BrootLite.
//!
//! Defaults to the standard public Stremio metadata catalog
//! (`https://v3-cinemeta.strem.io`) and queries any user-configured catalog or
//! stream addons from `provider_pack.json`.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use sex_app::Window;

use crate::provider::{
    json_array_slice, json_objects, json_str_field, percent_encode_query,
    ProviderPack,
};

/// Public Stremio v3 metadata catalog (standard open metadata provider).
pub const CINEMETA_BASE: &str = "https://v3-cinemeta.strem.io";
/// Direct Cinemeta CDN catalog endpoint (HTTP 200 without 307 redirect).
pub const CINEMETA_CATALOGS_BASE: &str = "https://cinemeta-catalogs.strem.io";
/// Secondary Cinemeta live endpoint for search fallback.
pub const CINEMETA_LIVE_BASE: &str = "https://cinemeta-live.strem.io";

const MAX_REDIRECTS: usize = 4;
const MAX_HTTP_ATTEMPTS: usize = 2;
/// Cinemeta series catalogs are ~580–610 KiB; 1 MiB fits them with headroom.
pub(crate) const MAX_CATALOG_BYTES: usize = 1024 * 1024;
const MAX_STREAM_BYTES: usize = 512 * 1024;
const MAX_CATALOG_ITEMS: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaType {
    Movie,
    Series,
}

impl MediaType {
    pub const fn as_str(self) -> &'static str {
        match self {
            MediaType::Movie => "movie",
            MediaType::Series => "series",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            MediaType::Movie => "Movies",
            MediaType::Series => "Series",
        }
    }

    #[allow(dead_code)]
    pub const fn badge(self) -> &'static str {
        match self {
            MediaType::Movie => "MOVIE",
            MediaType::Series => "SERIES",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogKind {
    Popular,
    TopRated,
}

impl CatalogKind {
    pub const fn catalog_id(self) -> &'static str {
        match self {
            CatalogKind::Popular => "top",
            CatalogKind::TopRated => "imdbRating",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            CatalogKind::Popular => "Popular",
            CatalogKind::TopRated => "Top Rated",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CatalogItem {
    pub id: String,
    pub media_type: String,
    pub name: String,
    pub poster: String,
    pub release_info: String,
    pub imdb_rating: String,
    pub description: String,
}

impl CatalogItem {
    pub fn initials(&self) -> String {
        let mut out = String::new();
        for word in self.name.split_whitespace() {
            if let Some(ch) = word.chars().next() {
                if ch.is_ascii_alphanumeric() {
                    out.push(ch.to_ascii_uppercase());
                    if out.len() >= 2 {
                        break;
                    }
                }
            }
        }
        if out.is_empty() {
            out.push_str("BL");
        }
        out
    }

    pub fn type_badge(&self) -> &'static str {
        if self.media_type.eq_ignore_ascii_case("series") {
            "SERIES"
        } else {
            "MOVIE"
        }
    }
}

#[derive(Clone, Debug)]
pub struct StreamItem {
    pub addon_name: String,
    pub name: String,
    pub title: String,
    pub url: String,
    pub info_hash: String,
    pub file_idx: Option<u32>,
    pub magnet_uri: String,
    pub resolution: String,
    pub seeders: Option<u32>,
    pub request_headers: sex_fetch::media_headers::MediaHeaders,
    pub is_direct: bool,
    pub is_external: bool,
}

impl StreamItem {
    pub fn display_title(&self) -> &str {
        if !self.title.is_empty() {
            &self.title
        } else if !self.name.is_empty() {
            &self.name
        } else {
            &self.addon_name
        }
    }
}

/// Performs a bounded HTTP/HTTPS GET request following up to `MAX_REDIRECTS`,
/// retrying once on transient network/DNS errors.
pub fn http_get(window: &mut Window, initial_url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut last_err = String::new();
    for _attempt in 0..MAX_HTTP_ATTEMPTS {
        let mut url = initial_url.to_string();
        let mut attempt_err: Option<String> = None;
        for _ in 0..=MAX_REDIRECTS {
            let req = sex_fetch::Request {
                method: "GET",
                url: &url,
                headers: &[("Accept", "application/json, image/*;q=0.8, */*;q=0.5")],
                body: &[],
                trusted_origin: false,
                referrer: None,
            };
            let resp = match sex_app::net::request(window, &req, None, max_bytes) {
                Ok(r) => r,
                Err(e) => {
                    attempt_err = Some(format!("net error: {e:?}"));
                    break;
                }
            };
            if resp.head.is_redirect() {
                let loc = resp.head.get("location").unwrap_or("");
                match sex_fetch::join(&url, loc) {
                    Some(next) => {
                        url = next;
                        continue;
                    }
                    None => return Err(String::from("invalid redirect")),
                }
            }
            if resp.head.status < 200 || resp.head.status >= 300 {
                return Err(format!("HTTP {}", resp.head.status));
            }
            return Ok(resp.body);
        }
        match attempt_err {
            Some(e) => last_err = e,
            None => return Err(String::from("too many redirects")),
        }
    }
    Err(last_err)
}

/// Parses a Stremio v3 catalog response (`{"metas": [...]}`).
pub fn parse_catalog_json(text: &str, fallback_type: &str) -> Vec<CatalogItem> {
    let mut items = Vec::new();
    let Some(arr) = json_array_slice(text, "metas") else {
        return items;
    };
    for obj in json_objects(arr) {
        if items.len() >= MAX_CATALOG_ITEMS {
            break;
        }
        let id = json_str_field(obj, "id").unwrap_or_default();
        let name = json_str_field(obj, "name").unwrap_or_default();
        if id.is_empty() || name.is_empty() {
            continue;
        }
        let media_type = json_str_field(obj, "type").unwrap_or_else(|| String::from(fallback_type));
        let poster = json_str_field(obj, "poster").unwrap_or_default();
        let release_info = json_str_field(obj, "releaseInfo")
            .or_else(|| json_str_field(obj, "year"))
            .unwrap_or_default();
        let imdb_rating = json_str_field(obj, "imdbRating").unwrap_or_default();
        let description = json_str_field(obj, "description").unwrap_or_default();
        items.push(CatalogItem {
            id,
            media_type,
            name,
            poster,
            release_info,
            imdb_rating,
            description,
        });
    }
    items
}

/// One active Discover selection. A filter change discards its entire request and fallback.
pub struct CatalogLookup {
    request: PendingGet,
    fallback: Option<String>,
    media_type: MediaType,
    pub cache_file: Option<String>,
}

impl CatalogLookup {
    pub fn new(base: &str, media_type: MediaType, kind: CatalogKind) -> Self {
        let base = base.trim_end_matches('/');
        let ty = media_type.as_str();
        let id = kind.catalog_id();
        let standard = format!("{base}/catalog/{ty}/{id}.json");
        let (url, fallback, cache_file) = if base == CINEMETA_BASE {
            (format!("{CINEMETA_CATALOGS_BASE}/{id}/catalog/{ty}/{id}.json"),
             Some(standard), Some(format!("cinemeta-{ty}-{id}.json")))
        } else {
            (standard, None, None)
        };
        Self { request: PendingGet::new(url, "application/json", MAX_CATALOG_BYTES),
               media_type, fallback, cache_file }
    }

    pub fn cancel(&mut self, window: &mut Window) {
        self.request.cancel(window);
    }

    pub fn parse(&self, body: &[u8]) -> Result<Vec<CatalogItem>, String> {
        let text = core::str::from_utf8(body).map_err(|_| String::from("invalid UTF-8 catalog"))?;
        if json_array_slice(text, "metas").is_none() {
            return Err(String::from("invalid catalog response"));
        }
        Ok(parse_catalog_json(text, self.media_type.as_str()))
    }

    pub fn poll(&mut self, window: &mut Window) -> Result<Option<Vec<u8>>, String> {
        match self.request.poll(window) {
            Err(_) if self.fallback.is_some() => {
                self.request.cancel(window);
                let url = self.fallback.take().unwrap();
                self.request = PendingGet::new(url, "application/json", MAX_CATALOG_BYTES);
                Ok(None)
            }
            other => other,
        }
    }
}

/// Searches the public Cinemeta catalog for `query` across movies & series.
pub fn search_catalog(
    window: &mut Window,
    media_type: MediaType,
    query: &str,
) -> Result<Vec<CatalogItem>, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let enc = percent_encode_query(trimmed);
    let primary_url = format!(
        "{}/catalog/{}/top/search={}.json",
        CINEMETA_BASE,
        media_type.as_str(),
        enc
    );
    sex_pdx::serial_record!("[brootlite.search] GET {}", primary_url);
    let body = match http_get(window, &primary_url, MAX_CATALOG_BYTES) {
        Ok(b) => b,
        Err(_) => {
            let fallback_url = format!(
                "{}/catalog/{}/top/search={}.json",
                CINEMETA_LIVE_BASE,
                media_type.as_str(),
                enc
            );
            sex_pdx::serial_record!("[brootlite.search] fallback GET {}", fallback_url);
            http_get(window, &fallback_url, MAX_CATALOG_BYTES)?
        }
    };
    let text = core::str::from_utf8(&body).map_err(|_| String::from("invalid UTF-8 search"))?;
    Ok(parse_catalog_json(text, media_type.as_str()))
}

pub(crate) struct PendingGet {
    accept: &'static str,
    limit: usize,
    initial_url: String,
    url: String,
    redirects: usize,
    attempts: usize,
    exchange: Option<sex_app::net::Exchange>,
}

impl PendingGet {
    pub(crate) fn new(url: String, accept: &'static str, limit: usize) -> Self {
        Self { initial_url: url.clone(), url, accept, limit, redirects: 0, attempts: 1, exchange: None }
    }

    pub(crate) fn cancel(&mut self, window: &mut Window) {
        if let Some(mut exchange) = self.exchange.take() { exchange.cancel(window); }
    }

    /// Advances one network step. A completed redirect starts on the following tick.
    pub(crate) fn poll(&mut self, window: &mut Window) -> Result<Option<Vec<u8>>, String> {
        let result = self.step(window);
        if result.is_err() && self.attempts < MAX_HTTP_ATTEMPTS {
            self.attempts += 1;
            self.redirects = 0;
            self.url.clone_from(&self.initial_url);
            self.cancel(window);
            return Ok(None);
        }
        let Some(resp) = result.map_err(|e| format!("net error: {e:?}"))? else {
            return Ok(None);
        };
        if resp.head.is_redirect() {
            if self.redirects >= MAX_REDIRECTS {
                return Err(String::from("too many redirects"));
            }
            self.url = resp
                .head
                .get("location")
                .and_then(|loc| sex_fetch::join(&self.url, loc))
                .ok_or_else(|| String::from("invalid redirect"))?;
            self.redirects += 1;
            return Ok(None);
        }
        if !(200..300).contains(&resp.head.status) {
            return Err(format!("HTTP {}", resp.head.status));
        }
        Ok(Some(resp.body))
    }

    fn step(
        &mut self,
        window: &mut Window,
    ) -> Result<Option<sex_app::net::Response>, sex_app::net::Error> {
        if let Some(exchange) = &mut self.exchange {
            if exchange.poll(window)? {
                return self.exchange.take().unwrap().finish().map(Some);
            }
        } else {
            let req = sex_fetch::Request {
                method: "GET",
                url: &self.url,
                headers: &[("Accept", self.accept)],
                body: &[],
                trusted_origin: false,
                referrer: None,
            };
            self.exchange = Some(sex_app::net::Exchange::start(
                window,
                &req,
                None,
                self.limit,
            )?);
        }
        Ok(None)
    }
}

struct AddonRequest {
    name: String,
    request: PendingGet,
}

pub struct StreamLookup {
    pending: Vec<AddonRequest>,
    total: usize,
    errors: usize,
    last_error: String,
}

impl StreamLookup {
    pub fn new(pack: &ProviderPack, media_type: &str, item_id: &str) -> Self {
        let lookup_id = if media_type.eq_ignore_ascii_case("series") && !item_id.contains(':') {
            format!("{}:1:1", item_id)
        } else {
            String::from(item_id)
        };
        let pending: Vec<_> = pack
            .stremio_addons
            .iter()
            .filter(|a| a.supports_stream && !a.base_url().is_empty())
            .take(6)
            .map(|addon| {
                let url = format!(
                    "{}/stream/{}/{}.json",
                    addon.base_url(),
                    media_type,
                    lookup_id
                );
                AddonRequest {
                    name: addon.name.clone(),
                    request: PendingGet::new(url, "application/json", MAX_STREAM_BYTES),
                }
            })
            .collect();
        Self {
            total: pending.len(),
            pending,
            errors: 0,
            last_error: String::new(),
        }
    }

    pub fn active(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn status(&self, count: usize) -> String {
        if self.total == 0 {
            String::from("No Stremio stream addons configured. Place provider_pack.json in /data/brootlite/.")
        } else if self.active() {
            format!(
                "{} streams · {} of {} addons finished",
                count,
                self.total - self.pending.len(),
                self.total
            )
        } else if count > 0 {
            format!("Found {} streams from {} addon(s)", count, self.total)
        } else if self.errors == self.total {
            format!(
                "Addon error ({}) — click Retry or check +net",
                self.last_error
            )
        } else {
            format!("No streams returned by {} addon(s)", self.total)
        }
    }

    pub fn poll(
        &mut self,
        window: &mut Window,
        title: &str,
        trackers: &[String],
        streams: &mut Vec<StreamItem>,
    ) -> bool {
        let before = self.pending.len();
        self.pending.retain_mut(|addon| {
            match addon.request.poll(window) {
                Ok(None) => return true,
                Ok(Some(body)) => {
                    let parsed = core::str::from_utf8(&body).ok()
                        .is_some_and(|text| parse_streams_into(text, &addon.name, title, trackers, streams));
                    if !parsed {
                        self.errors += 1;
                        self.last_error = format!("{} returned an invalid Stremio stream response", addon.name);
                    }
                }
                Err(err) => {
                    self.errors += 1;
                    self.last_error = format!("{}: {}", addon.name, err);
                }
            }
            false
        });
        before != self.pending.len()
    }

    pub fn cancel(&mut self, window: &mut Window) {
        for addon in &mut self.pending {
            addon.request.cancel(window);
        }
        self.pending.clear();
    }
}

fn parse_streams_into(
    text: &str,
    addon_name: &str,
    item_name: &str,
    trackers: &[String],
    out: &mut Vec<StreamItem>,
) -> bool {
    let Ok(root) = tailor_core::json::parse(text) else { return false };
    let Some(items) = root.get("streams").and_then(|v| v.as_array()) else { return false };
    for obj in items {
        if out.len() >= 120 { break; }
        let field = |key| obj.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
        let name = field("name").unwrap_or("");
        let title = field("title").or_else(|| field("description")).unwrap_or("");
        let direct_url = field("url");
        let is_external = direct_url.is_none();
        let raw_url = direct_url.or_else(|| field("externalUrl")).unwrap_or("");
        let mut request_headers = sex_fetch::media_headers::MediaHeaders::default();
        let url = if !is_external && sex_fetch::is_http_url(raw_url) {
            let url = split_media_headers(raw_url, &mut request_headers);
            if let Some(fields) = obj.get_path(&["behaviorHints", "proxyHeaders", "request"]).and_then(|v| v.as_object()) {
                for (key, value) in fields {
                    if let Some(value) = value.as_str() { request_headers.set(key, value); }
                }
            }
            String::from(url)
        } else {
            String::from(raw_url)
        };
        let info_hash = String::from(field("infoHash").unwrap_or(""));
        let file_idx = obj.get("fileIdx").and_then(|v| v.as_u64()).and_then(|n| u32::try_from(n).ok())
            .or_else(|| field("fileIdx").and_then(|s| s.parse().ok()));
        let is_direct = sex_fetch::is_http_url(&url);
        let is_magnet = url.starts_with("magnet:?") || !info_hash.is_empty();
        if !is_direct && !is_magnet {
            continue;
        }

        let magnet_uri = if is_magnet {
            let mut magnet = if url.starts_with("magnet:?") {
                url.clone()
            } else {
                build_magnet(&info_hash, item_name, &[])
            };
            let sources = obj.get("sources").and_then(|v| v.as_array()).unwrap_or(&[]);
            let mut added = Vec::new();
            for tracker in sources.iter().filter_map(|s| s.as_str()?.strip_prefix("tracker:"))
                .chain(trackers.iter().map(String::as_str)) {
                if added.contains(&tracker) || !(tracker.starts_with("udp://") || sex_fetch::is_http_url(tracker)) { continue; }
                magnet.push_str("&tr=");
                magnet.push_str(&percent_encode_query(tracker));
                added.push(tracker);
                if added.len() == 32 { break; }
            }
            magnet
        } else { String::new() };

        let combined = format!("{} {}", name, title);
        let resolution = detect_resolution(&combined);
        let seeders = detect_seeders(&combined);
        let clean_title = title.replace('\n', " · ");
        let clean_name = name.replace('\n', " ");

        out.push(StreamItem {
            addon_name: String::from(addon_name),
            name: clean_name,
            title: clean_title,
            url,
            info_hash,
            file_idx,
            magnet_uri,
            resolution,
            seeders,
            request_headers,
            is_direct,
            is_external,
        });
    }
    true
}

fn split_media_headers<'a>(url: &'a str, headers: &mut sex_fetch::media_headers::MediaHeaders) -> &'a str {
    let Some((base, hints)) = url.split_once('|') else { return url };
    for pair in hints.split('&') {
        let Some((name, value)) = pair.split_once('=') else { continue };
        if name.len() > 64 || value.len() > 6144 { continue; }
        if let (Some(name), Some(value)) = (percent_decode(name), percent_decode(value)) {
            headers.set(&name, &value);
        }
    }
    base.trim_end()
}

fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut iter = text.bytes();
    while let Some(byte) = iter.next() {
        if byte == b'%' {
            let high = char::from(iter.next()?).to_digit(16)?;
            let low = char::from(iter.next()?).to_digit(16)?;
            bytes.push((high * 16 + low) as u8);
        } else { bytes.push(byte); }
    }
    String::from_utf8(bytes).ok()
}

pub fn build_magnet(info_hash: &str, display_name: &str, trackers: &[String]) -> String {
    let mut mag = format!(
        "magnet:?xt=urn:btih:{}&dn={}",
        info_hash.trim(),
        percent_encode_query(display_name)
    );
    for tr in trackers.iter().take(6) {
        mag.push_str("&tr=");
        mag.push_str(&percent_encode_query(tr));
    }
    mag
}

pub fn detect_resolution(s: &str) -> String {
    let up = s.to_ascii_uppercase();
    if up.contains("2160P") || up.contains("4K") || up.contains("UHD") {
        String::from("4K")
    } else if up.contains("1080P") || up.contains("FHD") {
        String::from("1080p")
    } else if up.contains("720P") {
        String::from("720p")
    } else if up.contains("480P") || up.contains("SD") {
        String::from("480p")
    } else {
        String::new()
    }
}

fn detect_seeders(s: &str) -> Option<u32> {
    // Common Stremio stream formatting: "👤 142", "S:142", "Seeds: 142", "seeders: 142".
    for marker in ["👤", "S:", "Seeds:", "seeds:", "Seeders:", "seeders:"] {
        if let Some(pos) = s.find(marker) {
            let after = s[pos + marker.len()..].trim_start();
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u32>() {
                return Some(n);
            }
        }
    }
    None
}
