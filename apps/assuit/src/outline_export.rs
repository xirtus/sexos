// SPDX-License-Identifier: GPL-3.0-only
//! Document outline (TOC), live document statistics, and clean CommonMark Markdown export.
//!
//! Operates directly on WordCraft's [`Document`] so both the SexOS UI and host unit tests
//! can extract hierarchical heading trees, jump targets, reading-time metrics, and
//! CommonMark-compliant Markdown without touching platform APIs.
#![allow(dead_code)]

use std::collections::HashMap;
use wordcraft_engine::doc::para::{OBJ, Paragraph};
use wordcraft_engine::doc::resolve::{ResolvedChar, ResolvedPara};
use wordcraft_engine::doc::section::NumFormat;
use wordcraft_engine::doc::{Block, Document};

/// Average adult reading speed in words per minute used for reading-time estimates.
pub const WORDS_PER_MINUTE: usize = 200;

/// Jump target identifying a heading's location inside the document body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JumpTarget {
    /// Zero-based block index of the heading paragraph in `Document::body`.
    pub paragraph_index: usize,
    /// Unique CommonMark/GitHub-style anchor slug (e.g. `"getting-started"`).
    pub slug: String,
    /// Heading level (`1..=6`).
    pub level: u8,
}

/// A node in the hierarchical document outline (H1..H6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineNode {
    /// Heading level (`1..=6`).
    pub level: u8,
    /// Plain text title of the heading.
    pub title: String,
    /// Zero-based block index of the heading paragraph in `Document::body`.
    pub paragraph_index: usize,
    /// Jump target for navigating to this heading or linking in a TOC.
    pub target: JumpTarget,
    /// Nested sub-headings under this heading.
    pub children: Vec<OutlineNode>,
}

/// Live document statistics for status bar / inspector display.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DocumentStats {
    /// Total whitespace-separated words across the document body.
    pub words: usize,
    /// Total Unicode scalar values across all body paragraphs.
    pub chars: usize,
    /// Total non-whitespace Unicode scalar values across all body paragraphs.
    pub chars_no_spaces: usize,
    /// Number of non-empty paragraphs in the document body.
    pub paragraphs: usize,
    /// Number of headings (H1..H6) in the document body.
    pub headings: usize,
    /// Estimated reading time in seconds (at [`WORDS_PER_MINUTE`]).
    pub reading_time_secs: usize,
    /// Estimated reading time rounded up to whole minutes (`0` for an empty document).
    pub reading_time_minutes: usize,
}

/// Extracts a hierarchical H1..H6 heading outline tree from `doc`.
pub fn extract_outline(doc: &Document) -> Vec<OutlineNode> {
    let mut flat: Vec<OutlineNode> = Vec::new();
    let mut slug_counts: HashMap<String, usize> = HashMap::new();

    for (idx, block) in doc.body.iter().enumerate() {
        let Some(para) = block.as_para() else {
            continue;
        };
        let resolved = doc.styles.resolve_para(&para.props);
        let Some(level) = heading_level(&resolved) else {
            continue;
        };
        let title = para.plain_text().trim().to_string();
        if title.is_empty() {
            continue;
        }
        let base_slug = slugify(&title);
        let count = slug_counts.entry(base_slug.clone()).or_insert(0);
        *count += 1;
        let slug = if *count == 1 {
            base_slug
        } else {
            format!("{base_slug}-{}", *count)
        };
        let target = JumpTarget {
            paragraph_index: idx,
            slug,
            level,
        };
        flat.push(OutlineNode {
            level,
            title,
            paragraph_index: idx,
            target,
            children: Vec::new(),
        });
    }

    build_outline_tree(flat)
}

/// Flattens an outline tree in pre-order for linear TOC rendering or keyboard navigation.
pub fn flatten_outline(nodes: &[OutlineNode]) -> Vec<&OutlineNode> {
    fn walk<'a>(nodes: &'a [OutlineNode], out: &mut Vec<&'a OutlineNode>) {
        for node in nodes {
            out.push(node);
            walk(&node.children, out);
        }
    }
    let mut out = Vec::new();
    walk(nodes, &mut out);
    out
}

/// Renders an outline tree as a CommonMark Markdown table of contents.
pub fn render_toc_markdown(nodes: &[OutlineNode]) -> String {
    fn walk(nodes: &[OutlineNode], depth: usize, out: &mut String) {
        for node in nodes {
            for _ in 0..depth {
                out.push_str("  ");
            }
            out.push_str("- [");
            out.push_str(&escape_md_label(&node.title));
            out.push_str("](#");
            out.push_str(&node.target.slug);
            out.push_str(")\n");
            walk(&node.children, depth + 1, out);
        }
    }
    let mut out = String::new();
    walk(nodes, 0, &mut out);
    out
}

/// Computes live document statistics (words, chars, paragraphs, headings, reading time).
pub fn document_stats(doc: &Document) -> DocumentStats {
    let mut words = 0usize;
    let mut chars = 0usize;
    let mut chars_no_spaces = 0usize;
    let mut paragraphs = 0usize;
    let mut headings = 0usize;

    for block in &doc.body {
        match block.as_ref() {
            Block::Para(para) => {
                let text = para.plain_text();
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    paragraphs += 1;
                    words += trimmed.split_whitespace().count();
                    chars += text.chars().count();
                    chars_no_spaces += text.chars().filter(|c| !c.is_whitespace()).count();
                }
                let resolved = doc.styles.resolve_para(&para.props);
                if heading_level(&resolved).is_some() && !trimmed.is_empty() {
                    headings += 1;
                }
            }
            Block::Table(table) => {
                for row in &table.rows {
                    for cell in &row.cells {
                        for cell_block in &cell.blocks {
                            if let Some(para) = cell_block.as_para() {
                                let text = para.plain_text();
                                let trimmed = text.trim();
                                if !trimmed.is_empty() {
                                    paragraphs += 1;
                                    words += trimmed.split_whitespace().count();
                                    chars += text.chars().count();
                                    chars_no_spaces +=
                                        text.chars().filter(|c| !c.is_whitespace()).count();
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let reading_time_secs = if words == 0 {
        0
    } else {
        (words * 60).div_ceil(WORDS_PER_MINUTE)
    };
    let reading_time_minutes = if words == 0 {
        0
    } else {
        words.div_ceil(WORDS_PER_MINUTE)
    };

    DocumentStats {
        words,
        chars,
        chars_no_spaces,
        paragraphs,
        headings,
        reading_time_secs,
        reading_time_minutes,
    }
}

/// Exports `doc` to clean CommonMark Markdown, preserving headings (H1..H6), bold/italic,
/// inline code, ordered & unordered lists, block quotes, fenced code blocks, and tables.
pub fn export_markdown(doc: &Document) -> String {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum BlockKind {
        None,
        Heading,
        Paragraph,
        List,
        Quote,
        Code,
        Table,
    }

    let mut out = String::new();
    let mut prev = BlockKind::None;
    let mut in_code_fence = false;
    let mut ordered_counters: Vec<usize> = Vec::new();

    for block in &doc.body {
        match block.as_ref() {
            Block::Para(para) => {
                let resolved = doc.styles.resolve_para(&para.props);
                let plain = para.plain_text();

                if is_code_block(doc, para, &resolved) {
                    if !in_code_fence {
                        if prev != BlockKind::None {
                            out.push('\n');
                        }
                        out.push_str("```\n");
                        in_code_fence = true;
                        ordered_counters.clear();
                    }
                    out.push_str(&plain);
                    out.push('\n');
                    prev = BlockKind::Code;
                    continue;
                }

                if in_code_fence {
                    out.push_str("```\n");
                    in_code_fence = false;
                }

                if plain.trim().is_empty() {
                    ordered_counters.clear();
                    continue;
                }

                if let Some(level) = heading_level(&resolved) {
                    ordered_counters.clear();
                    if prev != BlockKind::None {
                        out.push('\n');
                    }
                    for _ in 0..level {
                        out.push('#');
                    }
                    out.push(' ');
                    out.push_str(format_inline(doc, para).trim());
                    out.push('\n');
                    prev = BlockKind::Heading;
                    continue;
                }

                if is_quote_para(&resolved) {
                    ordered_counters.clear();
                    if prev != BlockKind::None && prev != BlockKind::Quote {
                        out.push('\n');
                    }
                    let formatted = format_inline(doc, para);
                    for line in formatted.split('\n') {
                        out.push_str("> ");
                        out.push_str(line.trim());
                        out.push('\n');
                    }
                    prev = BlockKind::Quote;
                    continue;
                }

                if let Some((ordered, depth)) = list_info(doc, &resolved) {
                    if prev != BlockKind::None && prev != BlockKind::List {
                        out.push('\n');
                        ordered_counters.clear();
                    }
                    let indent = if ordered { depth * 3 } else { depth * 2 };
                    for _ in 0..indent {
                        out.push(' ');
                    }
                    if ordered {
                        if ordered_counters.len() <= depth {
                            ordered_counters.resize(depth + 1, 0);
                        } else {
                            ordered_counters.truncate(depth + 1);
                        }
                        ordered_counters[depth] += 1;
                        let n = ordered_counters[depth];
                        out.push_str(&format!("{n}. "));
                    } else {
                        ordered_counters.truncate(depth);
                        out.push_str("- ");
                    }
                    out.push_str(format_inline(doc, para).trim());
                    out.push('\n');
                    prev = BlockKind::List;
                    continue;
                }

                ordered_counters.clear();
                if prev != BlockKind::None {
                    out.push('\n');
                }
                out.push_str(format_inline(doc, para).trim());
                out.push('\n');
                prev = BlockKind::Paragraph;
            }
            Block::Table(table) => {
                if in_code_fence {
                    out.push_str("```\n");
                    in_code_fence = false;
                }
                ordered_counters.clear();
                if table.rows.is_empty() {
                    continue;
                }
                if prev != BlockKind::None {
                    out.push('\n');
                }
                let cols = table
                    .rows
                    .iter()
                    .map(|r| r.cells.len())
                    .max()
                    .unwrap_or(0);
                if cols == 0 {
                    continue;
                }
                for (row_idx, row) in table.rows.iter().enumerate() {
                    out.push('|');
                    for col_idx in 0..cols {
                        out.push(' ');
                        if let Some(cell) = row.cells.get(col_idx) {
                            let cell_text: Vec<String> = cell
                                .blocks
                                .iter()
                                .filter_map(|b| b.as_para())
                                .map(|p| format_inline(doc, p).trim().replace('|', "\\|"))
                                .filter(|s| !s.is_empty())
                                .collect();
                            out.push_str(&cell_text.join("<br>"));
                        }
                        out.push_str(" |");
                    }
                    out.push('\n');
                    if row_idx == 0 {
                        out.push('|');
                        for _ in 0..cols {
                            out.push_str(" --- |");
                        }
                        out.push('\n');
                    }
                }
                prev = BlockKind::Table;
            }
        }
    }

    if in_code_fence {
        out.push_str("```\n");
    }

    out
}

/// Builds a hierarchical tree from a flat list of headings in document order.
fn build_outline_tree(flat: Vec<OutlineNode>) -> Vec<OutlineNode> {
    let mut roots: Vec<OutlineNode> = Vec::new();
    let mut stack: Vec<OutlineNode> = Vec::new();

    for node in flat {
        while let Some(top) = stack.last() {
            if top.level < node.level {
                break;
            }
            let finished = stack.pop().unwrap();
            if let Some(parent) = stack.last_mut() {
                parent.children.push(finished);
            } else {
                roots.push(finished);
            }
        }
        stack.push(node);
    }

    while let Some(finished) = stack.pop() {
        if let Some(parent) = stack.last_mut() {
            parent.children.push(finished);
        } else {
            roots.push(finished);
        }
    }

    roots
}

/// Resolves a paragraph's heading level (`1..=6`), if it is a heading.
fn heading_level(resolved: &ResolvedPara) -> Option<u8> {
    if let Some(lvl) = resolved.outline_level {
        if lvl < 6 {
            return Some(lvl + 1);
        }
    }
    let style_lower = resolved.style.to_ascii_lowercase();
    let trimmed = style_lower.trim();
    if let Some(rest) = trimmed
        .strip_prefix("heading")
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        if let Ok(n) = rest.parse::<u8>() {
            if (1..=6).contains(&n) {
                return Some(n);
            }
        }
    }
    None
}

fn is_quote_para(resolved: &ResolvedPara) -> bool {
    let s = resolved.style.to_ascii_lowercase();
    s.contains("quote") || s == "blocktext" || s == "block text"
}

fn is_monospace_font(font: &str) -> bool {
    let f = font.to_ascii_lowercase();
    f.contains("mono")
        || f.contains("courier")
        || f.contains("consolas")
        || f.contains("menlo")
        || f.contains("monaco")
        || f.contains("fira code")
        || f.contains("source code")
        || f.contains("inconsolata")
}

fn is_code_block(doc: &Document, para: &Paragraph, resolved: &ResolvedPara) -> bool {
    let s = resolved.style.to_ascii_lowercase();
    if s.contains("code") || s.contains("verbatim") || s.contains("preformatted") {
        return true;
    }
    if para.runs.is_empty() || para.plain_text().trim().is_empty() {
        return false;
    }
    let style_id = para.props.style.as_deref();
    para.runs.iter().all(|run| {
        let rc = doc.styles.resolve_char(style_id, &run.props);
        is_monospace_font(&rc.font)
    })
}

/// Returns `Some((is_ordered, nesting_depth))` if the paragraph is a list item.
fn list_info(doc: &Document, resolved: &ResolvedPara) -> Option<(bool, usize)> {
    if let Some(num_ref) = resolved.numbering {
        let depth = num_ref.level as usize;
        let ordered = doc
            .numbering
            .level(num_ref.num, num_ref.level)
            .map(|lvl| !matches!(lvl.format, NumFormat::Bullet | NumFormat::None))
            .unwrap_or(false);
        return Some((ordered, depth));
    }
    let s = resolved.style.to_ascii_lowercase();
    if s.contains("listbullet") || s.contains("list bullet") {
        return Some((false, 0));
    }
    if s.contains("listnumber") || s.contains("list number") {
        return Some((true, 0));
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct InlineStyle {
    bold: bool,
    italic: bool,
    code: bool,
}

impl InlineStyle {
    fn from_run(
        rc: &ResolvedChar,
        base: &ResolvedChar,
        direct: &wordcraft_engine::doc::props::CharProps,
    ) -> Self {
        Self {
            bold: rc.bold && (!base.bold || direct.bold == Some(true)),
            italic: rc.italic && (!base.italic || direct.italic == Some(true)),
            code: is_monospace_font(&rc.font)
                && (!is_monospace_font(&base.font) || direct.font.is_some()),
        }
    }
}

/// Formats a paragraph's inline runs into CommonMark Markdown, merging adjacent runs with
/// identical emphasis and keeping leading/trailing whitespace outside emphasis delimiters.
fn format_inline(doc: &Document, para: &Paragraph) -> String {
    if para.runs.is_empty() {
        return para.plain_text();
    }

    let style_id = para.props.style.as_deref();
    let base_char = doc
        .styles
        .resolve_char(style_id, &wordcraft_engine::doc::props::CharProps::default());
    let mut segments: Vec<(InlineStyle, String)> = Vec::new();
    let mut byte_pos = 0usize;
    let mut obj_idx = 0usize;

    for run in &para.runs {
        let end = (byte_pos + run.len).min(para.text.len());
        if byte_pos >= end || !para.text.is_char_boundary(byte_pos) || !para.text.is_char_boundary(end)
        {
            byte_pos = end;
            continue;
        }
        let slice = &para.text[byte_pos..end];
        byte_pos = end;

        let mut text = String::with_capacity(slice.len());
        for c in slice.chars() {
            if c == OBJ {
                if let Some(o) = para.objects.get(obj_idx) {
                    text.push_str(o.plain_text());
                }
                obj_idx += 1;
            } else {
                text.push(c);
            }
        }
        if text.is_empty() {
            continue;
        }

        let rc = doc.styles.resolve_char(style_id, &run.props);
        let style = InlineStyle::from_run(&rc, &base_char, &run.props);
        if let Some((prev_style, prev_text)) = segments.last_mut() {
            if *prev_style == style {
                prev_text.push_str(&text);
                continue;
            }
        }
        segments.push((style, text));
    }

    let mut out = String::new();
    for (style, text) in segments {
        if style.code {
            emit_code_span(&text, &mut out);
        } else if style.bold || style.italic {
            let lead_len = text.len() - text.trim_start().len();
            let trimmed_start = &text[lead_len..];
            let core = trimmed_start.trim_end();
            let trail_len = trimmed_start.len() - core.len();
            let lead = &text[..lead_len];
            let trail = &trimmed_start[core.len()..core.len() + trail_len];

            out.push_str(lead);
            if !core.is_empty() {
                let delim = match (style.bold, style.italic) {
                    (true, true) => "***",
                    (true, false) => "**",
                    (false, true) => "*",
                    (false, false) => "",
                };
                out.push_str(delim);
                out.push_str(core);
                out.push_str(delim);
            }
            out.push_str(trail);
        } else {
            out.push_str(&text);
        }
    }
    out
}

fn emit_code_span(text: &str, out: &mut String) {
    let max_ticks = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence_len = max_ticks + 1;
    for _ in 0..fence_len {
        out.push('`');
    }
    let needs_pad = text.starts_with('`') || text.ends_with('`');
    if needs_pad {
        out.push(' ');
    }
    out.push_str(text);
    if needs_pad {
        out.push(' ');
    }
    for _ in 0..fence_len {
        out.push('`');
    }
}

fn escape_md_label(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
}

fn slugify(title: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
            last_dash = false;
        } else if (c.is_whitespace() || c == '-' || c == '_') && !slug.is_empty() && !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "section".to_string()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wordcraft_engine::doc::numbering::{AbstractNum, Level, Num, Numbering};
    use wordcraft_engine::doc::para::Run;
    use wordcraft_engine::doc::props::{CharProps, NumRef};

    fn para_with_runs(style: Option<&str>, runs: &[(&str, CharProps)]) -> Arc<Block> {
        let mut p = Paragraph::new();
        if let Some(s) = style {
            p.props.style = Some(s.to_string());
        }
        for (text, props) in runs {
            p.text.push_str(text);
            p.runs.push(Run {
                len: text.len(),
                props: props.clone(),
            });
        }
        Arc::new(Block::Para(p))
    }

    fn plain_para(style: Option<&str>, text: &str) -> Arc<Block> {
        para_with_runs(style, &[(text, CharProps::default())])
    }

    fn list_para(num: u32, level: u8, text: &str) -> Arc<Block> {
        let mut p = Paragraph::with_text(text, CharProps::default());
        p.props.numbering = Some(NumRef { num, level });
        Arc::new(Block::Para(p))
    }

    fn doc_with_numbering(blocks: Vec<Arc<Block>>) -> Document {
        let mut doc = Document::new();
        doc.body = blocks;
        let mut numbering = Numbering::default();
        numbering.abstracts.push(AbstractNum {
            id: 1,
            levels: vec![
                Level {
                    format: NumFormat::Bullet,
                    text: "•".into(),
                    ..Default::default()
                },
                Level {
                    format: NumFormat::Bullet,
                    text: "◦".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        numbering.abstracts.push(AbstractNum {
            id: 2,
            levels: vec![
                Level {
                    format: NumFormat::Decimal,
                    text: "%1.".into(),
                    ..Default::default()
                },
                Level {
                    format: NumFormat::Decimal,
                    text: "%2.".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        numbering.nums.push(Num {
            id: 1,
            abstract_id: 1,
            ..Default::default()
        });
        numbering.nums.push(Num {
            id: 2,
            abstract_id: 2,
            ..Default::default()
        });
        doc.numbering = Arc::new(numbering);
        doc
    }

    #[test]
    fn extract_outline_builds_hierarchical_tree_and_unique_jump_targets() {
        let doc = doc_with_numbering(vec![
            plain_para(Some("Heading1"), "Introduction"),
            plain_para(Some("Normal"), "Opening paragraph."),
            plain_para(Some("Heading2"), "Overview"),
            plain_para(Some("Heading3"), "Details"),
            plain_para(Some("Heading2"), "Overview"),
            plain_para(Some("Heading1"), "Appendix"),
            plain_para(Some("Heading6"), "Deep Note"),
        ]);

        let outline = extract_outline(&doc);
        assert_eq!(outline.len(), 2);

        let intro = &outline[0];
        assert_eq!(intro.level, 1);
        assert_eq!(intro.title, "Introduction");
        assert_eq!(intro.paragraph_index, 0);
        assert_eq!(intro.target.slug, "introduction");
        assert_eq!(intro.children.len(), 2);

        assert_eq!(intro.children[0].level, 2);
        assert_eq!(intro.children[0].paragraph_index, 2);
        assert_eq!(intro.children[0].target.slug, "overview");
        assert_eq!(intro.children[0].children.len(), 1);
        assert_eq!(intro.children[0].children[0].level, 3);
        assert_eq!(intro.children[0].children[0].paragraph_index, 3);

        // Duplicate heading title gets deduplicated slug.
        assert_eq!(intro.children[1].target.slug, "overview-2");
        assert_eq!(intro.children[1].paragraph_index, 4);

        let appendix = &outline[1];
        assert_eq!(appendix.paragraph_index, 5);
        assert_eq!(appendix.children.len(), 1);
        assert_eq!(appendix.children[0].level, 6);
        assert_eq!(appendix.children[0].paragraph_index, 6);

        let flat = flatten_outline(&outline);
        assert_eq!(flat.len(), 6);

        let toc = render_toc_markdown(&outline);
        assert!(toc.contains("- [Introduction](#introduction)\n"));
        assert!(toc.contains("  - [Overview](#overview)\n"));
        assert!(toc.contains("    - [Details](#details)\n"));
        assert!(toc.contains("  - [Overview](#overview-2)\n"));
    }

    #[test]
    fn document_stats_counts_words_chars_paragraphs_and_reading_time() {
        let empty = Document::new();
        let s0 = document_stats(&empty);
        assert_eq!(s0.words, 0);
        assert_eq!(s0.chars, 0);
        assert_eq!(s0.paragraphs, 0);
        assert_eq!(s0.reading_time_secs, 0);
        assert_eq!(s0.reading_time_minutes, 0);

        let many_words = vec!["word"; 250].join(" ");
        let doc = doc_with_numbering(vec![
            plain_para(Some("Heading1"), "Title Here"),
            plain_para(Some("Normal"), &many_words),
            plain_para(Some("Normal"), "   "),
        ]);
        let stats = document_stats(&doc);
        assert_eq!(stats.words, 252);
        assert_eq!(stats.paragraphs, 2);
        assert_eq!(stats.headings, 1);
        assert!(stats.chars > stats.chars_no_spaces);
        // 252 words at 200 WPM = 75.6s -> ceil = 76s, 2 minutes.
        assert_eq!(stats.reading_time_secs, 76);
        assert_eq!(stats.reading_time_minutes, 2);
    }

    #[test]
    fn export_markdown_preserves_headings_emphasis_lists_quotes_and_code() {
        let bold = CharProps {
            bold: Some(true),
            ..Default::default()
        };
        let italic = CharProps {
            italic: Some(true),
            ..Default::default()
        };
        let bold_italic = CharProps {
            bold: Some(true),
            italic: Some(true),
            ..Default::default()
        };
        let mono = CharProps {
            font: Some("JetBrains Mono".into()),
            ..Default::default()
        };

        let doc = doc_with_numbering(vec![
            plain_para(Some("Heading1"), "Release Notes"),
            para_with_runs(
                Some("Normal"),
                &[
                    ("Assuit supports ", CharProps::default()),
                    ("bold", bold),
                    (", ", CharProps::default()),
                    ("italic", italic),
                    (", ", CharProps::default()),
                    ("both", bold_italic),
                    (" and ", CharProps::default()),
                    ("inline_code()", mono.clone()),
                    (".", CharProps::default()),
                ],
            ),
            plain_para(Some("Heading2"), "Highlights"),
            list_para(1, 0, "Fast outline"),
            list_para(1, 1, "Nested bullet"),
            list_para(2, 0, "Step one"),
            list_para(2, 0, "Step two"),
            plain_para(Some("Quote"), "Simplicity is prerequisite for reliability."),
            para_with_runs(None, &[("fn main() {", mono.clone())]),
            para_with_runs(None, &[("    println!(\"hi\");", mono.clone())]),
            para_with_runs(None, &[("}", mono)]),
        ]);

        let md = export_markdown(&doc);
        let expected = "\
# Release Notes

Assuit supports **bold**, *italic*, ***both*** and `inline_code()`.

## Highlights

- Fast outline
  - Nested bullet
1. Step one
2. Step two

> Simplicity is prerequisite for reliability.

```
fn main() {
    println!(\"hi\");
}
```
";
        assert_eq!(md, expected);
    }
}
