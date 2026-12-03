// SPDX-License-Identifier: GPL-3.0-only
//! Safari-grade Reader Mode article extractor (`#![no_std]` + `alloc`).
//!
//! Parses arbitrary HTML via [`sex_html::parse::parse`], strips navigation, chrome,
//! scripts, styles, hidden subtrees, and ad/sidebar boilerplate, scores candidate
//! content containers by text density, paragraph count, link density, and semantic
//! cues, and emits clean structured [`ReaderBlock`]s with an estimated reading time.

use alloc::string::String;
use alloc::vec::Vec;
use sex_html::dom::{Dom, Kind, NodeId};

/// Structured block inside an extracted reader article.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReaderBlock {
    /// Article title (emitted at most once at the start of `blocks`).
    Title(String),
    /// Section heading (`level` in `1..=6`).
    Heading { level: u8, text: String },
    /// Body paragraph.
    Paragraph(String),
    /// Block quotation.
    Quote(String),
    /// Preformatted code block (internal newlines and indentation preserved).
    Code(String),
    /// List item text.
    ListItem(String),
}

/// Clean reader-mode representation of an HTML article.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderArticle {
    /// Extracted article title.
    pub title: String,
    /// Optional author / byline if detected in metadata or article chrome.
    pub byline: Option<String>,
    /// Ordered structured content blocks.
    pub blocks: Vec<ReaderBlock>,
    /// Total word count across extracted content blocks (excluding duplicate title).
    pub word_count: usize,
    /// Estimated reading time in whole minutes (at ~225 words/minute, minimum 1).
    pub reading_time_min: u32,
}

/// Tags that never contain main article prose.
const STRIP_TAGS: &[&str] = &[
    "script", "style", "noscript", "nav", "header", "footer", "aside", "form", "button",
    "iframe", "svg", "template", "select", "input", "textarea", "canvas", "dialog",
];

/// Exact token hints (split on `-`, `_`, whitespace, etc.) that indicate ad/chrome noise.
const BAD_TOKENS: &[&str] = &[
    "ad",
    "ads",
    "adv",
    "advert",
    "advertisement",
    "adslot",
    "adbox",
    "banner",
    "sidebar",
    "sidenav",
    "nav",
    "navbar",
    "navigation",
    "menu",
    "footer",
    "footnote",
    "header",
    "masthead",
    "comment",
    "comments",
    "disqus",
    "share",
    "social",
    "promo",
    "sponsor",
    "sponsored",
    "related",
    "recommended",
    "cookie",
    "consent",
    "newsletter",
    "subscribe",
    "popup",
    "modal",
    "breadcrumb",
    "breadcrumbs",
    "widget",
    "outbrain",
    "taboola",
    "paywall",
    "toolbar",
];

/// Substring hints for multi-word boilerplate class/id names.
const BAD_SUBSTRINGS: &[&str] = &[
    "side-bar",
    "ad-slot",
    "ad-unit",
    "ad-container",
    "ad-banner",
    "cookie-banner",
    "social-share",
    "related-posts",
];

/// Positive semantic tokens that indicate main article content.
const GOOD_TOKENS: &[&str] = &[
    "article",
    "body",
    "content",
    "entry",
    "main",
    "page",
    "post",
    "prose",
    "story",
    "text",
    "blog",
    "markdown",
    "readable",
];

/// Minimum body words required to treat a document as a readable article.
const MIN_ARTICLE_WORDS: usize = 30;
/// Assumed reading speed in words per minute (Safari/standard reader baseline).
const WORDS_PER_MINUTE: usize = 225;

/// Extracts a clean structured [`ReaderArticle`] from raw `html`, or `None` if the
/// document does not contain a readable article (e.g. navigation-only, stub, or empty).
pub fn extract_reader_article(html: &str) -> Option<ReaderArticle> {
    if html.trim().is_empty() {
        return None;
    }
    let dom = sex_html::parse::parse(html);
    extract_reader_article_from_dom(&dom)
}

/// Extracts a [`ReaderArticle`] from an already-parsed [`sex_html::dom::Dom`].
pub fn extract_reader_article_from_dom(dom: &Dom) -> Option<ReaderArticle> {
    let all = dom.descendants(Dom::ROOT);
    if all.is_empty() {
        return None;
    }

    let mut scores: Vec<(NodeId, i64, usize)> = Vec::new(); // (node, score, paragraph_count)

    for &n in &all {
        let Some(tag) = dom.tag(n) else { continue };
        if !matches!(tag, "p" | "blockquote" | "pre" | "td" | "li") {
            continue;
        }
        if is_inside_boilerplate(dom, n) {
            continue;
        }
        let cleaned = normalize_whitespace(&dom.text_content(n));
        if cleaned.len() < 20 {
            continue;
        }
        let is_para = tag == "p";
        let commas = cleaned.bytes().filter(|&b| b == b',').count() as i64;
        let len_pts = ((cleaned.len() as i64) / 80).min(5);
        let base_pts = if is_para { 4 } else { 2 } + commas + len_pts;

        if let Some(p) = element_parent(dom, n) {
            add_score(dom, &mut scores, p, base_pts, usize::from(is_para));
            if let Some(g) = element_parent(dom, p) {
                add_score(dom, &mut scores, g, base_pts / 2, usize::from(is_para));
            }
        }
    }

    // Also seed semantic <article> / <main> containers directly in case prose is
    // structured with headings/quotes/code/lists rather than only <p> tags.
    for &n in &all {
        if matches!(dom.tag(n), Some("article" | "main")) && !is_inside_boilerplate(dom, n) {
            add_score(dom, &mut scores, n, 15, 0);
        }
    }

    if scores.is_empty() {
        return None;
    }

    // Adjust each candidate score by text density, paragraph count bonus, and link density penalty.
    for (node, score, para_count) in scores.iter_mut() {
        let (text_chars, link_chars, tag_count) = container_metrics(dom, *node);
        if text_chars < 60 {
            *score = i64::MIN / 4;
            continue;
        }

        // Text density: characters per element tag (capped to avoid runaway scores).
        let density = (text_chars / tag_count.max(1)).min(120) as i64;
        // Paragraph count bonus encourages multi-paragraph prose containers.
        let para_bonus = (*para_count as i64) * 6;
        let combined = *score + (density / 4) + para_bonus;

        // Link density penalty: scale score down proportionally to non-link ratio.
        let non_link = text_chars.saturating_sub(link_chars.min(text_chars)) as i64;
        let scaled = combined * non_link / (text_chars as i64);

        // Heavily penalize link farms (>60% links).
        *score = if link_chars * 10 > text_chars * 6 {
            scaled / 4
        } else {
            scaled
        };
    }

    let (best_node, best_score, _) = scores
        .iter()
        .copied()
        .max_by_key(|(_, s, _)| *s)?;

    if best_score < 8 {
        return None;
    }

    // Gather sibling containers that also score strongly (split-section articles).
    let mut parts = alloc::vec![best_node];
    if let Some(parent) = element_parent(dom, best_node) {
        if !matches!(dom.tag(best_node), Some("article" | "main" | "body")) {
            let threshold = (best_score / 4).max(12);
            for sib in dom.element_children(parent) {
                if sib == best_node || is_boilerplate(dom, sib) {
                    continue;
                }
                if scores
                    .iter()
                    .any(|&(m, s, _)| m == sib && s >= threshold)
                {
                    parts.push(sib);
                }
            }
            let order: Vec<NodeId> = dom.element_children(parent).collect();
            parts.sort_by_key(|n| order.iter().position(|m| m == n).unwrap_or(usize::MAX));
        }
    }

    let title = extract_title(dom, &all);
    let byline = extract_byline(dom, &all);

    let mut blocks = Vec::new();
    if !title.is_empty() {
        blocks.push(ReaderBlock::Title(title.clone()));
    }

    let mut body_words = 0usize;
    for part in parts {
        collect_blocks(dom, part, &title, &mut blocks, &mut body_words);
    }

    if body_words < MIN_ARTICLE_WORDS {
        return None;
    }

    let reading_time_min = ((body_words + WORDS_PER_MINUTE - 1) / WORDS_PER_MINUTE).max(1) as u32;

    Some(ReaderArticle {
        title,
        byline,
        blocks,
        word_count: body_words,
        reading_time_min,
    })
}

fn add_score(
    dom: &Dom,
    scores: &mut Vec<(NodeId, i64, usize)>,
    node: NodeId,
    pts: i64,
    paras: usize,
) {
    if let Some(entry) = scores.iter_mut().find(|(id, _, _)| *id == node) {
        entry.1 += pts;
        entry.2 += paras;
    } else {
        scores.push((node, pts + semantic_weight(dom, node), paras));
    }
}

fn element_parent(dom: &Dom, n: NodeId) -> Option<NodeId> {
    dom.nodes[n]
        .parent
        .filter(|&p| matches!(dom.nodes[p].kind, Kind::Element { .. }))
}

fn class_and_id_lower(dom: &Dom, n: NodeId) -> String {
    let mut s = String::new();
    if let Some(c) = dom.attr(n, "class") {
        s.push_str(c);
    }
    if let Some(id) = dom.attr(n, "id") {
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(id);
    }
    s.to_ascii_lowercase()
}

fn split_tokens(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
}

fn has_bad_hint(lower: &str) -> bool {
    if BAD_SUBSTRINGS.iter().any(|sub| lower.contains(sub)) {
        return true;
    }
    split_tokens(lower).any(|tok| BAD_TOKENS.contains(&tok))
}

fn has_good_hint(lower: &str) -> bool {
    split_tokens(lower).any(|tok| GOOD_TOKENS.contains(&tok))
}

fn semantic_weight(dom: &Dom, n: NodeId) -> i64 {
    let mut w = match dom.tag(n) {
        Some("article") => 35,
        Some("main") => 30,
        Some("section") => 10,
        Some("div") => 5,
        Some("ul") | Some("ol") | Some("table") => -5,
        _ => 0,
    };
    let lower = class_and_id_lower(dom, n);
    if !lower.is_empty() {
        if has_good_hint(&lower) {
            w += 25;
        }
        if has_bad_hint(&lower) {
            w -= 30;
        }
    }
    w
}

fn is_hidden_style(style: &str) -> bool {
    let compact: String = style
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .map(|b| b.to_ascii_lowercase() as char)
        .collect();
    compact.contains("display:none") || compact.contains("visibility:hidden")
}

fn is_boilerplate(dom: &Dom, n: NodeId) -> bool {
    let Some(tag) = dom.tag(n) else {
        return false;
    };
    if STRIP_TAGS.contains(&tag) {
        return true;
    }
    if dom.attr(n, "hidden").is_some() || dom.attr(n, "aria-hidden") == Some("true") {
        return true;
    }
    if let Some(role) = dom.attr(n, "role") {
        let r = role.to_ascii_lowercase();
        if matches!(
            r.as_str(),
            "navigation" | "banner" | "contentinfo" | "complementary" | "search" | "dialog"
        ) {
            return true;
        }
    }
    if let Some(style) = dom.attr(n, "style") {
        if is_hidden_style(style) {
            return true;
        }
    }
    if matches!(tag, "html" | "body" | "article" | "main") {
        return false;
    }
    let lower = class_and_id_lower(dom, n);
    !lower.is_empty() && has_bad_hint(&lower) && !has_good_hint(&lower)
}

fn is_inside_boilerplate(dom: &Dom, mut n: NodeId) -> bool {
    loop {
        if is_boilerplate(dom, n) {
            return true;
        }
        match element_parent(dom, n) {
            Some(p) => n = p,
            None => return false,
        }
    }
}

/// Computes `(non_boilerplate_text_chars, link_text_chars, element_tag_count)` under `root`.
fn container_metrics(dom: &Dom, root: NodeId) -> (usize, usize, usize) {
    let mut text_chars = 0usize;
    let mut link_chars = 0usize;
    let mut tag_count = 0usize;
    walk_metrics(dom, root, false, &mut text_chars, &mut link_chars, &mut tag_count);
    (text_chars, link_chars, tag_count)
}

fn walk_metrics(
    dom: &Dom,
    n: NodeId,
    in_link: bool,
    text_chars: &mut usize,
    link_chars: &mut usize,
    tag_count: &mut usize,
) {
    match &dom.nodes[n].kind {
        Kind::Element { tag, .. } => {
            if is_boilerplate(dom, n) {
                return;
            }
            *tag_count += 1;
            let now_link = in_link || tag == "a";
            for &c in &dom.nodes[n].children {
                walk_metrics(dom, c, now_link, text_chars, link_chars, tag_count);
            }
        }
        Kind::Text(t) => {
            let len = normalize_whitespace(t).len();
            *text_chars += len;
            if in_link {
                *link_chars += len;
            }
        }
        Kind::Document => {
            for &c in &dom.nodes[n].children {
                walk_metrics(dom, c, in_link, text_chars, link_chars, tag_count);
            }
        }
    }
}

fn extract_title(dom: &Dom, all: &[NodeId]) -> String {
    // Prefer an <h1> outside boilerplate, then <meta property="og:title">, then <title>.
    if let Some(h1) = all
        .iter()
        .copied()
        .find(|&n| dom.tag(n) == Some("h1") && !is_inside_boilerplate(dom, n))
    {
        let t = normalize_whitespace(&visible_text(dom, h1));
        if !t.is_empty() {
            return t;
        }
    }
    for &n in all {
        if dom.tag(n) == Some("meta") {
            let is_og = dom
                .attr(n, "property")
                .map(|v| v.eq_ignore_ascii_case("og:title"))
                .unwrap_or(false);
            if is_og {
                if let Some(c) = dom.attr(n, "content") {
                    let t = normalize_whitespace(c);
                    if !t.is_empty() {
                        return t;
                    }
                }
            }
        }
    }
    if let Some(title_node) = all.iter().copied().find(|&n| dom.tag(n) == Some("title")) {
        let t = normalize_whitespace(&dom.text_content(title_node));
        if !t.is_empty() {
            return t;
        }
    }
    String::new()
}

fn extract_byline(dom: &Dom, all: &[NodeId]) -> Option<String> {
    for &n in all {
        if dom.tag(n) == Some("meta") {
            let is_author = dom
                .attr(n, "name")
                .map(|v| v.eq_ignore_ascii_case("author"))
                .unwrap_or(false);
            if is_author {
                if let Some(c) = dom.attr(n, "content") {
                    let t = normalize_whitespace(c);
                    if !t.is_empty() {
                        return Some(t);
                    }
                }
            }
        }
    }
    for &n in all {
        if dom.tag(n).is_none() || is_inside_boilerplate(dom, n) {
            continue;
        }
        let lower = class_and_id_lower(dom, n);
        if split_tokens(&lower).any(|t| matches!(t, "byline" | "author")) {
            let t = normalize_whitespace(&visible_text(dom, n));
            if !t.is_empty() && t.len() <= 120 {
                return Some(t);
            }
        }
    }
    None
}

fn collect_blocks(
    dom: &Dom,
    n: NodeId,
    article_title: &str,
    blocks: &mut Vec<ReaderBlock>,
    words: &mut usize,
) {
    match &dom.nodes[n].kind {
        Kind::Element { tag, .. } => {
            if is_boilerplate(dom, n) {
                return;
            }
            match tag.as_str() {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let text = normalize_whitespace(&visible_text(dom, n));
                    if text.is_empty() {
                        return;
                    }
                    // Avoid duplicating the article's main Title block.
                    if tag == "h1" && text == article_title {
                        return;
                    }
                    let level = tag.as_bytes()[1].saturating_sub(b'0').clamp(1, 6);
                    *words += count_words(&text);
                    blocks.push(ReaderBlock::Heading { level, text });
                }
                "p" => {
                    let text = normalize_whitespace(&visible_text(dom, n));
                    if !text.is_empty() {
                        *words += count_words(&text);
                        blocks.push(ReaderBlock::Paragraph(text));
                    }
                }
                "blockquote" => {
                    let text = normalize_whitespace(&visible_text(dom, n));
                    if !text.is_empty() {
                        *words += count_words(&text);
                        blocks.push(ReaderBlock::Quote(text));
                    }
                }
                "pre" => {
                    let code = normalize_code(&raw_visible_text(dom, n));
                    if !code.is_empty() {
                        *words += count_words(&code);
                        blocks.push(ReaderBlock::Code(code));
                    }
                }
                "li" => {
                    let text = normalize_whitespace(&visible_text(dom, n));
                    if !text.is_empty() {
                        *words += count_words(&text);
                        blocks.push(ReaderBlock::ListItem(text));
                    }
                }
                _ => {
                    for &c in &dom.nodes[n].children {
                        collect_blocks(dom, c, article_title, blocks, words);
                    }
                }
            }
        }
        Kind::Text(t) => {
            let text = normalize_whitespace(t);
            if text.len() >= 25 {
                *words += count_words(&text);
                blocks.push(ReaderBlock::Paragraph(text));
            }
        }
        Kind::Document => {
            for &c in &dom.nodes[n].children {
                collect_blocks(dom, c, article_title, blocks, words);
            }
        }
    }
}

/// Collects text from non-boilerplate descendants of `n`.
fn visible_text(dom: &Dom, n: NodeId) -> String {
    let mut out = String::new();
    collect_visible_text(dom, n, &mut out);
    out
}

fn collect_visible_text(dom: &Dom, n: NodeId, out: &mut String) {
    match &dom.nodes[n].kind {
        Kind::Element { tag, .. } => {
            if is_boilerplate(dom, n) {
                return;
            }
            if tag == "br" {
                out.push(' ');
                return;
            }
            for &c in &dom.nodes[n].children {
                collect_visible_text(dom, c, out);
            }
        }
        Kind::Text(t) => out.push_str(t),
        Kind::Document => {
            for &c in &dom.nodes[n].children {
                collect_visible_text(dom, c, out);
            }
        }
    }
}

/// Collects raw text (preserving newlines/spaces for `<pre>` code blocks) skipping boilerplate.
fn raw_visible_text(dom: &Dom, n: NodeId) -> String {
    let mut out = String::new();
    collect_raw_text(dom, n, &mut out);
    out
}

fn collect_raw_text(dom: &Dom, n: NodeId, out: &mut String) {
    match &dom.nodes[n].kind {
        Kind::Element { tag, .. } => {
            if is_boilerplate(dom, n) {
                return;
            }
            if tag == "br" {
                out.push('\n');
                return;
            }
            for &c in &dom.nodes[n].children {
                collect_raw_text(dom, c, out);
            }
        }
        Kind::Text(t) => out.push_str(t),
        Kind::Document => {
            for &c in &dom.nodes[n].children {
                collect_raw_text(dom, c, out);
            }
        }
    }
}

fn normalize_whitespace(text: &str) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn normalize_code(text: &str) -> String {
    let trimmed = text.trim_matches(|c| c == '\n' || c == '\r');
    trimmed.replace("\r\n", "\n")
}

fn count_words(text: &str) -> usize {
    text.split_whitespace().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_structured_article_and_strips_boilerplate() {
        let html = r#"<!doctype html>
        <html>
          <head>
            <title>Fallback Title</title>
            <meta name="author" content="Ada Lovelace">
            <style>body { color: black; }</style>
            <script>console.log("tracking beacon");</script>
          </head>
          <body>
            <header>
              <nav><a href="/">Home</a> <a href="/news">News</a> <a href="/about">About</a></nav>
            </header>
            <div class="top-ad-banner">Buy our widgets now! Special limited time offer!</div>
            <main>
              <article class="post-content">
                <h1>Designing Zero-Copy Kernel IPC</h1>
                <p>Inter-process communication defines the latency floor of a microkernel operating system. When every service runs in its own address space, message passing must remain fast and predictable.</p>
                <h2>Ring Buffer Layout</h2>
                <p>A single-producer, single-consumer ring buffer avoids lock contention completely. Cache-line padding between head and tail indices prevents false sharing across cores.</p>
                <blockquote>Simplicity is prerequisite for reliability in systems engineering.</blockquote>
                <pre><code>let head = ring.head.load(Ordering::Acquire);
let tail = ring.tail.load(Ordering::Relaxed);</code></pre>
                <ul>
                  <li>Bounded memory footprint with static capacity</li>
                  <li>Deterministic wake-up latency under load</li>
                </ul>
                <div class="ad-slot">Sponsored: Cloud hosting deals</div>
                <div style="display: none">Hidden SEO spam text that must never appear</div>
              </article>
            </main>
            <aside class="sidebar">
              <p>Related stories and newsletter signup links here.</p>
            </aside>
            <footer>Copyright 2026 Example Corp</footer>
          </body>
        </html>"#;

        let article = extract_reader_article(html).expect("should extract article");
        assert_eq!(article.title, "Designing Zero-Copy Kernel IPC");
        assert_eq!(article.byline.as_deref(), Some("Ada Lovelace"));
        assert!(article.reading_time_min >= 1);
        assert!(article.word_count >= 50);

        assert_eq!(
            article.blocks[0],
            ReaderBlock::Title(String::from("Designing Zero-Copy Kernel IPC"))
        );
        assert!(article.blocks.iter().any(|b| matches!(
            b,
            ReaderBlock::Heading { level: 2, text } if text == "Ring Buffer Layout"
        )));
        assert!(article.blocks.iter().any(|b| matches!(
            b,
            ReaderBlock::Paragraph(p) if p.contains("Inter-process communication")
        )));
        assert!(article.blocks.iter().any(|b| matches!(
            b,
            ReaderBlock::Quote(q) if q.contains("Simplicity is prerequisite")
        )));
        assert!(article.blocks.iter().any(|b| matches!(
            b,
            ReaderBlock::Code(c) if c.contains('\n') && c.contains("Ordering::Acquire")
        )));
        assert_eq!(
            article
                .blocks
                .iter()
                .filter(|b| matches!(b, ReaderBlock::ListItem(_)))
                .count(),
            2
        );

        // Ensure stripped boilerplate never leaked into any block.
        for block in &article.blocks {
            let text = match block {
                ReaderBlock::Title(s)
                | ReaderBlock::Heading { text: s, .. }
                | ReaderBlock::Paragraph(s)
                | ReaderBlock::Quote(s)
                | ReaderBlock::Code(s)
                | ReaderBlock::ListItem(s) => s.as_str(),
            };
            assert!(!text.contains("tracking beacon"));
            assert!(!text.contains("Buy our widgets"));
            assert!(!text.contains("Sponsored: Cloud"));
            assert!(!text.contains("Hidden SEO spam"));
            assert!(!text.contains("Copyright 2026"));
        }
    }

    #[test]
    fn token_boundary_ad_matching_preserves_legitimate_classes() {
        let html = r#"<!doctype html>
        <html>
          <body>
            <div class="article-lead reading-thread">
              <h1>Understanding Shadow DOM</h1>
              <p>Shadow trees encapsulate markup and styles so components do not leak selectors across boundaries. This keeps large web applications maintainable and modular over time.</p>
              <p>Browser engines resolve style rules inside each shadow scope independently, while still allowing inherited properties like font family and text color to flow cleanly downward.</p>
              <div id="ads_wrapper">Click here for 99% off!</div>
              <div class="promo-box">Subscribe to our daily digest!</div>
            </div>
          </body>
        </html>"#;

        let article = extract_reader_article(html).expect("should keep article-lead/reading-thread");
        assert_eq!(article.title, "Understanding Shadow DOM");
        assert!(article.blocks.iter().any(|b| matches!(
            b,
            ReaderBlock::Paragraph(p) if p.contains("Shadow trees encapsulate")
        )));
        assert!(!article.blocks.iter().any(|b| matches!(
            b,
            ReaderBlock::Paragraph(p) if p.contains("99% off") || p.contains("daily digest")
        )));
    }

    #[test]
    fn rejects_nav_only_link_farm_and_empty_pages() {
        assert!(extract_reader_article("").is_none());
        assert!(extract_reader_article("   \n\t  ").is_none());

        let nav_only = r#"<!doctype html>
        <html><body>
          <nav>
            <a href="/1">First link with many words in navigation bar</a>
            <a href="/2">Second link with many words in navigation bar</a>
          </nav>
          <div class="links">
            <p><a href="/a">Story one headline that is entirely a link</a></p>
            <p><a href="/b">Story two headline that is entirely a link</a></p>
            <p><a href="/c">Story three headline that is entirely a link</a></p>
          </div>
        </body></html>"#;
        assert!(extract_reader_article(nav_only).is_none());
    }

    #[test]
    fn picks_denser_multi_paragraph_container_over_short_blurb() {
        let html = r#"<!doctype html>
        <html><body>
          <div class="card">
            <p>Short teaser text with just a couple of words.</p>
          </div>
          <div class="story">
            <h1>Why Integer Layout Matters</h1>
            <p>Integer pixel coordinates eliminate subpixel jitter when scrolling long technical documents. Every glyph baseline snaps predictably to the display grid, keeping crisp stems at standard DPI.</p>
            <p>Furthermore, integer arithmetic requires no floating-point state save across kernel boundaries, which simplifies deterministic testing and guarantees identical frames on every CPU architecture.</p>
            <p>Combining cached text widths with dirty-rectangle culling allows smooth sixty-frames-per-second scrolling even on modest embedded hardware without a dedicated GPU.</p>
          </div>
        </body></html>"#;

        let article = extract_reader_article(html).expect("should select dense story container");
        assert_eq!(article.title, "Why Integer Layout Matters");
        assert_eq!(
            article
                .blocks
                .iter()
                .filter(|b| matches!(b, ReaderBlock::Paragraph(_)))
                .count(),
            3
        );
        assert!(!article.blocks.iter().any(|b| matches!(
            b,
            ReaderBlock::Paragraph(p) if p.contains("Short teaser")
        )));
    }
}
