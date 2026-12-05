// SPDX-License-Identifier: GPL-3.0-only
//! Search in Files: by name and by the words inside text files, under the folder being
//! looked at, in the background between keys.
//!
//! What a file says is kept in an index in Files' own folder (`search.idx`), by path,
//! size and modification time; a later search reads only files that changed since, so
//! looking again is quick. A file whose time is unknown (some disks keep none) is read
//! again each time rather than trusted.
//!
//! The same index answers Voyeur, the system search ([`Index::lookup`]): when Files
//! starts it walks its folder once in the background ([`Search::crawl`]) so the words
//! are there before anyone searches here.

#[cfg(test)]
extern crate alloc;

#[cfg(not(test))]
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
#[cfg(not(test))]
use alloc::vec;
use alloc::vec::Vec;
#[cfg(not(test))]
use sex_app::files;
#[cfg(not(test))]
use sex_app::Window;

#[cfg(not(test))]
use crate::{at, join};

#[cfg(not(test))]
const INDEX: &[u8] = b"search.idx";
/// Text files up to this size have their words indexed.
#[cfg(not(test))]
const TEXT_MAX: u64 = 1024 * 1024;
#[cfg(not(test))]
const WORDS_MAX: usize = 4096;
#[cfg(not(test))]
const RESULTS_MAX: usize = 500;

#[cfg(not(test))]
struct Known { size: u64, mtime: u64, words: Vec<Vec<u8>> }

#[cfg(not(test))]
pub struct Index { files: BTreeMap<Vec<u8>, Known>, loaded: bool, changed: bool }

#[cfg(not(test))]
impl Index {
    pub const fn new() -> Self { Index { files: BTreeMap::new(), loaded: false, changed: false } }
    /// Reads `search.idx` once: lines `F size mtime path` each followed by `W words...`.
    fn load(&mut self, window: &mut Window) {
        if self.loaded { return; }
        self.loaded = true;
        let Ok(st) = files::stat(window, INDEX) else { return };
        let mut raw = vec![0u8; st.size as usize];
        let Ok(n) = files::read(window, INDEX, &mut raw) else { return };
        raw.truncate(n);
        let mut lines = raw.split(|b| *b == b'\n');
        while let Some(head) = lines.next() {
            let mut parts = head.splitn(4, |b| *b == b'\t');
            let (Some(b"F"), Some(size), Some(mtime), Some(path)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { continue };
            let (Some(size), Some(mtime)) = (num(size), num(mtime)) else { continue };
            let words = match lines.next() { Some(w) if w.first() == Some(&b'W') => w[1..].split(|b| *b == b' ').filter(|w| !w.is_empty()).map(|w| w.to_vec()).collect(), _ => Vec::new() };
            self.files.insert(path.to_vec(), Known { size, mtime, words });
        }
    }
    fn save(&mut self, window: &mut Window) {
        if !self.changed { return; }
        let mut out = Vec::new();
        for (path, k) in &self.files {
            out.extend_from_slice(alloc::format!("F\t{}\t{}\t", k.size, k.mtime).as_bytes());
            out.extend_from_slice(path);
            out.extend_from_slice(b"\nW");
            for w in &k.words { out.push(b' '); out.extend_from_slice(w); }
            out.push(b'\n');
        }
        if files::write(window, INDEX, &out).is_ok() { self.changed = false; }
    }
}
#[cfg(not(test))]
fn num(b: &[u8]) -> Option<u64> { core::str::from_utf8(b).ok()?.parse().ok() }

/// Voyeur's handle for a path (FNV-1a): Files finds the path again by it.
pub fn key(path: &[u8]) -> u64 { path.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3)) }

#[cfg(not(test))]
impl Index {
    /// Up to `most` indexed files for `query` (space-separated terms, any case): those
    /// whose name holds every term first, then those with a word starting with each.
    /// (path, by words).
    pub fn lookup(&mut self, window: &mut Window, query: &[u8], most: usize) -> Vec<(Vec<u8>, bool)> {
        self.load(window);
        let terms: Vec<Vec<u8>> = query.split(|b| *b == b' ').filter(|t| !t.is_empty()).map(|t| t.to_ascii_lowercase()).collect();
        if terms.is_empty() { return Vec::new(); }
        let named = |p: &[u8]| { let n = p.rsplit(|b| *b == b'/').next().unwrap_or(p).to_ascii_lowercase(); terms.iter().all(|t| n.windows(t.len()).any(|w| w == &t[..])) };
        let worded = |k: &Known| terms.iter().all(|t| { let i = k.words.partition_point(|w| w < t); k.words.get(i).is_some_and(|w| w.starts_with(t)) });
        let mut out: Vec<(Vec<u8>, bool)> = self.files.keys().filter(|p| named(p)).take(most).map(|p| (p.clone(), false)).collect();
        for (p, k) in &self.files {
            if out.len() >= most { break; }
            if !named(p) && worded(k) { out.push((p.clone(), true)); }
        }
        out
    }
    /// The indexed path Voyeur's `key` names.
    pub fn path_for(&self, k: u64) -> Option<Vec<u8>> { self.files.keys().find(|p| key(p) == k).cloned() }
    pub fn len(&self) -> usize { self.files.len() }
}

/// Lower-case words of letters and digits, 2 to 32 bytes, each once.
#[cfg(not(test))]
fn words(text: &[u8]) -> Vec<Vec<u8>> {
    let mut set = BTreeSet::new();
    for w in text.split(|b| !(b.is_ascii_alphanumeric() || *b >= 0x80)) {
        if (2..=32).contains(&w.len()) { set.insert(w.to_ascii_lowercase()); if set.len() >= WORDS_MAX { break; } }
    }
    set.into_iter().collect()
}
/// Text, not a program or a picture: no zero bytes near the start.
#[cfg(not(test))]
fn is_text(head: &[u8]) -> bool { !head.iter().take(4096).any(|b| *b == 0) }

#[cfg(not(test))]
pub enum Step { Running, Done }
/// One result: its path under the search's folder, whether only its words matched.
#[cfg(not(test))]
pub struct Found { pub path: Vec<u8>, pub by_words: bool, pub size: u64, pub dir: bool }

#[cfg(not(test))]
pub struct Search {
    pub query: Vec<u8>,
    terms: Vec<Vec<u8>>,
    /// Where it looks: results are paths relative to it.
    pub base: Vec<u8>,
    dirs: VecDeque<Vec<u8>>,
    pending: VecDeque<(Vec<u8>, u64)>,
    pub results: Vec<Found>,
    pub looked: u64,
    pub read: u64,
    seen: BTreeSet<Vec<u8>>,
    pub started: u64,
    /// Only indexing (no terms, no results): Files' walk at start.
    crawl: bool,
}

#[cfg(not(test))]
impl Search {
    pub fn new(window: &mut Window, index: &mut Index, base: &[u8], query: &[u8]) -> Self {
        index.load(window);
        let terms = query.split(|b| *b == b' ').filter(|t| !t.is_empty()).map(|t| t.to_ascii_lowercase()).collect();
        Search { query: query.to_vec(), terms, base: base.to_vec(), dirs: VecDeque::from([base.to_vec()]), pending: VecDeque::new(), results: Vec::new(),
                 looked: 0, read: 0, seen: BTreeSet::new(), started: sex_pdx::get_ticks(), crawl: false }
    }
    /// Walks `base` only to bring the index up to date.
    pub fn crawl(window: &mut Window, index: &mut Index, base: &[u8]) -> Self { Search { crawl: true, ..Self::new(window, index, base, b"") } }
    fn rel<'a>(&self, path: &'a [u8]) -> &'a [u8] {
        let r = &path[self.base.len().min(path.len())..];
        r.strip_prefix(b"/").unwrap_or(r)
    }
    fn name_hit(&self, path: &[u8]) -> bool {
        let name = path.rsplit(|b| *b == b'/').next().unwrap_or(path).to_ascii_lowercase();
        self.terms.iter().all(|t| name.windows(t.len()).any(|w| w == &t[..]))
    }
    /// Every term starts some word of the file.
    fn word_hit(&self, words: &[Vec<u8>]) -> bool {
        self.terms.iter().all(|t| {
            let i = words.partition_point(|w| w < t);
            words.get(i).is_some_and(|w| w.starts_with(t))
        })
    }
    pub fn step(&mut self, window: &mut Window, index: &mut Index) -> Step {
        if self.terms.is_empty() && !self.crawl { return Step::Done; }
        if let Some((path, size)) = self.pending.pop_front() {
            self.looked += 1;
            self.seen.insert(path.clone());
            let name_hit = self.name_hit(&path);
            let mut content_hit = false;
            if size <= TEXT_MAX {
                let mtime = files::stat(window, &at(&path)).map(|s| s.mtime).unwrap_or(0);
                let fresh = index.files.get(&path).is_some_and(|k| k.size == size && k.mtime == mtime && mtime != 0);
                if !fresh {
                    let mut buf = vec![0u8; size as usize];
                    let n = files::read(window, &at(&path), &mut buf).unwrap_or(0);
                    buf.truncate(n);
                    self.read += 1;
                    let w = if is_text(&buf) { words(&buf) } else { Vec::new() };
                    index.files.insert(path.clone(), Known { size, mtime, words: w });
                    index.changed = true;
                }
                content_hit = index.files.get(&path).is_some_and(|k| self.word_hit(&k.words));
            } else if !index.files.contains_key(&path) {
                // Too big to read: known by name only.
                index.files.insert(path.clone(), Known { size, mtime: 0, words: Vec::new() });
                index.changed = true;
            }
            if (name_hit || content_hit) && !self.crawl && self.results.len() < RESULTS_MAX {
                let rel = self.rel(&path).to_vec();
                self.results.push(Found { path: rel, by_words: !name_hit && content_hit, size, dir: false });
            }
            return Step::Running;
        }
        if let Some(dir) = self.dirs.pop_front() {
            for e in files::list(window, &at(&dir)).unwrap_or_default() {
                if e.name == crate::TRASH || e.name.first() == Some(&b'.') && e.name.ends_with(b".part") { continue; }
                let path = join(&dir, &e.name);
                if e.dir {
                    if self.name_hit(&path) && !self.crawl && self.results.len() < RESULTS_MAX { let rel = self.rel(&path).to_vec(); self.results.push(Found { path: rel, by_words: false, size: 0, dir: true }); }
                    self.dirs.push_back(path);
                } else { self.pending.push_back((path, e.size)); }
            }
            return Step::Running;
        }
        // Files under this folder that are gone leave the index too.
        let base = self.base.clone();
        let before = index.files.len();
        index.files.retain(|p, _| !(p.starts_with(&base) && (base == b"/" || p.get(base.len()) == Some(&b'/'))) || self.seen.contains(p));
        if index.files.len() != before { index.changed = true; }
        index.save(window);
        Step::Done
    }
    pub fn elapsed_ms(&self) -> u64 { sex_pdx::get_ticks().saturating_sub(self.started) }
}

// ---------------------------------------------------------------------------
// Fuzzy live-filter scoring & keyboard navigation helpers
// ---------------------------------------------------------------------------

/// PS/2 Set 1 scancodes used by Loom's keyboard navigation helpers.
pub const SC_ESC: u8 = 0x01;
pub const SC_BACKSPACE: u8 = 0x0E;
pub const SC_ENTER: u8 = 0x1C;
pub const SC_J: u8 = 0x24;
pub const SC_K: u8 = 0x25;
pub const SC_SLASH: u8 = 0x35;
pub const SC_SPACE: u8 = 0x39;

/// High-level navigation action decoded from a Loom keypress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavAction {
    Next,
    Prev,
    Open,
    Parent,
    ToggleQuickLook,
    StartFilter,
    ClearOrBack,
}

/// Decodes Loom's vim-style & macOS-style navigation keys when not inside a text prompt.
///
/// - `j` -> `Next`, `k` -> `Prev`
/// - `Enter` -> `Open`
/// - `Backspace` -> `Parent`
/// - `Space` -> `ToggleQuickLook`
/// - `/` -> `StartFilter`
/// - `Esc` -> `ClearOrBack`
pub fn decode_nav_key(scancode: u8, ctrl: bool, shift: bool, filter_active: bool) -> Option<NavAction> {
    if ctrl {
        return None;
    }
    match scancode {
        SC_ENTER => Some(NavAction::Open),
        SC_ESC => Some(NavAction::ClearOrBack),
        SC_BACKSPACE if !filter_active => Some(NavAction::Parent),
        SC_SPACE if !filter_active => Some(NavAction::ToggleQuickLook),
        SC_J if !filter_active && !shift => Some(NavAction::Next),
        SC_K if !filter_active && !shift => Some(NavAction::Prev),
        SC_SLASH if !filter_active && !shift => Some(NavAction::StartFilter),
        _ => None,
    }
}

/// Computes a fuzzy subsequence match score for `query` against `candidate` (case-insensitive).
///
/// Returns `None` if `query` is not a subsequence of `candidate`.
/// Higher scores indicate stronger matches (prefix, word boundaries, consecutive runs,
/// tighter spans, and shorter filenames).
pub fn fuzzy_score(query: &[u8], candidate: &[u8]) -> Option<i32> {
    let q_trimmed = query.trim_ascii();
    if q_trimmed.is_empty() {
        return Some(0);
    }
    if q_trimmed.len() > candidate.len() {
        return None;
    }

    let mut score: i32 = 0;
    let mut qi = 0usize;
    let mut prev_match: Option<usize> = None;
    let mut consecutive: i32 = 0;

    for (ci, &cb) in candidate.iter().enumerate() {
        if qi >= q_trimmed.len() {
            break;
        }
        if cb.to_ascii_lowercase() == q_trimmed[qi].to_ascii_lowercase() {
            score += 10;

            // Prefix / start-of-name bonus.
            if ci == 0 {
                score += 18;
            } else {
                let prev = candidate[ci - 1];
                let is_sep = matches!(prev, b'/' | b'_' | b'-' | b'.' | b' ');
                let is_camel = prev.is_ascii_lowercase() && cb.is_ascii_uppercase();
                if is_sep || is_camel {
                    score += 14;
                }
            }

            // Consecutive match bonus vs gap penalty.
            if let Some(pm) = prev_match {
                if ci == pm + 1 {
                    consecutive += 1;
                    score += 8 + consecutive * 4;
                } else {
                    consecutive = 0;
                    let gap = (ci - pm - 1) as i32;
                    score -= gap.min(12);
                }
            }

            // Exact case match slight bonus.
            if cb == q_trimmed[qi] {
                score += 1;
            }

            prev_match = Some(ci);
            qi += 1;
        }
    }

    if qi != q_trimmed.len() {
        return None;
    }

    // Exact full-name match bonus.
    if candidate.len() == q_trimmed.len() {
        score += 25;
    }

    // Mild length tie-breaker so shorter, more exact filenames rank higher.
    let extra = (candidate.len().saturating_sub(q_trimmed.len())) as i32;
    score -= extra.min(30);

    Some(score)
}

/// Filters and ranks candidate names by fuzzy score (descending), preserving original order on ties.
pub fn fuzzy_filter_names(names: &[&[u8]], query: &[u8]) -> Vec<(usize, i32)> {
    let mut matches: Vec<(usize, i32)> = names
        .iter()
        .enumerate()
        .filter_map(|(idx, name)| fuzzy_score(query, name).map(|score| (idx, score)))
        .collect();
    matches.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    matches
}

/// Stateful `/` instant live-filter buffer for Loom's current directory listing.
#[derive(Clone, Debug, Default)]
pub struct LiveFilter {
    active: bool,
    query: Vec<u8>,
}

impl LiveFilter {
    pub const fn new() -> Self {
        Self {
            active: false,
            query: Vec::new(),
        }
    }

    pub fn start(&mut self) {
        self.active = true;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn has_query(&self) -> bool {
        !self.query.is_empty()
    }

    pub fn query(&self) -> &[u8] {
        &self.query
    }

    pub fn push(&mut self, b: u8) {
        if self.query.len() < 64 && b.is_ascii_graphic() || b == b' ' && !self.query.is_empty() && self.query.len() < 64 {
            self.query.push(b);
        }
    }

    pub fn pop(&mut self) {
        self.query.pop();
    }

    pub fn clear(&mut self) {
        self.active = false;
        self.query.clear();
    }

    pub fn rank(&self, names: &[&[u8]]) -> Vec<(usize, i32)> {
        fuzzy_filter_names(names, &self.query)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_score_ranks_prefix_and_boundary_matches_highest() {
        let exact = fuzzy_score(b"ql", b"ql").unwrap();
        let boundary = fuzzy_score(b"ql", b"quick_look.rs").unwrap();
        let spread = fuzzy_score(b"ql", b"aqxxxxxxxly.txt").unwrap();
        assert!(exact > boundary);
        assert!(boundary > spread);
        assert_eq!(fuzzy_score(b"xyz", b"quicklook.rs"), None);
    }

    #[test]
    fn fuzzy_filter_names_sorts_by_relevance() {
        let names: &[&[u8]] = &[
            b"archive.rs",
            b"quicklook.rs",
            b"q_l_helper.rs",
            b"z_q_something_l.txt",
        ];
        let ranked = fuzzy_filter_names(names, b"ql");
        assert_eq!(ranked.len(), 3);
        // Word boundary `q_l_helper.rs` and prefix/start `quicklook.rs` beat sparse match.
        assert_eq!(ranked[2].0, 3);
    }

    #[test]
    fn live_filter_lifecycle() {
        let mut f = LiveFilter::new();
        assert!(!f.is_active());
        f.start();
        assert!(f.is_active());
        f.push(b'l');
        f.push(b'o');
        assert_eq!(f.query(), b"lo");
        let names: &[&[u8]] = &[b"loom.rs", b"meta.rs", b"quicklook.rs"];
        let ranked = f.rank(names);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].0, 0); // "loom.rs" prefix beats "quicklook.rs"
        f.pop();
        assert_eq!(f.query(), b"l");
        f.clear();
        assert!(!f.is_active());
        assert!(!f.has_query());
    }

    #[test]
    fn nav_key_decoder_supports_vim_and_quicklook() {
        assert_eq!(decode_nav_key(SC_J, false, false, false), Some(NavAction::Next));
        assert_eq!(decode_nav_key(SC_K, false, false, false), Some(NavAction::Prev));
        assert_eq!(decode_nav_key(SC_ENTER, false, false, false), Some(NavAction::Open));
        assert_eq!(decode_nav_key(SC_BACKSPACE, false, false, false), Some(NavAction::Parent));
        assert_eq!(decode_nav_key(SC_SPACE, false, false, false), Some(NavAction::ToggleQuickLook));
        assert_eq!(decode_nav_key(SC_SLASH, false, false, false), Some(NavAction::StartFilter));
        // While live filter is active, j/k/space/backspace are text input, not nav.
        assert_eq!(decode_nav_key(SC_J, false, false, true), None);
        assert_eq!(decode_nav_key(SC_SPACE, false, false, true), None);
        assert_eq!(decode_nav_key(SC_ESC, false, false, true), Some(NavAction::ClearOrBack));
        // Ctrl shortcuts are not intercepted.
        assert_eq!(decode_nav_key(SC_K, true, false, false), None);
    }
}
