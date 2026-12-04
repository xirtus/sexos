// SPDX-License-Identifier: GPL-3.0-only
//! Bounded in-memory HTTP/asset cache (`#![no_std]`) for subresources (CSS, JS, images,
//! fonts) with LRU eviction by byte budget and basic `Cache-Control` / `ETag` handling.
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

/// One cached HTTP response body and its freshness metadata.
#[derive(Clone, Debug)]
pub struct CachedAsset {
    pub content_type: String,
    pub body: Rc<[u8]>,
    pub etag: Option<String>,
    pub stored_ms: u64,
    pub max_age_ms: u64,
    last_used: u64,
}

impl CachedAsset {
    /// Whether this entry is still fresh at `now_ms`.
    pub fn is_fresh(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.stored_ms) <= self.max_age_ms
    }
}

/// Cache telemetry counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub entries: usize,
    pub bytes: usize,
}

/// Parses `Cache-Control` header directives.
/// Returns `None` if caching is forbidden (`no-store`), otherwise `Some(max_age_ms)`.
pub fn parse_cache_control(header: &str, default_max_age_ms: u64) -> Option<u64> {
    let mut max_age: Option<u64> = None;
    let mut no_cache = false;
    for part in header.split(',') {
        let token = part.trim();
        if token.eq_ignore_ascii_case("no-store") {
            return None;
        }
        if token.eq_ignore_ascii_case("no-cache") {
            no_cache = true;
            continue;
        }
        if let Some((k, v)) = token.split_once('=') {
            if k.trim().eq_ignore_ascii_case("max-age") {
                let v = v.trim().trim_matches('"');
                if let Ok(secs) = v.parse::<u64>() {
                    max_age = Some(secs.saturating_mul(1000));
                }
            }
        }
    }
    if no_cache {
        return Some(0);
    }
    Some(max_age.unwrap_or(default_max_age_ms))
}

/// Bounded in-memory LRU cache keyed by resolved URL.
pub struct AssetCache {
    max_bytes: usize,
    bytes: usize,
    tick: u64,
    entries: BTreeMap<String, CachedAsset>,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl AssetCache {
    /// Creates a cache bounded to `max_bytes` of response bodies.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            bytes: 0,
            tick: 0,
            entries: BTreeMap::new(),
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            entries: self.entries.len(),
            bytes: self.bytes,
        }
    }

    /// Looks up a fresh cached response at `now_ms`.
    pub fn get_fresh(&mut self, url: &str, now_ms: u64) -> Option<Rc<[u8]>> {
        self.tick += 1;
        let tick = self.tick;
        if let Some(entry) = self.entries.get_mut(url) {
            if entry.is_fresh(now_ms) {
                entry.last_used = tick;
                self.hits += 1;
                return Some(entry.body.clone());
            }
        }
        self.misses += 1;
        None
    }

    /// Returns a stored ETag for conditional `If-None-Match` revalidation (even if stale).
    pub fn etag_of(&self, url: &str) -> Option<&str> {
        self.entries.get(url).and_then(|e| e.etag.as_deref())
    }

    /// Returns the stored `Content-Type` header for `url`, if cached.
    pub fn content_type_of(&self, url: &str) -> Option<&str> {
        self.entries.get(url).map(|e| e.content_type.as_str())
    }

    /// Refreshes an existing entry's freshness timestamp after a `304 Not Modified`.
    pub fn revalidate(&mut self, url: &str, now_ms: u64, max_age_ms: u64) -> bool {
        self.tick += 1;
        if let Some(entry) = self.entries.get_mut(url) {
            entry.stored_ms = now_ms;
            entry.max_age_ms = max_age_ms;
            entry.last_used = self.tick;
            return true;
        }
        false
    }

    /// Inserts or replaces an asset, evicting least-recently-used entries until within `max_bytes`.
    /// Oversized bodies (> `max_bytes`) are not stored.
    pub fn insert(
        &mut self,
        url: impl Into<String>,
        content_type: impl Into<String>,
        body: Vec<u8>,
        etag: Option<String>,
        now_ms: u64,
        max_age_ms: u64,
    ) -> bool {
        let len = body.len();
        if len > self.max_bytes {
            return false;
        }
        let key = url.into();
        if let Some(old) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.body.len());
        }
        while self.bytes + len > self.max_bytes {
            let Some(victim) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(old) = self.entries.remove(&victim) {
                self.bytes = self.bytes.saturating_sub(old.body.len());
                self.evictions += 1;
            }
        }
        self.tick += 1;
        self.bytes += len;
        self.entries.insert(
            key,
            CachedAsset {
                content_type: content_type.into(),
                body: Rc::from(body),
                etag,
                stored_ms: now_ms,
                max_age_ms,
                last_used: self.tick,
            },
        );
        true
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_cache_control_handles_max_age_no_store_and_no_cache() {
        assert_eq!(parse_cache_control("public, max-age=120", 60_000), Some(120_000));
        assert_eq!(parse_cache_control("private, no-store, max-age=300", 60_000), None);
        assert_eq!(parse_cache_control("no-cache", 60_000), Some(0));
        assert_eq!(parse_cache_control("public", 30_000), Some(30_000));
    }

    #[test]
    fn lru_eviction_and_freshness_revalidation() {
        let mut cache = AssetCache::new(100);
        assert!(cache.insert("https://a/1.css", "text/css", vec![1u8; 60], Some(String::from("\"v1\"")), 1000, 5000));
        assert!(cache.insert("https://a/2.js", "text/javascript", vec![2u8; 40], None, 1000, 5000));
        assert_eq!(cache.stats().bytes, 100);

        // Touch 1.css so 2.js becomes the LRU victim.
        assert_eq!(cache.get_fresh("https://a/1.css", 2000).unwrap().len(), 60);
        assert!(cache.insert("https://a/3.png", "image/png", vec![3u8; 30], None, 2000, 5000));
        assert_eq!(cache.stats().evictions, 1);
        assert!(cache.get_fresh("https://a/2.js", 2500).is_none());
        assert!(cache.get_fresh("https://a/1.css", 2500).is_some());

        // Past max_age -> stale, but ETag remains for 304 revalidation.
        assert!(cache.get_fresh("https://a/1.css", 7000).is_none());
        assert_eq!(cache.etag_of("https://a/1.css"), Some("\"v1\""));
        assert!(cache.revalidate("https://a/1.css", 7000, 10_000));
        assert!(cache.get_fresh("https://a/1.css", 9000).is_some());
    }
}
