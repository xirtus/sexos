//! AppKit tab navigation and per-process software raster workers.
use super::{live, load, render_page, viewer, LIVE};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

#[path = "youtube_comments.rs"]
pub(crate) mod youtube_comments;
#[path = "youtube_gallery.rs"]
pub(crate) mod youtube_gallery;

pub(super) struct Entry {
    pub url: String,
    pub state: u32,
    generation: u64,
}

pub(super) struct History {
    entries: Vec<Entry>,
    pub cursor: usize,
    generation: u64,
}

impl History {
    pub fn new(url: String) -> Self {
        Self {
            entries: vec![Entry {
                url,
                state: 0,
                generation: 0,
            }],
            cursor: 0,
            generation: 0,
        }
    }

    pub fn begin_document(&mut self, url: String) {
        self.generation += 1;
        self.replace(url, 0);
    }

    pub fn current(&self) -> &Entry {
        &self.entries[self.cursor]
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn push(&mut self, url: String, state: u32) -> Vec<u32> {
        let forgotten = self
            .entries
            .drain(self.cursor + 1..)
            .filter(|entry| entry.generation == self.generation)
            .map(|entry| entry.state)
            .collect();
        self.cursor += 1;
        self.entries.push(Entry {
            url,
            state,
            generation: self.generation,
        });
        forgotten
    }

    pub fn replace(&mut self, url: String, state: u32) {
        self.entries[self.cursor] = Entry {
            url,
            state,
            generation: self.generation,
        };
    }

    /// Returns whether the destination can reuse the currently running document.
    pub fn traverse(&mut self, delta: isize) -> Option<bool> {
        let cursor = self.cursor.checked_add_signed(delta)?;
        let entry = self.entries.get(cursor)?;
        self.cursor = cursor;
        Some(entry.generation == self.generation)
    }
}

// The native desktop surface handles the full top-level navigation on these
// origins. Only one network stack should receive the search or challenge URL.
pub(super) fn google_page(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') || url.contains('\\') || url.bytes().any(|b| b.is_ascii_control()) {
        return false;
    }
    sex_fetch::Url::parse(url).is_ok_and(|parsed| {
        parsed.secure
            && parsed.port == 443
            && matches!(
                parsed.host.as_str(),
                "google.com"
                    | "www.google.com"
                    | "images.google.com"
                    | "gemini.google.com"
                    | "accounts.google.com"
                    | "consent.google.com"
                    | "sorry.google.com"
            )
    })
}

pub(super) fn run_browser(args: &[String]) {
    use viewer::Navigation;
    let (w, h) = (
        args[1].parse().expect("width"),
        args[2].parse().expect("height"),
    );
    assert!(viewer::valid_size(w, h));
    let root = args.get(4).map(PathBuf::from).unwrap_or_default();
    let mut window = viewer::Viewer::new((w, h), args[3].clone());
    configure_cores(true);
    let native_watch = std::env::var_os("SITE_NATIVE_WATCH").is_some();
    let native_google = std::env::var_os("SITE_GOOGLE_WEBKIT").is_some();
    loop {
        let requested = window.history.current().url.clone();
        window.begin();
        window.announce_history();
        window.message(b'S', b"loading");
        window.message(b'G', b"[]");
        if native_google && google_page(&requested) {
            window.history.begin_document(requested.clone());
            window.wait_for_host_page(&requested);
        } else {
            load_document(&mut window, &root, &requested, native_watch, native_google);
        }
        match window.action.take() {
            Some(Navigation::To(url))
                if url.starts_with("https://") || url.starts_with("http://") =>
            {
                if window.history.current().url != url {
                    window.history.push(url, 0);
                }
            }
            Some(Navigation::To(_)) => {}
            Some(Navigation::Reload) => {}
            Some(Navigation::Quit) | None => break,
        }
    }
}

fn load_document(
    window: &mut viewer::Viewer,
    root: &Path,
    requested: &str,
    native_watch: bool,
    native_google: bool,
) {
    let snapshot = load(root, requested);
    let page_root = if snapshot.is_some() {
        root
    } else {
        Path::new("")
    };
    let reply = if let Some(bytes) = snapshot {
        LIVE.store(false, Ordering::Relaxed);
        (200, requested.to_owned(), bytes)
    } else {
        LIVE.store(true, Ordering::Relaxed);
        live(requested, &sex_js::FetchAsk::default())
    };
    let (status, url, bytes) = reply;
    window.history.begin_document(url.clone());
    window.message(b'U', url.as_bytes());
    if native_google && google_page(&url) {
        window.wait_for_host_page(&url);
        return;
    }
    let html = if status == 0 {
        String::from("<title>Page unavailable</title><h1>Page unavailable</h1><p>Check the address or reload to try again.</p>")
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let successful = (200..300).contains(&status);
    if successful {
        if let Some(details) = youtube_gallery::watch_details(&url, &html) {
            window.publish_watch_details(details);
        }
    }
    let gallery = successful
        .then(|| youtube_gallery::from_html(&url, &html))
        .flatten();
    window.gallery.loaded(
        &url,
        successful && page_root.as_os_str().is_empty(),
        gallery.is_some(),
    );
    if let Some(gallery) = gallery {
        window.message(b'G', gallery.as_bytes());
    }
    let _ = window.gallery.poll();
    window
        .comments
        .loaded(&url, successful && page_root.as_os_str().is_empty(), &html);
    window.load_failed = status == 0 || status >= 400;
    if native_watch {
        let results = super::youtube_search::results(&url, &html);
        let is_search = results.is_some();
        if let Some(result) = results {
            window.message(b'L', result.as_bytes());
        }
        if (is_search || window.has_watch_details()) && !window.load_failed {
            window.wait_for_host_page(&url);
        }
    }
    if window.action.is_none() {
        render_page(page_root, url, html, window.size, None, Some(window));
    }
}

pub(super) fn configure_cores(interactive: bool) {
    let available = std::thread::available_parallelism().map_or(1, |n| n.get());
    let cores = std::env::var("SITE_CORES").map_or_else(
        |_| if interactive { available } else { 1 },
        |n| {
            n.parse::<usize>()
                .expect("SITE_CORES must be an integer")
                .clamp(1, available)
        },
    );
    sex_gl::set_parallel(
        |count, draw| {
            std::thread::scope(|scope| {
                for i in 1..count {
                    scope.spawn(move || draw(i));
                }
                if count != 0 {
                    draw(0);
                }
            })
        },
        cores,
    );
    eprintln!("sex-gl raster cores={cores} available={available}");
}

#[cfg(test)]
mod native_route_tests {
    use super::google_page;

    #[test]
    fn routes_only_first_party_google_https_documents() {
        for url in [
            "https://www.google.com/sorry/index",
            "https://images.google.com/",
            "https://gemini.google.com:443/app",
            "https://accounts.google.com/",
        ] {
            assert!(google_page(url), "{url}");
        }
        for url in [
            "https://google.com.example.org/",
            "https://www.google.com@elsewhere.test/",
            "https://someone@www.google.com/",
            "https://www.google.com:444/",
            "http://google.com/",
            "https://www.recaptcha.net/",
            "https://google.com/\n",
        ] {
            assert!(!google_page(url), "{url}");
        }
    }
}
