// SPDX-License-Identifier: GPL-3.0-only
//! Hierarchical PDF Table-of-Contents / Outline tree (`TocTree`, `TocNode`) and
//! fast per-page full-text inverted index (`DocumentSearchIndex`) with prefix/phrase
//! matching, context snippets, and a wrapping next/prev match cursor.

use std::collections::{BTreeMap, BTreeSet};

use crate::outline;

// ===========================================================================
// Table of Contents / Outline Tree
// ===========================================================================

/// A single node in the hierarchical document Table of Contents.
#[derive(Clone, Debug, PartialEq)]
pub struct TocNode {
    /// Unique identifier within its owning `TocTree`.
    pub id: usize,
    /// Human-readable heading title.
    pub title: String,
    /// Target 0-based page index, if the outline entry has a resolvable destination.
    pub page: Option<usize>,
    /// Optional target vertical offset on the destination page (PDF user-space Y).
    pub y_offset: Option<f32>,
    /// Whether child nodes are currently expanded in the outline sidebar.
    pub expanded: bool,
    /// Nested child headings.
    pub children: Vec<TocNode>,
}

impl TocNode {
    pub fn new(
        id: usize,
        title: impl Into<String>,
        page: Option<usize>,
        y_offset: Option<f32>,
    ) -> Self {
        Self {
            id,
            title: title.into(),
            page,
            y_offset,
            expanded: true,
            children: Vec::new(),
        }
    }

    pub fn has_children(&self) -> bool {
        !self.children.is_empty()
    }
}

/// Flattened visible row produced by [`TocTree::visible_rows`] for UI rendering.
#[derive(Clone, Debug, PartialEq)]
pub struct TocRow {
    pub id: usize,
    pub depth: usize,
    pub title: String,
    pub page: Option<usize>,
    pub y_offset: Option<f32>,
    pub has_children: bool,
    pub expanded: bool,
}

/// One step in the active-section breadcrumb path for a given page.
#[derive(Clone, Debug, PartialEq)]
pub struct TocBreadcrumb {
    pub id: usize,
    pub title: String,
    pub page: Option<usize>,
    pub y_offset: Option<f32>,
}

/// Hierarchical PDF Table of Contents with expand/collapse state and page breadcrumb lookup.
#[derive(Clone, Debug, Default)]
pub struct TocTree {
    roots: Vec<TocNode>,
    next_id: usize,
}

impl TocTree {
    pub fn new() -> Self {
        Self {
            roots: Vec::new(),
            next_id: 1,
        }
    }

    /// Builds a nested `TocTree` from the flat depth-annotated entries returned by
    /// [`crate::outline::read`].
    pub fn from_outline_entries(entries: &[outline::Entry]) -> Self {
        let mut tree = Self::new();
        // Stack of `(depth, node_id)` tracking the current ancestor chain.
        let mut stack: Vec<(usize, usize)> = Vec::new();
        for entry in entries {
            while let Some(&(top_depth, _)) = stack.last() {
                if top_depth >= entry.depth {
                    stack.pop();
                } else {
                    break;
                }
            }
            let id = if let Some(&(_, parent_id)) = stack.last() {
                tree.add_child(parent_id, entry.title.clone(), entry.page, None)
                    .unwrap_or_else(|| tree.add_root(entry.title.clone(), entry.page, None))
            } else {
                tree.add_root(entry.title.clone(), entry.page, None)
            };
            stack.push((entry.depth, id));
        }
        tree
    }

    /// Adds a top-level root heading and returns its assigned node ID.
    pub fn add_root(
        &mut self,
        title: impl Into<String>,
        page: Option<usize>,
        y_offset: Option<f32>,
    ) -> usize {
        let id = self.alloc_id();
        self.roots.push(TocNode::new(id, title, page, y_offset));
        id
    }

    /// Adds a child heading under `parent_id`, returning its new ID or `None` if
    /// `parent_id` does not exist.
    pub fn add_child(
        &mut self,
        parent_id: usize,
        title: impl Into<String>,
        page: Option<usize>,
        y_offset: Option<f32>,
    ) -> Option<usize> {
        let id = self.alloc_id();
        let node = TocNode::new(id, title, page, y_offset);
        if let Some(parent) = find_node_mut(&mut self.roots, parent_id) {
            parent.children.push(node);
            Some(id)
        } else {
            None
        }
    }

    fn alloc_id(&mut self) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn roots(&self) -> &[TocNode] {
        &self.roots
    }

    pub fn get(&self, id: usize) -> Option<&TocNode> {
        find_node(&self.roots, id)
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// Total number of nodes in the tree.
    pub fn len(&self) -> usize {
        fn count(nodes: &[TocNode]) -> usize {
            nodes.iter().map(|n| 1 + count(&n.children)).sum()
        }
        count(&self.roots)
    }

    /// Maximum nesting depth (0 for empty tree, 1 for flat roots only).
    pub fn max_depth(&self) -> usize {
        fn depth(nodes: &[TocNode]) -> usize {
            nodes
                .iter()
                .map(|n| 1 + depth(&n.children))
                .max()
                .unwrap_or(0)
        }
        depth(&self.roots)
    }

    /// Toggles `expanded` on the node with `id`. Returns the new expanded state if found.
    pub fn toggle(&mut self, id: usize) -> Option<bool> {
        let node = find_node_mut(&mut self.roots, id)?;
        node.expanded = !node.expanded;
        Some(node.expanded)
    }

    /// Explicitly sets `expanded` on the node with `id`. Returns `true` if found.
    pub fn set_expanded(&mut self, id: usize, expanded: bool) -> bool {
        let Some(node) = find_node_mut(&mut self.roots, id) else {
            return false;
        };
        node.expanded = expanded;
        true
    }

    pub fn expand_all(&mut self) {
        set_all_expanded(&mut self.roots, true);
    }

    pub fn collapse_all(&mut self) {
        set_all_expanded(&mut self.roots, false);
    }

    /// Expands all ancestor nodes along the breadcrumb path for `page`.
    /// Returns `true` if at least one matching breadcrumb node was found.
    pub fn expand_to_page(&mut self, page: usize) -> bool {
        let crumbs = self.breadcrumbs_for_page(page);
        if crumbs.is_empty() {
            return false;
        }
        // Expand every ancestor up to (and including) the parent of the deepest match.
        for c in &crumbs {
            self.set_expanded(c.id, true);
        }
        true
    }

    /// Returns the currently visible rows in pre-order traversal, skipping children
    /// of collapsed nodes.
    pub fn visible_rows(&self) -> Vec<TocRow> {
        let mut rows = Vec::new();
        collect_visible(&self.roots, 0, &mut rows);
        rows
    }

    /// Computes the breadcrumb path (root -> ... -> deepest active section) for `page`.
    ///
    /// At each tree level, selects the last node whose effective start page is `<= page`
    /// (where a container node without its own page inherits the earliest page of its
    /// subtree), then recurses into that node's children.
    pub fn breadcrumbs_for_page(&self, page: usize) -> Vec<TocBreadcrumb> {
        let mut path = Vec::new();
        collect_breadcrumbs(&self.roots, page, &mut path);
        path
    }
}

fn find_node(nodes: &[TocNode], id: usize) -> Option<&TocNode> {
    for n in nodes {
        if n.id == id {
            return Some(n);
        }
        if let Some(found) = find_node(&n.children, id) {
            return Some(found);
        }
    }
    None
}

fn find_node_mut(nodes: &mut [TocNode], id: usize) -> Option<&mut TocNode> {
    for n in nodes {
        if n.id == id {
            return Some(n);
        }
        if let Some(found) = find_node_mut(&mut n.children, id) {
            return Some(found);
        }
    }
    None
}

fn set_all_expanded(nodes: &mut [TocNode], expanded: bool) {
    for n in nodes {
        n.expanded = expanded;
        set_all_expanded(&mut n.children, expanded);
    }
}

fn collect_visible(nodes: &[TocNode], depth: usize, out: &mut Vec<TocRow>) {
    for n in nodes {
        out.push(TocRow {
            id: n.id,
            depth,
            title: n.title.clone(),
            page: n.page,
            y_offset: n.y_offset,
            has_children: !n.children.is_empty(),
            expanded: n.expanded,
        });
        if n.expanded {
            collect_visible(&n.children, depth + 1, out);
        }
    }
}

fn effective_start_page(node: &TocNode) -> Option<usize> {
    if let Some(p) = node.page {
        return Some(p);
    }
    node.children.iter().filter_map(effective_start_page).min()
}

fn collect_breadcrumbs(nodes: &[TocNode], page: usize, out: &mut Vec<TocBreadcrumb>) {
    let mut best: Option<&TocNode> = None;
    for n in nodes {
        if let Some(start) = effective_start_page(n) {
            if start <= page {
                best = Some(n);
            } else {
                // Outline siblings are typically in page order, so once past `page`
                // we still check in case of out-of-order entries, but only pick <= page.
            }
        }
    }
    if let Some(chosen) = best {
        out.push(TocBreadcrumb {
            id: chosen.id,
            title: chosen.title.clone(),
            page: chosen.page,
            y_offset: chosen.y_offset,
        });
        collect_breadcrumbs(&chosen.children, page, out);
    }
}

// ===========================================================================
// Per-Page Full-Text Inverted Index & Search Cursor
// ===========================================================================

/// A single token occurrence recorded in the inverted index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Posting {
    page: usize,
    /// 0-based token ordinal within `page`.
    token_idx: usize,
    /// Character offset of the token start in the page's text.
    char_start: usize,
    /// Length of the token in Unicode scalar values (`char`s).
    char_len: usize,
}

/// One search match with page coordinates and a surrounding context snippet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    /// 0-based page index.
    pub page: usize,
    /// 0-based character offset of the match start within the page text.
    pub char_start: usize,
    /// Match length in characters.
    pub char_len: usize,
    /// Exact original-case substring matched on the page.
    pub matched_text: String,
    /// Context snippet around the match (with `...` when truncated).
    pub snippet: String,
    /// Character offset of the matched text inside `snippet`.
    pub snippet_match_start: usize,
    /// Character length of the matched text inside `snippet`.
    pub snippet_match_len: usize,
}

/// Page-sorted search results with a stateful wrapping next/prev match cursor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResults {
    pub query: String,
    hits: Vec<SearchHit>,
    cursor: Option<usize>,
}

impl SearchResults {
    pub fn empty(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            hits: Vec::new(),
            cursor: None,
        }
    }

    pub fn from_hits(query: impl Into<String>, hits: Vec<SearchHit>) -> Self {
        let cursor = if hits.is_empty() { None } else { Some(0) };
        Self {
            query: query.into(),
            hits,
            cursor,
        }
    }

    pub fn len(&self) -> usize {
        self.hits.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hits.is_empty()
    }

    pub fn hits(&self) -> &[SearchHit] {
        &self.hits
    }

    pub fn current_index(&self) -> Option<usize> {
        self.cursor
    }

    pub fn current(&self) -> Option<&SearchHit> {
        self.cursor.and_then(|i| self.hits.get(i))
    }

    /// Advances the cursor to the next hit, wrapping around to the first hit after the last.
    pub fn next_match(&mut self) -> Option<&SearchHit> {
        if self.hits.is_empty() {
            self.cursor = None;
            return None;
        }
        let next = match self.cursor {
            Some(i) => (i + 1) % self.hits.len(),
            None => 0,
        };
        self.cursor = Some(next);
        self.hits.get(next)
    }

    /// Moves the cursor to the previous hit, wrapping around to the last hit before the first.
    pub fn prev_match(&mut self) -> Option<&SearchHit> {
        if self.hits.is_empty() {
            self.cursor = None;
            return None;
        }
        let prev = match self.cursor {
            Some(0) | None => self.hits.len() - 1,
            Some(i) => i - 1,
        };
        self.cursor = Some(prev);
        self.hits.get(prev)
    }

    /// Moves the cursor to the first hit on or after `page` (wrapping to 0 if none).
    pub fn jump_to_page(&mut self, page: usize) -> Option<&SearchHit> {
        if self.hits.is_empty() {
            self.cursor = None;
            return None;
        }
        let idx = self
            .hits
            .iter()
            .position(|h| h.page >= page)
            .unwrap_or(0);
        self.cursor = Some(idx);
        self.hits.get(idx)
    }

    pub fn reset_cursor(&mut self) {
        self.cursor = if self.hits.is_empty() { None } else { Some(0) };
    }
}

/// Fast per-page full-text inverted index supporting case-insensitive prefix and
/// multi-word phrase search.
#[derive(Clone, Debug, Default)]
pub struct DocumentSearchIndex {
    /// Original page text stored as `Vec<char>` per page for O(1) char-offset slicing.
    pages: BTreeMap<usize, Vec<char>>,
    /// Sorted vocabulary mapping normalized lowercase token -> posting list.
    /// Using `BTreeMap` allows O(log V + K) prefix range scans.
    postings: BTreeMap<String, Vec<Posting>>,
}

impl DocumentSearchIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds an index from a slice of per-page strings (`page = 0..pages.len()`).
    pub fn from_pages(pages: &[&str]) -> Self {
        let mut idx = Self::new();
        for (page, &text) in pages.iter().enumerate() {
            idx.index_page(page, text);
        }
        idx
    }

    /// Builds an index from per-page `Vec<char>` buffers (matching `crate::text` output).
    pub fn from_page_chars(pages: &[Vec<char>]) -> Self {
        let mut idx = Self::new();
        for (page, chars) in pages.iter().enumerate() {
            let s: String = chars.iter().collect();
            idx.index_page(page, &s);
        }
        idx
    }

    /// Indexes (or re-indexes) a single page's text.
    pub fn index_page(&mut self, page: usize, text: &str) {
        if self.pages.contains_key(&page) {
            // Remove stale postings for this page before re-indexing.
            for list in self.postings.values_mut() {
                list.retain(|p| p.page != page);
            }
            self.postings.retain(|_, list| !list.is_empty());
        }
        let chars: Vec<char> = text.chars().collect();
        let tokens = tokenize_chars(&chars);
        for (token_idx, tok) in tokens.into_iter().enumerate() {
            self.postings.entry(tok.norm).or_default().push(Posting {
                page,
                token_idx,
                char_start: tok.char_start,
                char_len: tok.char_len,
            });
        }
        self.pages.insert(page, chars);
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn vocab_size(&self) -> usize {
        self.postings.len()
    }

    /// Case-insensitive prefix search for a single term.
    /// Matches every indexed token starting with the normalized prefix, sorted by `(page, char_start)`.
    pub fn search_prefix(&self, prefix: &str, context_chars: usize) -> SearchResults {
        let terms = tokenize_query(prefix);
        let Some(first) = terms.first() else {
            return SearchResults::empty(prefix);
        };
        let mut raw_hits: Vec<(usize, usize, usize)> = Vec::new();
        for (term, list) in self.postings.range(first.clone()..) {
            if !term.starts_with(first.as_str()) {
                break;
            }
            for p in list {
                raw_hits.push((p.page, p.char_start, p.char_len));
            }
        }
        self.finalize_hits(prefix, raw_hits, context_chars)
    }

    /// Case-insensitive consecutive multi-word phrase search.
    ///
    /// Tokenizes `phrase` into `[t0, t1, ..., tk]` and finds all pages where `t0..tk`
    /// occur at consecutive token ordinals `idx, idx+1, ..., idx+k`.
    /// If `phrase` contains a single token, performs an exact token match.
    pub fn search_phrase(&self, phrase: &str, context_chars: usize) -> SearchResults {
        let terms = tokenize_query(phrase);
        if terms.is_empty() {
            return SearchResults::empty(phrase);
        }
        let Some(first_postings) = self.postings.get(&terms[0]) else {
            return SearchResults::empty(phrase);
        };

        if terms.len() == 1 {
            let raw = first_postings
                .iter()
                .map(|p| (p.page, p.char_start, p.char_len))
                .collect();
            return self.finalize_hits(phrase, raw, context_chars);
        }

        // Verify all subsequent terms exist in the vocabulary before intersecting.
        let mut term_lists: Vec<&[Posting]> = Vec::with_capacity(terms.len());
        term_lists.push(first_postings.as_slice());
        for t in &terms[1..] {
            match self.postings.get(t) {
                Some(list) => term_lists.push(list.as_slice()),
                None => return SearchResults::empty(phrase),
            }
        }

        let mut raw_hits: Vec<(usize, usize, usize)> = Vec::new();
        for start_p in term_lists[0] {
            let mut end_char = start_p.char_start + start_p.char_len;
            let mut matched = true;
            for (offset, list) in term_lists.iter().enumerate().skip(1) {
                let target_tok = start_p.token_idx + offset;
                if let Some(found) = find_posting(list, start_p.page, target_tok) {
                    end_char = found.char_start + found.char_len;
                } else {
                    matched = false;
                    break;
                }
            }
            if matched {
                raw_hits.push((
                    start_p.page,
                    start_p.char_start,
                    end_char.saturating_sub(start_p.char_start),
                ));
            }
        }

        self.finalize_hits(phrase, raw_hits, context_chars)
    }

    /// Unified search entry point:
    /// - Single-term query -> prefix search (`search_prefix`).
    /// - Multi-term query -> consecutive phrase search (`search_phrase`).
    pub fn search(&self, query: &str, context_chars: usize) -> SearchResults {
        let terms = tokenize_query(query);
        if terms.is_empty() {
            return SearchResults::empty(query);
        }
        if terms.len() == 1 {
            self.search_prefix(query, context_chars)
        } else {
            self.search_phrase(query, context_chars)
        }
    }

    fn finalize_hits(
        &self,
        query: &str,
        mut raw_hits: Vec<(usize, usize, usize)>,
        context_chars: usize,
    ) -> SearchResults {
        raw_hits.sort_unstable();
        let mut seen: BTreeSet<(usize, usize, usize)> = BTreeSet::new();
        let mut hits = Vec::with_capacity(raw_hits.len());
        for key @ (page, char_start, char_len) in raw_hits {
            if !seen.insert(key) {
                continue;
            }
            if let Some(chars) = self.pages.get(&page) {
                hits.push(build_hit(page, chars, char_start, char_len, context_chars));
            }
        }
        SearchResults::from_hits(query, hits)
    }
}

struct Token {
    norm: String,
    char_start: usize,
    char_len: usize,
}

fn tokenize_chars(chars: &[char]) -> Vec<Token> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        let mut norm = String::new();
        while i < chars.len() && chars[i].is_alphanumeric() {
            for lc in chars[i].to_lowercase() {
                norm.push(lc);
            }
            i += 1;
        }
        out.push(Token {
            norm,
            char_start: start,
            char_len: i - start,
        });
    }
    out
}

fn tokenize_query(q: &str) -> Vec<String> {
    let chars: Vec<char> = q.chars().collect();
    tokenize_chars(&chars).into_iter().map(|t| t.norm).collect()
}

fn find_posting(list: &[Posting], page: usize, token_idx: usize) -> Option<&Posting> {
    list.binary_search_by(|p| (p.page, p.token_idx).cmp(&(page, token_idx)))
        .ok()
        .map(|i| &list[i])
}

fn build_hit(
    page: usize,
    chars: &[char],
    char_start: usize,
    char_len: usize,
    context_chars: usize,
) -> SearchHit {
    let match_end = (char_start + char_len).min(chars.len());
    let matched_text: String = chars[char_start..match_end].iter().collect();

    let ctx_start = char_start.saturating_sub(context_chars);
    let ctx_end = (match_end + context_chars).min(chars.len());

    let mut snippet = String::new();
    let mut prefix_len = 0usize;
    if ctx_start > 0 {
        snippet.push_str("...");
        prefix_len = 3;
    }
    for &c in &chars[ctx_start..ctx_end] {
        // Normalize line breaks inside snippets into spaces for single-line display.
        if c == '\n' || c == '\r' || c == '\t' {
            snippet.push(' ');
        } else {
            snippet.push(c);
        }
    }
    if ctx_end < chars.len() {
        snippet.push_str("...");
    }

    let snippet_match_start = prefix_len + (char_start - ctx_start);
    let snippet_match_len = match_end - char_start;

    SearchHit {
        page,
        char_start,
        char_len: snippet_match_len,
        matched_text,
        snippet,
        snippet_match_start,
        snippet_match_len,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_toc() -> (TocTree, usize, usize, usize, usize) {
        let mut toc = TocTree::new();
        let ch1 = toc.add_root("Chapter 1: Foundations", Some(0), Some(720.0));
        let s1_1 = toc
            .add_child(ch1, "1.1 Memory Model", Some(1), Some(650.0))
            .unwrap();
        let _s1_2 = toc
            .add_child(ch1, "1.2 Capabilities", Some(3), Some(500.0))
            .unwrap();
        let ch2 = toc.add_root("Chapter 2: Graphics", Some(5), Some(720.0));
        let s2_1 = toc
            .add_child(ch2, "2.1 Rasterizer", Some(6), Some(400.0))
            .unwrap();
        let s2_1_1 = toc
            .add_child(s2_1, "2.1.1 Tile Binning", Some(8), Some(300.0))
            .unwrap();
        (toc, ch1, s1_1, ch2, s2_1_1)
    }

    #[test]
    fn toc_hierarchy_expand_collapse_and_breadcrumbs() {
        let (mut toc, ch1, s1_1, ch2, _s2_1_1) = sample_toc();
        assert_eq!(toc.len(), 6);
        assert_eq!(toc.max_depth(), 3);
        assert_eq!(toc.visible_rows().len(), 6);

        // Collapse ch1 -> hides 1.1 and 1.2 (2 nodes).
        assert_eq!(toc.toggle(ch1), Some(false));
        assert_eq!(toc.visible_rows().len(), 4);
        assert!(toc.visible_rows().iter().all(|r| r.id != s1_1));

        // Collapse all -> only 2 roots visible.
        toc.collapse_all();
        assert_eq!(toc.visible_rows().len(), 2);

        // Breadcrumbs work regardless of collapsed UI state.
        let crumbs_p0: Vec<String> = toc
            .breadcrumbs_for_page(0)
            .into_iter()
            .map(|b| b.title)
            .collect();
        assert_eq!(crumbs_p0, vec!["Chapter 1: Foundations"]);

        let crumbs_p2: Vec<String> = toc
            .breadcrumbs_for_page(2)
            .into_iter()
            .map(|b| b.title)
            .collect();
        assert_eq!(crumbs_p2, vec!["Chapter 1: Foundations", "1.1 Memory Model"]);

        let crumbs_p9: Vec<String> = toc
            .breadcrumbs_for_page(9)
            .into_iter()
            .map(|b| b.title)
            .collect();
        assert_eq!(
            crumbs_p9,
            vec![
                "Chapter 2: Graphics",
                "2.1 Rasterizer",
                "2.1.1 Tile Binning"
            ]
        );

        // Expand-to-page opens Chapter 2 -> 2.1 -> 2.1.1 while keeping Chapter 1 collapsed.
        assert!(toc.expand_to_page(9));
        assert!(!toc.get(ch1).unwrap().expanded);
        assert!(toc.get(ch2).unwrap().expanded);
        let visible_titles: Vec<String> = toc.visible_rows().into_iter().map(|r| r.title).collect();
        assert!(visible_titles.contains(&"2.1.1 Tile Binning".to_string()));
        assert!(!visible_titles.contains(&"1.1 Memory Model".to_string()));
    }

    #[test]
    fn toc_builds_from_flat_outline_entries() {
        let flat = vec![
            outline::Entry {
                depth: 0,
                title: "Part I".into(),
                page: Some(0),
            },
            outline::Entry {
                depth: 1,
                title: "Section A".into(),
                page: Some(2),
            },
            outline::Entry {
                depth: 2,
                title: "Subsection A.1".into(),
                page: Some(4),
            },
            outline::Entry {
                depth: 1,
                title: "Section B".into(),
                page: Some(7),
            },
            outline::Entry {
                depth: 0,
                title: "Part II".into(),
                page: Some(10),
            },
        ];
        let tree = TocTree::from_outline_entries(&flat);
        assert_eq!(tree.len(), 5);
        assert_eq!(tree.max_depth(), 3);
        let crumbs: Vec<String> = tree
            .breadcrumbs_for_page(5)
            .into_iter()
            .map(|b| b.title)
            .collect();
        assert_eq!(crumbs, vec!["Part I", "Section A", "Subsection A.1"]);
    }

    #[test]
    fn inverted_index_prefix_and_phrase_search_with_snippets_and_cursor() {
        let idx = DocumentSearchIndex::from_pages(&[
            "Vellum renders PDF documents cleanly on SexOS.",
            "Incremental annotation saves preserve original bytes without mutation.",
            "Fast inverted index supports prefix and phrase search across pages. Incremental updates append cleanly.",
        ]);
        assert_eq!(idx.page_count(), 3);
        assert!(idx.vocab_size() > 15);

        // Case-insensitive prefix match ("increm" matches "Incremental" on pages 1 and 2).
        let mut prefix_res = idx.search_prefix("INCREM", 12);
        assert_eq!(prefix_res.len(), 2);
        assert_eq!(prefix_res.hits()[0].page, 1);
        assert_eq!(prefix_res.hits()[0].matched_text, "Incremental");
        assert_eq!(prefix_res.hits()[1].page, 2);
        assert_eq!(prefix_res.hits()[1].matched_text, "Incremental");
        assert!(prefix_res.hits()[1].snippet.starts_with("..."));
        assert!(prefix_res.hits()[1].snippet.contains("Incremental"));

        // Cursor navigation and wrapping.
        assert_eq!(prefix_res.current_index(), Some(0));
        assert_eq!(prefix_res.current().unwrap().page, 1);
        assert_eq!(prefix_res.next_match().unwrap().page, 2);
        assert_eq!(prefix_res.next_match().unwrap().page, 1); // wraps forward
        assert_eq!(prefix_res.prev_match().unwrap().page, 2); // wraps backward
        assert_eq!(prefix_res.jump_to_page(2).unwrap().page, 2);
        assert_eq!(prefix_res.jump_to_page(99).unwrap().page, 1); // wraps when past end

        // Multi-word phrase search (case-insensitive, punctuation-aware).
        let phrase_res = idx.search_phrase("original bytes", 10);
        assert_eq!(phrase_res.len(), 1);
        let hit = &phrase_res.hits()[0];
        assert_eq!(hit.page, 1);
        assert_eq!(hit.matched_text, "original bytes");
        assert!(hit.snippet.contains("original bytes"));

        // Non-consecutive words do not match as a phrase.
        assert!(idx.search_phrase("Vellum SexOS", 10).is_empty());

        // Unified `search()` dispatches single-term -> prefix, multi-term -> phrase.
        assert_eq!(idx.search("clean", 8).len(), 2); // pages 0 and 2 ("cleanly")
        assert_eq!(idx.search("prefix and phrase", 8).len(), 1);
        assert!(idx.search("   ", 8).is_empty());
    }

    #[test]
    fn reindexing_page_replaces_stale_postings_and_handles_unicode() {
        let mut idx = DocumentSearchIndex::from_pages(&[
            "Café résumé naïve on page zero",
            "Second page has café too",
        ]);
        assert_eq!(idx.search_prefix("caf", 6).len(), 2);
        assert_eq!(idx.search_phrase("café résumé", 6).len(), 1);

        // Re-index page 0 with completely new text; old postings for page 0 must vanish.
        idx.index_page(0, "Updated heading on page zero");
        let res = idx.search_prefix("caf", 6);
        assert_eq!(res.len(), 1);
        assert_eq!(res.hits()[0].page, 1);
        assert!(idx.search_phrase("café résumé", 6).is_empty());
        assert_eq!(idx.search_phrase("updated heading", 6).len(), 1);
    }

    #[test]
    fn toc_loads_from_fixture_pdf_outline() {
        let pdf = hayro::hayro_syntax::Pdf::new(
            include_bytes!("../../../tests/fixtures/pdf/find10.pdf").to_vec(),
        )
        .expect("fixture parses");
        let entries = crate::outline::read(&pdf);
        let toc = TocTree::from_outline_entries(&entries);
        assert_eq!(toc.len(), 4);
        let crumbs: Vec<String> = toc
            .breadcrumbs_for_page(7)
            .into_iter()
            .map(|b| b.title)
            .collect();
        assert_eq!(crumbs, vec!["The island"]);
    }
}
