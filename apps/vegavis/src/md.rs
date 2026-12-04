// SPDX-License-Identifier: GPL-3.0-only
//! The Markdown models write, drawn natively: headings, paragraphs with **bold**,
//! *italic*, `code` and links, bullet and numbered lists, quotes, rules, and fenced code
//! blocks in a framed monospace well with a Copy button. Tables show as aligned
//! monospace. Unfinished Markdown (a stream mid-answer) draws as far as it goes.
use egui::text::LayoutJob;
use egui::{Color32, FontFamily, FontId, RichText, Stroke, TextFormat};

#[derive(Clone, Copy)]
pub struct Palette { pub text: Color32, pub dim: Color32, pub accent: Color32, pub code_bg: Color32, pub rule: Color32 }

#[derive(Debug, PartialEq)]
pub enum Block<'a> {
    Heading(usize, &'a str),
    Para(String),
    Bullet(usize, String),
    Numbered(usize, String, String),
    Quote(String),
    Code(&'a str, String),
    Table(Vec<String>),
    Rule,
}

/// Splits Markdown into blocks.
pub fn blocks(text: &str) -> Vec<Block<'_>> {
    let mut out = Vec::new();
    let mut lines = text.lines().peekable();
    let mut para = String::new();
    let flush = |para: &mut String, out: &mut Vec<Block>| { if !para.trim().is_empty() { out.push(Block::Para(std::mem::take(para).trim().into())); } para.clear(); };
    while let Some(line) = lines.next() {
        let t = line.trim_start();
        let indent = (line.len() - t.len()) / 2;
        if let Some(lang) = t.strip_prefix("```") {
            flush(&mut para, &mut out);
            let mut code = String::new();
            for l in lines.by_ref() {
                if l.trim_start().starts_with("```") { break; }
                code.push_str(l);
                code.push('\n');
            }
            if code.ends_with('\n') { code.pop(); }
            out.push(Block::Code(lang.trim(), code));
        } else if t.is_empty() {
            flush(&mut para, &mut out);
        } else if let Some(h) = heading(t) {
            flush(&mut para, &mut out);
            out.push(h);
        } else if matches!(t, "---" | "***" | "___") {
            flush(&mut para, &mut out);
            out.push(Block::Rule);
        } else if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("+ ")) {
            flush(&mut para, &mut out);
            out.push(Block::Bullet(indent, rest.into()));
        } else if let Some((n, rest)) = numbered(t) {
            flush(&mut para, &mut out);
            out.push(Block::Numbered(indent, n.into(), rest.into()));
        } else if let Some(rest) = t.strip_prefix('>') {
            flush(&mut para, &mut out);
            out.push(Block::Quote(rest.trim_start().into()));
        } else if t.starts_with('|') {
            flush(&mut para, &mut out);
            let mut rows = vec![t.to_string()];
            while let Some(n) = lines.peek() { if n.trim_start().starts_with('|') { rows.push(lines.next().unwrap().trim().into()); } else { break; } }
            out.push(Block::Table(rows));
        } else {
            // A single line break stays a line break (poems, addresses, lists of lines).
            if !para.is_empty() { para.push('\n'); }
            para.push_str(t.trim_end());
        }
    }
    flush(&mut para, &mut out);
    out
}

fn heading(t: &str) -> Option<Block<'_>> {
    let n = t.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&n) && t[n..].starts_with(' ') { Some(Block::Heading(n, t[n..].trim())) } else { None }
}

fn numbered(t: &str) -> Option<(&str, &str)> {
    let d = t.bytes().take_while(u8::is_ascii_digit).count();
    if d == 0 || d > 3 { return None; }
    let rest = &t[d..];
    rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")).map(|r| (&t[..d], r))
}

/// Inline spans (bold, italic, code, links) as one layout job.
pub fn inline(text: &str, size: f32, color: Color32, p: &Palette, wrap: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    let (mut bold, mut italic) = (false, false);
    let mut rest = text;
    let mut buf = String::new();
    let fmt = |bold: bool, italic: bool, code: bool, link: bool| {
        let family = if code { FontFamily::Monospace } else if bold { FontFamily::Name("SemiBold".into()) } else { FontFamily::Proportional };
        let mut f = TextFormat { font_id: FontId::new(if code { size * 0.92 } else { size }, family), color: if link { p.accent } else { color }, italics: italic, ..Default::default() };
        if code { f.background = p.code_bg; }
        if link { f.underline = Stroke::new(1.0, p.accent); }
        f
    };
    let push = |job: &mut LayoutJob, buf: &mut String, f: TextFormat| { if !buf.is_empty() { job.append(buf, 0.0, f); buf.clear(); } };
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("**") || rest.starts_with("__") {
            push(&mut job, &mut buf, fmt(bold, italic, false, false));
            bold = !bold;
            rest = &rest[2..];
        } else if c == '`' {
            push(&mut job, &mut buf, fmt(bold, italic, false, false));
            let after = &rest[1..];
            match after.find('`') {
                Some(end) => { job.append(&format!("\u{2009}{}\u{2009}", &after[..end]), 0.0, fmt(false, false, true, false)); rest = &after[end + 1..]; }
                None => { buf.push('`'); rest = after; }
            }
        } else if c == '[' {
            // [label](url): the label, underlined in the accent.
            if let Some(close) = rest.find("](") {
                if let Some(end) = rest[close..].find(')') {
                    push(&mut job, &mut buf, fmt(bold, italic, false, false));
                    job.append(&rest[1..close], 0.0, fmt(bold, italic, false, true));
                    rest = &rest[close + end + 1..];
                    continue;
                }
            }
            buf.push(c);
            rest = &rest[1..];
        } else if (c == '*' || c == '_') && if italic { !buf.ends_with(' ') } else { !text[..text.len() - rest.len()].chars().next_back().is_some_and(char::is_alphanumeric) && !rest[1..].starts_with(' ') && rest[1..].contains(c) } {
            push(&mut job, &mut buf, fmt(bold, italic, false, false));
            italic = !italic;
            rest = &rest[1..];
        } else {
            buf.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    push(&mut job, &mut buf, fmt(bold, italic, false, false));
    job
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeBlock {
    pub index: usize,
    pub language: String,
    pub code: String,
}

/// Extracts all fenced code blocks from Markdown text with their language tag and 0-based copy index.
pub fn extract_code_blocks(text: &str) -> Vec<CodeBlock> {
    blocks(text)
        .into_iter()
        .filter_map(|b| match b {
            Block::Code(lang, code) => Some((lang, code)),
            _ => None,
        })
        .enumerate()
        .map(|(index, (lang, code))| CodeBlock {
            index,
            language: if lang.is_empty() {
                String::from("text")
            } else {
                lang.to_ascii_lowercase()
            },
            code,
        })
        .collect()
}

/// Returns the `index`-th fenced code block from Markdown text, if present.
pub fn code_block_at(text: &str, index: usize) -> Option<CodeBlock> {
    extract_code_blocks(text).into_iter().nth(index)
}

/// Draws `text` as Markdown at body size `size`.
pub fn show(ui: &mut egui::Ui, text: &str, size: f32, p: &Palette) {
    let wrap = ui.available_width();
    let mut code_index = 0usize;
    for (i, b) in blocks(text).into_iter().enumerate() {
        if i > 0 { ui.add_space(size * 0.45); }
        match b {
            Block::Heading(level, t) => {
                let s = match level { 1 => size * 1.45, 2 => size * 1.25, 3 => size * 1.1, _ => size };
                ui.label(inline(t, s, p.text, p, wrap).tap(|j| for s in &mut j.sections { s.format.font_id.family = FontFamily::Name("SemiBold".into()); }));
            }
            Block::Para(t) => { ui.label(inline(&t, size, p.text, p, wrap)); }
            Block::Bullet(indent, t) => item(ui, indent, "\u{2022}", &t, size, p),
            Block::Numbered(indent, n, t) => item(ui, indent, &format!("{n}."), &t, size, p),
            Block::Quote(t) => {
                egui::Frame::new().stroke(Stroke::NONE).inner_margin(egui::Margin { left: 10, right: 0, top: 2, bottom: 2 }).show(ui, |ui| {
                    let r = ui.label(inline(&t, size, p.dim, p, wrap - 12.0)).rect;
                    ui.painter().line_segment([r.left_top() - egui::vec2(8.0, 0.0), r.left_bottom() - egui::vec2(8.0, 0.0)], Stroke::new(3.0, p.rule));
                });
            }
            Block::Code(lang, code) => {
                code_block(ui, code_index, lang, &code, size, p);
                code_index += 1;
            }
            Block::Table(rows) => {
                let text: String = rows.iter().filter(|r| !r.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))).map(|r| r.trim_matches('|').split('|').map(|c| c.trim()).collect::<Vec<_>>().join("   ")).collect::<Vec<_>>().join("\n");
                ui.label(RichText::new(text).monospace().size(size * 0.92).color(p.text));
            }
            Block::Rule => { ui.separator(); }
        }
    }
}

fn item(ui: &mut egui::Ui, indent: usize, mark: &str, t: &str, size: f32, p: &Palette) {
    ui.horizontal_top(|ui| {
        ui.add_space(6.0 + indent as f32 * 16.0);
        ui.label(RichText::new(mark).size(size).color(p.dim));
        let wrap = ui.available_width();
        ui.label(inline(t, size, p.text, p, wrap));
    });
}

fn code_block(ui: &mut egui::Ui, index: usize, lang: &str, code: &str, size: f32, p: &Palette) {
    egui::Frame::new().fill(p.code_bg).corner_radius(8.0).inner_margin(10.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let label = format!("{} #{}", if lang.is_empty() { "code" } else { lang }, index + 1);
            ui.label(RichText::new(label).size(size * 0.8).color(p.dim));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Copy").on_hover_text(format!("Copy code block #{}", index + 1)).clicked() { ui.ctx().copy_text(code.into()); }
            });
        });
        ui.add_space(4.0);
        egui::ScrollArea::horizontal().id_salt(code.len() ^ (lang.len() << 20) ^ (index << 8)).show(ui, |ui| {
            ui.label(RichText::new(code).monospace().size(size * 0.9).color(p.text));
        });
    });
}

trait Tap: Sized { fn tap(mut self, f: impl FnOnce(&mut Self)) -> Self { f(&mut self); self } }
impl Tap for LayoutJob {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_blocks() {
        let b = blocks("# Title\n\nSome **bold**\ntext.\n\n- one\n  - two\n1. first\n> quote\n```rust\nfn x() {}\n```\n---\n| a | b |\n|---|---|\n| 1 | 2 |\n```py\nunfinished");
        assert_eq!(b[0], Block::Heading(1, "Title"));
        assert_eq!(b[1], Block::Para("Some **bold**\ntext.".into()));
        assert_eq!(b[2], Block::Bullet(0, "one".into()));
        assert_eq!(b[3], Block::Bullet(1, "two".into()));
        assert_eq!(b[4], Block::Numbered(0, "1".into(), "first".into()));
        assert_eq!(b[5], Block::Quote("quote".into()));
        assert_eq!(b[6], Block::Code("rust", "fn x() {}".into()));
        assert_eq!(b[7], Block::Rule);
        assert!(matches!(&b[8], Block::Table(r) if r.len() == 3));
        assert_eq!(b[9], Block::Code("py", "unfinished".into()));
    }

    #[test]
    fn inline_spans() {
        let p = Palette { text: Color32::WHITE, dim: Color32::GRAY, accent: Color32::RED, code_bg: Color32::BLACK, rule: Color32::GRAY };
        let j = inline("a **b** *c* `d` [e](http://x) 2*3 *f* g", 14.0, Color32::WHITE, &p, 300.0);
        let texts: Vec<&str> = j.sections.iter().map(|s| &j.text[s.byte_range.start.0..s.byte_range.end.0]).collect();
        assert_eq!(texts, ["a ", "b", " ", "c", " ", "\u{2009}d\u{2009}", " ", "e", " 2*3 ", "f", " g"]);
        assert!(j.sections[3].format.italics);
        assert_eq!(j.sections[7].format.color, Color32::RED);
    }

    #[test]
    fn extracts_code_blocks_with_language_and_copy_index() {
        let md = "Intro\n```Rust\nfn main() {}\n```\nMiddle\n```\nplain snippet\n```\n```sh\necho hi\n```";
        let blocks = extract_code_blocks(md);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0], CodeBlock { index: 0, language: "rust".into(), code: "fn main() {}".into() });
        assert_eq!(blocks[1], CodeBlock { index: 1, language: "text".into(), code: "plain snippet".into() });
        assert_eq!(blocks[2], CodeBlock { index: 2, language: "sh".into(), code: "echo hi".into() });
        assert_eq!(code_block_at(md, 1).unwrap().code, "plain snippet");
        assert!(code_block_at(md, 9).is_none());
    }
}
