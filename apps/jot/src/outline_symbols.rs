// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` single-pass symbol-outline extractor & fuzzy `Ctrl+Shift+O`
//! filter/ranker for Jot (`apps/jot`).
//!
//! Supported languages:
//! - **Rust**: `fn`, `struct`, `enum`, `trait`, `impl`, `mod`, `const`
//! - **JavaScript / TypeScript**: `function`, `class`, `const`/`let`/`var` arrow functions (`=>`)
//! - **Markdown**: ATX headings `#` through `######` (ignoring fenced code blocks)
//! - **TOML**: `[section]` tables and `[[array]]` tables (ignoring `#` comments and strings)

#![allow(dead_code)]

extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Languages supported by the symbol outline extractor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolLang {
    Rust,
    JavaScript,
    TypeScript,
    Markdown,
    Toml,
}

impl SymbolLang {
    /// Infer [`SymbolLang`] from a file path or filename extension.
    pub fn from_path(path: &[u8]) -> Option<Self> {
        let name = path.rsplit(|&b| b == b'/').next().unwrap_or(path);
        let dot = name.iter().rposition(|&b| b == b'.')?;
        let ext = &name[dot + 1..];
        if ext.eq_ignore_ascii_case(b"rs") {
            Some(Self::Rust)
        } else if ext.eq_ignore_ascii_case(b"js")
            || ext.eq_ignore_ascii_case(b"jsx")
            || ext.eq_ignore_ascii_case(b"mjs")
            || ext.eq_ignore_ascii_case(b"cjs")
        {
            Some(Self::JavaScript)
        } else if ext.eq_ignore_ascii_case(b"ts")
            || ext.eq_ignore_ascii_case(b"tsx")
            || ext.eq_ignore_ascii_case(b"mts")
            || ext.eq_ignore_ascii_case(b"cts")
        {
            Some(Self::TypeScript)
        } else if ext.eq_ignore_ascii_case(b"md") || ext.eq_ignore_ascii_case(b"markdown") {
            Some(Self::Markdown)
        } else if ext.eq_ignore_ascii_case(b"toml") {
            Some(Self::Toml)
        } else {
            None
        }
    }
}

/// Kind of extracted outline symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    Function,
    Struct,
    Enum,
    Trait,
    Impl,
    Module,
    Const,
    Class,
    ArrowFunction,
    Heading(u8),
    Table,
    ArrayTable,
}

impl SymbolKind {
    /// Compact badge label suitable for the Jot outline / `Ctrl+Shift+O` UI.
    pub fn badge(self) -> &'static str {
        match self {
            Self::Function => "fn",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Impl => "impl",
            Self::Module => "mod",
            Self::Const => "const",
            Self::Class => "class",
            Self::ArrowFunction => "=>",
            Self::Heading(1) => "H1",
            Self::Heading(2) => "H2",
            Self::Heading(3) => "H3",
            Self::Heading(4) => "H4",
            Self::Heading(5) => "H5",
            Self::Heading(_) => "H6",
            Self::Table => "[]",
            Self::ArrayTable => "[[]]",
        }
    }
}

/// A single symbol entry in a document outline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentSymbol {
    pub name: String,
    pub kind: SymbolKind,
    /// 0-based line number in the source document.
    pub line: u32,
    /// 0-based byte column within the line.
    pub col: u32,
    /// Byte offset of the declaration start in the source document.
    pub byte_offset: usize,
    /// Nesting / heading indentation depth (0 = top-level).
    pub depth: u8,
}

/// Extract outline symbols from `src` in a single pass for `lang`.
pub fn extract_symbols(lang: SymbolLang, src: &str) -> Vec<DocumentSymbol> {
    match lang {
        SymbolLang::Rust => extract_rust(src),
        SymbolLang::JavaScript | SymbolLang::TypeScript => extract_js_ts(src),
        SymbolLang::Markdown => extract_markdown(src),
        SymbolLang::Toml => extract_toml(src),
    }
}

// ---------------------------------------------------------------------------
// Single-Pass Line Iteration Helper
// ---------------------------------------------------------------------------

struct LineSlice<'a> {
    line_num: u32,
    byte_offset: usize,
    text: &'a str,
}

fn iter_lines(src: &str) -> impl Iterator<Item = LineSlice<'_>> {
    let bytes = src.as_bytes();
    let mut pos = 0usize;
    let mut line_num = 0u32;
    let mut done = false;

    core::iter::from_fn(move || {
        if done || pos > bytes.len() {
            return None;
        }
        if pos == bytes.len() {
            done = true;
            return None;
        }
        let start = pos;
        while pos < bytes.len() && bytes[pos] != b'\n' {
            pos += 1;
        }
        let mut end = pos;
        if end > start && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        if pos < bytes.len() && bytes[pos] == b'\n' {
            pos += 1;
        }
        let cur_line = line_num;
        line_num += 1;
        Some(LineSlice {
            line_num: cur_line,
            byte_offset: start,
            text: &src[start..end],
        })
    })
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// Strip comments/strings on a single line while tracking multi-line `/* ... */` block comments.
/// Returns the cleaned code prefix of the line suitable for declaration matching, and updates
/// `block_depth` (nested if `nested == true`, as in Rust).
fn strip_c_like_comments(line: &str, block_depth: &mut usize, nested: bool) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    let mut in_quote: Option<u8> = None;

    while i < bytes.len() {
        if *block_depth > 0 {
            if nested && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                *block_depth += 1;
                i += 2;
            } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                *block_depth -= 1;
                out.push(' ');
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }

        if let Some(q) = in_quote {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if bytes[i] == q {
                in_quote = None;
            }
            out.push(' ');
            i += 1;
            continue;
        }

        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            break;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            *block_depth = 1;
            out.push(' ');
            i += 2;
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' || bytes[i] == b'`' {
            // Avoid treating Rust lifetimes like `'a` as char literals.
            if bytes[i] == b'\'' && nested {
                // Only treat as char literal if closed within a few bytes (`'x'` or `'\n'`).
                if (i + 2 < bytes.len() && bytes[i + 2] == b'\'')
                    || (i + 3 < bytes.len() && bytes[i + 1] == b'\\' && bytes[i + 3] == b'\'')
                {
                    in_quote = Some(b'\'');
                    out.push(' ');
                    i += 1;
                    continue;
                }
            } else {
                in_quote = Some(bytes[i]);
                out.push(' ');
                i += 1;
                continue;
            }
        }

        // Copy UTF-8 char safely.
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn read_ident(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    let bytes = s.as_bytes();
    if bytes.is_empty() || !is_ident_start(bytes[0]) {
        return None;
    }
    let mut end = 1;
    while end < bytes.len() && is_ident_continue(bytes[end]) {
        end += 1;
    }
    Some((&s[..end], &s[end..]))
}

fn strip_keyword<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let s = s.trim_start();
    let rest = s.strip_prefix(kw)?;
    match rest.as_bytes().first() {
        None => Some(rest),
        Some(&b) if !is_ident_continue(b) => Some(rest),
        _ => None,
    }
}

fn skip_balanced_angles(s: &str) -> &str {
    let s = s.trim_start();
    if !s.starts_with('<') {
        return s;
    }
    let mut depth = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return &s[idx + 1..];
                }
            }
            _ => {}
        }
    }
    s
}

fn skip_balanced_parens(s: &str) -> &str {
    let s = s.trim_start();
    if !s.starts_with('(') {
        return s;
    }
    let mut depth = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return &s[idx + 1..];
                }
            }
            _ => {}
        }
    }
    s
}

// ---------------------------------------------------------------------------
// Rust Extractor
// ---------------------------------------------------------------------------

fn extract_rust(src: &str) -> Vec<DocumentSymbol> {
    let mut out = Vec::new();
    let mut block_comment_depth = 0usize;
    let mut brace_depth = 0usize;

    for line in iter_lines(src) {
        let cleaned = strip_c_like_comments(line.text, &mut block_comment_depth, true);
        let leading_ws = line.text.len() - line.text.trim_start().len();
        let trimmed = cleaned.trim();

        let cur_depth = brace_depth.min(u8::MAX as usize) as u8;

        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            if let Some((kind, name)) = parse_rust_decl(trimmed) {
                out.push(DocumentSymbol {
                    name,
                    kind,
                    line: line.line_num,
                    col: leading_ws as u32,
                    byte_offset: line.byte_offset + leading_ws,
                    depth: cur_depth,
                });
            }
        }

        // Track brace nesting after inspecting the declaration line.
        for b in cleaned.bytes() {
            match b {
                b'{' => brace_depth = brace_depth.saturating_add(1),
                b'}' => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    out
}

fn parse_rust_decl(line: &str) -> Option<(SymbolKind, String)> {
    let mut rest = line.trim_start();

    // Strip optional visibility: `pub`, `pub(crate)`, `pub(super)`, `pub(in ...)`
    if let Some(after_pub) = strip_keyword(rest, "pub") {
        let after_pub = after_pub.trim_start();
        rest = if after_pub.starts_with('(') {
            skip_balanced_parens(after_pub).trim_start()
        } else {
            after_pub
        };
    }

    // Strip optional qualifiers: `default`, `async`, `unsafe`, `extern "..."`
    loop {
        let trimmed = rest.trim_start();
        if let Some(r) = strip_keyword(trimmed, "default") {
            rest = r;
        } else if let Some(r) = strip_keyword(trimmed, "async") {
            rest = r;
        } else if let Some(r) = strip_keyword(trimmed, "unsafe") {
            rest = r;
        } else if let Some(r) = strip_keyword(trimmed, "extern") {
            rest = r.trim_start();
        } else {
            rest = trimmed;
            break;
        }
    }

    // Handle `const fn` vs `const NAME`.
    if let Some(after_const) = strip_keyword(rest, "const") {
        let after_const = after_const.trim_start();
        if let Some(after_fn) = strip_keyword(after_const, "fn") {
            let (name, _) = read_ident(after_fn)?;
            return Some((SymbolKind::Function, name.to_string()));
        }
        if let Some(after_unsafe) = strip_keyword(after_const, "unsafe") {
            if let Some(after_fn) = strip_keyword(after_unsafe, "fn") {
                let (name, _) = read_ident(after_fn)?;
                return Some((SymbolKind::Function, name.to_string()));
            }
        }
        let (name, _) = read_ident(after_const)?;
        return Some((SymbolKind::Const, name.to_string()));
    }

    if let Some(r) = strip_keyword(rest, "fn") {
        let (name, _) = read_ident(r)?;
        return Some((SymbolKind::Function, name.to_string()));
    }
    if let Some(r) = strip_keyword(rest, "struct") {
        let (name, _) = read_ident(r)?;
        return Some((SymbolKind::Struct, name.to_string()));
    }
    if let Some(r) = strip_keyword(rest, "enum") {
        let (name, _) = read_ident(r)?;
        return Some((SymbolKind::Enum, name.to_string()));
    }
    if let Some(r) = strip_keyword(rest, "trait") {
        let (name, _) = read_ident(r)?;
        return Some((SymbolKind::Trait, name.to_string()));
    }
    if let Some(r) = strip_keyword(rest, "mod") {
        let (name, _) = read_ident(r)?;
        return Some((SymbolKind::Module, name.to_string()));
    }
    if let Some(r) = strip_keyword(rest, "impl") {
        let target = skip_balanced_angles(r).trim_start();
        let header = target
            .split('{')
            .next()
            .unwrap_or(target)
            .split("where")
            .next()
            .unwrap_or(target)
            .trim();
        if !header.is_empty() {
            return Some((SymbolKind::Impl, header.to_string()));
        }
    }

    None
}

// ---------------------------------------------------------------------------
// JavaScript / TypeScript Extractor
// ---------------------------------------------------------------------------

fn extract_js_ts(src: &str) -> Vec<DocumentSymbol> {
    let mut out = Vec::new();
    let mut block_comment_depth = 0usize;
    let mut brace_depth = 0usize;

    for line in iter_lines(src) {
        let cleaned = strip_c_like_comments(line.text, &mut block_comment_depth, false);
        let leading_ws = line.text.len() - line.text.trim_start().len();
        let trimmed = cleaned.trim();
        let cur_depth = brace_depth.min(u8::MAX as usize) as u8;

        if !trimmed.is_empty() {
            if let Some((kind, name)) = parse_js_ts_decl(trimmed) {
                out.push(DocumentSymbol {
                    name,
                    kind,
                    line: line.line_num,
                    col: leading_ws as u32,
                    byte_offset: line.byte_offset + leading_ws,
                    depth: cur_depth,
                });
            }
        }

        for b in cleaned.bytes() {
            match b {
                b'{' => brace_depth = brace_depth.saturating_add(1),
                b'}' => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    out
}

fn parse_js_ts_decl(line: &str) -> Option<(SymbolKind, String)> {
    let mut rest = line.trim_start();

    // Strip optional leading modifiers: `export`, `default`, `declare`, `abstract`, `async`
    loop {
        let trimmed = rest.trim_start();
        if let Some(r) = strip_keyword(trimmed, "export") {
            rest = r;
        } else if let Some(r) = strip_keyword(trimmed, "default") {
            rest = r;
        } else if let Some(r) = strip_keyword(trimmed, "declare") {
            rest = r;
        } else if let Some(r) = strip_keyword(trimmed, "abstract") {
            rest = r;
        } else if let Some(r) = strip_keyword(trimmed, "async") {
            rest = r;
        } else {
            rest = trimmed;
            break;
        }
    }

    // `function foo(...)` or `function* foo(...)`
    if let Some(r) = strip_keyword(rest, "function") {
        let r = r.trim_start();
        let r = r.strip_prefix('*').unwrap_or(r);
        let (name, _) = read_ident(r)?;
        return Some((SymbolKind::Function, name.to_string()));
    }

    // `class Foo`
    if let Some(r) = strip_keyword(rest, "class") {
        let (name, _) = read_ident(r)?;
        return Some((SymbolKind::Class, name.to_string()));
    }

    // `const/let/var name[: Type] = [async] (...) => ...` or `= ident => ...`
    let after_var = strip_keyword(rest, "const")
        .or_else(|| strip_keyword(rest, "let"))
        .or_else(|| strip_keyword(rest, "var"));

    if let Some(r) = after_var {
        let (name, after_name) = read_ident(r)?;
        // Find top-level `=` (skipping optional `: TypeAnnotation`).
        let eq_pos = after_name.find('=')?;
        // Reject `==` or `=>` right after identifier.
        let after_eq_bytes = after_name[eq_pos..].as_bytes();
        if after_eq_bytes.get(1) == Some(&b'=') || after_eq_bytes.get(1) == Some(&b'>') {
            return None;
        }
        let rhs = after_name[eq_pos + 1..].trim_start();
        let rhs = strip_keyword(rhs, "async").unwrap_or(rhs).trim_start();
        // Skip optional generic `<T>` before `(...) =>`.
        let rhs = skip_balanced_angles(rhs).trim_start();

        let is_arrow = if rhs.starts_with('(') {
            let after_params = skip_balanced_parens(rhs).trim_start();
            // Optional TypeScript return type `: ReturnType =>`
            if let Some(arrow_idx) = after_params.find("=>") {
                // Ensure no `;` before `=>`.
                !after_params[..arrow_idx].contains(';')
            } else {
                false
            }
        } else if let Some((_, after_param)) = read_ident(rhs) {
            after_param.trim_start().starts_with("=>")
        } else {
            false
        };

        if is_arrow {
            return Some((SymbolKind::ArrowFunction, name.to_string()));
        }
    }

    None
}

// ---------------------------------------------------------------------------
// Markdown Extractor
// ---------------------------------------------------------------------------

fn extract_markdown(src: &str) -> Vec<DocumentSymbol> {
    let mut out = Vec::new();
    let mut fence_char: Option<(u8, usize)> = None;

    for line in iter_lines(src) {
        let trimmed = line.text.trim_start();
        let leading_ws = line.text.len() - trimmed.len();

        // Detect fenced code blocks (``` or ~~~) when indented < 4 spaces.
        if leading_ws < 4 {
            let bytes = trimmed.as_bytes();
            if bytes.len() >= 3 && (bytes[0] == b'`' || bytes[0] == b'~') {
                let ch = bytes[0];
                let count = bytes.iter().take_while(|&&b| b == ch).count();
                if count >= 3 {
                    match fence_char {
                        None => {
                            fence_char = Some((ch, count));
                            continue;
                        }
                        Some((open_ch, open_cnt)) if open_ch == ch && count >= open_cnt => {
                            fence_char = None;
                            continue;
                        }
                        _ => {}
                    }
                }
            }
        }

        if fence_char.is_some() {
            continue;
        }

        // ATX headings: 1..=6 `#` followed by space/tab (or end of line).
        if leading_ws < 4 && trimmed.starts_with('#') {
            let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&hashes) {
                let rest = &trimmed[hashes..];
                if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
                    let title = rest.trim().trim_end_matches('#').trim();
                    if !title.is_empty() {
                        let level = hashes as u8;
                        out.push(DocumentSymbol {
                            name: title.to_string(),
                            kind: SymbolKind::Heading(level),
                            line: line.line_num,
                            col: leading_ws as u32,
                            byte_offset: line.byte_offset + leading_ws,
                            depth: level.saturating_sub(1),
                        });
                    }
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// TOML Extractor
// ---------------------------------------------------------------------------

fn extract_toml(src: &str) -> Vec<DocumentSymbol> {
    let mut out = Vec::new();
    let mut multiline_delim: Option<&'static str> = None;

    for line in iter_lines(src) {
        let raw = line.text;
        if let Some(delim) = multiline_delim {
            if raw.contains(delim) {
                multiline_delim = None;
            }
            continue;
        }

        // Track opening multiline strings (`"""` or `'''`) that do not close on the same line.
        if let Some(delim) = find_unclosed_toml_multiline(raw) {
            multiline_delim = Some(delim);
            continue;
        }

        let trimmed = raw.trim_start();
        let leading_ws = raw.len() - trimmed.len();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        if let Some(after_arr) = trimmed.strip_prefix("[[") {
            if let Some(end_idx) = find_toml_bracket_close(after_arr, "]]") {
                let name = after_arr[..end_idx].trim();
                let trailing = after_arr[end_idx + 2..].trim();
                if !name.is_empty() && (trailing.is_empty() || trailing.starts_with('#')) {
                    let depth = name.bytes().filter(|&b| b == b'.').count().min(255) as u8;
                    out.push(DocumentSymbol {
                        name: name.to_string(),
                        kind: SymbolKind::ArrayTable,
                        line: line.line_num,
                        col: leading_ws as u32,
                        byte_offset: line.byte_offset + leading_ws,
                        depth,
                    });
                }
            }
        } else if let Some(after_tbl) = trimmed.strip_prefix('[') {
            if let Some(end_idx) = find_toml_bracket_close(after_tbl, "]") {
                let name = after_tbl[..end_idx].trim();
                let trailing = after_tbl[end_idx + 1..].trim();
                if !name.is_empty() && (trailing.is_empty() || trailing.starts_with('#')) {
                    let depth = name.bytes().filter(|&b| b == b'.').count().min(255) as u8;
                    out.push(DocumentSymbol {
                        name: name.to_string(),
                        kind: SymbolKind::Table,
                        line: line.line_num,
                        col: leading_ws as u32,
                        byte_offset: line.byte_offset + leading_ws,
                        depth,
                    });
                }
            }
        }
    }
    out
}

fn find_toml_bracket_close(s: &str, closing: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let close_bytes = closing.as_bytes();
    let mut in_quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        if let Some(q) = in_quote {
            if q == b'"' && bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if bytes[i] == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            in_quote = Some(bytes[i]);
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(close_bytes) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_unclosed_toml_multiline(line: &str) -> Option<&'static str> {
    let code = line.split('#').next().unwrap_or(line);
    for delim in ["\"\"\"", "'''"] {
        let mut count = 0usize;
        let mut rest = code;
        while let Some(idx) = rest.find(delim) {
            count += 1;
            rest = &rest[idx + 3..];
        }
        if count % 2 == 1 {
            return Some(delim);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Fuzzy `Ctrl+Shift+O` Symbol Filter & Ranker
// ---------------------------------------------------------------------------

/// A symbol matched against a `Ctrl+Shift+O` fuzzy query, with score and matched char indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RankedSymbol<'a> {
    pub symbol: &'a DocumentSymbol,
    pub score: i32,
    /// Character indices within `symbol.name` that matched the query.
    pub match_positions: Vec<usize>,
}

/// Score a fuzzy subsequence `query` against `candidate`.
///
/// Returns `Some((score, matched_char_indices))` if every character of `query` appears in
/// `candidate` in order (case-insensitively), or `None` otherwise.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<(i32, Vec<usize>)> {
    let q_chars: Vec<char> = query.chars().collect();
    if q_chars.is_empty() {
        return Some((0, Vec::new()));
    }
    let c_chars: Vec<char> = candidate.chars().collect();
    if q_chars.len() > c_chars.len() {
        return None;
    }

    // Greedy best-match DP/backtracking over small symbol names:
    // Use greedy boundary-aware forward scan with exact/prefix bonuses.
    let mut positions = Vec::with_capacity(q_chars.len());
    let mut qi = 0usize;
    let mut score = 0i32;
    let mut prev_match: Option<usize> = None;

    for (ci, &cc) in c_chars.iter().enumerate() {
        if qi >= q_chars.len() {
            break;
        }
        let qc = q_chars[qi];
        if chars_eq_ci(qc, cc) {
            positions.push(ci);

            // Base match reward.
            score += 10;

            // Exact case match bonus.
            if qc == cc {
                score += 2;
            }

            // Start-of-symbol bonus.
            if ci == 0 {
                score += 25;
            } else {
                let prev = c_chars[ci - 1];
                // Word separator boundary (`_`, `-`, `.`, `:`, `/`, space) or camelCase boundary.
                if is_separator(prev) || (prev.is_lowercase() && cc.is_uppercase()) {
                    score += 18;
                }
            }

            // Consecutive match bonus vs gap penalty.
            if let Some(pm) = prev_match {
                if ci == pm + 1 {
                    score += 15;
                } else {
                    let gap = (ci - pm - 1) as i32;
                    score -= gap.min(12);
                }
            } else {
                // Leading offset penalty before first match.
                score -= (ci as i32).min(15);
            }

            prev_match = Some(ci);
            qi += 1;
        }
    }

    if qi != q_chars.len() {
        return None;
    }

    // Exact match and prefix bonuses.
    if q_chars.len() == c_chars.len() {
        score += 40;
    } else if positions.first() == Some(&0)
        && positions.windows(2).all(|w| w[1] == w[0] + 1)
    {
        score += 20;
    }

    // Mild length penalty so tighter matches rank above verbose ones.
    let extra = (c_chars.len() - q_chars.len()) as i32;
    score -= extra;

    Some((score, positions))
}

fn chars_eq_ci(a: char, b: char) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(&b)
    } else {
        a.to_lowercase().eq(b.to_lowercase())
    }
}

fn is_separator(c: char) -> bool {
    matches!(c, '_' | '-' | '.' | ':' | '/' | ' ')
}

/// Filter and rank `symbols` for `Ctrl+Shift+O` quick-outline navigation.
///
/// - An empty (or whitespace-only) `query` returns all symbols in document order.
/// - Non-empty queries filter by fuzzy subsequence match and sort by descending score,
///   breaking ties deterministically by `(line, col)`.
pub fn filter_symbols<'a>(symbols: &'a [DocumentSymbol], query: &str) -> Vec<RankedSymbol<'a>> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return symbols
            .iter()
            .map(|s| RankedSymbol {
                symbol: s,
                score: 0,
                match_positions: Vec::new(),
            })
            .collect();
    }

    let mut ranked: Vec<RankedSymbol<'a>> = symbols
        .iter()
        .filter_map(|sym| {
            let (score, match_positions) = fuzzy_score(trimmed, &sym.name)?;
            Some(RankedSymbol {
                symbol: sym,
                score,
                match_positions,
            })
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.symbol.line.cmp(&b.symbol.line))
            .then_with(|| a.symbol.col.cmp(&b.symbol.col))
    });
    ranked
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_rust_symbols_skips_comments_and_distinguishes_const_fn() {
        let src = r#"
// fn ignored_in_comment() {}
/*
struct IgnoredInBlock;
/* nested enum IgnoredNested {} */
*/
pub const MAX_ITEMS: usize = 64;
pub const fn compute_hash(x: u64) -> u64 { x }
pub(crate) struct Buffer<T> {
    data: Vec<T>,
}
enum Mode { Normal, Insert }
pub trait Renderable {
    fn draw(&self);
}
impl<T> Renderable for Buffer<T> {
    async fn draw(&self) {}
}
mod helpers;
"#;
        let syms = extract_symbols(SymbolLang::Rust, src);
        let summary: Vec<(SymbolKind, &str)> =
            syms.iter().map(|s| (s.kind, s.name.as_str())).collect();
        assert_eq!(
            summary,
            alloc::vec![
                (SymbolKind::Const, "MAX_ITEMS"),
                (SymbolKind::Function, "compute_hash"),
                (SymbolKind::Struct, "Buffer"),
                (SymbolKind::Enum, "Mode"),
                (SymbolKind::Trait, "Renderable"),
                (SymbolKind::Function, "draw"),
                (SymbolKind::Impl, "Renderable for Buffer<T>"),
                (SymbolKind::Function, "draw"),
                (SymbolKind::Module, "helpers"),
            ]
        );
        // Nested method inside trait/impl has depth 1.
        assert_eq!(syms[0].depth, 0);
        assert_eq!(syms[5].depth, 1);
        assert_eq!(syms[7].depth, 1);
    }

    #[test]
    fn extract_js_ts_symbols_functions_classes_and_arrows() {
        let src = r#"
// function ignored() {}
export async function fetchDocs(id: string) {}
export default class EditorView {
}
const add = (a: number, b: number): number => a + b;
let square = x => x * x;
export const loadAsync = async (uri: string) => { return uri; };
const notArrow = 42;
function* genSeq() { yield 1; }
"#;
        let syms = extract_symbols(SymbolLang::TypeScript, src);
        let summary: Vec<(SymbolKind, &str)> =
            syms.iter().map(|s| (s.kind, s.name.as_str())).collect();
        assert_eq!(
            summary,
            alloc::vec![
                (SymbolKind::Function, "fetchDocs"),
                (SymbolKind::Class, "EditorView"),
                (SymbolKind::ArrowFunction, "add"),
                (SymbolKind::ArrowFunction, "square"),
                (SymbolKind::ArrowFunction, "loadAsync"),
                (SymbolKind::Function, "genSeq"),
            ]
        );
    }

    #[test]
    fn extract_markdown_headings_ignores_fenced_code_blocks() {
        let src = "\
# Top Title
Intro paragraph.
## Architecture ##
```rust
# not a heading
## also ignored
```
### Sub Section
~~~sh
# shell comment
~~~
###### Deepest Level
";
        let syms = extract_symbols(SymbolLang::Markdown, src);
        let summary: Vec<(SymbolKind, &str, u8)> = syms
            .iter()
            .map(|s| (s.kind, s.name.as_str(), s.depth))
            .collect();
        assert_eq!(
            summary,
            alloc::vec![
                (SymbolKind::Heading(1), "Top Title", 0),
                (SymbolKind::Heading(2), "Architecture", 1),
                (SymbolKind::Heading(3), "Sub Section", 2),
                (SymbolKind::Heading(6), "Deepest Level", 5),
            ]
        );
    }

    #[test]
    fn extract_toml_tables_and_array_tables() {
        let src = r#"
# [commented.out]
[package]
name = "jot"
desc = """
[not.a.table]
"""

[dependencies.sex-textedit] # inline comment
path = "../../crates/sex-textedit"

[[bin]]
name = "jot"
"#;
        let syms = extract_symbols(SymbolLang::Toml, src);
        let summary: Vec<(SymbolKind, &str, u8)> = syms
            .iter()
            .map(|s| (s.kind, s.name.as_str(), s.depth))
            .collect();
        assert_eq!(
            summary,
            alloc::vec![
                (SymbolKind::Table, "package", 0),
                (SymbolKind::Table, "dependencies.sex-textedit", 1),
                (SymbolKind::ArrayTable, "bin", 0),
            ]
        );
    }

    #[test]
    fn fuzzy_filter_ranks_exact_prefix_boundary_over_loose_subsequence() {
        let src = r#"
fn publish_diagnostics_handler() {}
fn pd_helper() {}
fn parse_doc() {}
fn unrelated_symbol() {}
fn pd() {}
"#;
        let syms = extract_symbols(SymbolLang::Rust, src);

        // Empty query returns all symbols in document order.
        let all = filter_symbols(&syms, "");
        assert_eq!(all.len(), 5);
        assert_eq!(all[0].symbol.name, "publish_diagnostics_handler");

        // Query "pd" matches `pd` (exact) > `pd_helper` (prefix) > `parse_doc` / `publish_diagnostics_handler` (word-boundary),
        // and excludes `unrelated_symbol`.
        let ranked = filter_symbols(&syms, "pd");
        let names: Vec<&str> = ranked.iter().map(|r| r.symbol.name.as_str()).collect();
        assert!(!names.contains(&"unrelated_symbol"));
        assert_eq!(names[0], "pd");
        assert_eq!(names[1], "pd_helper");
        assert_eq!(ranked[0].match_positions, alloc::vec![0, 1]);

        // Path inference check.
        assert_eq!(SymbolLang::from_path(b"apps/jot/src/main.rs"), Some(SymbolLang::Rust));
        assert_eq!(SymbolLang::from_path(b"index.tsx"), Some(SymbolLang::TypeScript));
        assert_eq!(SymbolLang::from_path(b"README.md"), Some(SymbolLang::Markdown));
        assert_eq!(SymbolLang::from_path(b"Cargo.toml"), Some(SymbolLang::Toml));
        assert_eq!(SymbolLang::from_path(b"notes.txt"), None);
    }
}
