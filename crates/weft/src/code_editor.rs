// SPDX-License-Identifier: GPL-3.0-only
//! Multi-cursor code editor model with a piece-table text buffer, incremental
//! line index, deterministic cursor/selection merging, auto-indent, bracket
//! matching, line-number gutter metrics, coalesced undo/redo transactions, and
//! lightweight syntax tokenization for Rust, JavaScript, JSON, and TOML.

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Default undo/redo coalescing window in milliseconds for consecutive typing
/// or deletion edits.
pub const DEFAULT_COALESCE_WINDOW_MS: u64 = 500;

/// Maximum number of undo transactions retained by default.
pub const DEFAULT_MAX_UNDO_HISTORY: usize = 256;

/// Source backing buffer for a [`Piece`] inside [`PieceTable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PieceSource {
    Original,
    Add,
}

/// A contiguous slice of either the immutable original buffer or the
/// append-only add buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Piece {
    source: PieceSource,
    start: usize,
    len: usize,
}

/// Piece-table text buffer with an incrementally maintained line-start index.
///
/// All byte offsets are guaranteed to lie on UTF-8 character boundaries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PieceTable {
    original: String,
    add: String,
    pieces: Vec<Piece>,
    total_len: usize,
    /// Byte offset of the start of each line. Always non-empty (`line_starts[0] == 0`).
    line_starts: Vec<usize>,
}

impl Default for PieceTable {
    fn default() -> Self {
        Self::new("")
    }
}

impl PieceTable {
    /// Creates a new piece table seeded with `initial`.
    pub fn new(initial: &str) -> Self {
        let mut pieces = Vec::new();
        if !initial.is_empty() {
            pieces.push(Piece {
                source: PieceSource::Original,
                start: 0,
                len: initial.len(),
            });
        }
        let mut line_starts = vec![0];
        for (idx, b) in initial.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(idx + 1);
            }
        }
        Self {
            original: String::from(initial),
            add: String::new(),
            pieces,
            total_len: initial.len(),
            line_starts,
        }
    }

    /// Total byte length of the document.
    pub fn len(&self) -> usize {
        self.total_len
    }

    /// Returns `true` when the document is empty.
    pub fn is_empty(&self) -> bool {
        self.total_len == 0
    }

    /// Number of pieces currently in the table.
    pub fn piece_count(&self) -> usize {
        self.pieces.len()
    }

    /// Number of lines in the document (always at least 1).
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Byte start offset of `line` (0-based), if in range.
    pub fn line_start(&self, line: usize) -> Option<usize> {
        self.line_starts.get(line).copied()
    }

    /// Byte range `(start, end)` of `line` (0-based), excluding any trailing `\n`.
    pub fn line_range(&self, line: usize) -> Option<(usize, usize)> {
        let start = *self.line_starts.get(line)?;
        let end_with_nl = self
            .line_starts
            .get(line + 1)
            .copied()
            .unwrap_or(self.total_len);
        let end = if end_with_nl > start && self.byte_at(end_with_nl - 1) == Some(b'\n') {
            end_with_nl - 1
        } else {
            end_with_nl
        };
        Some((start, end))
    }

    /// Returns the text of 0-based `line` without its trailing `\n`.
    pub fn line_text(&self, line: usize) -> Option<String> {
        let (start, end) = self.line_range(line)?;
        Some(self.slice(start, end))
    }

    /// Materializes the entire document into a [`String`].
    pub fn text(&self) -> String {
        let mut out = String::with_capacity(self.total_len);
        for piece in &self.pieces {
            out.push_str(self.piece_str(*piece));
        }
        out
    }

    /// Materializes byte range `start..end` into a [`String`].
    pub fn slice(&self, start: usize, end: usize) -> String {
        let start = start.min(self.total_len);
        let end = end.min(self.total_len);
        if start >= end {
            return String::new();
        }
        let mut out = String::with_capacity(end - start);
        let mut pos = 0;
        for piece in &self.pieces {
            let p_end = pos + piece.len;
            if p_end <= start {
                pos = p_end;
                continue;
            }
            if pos >= end {
                break;
            }
            let local_start = start.saturating_sub(pos);
            let local_end = (end - pos).min(piece.len);
            let s = self.piece_str(*piece);
            out.push_str(&s[local_start..local_end]);
            pos = p_end;
        }
        out
    }

    /// Returns the byte at `offset`, if in bounds.
    pub fn byte_at(&self, offset: usize) -> Option<u8> {
        if offset >= self.total_len {
            return None;
        }
        let mut pos = 0;
        for piece in &self.pieces {
            let p_end = pos + piece.len;
            if offset < p_end {
                let s = self.piece_str(*piece);
                return s.as_bytes().get(offset - pos).copied();
            }
            pos = p_end;
        }
        None
    }

    /// Returns the UTF-8 character starting at `offset`, if in bounds.
    pub fn char_at(&self, offset: usize) -> Option<char> {
        if offset >= self.total_len {
            return None;
        }
        let end = (offset + 4).min(self.total_len);
        let mut buf = [0u8; 4];
        let mut len = 0;
        for i in offset..end {
            if let Some(b) = self.byte_at(i) {
                buf[len] = b;
                len += 1;
            }
        }
        for take in 1..=len {
            if let Ok(s) = core::str::from_utf8(&buf[..take]) {
                return s.chars().next();
            }
        }
        None
    }

    /// Clamps `offset` to the nearest valid UTF-8 character boundary at or before `offset`.
    pub fn clamp_char_boundary(&self, offset: usize) -> usize {
        let mut pos = offset.min(self.total_len);
        while pos > 0 && pos < self.total_len {
            if let Some(b) = self.byte_at(pos) {
                // UTF-8 continuation bytes have top two bits `10`.
                if (b & 0b1100_0000) != 0b1000_0000 {
                    break;
                }
            }
            pos -= 1;
        }
        pos
    }

    /// Returns the previous UTF-8 character boundary strictly before `offset` (or `0`).
    pub fn prev_char_boundary(&self, offset: usize) -> usize {
        let offset = self.clamp_char_boundary(offset);
        if offset == 0 {
            return 0;
        }
        let mut pos = offset - 1;
        while pos > 0 {
            if let Some(b) = self.byte_at(pos) {
                if (b & 0b1100_0000) != 0b1000_0000 {
                    break;
                }
            }
            pos -= 1;
        }
        pos
    }

    /// Returns the next UTF-8 character boundary strictly after `offset` (or `len()`).
    pub fn next_char_boundary(&self, offset: usize) -> usize {
        let offset = self.clamp_char_boundary(offset);
        if offset >= self.total_len {
            return self.total_len;
        }
        let step = self.char_at(offset).map_or(1, char::len_utf8);
        (offset + step).min(self.total_len)
    }

    /// Converts a byte offset into 0-based `(line, char_column)`.
    pub fn offset_to_line_col(&self, offset: usize) -> (usize, usize) {
        let offset = self.clamp_char_boundary(offset);
        let line = self
            .line_starts
            .partition_point(|&start| start <= offset)
            .saturating_sub(1);
        let line_start = self.line_starts[line];
        let prefix = self.slice(line_start, offset);
        (line, prefix.chars().count())
    }

    /// Converts 0-based `(line, char_column)` into a clamped byte offset.
    pub fn line_col_to_offset(&self, line: usize, col: usize) -> usize {
        let line = line.min(self.line_starts.len().saturating_sub(1));
        let (start, end) = self.line_range(line).unwrap_or((0, 0));
        let text = self.slice(start, end);
        let mut byte_col = text.len();
        for (char_idx, (byte_idx, _)) in text.char_indices().enumerate() {
            if char_idx == col {
                byte_col = byte_idx;
                break;
            }
        }
        start + byte_col
    }

    /// Inserts `text` at byte `offset` (clamped to a char boundary).
    pub fn insert(&mut self, offset: usize, text: &str) {
        if text.is_empty() {
            return;
        }
        let offset = self.clamp_char_boundary(offset);
        let add_start = self.add.len();
        self.add.push_str(text);
        let new_piece = Piece {
            source: PieceSource::Add,
            start: add_start,
            len: text.len(),
        };

        if self.pieces.is_empty() {
            self.pieces.push(new_piece);
        } else {
            let mut pos = 0;
            let mut inserted = false;
            for idx in 0..self.pieces.len() {
                let p = self.pieces[idx];
                let p_end = pos + p.len;
                if offset == pos {
                    if idx > 0 {
                        let prev = &mut self.pieces[idx - 1];
                        if prev.source == PieceSource::Add && prev.start + prev.len == add_start {
                            prev.len += new_piece.len;
                            inserted = true;
                            break;
                        }
                    }
                    self.pieces.insert(idx, new_piece);
                    inserted = true;
                    break;
                } else if offset < p_end {
                    let left_len = offset - pos;
                    let right_len = p.len - left_len;
                    let left = Piece {
                        source: p.source,
                        start: p.start,
                        len: left_len,
                    };
                    let right = Piece {
                        source: p.source,
                        start: p.start + left_len,
                        len: right_len,
                    };
                    self.pieces[idx] = left;
                    self.pieces.insert(idx + 1, new_piece);
                    self.pieces.insert(idx + 2, right);
                    inserted = true;
                    break;
                }
                pos = p_end;
            }
            if !inserted {
                if let Some(last) = self.pieces.last_mut() {
                    if last.source == PieceSource::Add && last.start + last.len == add_start {
                        last.len += new_piece.len;
                    } else {
                        self.pieces.push(new_piece);
                    }
                } else {
                    self.pieces.push(new_piece);
                }
            }
        }

        self.total_len += text.len();

        // Incrementally update line_starts.
        let delta = text.len();
        let insert_at = self.line_starts.partition_point(|&s| s <= offset);
        for s in &mut self.line_starts[insert_at..] {
            *s += delta;
        }
        let mut added_lines = Vec::new();
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                added_lines.push(offset + i + 1);
            }
        }
        if !added_lines.is_empty() {
            self.line_starts
                .splice(insert_at..insert_at, added_lines.into_iter());
        }
    }

    /// Deletes byte range `start..end` (clamped to char boundaries) and returns the removed text.
    pub fn delete(&mut self, start: usize, end: usize) -> String {
        let start = self.clamp_char_boundary(start);
        let end = self.clamp_char_boundary(end);
        if start >= end {
            return String::new();
        }
        let removed = self.slice(start, end);
        let mut next_pieces = Vec::with_capacity(self.pieces.len() + 1);
        let mut pos = 0;
        for piece in &self.pieces {
            let p_end = pos + piece.len;
            if p_end <= start || pos >= end {
                next_pieces.push(*piece);
            } else {
                if pos < start {
                    next_pieces.push(Piece {
                        source: piece.source,
                        start: piece.start,
                        len: start - pos,
                    });
                }
                if p_end > end {
                    let cut = end - pos;
                    next_pieces.push(Piece {
                        source: piece.source,
                        start: piece.start + cut,
                        len: p_end - end,
                    });
                }
            }
            pos = p_end;
        }
        self.pieces = next_pieces;
        let delta = end - start;
        self.total_len -= delta;

        // Incrementally update line_starts:
        // Any line start strictly inside `(start, end]` belonged to a deleted '\n'.
        let remove_from = self.line_starts.partition_point(|&s| s <= start);
        let remove_to = self.line_starts.partition_point(|&s| s <= end);
        if remove_from < remove_to {
            self.line_starts.drain(remove_from..remove_to);
        }
        for s in &mut self.line_starts[remove_from..] {
            *s -= delta;
        }

        removed
    }

    fn piece_str(&self, piece: Piece) -> &str {
        match piece.source {
            PieceSource::Original => &self.original[piece.start..piece.start + piece.len],
            PieceSource::Add => &self.add[piece.start..piece.start + piece.len],
        }
    }
}

/// A single caret or selection range in byte offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    /// Fixed end of a selection (equal to `head` when nothing is selected).
    pub anchor: usize,
    /// Active caret end of a selection.
    pub head: usize,
}

impl Cursor {
    /// Creates a collapsed caret at `offset`.
    pub const fn caret(offset: usize) -> Self {
        Self {
            anchor: offset,
            head: offset,
        }
    }

    /// Creates a selection from `anchor` to `head`.
    pub const fn selection(anchor: usize, head: usize) -> Self {
        Self { anchor, head }
    }

    /// Lower byte offset of the selection.
    pub fn start(self) -> usize {
        self.anchor.min(self.head)
    }

    /// Upper byte offset of the selection.
    pub fn end(self) -> usize {
        self.anchor.max(self.head)
    }

    /// Returns `true` if this cursor has no selected range.
    pub fn is_empty(self) -> bool {
        self.anchor == self.head
    }

    /// Returns `true` if `head < anchor`.
    pub fn is_reversed(self) -> bool {
        self.head < self.anchor
    }
}

/// Supported bracket delimiter pairs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BracketKind {
    Paren,
    Bracket,
    Brace,
}

impl BracketKind {
    /// Opening character for this bracket kind.
    pub const fn open_char(self) -> char {
        match self {
            BracketKind::Paren => '(',
            BracketKind::Bracket => '[',
            BracketKind::Brace => '{',
        }
    }

    /// Closing character for this bracket kind.
    pub const fn close_char(self) -> char {
        match self {
            BracketKind::Paren => ')',
            BracketKind::Bracket => ']',
            BracketKind::Brace => '}',
        }
    }

    fn from_open(c: char) -> Option<Self> {
        match c {
            '(' => Some(BracketKind::Paren),
            '[' => Some(BracketKind::Bracket),
            '{' => Some(BracketKind::Brace),
            _ => None,
        }
    }

    fn from_close(c: char) -> Option<Self> {
        match c {
            ')' => Some(BracketKind::Paren),
            ']' => Some(BracketKind::Bracket),
            '}' => Some(BracketKind::Brace),
            _ => None,
        }
    }
}

/// Matched opening and closing bracket byte offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BracketMatch {
    pub open: usize,
    pub close: usize,
    pub kind: BracketKind,
}

/// Incremental line-number gutter metrics.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GutterMetrics {
    pub line_count: usize,
    pub digits: usize,
    pub digit_width: f32,
    pub padding_x: f32,
    pub width: f32,
    pub line_height: f32,
    pub first_visible_line: usize,
    pub last_visible_line: usize,
}

impl GutterMetrics {
    /// Computes gutter metrics for the given line count, typography, and viewport.
    pub fn compute(
        line_count: usize,
        min_digits: usize,
        digit_width: f32,
        padding_x: f32,
        line_height: f32,
        scroll_y: f32,
        viewport_height: f32,
    ) -> Self {
        let line_count = line_count.max(1);
        let digits = decimal_digits(line_count).max(min_digits.max(1));
        let width = (digits as f32) * digit_width + 2.0 * padding_x;
        let safe_lh = if line_height > 0.0 { line_height } else { 1.0 };
        let scroll = if scroll_y > 0.0 { scroll_y } else { 0.0 };
        let vp = if viewport_height > 0.0 {
            viewport_height
        } else {
            0.0
        };
        let first_visible = (libm::floorf(scroll / safe_lh) as usize).min(line_count - 1);
        let visible_rows = libm::ceilf((scroll + vp) / safe_lh) as usize;
        let last_visible = visible_rows
            .saturating_sub(1)
            .max(first_visible)
            .min(line_count - 1);
        Self {
            line_count,
            digits,
            digit_width,
            padding_x,
            width,
            line_height: safe_lh,
            first_visible_line: first_visible,
            last_visible_line: last_visible,
        }
    }

    /// Incrementally updates `line_count`, `digits`, `width`, and clamps visible lines.
    pub fn update_line_count(&mut self, line_count: usize, min_digits: usize) {
        let line_count = line_count.max(1);
        if self.line_count != line_count {
            self.line_count = line_count;
            let digits = decimal_digits(line_count).max(min_digits.max(1));
            if digits != self.digits {
                self.digits = digits;
                self.width = (digits as f32) * self.digit_width + 2.0 * self.padding_x;
            }
            self.first_visible_line = self.first_visible_line.min(line_count - 1);
            self.last_visible_line = self.last_visible_line.min(line_count - 1);
        }
    }
}

fn decimal_digits(mut n: usize) -> usize {
    let mut d = 1;
    while n >= 10 {
        n /= 10;
        d += 1;
    }
    d
}

/// Language grammar used by the lightweight syntax lexer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Language {
    #[default]
    Plain,
    Rust,
    JavaScript,
    Json,
    Toml,
}

/// Token classification emitted by [`tokenize`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Keyword,
    String,
    Comment,
    Number,
    Ident,
    Punct,
}

/// Byte span and classification for a single syntax token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenSpan {
    pub start: usize,
    pub end: usize,
    pub kind: TokenKind,
}

/// Tokenizes `source` according to `language` into non-overlapping byte spans.
pub fn tokenize(language: Language, source: &str) -> Vec<TokenSpan> {
    let mut out = Vec::new();
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let b = bytes[i];

        // Skip whitespace.
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // Line comments: `//` (Rust, JS) or `#` (TOML).
        if matches!(language, Language::Rust | Language::JavaScript)
            && b == b'/'
            && i + 1 < len
            && bytes[i + 1] == b'/'
        {
            let start = i;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            out.push(TokenSpan {
                start,
                end: i,
                kind: TokenKind::Comment,
            });
            continue;
        }

        if language == Language::Toml && b == b'#' {
            let start = i;
            i += 1;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            out.push(TokenSpan {
                start,
                end: i,
                kind: TokenKind::Comment,
            });
            continue;
        }

        // Block comments: `/* ... */` (nested in Rust, non-nested in JS).
        if matches!(language, Language::Rust | Language::JavaScript)
            && b == b'/'
            && i + 1 < len
            && bytes[i + 1] == b'*'
        {
            let start = i;
            i += 2;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if language == Language::Rust
                    && bytes[i] == b'/'
                    && i + 1 < len
                    && bytes[i + 1] == b'*'
                {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            out.push(TokenSpan {
                start,
                end: i,
                kind: TokenKind::Comment,
            });
            continue;
        }

        // Rust raw strings: `r"..."`, `r#"..."#`.
        if language == Language::Rust && b == b'r' {
            let mut j = i + 1;
            while j < len && bytes[j] == b'#' {
                j += 1;
            }
            if j < len && bytes[j] == b'"' {
                let hashes = j - (i + 1);
                let start = i;
                i = j + 1;
                while i < len {
                    if bytes[i] == b'"' {
                        let mut k = i + 1;
                        let mut matched = 0;
                        while matched < hashes && k < len && bytes[k] == b'#' {
                            matched += 1;
                            k += 1;
                        }
                        if matched == hashes {
                            i = k;
                            break;
                        }
                    }
                    i += 1;
                }
                out.push(TokenSpan {
                    start,
                    end: i,
                    kind: TokenKind::String,
                });
                continue;
            }
        }

        // TOML multiline strings `"""..."""` or `'''...'''`.
        if language == Language::Toml
            && (b == b'"' || b == b'\'')
            && i + 2 < len
            && bytes[i + 1] == b
            && bytes[i + 2] == b
        {
            let quote = b;
            let start = i;
            i += 3;
            while i < len {
                if quote == b'"' && bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if i + 2 < len
                    && bytes[i] == quote
                    && bytes[i + 1] == quote
                    && bytes[i + 2] == quote
                {
                    i += 3;
                    break;
                }
                i += 1;
            }
            out.push(TokenSpan {
                start,
                end: i,
                kind: TokenKind::String,
            });
            continue;
        }

        // Quoted strings: `"..."` (all non-Plain), `'...'` (JS, TOML), `` `...` `` (JS).
        let is_string_delim = match language {
            Language::Plain => false,
            Language::Rust | Language::Json => b == b'"',
            Language::JavaScript => b == b'"' || b == b'\'' || b == b'`',
            Language::Toml => b == b'"' || b == b'\'',
        };
        if is_string_delim {
            let quote = b;
            let start = i;
            i += 1;
            let allows_escape = !(language == Language::Toml && quote == b'\'');
            while i < len {
                if allows_escape && bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(TokenSpan {
                start,
                end: i,
                kind: TokenKind::String,
            });
            continue;
        }

        // Rust char literal vs lifetime `'a`.
        if language == Language::Rust && b == b'\'' {
            let start = i;
            if i + 2 < len && bytes[i + 1] == b'\\' {
                let mut j = i + 2;
                while j < len && bytes[j] != b'\'' && bytes[j] != b'\n' {
                    j += 1;
                }
                if j < len && bytes[j] == b'\'' {
                    i = j + 1;
                    out.push(TokenSpan {
                        start,
                        end: i,
                        kind: TokenKind::String,
                    });
                    continue;
                }
            } else if i + 1 < len {
                if let Some(ch) = source[i + 1..].chars().next() {
                    let after = i + 1 + ch.len_utf8();
                    if after < len && bytes[after] == b'\'' {
                        i = after + 1;
                        out.push(TokenSpan {
                            start,
                            end: i,
                            kind: TokenKind::String,
                        });
                        continue;
                    }
                }
            }
        }

        // Numbers (including negative numbers in JSON when `-` precedes a digit).
        let is_neg_json_num =
            language == Language::Json && b == b'-' && i + 1 < len && bytes[i + 1].is_ascii_digit();
        if b.is_ascii_digit() || is_neg_json_num {
            let start = i;
            if is_neg_json_num {
                i += 1;
            }
            if bytes[i] == b'0'
                && i + 1 < len
                && matches!(bytes[i + 1], b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
            {
                i += 2;
                while i < len && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                    i += 1;
                }
            } else {
                while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
                if i + 1 < len && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                    i += 1;
                    while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        i += 1;
                    }
                }
                if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
                    let exp_pos = i;
                    i += 1;
                    if i < len && (bytes[i] == b'+' || bytes[i] == b'-') {
                        i += 1;
                    }
                    if i < len && bytes[i].is_ascii_digit() {
                        while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                            i += 1;
                        }
                    } else {
                        i = exp_pos;
                    }
                }
            }
            // Optional Rust numeric type suffix (e.g. `u32`, `f64`, `usize`).
            if language == Language::Rust && i < len && bytes[i].is_ascii_alphabetic() {
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            out.push(TokenSpan {
                start,
                end: i,
                kind: TokenKind::Number,
            });
            continue;
        }

        // Identifiers & keywords.
        let ch = source[i..].chars().next().unwrap_or('\0');
        let is_ident_start = ch.is_alphabetic()
            || ch == '_'
            || (language == Language::JavaScript && ch == '$');
        if is_ident_start {
            let start = i;
            i += ch.len_utf8();
            while i < len {
                let next_ch = source[i..].chars().next().unwrap_or('\0');
                let cont = next_ch.is_alphanumeric()
                    || next_ch == '_'
                    || (language == Language::JavaScript && next_ch == '$')
                    || (language == Language::Toml && next_ch == '-');
                if !cont {
                    break;
                }
                i += next_ch.len_utf8();
            }
            let word = &source[start..i];
            let kind = if is_keyword(language, word) {
                TokenKind::Keyword
            } else {
                TokenKind::Ident
            };
            out.push(TokenSpan { start, end: i, kind });
            continue;
        }

        // Punctuation (single character).
        let start = i;
        i += ch.len_utf8();
        out.push(TokenSpan {
            start,
            end: i,
            kind: TokenKind::Punct,
        });
    }

    out
}

fn is_keyword(language: Language, word: &str) -> bool {
    match language {
        Language::Plain => false,
        Language::Rust => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "const"
                | "continue"
                | "crate"
                | "dyn"
                | "else"
                | "enum"
                | "extern"
                | "false"
                | "fn"
                | "for"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "ref"
                | "return"
                | "self"
                | "Self"
                | "static"
                | "struct"
                | "super"
                | "trait"
                | "true"
                | "type"
                | "unsafe"
                | "use"
                | "where"
                | "while"
        ),
        Language::JavaScript => matches!(
            word,
            "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "debugger"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "export"
                | "extends"
                | "false"
                | "finally"
                | "for"
                | "from"
                | "function"
                | "if"
                | "import"
                | "in"
                | "instanceof"
                | "let"
                | "new"
                | "null"
                | "of"
                | "return"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "typeof"
                | "undefined"
                | "var"
                | "void"
                | "while"
                | "yield"
        ),
        Language::Json => matches!(word, "true" | "false" | "null"),
        Language::Toml => matches!(word, "true" | "false"),
    }
}

/// Coalescing category for undo transactions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditGroupKind {
    Typing,
    Delete,
    Other,
}

/// One atomic text replacement inside a [`Transaction`].
#[derive(Clone, Debug, PartialEq, Eq)]
struct AtomicChange {
    /// Byte offset where the change occurred (in the buffer state immediately before this change).
    offset: usize,
    removed: String,
    inserted: String,
}

/// One undoable/redoable batch of edits (potentially spanning multiple cursors).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Transaction {
    changes: Vec<AtomicChange>,
    cursors_before: Vec<Cursor>,
    cursors_after: Vec<Cursor>,
    group: EditGroupKind,
    timestamp_ms: u64,
}

/// Indentation settings used by [`CodeEditorModel::insert_newline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndentConfig {
    pub tab_width: usize,
    pub use_tabs: bool,
}

impl Default for IndentConfig {
    fn default() -> Self {
        Self {
            tab_width: 4,
            use_tabs: false,
        }
    }
}

/// Multi-cursor code editor model backed by [`PieceTable`].
#[derive(Clone, Debug)]
pub struct CodeEditorModel {
    buffer: PieceTable,
    cursors: Vec<Cursor>,
    language: Language,
    indent: IndentConfig,
    gutter: GutterMetrics,
    min_gutter_digits: usize,
    undo_stack: Vec<Transaction>,
    redo_stack: Vec<Transaction>,
    coalesce_window_ms: u64,
    max_undo_history: usize,
    coalesce_open: bool,
}

impl Default for CodeEditorModel {
    fn default() -> Self {
        Self::new("", Language::Plain)
    }
}

impl CodeEditorModel {
    /// Creates a new editor model initialized with `text` and `language`.
    pub fn new(text: &str, language: Language) -> Self {
        let buffer = PieceTable::new(text);
        let min_gutter_digits = 2;
        let gutter = GutterMetrics::compute(
            buffer.line_count(),
            min_gutter_digits,
            8.0,
            6.0,
            20.0,
            0.0,
            400.0,
        );
        Self {
            buffer,
            cursors: vec![Cursor::caret(0)],
            language,
            indent: IndentConfig::default(),
            gutter,
            min_gutter_digits,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            coalesce_window_ms: DEFAULT_COALESCE_WINDOW_MS,
            max_undo_history: DEFAULT_MAX_UNDO_HISTORY,
            coalesce_open: false,
        }
    }

    /// Underlying piece-table buffer.
    pub fn buffer(&self) -> &PieceTable {
        &self.buffer
    }

    /// Full document text.
    pub fn text(&self) -> String {
        self.buffer.text()
    }

    /// Total byte length of the document.
    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    /// Returns `true` when the document is empty.
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Number of lines in the document.
    pub fn line_count(&self) -> usize {
        self.buffer.line_count()
    }

    /// Returns the text of 0-based `line` without trailing `\n`.
    pub fn line_text(&self, line: usize) -> Option<String> {
        self.buffer.line_text(line)
    }

    /// Active syntax language.
    pub fn language(&self) -> Language {
        self.language
    }

    /// Changes the active syntax language.
    pub fn set_language(&mut self, language: Language) {
        self.language = language;
    }

    /// Active indentation configuration.
    pub fn indent_config(&self) -> IndentConfig {
        self.indent
    }

    /// Updates indentation configuration.
    pub fn set_indent_config(&mut self, indent: IndentConfig) {
        self.indent = indent;
    }

    /// Sets the undo coalescing window in milliseconds.
    pub fn set_coalesce_window_ms(&mut self, ms: u64) {
        self.coalesce_window_ms = ms;
    }

    /// Current incremental gutter metrics.
    pub fn gutter_metrics(&self) -> GutterMetrics {
        self.gutter
    }

    /// Updates gutter typography/viewport metrics.
    pub fn configure_gutter(
        &mut self,
        min_digits: usize,
        digit_width: f32,
        padding_x: f32,
        line_height: f32,
        scroll_y: f32,
        viewport_height: f32,
    ) {
        self.min_gutter_digits = min_digits.max(1);
        self.gutter = GutterMetrics::compute(
            self.buffer.line_count(),
            self.min_gutter_digits,
            digit_width,
            padding_x,
            line_height,
            scroll_y,
            viewport_height,
        );
    }

    /// Active cursors, always non-empty, sorted deterministically, and non-overlapping.
    pub fn cursors(&self) -> &[Cursor] {
        &self.cursors
    }

    /// Replaces all cursors with a single caret/selection.
    pub fn set_cursor(&mut self, cursor: Cursor) {
        self.cursors.clear();
        self.cursors.push(self.clamp_cursor(cursor));
        self.coalesce_open = false;
    }

    /// Adds an additional cursor/selection and deterministically merges overlaps.
    pub fn add_cursor(&mut self, cursor: Cursor) {
        self.cursors.push(self.clamp_cursor(cursor));
        self.merge_cursors();
        self.coalesce_open = false;
    }

    /// Adds a caret at 0-based `(line, char_col)` and merges duplicates.
    pub fn add_cursor_at_line_col(&mut self, line: usize, col: usize) {
        let offset = self.buffer.line_col_to_offset(line, col);
        self.add_cursor(Cursor::caret(offset));
    }

    /// Collapses back to the first cursor.
    pub fn clear_extra_cursors(&mut self) {
        if self.cursors.len() > 1 {
            self.cursors.truncate(1);
            self.coalesce_open = false;
        }
    }

    /// Selects the entire document with a single cursor.
    pub fn select_all(&mut self) {
        self.cursors.clear();
        self.cursors.push(Cursor::selection(0, self.buffer.len()));
        self.coalesce_open = false;
    }

    /// Forces the next edit to start a new undo transaction instead of coalescing.
    pub fn break_undo_group(&mut self) {
        self.coalesce_open = false;
    }

    /// Number of transactions currently on the undo stack.
    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    /// Number of transactions currently on the redo stack.
    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    /// Deterministically sorts cursors by `(start, end)` and merges any
    /// overlapping or touching selections (and duplicate carets).
    pub fn merge_cursors(&mut self) {
        if self.cursors.is_empty() {
            self.cursors.push(Cursor::caret(0));
            return;
        }
        for c in &mut self.cursors {
            c.anchor = self.buffer.clamp_char_boundary(c.anchor);
            c.head = self.buffer.clamp_char_boundary(c.head);
        }
        self.cursors
            .sort_by_key(|c| (c.start(), c.end(), c.anchor, c.head));

        let mut merged: Vec<Cursor> = Vec::with_capacity(self.cursors.len());
        for c in self.cursors.iter().copied() {
            if let Some(last) = merged.last_mut() {
                let last_start = last.start();
                let last_end = last.end();
                let cur_start = c.start();
                let cur_end = c.end();

                // Merge when duplicate caret, caret inside selection, or overlapping/touching selections.
                let overlaps = if last.is_empty() && c.is_empty() {
                    last_start == cur_start
                } else {
                    cur_start <= last_end
                };

                if overlaps {
                    let new_start = last_start.min(cur_start);
                    let new_end = last_end.max(cur_end);
                    if last.is_reversed() && c.is_reversed() {
                        *last = Cursor::selection(new_end, new_start);
                    } else {
                        *last = Cursor::selection(new_start, new_end);
                    }
                    continue;
                }
            }
            merged.push(c);
        }
        self.cursors = merged;
    }

    /// Inserts `text` at every cursor (replacing any active selections).
    pub fn insert(&mut self, text: &str, timestamp_ms: u64) -> bool {
        if text.is_empty() && self.cursors.iter().all(|c| c.is_empty()) {
            return false;
        }
        let is_single_char_typing = text.chars().count() == 1
            && text != "\n"
            && text != "\r"
            && self.cursors.iter().all(|c| c.is_empty());
        let group = if is_single_char_typing {
            EditGroupKind::Typing
        } else {
            EditGroupKind::Other
        };
        let replacements: Vec<(usize, usize, String)> = self
            .cursors
            .iter()
            .map(|c| (c.start(), c.end(), String::from(text)))
            .collect();
        self.apply_batch_edits(replacements, group, timestamp_ms)
    }

    /// Inserts a newline with auto-indentation at every cursor.
    ///
    /// Preserves the current line's leading indentation and adds one extra
    /// indent level when the character before the caret (ignoring trailing
    /// spaces/tabs) is `{`, `(`, `[`, or `:`.
    pub fn insert_newline(&mut self, timestamp_ms: u64) -> bool {
        let indent_unit = if self.indent.use_tabs {
            String::from("\t")
        } else {
            " ".repeat(self.indent.tab_width)
        };

        let mut replacements = Vec::with_capacity(self.cursors.len());
        for c in &self.cursors {
            let start = c.start();
            let end = c.end();
            let (line, _) = self.buffer.offset_to_line_col(start);
            let line_start = self.buffer.line_start(line).unwrap_or(0);
            let before_caret = self.buffer.slice(line_start, start);
            let leading: String = before_caret
                .chars()
                .take_while(|ch| *ch == ' ' || *ch == '\t')
                .collect();
            let trimmed = before_caret.trim_end_matches([' ', '\t']);
            let opens_block = trimmed
                .chars()
                .last()
                .is_some_and(|ch| matches!(ch, '{' | '(' | '[' | ':'));

            let mut ins = String::with_capacity(1 + leading.len() + indent_unit.len());
            ins.push('\n');
            ins.push_str(&leading);
            if opens_block {
                ins.push_str(&indent_unit);
            }
            replacements.push((start, end, ins));
        }

        self.apply_batch_edits(replacements, EditGroupKind::Other, timestamp_ms)
    }

    /// Performs backspace at every cursor (deletes selection if non-empty,
    /// otherwise deletes the character immediately preceding the caret).
    pub fn backspace(&mut self, timestamp_ms: u64) -> bool {
        let mut replacements = Vec::with_capacity(self.cursors.len());
        let mut any_change = false;
        for c in &self.cursors {
            if !c.is_empty() {
                replacements.push((c.start(), c.end(), String::new()));
                any_change = true;
            } else if c.head > 0 {
                let prev = self.buffer.prev_char_boundary(c.head);
                replacements.push((prev, c.head, String::new()));
                any_change = true;
            } else {
                replacements.push((0, 0, String::new()));
            }
        }
        if !any_change {
            return false;
        }
        self.apply_batch_edits(replacements, EditGroupKind::Delete, timestamp_ms)
    }

    /// Performs forward delete at every cursor (deletes selection if non-empty,
    /// otherwise deletes the character immediately after the caret).
    pub fn delete_forward(&mut self, timestamp_ms: u64) -> bool {
        let mut replacements = Vec::with_capacity(self.cursors.len());
        let mut any_change = false;
        let doc_len = self.buffer.len();
        for c in &self.cursors {
            if !c.is_empty() {
                replacements.push((c.start(), c.end(), String::new()));
                any_change = true;
            } else if c.head < doc_len {
                let next = self.buffer.next_char_boundary(c.head);
                replacements.push((c.head, next, String::new()));
                any_change = true;
            } else {
                replacements.push((doc_len, doc_len, String::new()));
            }
        }
        if !any_change {
            return false;
        }
        self.apply_batch_edits(replacements, EditGroupKind::Delete, timestamp_ms)
    }

    /// Undoes the most recent transaction, restoring document text and cursors.
    pub fn undo(&mut self) -> bool {
        let Some(tx) = self.undo_stack.pop() else {
            return false;
        };
        for change in tx.changes.iter().rev() {
            if !change.inserted.is_empty() {
                self.buffer
                    .delete(change.offset, change.offset + change.inserted.len());
            }
            if !change.removed.is_empty() {
                self.buffer.insert(change.offset, &change.removed);
            }
        }
        self.cursors = tx.cursors_before.clone();
        self.merge_cursors();
        self.gutter
            .update_line_count(self.buffer.line_count(), self.min_gutter_digits);
        self.redo_stack.push(tx);
        self.coalesce_open = false;
        true
    }

    /// Reapplies the most recently undone transaction.
    pub fn redo(&mut self) -> bool {
        let Some(tx) = self.redo_stack.pop() else {
            return false;
        };
        for change in &tx.changes {
            if !change.removed.is_empty() {
                self.buffer
                    .delete(change.offset, change.offset + change.removed.len());
            }
            if !change.inserted.is_empty() {
                self.buffer.insert(change.offset, &change.inserted);
            }
        }
        self.cursors = tx.cursors_after.clone();
        self.merge_cursors();
        self.gutter
            .update_line_count(self.buffer.line_count(), self.min_gutter_digits);
        self.undo_stack.push(tx);
        self.coalesce_open = false;
        true
    }

    /// Finds the matching bracket pair `()[]{}` for the bracket at `offset` (or
    /// immediately before `offset`), ignoring brackets inside comments or strings.
    pub fn match_bracket_at(&self, offset: usize) -> Option<BracketMatch> {
        let text = self.buffer.text();
        if text.is_empty() {
            return None;
        }
        let tokens = tokenize(self.language, &text);
        let ignored_ranges: Vec<(usize, usize)> = tokens
            .iter()
            .filter(|t| matches!(t.kind, TokenKind::String | TokenKind::Comment))
            .map(|t| (t.start, t.end))
            .collect();

        let is_ignored = |pos: usize| -> bool {
            ignored_ranges
                .iter()
                .any(|&(s, e)| pos >= s && pos < e)
        };

        let clamped = self.buffer.clamp_char_boundary(offset);
        let candidates = [
            if clamped < text.len() {
                Some(clamped)
            } else {
                None
            },
            if clamped > 0 {
                Some(self.buffer.prev_char_boundary(clamped))
            } else {
                None
            },
        ];

        for candidate in candidates.into_iter().flatten() {
            if is_ignored(candidate) {
                continue;
            }
            let ch = text[candidate..].chars().next()?;
            if let Some(kind) = BracketKind::from_open(ch) {
                let open_c = kind.open_char();
                let close_c = kind.close_char();
                let mut depth = 0usize;
                for (pos, c) in text[candidate..].char_indices() {
                    let abs = candidate + pos;
                    if is_ignored(abs) {
                        continue;
                    }
                    if c == open_c {
                        depth += 1;
                    } else if c == close_c {
                        depth -= 1;
                        if depth == 0 {
                            return Some(BracketMatch {
                                open: candidate,
                                close: abs,
                                kind,
                            });
                        }
                    }
                }
                return None;
            } else if let Some(kind) = BracketKind::from_close(ch) {
                let open_c = kind.open_char();
                let close_c = kind.close_char();
                let mut depth = 0usize;
                let end = candidate + ch.len_utf8();
                for (abs, c) in text[..end].char_indices().rev() {
                    if is_ignored(abs) {
                        continue;
                    }
                    if c == close_c {
                        depth += 1;
                    } else if c == open_c {
                        depth -= 1;
                        if depth == 0 {
                            return Some(BracketMatch {
                                open: abs,
                                close: candidate,
                                kind,
                            });
                        }
                    }
                }
                return None;
            }
        }
        None
    }

    /// Tokenizes the entire document using the active [`Language`].
    pub fn tokenize_all(&self) -> Vec<TokenSpan> {
        let text = self.buffer.text();
        tokenize(self.language, &text)
    }

    /// Tokenizes a single 0-based line, returning spans relative to that line's start.
    pub fn tokenize_line(&self, line: usize) -> Vec<TokenSpan> {
        let Some(line_text) = self.buffer.line_text(line) else {
            return Vec::new();
        };
        tokenize(self.language, &line_text)
    }

    fn clamp_cursor(&self, cursor: Cursor) -> Cursor {
        Cursor {
            anchor: self.buffer.clamp_char_boundary(cursor.anchor),
            head: self.buffer.clamp_char_boundary(cursor.head),
        }
    }

    /// Applies sorted, non-overlapping `(start, end, insert)` edits as one transaction.
    fn apply_batch_edits(
        &mut self,
        mut edits: Vec<(usize, usize, String)>,
        group: EditGroupKind,
        timestamp_ms: u64,
    ) -> bool {
        // Merge any overlapping edit ranges defensively.
        edits.sort_by_key(|(s, e, _)| (*s, *e));
        let mut merged_edits: Vec<(usize, usize, String)> = Vec::with_capacity(edits.len());
        for (s, e, ins) in edits {
            if let Some(last) = merged_edits.last_mut() {
                if s <= last.1 && !(s == last.0 && e == last.1 && last.0 == last.1) {
                    last.1 = last.1.max(e);
                    if last.2.is_empty() {
                        last.2 = ins;
                    }
                    continue;
                }
            }
            merged_edits.push((s, e, ins));
        }

        let cursors_before = self.cursors.clone();
        let mut changes = Vec::with_capacity(merged_edits.len());
        let mut new_cursors = Vec::with_capacity(merged_edits.len());

        // Apply from start to end while tracking cumulative byte delta so both
        // changes and resulting cursors are recorded in forward execution order.
        let mut delta: isize = 0;
        for (orig_start, orig_end, ins) in merged_edits {
            let start = (orig_start as isize + delta) as usize;
            let end = (orig_end as isize + delta) as usize;
            let removed = if start < end {
                self.buffer.delete(start, end)
            } else {
                String::new()
            };
            if !ins.is_empty() {
                self.buffer.insert(start, &ins);
            }
            let caret = start + ins.len();
            delta += ins.len() as isize - removed.len() as isize;
            if !removed.is_empty() || !ins.is_empty() {
                changes.push(AtomicChange {
                    offset: start,
                    removed,
                    inserted: ins,
                });
            }
            new_cursors.push(Cursor::caret(caret));
        }

        if changes.is_empty() {
            return false;
        }

        self.cursors = new_cursors;
        self.merge_cursors();
        let cursors_after = self.cursors.clone();

        self.gutter
            .update_line_count(self.buffer.line_count(), self.min_gutter_digits);
        self.redo_stack.clear();

        let can_coalesce = self.coalesce_open
            && group != EditGroupKind::Other
            && self.undo_stack.last().is_some_and(|top| {
                top.group == group
                    && top.cursors_after == cursors_before
                    && timestamp_ms.saturating_sub(top.timestamp_ms) <= self.coalesce_window_ms
            });

        if can_coalesce {
            if let Some(top) = self.undo_stack.last_mut() {
                top.changes.extend(changes);
                top.cursors_after = cursors_after;
                top.timestamp_ms = timestamp_ms;
            }
        } else {
            self.undo_stack.push(Transaction {
                changes,
                cursors_before,
                cursors_after,
                group,
                timestamp_ms,
            });
            if self.undo_stack.len() > self.max_undo_history {
                self.undo_stack.remove(0);
            }
        }
        self.coalesce_open = group != EditGroupKind::Other;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piece_table_insert_delete_and_line_index_stay_exact() {
        let mut pt = PieceTable::new("alpha\nbeta\ngamma");
        assert_eq!(pt.line_count(), 3);
        assert_eq!(pt.line_text(0).as_deref(), Some("alpha"));
        assert_eq!(pt.line_text(1).as_deref(), Some("beta"));
        assert_eq!(pt.line_text(2).as_deref(), Some("gamma"));

        // Insert a new line in the middle of "beta".
        let mid = pt.line_col_to_offset(1, 2);
        pt.insert(mid, "12\n34");
        assert_eq!(pt.text(), "alpha\nbe12\n34ta\ngamma");
        assert_eq!(pt.line_count(), 4);
        assert_eq!(pt.line_text(1).as_deref(), Some("be12"));
        assert_eq!(pt.line_text(2).as_deref(), Some("34ta"));
        assert_eq!(pt.offset_to_line_col(pt.line_col_to_offset(3, 3)), (3, 3));

        // Delete across the newline we just inserted.
        let del_start = pt.line_col_to_offset(1, 2);
        let del_end = pt.line_col_to_offset(2, 2);
        let removed = pt.delete(del_start, del_end);
        assert_eq!(removed, "12\n34");
        assert_eq!(pt.text(), "alpha\nbeta\ngamma");
        assert_eq!(pt.line_count(), 3);
    }

    #[test]
    fn multi_cursor_batch_insert_backspace_and_deterministic_overlap_merging() {
        let mut ed = CodeEditorModel::new("foo\nbar\nbaz", Language::Rust);
        ed.set_cursor(Cursor::caret(0));
        ed.add_cursor_at_line_col(1, 0);
        ed.add_cursor_at_line_col(2, 0);
        assert_eq!(ed.cursors().len(), 3);

        ed.insert("let ", 100);
        assert_eq!(ed.text(), "let foo\nlet bar\nlet baz");
        assert_eq!(ed.cursors().len(), 3);

        // Backspace removes the space after "let" on all three lines.
        ed.backspace(200);
        assert_eq!(ed.text(), "letfoo\nletbar\nletbaz");

        // Overlapping / touching selections merge deterministically.
        ed.set_cursor(Cursor::selection(6, 12));
        ed.add_cursor(Cursor::selection(2, 7));
        ed.add_cursor(Cursor::selection(12, 15));
        assert_eq!(ed.cursors(), &[Cursor::selection(2, 15)]);

        // Duplicate carets deduplicate.
        ed.set_cursor(Cursor::caret(4));
        ed.add_cursor(Cursor::caret(4));
        assert_eq!(ed.cursors(), &[Cursor::caret(4)]);
    }

    #[test]
    fn auto_indent_preserves_and_increases_after_open_delimiter() {
        let mut ed = CodeEditorModel::new("    fn demo() {", Language::Rust);
        ed.set_cursor(Cursor::caret(ed.len()));
        ed.insert_newline(10);
        assert_eq!(ed.text(), "    fn demo() {\n        ");
        assert_eq!(ed.line_count(), 2);

        // Plain line preserves indentation without adding another level.
        ed.insert("let x = 1;", 20);
        ed.insert_newline(30);
        assert_eq!(ed.text(), "    fn demo() {\n        let x = 1;\n        ");
    }

    #[test]
    fn bracket_matching_handles_nesting_and_ignores_strings_and_comments() {
        let src = "fn f() { let s = \"(\"; /* ] */ let a = [1, (2 + 3)]; }";
        let ed = CodeEditorModel::new(src, Language::Rust);

        // Match outer `{` ... `}`.
        let open_brace = src.find('{').unwrap();
        let close_brace = src.rfind('}').unwrap();
        assert_eq!(
            ed.match_bracket_at(open_brace),
            Some(BracketMatch {
                open: open_brace,
                close: close_brace,
                kind: BracketKind::Brace,
            })
        );
        // Match backward from closing `}`.
        assert_eq!(
            ed.match_bracket_at(close_brace),
            Some(BracketMatch {
                open: open_brace,
                close: close_brace,
                kind: BracketKind::Brace,
            })
        );

        // Match `[` ... `]` skipping the `]` inside `/* ] */`.
        let open_sq = src.find('[').unwrap();
        let close_sq = src.rfind(']').unwrap();
        assert_eq!(
            ed.match_bracket_at(open_sq),
            Some(BracketMatch {
                open: open_sq,
                close: close_sq,
                kind: BracketKind::Bracket,
            })
        );

        // Bracket inside string literal is ignored.
        let string_paren = src.find("\"(").unwrap() + 1;
        assert_eq!(ed.match_bracket_at(string_paren), None);
    }

    #[test]
    fn undo_redo_coalesces_typing_within_window_and_splits_across_window() {
        let mut ed = CodeEditorModel::new("", Language::Rust);
        ed.set_coalesce_window_ms(500);

        // Type "abc" rapidly within the coalescing window -> 1 transaction.
        ed.insert("a", 100);
        ed.insert("b", 200);
        ed.insert("c", 300);
        assert_eq!(ed.text(), "abc");
        assert_eq!(ed.undo_len(), 1);

        // Pause > 500ms and type "d" -> new transaction.
        ed.insert("d", 1000);
        assert_eq!(ed.text(), "abcd");
        assert_eq!(ed.undo_len(), 2);

        assert!(ed.undo());
        assert_eq!(ed.text(), "abc");
        assert_eq!(ed.cursors(), &[Cursor::caret(3)]);

        assert!(ed.undo());
        assert_eq!(ed.text(), "");
        assert_eq!(ed.cursors(), &[Cursor::caret(0)]);

        assert!(ed.redo());
        assert_eq!(ed.text(), "abc");
        assert!(ed.redo());
        assert_eq!(ed.text(), "abcd");
        assert!(!ed.redo());
    }

    #[test]
    fn gutter_metrics_update_incrementally_as_line_count_crosses_decade() {
        let mut ed = CodeEditorModel::new("1\n2\n3", Language::Plain);
        ed.configure_gutter(2, 8.0, 6.0, 20.0, 0.0, 100.0);
        let g1 = ed.gutter_metrics();
        assert_eq!(g1.line_count, 3);
        assert_eq!(g1.digits, 2);
        assert_eq!(g1.width, 28.0);

        // Add 100 newlines to cross into 3 digits.
        ed.set_cursor(Cursor::caret(ed.len()));
        ed.insert(&"\n".repeat(100), 10);
        let g2 = ed.gutter_metrics();
        assert_eq!(g2.line_count, 103);
        assert_eq!(g2.digits, 3);
        assert_eq!(g2.width, 36.0);
    }

    #[test]
    fn lexer_tokenizes_rust_js_json_and_toml() {
        // Rust
        let rust_src = "pub fn add(x: u32) -> u32 { x + 42u32 } // sum";
        let rust_toks = tokenize(Language::Rust, rust_src);
        assert!(rust_toks
            .iter()
            .any(|t| t.kind == TokenKind::Keyword && &rust_src[t.start..t.end] == "fn"));
        assert!(rust_toks
            .iter()
            .any(|t| t.kind == TokenKind::Number && &rust_src[t.start..t.end] == "42u32"));
        assert!(rust_toks
            .iter()
            .any(|t| t.kind == TokenKind::Comment && &rust_src[t.start..t.end] == "// sum"));

        // JavaScript
        let js_src = "const msg = `hi`; /* note */ return 3.14;";
        let js_toks = tokenize(Language::JavaScript, js_src);
        assert!(js_toks
            .iter()
            .any(|t| t.kind == TokenKind::Keyword && &js_src[t.start..t.end] == "const"));
        assert!(js_toks
            .iter()
            .any(|t| t.kind == TokenKind::String && &js_src[t.start..t.end] == "`hi`"));
        assert!(js_toks
            .iter()
            .any(|t| t.kind == TokenKind::Comment && &js_src[t.start..t.end] == "/* note */"));
        assert!(js_toks
            .iter()
            .any(|t| t.kind == TokenKind::Number && &js_src[t.start..t.end] == "3.14"));

        // JSON
        let json_src = r#"{"ok": true, "n": -12.5}"#;
        let json_toks = tokenize(Language::Json, json_src);
        assert!(json_toks
            .iter()
            .any(|t| t.kind == TokenKind::String && &json_src[t.start..t.end] == "\"ok\""));
        assert!(json_toks
            .iter()
            .any(|t| t.kind == TokenKind::Keyword && &json_src[t.start..t.end] == "true"));
        assert!(json_toks
            .iter()
            .any(|t| t.kind == TokenKind::Number && &json_src[t.start..t.end] == "-12.5"));

        // TOML
        let toml_src = "# cfg\n[package]\nname = 'weft'\nactive = true\nport = 8080";
        let toml_toks = tokenize(Language::Toml, toml_src);
        assert!(toml_toks
            .iter()
            .any(|t| t.kind == TokenKind::Comment && &toml_src[t.start..t.end] == "# cfg"));
        assert!(toml_toks
            .iter()
            .any(|t| t.kind == TokenKind::String && &toml_src[t.start..t.end] == "'weft'"));
        assert!(toml_toks
            .iter()
            .any(|t| t.kind == TokenKind::Keyword && &toml_src[t.start..t.end] == "true"));
        assert!(toml_toks
            .iter()
            .any(|t| t.kind == TokenKind::Number && &toml_src[t.start..t.end] == "8080"));
    }

    #[test]
    fn utf8_multibyte_forward_delete_and_multi_cursor_undo_redo() {
        let mut ed = CodeEditorModel::new("αβ\nγδ", Language::Plain);
        ed.set_cursor(Cursor::caret(0));
        ed.add_cursor_at_line_col(1, 0);
        assert!(ed.delete_forward(10));
        assert_eq!(ed.text(), "β\nδ");

        assert!(ed.undo());
        assert_eq!(ed.text(), "αβ\nγδ");
        assert_eq!(ed.cursors().len(), 2);

        assert!(ed.redo());
        assert_eq!(ed.text(), "β\nδ");
    }
}
