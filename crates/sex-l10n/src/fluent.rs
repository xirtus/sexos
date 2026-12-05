// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Strings and translations in Fluent's syntax (projectfluent.org), the format Firefox
//! and many Rust programs use, read by our own parser: `fluent-rs` needs `std`, and
//! SexOS programs are often `no_std`. (Moved here from Weft on 2026-12-05 so Tatami,
//! the Shell and every other program share it.)
//!
//! What it reads: messages and terms (`-brand = SexOS`), attributes (`.tooltip = ...`),
//! multi-line values, comments, placeables with variables (`{ $count }`), terms and
//! other messages (`{ -brand }`, `{ other-message }`), string and number literals, and
//! select expressions on numbers (CLDR plural categories of the language) or strings:
//!
//! ```text
//! files-selected = { $count ->
//!     [0] Nothing selected
//!     [one] One file selected
//!    *[other] { $count } files selected
//! }
//! ```
//!
//! A message missing in the person's language comes from English, then shows its id,
//! so a half-translated program still works.
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write;

/// A value given to a message.
#[derive(Clone, Debug, PartialEq)]
pub enum Arg<'a> { Str(&'a str), Num(f64) }

impl<'a> From<&'a str> for Arg<'a> { fn from(s: &'a str) -> Self { Arg::Str(s) } }
impl From<i64> for Arg<'_> { fn from(n: i64) -> Self { Arg::Num(n as f64) } }
impl From<usize> for Arg<'_> { fn from(n: usize) -> Self { Arg::Num(n as f64) } }
impl From<f64> for Arg<'_> { fn from(n: f64) -> Self { Arg::Num(n) } }

#[derive(Clone, Debug, PartialEq)]
enum Part { Text(String), Var(String), Ref(String), Lit(String), Select { selector: String, variants: Vec<(String, Pattern)>, default: usize } }

#[derive(Clone, Debug, PartialEq, Default)]
struct Pattern(Vec<Part>);

#[derive(Clone, Debug, Default)]
struct Message { value: Option<Pattern>, attrs: BTreeMap<String, Pattern> }

/// One language's messages.
#[derive(Clone, Debug, Default)]
pub struct Catalog { messages: BTreeMap<String, Message> }

/// A parse problem: the line and what was wrong. Bad entries are skipped, the rest kept.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem { pub line: usize, pub what: &'static str }

impl Catalog {
    /// Reads an `.ftl` text; returns the problems it skipped.
    pub fn add_ftl(&mut self, ftl: &str) -> Vec<Problem> {
        let mut problems = Vec::new();
        let lines: Vec<&str> = ftl.lines().collect();
        let mut i = 0;
        let mut current: Option<String> = None;
        while i < lines.len() {
            let line = lines[i];
            let n = i + 1;
            i += 1;
            if line.trim().is_empty() || line.starts_with('#') { if !line.starts_with(' ') { current = if line.trim().is_empty() { current } else { None }; } continue; }
            let indented = line.starts_with(' ') || line.starts_with('\t');
            // Collect continuation lines (indented, not starting a variant or attribute
            // at the message level).
            let mut body = String::new();
            let (key, first) = if indented {
                let t = line.trim_start();
                if let Some(rest) = t.strip_prefix('.') {
                    match rest.split_once('=') { Some((k, v)) => (Some(String::from(".") + k.trim()), v), None => { problems.push(Problem { line: n, what: "attribute without =" }); continue; } }
                } else { problems.push(Problem { line: n, what: "indented line outside a message" }); continue; }
            } else {
                match line.split_once('=') { Some((k, v)) => (Some(k.trim().to_string()), v), None => { problems.push(Problem { line: n, what: "line without =" }); continue; } }
            };
            body.push_str(first.trim_start());
            while i < lines.len() {
                let l = lines[i];
                let t = l.trim_start();
                let cont = l.trim() == "}" || (l.starts_with(' ') || l.starts_with('\t')) && !t.starts_with('.') || l.trim().is_empty() && lines.get(i + 1).map_or(false, |x| x.starts_with(' ') && !x.trim_start().starts_with('.'));
                if !cont { break; }
                body.push('\n');
                body.push_str(t);
                i += 1;
            }
            let body = body.trim_end().to_string();
            let key = key.unwrap();
            let Some(pattern) = parse_pattern(&body) else { problems.push(Problem { line: n, what: "bad placeable" }); continue };
            if let Some(attr) = key.strip_prefix('.') {
                match current.as_ref().and_then(|c| self.messages.get_mut(c)) {
                    Some(m) => { m.attrs.insert(attr.to_string(), pattern); }
                    None => problems.push(Problem { line: n, what: "attribute without a message" }),
                }
            } else {
                if !valid_id(&key) { problems.push(Problem { line: n, what: "bad identifier" }); continue; }
                let value = if body.is_empty() { None } else { Some(pattern) };
                self.messages.insert(key.clone(), Message { value, attrs: BTreeMap::new() });
                current = Some(key);
            }
        }
        problems
    }
    pub fn has(&self, id: &str) -> bool { self.messages.contains_key(id) }
    pub fn len(&self) -> usize { self.messages.len() }
    pub fn is_empty(&self) -> bool { self.messages.is_empty() }
}

fn valid_id(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    s.chars().next().map_or(false, |c| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn parse_pattern(s: &str) -> Option<Pattern> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'{' {
            // Find the matching brace.
            let mut depth = 0;
            let mut j = i;
            let mut in_str = false;
            while j < b.len() {
                match b[j] {
                    b'"' => in_str = !in_str,
                    b'{' if !in_str => depth += 1,
                    b'}' if !in_str => { depth -= 1; if depth == 0 { break; } }
                    _ => {}
                }
                j += 1;
            }
            if j >= b.len() { return None; }
            if !text.is_empty() { parts.push(Part::Text(core::mem::take(&mut text))); }
            parts.push(parse_placeable(s[i + 1..j].trim())?);
            i = j + 1;
        } else {
            let ch = s[i..].chars().next()?;
            text.push(ch);
            i += ch.len_utf8();
        }
    }
    if !text.is_empty() { parts.push(Part::Text(text)); }
    Some(Pattern(parts))
}

fn parse_placeable(s: &str) -> Option<Part> {
    if let Some((sel, rest)) = s.split_once("->") {
        let selector = sel.trim().strip_prefix('$')?.to_string();
        let mut variants = Vec::new();
        let mut default = None;
        let mut cur: Option<(String, String, bool)> = None;
        for line in rest.lines() {
            let t = line.trim();
            if t.is_empty() { if let Some(c) = cur.as_mut() { c.1.push('\n'); } continue; }
            let (star, t2) = match t.strip_prefix('*') { Some(r) => (true, r), None => (false, t) };
            if t2.starts_with('[') {
                if let Some(end) = t2.find(']') {
                    if let Some((k, v, d)) = cur.take() { if d { default = Some(variants.len()); } variants.push((k, parse_pattern(v.trim())?)); }
                    cur = Some((t2[1..end].trim().to_string(), t2[end + 1..].trim_start().to_string(), star));
                    continue;
                }
            }
            if let Some(c) = cur.as_mut() { c.1.push('\n'); c.1.push_str(t); }
        }
        if let Some((k, v, d)) = cur.take() { if d { default = Some(variants.len()); } variants.push((k, parse_pattern(v.trim())?)); }
        return Some(Part::Select { selector, variants, default: default? });
    }
    if let Some(v) = s.strip_prefix('$') { return valid_id(v).then(|| Part::Var(v.to_string())); }
    if let Some(l) = s.strip_prefix('"').and_then(|x| x.strip_suffix('"')) { return Some(Part::Lit(l.replace("\\\"", "\""))); }
    if s.parse::<f64>().is_ok() { return Some(Part::Lit(s.to_string())); }
    valid_id(s.split('.').next()?).then(|| Part::Ref(s.to_string()))
}


impl Catalog {
    /// Every message and term id, sorted.
    pub fn ids(&self) -> impl Iterator<Item = &str> { self.messages.keys().map(|k| k.as_str()) }
    /// Ids of message `id`'s attributes.
    pub fn attributes(&self, id: &str) -> Vec<&str> {
        self.messages.get(id).map(|m| m.attrs.keys().map(|k| k.as_str()).collect()).unwrap_or_default()
    }
    /// The variables (`$name`) message `id` (or `id.attr`) uses, sorted, without duplicates.
    pub fn variables(&self, id: &str) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(p) = self.pattern_of(id) { vars(p, &mut out); }
        out.sort();
        out.dedup();
        out
    }
    /// The messages and terms message `id` refers to (`{ -brand }`, `{ other }`).
    pub fn references(&self, id: &str) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(p) = self.pattern_of(id) { refs(p, &mut out); }
        out.sort();
        out.dedup();
        out
    }
    /// The variant keys of every select in message `id`.
    pub fn variant_keys(&self, id: &str) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(p) = self.pattern_of(id) { keys(p, &mut out); }
        out
    }
    fn pattern_of(&self, id: &str) -> Option<&Pattern> {
        let (msg, attr) = match id.split_once('.') { Some((m, a)) => (m, Some(a)), None => (id, None) };
        let m = self.messages.get(msg)?;
        match attr { Some(a) => m.attrs.get(a), None => m.value.as_ref() }
    }
    /// Rewrites the visible text of every message (not terms, which hold names, and
    /// not variables or references) with `f`: how the Serbo-Croatian Cyrillic catalogue
    /// is made from the Latin one, letter for letter.
    pub fn map_text(&mut self, f: &dyn Fn(&str) -> String) {
        for (id, m) in self.messages.iter_mut() {
            if id.starts_with('-') { continue; }
            if let Some(p) = m.value.as_mut() { map_pattern(p, f); }
            for p in m.attrs.values_mut() { map_pattern(p, f); }
        }
    }
}

fn map_pattern(p: &mut Pattern, f: &dyn Fn(&str) -> String) {
    for part in p.0.iter_mut() {
        match part {
            Part::Text(t) => *t = f(t),
            Part::Select { variants, .. } => for (_, v) in variants.iter_mut() { map_pattern(v, f); },
            _ => {}
        }
    }
}
fn vars(p: &Pattern, out: &mut Vec<String>) {
    for part in &p.0 {
        match part {
            Part::Var(v) => out.push(v.clone()),
            Part::Select { selector, variants, .. } => { out.push(selector.clone()); for (_, v) in variants { vars(v, out); } }
            _ => {}
        }
    }
}
fn refs(p: &Pattern, out: &mut Vec<String>) {
    for part in &p.0 {
        match part {
            Part::Ref(r) => out.push(r.clone()),
            Part::Select { variants, .. } => for (_, v) in variants { refs(v, out); },
            _ => {}
        }
    }
}
fn keys(p: &Pattern, out: &mut Vec<String>) {
    for part in &p.0 {
        if let Part::Select { variants, .. } = part { for (k, v) in variants { out.push(k.clone()); keys(v, out); } }
    }
}

/// The program's strings: its language's catalogue over English.
#[derive(Clone, Debug)]
pub struct Strings {
    /// The BCP 47 tag of the language shown, such as `de`, `zh-Hant-TW` or `sh-Cyrl`.
    pub language: String,
    local: Catalog,
    english: Catalog,
}

impl Default for Strings {
    fn default() -> Self { Strings::new("en") }
}

/// True when a catalogue tagged `catalog` serves language `language`: the same tag, or
/// a less specific one (`pt` serves `pt-BR`; `zh-Hans` does not serve `zh-Hant-TW`).
pub fn serves(catalog: &str, language: &str) -> bool {
    let c = catalog.replace('_', "-");
    let l = language.replace('_', "-");
    l.eq_ignore_ascii_case(&c) || (l.len() > c.len() && l.as_bytes()[c.len()] == b'-' && l[..c.len()].eq_ignore_ascii_case(&c))
}

impl Strings {
    /// Empty strings in `language`; fill them with [`Strings::add`].
    pub fn new(language: &str) -> Strings {
        Strings { language: language.into(), local: Catalog::default(), english: Catalog::default() }
    }
    /// Strings in `language` with the shared system catalogue (setup, languages, app
    /// descriptions) already added.
    pub fn system(language: &str) -> Strings {
        let mut s = Strings::new(language);
        s.add_set(crate::catalogs::SYSTEM);
        s
    }
    /// Adds one catalogue per language from a table of `(tag, ftl)`; only English and
    /// the person's language are kept.
    pub fn add_set(&mut self, set: &[(&str, &str)]) {
        for (tag, ftl) in set { self.add(tag, ftl); }
    }
    /// Adds a catalogue: `language` "en" fills the English fallback, a catalogue that
    /// serves the person's language fills the local one, any other is ignored. A
    /// Serbo-Croatian Latin catalogue also serves Serbo-Croatian Cyrillic, spelled
    /// letter for letter (`crate::translit`).
    pub fn add(&mut self, language: &str, ftl: &str) -> Vec<Problem> {
        if serves(language, "en") && serves("en", language) { return self.english.add_ftl(ftl); }
        if serves(language, &self.language) {
            return self.local.add_ftl(ftl);
        }
        if serves(language, "sh-Latn") && serves("sh-Cyrl", &self.language) {
            let mut c = Catalog::default();
            let p = c.add_ftl(ftl);
            c.map_text(&crate::translit::latin_to_cyrillic);
            for (k, v) in c.messages { self.local.messages.insert(k, v); }
            return p;
        }
        Vec::new()
    }
    /// Message `id` (or `id.attribute`), formatted with `args`.
    pub fn format(&self, id: &str, args: &[(&str, Arg)]) -> String {
        let mut out = String::new();
        if !self.write(&mut out, id, args, 0) { out.clear(); out.push_str(id); }
        out
    }
    pub fn get(&self, id: &str) -> String { self.format(id, &[]) }
    /// True when `id` exists in the person's language (not only in English).
    pub fn has_local(&self, id: &str) -> bool {
        let msg = id.split_once('.').map_or(id, |(m, _)| m);
        self.local.messages.contains_key(msg)
    }
    /// The writing direction of the language shown.
    pub fn direction(&self) -> crate::Direction {
        crate::language(&self.language).map_or(crate::Direction::Ltr, |l| l.direction)
    }

    fn find(&self, id: &str) -> Option<(&Pattern, &Catalog)> {
        let (msg, attr) = match id.split_once('.') { Some((m, a)) => (m, Some(a)), None => (id, None) };
        for cat in [&self.local, &self.english] {
            if let Some(m) = cat.messages.get(msg) {
                let p = match attr { Some(a) => m.attrs.get(a), None => m.value.as_ref() };
                if let Some(p) = p { return Some((p, cat)); }
            }
        }
        None
    }

    fn write(&self, out: &mut String, id: &str, args: &[(&str, Arg)], depth: u8) -> bool {
        // References nest at most 8 deep, and one message formats to at most
        // MAX_FORMATTED bytes: a catalogue whose messages reference each other several
        // times over (`a = {b}{b}{b}`, `b = {c}{c}{c}` ...) cannot multiply its text.
        if depth > 8 || out.len() > MAX_FORMATTED { return false; }
        let Some((p, _)) = self.find(id) else { return false };
        self.pattern(out, p, args, depth);
        true
    }

    fn pattern(&self, out: &mut String, p: &Pattern, args: &[(&str, Arg)], depth: u8) {
        for part in &p.0 {
            if out.len() > MAX_FORMATTED { return; }
            match part {
                Part::Text(t) | Part::Lit(t) => out.push_str(t),
                Part::Var(v) => match args.iter().find(|(k, _)| k == v) {
                    Some((_, Arg::Str(s))) => out.push_str(s),
                    Some((_, Arg::Num(n))) => number(out, *n),
                    None => { out.push('{'); out.push('$'); out.push_str(v); out.push('}'); }
                },
                Part::Ref(r) => { if !self.write(out, r, args, depth + 1) { out.push_str(r); } }
                Part::Select { selector, variants, default } => {
                    let chosen = match args.iter().find(|(k, _)| k == selector) {
                        Some((_, Arg::Num(n))) => {
                            let mut exact = String::new();
                            number(&mut exact, *n);
                            let cat = crate::plural::plural(&self.language, *n);
                            variants.iter().position(|(k, _)| *k == exact).or_else(|| variants.iter().position(|(k, _)| k == cat))
                        }
                        Some((_, Arg::Str(s))) => variants.iter().position(|(k, _)| k == s),
                        None => None,
                    };
                    let (_, pat) = &variants[chosen.unwrap_or(*default)];
                    self.pattern(out, pat, args, depth + 1);
                }
            }
        }
    }
}


/// The most text one message formats to (64 KiB): far above any real string.
pub const MAX_FORMATTED: usize = 64 << 10;

fn number(out: &mut String, n: f64) {
    if (n - libm::trunc(n)) == 0.0 && n.abs() < 1e15 { let _ = write!(out, "{}", n as i64); } else { let _ = write!(out, "{}", n); }
}

