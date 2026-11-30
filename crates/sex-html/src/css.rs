// SPDX-License-Identifier: GPL-3.0-only
//! CSS: style sheets into rules, selectors and declarations, and selector matching.
//!
//! Declarations stay as text until the cascade needs them (see `style`). `@media`
//! blocks are kept when their query fits the viewport width. Feature queries are
//! evaluated against native renderer support. The parser collects `@keyframes` and
//! `@font-face` and skips unknown at-rules.
use crate::dom::{Dom, Kind, NodeId};
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Debug)]
pub struct Declaration {
    pub name: String,
    pub value: String,
    pub important: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttrOp { Exists, Equals(String), Word(String), Prefix(String), Suffix(String), Contains(String), Dash(String) }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pseudo { FirstChild, LastChild, OnlyChild, Link, Root, Empty, NthChild(i32, i32), NthLastChild(i32, i32), FirstOfType, LastOfType, Not(Vec<Selector>), Is(Vec<Selector>), Where(Vec<Selector>),
    /// The element a script's query was called on (the root element in style sheets).
    Scope,
    /// `:has()`: some element, reached from this one by the combinator, matches.
    Has(Vec<(Combinator, Selector)>),
    /// Under the pointer (or an ancestor of what is).
    Hover, Focus, FocusWithin, Checked, Disabled, Enabled }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Compound {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<(String, AttrOp)>,
    pub pseudo: Vec<Pseudo>,
    pub(crate) generated: Option<Generated>,
    /// A pseudo-class or element the engine does not support.
    pub never: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Generated { Before = 1, After = 2 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combinator { Descendant, Child, Next, Subsequent }

/// Compounds left to right; `links[i]` joins `parts[i]` to `parts[i + 1]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    pub parts: Vec<Compound>,
    pub links: Vec<Combinator>,
    pub specificity: u32,
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
}

#[derive(Default, Debug)]
pub struct Sheet {
    /// Adopted sheets apply only within their document/shadow tree.
    pub scope: Option<NodeId>,
    pub rules: Vec<Rule>,
    /// `@keyframes`: each animation's frames, at offsets in thousandths.
    pub keyframes: Vec<(String, Vec<(i32, Vec<Declaration>)>)>,
    /// `@font-face` rules, in order.
    pub font_faces: Vec<FontFace>,
}

/// One `@font-face`: the family it names, its sources (addresses, as written, with
/// their `format()` hint lowercased) and the weight and style it is for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FontFace {
    pub family: String,
    pub sources: Vec<(String, String)>,
    pub bold: bool,
    pub italic: bool,
}

/// Reads one `@font-face` block.
pub fn parse_font_face(inner: &str) -> Option<FontFace> {
    let mut f = FontFace::default();
    for d in parse_declarations(inner) {
        let v = d.value.trim();
        match d.name.as_str() {
            "font-family" => f.family = String::from(v.trim_matches(|c| c == '"' || c == '\'').trim()),
            "font-weight" => f.bold = v.split_whitespace().next().map_or(false, |w| w == "bold" || w == "bolder" || w.parse::<u32>().map_or(false, |n| n >= 600)),
            "font-style" => f.italic = v.starts_with("italic") || v.starts_with("oblique"),
            "src" => {
                for part in split_top(v, ',') {
                    let part = part.trim();
                    let Some(at) = part.find("url(") else { continue };
                    let rest = &part[at + 4..];
                    let Some(close) = rest.find(')') else { continue };
                    let url = rest[..close].trim().trim_matches(|c| c == '"' || c == '\'');
                    let format = part.find("format(").map(|i| {
                        let r = &part[i + 7..];
                        String::from(r[..r.find(')').unwrap_or(r.len())].trim().trim_matches(|c| c == '"' || c == '\'')).to_ascii_lowercase()
                    }).unwrap_or_default();
                    if !url.is_empty() { f.sources.push((String::from(url), format)); }
                }
            }
            _ => {}
        }
    }
    (!f.family.is_empty() && !f.sources.is_empty()).then_some(f)
}

fn skip_comments_and_space(b: &[u8], mut i: usize) -> usize {
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() { i += 1; }
        if b[i..].starts_with(b"/*") {
            i = b[i + 2..].windows(2).position(|w| w == b"*/").map_or(b.len(), |p| i + 2 + p + 2);
        } else if b[i..].starts_with(b"<!--") {
            i += 4;
        } else if b[i..].starts_with(b"-->") {
            i += 3;
        } else {
            return i;
        }
    }
}

/// Index just past the block that opens at `open` (`b[open] == b'{'`), honouring strings and comments.
fn block_end(b: &[u8], open: usize) -> usize {
    let mut depth = 0;
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'{' => depth += 1,
            b'}' => { depth -= 1; if depth == 0 { return i + 1; } }
            q @ (b'"' | b'\'') => { i += 1; while i < b.len() && b[i] != q { if b[i] == b'\\' { i += 1; } i += 1; } }
            b'/' if b.get(i + 1) == Some(&b'*') => { i = b[i + 2..].windows(2).position(|w| w == b"*/").map_or(b.len(), |p| i + 2 + p + 1); }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Where the inside of the block opening at `open` and ending before `close` stops: before
/// its `}`, or at the end of the text when the block is never closed (the last byte may
/// then be part of a longer character, so nothing is taken off).
fn inner_end(b: &[u8], open: usize, close: usize) -> usize {
    if close > open + 1 && b[close - 1] == b'}' { close - 1 } else { close.max(open + 1) }
}

/// Where the next `{` or `;` at depth zero is (outside strings and parentheses).
fn prelude_end(b: &[u8], mut i: usize) -> usize {
    let mut paren = 0;
    while i < b.len() {
        match b[i] {
            b'(' => paren += 1,
            b')' => paren -= 1,
            b'{' | b';' if paren <= 0 => return i,
            q @ (b'"' | b'\'') => { i += 1; while i < b.len() && b[i] != q { if b[i] == b'\\' { i += 1; } i += 1; } }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

pub fn parse_sheet(css: &str, viewport_width: i32) -> Sheet {
    let mut sheet = Sheet::default();
    parse_rules(css, viewport_width, &mut sheet, 0);
    sheet
}

const MAX_CSS_NESTING: usize = 32;

fn parse_rules(css: &str, vw: i32, sheet: &mut Sheet, depth: usize) {
    if depth >= MAX_CSS_NESTING { return; }
    let b = css.as_bytes();
    let mut i = 0;
    while i < b.len() {
        i = skip_comments_and_space(b, i);
        if i >= b.len() { break; }
        let end = prelude_end(b, i);
        let prelude = css[i..end].trim();
        if end >= b.len() { break; }
        if b[end] == b';' { i = end + 1; continue; }
        let close = block_end(b, end);
        let inner = &css[end + 1..inner_end(b, end, close)];
        if let Some(at) = prelude.strip_prefix('@') {
            let name = at.split(|c: char| c.is_whitespace() || c == '(').next().unwrap_or("").to_ascii_lowercase();
            match name.as_str() {
                "media" => if media_matches(&at[5..], vw) { parse_rules(inner, vw, sheet, depth + 1) },
                "supports" => if supports_matches(&at[8..]) { parse_rules(inner, vw, sheet, depth + 1) },
                "layer" | "document" | "-moz-document" | "container" => parse_rules(inner, vw, sheet, depth + 1),
                "keyframes" | "-webkit-keyframes" | "-moz-keyframes" => {
                    let name = at[name.len()..].trim().trim_matches(|c| c == '"' || c == '\'');
                    sheet.keyframes.push((String::from(name), parse_frames(inner)));
                }
                "font-face" => if let Some(f) = parse_font_face(inner) { sheet.font_faces.push(f) },
                _ => {}
            }
        } else {
            let selectors = parse_selector_list(prelude);
            if !selectors.is_empty() {
                let declarations = parse_declarations(inner);
                if !declarations.is_empty() { sheet.rules.push(Rule { selectors, declarations }); }
            }
        }
        i = close;
    }
}

/// Evaluate the supported subset of CSS feature queries. Unknown declarations
/// and future query forms are false, so they cannot accidentally enable styles
/// for a feature the layout engine does not implement.
pub fn supports_matches(condition: &str) -> bool {
    let lower = condition.to_ascii_lowercase();
    let mut input = lower.trim_matches(css_space);
    let result = supports_condition(&mut input, 0);
    input.is_empty() && result == Some(true)
}

fn css_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

fn after_keyword<'a>(input: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = input.strip_prefix(keyword)?;
    rest.starts_with(css_space).then(|| rest.trim_start_matches(css_space))
}

fn supports_condition(input: &mut &str, depth: usize) -> Option<bool> {
    if depth >= MAX_CSS_NESTING { return None; }
    if let Some(rest) = after_keyword(input, "not") {
        *input = rest;
        return Some(!supports_term(input, depth)?);
    }
    let mut result = supports_term(input, depth)?;
    let mut operator = None;
    loop {
        let rest = input.trim_start_matches(css_space);
        if rest.len() == input.len() { break; }
        let (op, tail) = if let Some(tail) = after_keyword(rest, "and") {
            ("and", tail)
        } else if let Some(tail) = after_keyword(rest, "or") {
            ("or", tail)
        } else { break; };
        if operator.is_some() && operator != Some(op) { return None; }
        operator = Some(op);
        *input = tail;
        let value = supports_term(input, depth)?;
        result = if op == "and" { result && value } else { result || value };
    }
    Some(result)
}

fn supports_term(input: &mut &str, depth: usize) -> Option<bool> {
    *input = input.strip_prefix('(')?.trim_start_matches(css_space);
    if input.starts_with('(') || after_keyword(input, "not").is_some() {
        let result = supports_condition(input, depth + 1)?;
        *input = input.trim_start_matches(css_space).strip_prefix(')')?;
        return Some(result);
    }
    let mut nested = 0usize;
    let end = input.bytes().position(|b| match b {
        b'(' => { nested += 1; false }
        b')' if nested == 0 => true,
        b')' => { nested -= 1; false }
        _ => false,
    })?;
    let declaration = &input[..end];
    *input = &input[end + 1..];
    let (name, value) = declaration.split_once(':')?;
    let name = name.trim_matches(css_space);
    let value = value.trim_matches(css_space);
    if value.is_empty() || value.contains(';') { return None; }
    Some(match name {
        "display" => matches!(value, "none" | "block" | "inline" | "inline-block" | "list-item" | "table" | "table-row" | "table-cell" | "flex" | "grid" | "flow-root" | "contents"),
        "color" | "background-color" => crate::style::parse_color_with(value, 0).is_some(),
        _ => false,
    })
}

/// The frames inside `@keyframes`: `from`, `to` and percentages, sorted by offset.
fn parse_frames(css: &str) -> Vec<(i32, Vec<Declaration>)> {
    let b = css.as_bytes();
    let mut frames = Vec::new();
    let mut i = 0;
    while i < b.len() {
        i = skip_comments_and_space(b, i);
        if i >= b.len() { break; }
        let end = prelude_end(b, i);
        if end >= b.len() || b[end] != b'{' { break; }
        let close = block_end(b, end);
        let decls = parse_declarations(&css[end + 1..inner_end(b, end, close)]);
        for sel in css[i..end].split(',') {
            let at = match sel.trim().to_ascii_lowercase().as_str() {
                "from" => Some(0),
                "to" => Some(1000),
                p => p.strip_suffix('%').and_then(parse_number).map(|v| (v / 10).clamp(0, 1000)),
            };
            if let Some(at) = at { frames.push((at, decls.clone())); }
        }
        i = close;
    }
    frames.sort_by_key(|f| f.0);
    frames
}

/// A media query list against a screen `vw` pixels wide.
pub fn media_matches(query: &str, vw: i32) -> bool {
    let q = query.to_ascii_lowercase();
    q.split(',').any(|one| {
        let one = one.trim();
        let (negated, one) = match one.strip_prefix("not ") { Some(r) => (true, r), None => (false, one) };
        let one = one.strip_prefix("only ").unwrap_or(one);
        let mut ok = true;
        for (n, part) in one.split(" and ").enumerate() {
            let part = part.trim();
            if part.starts_with('(') {
                let inner = part.trim_start_matches('(').trim_end_matches(')');
                let (feature, value) = match inner.split_once(':') { Some((f, v)) => (f.trim(), v.trim()), None => (inner.trim(), "") };
                let px = |v: &str| parse_px(v, 16);
                ok &= match feature {
                    "min-width" => px(value).map_or(false, |w| vw >= w),
                    "max-width" => px(value).map_or(false, |w| vw <= w),
                    "prefers-color-scheme" => value == "light",
                    "prefers-reduced-motion" => value == "no-preference",
                    "orientation" => value == "landscape",
                    "hover" | "any-hover" => value != "none",
                    "pointer" | "any-pointer" => value == "fine",
                    "min-resolution" | "-webkit-min-device-pixel-ratio" | "min--moz-device-pixel-ratio" => false,
                    "max-resolution" | "-webkit-max-device-pixel-ratio" => true,
                    _ => false,
                };
            } else if n == 0 {
                ok &= matches!(part, "" | "all" | "screen");
            }
        }
        ok != negated
    })
}

fn parse_px(v: &str, em: i32) -> Option<i32> {
    let v = v.trim();
    let num_end = v.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).unwrap_or(v.len());
    let n = parse_number(&v[..num_end])?;
    let unit = &v[num_end..];
    Some(match unit { "" | "px" => n / 100, "em" | "rem" => n * em / 100, _ => return None })
}

/// A decimal number scaled by 100 (`1.5` -> 150).
pub fn parse_number(s: &str) -> Option<i32> {
    let s = s.trim();
    let (neg, s) = match s.strip_prefix('-') { Some(r) => (true, r), None => (false, s.strip_prefix('+').unwrap_or(s)) };
    if s.is_empty() { return None; }
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    if !int.bytes().all(|c| c.is_ascii_digit()) || !frac.bytes().all(|c| c.is_ascii_digit()) || (int.is_empty() && frac.is_empty()) { return None; }
    let mut v: i64 = 0;
    for c in int.bytes() { v = (v * 10 + (c - b'0') as i64).min(1 << 40); }
    v *= 100;
    let f = frac.as_bytes();
    if !f.is_empty() { v += (f[0] - b'0') as i64 * 10; }
    if f.len() > 1 { v += (f[1] - b'0') as i64; }
    if f.len() > 2 && f[2] >= b'5' { v += 1; }
    let v = v.min(i32::MAX as i64) as i32;
    Some(if neg { -v } else { v })
}

pub fn parse_declarations(block: &str) -> Vec<Declaration> {
    let mut out = Vec::new();
    let b = block.as_bytes();
    let mut i = 0;
    while i < b.len() {
        i = skip_comments_and_space(b, i);
        let end = prelude_end(b, i);
        // A nested block inside declarations (CSS nesting) is skipped whole.
        let stop = if end < b.len() && b[end] == b'{' { block_end(b, end) } else { end };
        let text = &block[i..end.min(block.len())];
        if end >= b.len() || b[end] == b';' {
            if let Some((name, value)) = text.split_once(':') {
                let name = name.trim().to_ascii_lowercase();
                let mut value = value.trim();
                let mut important = false;
                if let Some(at) = value.to_ascii_lowercase().rfind("!important") {
                    important = true;
                    value = value[..at].trim();
                }
                if !name.is_empty() && !value.is_empty() {
                    out.push(Declaration { name, value: String::from(strip_comments(value).trim()), important });
                }
            }
        }
        i = if stop >= b.len() { b.len() } else { stop + 1 };
    }
    out
}

fn strip_comments(v: &str) -> String {
    let mut out = String::new();
    let mut rest = v;
    while let Some(a) = rest.find("/*") {
        out.push_str(&rest[..a]);
        rest = rest[a + 2..].find("*/").map_or("", |e| &rest[a + 2 + e + 2..]);
    }
    out.push_str(rest);
    out
}

pub fn parse_selector_list(text: &str) -> Vec<Selector> {
    split_top(text, ',').into_iter().filter_map(|s| parse_selector(s.trim())).collect()
}

pub(crate) fn split_top(text: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (i, c) in text.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            c if c == sep && depth == 0 => { out.push(&text[start..i]); start = i + c.len_utf8(); }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

fn ident_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'-' || b[i] == b'_' || b[i] >= 0x80 || b[i] == b'\\') {
        if b[i] == b'\\' { i += 1; }
        i += 1;
    }
    i.min(b.len())
}

fn unescape(s: &str) -> String { s.replace('\\', "") }

pub fn parse_selector(text: &str) -> Option<Selector> { parse_selector_depth(text, 0) }

fn parse_selector_depth(text: &str, nesting: usize) -> Option<Selector> {
    if nesting >= 32 { return None; }
    if text.is_empty() { return None; }
    let b = text.as_bytes();
    let mut parts = Vec::new();
    let mut links = Vec::new();
    let mut i = 0;
    let mut pending: Option<Combinator> = None;
    loop {
        let start = i;
        while i < b.len() && b[i].is_ascii_whitespace() { i += 1; }
        if i >= b.len() { break; }
        let combinator = match b[i] {
            b'>' => { i += 1; Some(Combinator::Child) }
            b'+' => { i += 1; Some(Combinator::Next) }
            b'~' => { i += 1; Some(Combinator::Subsequent) }
            _ => None,
        };
        if let Some(c) = combinator {
            pending = Some(c);
            continue;
        }
        if !parts.is_empty() {
            let c = pending.take().unwrap_or(Combinator::Descendant);
            if pending.is_none() && start == i && c == Combinator::Descendant { return None; }
            links.push(c);
        } else if pending.is_some() {
            return None;
        }
        let (compound, next) = parse_compound(text, i, nesting)?;
        if compound.generated.is_some() && (nesting > 0 || !text[next..].trim().is_empty()) { return None; }
        parts.push(compound);
        i = next;
    }
    if parts.is_empty() || pending.is_some() { return None; }
    let specificity = parts.iter().map(compound_specificity).sum();
    Some(Selector { parts, links, specificity })
}

fn compound_specificity(c: &Compound) -> u32 {
    let mut s = 0;
    if c.id.is_some() { s += 1 << 16; }
    s += (c.classes.len() as u32 + c.attrs.len() as u32) << 8;
    for p in &c.pseudo {
        s += match p {
            Pseudo::Not(inner) | Pseudo::Is(inner) => inner.iter().map(|s| s.specificity).max().unwrap_or(0),
            Pseudo::Has(inner) => inner.iter().map(|(_, s)| s.specificity).max().unwrap_or(0),
            Pseudo::Where(_) => 0, _ => 1 << 8,
        };
    }
    if c.tag.is_some() { s += 1; }
    if c.generated.is_some() { s += 1; }
    s
}

fn parse_compound(text: &str, mut i: usize, nesting: usize) -> Option<(Compound, usize)> {
    let b = text.as_bytes();
    let mut c = Compound::default();
    let start = i;
    if i < b.len() && b[i] == b'*' {
        i += 1;
    } else if i < b.len() && (b[i].is_ascii_alphabetic() || b[i] >= 0x80) {
        let e = ident_end(b, i);
        c.tag = Some(text[i..e].to_ascii_lowercase());
        i = e;
    }
    while i < b.len() {
        match b[i] {
            b'#' => { let e = ident_end(b, i + 1); if e == i + 1 { return None; } c.id = Some(unescape(&text[i + 1..e])); i = e; }
            b'.' => { let e = ident_end(b, i + 1); if e == i + 1 { return None; } c.classes.push(unescape(&text[i + 1..e])); i = e; }
            b'[' => {
                let close = text[i..].find(']')? + i;
                c.attrs.push(parse_attr(&text[i + 1..close])?);
                i = close + 1;
            }
            b':' => {
                let element = b.get(i + 1) == Some(&b':');
                let s = if element { i + 2 } else { i + 1 };
                let e = ident_end(b, s);
                let name = text[s..e].to_ascii_lowercase();
                i = e;
                let mut arg = "";
                if b.get(i) == Some(&b'(') {
                    let mut depth = 0;
                    let mut j = i;
                    while j < b.len() { if b[j] == b'(' { depth += 1 } else if b[j] == b')' { depth -= 1; if depth == 0 { break; } } j += 1; }
                    arg = &text[i + 1..j.min(b.len())];
                    i = (j + 1).min(b.len());
                }
                if matches!(name.as_str(), "before" | "after") && b.get(e) != Some(&b'(') {
                    c.generated = Some(if name == "before" { Generated::Before } else { Generated::After });
                    break;
                }
                if element { c.never = true; continue; }
                match name.as_str() {
                    "first-child" => c.pseudo.push(Pseudo::FirstChild),
                    "last-child" => c.pseudo.push(Pseudo::LastChild),
                    "only-child" => c.pseudo.push(Pseudo::OnlyChild),
                    "link" | "any-link" => c.pseudo.push(Pseudo::Link),
                    "root" => c.pseudo.push(Pseudo::Root),
                    "empty" => c.pseudo.push(Pseudo::Empty),
                    "first-of-type" => c.pseudo.push(Pseudo::FirstOfType),
                    "last-of-type" => c.pseudo.push(Pseudo::LastOfType),
                    "nth-last-child" => {
                        let (a, b) = parse_nth(arg)?;
                        c.pseudo.push(Pseudo::NthLastChild(a, b));
                    }
                    "nth-child" => { let (a, bb) = parse_nth(arg)?; c.pseudo.push(Pseudo::NthChild(a, bb)); }
                    "not" | "is" | "where" | "matches" | "-webkit-any" => {
                        let mut inner = Vec::new();
                        for part in split_top(arg, ',') {
                            match parse_selector_depth(part.trim(), nesting + 1) {
                                Some(sel) => inner.push(sel),
                                None if name == "not" => return None,
                                None => {} // :is/:where have forgiving selector lists.
                            }
                        }
                        if inner.is_empty() && name == "not" { return None; }
                        c.pseudo.push(match name.as_str() {
                            "not" => Pseudo::Not(inner), "where" => Pseudo::Where(inner), _ => Pseudo::Is(inner),
                        });
                    }
                    "scope" => c.pseudo.push(Pseudo::Scope),
                    "has" => {
                        // Relative selectors, each led by its combinator (a descendant
                        // when none). `:has()` inside `:has()` is not allowed.
                        if arg.contains(":has(") { return None; }
                        let mut inner = Vec::new();
                        for part in split_top(arg, ',') {
                            let part = part.trim();
                            let (comb, rest) = match part.as_bytes().first() {
                                Some(b'>') => (Combinator::Child, &part[1..]),
                                Some(b'+') => (Combinator::Next, &part[1..]),
                                Some(b'~') => (Combinator::Subsequent, &part[1..]),
                                _ => (Combinator::Descendant, part),
                            };
                            inner.push((comb, parse_selector_depth(rest.trim(), nesting + 1)?));
                        }
                        if inner.is_empty() { return None; }
                        c.pseudo.push(Pseudo::Has(inner));
                    }
                    "hover" => c.pseudo.push(Pseudo::Hover),
                    "focus" | "focus-visible" => c.pseudo.push(Pseudo::Focus),
                    "focus-within" => c.pseudo.push(Pseudo::FocusWithin),
                    "checked" => c.pseudo.push(Pseudo::Checked),
                    "disabled" => c.pseudo.push(Pseudo::Disabled),
                    "enabled" => c.pseudo.push(Pseudo::Enabled),
                    "visited" | "active" | "target"
                    | "before" | "after" | "first-line" | "first-letter" | "placeholder" | "selection" | "marker" => c.never = true,
                    "lang" | "dir" => {}
                    _ => return None,
                }
            }
            _ => break,
        }
    }
    if i == start { return None; }
    Some((c, i))
}

fn parse_nth(arg: &str) -> Option<(i32, i32)> {
    let a = arg.trim().to_ascii_lowercase();
    match a.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    let a: String = a.chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(n) = a.find('n') {
        let coef = match &a[..n] { "" | "+" => 1, "-" => -1, s => s.parse().ok()? };
        let rest = &a[n + 1..];
        let off = if rest.is_empty() { 0 } else { rest.parse().ok()? };
        Some((coef, off))
    } else {
        Some((0, a.parse().ok()?))
    }
}

fn parse_attr(inner: &str) -> Option<(String, AttrOp)> {
    let ops = ["~=", "^=", "$=", "*=", "|=", "="];
    for op in ops {
        if let Some(at) = inner.find(op) {
            let name = inner[..at].trim().to_ascii_lowercase();
            let mut value = inner[at + op.len()..].trim();
            if value.ends_with(" i") || value.ends_with(" s") { value = value[..value.len() - 2].trim(); }
            let value = String::from(value.trim_matches(|c| c == '"' || c == '\''));
            let op = match op {
                "~=" => AttrOp::Word(value), "^=" => AttrOp::Prefix(value), "$=" => AttrOp::Suffix(value),
                "*=" => AttrOp::Contains(value), "|=" => AttrOp::Dash(value), _ => AttrOp::Equals(value),
            };
            return Some((name, op));
        }
    }
    let name = inner.trim().to_ascii_lowercase();
    (!name.is_empty()).then_some((name, AttrOp::Exists))
}

pub fn matches(dom: &Dom, node: NodeId, sel: &Selector) -> bool {
    sel.parts.last().is_some_and(|last| last.generated.is_none()) && matches_element(dom, node, sel)
}

pub(crate) fn matches_element(dom: &Dom, node: NodeId, sel: &Selector) -> bool {
    matches_from(dom, node, sel, sel.parts.len() - 1, None)
}

/// [`matches`] with `:scope` being `scope` (a script's `element.matches()`).
pub fn matches_scoped(dom: &Dom, node: NodeId, sel: &Selector, scope: NodeId) -> bool {
    let outer = dom.scope.replace(Some(scope));
    let ok = matches(dom, node, sel);
    dom.scope.set(outer);
    ok
}

/// `anchor` is a relative selector's start (`:has()`): its leftmost compound must stand
/// in that relation to that element.
fn matches_from(dom: &Dom, node: NodeId, sel: &Selector, at: usize, anchor: Option<(Combinator, NodeId)>) -> bool {
    if !matches_compound(dom, node, &sel.parts[at]) { return false; }
    if at == 0 { return anchor.is_none_or(|(c, a)| related(dom, a, c, node)); }
    if matches!(sel.links[at - 1], Combinator::Child | Combinator::Descendant) {
        let up = &sel.parts[at - 1];
        if up.never || dom.no_ancestor_has(node, up.tag.as_deref(), up.id.as_deref(), &up.classes) { return false; }
    }
    match sel.links[at - 1] {
        Combinator::Child => parent_element(dom, node).map_or(false, |p| matches_from(dom, p, sel, at - 1, anchor)),
        Combinator::Descendant => {
            let mut p = parent_element(dom, node);
            while let Some(n) = p {
                if matches_from(dom, n, sel, at - 1, anchor) { return true; }
                p = parent_element(dom, n);
            }
            false
        }
        Combinator::Next => dom.prev_element(node).map_or(false, |p| matches_from(dom, p, sel, at - 1, anchor)),
        Combinator::Subsequent => {
            let mut p = dom.prev_element(node);
            while let Some(n) = p {
                if matches_from(dom, n, sel, at - 1, anchor) { return true; }
                p = dom.prev_element(n);
            }
            false
        }
    }
}

/// Whether `node` is reached from `a` by `c`.
fn related(dom: &Dom, a: NodeId, c: Combinator, node: NodeId) -> bool {
    match c {
        Combinator::Child => parent_element(dom, node) == Some(a),
        Combinator::Descendant => node != a && dom.is_inclusive_ancestor(a, node),
        Combinator::Next => dom.prev_element(node) == Some(a),
        Combinator::Subsequent => {
            let mut p = dom.prev_element(node);
            while let Some(n) = p { if n == a { return true; } p = dom.prev_element(n); }
            false
        }
    }
}

/// `:has()`: an element after `node` (its descendants, or for `+`/`~` its later
/// siblings and theirs) matches one of the relative selectors.
fn has(dom: &Dom, node: NodeId, inner: &[(Combinator, Selector)]) -> bool {
    inner.iter().any(|(c, sel)| {
        let within = match c {
            Combinator::Descendant | Combinator::Child => node,
            Combinator::Next | Combinator::Subsequent => match dom.nodes[node].parent { Some(p) => p, None => return false },
        };
        // Only the subtree is searched; past its end the relation can't hold.
        let mut stack: Vec<NodeId> = dom.nodes[within].children.iter().rev().copied().collect();
        while let Some(n) = stack.pop() {
            if matches_from(dom, n, sel, sel.parts.len() - 1, Some((*c, node))) { return true; }
            stack.extend(dom.nodes[n].children.iter().rev().copied());
        }
        false
    })
}

fn parent_element(dom: &Dom, node: NodeId) -> Option<NodeId> {
    dom.nodes[node].parent.filter(|p| matches!(dom.nodes[*p].kind, Kind::Element { .. }))
}

// Count only element siblings. A detached element has position one.
fn sibling_position(dom: &Dom, node: NodeId, from_end: bool, of_type: bool) -> i64 {
    let Some(parent) = dom.nodes[node].parent else { return 1 };
    let siblings = &dom.nodes[parent].children;
    let tag = dom.tag(node);
    let counts = |sibling: &&NodeId| {
        dom.tag(**sibling).is_some_and(|name| !of_type || Some(name) == tag)
    };
    let before_node = |sibling: &&NodeId| **sibling != node;
    let preceding = if from_end {
        siblings.iter().rev().take_while(before_node).filter(counts).count()
    } else {
        siblings.iter().take_while(before_node).filter(counts).count()
    };
    preceding as i64 + 1
}

fn matches_nth(position: i64, a: i32, b: i32) -> bool {
    let delta = position - i64::from(b);
    let step = i64::from(a);
    delta == 0 || (step != 0 && delta % step == 0 && delta / step >= 0)
}

pub fn matches_compound(dom: &Dom, node: NodeId, c: &Compound) -> bool {
    if c.never { return false; }
    let Kind::Element { tag, .. } = &dom.nodes[node].kind else { return false };
    if let Some(t) = &c.tag { if t != tag { return false; } }
    if let Some(id) = &c.id { if dom.attr(node, "id") != Some(id.as_str()) { return false; } }
    if !c.classes.iter().all(|k| dom.has_class(node, k)) { return false; }
    for (name, op) in &c.attrs {
        let Some(v) = dom.attr(node, name) else { return false };
        let ok = match op {
            AttrOp::Exists => true,
            AttrOp::Equals(x) => v == x,
            AttrOp::Word(x) => v.split_ascii_whitespace().any(|w| w == x),
            AttrOp::Prefix(x) => !x.is_empty() && v.starts_with(x.as_str()),
            AttrOp::Suffix(x) => !x.is_empty() && v.ends_with(x.as_str()),
            AttrOp::Contains(x) => !x.is_empty() && v.contains(x.as_str()),
            AttrOp::Dash(x) => v == x || (v.starts_with(x.as_str()) && v.as_bytes().get(x.len()) == Some(&b'-')),
        };
        if !ok { return false; }
    }
    for p in &c.pseudo {
        let ok = match p {
            Pseudo::FirstChild => dom.prev_element(node).is_none(),
            Pseudo::LastChild => next_element(dom, node).is_none(),
            Pseudo::OnlyChild => dom.prev_element(node).is_none() && next_element(dom, node).is_none(),
            Pseudo::Link => tag == "a" && dom.attr(node, "href").is_some(),
            Pseudo::Root => tag == "html",
            Pseudo::Empty => dom.nodes[node].children.is_empty(),
            Pseudo::FirstOfType => sibling_position(dom, node, false, true) == 1,
            Pseudo::LastOfType => sibling_position(dom, node, true, true) == 1,
            Pseudo::NthChild(a, b) => matches_nth(sibling_position(dom, node, false, false), *a, *b),
            Pseudo::NthLastChild(a, b) => matches_nth(sibling_position(dom, node, true, false), *a, *b),
            Pseudo::Not(inner) => !inner.iter().any(|s| matches(dom, node, s)),
            Pseudo::Is(inner) | Pseudo::Where(inner) => inner.iter().any(|s| matches(dom, node, s)),
            Pseudo::Scope => match dom.scope.get() { Some(s) => s == node, None => tag == "html" },
            Pseudo::Has(inner) => has(dom, node, inner),
            Pseudo::Hover => dom.hover.is_some_and(|h| dom.is_inclusive_ancestor(node, h)),
            Pseudo::Focus => dom.caret.is_some_and(|(f, _)| f == node),
            Pseudo::FocusWithin => dom.caret.is_some_and(|(f, _)| dom.is_inclusive_ancestor(node, f)),
            Pseudo::Checked => dom.attr(node, "checked").is_some() || (tag == "option" && dom.attr(node, "selected").is_some()),
            Pseudo::Disabled => matches!(tag.as_str(), "input" | "button" | "select" | "textarea" | "option" | "fieldset") && dom.attr(node, "disabled").is_some(),
            Pseudo::Enabled => matches!(tag.as_str(), "input" | "button" | "select" | "textarea" | "option" | "fieldset") && dom.attr(node, "disabled").is_none(),
        };
        if !ok { return false; }
    }
    true
}

fn next_element(dom: &Dom, node: NodeId) -> Option<NodeId> {
    let parent = dom.nodes[node].parent?;
    let mut found = false;
    for c in dom.element_children(parent) {
        if found { return Some(c); }
        if c == node { found = true; }
    }
    None
}
