//! AppKit tab navigation and per-process software raster workers.
use super::{live, load, render_page, viewer, LIVE};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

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
    loop {
        let requested = window.history.current().url.clone();
        window.begin();
        window.announce_history();
        window.message(b'S', b"loading");
        window.message(b'G', b"[]");
        let snapshot = load(&root, &requested);
        let page_root = if snapshot.is_some() {
            root.as_path()
        } else {
            Path::new("")
        };
        let reply = if let Some(bytes) = snapshot {
            LIVE.store(false, Ordering::Relaxed);
            (200, requested.clone(), bytes)
        } else {
            LIVE.store(true, Ordering::Relaxed);
            live(&requested, &sex_js::FetchAsk::default())
        };
        let (status, url, bytes) = reply;
        window.history.begin_document(url.clone());
        window.message(b'U', url.as_bytes());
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
        let size = window.size;
        window.load_failed = status == 0 || status >= 400;
        render_page(page_root, url, html, size, None, Some(&mut window));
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
