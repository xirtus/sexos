// SPDX-License-Identifier: GPL-3.0-only
//! Run with rustc --edition 2021 --test tests/brootlite_requests.rs.
//! Exercise the guest state machines with deterministic network events.
#![allow(dead_code)]
extern crate alloc;
extern crate self as sex_app;
extern crate self as sex_fetch;
extern crate self as sex_image;
extern crate self as sex_pdx;
extern crate self as tailor_core;
#[path = "../crates/tailor-core/src/json.rs"]
pub mod json;
#[path = "../crates/sex-fetch/src/media_headers.rs"]
pub mod media_headers;

#[path = "../apps/brootlite/src/catalog_cache.rs"]
mod catalog_cache;
#[path = "../apps/brootlite/src/poster_cache.rs"]
mod poster_cache;
#[path = "../apps/brootlite/src/provider.rs"]
mod provider;
#[path = "../apps/brootlite/src/stremio.rs"]
mod stremio;

#[macro_export]
macro_rules! serial_record {
    ($($t:tt)*) => {{}};
}
pub mod files {
    use crate::Window;
    pub fn read(w: &mut Window, name: &[u8], out: &mut [u8]) -> Result<usize, ()> {
        let bytes = w.disk.get(name).ok_or(())?;
        let n = out.len().min(bytes.len());
        out[..n].copy_from_slice(&bytes[..n]);
        Ok(n)
    }
    pub fn size(w: &mut Window, name: &[u8]) -> Result<u64, ()> {
        w.disk.get(name).map(|b| b.len() as u64).ok_or(())
    }
    pub fn write(w: &mut Window, name: &[u8], body: &[u8]) -> Result<(), ()> {
        w.disk.insert(name.to_vec(), body.to_vec());
        Ok(())
    }
    pub fn rename(w: &mut Window, from: &[u8], to: &[u8]) -> Result<(), ()> {
        let bytes = w.disk.remove(from).ok_or(())?;
        w.disk.insert(to.to_vec(), bytes);
        Ok(())
    }
    pub fn remove(w: &mut Window, name: &[u8]) -> Result<(), ()> {
        w.disk.remove(name).map(drop).ok_or(())
    }
}
pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a [u8],
    pub trusted_origin: bool,
    pub referrer: Option<&'a str>,
}
pub fn is_http_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}
pub fn join(_: &str, absolute_location: &str) -> Option<String> {
    Some(absolute_location.into())
}
pub struct Image;
pub struct Limits {
    pub max_width: usize,
    pub max_height: usize,
    pub max_pixels: usize,
    pub max_input_bytes: usize,
}
pub fn decode(bytes: &[u8], _: &Limits) -> Result<Image, ()> {
    if bytes == b"poster" {
        Ok(Image)
    } else {
        Err(())
    }
}
impl Image {
    pub fn fit_within(self, _: usize, _: usize) -> Result<Self, ()> {
        Ok(self)
    }
}

#[derive(Default)]
pub struct Window {
    task: u32,
    disk: std::collections::BTreeMap<Vec<u8>, Vec<u8>>,
    started: Vec<String>,
    cancelled: Vec<String>,
    resolving: Option<usize>,
    slow_ready: bool,
}
pub mod net {
    use super::*;
    pub type Error = ();
    pub struct Head {
        pub status: u16,
    }
    impl Head {
        pub fn is_redirect(&self) -> bool {
            self.status == 302
        }
        pub fn get(&self, key: &str) -> Option<&str> {
            (key == "location").then_some("https://fast/resolved")
        }
    }
    pub struct Response {
        pub head: Head,
        pub body: Vec<u8>,
    }
    pub fn request(
        _: &mut Window,
        _: &Request,
        _: Option<&str>,
        _: usize,
    ) -> Result<Response, Error> {
        panic!("blocking request in async lookup")
    }
    pub struct Exchange {
        id: usize,
        url: String,
        resolved: bool,
        image: bool,
    }
    impl Exchange {
        pub fn start(
            window: &mut Window,
            req: &Request,
            _: Option<&str>,
            _: usize,
        ) -> Result<Self, Error> {
            window.started.push(req.url.into());
            Ok(Self {
                id: window.started.len(),
                url: req.url.into(),
                resolved: false,
                image: req.headers.contains(&("Accept", "image/*")),
            })
        }
        pub fn poll(&mut self, window: &mut Window) -> Result<bool, Error> {
            // One outstanding DNS query per program. An abandoned owner would
            // prevent all subsequent lookups from making progress.
            if !self.resolved {
                if window.resolving == Some(self.id) {
                    window.resolving = None;
                    self.resolved = true;
                } else if window.resolving.is_none() {
                    window.resolving = Some(self.id);
                }
                return Ok(false);
            }
            if self.url.starts_with("https://failure/") {
                return Err(());
            }
            Ok(!self.url.starts_with("https://slow/") || window.slow_ready)
        }
        pub fn finish(self) -> Result<Response, Error> {
            let status = if self.url.starts_with("https://redirect/") {
                302
            } else {
                200
            };
            let body = if self.url.contains("/catalog/") {
                br#"{"metas":[{"id":"tt1","name":"Selected"}]}"#.to_vec()
            } else if self.url.starts_with("https://torrent/") {
                br#"{"streams":[{"infoHash":"0123456789abcdef0123456789abcdef01234567","fileIdx":3,"sources":["dht:0123456789abcdef0123456789abcdef01234567","tracker:udp://tracker.example:1234","tracker:https://other.example/announce?k=a%20b"]}]}"#.to_vec()
            } else if self.url.starts_with("https://invalid/") {
                b"unexpected resolver response".to_vec()
            } else if self.url.starts_with("https://headers/") {
                br#"{"streams":[{"url":"https://video.test/path?q=a%2Bb|User-Agent=Pipe%20Agent&Referer=https%3A%2F%2Fpage.test%2Fa%2Bb",
                    "behaviorHints":{"proxyHeaders":{"request":{"user-agent":"Header Agent","Host":"foreign.test","Cookie":"fixture=demo","Authorization":"Bearer synthetic","Origin":"https://page.test","Accept":"value\r\nInjected: nope"},
                    "response":{"User-Agent":"response only"}}}},{"url":"","externalUrl":"https://watch.test/"}]}"#.to_vec()
            } else if self.image {
                b"poster".to_vec()
            } else {
                br#"{"streams":[{"name":"test","url":"https://example.test/movie.mp4"}]}"#.to_vec()
            };
            Ok(Response {
                head: Head { status },
                body,
            })
        }
        pub fn cancel(&mut self, window: &mut Window) {
            if window.resolving == Some(self.id) {
                window.resolving = None;
            }
            window.cancelled.push(self.url.clone());
        }
    }
}

fn sources(names: &[&str]) -> stremio::StreamLookup {
    let mut pack = provider::ProviderPack::default();
    for &name in names {
        pack.stremio_addons.push(provider::StremioAddon {
            id: name.into(),
            name: name.into(),
            description: String::new(),
            transport_url: format!("https://{name}"),
            supports_catalog: false,
            supports_stream: true,
        });
    }
    stremio::StreamLookup::new(&pack, "series", "tt123")
}

#[test]
fn sources_arrive_incrementally_while_gallery_loads() {
    let mut window = Window::default();
    let mut lookup = sources(&["slow", "fast", "redirect", "failure"]);
    let mut gallery = poster_cache::PosterCache::new();
    let visible = [
        "https://redirect/poster",
        "https://failure/poster",
        "https://images.metahub.space/poster/large/one",
        "https://other/poster",
    ]
    .map(String::from);
    let mut rows = Vec::new();
    lookup.poll(&mut window, "show", &[], &mut rows);
    assert_eq!(window.started.len(), 4);
    assert!(window
        .started
        .iter()
        .all(|s| s.ends_with("/series/tt123:1:1.json")));
    gallery.poll(&mut window, &visible, |_| None);
    assert_eq!(window.started.len(), 7); // Three poster slots.
    for _ in 0..100 {
        lookup.poll(&mut window, "show", &[], &mut rows);
        gallery.poll(&mut window, &visible, |_| None);
    }
    assert!(lookup.active());
    assert_eq!(
        rows.iter()
            .map(|row| row.addon_name.as_str())
            .collect::<Vec<_>>(),
        ["fast", "redirect"]
    );
    assert_eq!(gallery.len(), 3);
    assert!(gallery.get(&visible[0]).is_some());
    assert!(!gallery.needs_fetch(&visible[1]));
    assert!(window
        .started
        .iter()
        .any(|s| s == "https://images.metahub.space/poster/small/one"));
    assert_eq!(
        window.started.iter().filter(|s| *s == &visible[1]).count(),
        2
    );
    assert_eq!(
        window
            .started
            .iter()
            .filter(|s| s.starts_with("https://failure/stream/"))
            .count(),
        2
    );
    window.slow_ready = true;
    lookup.poll(&mut window, "show", &[], &mut rows);
    assert!(!lookup.active());
    assert_eq!(rows[2].addon_name, "slow");
}

#[test]
fn cancel_pending_dns_then_load_new_selection() {
    let mut window = Window::default();
    let mut rows = Vec::new();
    let mut lookup = sources(&["slow", "fast"]);
    lookup.poll(&mut window, "old", &[], &mut rows);
    lookup.poll(&mut window, "old", &[], &mut rows);
    assert!(window.resolving.is_some());
    lookup.cancel(&mut window);
    assert!(window.resolving.is_none());
    assert_eq!(window.cancelled.len(), 2);
    let mut gallery = poster_cache::PosterCache::new();
    let previous = ["https://slow/old-poster".into()];
    for _ in 0..4 {
        gallery.poll(&mut window, &previous, |_| None);
        if window.resolving.is_some() {
            break;
        }
    }
    assert!(window.resolving.is_some());
    gallery.cancel_pending(&mut window);
    assert!(window.resolving.is_none());
    assert!(gallery.needs_fetch(&previous[0]));
    let mut next = sources(&["fast"]);
    for _ in 0..8 {
        next.poll(&mut window, "new", &[], &mut rows);
    }
    assert_eq!(rows.len(), 1);
    assert!(!next.active());
}

#[test]
fn catalog_filter_change_cancels_old_request_and_keeps_snapshots_separate() {
    use stremio::{CatalogKind, CatalogLookup, MediaType, CINEMETA_BASE};
    let mut window = Window::default();
    let mut old = CatalogLookup::new("https://slow", MediaType::Movie, CatalogKind::Popular);
    assert!(old.cache_file.is_none());
    assert!(old.poll(&mut window).unwrap().is_none());
    assert!(old.poll(&mut window).unwrap().is_none());
    assert!(window.resolving.is_some());
    old.cancel(&mut window);
    assert!(window.resolving.is_none());
    let first = CatalogLookup::new(CINEMETA_BASE, MediaType::Movie, CatalogKind::Popular);
    let mut selected = CatalogLookup::new(CINEMETA_BASE, MediaType::Series, CatalogKind::Popular);
    let other = CatalogLookup::new(CINEMETA_BASE, MediaType::Series, CatalogKind::TopRated);
    assert_ne!(first.cache_file, selected.cache_file);
    assert_ne!(other.cache_file, selected.cache_file);
    let reply = (0..8).find_map(|_| selected.poll(&mut window).unwrap()).unwrap();
    let items = selected.parse(&reply).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].media_type, "series");
    assert_eq!(items[0].name, "Selected");
    assert!(selected.parse(b"truncated").is_err());
    assert!(window.started.last().unwrap().ends_with("/catalog/series/top.json"));
}


#[test]
fn torrent_result_keeps_file_index_and_addon_tracker_sources() {
    let mut window = Window::default();
    let mut lookup = sources(&["torrent"]);
    let mut rows = Vec::new();
    for _ in 0..10 {
        lookup.poll(&mut window, "A film", &["udp://tracker.example:1234".into()], &mut rows);
    }
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.file_idx, Some(3));
    assert_eq!(row.magnet_uri.matches("tr=udp%3A%2F%2Ftracker.example%3A1234").count(), 1);
    assert!(row.magnet_uri.contains("&tr=https%3A%2F%2Fother.example%2Fannounce%3Fk%3Da%2520b"));
}

#[test]
fn resolver_headers_follow_the_selected_direct_url_through_the_launch_file() {
    let mut window = Window::default();
    let mut lookup = sources(&["headers"]);
    let mut rows = Vec::new();
    for _ in 0..8 { lookup.poll(&mut window, "movie", &[], &mut rows); }
    assert_eq!(rows.len(), 2);
    let direct = &rows[0];
    assert!(!direct.is_external);
    assert_eq!(direct.url, "https://video.test/path?q=a%2Bb");
    let file = direct.request_headers.encode_file(&direct.url);
    let (headers, url) = media_headers::MediaHeaders::decode_file(&file).unwrap();
    assert_eq!(url, direct.url);
    assert_eq!(headers.iter().collect::<Vec<_>>(), [
        ("User-Agent", "Header Agent"), ("Referer", "https://page.test/a+b"), ("Cookie", "fixture=demo"), ("Authorization", "Bearer synthetic"), ("Origin", "https://page.test"),
    ]);
    assert!(rows[1].is_external);
    assert!(rows[1].request_headers.is_empty());

    let mut broken = sources(&["invalid"]);
    for _ in 0..8 { broken.poll(&mut window, "movie", &[], &mut Vec::new()); }
    assert!(broken.status(0).contains("invalid Stremio stream response"));
}

#[test]
fn poster_reopen_uses_matching_cached_image_and_rejects_reordered_slot() {
    let mut window = Window::default();
    let mut gallery = poster_cache::PosterCache::new();
    let visible = vec!["https://fast/poster1".to_string()];
    let slot = |_: &str| Some("poster-movie-top-0".to_string());
    for _ in 0..8 { gallery.poll(&mut window, &visible, slot); }
    assert_eq!(gallery.len(), 1);
    assert_eq!(window.disk.len(), 1);
    let requests = window.started.len();
    let mut reopened = poster_cache::PosterCache::new();
    assert!(reopened.poll(&mut window, &visible, slot));
    assert_eq!(window.started.len(), requests);
    assert!(reopened.get(&visible[0]).is_some());
    let changed = vec!["https://fast/poster2".to_string()];
    assert!(!reopened.poll(&mut window, &changed, slot));
    assert!(reopened.get(&changed[0]).is_none());
    assert_eq!(window.started.len(), requests + 1);
}
