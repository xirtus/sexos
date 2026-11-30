// SPDX-License-Identifier: GPL-3.0-only
//! Run with rustc --edition 2021 --test tests/brootlite_requests.rs.
//! Exercise the guest state machines with deterministic network events.
#![allow(dead_code)]
extern crate alloc;
extern crate self as sex_app;
extern crate self as sex_fetch;
extern crate self as sex_image;
extern crate self as sex_pdx;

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
    pub fn read(_: &mut crate::Window, _: &[u8], _: &mut [u8]) -> Result<usize, ()> {
        unreachable!()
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
            let body = if self.image {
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
    gallery.poll(&mut window, &visible);
    assert_eq!(window.started.len(), 7); // Three poster slots.
    for _ in 0..100 {
        lookup.poll(&mut window, "show", &[], &mut rows);
        gallery.poll(&mut window, &visible);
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
        gallery.poll(&mut window, &previous);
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
