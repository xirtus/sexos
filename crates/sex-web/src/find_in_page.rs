// SPDX-License-Identifier: GPL-3.0-only
//! Fast case-insensitive Find-in-Page over laid-out [`Page`] text runs, with
//! bounding-rect calculation, active match cycling (`next` / `prev`), and
//! highlight painting onto a [`Target`].

use crate::Target;
use alloc::string::String;
use alloc::vec::Vec;
use sex_html::layout::{Host, Item, Page};

/// Translucent highlight colour for non-active matches (0xAARRGGBB).
pub const MATCH_HIGHLIGHT_COLOR: u32 = 0xAAFF_E066;
/// Vivid translucent highlight colour for the active match (0xAARRGGBB).
pub const ACTIVE_MATCH_COLOR: u32 = 0xCCFF_8C00;
/// Crisp border colour drawn around the active match (0xAARRGGBB).
pub const ACTIVE_MATCH_BORDER: u32 = 0xFFFF_5500;

/// One match of a find query inside a laid-out [`Item::Text`] run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindMatch {
    /// Index of the [`Item::Text`] entry in [`Page::items`].
    pub item_index: usize,
    /// Start byte offset within the text run.
    pub byte_start: usize,
    /// End byte offset (exclusive) within the text run.
    pub byte_end: usize,
    /// Bounding rectangle in page coordinates.
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl FindMatch {
    /// Returns `[x, y, w, h]` in page coordinates.
    #[inline]
    pub const fn rect(&self) -> [i32; 4] {
        [self.x, self.y, self.w, self.h]
    }
}

/// Persistent Find-in-Page state for a browser tab (e.g. Kaleidoscope `Ctrl+F`).
#[derive(Clone, Debug, Default)]
pub struct FindState {
    query: String,
    matches: Vec<FindMatch>,
    active: Option<usize>,
}

impl FindState {
    /// Creates an empty find state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears the current query and all matches.
    pub fn clear(&mut self) {
        self.query.clear();
        self.matches.clear();
        self.active = None;
    }

    /// The current search query.
    #[inline]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// All matches in document order.
    #[inline]
    pub fn matches(&self) -> &[FindMatch] {
        &self.matches
    }

    /// Total number of matches.
    #[inline]
    pub fn count(&self) -> usize {
        self.matches.len()
    }

    /// Zero-based index of the active match, if any.
    #[inline]
    pub fn active_index(&self) -> Option<usize> {
        self.active
    }

    /// The currently active match, if any.
    #[inline]
    pub fn active_match(&self) -> Option<&FindMatch> {
        self.active.and_then(|i| self.matches.get(i))
    }

    /// Searches all [`Item::Text`] runs in `page` case-insensitively for `query`,
    /// measuring exact pixel bounding boxes via `host`.
    ///
    /// Resets `active` to `Some(0)` when at least one match is found, or `None`
    /// when empty. Returns the number of matches found.
    pub fn search(&mut self, page: &Page, host: &dyn Host, query: &str) -> usize {
        self.query.clear();
        self.query.push_str(query);
        self.matches.clear();
        self.active = None;

        if query.is_empty() {
            return 0;
        }

        let ascii_only = query.is_ascii();
        let needle_ascii: Vec<u8> = if ascii_only {
            query.bytes().map(|b| b.to_ascii_lowercase()).collect()
        } else {
            Vec::new()
        };
        let needle_lower: String = if ascii_only {
            String::new()
        } else {
            query.to_lowercase()
        };

        for (item_index, item) in page.items.iter().enumerate() {
            let Item::Text {
                x,
                baseline,
                font,
                text,
                ..
            } = item
            else {
                continue;
            };
            if text.is_empty() {
                continue;
            }

            let mut found_any = false;
            let (mut ascent, mut descent) = (0, 0);

            let mut push_match = |byte_start: usize, byte_end: usize, matches: &mut Vec<FindMatch>| {
                if !found_any {
                    let (a, d) = host.metrics(*font);
                    ascent = a;
                    descent = d;
                    found_any = true;
                }
                let prefix_w = if byte_start == 0 {
                    0
                } else {
                    host.text_width(&text[..byte_start], *font)
                };
                let match_w = host.text_width(&text[byte_start..byte_end], *font).max(1);
                let mx = *x + prefix_w;
                let my = *baseline - ascent;
                let mh = (ascent + descent).max(font.size.max(1));
                matches.push(FindMatch {
                    item_index,
                    byte_start,
                    byte_end,
                    x: mx,
                    y: my,
                    w: match_w,
                    h: mh,
                });
            };

            if ascii_only && text.is_ascii() {
                find_ascii_ci(text.as_bytes(), &needle_ascii, |s, e| {
                    push_match(s, e, &mut self.matches);
                });
            } else {
                find_unicode_ci(text, &needle_lower, |s, e| {
                    push_match(s, e, &mut self.matches);
                });
            }
        }

        if !self.matches.is_empty() {
            self.active = Some(0);
        }
        self.matches.len()
    }

    /// Advances to the next match (wrapping around to the first).
    pub fn next(&mut self) -> Option<&FindMatch> {
        let len = self.matches.len();
        if len == 0 {
            self.active = None;
            return None;
        }
        let next = match self.active {
            Some(i) => (i + 1) % len,
            None => 0,
        };
        self.active = Some(next);
        self.matches.get(next)
    }

    /// Moves to the previous match (wrapping around to the last).
    pub fn prev(&mut self) -> Option<&FindMatch> {
        let len = self.matches.len();
        if len == 0 {
            self.active = None;
            return None;
        }
        let prev = match self.active {
            Some(0) | None => len - 1,
            Some(i) => i - 1,
        };
        self.active = Some(prev);
        self.matches.get(prev)
    }

    /// Selects a specific match index (clamped if out of range).
    pub fn select(&mut self, index: usize) -> Option<&FindMatch> {
        if index < self.matches.len() {
            self.active = Some(index);
            self.matches.get(index)
        } else {
            None
        }
    }

    /// Returns a recommended scroll Y coordinate to center the active match in a
    /// viewport of `viewport_height` pixels.
    pub fn scroll_target_y(&self, viewport_height: i32) -> Option<i32> {
        let m = self.active_match()?;
        let center = m.y + m.h / 2;
        Some((center - viewport_height / 2).max(0))
    }
}

/// Fast ASCII case-insensitive non-overlapping substring search.
fn find_ascii_ci(haystack: &[u8], needle_lower: &[u8], mut on_match: impl FnMut(usize, usize)) {
    let nlen = needle_lower.len();
    if nlen == 0 || haystack.len() < nlen {
        return;
    }
    let first = needle_lower[0];
    let mut i = 0;
    let limit = haystack.len() - nlen;
    while i <= limit {
        if haystack[i].to_ascii_lowercase() == first {
            let mut matched = true;
            for j in 1..nlen {
                if haystack[i + j].to_ascii_lowercase() != needle_lower[j] {
                    matched = false;
                    break;
                }
            }
            if matched {
                on_match(i, i + nlen);
                i += nlen;
                continue;
            }
        }
        i += 1;
    }
}

/// Unicode-safe case-insensitive non-overlapping substring search returning
/// byte offsets in the original `haystack` string.
fn find_unicode_ci(haystack: &str, needle_lower: &str, mut on_match: impl FnMut(usize, usize)) {
    if needle_lower.is_empty() {
        return;
    }
    // Build a lowercase string alongside a map from each lowered byte index back
    // to the original char's (start, end) byte range in `haystack`.
    let mut lowered = String::with_capacity(haystack.len());
    let mut byte_map: Vec<(usize, usize)> = Vec::with_capacity(haystack.len());
    for (orig_start, ch) in haystack.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        for lc in ch.to_lowercase() {
            let mut buf = [0u8; 4];
            let s = lc.encode_utf8(&mut buf);
            lowered.push_str(s);
            for _ in 0..s.len() {
                byte_map.push((orig_start, orig_end));
            }
        }
    }

    let nlen = needle_lower.len();
    let mut pos = 0;
    while pos + nlen <= lowered.len() {
        if let Some(rel) = lowered[pos..].find(needle_lower) {
            let l_start = pos + rel;
            let l_end = l_start + nlen;
            let orig_start = byte_map[l_start].0;
            let orig_end = byte_map[l_end - 1].1;
            on_match(orig_start, orig_end);
            pos = l_end;
        } else {
            break;
        }
    }
}

/// Paints translucent find-in-page highlights over `target` for all visible
/// matches in `state`, emphasizing the active match with a distinct colour and
/// 1px outline.
pub fn paint_find_highlights(state: &FindState, target: &mut Target) {
    if state.matches.is_empty() {
        return;
    }
    let page_y0 = target.scroll;
    let page_y1 = target.scroll + (target.height - target.top).max(0);
    let active = state.active;

    for (idx, m) in state.matches.iter().enumerate() {
        if m.y + m.h <= page_y0 || m.y >= page_y1 {
            continue;
        }
        let is_active = active == Some(idx);
        let fill_color = if is_active {
            ACTIVE_MATCH_COLOR
        } else {
            MATCH_HIGHLIGHT_COLOR
        };
        target.fill(m.x, m.y, m.w, m.h, fill_color, 2);
        if is_active {
            target.fill(m.x - 1, m.y - 1, m.w + 2, 1, ACTIVE_MATCH_BORDER, 0);
            target.fill(m.x - 1, m.y + m.h, m.w + 2, 1, ACTIVE_MATCH_BORDER, 0);
            target.fill(m.x - 1, m.y - 1, 1, m.h + 2, ACTIVE_MATCH_BORDER, 0);
            target.fill(m.x + m.w, m.y - 1, 1, m.h + 2, ACTIVE_MATCH_BORDER, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{paint_with_find, Fonts};

    #[test]
    fn find_case_insensitive_rects_and_cycling() {
        let html = "<html><body><p>Hello world! hello Rust, HELLO SexOS.</p></body></html>";
        let mut fonts = Fonts::new().expect("fonts");
        let page = sex_html::render(html, 640, 480, &fonts);

        let mut find = FindState::new();
        let count = find.search(&page, &fonts, "hello");
        assert_eq!(count, 3);
        assert_eq!(find.active_index(), Some(0));

        // All matches must have positive dimensions and increasing x/y order.
        for m in find.matches() {
            assert!(m.w > 0 && m.h > 0, "match rect must be non-empty: {m:?}");
        }
        assert!(find.matches()[0].x < find.matches()[1].x || find.matches()[0].y < find.matches()[1].y);

        // Next / prev wrapping.
        assert_eq!(find.next().map(|m| m.byte_start), Some(find.matches()[1].byte_start));
        assert_eq!(find.active_index(), Some(1));
        find.next();
        assert_eq!(find.active_index(), Some(2));
        find.next();
        assert_eq!(find.active_index(), Some(0));
        find.prev();
        assert_eq!(find.active_index(), Some(2));

        // Highlight painting modifies pixels inside the active match rect.
        let (w, h) = (640, 200);
        let mut plain_buf = alloc::vec![0u32; (w * h) as usize];
        let mut hl_buf = alloc::vec![0u32; (w * h) as usize];
        {
            let mut t = Target {
                pixels: &mut plain_buf,
                width: w,
                height: h,
                scroll: 0,
                premul: false,
                top: 0,
                clip: None,
                stride: w,
            };
            let _ = paint_with_find(&page, &mut fonts, &mut t, None, None);
        }
        {
            let mut t = Target {
                pixels: &mut hl_buf,
                width: w,
                height: h,
                scroll: 0,
                premul: false,
                top: 0,
                clip: None,
                stride: w,
            };
            let _ = paint_with_find(&page, &mut fonts, &mut t, None, Some(&find));
        }
        assert_ne!(plain_buf, hl_buf, "find highlights must paint visibly onto target");
    }

    #[test]
    fn find_unicode_and_empty_query() {
        let html = "<html><body><p>Café résumé CAFÉ</p></body></html>";
        let fonts = Fonts::new().expect("fonts");
        let page = sex_html::render(html, 640, 480, &fonts);

        let mut find = FindState::new();
        assert_eq!(find.search(&page, &fonts, "café"), 2);
        assert_eq!(find.search(&page, &fonts, ""), 0);
        assert!(find.active_match().is_none());
    }
}
