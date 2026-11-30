// SPDX-License-Identifier: GPL-3.0-only
//! Bounded LRU poster thumbnail cache backed by `sex-image`.
//!
//! Keeps RAM tiny on SexOS by capping cached posters at `MAX_POSTERS` (32) and
//! downscaling every decoded poster to at most `THUMB_W x THUMB_H` (140x210,
//! ~117 KiB per poster -> ~3.7 MiB worst-case memory footprint).

use alloc::string::String;
use alloc::vec::Vec;
use sex_app::Window;
use sex_image::{Image, Limits};

use crate::stremio::PendingGet;

const MAX_PENDING: usize = 3;

pub const MAX_POSTERS: usize = 32;
pub const THUMB_W: usize = 140;
pub const THUMB_H: usize = 210;

const MAX_FAILED: usize = 64;
const POSTER_LIMITS: Limits = Limits {
    max_width: 2048,
    max_height: 3072,
    max_pixels: 4_000_000,
    max_input_bytes: 2 << 20, // 2 MiB max download per poster
};

struct Entry {
    url: String,
    image: Image,
    last_used: u64,
}

struct Pending {
    key: String,
    request: PendingGet,
}

fn thumbnail_url(url: &str) -> String {
    for scheme in ["https://", "http://"] {
        if let Some(path) = url
            .strip_prefix(scheme)
            .and_then(|s| s.strip_prefix("images.metahub.space/poster/"))
        {
            if let Some(id) = path
                .strip_prefix("medium/")
                .or_else(|| path.strip_prefix("large/"))
            {
                return alloc::format!("{scheme}images.metahub.space/poster/small/{id}");
            }
        }
    }
    String::from(url)
}

pub struct PosterCache {
    pending: Vec<Pending>,
    entries: Vec<Entry>,
    failed: Vec<String>,
    clock: u64,
}

impl PosterCache {
    pub fn new() -> Self {
        Self {
            entries: Vec::with_capacity(MAX_POSTERS),
            pending: Vec::with_capacity(MAX_PENDING),
            failed: Vec::new(),
            clock: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn clear_failed(&mut self) {
        self.failed.clear();
    }

    /// Looks up a decoded poster thumbnail without triggering network I/O.
    pub fn get(&mut self, url: &str) -> Option<&Image> {
        if url.is_empty() {
            return None;
        }
        self.clock += 1;
        let now = self.clock;
        if let Some(pos) = self.entries.iter().position(|e| e.url == url) {
            self.entries[pos].last_used = now;
            return Some(&self.entries[pos].image);
        }
        None
    }

    /// Returns true if `url` is neither cached nor previously failed.
    pub fn needs_fetch(&self, url: &str) -> bool {
        if !sex_fetch::is_http_url(url) {
            return false;
        }
        if self.entries.iter().any(|e| e.url == url) {
            return false;
        }
        if self.failed.iter().any(|f| f == url) {
            return false;
        }
        true
    }

    /// Release flows before a foreground request takes the shared DNS resolver.
    pub fn cancel_pending(&mut self, window: &mut Window) {
        for mut pending in self.pending.drain(..) {
            pending.request.cancel(window);
        }
    }

    pub fn loading(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Advance the visible requests by one network step each, then return to input.
    pub fn poll(&mut self, window: &mut Window, visible: &[String]) -> bool {
        self.pending.retain_mut(|pending| {
            let keep = visible.contains(&pending.key);
            if !keep {
                pending.request.cancel(window);
            }
            keep
        });
        for url in visible {
            if self.pending.len() == MAX_PENDING {
                break;
            }
            if self.needs_fetch(url) && !self.pending.iter().any(|p| p.key == *url) {
                self.pending.push(Pending {
                    key: url.clone(),
                    request: PendingGet::new(thumbnail_url(url), "image/*", POSTER_LIMITS.max_input_bytes),
                });
            }
        }
        let mut changed = false;
        for i in (0..self.pending.len()).rev() {
            let thumb = match self.pending[i].request.poll(window) {
                Ok(None) => continue,
                Ok(Some(bytes)) => sex_image::decode(&bytes, &POSTER_LIMITS)
                    .and_then(|image| image.fit_within(THUMB_W, THUMB_H)).ok(),
                Err(_) => None,
            };
            let pending = self.pending.swap_remove(i);
            if let Some(thumb) = thumb {
                self.insert(pending.key, thumb);
                changed = true;
            } else {
                self.record_failed(&pending.key);
            }
        }
        changed
    }

    fn insert(&mut self, url: String, thumb: Image) {
        if self.entries.len() >= MAX_POSTERS {
            // Evict least-recently-used poster.
            if let Some((lru_idx, _)) = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.last_used)
            {
                self.entries.swap_remove(lru_idx);
            }
        }
        self.clock += 1;
        self.entries.push(Entry {
            url,
            image: thumb,
            last_used: self.clock,
        });
    }

    fn record_failed(&mut self, url: &str) {
        if self.failed.len() >= MAX_FAILED {
            self.failed.remove(0);
        }
        self.failed.push(String::from(url));
    }
}
