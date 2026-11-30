// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust TOML v1.0 subset/spec parser (`std` only, zero dependencies).
//!
//! Handles all constructs used in `sexos_build_spec.toml`, `sexos_contract.toml`,
//! `rust-toolchain.toml`, workspace & crate `Cargo.toml` files, and `UPSTREAM.toml`:
//! - Comments (`# ...`), blank lines
//! - Bare keys, basic-quoted keys (`"sha2@0.11.1"`), literal-quoted keys (`'cfg(unix)'`)
//! - Dotted keys (`a.b.c = ...`, `license.workspace = true`)
//! - Standard tables `[a.b.c]` and arrays of tables `[[stage]]` / `[[files]]`
//! - Inline tables `{ version = "=0.19.0", default-features = false }`
//! - Basic strings `"..."` with TOML escapes, multiline `"""..."""`
//! - Literal strings `'...'` and multiline `'''...'''`
//! - Arrays `[ ... ]` (multiline, trailing commas, comments)
//! - Booleans (`true`, `false`) and integers (dec, `0x`, `0o`, `0b`, `_`)

use std::collections::BTreeMap;

pub type Table = BTreeMap<String, Value>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    String(String),
    Integer(i64),
    Bool(bool),
    Array(Vec<Value>),
    Table(Table),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Integer(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_table(&self) -> Option<&Table> {
        match self {
            Value::Table(t) => Some(t),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_table()?.get(key)
    }
}

pub fn parse_str(input: &str) -> Result<Table, String> {
    let mut parser = Parser::new(input);
    parser.parse_document()
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        let start = if src.starts_with('\u{FEFF}') { 3 } else { 0 };
        Self {
            src,
            bytes: src.as_bytes(),
            pos: start,
            line: 1,
        }
    }

    fn err<T>(&self, msg: impl Into<String>) -> Result<T, String> {
        Err(format!("TOML line {}: {}", self.line, msg.into()))
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_str(&self, s: &str) -> bool {
        self.src[self.pos..].starts_with(s)
    }

    fn bump_char(&mut self) -> Option<char> {
        let ch = self.src[self.pos..].chars().next()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
        }
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if b == b' ' || b == b'\t' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn skip_ws_and_comments(&mut self, allow_newlines: bool) -> Result<(), String> {
        loop {
            self.skip_ws();
            match self.peek() {
                Some(b'#') => {
                    while let Some(ch) = self.bump_char() {
                        if ch == '\n' {
                            if !allow_newlines {
                                // Put logical state right at line start, caller expects newline consumed or handled.
                                return Ok(());
                            }
                            break;
                        }
                    }
                    if !allow_newlines {
                        return Ok(());
                    }
                }
                Some(b'\r') if allow_newlines => {
                    self.pos += 1;
                    if self.peek() == Some(b'\n') {
                        self.pos += 1;
                        self.line += 1;
                    }
                }
                Some(b'\n') if allow_newlines => {
                    self.pos += 1;
                    self.line += 1;
                }
                _ => break,
            }
        }
        Ok(())
    }

    fn expect_line_end(&mut self) -> Result<(), String> {
        self.skip_ws();
        match self.peek() {
            None => Ok(()),
            Some(b'#') => {
                while let Some(ch) = self.bump_char() {
                    if ch == '\n' {
                        break;
                    }
                }
                Ok(())
            }
            Some(b'\r') => {
                self.pos += 1;
                if self.peek() == Some(b'\n') {
                    self.pos += 1;
                    self.line += 1;
                    Ok(())
                } else {
                    self.err("bare CR not allowed in TOML")
                }
            }
            Some(b'\n') => {
                self.pos += 1;
                self.line += 1;
                Ok(())
            }
            Some(b) => self.err(format!("unexpected trailing character {:?}", b as char)),
        }
    }

    fn parse_document(&mut self) -> Result<Table, String> {
        let mut root = Table::new();
        let mut current_path: Vec<String> = Vec::new();
        let mut current_is_aot = false;

        loop {
            self.skip_ws_and_comments(true)?;
            let Some(b) = self.peek() else {
                break;
            };
            if b == b'[' {
                if self.peek_str("[[") {
                    self.pos += 2;
                    let key_path = self.parse_key_path()?;
                    self.skip_ws();
                    if !self.peek_str("]]") {
                        return self.err("expected ']]' closing array-of-tables header");
                    }
                    self.pos += 2;
                    self.expect_line_end()?;
                    ensure_array_table(&mut root, &key_path)
                        .map_err(|e| format!("TOML line {}: {e}", self.line))?;
                    current_path = key_path;
                    current_is_aot = true;
                } else {
                    self.pos += 1;
                    let key_path = self.parse_key_path()?;
                    self.skip_ws();
                    if self.peek() != Some(b']') {
                        return self.err("expected ']' closing table header");
                    }
                    self.pos += 1;
                    self.expect_line_end()?;
                    ensure_standard_table(&mut root, &key_path)
                        .map_err(|e| format!("TOML line {}: {e}", self.line))?;
                    current_path = key_path;
                    current_is_aot = false;
                }
            } else {
                let key_path = self.parse_key_path()?;
                self.skip_ws();
                if self.peek() != Some(b'=') {
                    return self.err("expected '=' after key");
                }
                self.pos += 1;
                self.skip_ws();
                let val = self.parse_value()?;
                self.expect_line_end()?;
                let target = resolve_target_mut(&mut root, &current_path, current_is_aot)
                    .map_err(|e| format!("TOML line {}: {e}", self.line))?;
                insert_dotted(target, &key_path, val)
                    .map_err(|e| format!("TOML line {}: {e}", self.line))?;
            }
        }
        Ok(root)
    }

    fn parse_key_path(&mut self) -> Result<Vec<String>, String> {
        let mut parts = Vec::new();
        loop {
            self.skip_ws();
            parts.push(self.parse_simple_key()?);
            self.skip_ws();
            if self.peek() == Some(b'.') {
                self.pos += 1;
            } else {
                break;
            }
        }
        Ok(parts)
    }

    fn parse_simple_key(&mut self) -> Result<String, String> {
        match self.peek() {
            Some(b'"') => self.parse_basic_string(false),
            Some(b'\'') => self.parse_literal_string(false),
            Some(_) => {
                let start = self.pos;
                while let Some(b) = self.peek() {
                    if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if self.pos == start {
                    return self.err("expected TOML key");
                }
                Ok(self.src[start..self.pos].to_string())
            }
            None => self.err("unexpected EOF while parsing key"),
        }
    }

    fn parse_value(&mut self) -> Result<Value, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'"') => {
                if self.peek_str("\"\"\"") {
                    Ok(Value::String(self.parse_multiline_basic_string()?))
                } else {
                    Ok(Value::String(self.parse_basic_string(false)?))
                }
            }
            Some(b'\'') => {
                if self.peek_str("'''") {
                    Ok(Value::String(self.parse_multiline_literal_string()?))
                } else {
                    Ok(Value::String(self.parse_literal_string(false)?))
                }
            }
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_inline_table(),
            Some(_) => self.parse_scalar(),
            None => self.err("unexpected EOF while parsing value"),
        }
    }

    fn parse_basic_string(&mut self, multiline: bool) -> Result<String, String> {
        self.pos += 1; // opening '"'
        let mut out = String::new();
        while let Some(ch) = self.bump_char() {
            match ch {
                '"' => return Ok(out),
                '\n' | '\r' if !multiline => {
                    return self.err("newline in single-line basic string")
                }
                '\\' => {
                    let esc = self
                        .bump_char()
                        .ok_or_else(|| format!("TOML line {}: unfinished escape", self.line))?;
                    match esc {
                        'b' => out.push('\u{0008}'),
                        't' => out.push('\t'),
                        'n' => out.push('\n'),
                        'f' => out.push('\u{000C}'),
                        'r' => out.push('\r'),
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        'u' => out.push(self.parse_unicode_escape(4)?),
                        'U' => out.push(self.parse_unicode_escape(8)?),
                        _ => return self.err(format!("invalid string escape \\{esc}")),
                    }
                }
                c => out.push(c),
            }
        }
        self.err("unterminated basic string")
    }

    fn parse_multiline_basic_string(&mut self) -> Result<String, String> {
        self.pos += 3; // opening """
        if self.peek() == Some(b'\r') {
            self.pos += 1;
        }
        if self.peek() == Some(b'\n') {
            self.pos += 1;
            self.line += 1;
        }
        let mut out = String::new();
        loop {
            if self.peek_str("\"\"\"") {
                self.pos += 3;
                while self.peek() == Some(b'"') && out.len() < out.capacity() + 2 {
                    // Handle up to 2 extra quotes right before closing """
                    out.push('"');
                    self.pos += 1;
                }
                return Ok(out);
            }
            let Some(ch) = self.bump_char() else {
                return self.err("unterminated multiline basic string");
            };
            if ch == '\\' {
                // Line-ending backslash trims whitespace and newlines.
                let mut look = self.pos;
                while look < self.bytes.len() && matches!(self.bytes[look], b' ' | b'\t') {
                    look += 1;
                }
                if look < self.bytes.len() && matches!(self.bytes[look], b'\n' | b'\r') {
                    self.pos = look;
                    while let Some(b) = self.peek() {
                        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                            self.bump_char();
                        } else {
                            break;
                        }
                    }
                    continue;
                }
                let esc = self
                    .bump_char()
                    .ok_or_else(|| format!("TOML line {}: unfinished escape", self.line))?;
                match esc {
                    'b' => out.push('\u{0008}'),
                    't' => out.push('\t'),
                    'n' => out.push('\n'),
                    'f' => out.push('\u{000C}'),
                    'r' => out.push('\r'),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'u' => out.push(self.parse_unicode_escape(4)?),
                    'U' => out.push(self.parse_unicode_escape(8)?),
                    _ => return self.err(format!("invalid string escape \\{esc}")),
                }
            } else if ch == '\r' && self.peek() == Some(b'\n') {
                self.pos += 1;
                self.line += 1;
                out.push('\n');
            } else {
                out.push(ch);
            }
        }
    }

    fn parse_literal_string(&mut self, _multiline: bool) -> Result<String, String> {
        self.pos += 1; // opening '\''
        let mut out = String::new();
        while let Some(ch) = self.bump_char() {
            match ch {
                '\'' => return Ok(out),
                '\n' | '\r' => return self.err("newline in single-line literal string"),
                c => out.push(c),
            }
        }
        self.err("unterminated literal string")
    }

    fn parse_multiline_literal_string(&mut self) -> Result<String, String> {
        self.pos += 3; // opening '''
        if self.peek() == Some(b'\r') {
            self.pos += 1;
        }
        if self.peek() == Some(b'\n') {
            self.pos += 1;
            self.line += 1;
        }
        let mut out = String::new();
        loop {
            if self.peek_str("'''") {
                self.pos += 3;
                while self.peek() == Some(b'\'') {
                    out.push('\'');
                    self.pos += 1;
                }
                return Ok(out);
            }
            let Some(ch) = self.bump_char() else {
                return self.err("unterminated multiline literal string");
            };
            if ch == '\r' && self.peek() == Some(b'\n') {
                self.pos += 1;
                self.line += 1;
                out.push('\n');
            } else {
                out.push(ch);
            }
        }
    }

    fn parse_unicode_escape(&mut self, digits: usize) -> Result<char, String> {
        if self.pos + digits > self.bytes.len() {
            return self.err("truncated unicode escape");
        }
        let hex = &self.src[self.pos..self.pos + digits];
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return self.err("invalid hex in unicode escape");
        }
        self.pos += digits;
        let code = u32::from_str_radix(hex, 16).map_err(|e| e.to_string())?;
        char::from_u32(code)
            .ok_or_else(|| format!("TOML line {}: invalid scalar U+{code:X}", self.line))
    }

    fn parse_array(&mut self) -> Result<Value, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments(true)?;
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(Value::Array(items));
            }
            items.push(self.parse_value()?);
            self.skip_ws_and_comments(true)?;
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Value::Array(items));
                }
                _ => return self.err("expected ',' or ']' in array"),
            }
        }
    }

    fn parse_inline_table(&mut self) -> Result<Value, String> {
        self.pos += 1; // '{'
        let mut tbl = Table::new();
        loop {
            self.skip_ws_and_comments(true)?;
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(Value::Table(tbl));
            }
            let key_path = self.parse_key_path()?;
            self.skip_ws();
            if self.peek() != Some(b'=') {
                return self.err("expected '=' in inline table");
            }
            self.pos += 1;
            self.skip_ws();
            let val = self.parse_value()?;
            insert_dotted(&mut tbl, &key_path, val)
                .map_err(|e| format!("TOML line {}: {e}", self.line))?;
            self.skip_ws_and_comments(true)?;
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Value::Table(tbl));
                }
                _ => return self.err("expected ',' or '}' in inline table"),
            }
        }
    }

    fn parse_scalar(&mut self) -> Result<Value, String> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b',' | b']' | b'}' | b'#') {
                break;
            }
            self.pos += 1;
        }
        let token = &self.src[start..self.pos];
        if token.is_empty() {
            return self.err("expected scalar value");
        }
        if token == "true" {
            return Ok(Value::Bool(true));
        }
        if token == "false" {
            return Ok(Value::Bool(false));
        }
        let clean: String = token.chars().filter(|&c| c != '_').collect();
        let parsed = if let Some(hex) = clean.strip_prefix("0x") {
            i64::from_str_radix(hex, 16)
        } else if let Some(oct) = clean.strip_prefix("0o") {
            i64::from_str_radix(oct, 8)
        } else if let Some(bin) = clean.strip_prefix("0b") {
            i64::from_str_radix(bin, 2)
        } else {
            clean.parse::<i64>()
        };
        match parsed {
            Ok(n) => Ok(Value::Integer(n)),
            Err(_) => self.err(format!("unsupported or invalid TOML literal: {token}")),
        }
    }
}

fn ensure_standard_table(root: &mut Table, path: &[String]) -> Result<(), String> {
    let mut cur = root;
    for (idx, seg) in path.iter().enumerate() {
        let is_last = idx + 1 == path.len();
        if !cur.contains_key(seg) {
            cur.insert(seg.clone(), Value::Table(Table::new()));
        }
        match cur.get_mut(seg).unwrap() {
            Value::Table(t) => cur = t,
            Value::Array(arr) if !is_last => match arr.last_mut() {
                Some(Value::Table(t)) => cur = t,
                _ => return Err(format!("key '{seg}' is not a table array")),
            },
            _ => return Err(format!("cannot redefine '{seg}' as a table")),
        }
    }
    Ok(())
}

fn ensure_array_table(root: &mut Table, path: &[String]) -> Result<(), String> {
    let (last, parents) = path
        .split_last()
        .ok_or_else(|| "empty array-of-tables path".to_string())?;
    let mut cur = root;
    for seg in parents {
        if !cur.contains_key(seg) {
            cur.insert(seg.clone(), Value::Table(Table::new()));
        }
        match cur.get_mut(seg).unwrap() {
            Value::Table(t) => cur = t,
            Value::Array(arr) => match arr.last_mut() {
                Some(Value::Table(t)) => cur = t,
                _ => return Err(format!("key '{seg}' is not a table array")),
            },
            _ => return Err(format!("cannot traverse non-table '{seg}'")),
        }
    }
    if !cur.contains_key(last) {
        cur.insert(last.clone(), Value::Array(Vec::new()));
    }
    match cur.get_mut(last).unwrap() {
        Value::Array(arr) => {
            arr.push(Value::Table(Table::new()));
            Ok(())
        }
        _ => Err(format!("cannot append table to non-array '{last}'")),
    }
}

fn resolve_target_mut<'a>(
    root: &'a mut Table,
    path: &[String],
    is_aot: bool,
) -> Result<&'a mut Table, String> {
    if path.is_empty() {
        return Ok(root);
    }
    let mut cur = root;
    for (idx, seg) in path.iter().enumerate() {
        let is_last = idx + 1 == path.len();
        match cur.get_mut(seg) {
            Some(Value::Table(t)) => cur = t,
            Some(Value::Array(arr)) if !is_last || is_aot => match arr.last_mut() {
                Some(Value::Table(t)) => cur = t,
                _ => return Err(format!("empty or non-table array at '{seg}'")),
            },
            _ => return Err(format!("missing target table '{seg}'")),
        }
    }
    Ok(cur)
}

fn insert_dotted(target: &mut Table, path: &[String], val: Value) -> Result<(), String> {
    let (last, parents) = path
        .split_last()
        .ok_or_else(|| "empty dotted key".to_string())?;
    let mut cur = target;
    for seg in parents {
        if !cur.contains_key(seg) {
            cur.insert(seg.clone(), Value::Table(Table::new()));
        }
        match cur.get_mut(seg).unwrap() {
            Value::Table(t) => cur = t,
            _ => return Err(format!("dotted key '{seg}' collides with non-table value")),
        }
    }
    if cur.contains_key(last) {
        return Err(format!("duplicate TOML key '{last}'"));
    }
    cur.insert(last.clone(), val);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    #[test]
    fn parses_stage_flags_and_real_repo_specs() {
        let sample = r#"
target = "x86_64-sex.json"
[allowed]
crates = ["fake/Cargo.toml", "kernel"]
[[stage]]
id = "s0"
action = "cargo_pkg"
rustflags = '--cfg getrandom_backend="custom" --cfg aes_force_soft'
[[stage]]
id = "s1"
action = "cargo_manifest"
rustflags = "--cfg getrandom_backend=\"custom\""
"#;
        let doc = parse_str(sample).unwrap();
        assert_eq!(doc["target"].as_str(), Some("x86_64-sex.json"));
        let stages = doc["stage"].as_array().unwrap();
        assert_eq!(
            stages[0].get("rustflags").unwrap().as_str(),
            Some("--cfg getrandom_backend=\"custom\" --cfg aes_force_soft")
        );
        assert_eq!(
            stages[1].get("rustflags").unwrap().as_str(),
            Some("--cfg getrandom_backend=\"custom\"")
        );

        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for rel in [
            "sexos_build_spec.toml",
            "sexos_contract.toml",
            "Cargo.toml",
            "rust-toolchain.toml",
            "crates/sex-tls/Cargo.toml",
            "vendor/embedded-tls-0.19.0/UPSTREAM.toml",
            "vendor/embedded-tls-0.19.0/Cargo.toml",
        ] {
            let text = fs::read_to_string(repo.join(rel)).unwrap();
            parse_str(&text).unwrap_or_else(|e| panic!("failed parsing {rel}: {e}"));
        }
    }
}
