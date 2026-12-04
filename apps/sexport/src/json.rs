// SPDX-License-Identifier: GPL-3.0-only
//! A small JSON reader for GitHub's release replies: objects keep their key order,
//! numbers are f64, strings decode every escape (surrogate pairs too). Nesting is
//! capped so a hostile reply can't run the stack out.
use alloc::string::String;
use alloc::vec::Vec;

/// How deep arrays and objects may nest.
pub const DEPTH_MAX: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Value>),
    Obj(Vec<(String, Value)>),
}

impl Value {
    /// The member `key` of an object.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self { Value::Obj(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v), _ => None }
    }
    pub fn str(&self) -> Option<&str> { match self { Value::Str(s) => Some(s), _ => None } }
    pub fn num(&self) -> Option<f64> { match self { Value::Num(n) => Some(*n), _ => None } }
    pub fn u64(&self) -> Option<u64> { self.num().filter(|n| *n >= 0.0 && *n < 1.8e19).map(|n| n as u64) }
    pub fn bool(&self) -> Option<bool> { match self { Value::Bool(b) => Some(*b), _ => None } }
    pub fn arr(&self) -> &[Value] { match self { Value::Arr(a) => a, _ => &[] } }
    /// `get(key)` as text, or "".
    pub fn text(&self, key: &str) -> &str { self.get(key).and_then(Value::str).unwrap_or("") }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error { pub at: usize, pub what: &'static str }

pub fn parse(text: &str) -> Result<Value, Error> {
    let mut p = Parser { s: text.as_bytes(), at: 0 };
    p.ws();
    let v = p.value(0)?;
    p.ws();
    if p.at != p.s.len() { return Err(p.err("text after the value")); }
    Ok(v)
}

struct Parser<'a> { s: &'a [u8], at: usize }

impl Parser<'_> {
    fn err(&self, what: &'static str) -> Error { Error { at: self.at, what } }
    fn ws(&mut self) { while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.s.get(self.at) { self.at += 1; } }
    fn eat(&mut self, word: &[u8]) -> bool {
        if self.s[self.at..].starts_with(word) { self.at += word.len(); true } else { false }
    }
    fn value(&mut self, depth: usize) -> Result<Value, Error> {
        if depth > DEPTH_MAX { return Err(self.err("nested too deep")); }
        match self.s.get(self.at) {
            Some(b'{') => {
                self.at += 1;
                let mut members = Vec::new();
                self.ws();
                if self.eat(b"}") { return Ok(Value::Obj(members)); }
                loop {
                    self.ws();
                    if self.s.get(self.at) != Some(&b'"') { return Err(self.err("expected a key")); }
                    let k = self.string()?;
                    self.ws();
                    if !self.eat(b":") { return Err(self.err("expected ':'")); }
                    self.ws();
                    let v = self.value(depth + 1)?;
                    members.push((k, v));
                    self.ws();
                    if self.eat(b",") { continue; }
                    if self.eat(b"}") { return Ok(Value::Obj(members)); }
                    return Err(self.err("expected ',' or '}'"));
                }
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.ws();
                if self.eat(b"]") { return Ok(Value::Arr(items)); }
                loop {
                    self.ws();
                    items.push(self.value(depth + 1)?);
                    self.ws();
                    if self.eat(b",") { continue; }
                    if self.eat(b"]") { return Ok(Value::Arr(items)); }
                    return Err(self.err("expected ',' or ']'"));
                }
            }
            Some(b'"') => self.string().map(Value::Str),
            Some(b't') if self.eat(b"true") => Ok(Value::Bool(true)),
            Some(b'f') if self.eat(b"false") => Ok(Value::Bool(false)),
            Some(b'n') if self.eat(b"null") => Ok(Value::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(self.err("expected a value")),
        }
    }
    fn number(&mut self) -> Result<Value, Error> {
        let start = self.at;
        while let Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') = self.s.get(self.at) { self.at += 1; }
        let t = core::str::from_utf8(&self.s[start..self.at]).map_err(|_| self.err("bad number"))?;
        t.parse::<f64>().map(Value::Num).map_err(|_| self.err("bad number"))
    }
    fn hex4(&mut self) -> Result<u32, Error> {
        let h = self.s.get(self.at..self.at + 4).ok_or(self.err("short \\u escape"))?;
        let mut v = 0u32;
        for b in h { v = v * 16 + (*b as char).to_digit(16).ok_or(self.err("bad \\u escape"))?; }
        self.at += 4;
        Ok(v)
    }
    fn string(&mut self) -> Result<String, Error> {
        self.at += 1; // the opening quote
        let mut out = String::new();
        loop {
            // Copy a run of plain bytes at once (the text is UTF-8 already).
            let run = self.at;
            while let Some(b) = self.s.get(self.at) { if *b == b'"' || *b == b'\\' || *b < 0x20 { break; } self.at += 1; }
            out.push_str(core::str::from_utf8(&self.s[run..self.at]).map_err(|_| self.err("not UTF-8"))?);
            match self.s.get(self.at) {
                Some(b'"') => { self.at += 1; return Ok(out); }
                Some(b'\\') => {
                    self.at += 1;
                    let c = *self.s.get(self.at).ok_or(self.err("unfinished escape"))?;
                    self.at += 1;
                    match c {
                        b'"' => out.push('"'), b'\\' => out.push('\\'), b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'), b'f' => out.push('\u{c}'), b'n' => out.push('\n'),
                        b'r' => out.push('\r'), b't' => out.push('\t'),
                        b'u' => {
                            let mut u = self.hex4()?;
                            if (0xD800..0xDC00).contains(&u) && self.eat(b"\\u") {
                                let lo = self.hex4()?;
                                if (0xDC00..0xE000).contains(&lo) { u = 0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00); }
                            }
                            out.push(char::from_u32(u).unwrap_or('\u{FFFD}'));
                        }
                        _ => return Err(self.err("bad escape")),
                    }
                }
                _ => return Err(self.err("unfinished string")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_objects_arrays_and_escapes() {
        let v = parse(r#"{"a": [1, -2.5e1, true, null], "b": "x\"é😀\n", "c": {}}"#).unwrap();
        assert_eq!(v.get("a").unwrap().arr().len(), 4);
        assert_eq!(v.get("a").unwrap().arr()[1].num(), Some(-25.0));
        assert_eq!(v.text("b"), "x\"é😀\n");
        assert_eq!(v.get("c"), Some(&Value::Obj(Vec::new())));
    }
    #[test]
    fn refuses_broken_and_deep_text() {
        assert!(parse("{\"a\":}").is_err());
        assert!(parse("[1,]").is_err());
        assert!(parse("\"open").is_err());
        assert!(parse("1 2").is_err());
        let deep: String = core::iter::repeat('[').take(DEPTH_MAX + 2).collect();
        assert_eq!(parse(&deep).unwrap_err().what, "nested too deep");
    }
}
