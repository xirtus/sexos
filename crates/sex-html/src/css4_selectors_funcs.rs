// SPDX-License-Identifier: GPL-3.0-only
//! CSS Selectors Level 4, CSS Nesting Desugarer, CSS Math Functions,
//! Custom Properties (`var()` / `@property`), and `@media` / `@supports` Evaluator.
//!
//! Pure `#![no_std]` + `alloc` implementation with `#![forbid(unsafe_code)]` and zero
//! external crate dependencies.

#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Add;

// ===========================================================================
// 1. Self-Contained DOM Tree for Selector Matching
// ===========================================================================

/// Node index inside [`DomTree`].
pub type NodeId = usize;

/// Interactive / form pseudo-class state flags on a [`DomElement`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ElementState {
    pub hover: bool,
    pub focus: bool,
    pub active: bool,
    pub checked: bool,
    pub disabled: bool,
    pub visited: bool,
    pub link: bool,
}

/// A DOM element node used by [`Selector4::matches`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomElement {
    pub tag: String,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attributes: BTreeMap<String, String>,
    pub state: ElementState,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub has_text_content: bool,
}

impl DomElement {
    pub fn new(tag: &str) -> Self {
        Self {
            tag: tag.to_ascii_lowercase(),
            id: None,
            classes: Vec::new(),
            attributes: BTreeMap::new(),
            state: ElementState::default(),
            parent: None,
            children: Vec::new(),
            has_text_content: false,
        }
    }

    pub fn with_id(mut self, id: &str) -> Self {
        self.id = Some(id.to_string());
        self.attributes.insert("id".to_string(), id.to_string());
        self
    }

    pub fn with_class(mut self, cls: &str) -> Self {
        for part in cls.split_ascii_whitespace() {
            if !part.is_empty() && !self.classes.iter().any(|c| c == part) {
                self.classes.push(part.to_string());
            }
        }
        self
    }

    pub fn with_attr(mut self, name: &str, value: &str) -> Self {
        let key = name.to_ascii_lowercase();
        if key == "id" {
            self.id = Some(value.to_string());
        } else if key == "class" {
            for part in value.split_ascii_whitespace() {
                if !part.is_empty() && !self.classes.iter().any(|c| c == part) {
                    self.classes.push(part.to_string());
                }
            }
        }
        self.attributes.insert(key, value.to_string());
        self
    }

    pub fn with_state(mut self, state: ElementState) -> Self {
        self.state = state;
        self
    }
}

/// Arena-backed DOM tree for Selectors Level 4 matching.
#[derive(Clone, Debug, Default)]
pub struct DomTree {
    nodes: Vec<DomElement>,
}

impl DomTree {
    pub fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    pub fn add_node(&mut self, elem: DomElement) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(elem);
        id
    }

    pub fn add_child(&mut self, parent: NodeId, mut elem: DomElement) -> NodeId {
        elem.parent = Some(parent);
        let id = self.nodes.len();
        self.nodes.push(elem);
        if let Some(p) = self.nodes.get_mut(parent) {
            p.children.push(id);
        }
        id
    }

    pub fn get(&self, id: NodeId) -> Option<&DomElement> {
        self.nodes.get(id)
    }

    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut DomElement> {
        self.nodes.get_mut(id)
    }

    pub fn prev_sibling(&self, node: NodeId) -> Option<NodeId> {
        let siblings = &self.nodes.get(self.nodes.get(node)?.parent?)?.children;
        let pos = siblings.iter().position(|&c| c == node)?;
        pos.checked_sub(1).map(|i| siblings[i])
    }

    pub fn next_sibling(&self, node: NodeId) -> Option<NodeId> {
        let siblings = &self.nodes.get(self.nodes.get(node)?.parent?)?.children;
        let pos = siblings.iter().position(|&c| c == node)?;
        siblings.get(pos + 1).copied()
    }

    fn collect_descendants(&self, node: NodeId, out: &mut Vec<NodeId>) {
        if let Some(el) = self.nodes.get(node) {
            for &child in &el.children {
                out.push(child);
                self.collect_descendants(child, out);
            }
        }
    }

    fn following_siblings(&self, node: NodeId) -> Vec<NodeId> {
        let Some(siblings) = self
            .nodes
            .get(node)
            .and_then(|e| e.parent)
            .and_then(|p| self.nodes.get(p))
            .map(|p| &p.children)
        else {
            return Vec::new();
        };
        siblings
            .iter()
            .position(|&c| c == node)
            .map(|pos| siblings[pos + 1..].to_vec())
            .unwrap_or_default()
    }
}

// ===========================================================================
// 2. CSS Selectors Level 4: AST, Parser, Specificity & Matcher
// ===========================================================================

/// Selector specificity tuple `(id, class/attr/pseudo-class, type/pseudo-element)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Specificity(pub u32, pub u32, pub u32);

impl Specificity {
    pub const ZERO: Self = Self(0, 0, 0);

    #[inline]
    pub const fn new(id: u32, class: u32, ty: u32) -> Self {
        Self(id, class, ty)
    }

    #[inline]
    pub const fn saturating_add(self, rhs: Self) -> Self {
        Self(
            self.0.saturating_add(rhs.0),
            self.1.saturating_add(rhs.1),
            self.2.saturating_add(rhs.2),
        )
    }
}

impl Add for Specificity {
    type Output = Self;
    fn add(self, rhs: Self) -> Self::Output {
        self.saturating_add(rhs)
    }
}

/// Errors returned while parsing a Selectors Level 4 string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectorError {
    Empty,
    UnexpectedToken(String),
    UnclosedParen,
    UnclosedBracket,
    InvalidNthSyntax(String),
    EmptyArgumentList,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Exact,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

/// Parsed `An+B` microsyntax formula.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnPlusB {
    pub a: i32,
    pub b: i32,
}

impl AnPlusB {
    /// Checks whether a 1-based index matches `An + B` for some integer `n >= 0`.
    pub fn matches_index(self, index: i32) -> bool {
        if index <= 0 {
            return false;
        }
        if self.a == 0 {
            index == self.b
        } else if self.a > 0 {
            index >= self.b && (index - self.b) % self.a == 0
        } else {
            index <= self.b && (self.b - index) % (-self.a) == 0
        }
    }
}

/// A relative selector used inside `:has(...)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelativeSelector {
    pub leading: Combinator,
    pub selector: ComplexSelector,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimpleSelector {
    Universal,
    Type(String),
    Id(String),
    Class(String),
    Attr {
        name: String,
        op: AttrOp,
        value: Option<String>,
        case_insensitive: bool,
    },
    PseudoElement(String),
    PseudoClass(String),
    Is(Vec<ComplexSelector>),
    Where(Vec<ComplexSelector>),
    Not(Vec<ComplexSelector>),
    Has(Vec<RelativeSelector>),
    NthChild {
        anb: AnPlusB,
        of: Option<Vec<ComplexSelector>>,
        from_last: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompoundSelector {
    pub parts: Vec<SimpleSelector>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComplexSelector {
    pub head: CompoundSelector,
    pub tail: Vec<(Combinator, CompoundSelector)>,
}

/// A parsed CSS Selectors Level 4 selector (single or comma-separated list).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector4 {
    pub selectors: Vec<ComplexSelector>,
}

impl Selector4 {
    pub fn parse(input: &str) -> Result<Self, SelectorError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(SelectorError::Empty);
        }
        let segments = split_top_level(trimmed, ',')?;
        let mut selectors = Vec::with_capacity(segments.len());
        for seg in segments {
            let s = seg.trim();
            if s.is_empty() {
                return Err(SelectorError::UnexpectedToken(",".to_string()));
            }
            selectors.push(parse_complex_selector(s)?);
        }
        Ok(Self { selectors })
    }

    pub fn specificity(&self) -> Specificity {
        max_spec(&self.selectors)
    }

    pub fn matches(&self, tree: &DomTree, node: NodeId) -> bool {
        self.selectors.iter().any(|sel| match_complex(tree, node, sel))
    }
}

impl ComplexSelector {
    pub fn specificity(&self) -> Specificity {
        let mut spec = compound_spec(&self.head);
        for (_, comp) in &self.tail {
            spec = spec + compound_spec(comp);
        }
        spec
    }
}

fn max_spec(list: &[ComplexSelector]) -> Specificity {
    list.iter().map(ComplexSelector::specificity).max().unwrap_or(Specificity::ZERO)
}

fn compound_spec(comp: &CompoundSelector) -> Specificity {
    comp.parts.iter().fold(Specificity::ZERO, |acc, p| acc + simple_spec(p))
}

fn simple_spec(simple: &SimpleSelector) -> Specificity {
    match simple {
        SimpleSelector::Universal | SimpleSelector::Where(_) => Specificity::ZERO,
        SimpleSelector::Type(_) | SimpleSelector::PseudoElement(_) => Specificity(0, 0, 1),
        SimpleSelector::Id(_) => Specificity(1, 0, 0),
        SimpleSelector::Class(_)
        | SimpleSelector::Attr { .. }
        | SimpleSelector::PseudoClass(_) => Specificity(0, 1, 0),
        SimpleSelector::Is(list) | SimpleSelector::Not(list) => max_spec(list),
        SimpleSelector::Has(list) => list
            .iter()
            .map(|r| r.selector.specificity())
            .max()
            .unwrap_or(Specificity::ZERO),
        SimpleSelector::NthChild { of, .. } => {
            Specificity(0, 1, 0) + of.as_deref().map(max_spec).unwrap_or(Specificity::ZERO)
        }
    }
}

fn split_top_level(input: &str, delim: char) -> Result<Vec<&str>, SelectorError> {
    let (mut out, mut pdepth, mut bdepth, mut quote, mut esc, mut start) =
        (Vec::new(), 0usize, 0usize, None::<char>, false, 0usize);
    for (idx, ch) in input.char_indices() {
        if esc {
            esc = false;
            continue;
        }
        if ch == '\\' {
            esc = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => pdepth += 1,
            ')' => {
                pdepth = pdepth.checked_sub(1).ok_or_else(|| SelectorError::UnexpectedToken(")".into()))?;
            }
            '[' => bdepth += 1,
            ']' => {
                bdepth = bdepth.checked_sub(1).ok_or_else(|| SelectorError::UnexpectedToken("]".into()))?;
            }
            c if c == delim && pdepth == 0 && bdepth == 0 => {
                out.push(&input[start..idx]);
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    if pdepth != 0 {
        return Err(SelectorError::UnclosedParen);
    }
    if bdepth != 0 {
        return Err(SelectorError::UnclosedBracket);
    }
    out.push(&input[start..]);
    Ok(out)
}

struct Cursor<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(src: &'a str) -> Self { Self { src, pos: 0 } }
    fn rest(&self) -> &'a str { &self.src[self.pos..] }
    fn is_eof(&self) -> bool { self.pos >= self.src.len() }
    fn peek(&self) -> Option<char> { self.rest().chars().next() }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws(&mut self) -> bool {
        let start = self.pos;
        while self.peek().map(|c| c.is_ascii_whitespace()).unwrap_or(false) {
            self.bump();
        }
        self.pos > start
    }

    fn read_ident(&mut self) -> String {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                self.bump();
            } else {
                break;
            }
        }
        self.src[start..self.pos].to_string()
    }

    fn read_paren_body(&mut self) -> Result<&'a str, SelectorError> {
        let (start, mut depth, mut quote, mut esc) = (self.pos, 1usize, None::<char>, false);
        while let Some(ch) = self.bump() {
            if esc {
                esc = false;
                continue;
            }
            if ch == '\\' {
                esc = true;
                continue;
            }
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
                continue;
            }
            match ch {
                '"' | '\'' => quote = Some(ch),
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(&self.src[start..self.pos - 1]);
                    }
                }
                _ => {}
            }
        }
        Err(SelectorError::UnclosedParen)
    }

    fn read_quoted(&mut self, quote: char) -> Result<String, SelectorError> {
        let (mut out, mut esc) = (String::new(), false);
        while let Some(ch) = self.bump() {
            if esc {
                out.push(ch);
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == quote {
                return Ok(out);
            } else {
                out.push(ch);
            }
        }
        Err(SelectorError::UnclosedBracket)
    }
}

fn parse_complex_selector(input: &str) -> Result<ComplexSelector, SelectorError> {
    let mut cur = Cursor::new(input);
    cur.skip_ws();
    let head = parse_compound(&mut cur)?;
    let mut tail = Vec::new();
    loop {
        let had_ws = cur.skip_ws();
        if cur.is_eof() {
            break;
        }
        let comb = match cur.peek() {
            Some('>') => { cur.bump(); cur.skip_ws(); Combinator::Child }
            Some('+') => { cur.bump(); cur.skip_ws(); Combinator::NextSibling }
            Some('~') => { cur.bump(); cur.skip_ws(); Combinator::SubsequentSibling }
            Some(_) if had_ws => Combinator::Descendant,
            Some(c) => return Err(SelectorError::UnexpectedToken(c.to_string())),
            None => break,
        };
        tail.push((comb, parse_compound(&mut cur)?));
    }
    Ok(ComplexSelector { head, tail })
}

fn parse_relative_selector(input: &str) -> Result<RelativeSelector, SelectorError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(SelectorError::Empty);
    }
    let (leading, rest) = if let Some(r) = trimmed.strip_prefix('>') {
        (Combinator::Child, r.trim())
    } else if let Some(r) = trimmed.strip_prefix('+') {
        (Combinator::NextSibling, r.trim())
    } else if let Some(r) = trimmed.strip_prefix('~') {
        (Combinator::SubsequentSibling, r.trim())
    } else {
        (Combinator::Descendant, trimmed)
    };
    Ok(RelativeSelector {
        leading,
        selector: parse_complex_selector(rest)?,
    })
}

fn parse_compound(cur: &mut Cursor<'_>) -> Result<CompoundSelector, SelectorError> {
    let mut parts = Vec::new();
    while let Some(ch) = cur.peek() {
        if ch.is_ascii_whitespace() || matches!(ch, '>' | '+' | '~' | ',') {
            break;
        }
        match ch {
            '*' => { cur.bump(); parts.push(SimpleSelector::Universal); }
            '#' => {
                cur.bump();
                let id = cur.read_ident();
                if id.is_empty() { return Err(SelectorError::UnexpectedToken("#".into())); }
                parts.push(SimpleSelector::Id(id));
            }
            '.' => {
                cur.bump();
                let cls = cur.read_ident();
                if cls.is_empty() { return Err(SelectorError::UnexpectedToken(".".into())); }
                parts.push(SimpleSelector::Class(cls));
            }
            '[' => { cur.bump(); parts.push(parse_attr_selector(cur)?); }
            ':' => {
                cur.bump();
                if cur.peek() == Some(':') {
                    cur.bump();
                    let name = cur.read_ident().to_ascii_lowercase();
                    if name.is_empty() { return Err(SelectorError::UnexpectedToken("::".into())); }
                    parts.push(SimpleSelector::PseudoElement(name));
                } else {
                    let name = cur.read_ident().to_ascii_lowercase();
                    if name.is_empty() { return Err(SelectorError::UnexpectedToken(":".into())); }
                    if cur.peek() == Some('(') {
                        cur.bump();
                        let body = cur.read_paren_body()?;
                        parts.push(parse_functional_pseudo(&name, body)?);
                    } else {
                        parts.push(SimpleSelector::PseudoClass(name));
                    }
                }
            }
            c if c.is_ascii_alphabetic() || c == '_' || c == '-' => {
                parts.push(SimpleSelector::Type(cur.read_ident().to_ascii_lowercase()));
            }
            other => return Err(SelectorError::UnexpectedToken(other.to_string())),
        }
    }
    if parts.is_empty() {
        return Err(SelectorError::Empty);
    }
    Ok(CompoundSelector { parts })
}

fn parse_attr_selector(cur: &mut Cursor<'_>) -> Result<SimpleSelector, SelectorError> {
    cur.skip_ws();
    let name = cur.read_ident().to_ascii_lowercase();
    if name.is_empty() {
        return Err(SelectorError::UnexpectedToken("[".into()));
    }
    cur.skip_ws();
    if cur.peek() == Some(']') {
        cur.bump();
        return Ok(SimpleSelector::Attr { name, op: AttrOp::Exists, value: None, case_insensitive: false });
    }
    let op = match cur.bump() {
        Some('=') => AttrOp::Exact,
        Some('~') if cur.bump() == Some('=') => AttrOp::Includes,
        Some('|') if cur.bump() == Some('=') => AttrOp::DashMatch,
        Some('^') if cur.bump() == Some('=') => AttrOp::Prefix,
        Some('$') if cur.bump() == Some('=') => AttrOp::Suffix,
        Some('*') if cur.bump() == Some('=') => AttrOp::Substring,
        _ => return Err(SelectorError::UnexpectedToken("attr-op".into())),
    };
    cur.skip_ws();
    let value = match cur.peek() {
        Some(q @ ('"' | '\'')) => { cur.bump(); cur.read_quoted(q)? }
        Some(_) => {
            let start = cur.pos;
            while let Some(c) = cur.peek() {
                if c.is_ascii_whitespace() || c == ']' { break; }
                cur.bump();
            }
            cur.src[start..cur.pos].to_string()
        }
        None => return Err(SelectorError::UnclosedBracket),
    };
    cur.skip_ws();
    let mut case_insensitive = false;
    if let Some(flag @ ('i' | 'I' | 's' | 'S')) = cur.peek() {
        cur.bump();
        case_insensitive = matches!(flag, 'i' | 'I');
        cur.skip_ws();
    }
    if cur.bump() != Some(']') {
        return Err(SelectorError::UnclosedBracket);
    }
    Ok(SimpleSelector::Attr { name, op, value: Some(value), case_insensitive })
}

fn parse_selector_list_strict(body: &str) -> Result<Vec<ComplexSelector>, SelectorError> {
    let mut list = Vec::new();
    for seg in split_top_level(body, ',')? {
        let s = seg.trim();
        if s.is_empty() {
            return Err(SelectorError::EmptyArgumentList);
        }
        list.push(parse_complex_selector(s)?);
    }
    if list.is_empty() {
        return Err(SelectorError::EmptyArgumentList);
    }
    Ok(list)
}

fn parse_functional_pseudo(name: &str, body: &str) -> Result<SimpleSelector, SelectorError> {
    match name {
        "is" | "where" => {
            let mut list = Vec::new();
            for seg in split_top_level(body, ',')? {
                let s = seg.trim();
                if !s.is_empty() {
                    if let Ok(sel) = parse_complex_selector(s) {
                        list.push(sel);
                    }
                }
            }
            Ok(if name == "is" { SimpleSelector::Is(list) } else { SimpleSelector::Where(list) })
        }
        "not" => Ok(SimpleSelector::Not(parse_selector_list_strict(body)?)),
        "has" => {
            let mut list = Vec::new();
            for seg in split_top_level(body, ',')? {
                let s = seg.trim();
                if s.is_empty() {
                    return Err(SelectorError::EmptyArgumentList);
                }
                list.push(parse_relative_selector(s)?);
            }
            if list.is_empty() {
                return Err(SelectorError::EmptyArgumentList);
            }
            Ok(SimpleSelector::Has(list))
        }
        "nth-child" | "nth-last-child" => {
            let (anb_str, of_str) = split_nth_of_clause(body)?;
            let anb = parse_an_plus_b(anb_str)?;
            let of = match of_str {
                Some(s) => Some(parse_selector_list_strict(s)?),
                None => None,
            };
            Ok(SimpleSelector::NthChild {
                anb,
                of,
                from_last: name == "nth-last-child",
            })
        }
        other => Err(SelectorError::UnexpectedToken(format!(":{}()", other))),
    }
}

fn split_nth_of_clause(body: &str) -> Result<(&str, Option<&str>), SelectorError> {
    let bytes = body.as_bytes();
    let mut depth = 0usize;
    for i in 0..bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && i + 2 <= bytes.len() {
            let is_of = (bytes[i] | 32) == b'o' && (bytes[i + 1] | 32) == b'f';
            let l_ws = i > 0 && bytes[i - 1].is_ascii_whitespace();
            let r_ws = i + 2 < bytes.len() && bytes[i + 2].is_ascii_whitespace();
            if is_of && l_ws && r_ws {
                let right = body[i + 2..].trim();
                if right.is_empty() {
                    return Err(SelectorError::EmptyArgumentList);
                }
                return Ok((body[..i].trim(), Some(right)));
            }
        }
    }
    Ok((body.trim(), None))
}

/// Parses CSS `An+B` microsyntax (`odd`, `even`, `2n+1`, `-n+3`, `3n-1`, `5`, etc.).
pub fn parse_an_plus_b(input: &str) -> Result<AnPlusB, SelectorError> {
    let compact: String = input
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    match compact.as_str() {
        "" => Err(SelectorError::InvalidNthSyntax(input.to_string())),
        "odd" => Ok(AnPlusB { a: 2, b: 1 }),
        "even" => Ok(AnPlusB { a: 2, b: 0 }),
        s => {
            if let Some(n_pos) = s.find('n') {
                let a = match &s[..n_pos] {
                    "" | "+" => 1,
                    "-" => -1,
                    a_s => a_s.parse::<i32>().map_err(|_| SelectorError::InvalidNthSyntax(input.into()))?,
                };
                let b_s = &s[n_pos + 1..];
                let b = if b_s.is_empty() {
                    0
                } else if b_s.starts_with('+') || b_s.starts_with('-') {
                    b_s.parse::<i32>().map_err(|_| SelectorError::InvalidNthSyntax(input.into()))?
                } else {
                    return Err(SelectorError::InvalidNthSyntax(input.into()));
                };
                Ok(AnPlusB { a, b })
            } else {
                let b = s.parse::<i32>().map_err(|_| SelectorError::InvalidNthSyntax(input.into()))?;
                Ok(AnPlusB { a: 0, b })
            }
        }
    }
}

fn match_complex(tree: &DomTree, node: NodeId, sel: &ComplexSelector) -> bool {
    match_complex_at(tree, node, sel, sel.tail.len())
}

fn match_complex_at(tree: &DomTree, node: NodeId, sel: &ComplexSelector, step: usize) -> bool {
    let comp = if step == 0 { &sel.head } else { &sel.tail[step - 1].1 };
    if !match_compound(tree, node, comp) {
        return false;
    }
    if step == 0 {
        return true;
    }
    match sel.tail[step - 1].0 {
        Combinator::Child => tree
            .get(node)
            .and_then(|e| e.parent)
            .map(|p| match_complex_at(tree, p, sel, step - 1))
            .unwrap_or(false),
        Combinator::Descendant => {
            let mut cur = tree.get(node).and_then(|e| e.parent);
            while let Some(anc) = cur {
                if match_complex_at(tree, anc, sel, step - 1) {
                    return true;
                }
                cur = tree.get(anc).and_then(|e| e.parent);
            }
            false
        }
        Combinator::NextSibling => tree
            .prev_sibling(node)
            .map(|p| match_complex_at(tree, p, sel, step - 1))
            .unwrap_or(false),
        Combinator::SubsequentSibling => {
            let mut cur = tree.prev_sibling(node);
            while let Some(sib) = cur {
                if match_complex_at(tree, sib, sel, step - 1) {
                    return true;
                }
                cur = tree.prev_sibling(sib);
            }
            false
        }
    }
}

fn forward_candidates(tree: &DomTree, node: NodeId, comb: Combinator) -> Vec<NodeId> {
    match comb {
        Combinator::Child => tree.get(node).map(|e| e.children.clone()).unwrap_or_default(),
        Combinator::Descendant => {
            let mut d = Vec::new();
            tree.collect_descendants(node, &mut d);
            d
        }
        Combinator::NextSibling => tree.next_sibling(node).into_iter().collect(),
        Combinator::SubsequentSibling => tree.following_siblings(node),
    }
}

fn match_relative(tree: &DomTree, anchor: NodeId, rel: &RelativeSelector) -> bool {
    forward_candidates(tree, anchor, rel.leading)
        .into_iter()
        .any(|cand| match_relative_forward(tree, cand, &rel.selector, 0))
}

fn match_relative_forward(tree: &DomTree, node: NodeId, sel: &ComplexSelector, step: usize) -> bool {
    let comp = if step == 0 { &sel.head } else { &sel.tail[step - 1].1 };
    if !match_compound(tree, node, comp) {
        return false;
    }
    if step >= sel.tail.len() {
        return true;
    }
    forward_candidates(tree, node, sel.tail[step].0)
        .into_iter()
        .any(|next| match_relative_forward(tree, next, sel, step + 1))
}

fn match_compound(tree: &DomTree, node: NodeId, comp: &CompoundSelector) -> bool {
    comp.parts.iter().all(|p| match_simple(tree, node, p))
}

fn match_simple(tree: &DomTree, node: NodeId, simple: &SimpleSelector) -> bool {
    let Some(el) = tree.get(node) else { return false };
    match simple {
        SimpleSelector::Universal | SimpleSelector::PseudoElement(_) => true,
        SimpleSelector::Type(t) => el.tag.eq_ignore_ascii_case(t),
        SimpleSelector::Id(id) => el.id.as_deref() == Some(id.as_str()),
        SimpleSelector::Class(cls) => el.classes.iter().any(|c| c == cls),
        SimpleSelector::Attr { name, op, value, case_insensitive } => {
            let Some(actual) = el.attributes.get(name) else { return false };
            if *op == AttrOp::Exists { return true; }
            let Some(exp) = value.as_deref() else { return false };
            // Byte comparisons: prefix/suffix lengths come from `exp` and need not fall on
            // a char boundary of `actual` (e.g. `[title^=a]` against "é").
            let eq = |a: &[u8], b: &[u8]| if *case_insensitive { a.eq_ignore_ascii_case(b) } else { a == b };
            let (actual_b, exp_b) = (actual.as_bytes(), exp.as_bytes());
            match op {
                AttrOp::Exists => true,
                AttrOp::Exact => eq(actual_b, exp_b),
                AttrOp::Includes => actual.split_ascii_whitespace().any(|w| eq(w.as_bytes(), exp_b)),
                AttrOp::DashMatch => {
                    eq(actual_b, exp_b)
                        || (actual_b.len() > exp_b.len()
                            && actual_b.get(exp_b.len()) == Some(&b'-')
                            && eq(&actual_b[..exp_b.len()], exp_b))
                }
                AttrOp::Prefix => !exp.is_empty() && actual_b.len() >= exp_b.len() && eq(&actual_b[..exp_b.len()], exp_b),
                AttrOp::Suffix => !exp.is_empty() && actual_b.len() >= exp_b.len() && eq(&actual_b[actual_b.len() - exp_b.len()..], exp_b),
                AttrOp::Substring => {
                    !exp.is_empty()
                        && if *case_insensitive {
                            actual.to_ascii_lowercase().contains(&exp.to_ascii_lowercase())
                        } else {
                            actual.contains(exp)
                        }
                }
            }
        }
        SimpleSelector::PseudoClass(name) => match name.as_str() {
            "root" => el.parent.is_none(),
            "empty" => el.children.is_empty() && !el.has_text_content,
            "first-child" => el.parent.and_then(|p| tree.get(p)).and_then(|p| p.children.first().copied()) == Some(node),
            "last-child" => el.parent.and_then(|p| tree.get(p)).and_then(|p| p.children.last().copied()) == Some(node),
            "only-child" => el.parent.and_then(|p| tree.get(p)).map(|p| p.children == [node]).unwrap_or(false),
            "hover" => el.state.hover,
            "focus" => el.state.focus,
            "active" => el.state.active,
            "checked" => el.state.checked,
            "disabled" => el.state.disabled,
            "enabled" => !el.state.disabled,
            "visited" => el.state.visited,
            "link" => el.state.link,
            _ => false,
        },
        SimpleSelector::Is(list) | SimpleSelector::Where(list) => list.iter().any(|s| match_complex(tree, node, s)),
        SimpleSelector::Not(list) => !list.iter().any(|s| match_complex(tree, node, s)),
        SimpleSelector::Has(list) => list.iter().any(|rel| match_relative(tree, node, rel)),
        SimpleSelector::NthChild { anb, of, from_last } => {
            let Some(parent) = el.parent.and_then(|p| tree.get(p)) else { return false };
            if let Some(filter) = of {
                if !filter.iter().any(|s| match_complex(tree, node, s)) {
                    return false;
                }
            }
            let matching: Vec<NodeId> = parent
                .children
                .iter()
                .copied()
                .filter(|&sib| of.as_ref().map(|f| f.iter().any(|s| match_complex(tree, sib, s))).unwrap_or(true))
                .collect();
            let Some(pos) = matching.iter().position(|&s| s == node) else { return false };
            let index = if *from_last { (matching.len() - pos) as i32 } else { (pos + 1) as i32 };
            anb.matches_index(index)
        }
    }
}

// ===========================================================================
// 3. CSS Nesting Desugarer (`desugar_nested_css`)
// ===========================================================================

/// A flattened standard CSS rule produced by [`desugar_nested_css`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlatCssRule {
    pub at_rules: Vec<String>,
    pub selector: String,
    pub declarations: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CssNestingError {
    UnclosedBlock,
    UnexpectedClosingBrace,
}

/// Flattens nested CSS rules (explicit `&`, implicit descendant/combinator nesting,
/// and nested conditional `@media`/`@supports` blocks) into flat [`FlatCssRule`]s.
pub fn desugar_nested_css(css: &str) -> Result<Vec<FlatCssRule>, CssNestingError> {
    let cleaned = strip_css_comments(css);
    let mut out = Vec::new();
    let mut idx = 0usize;
    parse_css_block(&cleaned, &mut idx, &[], &[], &mut out, false)?;
    Ok(out)
}

/// Desugars nested CSS and serializes the flattened rules back to standard CSS text.
pub fn desugar_nested_css_to_string(css: &str) -> Result<String, CssNestingError> {
    let mut out = String::new();
    for rule in desugar_nested_css(css)? {
        for at in &rule.at_rules {
            out.push_str(at);
            out.push_str(" { ");
        }
        out.push_str(&rule.selector);
        out.push_str(" { ");
        for (i, (prop, val)) in rule.declarations.iter().enumerate() {
            if i > 0 { out.push(' '); }
            out.push_str(prop);
            out.push_str(": ");
            out.push_str(val);
            out.push(';');
        }
        out.push_str(" }");
        for _ in &rule.at_rules {
            out.push_str(" }");
        }
        out.push('\n');
    }
    Ok(out)
}

fn strip_css_comments(src: &str) -> String {
    let (bytes, mut out, mut i, mut quote) = (src.as_bytes(), String::with_capacity(src.len()), 0, None::<u8>);
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            out.push(b as char);
            if b == b'\\' && i + 1 < bytes.len() {
                i += 1;
                out.push(bytes[i] as char);
            } else if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            out.push(b as char);
            i += 1;
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            out.push(b as char);
            i += 1;
        }
    }
    out
}

fn parse_css_block(
    src: &str,
    idx: &mut usize,
    parents: &[String],
    at_rules: &[String],
    out: &mut Vec<FlatCssRule>,
    expect_close: bool,
) -> Result<(), CssNestingError> {
    let bytes = src.as_bytes();
    let (mut decls, mut nested) = (Vec::new(), Vec::new());

    while *idx < bytes.len() {
        while *idx < bytes.len() && bytes[*idx].is_ascii_whitespace() { *idx += 1; }
        if *idx >= bytes.len() { break; }
        if bytes[*idx] == b'}' {
            if !expect_close { return Err(CssNestingError::UnexpectedClosingBrace); }
            *idx += 1;
            flush_rule(parents, at_rules, &mut decls, out);
            out.extend(nested);
            return Ok(());
        }
        let (start, mut pdepth, mut quote, mut term) = (*idx, 0usize, None::<u8>, 0u8);
        while *idx < bytes.len() {
            let b = bytes[*idx];
            if let Some(q) = quote {
                if b == b'\\' && *idx + 1 < bytes.len() { *idx += 2; continue; }
                if b == q { quote = None; }
                *idx += 1;
                continue;
            }
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'(' => pdepth += 1,
                b')' => pdepth = pdepth.saturating_sub(1),
                b'{' | b';' | b'}' if pdepth == 0 => { term = b; break; }
                _ => {}
            }
            *idx += 1;
        }
        let chunk = src[start..*idx].trim();
        match term {
            b';' => {
                *idx += 1;
                if let Some(d) = split_declaration(chunk) { decls.push(d); }
            }
            b'{' => {
                *idx += 1;
                if chunk.starts_with('@') {
                    let mut child_at = at_rules.to_vec();
                    child_at.push(normalize_spaces(chunk));
                    parse_css_block(src, idx, parents, &child_at, &mut nested, true)?;
                } else {
                    let combined = combine_nested_selectors(parents, chunk);
                    parse_css_block(src, idx, &combined, at_rules, &mut nested, true)?;
                }
            }
            _ => {
                if let Some(d) = split_declaration(chunk) { decls.push(d); }
            }
        }
    }
    if expect_close { return Err(CssNestingError::UnclosedBlock); }
    flush_rule(parents, at_rules, &mut decls, out);
    out.extend(nested);
    Ok(())
}

fn flush_rule(
    selectors: &[String],
    at_rules: &[String],
    decls: &mut Vec<(String, String)>,
    out: &mut Vec<FlatCssRule>,
) {
    if !selectors.is_empty() && !decls.is_empty() {
        out.push(FlatCssRule {
            at_rules: at_rules.to_vec(),
            selector: selectors.join(", "),
            declarations: core::mem::take(decls),
        });
    }
}

fn split_declaration(chunk: &str) -> Option<(String, String)> {
    let colon = chunk.find(':')?;
    let (prop, val) = (chunk[..colon].trim(), chunk[colon + 1..].trim());
    if prop.is_empty() || val.is_empty() { None } else { Some((prop.to_string(), val.to_string())) }
}

fn normalize_spaces(s: &str) -> String {
    let (mut out, mut prev_ws) = (String::with_capacity(s.len()), false);
    for ch in s.trim().chars() {
        if ch.is_ascii_whitespace() {
            if !prev_ws { out.push(' '); prev_ws = true; }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn combine_nested_selectors(parents: &[String], child_list: &str) -> Vec<String> {
    let children: Vec<String> = split_top_level(child_list, ',')
        .unwrap_or_else(|_| vec![child_list])
        .into_iter()
        .map(normalize_spaces)
        .filter(|s| !s.is_empty())
        .collect();
    if parents.is_empty() {
        return children;
    }
    let mut combined = Vec::with_capacity(parents.len() * children.len());
    for parent in parents {
        for child in &children {
            let expanded = if child.contains('&') {
                normalize_spaces(&child.replace('&', parent))
            } else {
                normalize_spaces(&format!("{} {}", parent, child))
            };
            combined.push(expanded);
        }
    }
    combined
}

// ===========================================================================
// 4. CSS Math Functions Evaluator (`eval_css_math`)
// ===========================================================================

/// Layout/viewport context used to resolve relative CSS length units to pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LengthContext {
    pub font_size_px: f64,
    pub root_font_size_px: f64,
    pub viewport_width_px: f64,
    pub viewport_height_px: f64,
    pub dynamic_viewport_height_px: f64,
    pub percentage_base_px: f64,
}

impl Default for LengthContext {
    fn default() -> Self {
        Self {
            font_size_px: 16.0,
            root_font_size_px: 16.0,
            viewport_width_px: 1280.0,
            viewport_height_px: 720.0,
            dynamic_viewport_height_px: 720.0,
            percentage_base_px: 100.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MathError {
    Empty,
    DivisionByZero,
    NonFiniteResult,
    UnknownFunction(String),
    UnknownUnit(String),
    InvalidSyntax(String),
    InvalidArgCount { func: String, expected: &'static str, got: usize },
    RecursionLimitExceeded,
}

const MAX_MATH_DEPTH: usize = 64;

/// Evaluates CSS math expressions (`calc()`, `min()`, `max()`, `clamp()`, or plain
/// lengths/numbers) into a resolved `f64` pixel (or unitless scalar) value.
pub fn eval_css_math(expr: &str, ctx: &LengthContext) -> Result<f64, MathError> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err(MathError::Empty);
    }
    let mut cur = Cursor::new(trimmed);
    let val = parse_math_add(&mut cur, ctx, 0)?;
    cur.skip_ws();
    if !cur.is_eof() {
        return Err(MathError::InvalidSyntax(cur.rest().to_string()));
    }
    if !val.is_finite() {
        return Err(MathError::NonFiniteResult);
    }
    Ok(val)
}

fn parse_math_add(cur: &mut Cursor<'_>, ctx: &LengthContext, depth: usize) -> Result<f64, MathError> {
    if depth > MAX_MATH_DEPTH { return Err(MathError::RecursionLimitExceeded); }
    let mut lhs = parse_math_mul(cur, ctx, depth + 1)?;
    loop {
        cur.skip_ws();
        let op = match cur.peek() {
            Some('+') => '+',
            Some('-') => '-',
            _ => break,
        };
        cur.bump();
        let rhs = parse_math_mul(cur, ctx, depth + 1)?;
        lhs = if op == '+' { lhs + rhs } else { lhs - rhs };
        if !lhs.is_finite() { return Err(MathError::NonFiniteResult); }
    }
    Ok(lhs)
}

fn parse_math_mul(cur: &mut Cursor<'_>, ctx: &LengthContext, depth: usize) -> Result<f64, MathError> {
    if depth > MAX_MATH_DEPTH { return Err(MathError::RecursionLimitExceeded); }
    let mut lhs = parse_math_unary(cur, ctx, depth + 1)?;
    loop {
        cur.skip_ws();
        let op = match cur.peek() {
            Some('*') => '*',
            Some('/') => '/',
            _ => break,
        };
        cur.bump();
        let rhs = parse_math_unary(cur, ctx, depth + 1)?;
        if op == '*' {
            lhs *= rhs;
        } else {
            if rhs == 0.0 || !rhs.is_finite() {
                return Err(MathError::DivisionByZero);
            }
            lhs /= rhs;
        }
        if !lhs.is_finite() { return Err(MathError::NonFiniteResult); }
    }
    Ok(lhs)
}

fn parse_math_unary(cur: &mut Cursor<'_>, ctx: &LengthContext, depth: usize) -> Result<f64, MathError> {
    if depth > MAX_MATH_DEPTH { return Err(MathError::RecursionLimitExceeded); }
    cur.skip_ws();
    match cur.peek() {
        Some('+') => { cur.bump(); parse_math_unary(cur, ctx, depth + 1) }
        Some('-') => { cur.bump(); Ok(-parse_math_unary(cur, ctx, depth + 1)?) }
        _ => parse_math_primary(cur, ctx, depth + 1),
    }
}

fn parse_math_primary(cur: &mut Cursor<'_>, ctx: &LengthContext, depth: usize) -> Result<f64, MathError> {
    if depth > MAX_MATH_DEPTH { return Err(MathError::RecursionLimitExceeded); }
    cur.skip_ws();
    let Some(ch) = cur.peek() else { return Err(MathError::Empty) };
    if ch == '(' {
        cur.bump();
        let v = parse_math_add(cur, ctx, depth + 1)?;
        cur.skip_ws();
        if cur.bump() != Some(')') {
            return Err(MathError::InvalidSyntax("missing ')'".into()));
        }
        return Ok(v);
    }
    if ch.is_ascii_alphabetic() {
        let func = cur.read_ident().to_ascii_lowercase();
        cur.skip_ws();
        if cur.peek() != Some('(') {
            return Err(MathError::InvalidSyntax(func));
        }
        cur.bump();
        let mut args = Vec::new();
        loop {
            cur.skip_ws();
            if cur.peek() == Some(')') { cur.bump(); break; }
            args.push(parse_math_add(cur, ctx, depth + 1)?);
            cur.skip_ws();
            match cur.peek() {
                Some(',') => { cur.bump(); }
                Some(')') => { cur.bump(); break; }
                _ => return Err(MathError::InvalidSyntax(format!("expected ',' or ')' in {}()", func))),
            }
        }
        return eval_math_function(&func, &args);
    }
    if ch.is_ascii_digit() || ch == '.' {
        return parse_number_and_unit(cur, ctx);
    }
    Err(MathError::InvalidSyntax(ch.to_string()))
}

fn parse_number_and_unit(cur: &mut Cursor<'_>, ctx: &LengthContext) -> Result<f64, MathError> {
    let (start, mut saw_dot) = (cur.pos, false);
    while let Some(c) = cur.peek() {
        if c.is_ascii_digit() {
            cur.bump();
        } else if c == '.' && !saw_dot {
            saw_dot = true;
            cur.bump();
        } else {
            break;
        }
    }
    if matches!(cur.peek(), Some('e' | 'E')) {
        let saved = cur.pos;
        cur.bump();
        if matches!(cur.peek(), Some('+' | '-')) { cur.bump(); }
        let exp_start = cur.pos;
        while cur.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) { cur.bump(); }
        if cur.pos == exp_start { cur.pos = saved; }
    }
    let num_str = &cur.src[start..cur.pos];
    let num = num_str.parse::<f64>().map_err(|_| MathError::InvalidSyntax(num_str.into()))?;
    let unit_start = cur.pos;
    if cur.peek() == Some('%') {
        cur.bump();
    } else {
        while cur.peek().map(|c| c.is_ascii_alphabetic()).unwrap_or(false) { cur.bump(); }
    }
    let unit = cur.src[unit_start..cur.pos].to_ascii_lowercase();
    resolve_unit(num, &unit, ctx)
}

fn resolve_unit(num: f64, unit: &str, ctx: &LengthContext) -> Result<f64, MathError> {
    let val = match unit {
        "" | "px" => num,
        "%" => num * ctx.percentage_base_px / 100.0,
        "em" => num * ctx.font_size_px,
        "rem" => num * ctx.root_font_size_px,
        "vw" => num * ctx.viewport_width_px / 100.0,
        "vh" => num * ctx.viewport_height_px / 100.0,
        "dvh" | "svh" | "lvh" => num * ctx.dynamic_viewport_height_px / 100.0,
        "vmin" => num * ctx.viewport_width_px.min(ctx.viewport_height_px) / 100.0,
        "vmax" => num * ctx.viewport_width_px.max(ctx.viewport_height_px) / 100.0,
        "pt" => num * (96.0 / 72.0),
        "in" => num * 96.0,
        "cm" => num * (96.0 / 2.54),
        "mm" => num * (96.0 / 25.4),
        "ch" => num * ctx.font_size_px * 0.5,
        other => return Err(MathError::UnknownUnit(other.to_string())),
    };
    if val.is_finite() { Ok(val) } else { Err(MathError::NonFiniteResult) }
}

fn eval_math_function(func: &str, args: &[f64]) -> Result<f64, MathError> {
    match func {
        "calc" if args.len() == 1 => Ok(args[0]),
        "calc" => Err(MathError::InvalidArgCount { func: "calc".into(), expected: "1", got: args.len() }),
        "min" if !args.is_empty() => Ok(args.iter().copied().fold(f64::INFINITY, f64::min)),
        "min" => Err(MathError::InvalidArgCount { func: "min".into(), expected: ">= 1", got: 0 }),
        "max" if !args.is_empty() => Ok(args.iter().copied().fold(f64::NEG_INFINITY, f64::max)),
        "max" => Err(MathError::InvalidArgCount { func: "max".into(), expected: ">= 1", got: 0 }),
        "clamp" if args.len() == 3 => Ok(args[0].max(args[1].min(args[2]))),
        "clamp" => Err(MathError::InvalidArgCount { func: "clamp".into(), expected: "3", got: args.len() }),
        other => Err(MathError::UnknownFunction(other.to_string())),
    }
}

// ===========================================================================
// 5. CSS Custom Properties (`CustomPropertyEnv`, `var()`, `@property`)
// ===========================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PropertySyntax {
    Universal,
    Length,
    Color,
    Number,
    Integer,
    Percentage,
    Union(Vec<PropertySyntax>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropertyRegistration {
    pub name: String,
    pub syntax: PropertySyntax,
    pub inherits: bool,
    pub initial_value: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CustomPropertyError {
    InvalidPropertyName(String),
    MissingDescriptor(&'static str),
    InvalidSyntaxDescriptor(String),
    InvalidInitialValue(String),
    ParseError(String),
}

impl PropertySyntax {
    pub fn parse(raw: &str) -> Result<Self, CustomPropertyError> {
        let trimmed = raw.trim().trim_matches('"').trim_matches('\'').trim();
        if trimmed == "*" { return Ok(Self::Universal); }
        let parts: Vec<&str> = trimmed.split('|').map(str::trim).collect();
        if parts.len() > 1 {
            let mut items = Vec::with_capacity(parts.len());
            for p in parts { items.push(Self::parse_atom(p)?); }
            return Ok(Self::Union(items));
        }
        Self::parse_atom(trimmed)
    }

    fn parse_atom(atom: &str) -> Result<Self, CustomPropertyError> {
        match atom.to_ascii_lowercase().as_str() {
            "*" => Ok(Self::Universal),
            "<length>" => Ok(Self::Length),
            "<color>" => Ok(Self::Color),
            "<number>" => Ok(Self::Number),
            "<integer>" => Ok(Self::Integer),
            "<percentage>" => Ok(Self::Percentage),
            "<length-percentage>" => Ok(Self::Union(vec![Self::Length, Self::Percentage])),
            other => Err(CustomPropertyError::InvalidSyntaxDescriptor(other.to_string())),
        }
    }

    pub fn validate_value(&self, value: &str) -> bool {
        let v = value.trim();
        if v.is_empty() { return false; }
        match self {
            Self::Universal => true,
            Self::Number => is_css_number(v),
            Self::Integer => is_css_integer(v),
            Self::Percentage => v.strip_suffix('%').map(is_css_number).unwrap_or(false),
            Self::Length => is_css_length(v),
            Self::Color => is_css_color(v),
            Self::Union(variants) => variants.iter().any(|s| s.validate_value(v)),
        }
    }
}

/// Parses a `@property --name { syntax: "..."; inherits: true|false; initial-value: ...; }` rule.
pub fn parse_at_property(rule: &str) -> Result<PropertyRegistration, CustomPropertyError> {
    let rest = rule
        .trim()
        .strip_prefix("@property")
        .ok_or_else(|| CustomPropertyError::ParseError("expected @property".into()))?
        .trim();
    let open = rest.find('{').ok_or_else(|| CustomPropertyError::ParseError("missing '{'".into()))?;
    let close = rest.rfind('}').ok_or_else(|| CustomPropertyError::ParseError("missing '}'".into()))?;
    if close <= open {
        return Err(CustomPropertyError::ParseError("malformed block".into()));
    }
    let name = rest[..open].trim().to_string();
    if !name.starts_with("--") || name.len() <= 2 {
        return Err(CustomPropertyError::InvalidPropertyName(name));
    }
    let (mut syntax, mut inherits, mut initial_value) = (None, None, None);
    for decl in rest[open + 1..close].split(';') {
        if let Some((k, v)) = split_declaration(decl.trim()) {
            match k.to_ascii_lowercase().as_str() {
                "syntax" => syntax = Some(PropertySyntax::parse(&v)?),
                "inherits" => {
                    inherits = match v.to_ascii_lowercase().as_str() {
                        "true" => Some(true),
                        "false" => Some(false),
                        _ => return Err(CustomPropertyError::ParseError(format!("invalid inherits: {}", v))),
                    };
                }
                "initial-value" => initial_value = Some(v),
                _ => {}
            }
        }
    }
    let syntax = syntax.ok_or(CustomPropertyError::MissingDescriptor("syntax"))?;
    let inherits = inherits.ok_or(CustomPropertyError::MissingDescriptor("inherits"))?;
    if syntax != PropertySyntax::Universal {
        let init = initial_value.as_deref().ok_or(CustomPropertyError::MissingDescriptor("initial-value"))?;
        if !syntax.validate_value(init) {
            return Err(CustomPropertyError::InvalidInitialValue(init.to_string()));
        }
    }
    Ok(PropertyRegistration { name, syntax, inherits, initial_value })
}

/// Scoped CSS custom property environment supporting inheritance, `@property` typed
/// registration, nested `var()` fallbacks, and cycle detection.
#[derive(Clone, Debug, Default)]
pub struct CustomPropertyEnv {
    values: BTreeMap<String, String>,
    registry: BTreeMap<String, PropertyRegistration>,
    parent: Option<Box<CustomPropertyEnv>>,
}

impl CustomPropertyEnv {
    pub fn new() -> Self { Self::default() }

    pub fn child_scope(&self) -> Self {
        Self {
            values: BTreeMap::new(),
            registry: self.registry.clone(),
            parent: Some(Box::new(self.clone())),
        }
    }

    pub fn register_property(&mut self, reg: PropertyRegistration) -> Result<(), CustomPropertyError> {
        if !reg.name.starts_with("--") || reg.name.len() <= 2 {
            return Err(CustomPropertyError::InvalidPropertyName(reg.name));
        }
        if reg.syntax != PropertySyntax::Universal {
            let init = reg.initial_value.as_deref().ok_or(CustomPropertyError::MissingDescriptor("initial-value"))?;
            if !reg.syntax.validate_value(init) {
                return Err(CustomPropertyError::InvalidInitialValue(init.to_string()));
            }
        }
        self.registry.insert(reg.name.clone(), reg);
        Ok(())
    }

    pub fn register_at_property(&mut self, rule: &str) -> Result<(), CustomPropertyError> {
        self.register_property(parse_at_property(rule)?)
    }

    pub fn set(&mut self, name: &str, value: &str) {
        self.values.insert(name.to_string(), value.trim().to_string());
    }

    /// Computes `--name`, returning `None` if undefined or guaranteed-invalid (e.g. cyclic).
    pub fn get(&self, name: &str) -> Option<String> {
        let mut stack = BTreeSet::new();
        self.resolve_property(name, &mut stack)
    }

    /// Resolves all `var(--name[, fallback])` references inside an arbitrary CSS value string.
    pub fn resolve_var(&self, input: &str) -> Option<String> {
        let mut stack = BTreeSet::new();
        self.expand_vars(input, &mut stack)
    }

    fn lookup_reg(&self, name: &str) -> Option<&PropertyRegistration> {
        self.registry
            .get(name)
            .or_else(|| self.parent.as_deref().and_then(|p| p.lookup_reg(name)))
    }

    fn resolve_property(&self, name: &str, stack: &mut BTreeSet<String>) -> Option<String> {
        if stack.contains(name) {
            return None; // Cycle detected -> guaranteed-invalid.
        }
        let reg = self.lookup_reg(name);
        if let Some(raw) = self.values.get(name) {
            stack.insert(name.to_string());
            let expanded = self.expand_vars(raw, stack);
            stack.remove(name);
            if let Some(val) = expanded {
                if let Some(r) = reg {
                    if r.syntax.validate_value(&val) {
                        return Some(val);
                    }
                    if r.inherits {
                        if let Some(pv) = self.parent.as_deref().and_then(|p| p.resolve_property(name, stack)) {
                            return Some(pv);
                        }
                    }
                    return r.initial_value.clone();
                }
                return Some(val);
            }
            return None;
        }
        if reg.map(|r| r.inherits).unwrap_or(true) {
            if let Some(pv) = self.parent.as_deref().and_then(|p| p.resolve_property(name, stack)) {
                return Some(pv);
            }
        }
        reg.and_then(|r| r.initial_value.clone())
    }

    fn expand_vars(&self, input: &str, stack: &mut BTreeSet<String>) -> Option<String> {
        let (bytes, mut out, mut i) = (input.as_bytes(), String::with_capacity(input.len()), 0usize);
        while i < bytes.len() {
            if i + 4 <= bytes.len()
                && bytes[i..i + 4].eq_ignore_ascii_case(b"var(")
                && (i == 0 || !is_ident_byte(bytes[i - 1]))
            {
                let close = find_matching_paren(input, i + 3)?;
                let inner = &input[i + 4..close];
                let (prop, fb) = split_var_args(inner)?;
                if !prop.starts_with("--") || prop.len() <= 2 {
                    return None;
                }
                if let Some(resolved) = self.resolve_property(prop, stack) {
                    out.push_str(&resolved);
                } else if let Some(fallback) = fb {
                    out.push_str(&self.expand_vars(fallback, stack)?);
                } else {
                    return None;
                }
                i = close + 1;
            } else {
                let ch = input[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        Some(out)
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn split_var_args(inner: &str) -> Option<(&str, Option<&str>)> {
    let (bytes, mut depth, mut quote, mut i) = (inner.as_bytes(), 0usize, None::<u8>, 0usize);
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() { i += 2; continue; }
            if b == q { quote = None; }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => return Some((inner[..i].trim(), Some(inner[i + 1..].trim()))),
            _ => {}
        }
        i += 1;
    }
    Some((inner.trim(), None))
}

fn is_css_integer(s: &str) -> bool {
    let s = s.strip_prefix('+').or_else(|| s.strip_prefix('-')).unwrap_or(s);
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_css_number(s: &str) -> bool {
    s.parse::<f64>().map(|v| v.is_finite()).unwrap_or(false)
}

fn is_css_length(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    if matches!(lower.as_str(), "0" | "+0" | "-0") {
        return true;
    }
    if ["calc(", "min(", "max(", "clamp("].iter().any(|p| lower.starts_with(p)) {
        return eval_css_math(&lower, &LengthContext::default()).is_ok();
    }
    let split = lower.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(lower.len());
    is_css_number(&lower[..split])
        && matches!(
            &lower[split..],
            "px" | "em" | "rem" | "vw" | "vh" | "dvh" | "svh" | "lvh"
                | "vmin" | "vmax" | "pt" | "cm" | "mm" | "in" | "ch"
        )
}

fn is_css_color(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if lower.ends_with(')')
        && ["rgb(", "rgba(", "hsl(", "hsla(", "oklch(", "lab(", "color("]
            .iter()
            .any(|p| lower.starts_with(p))
    {
        return true;
    }
    const NAMED: &[&str] = &[
        "transparent", "currentcolor", "black", "white", "red", "green", "blue", "yellow",
        "cyan", "magenta", "orange", "purple", "pink", "gray", "grey", "silver", "maroon",
        "olive", "lime", "aqua", "teal", "navy", "fuchsia", "rebeccapurple", "indigo",
        "violet", "gold", "coral", "crimson", "tomato",
    ];
    NAMED.contains(&lower.as_str())
}

// ===========================================================================
// 6. `@media` & `@supports` Conditional Rule Evaluator
// ===========================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorScheme { Light, Dark }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReducedMotion { NoPreference, Reduce }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoverCapability { None, Hover }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerCapability { None, Coarse, Fine }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaType { All, Screen, Print }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaEnv {
    pub width_px: f64,
    pub height_px: f64,
    pub color_scheme: ColorScheme,
    pub reduced_motion: ReducedMotion,
    pub hover: HoverCapability,
    pub pointer: PointerCapability,
    pub media_type: MediaType,
    pub dppx: f64,
    pub root_font_size_px: f64,
}

impl Default for MediaEnv {
    fn default() -> Self {
        Self {
            width_px: 1280.0,
            height_px: 720.0,
            color_scheme: ColorScheme::Light,
            reduced_motion: ReducedMotion::NoPreference,
            hover: HoverCapability::Hover,
            pointer: PointerCapability::Fine,
            media_type: MediaType::Screen,
            dppx: 1.0,
            root_font_size_px: 16.0,
        }
    }
}

/// Evaluates a CSS `@media` query list (with or without leading `@media`).
pub fn eval_media_query(query: &str, env: &MediaEnv) -> bool {
    let q = query.trim().strip_prefix("@media").map(str::trim).unwrap_or(query.trim());
    if q.is_empty() { return true; }
    let Ok(parts) = split_top_level(q, ',') else { return false };
    parts.into_iter().any(|part| {
        let tokens = tokenize_condition(part.trim());
        let mut pos = 0usize;
        !tokens.is_empty()
            && eval_cond_or(&tokens, &mut pos, &|atom| eval_media_atom(atom, env))
            && pos == tokens.len()
    })
}

fn media_length_ctx(env: &MediaEnv) -> LengthContext {
    LengthContext {
        font_size_px: env.root_font_size_px,
        root_font_size_px: env.root_font_size_px,
        viewport_width_px: env.width_px,
        viewport_height_px: env.height_px,
        dynamic_viewport_height_px: env.height_px,
        percentage_base_px: env.width_px,
    }
}

fn eval_media_atom(atom: &str, env: &MediaEnv) -> bool {
    let lower = atom.trim().to_ascii_lowercase();
    match lower.as_str() {
        "all" | "only" => return true,
        "screen" => return matches!(env.media_type, MediaType::Screen | MediaType::All),
        "print" => return matches!(env.media_type, MediaType::Print | MediaType::All),
        _ => {}
    }
    if !lower.contains(':') {
        for (op, cmp) in [(">=", 2i8), ("<=", -2), (">", 1), ("<", -1), ("=", 0)] {
            if let Some(idx) = lower.find(op) {
                let (l, r) = (lower[..idx].trim(), lower[idx + op.len()..].trim());
                let (Some(lv), Some(rv)) = (media_num(l, env), media_num(r, env)) else { return false };
                return match cmp {
                    2 => lv >= rv,
                    -2 => lv <= rv,
                    1 => lv > rv,
                    -1 => lv < rv,
                    _ => (lv - rv).abs() < 1e-6,
                };
            }
        }
    }
    let Some((feature, value)) = split_declaration(&lower) else {
        return match lower.as_str() {
            "hover" => env.hover == HoverCapability::Hover,
            "prefers-reduced-motion" => env.reduced_motion == ReducedMotion::Reduce,
            "color" => true,
            _ => false,
        };
    };
    let ctx = media_length_ctx(env);
    match feature.as_str() {
        "min-width" => eval_css_math(&value, &ctx).map(|px| env.width_px >= px).unwrap_or(false),
        "max-width" => eval_css_math(&value, &ctx).map(|px| env.width_px <= px).unwrap_or(false),
        "width" => eval_css_math(&value, &ctx).map(|px| (env.width_px - px).abs() < 1e-6).unwrap_or(false),
        "min-height" => eval_css_math(&value, &ctx).map(|px| env.height_px >= px).unwrap_or(false),
        "max-height" => eval_css_math(&value, &ctx).map(|px| env.height_px <= px).unwrap_or(false),
        "height" => eval_css_math(&value, &ctx).map(|px| (env.height_px - px).abs() < 1e-6).unwrap_or(false),
        "prefers-color-scheme" => matches!(
            (value.as_str(), env.color_scheme),
            ("dark", ColorScheme::Dark) | ("light", ColorScheme::Light)
        ),
        "prefers-reduced-motion" => matches!(
            (value.as_str(), env.reduced_motion),
            ("reduce", ReducedMotion::Reduce) | ("no-preference", ReducedMotion::NoPreference)
        ),
        "hover" => matches!(
            (value.as_str(), env.hover),
            ("hover", HoverCapability::Hover) | ("none", HoverCapability::None)
        ),
        "pointer" => matches!(
            (value.as_str(), env.pointer),
            ("fine", PointerCapability::Fine)
                | ("coarse", PointerCapability::Coarse)
                | ("none", PointerCapability::None)
        ),
        "orientation" => match value.as_str() {
            "portrait" => env.height_px >= env.width_px,
            "landscape" => env.width_px > env.height_px,
            _ => false,
        },
        "min-resolution" => parse_dppx(&value).map(|r| env.dppx >= r).unwrap_or(false),
        "max-resolution" => parse_dppx(&value).map(|r| env.dppx <= r).unwrap_or(false),
        _ => false,
    }
}

fn media_num(tok: &str, env: &MediaEnv) -> Option<f64> {
    match tok {
        "width" => Some(env.width_px),
        "height" => Some(env.height_px),
        other => eval_css_math(other, &media_length_ctx(env)).ok(),
    }
}

fn parse_dppx(val: &str) -> Option<f64> {
    if let Some(n) = val.strip_suffix("dppx").or_else(|| val.strip_suffix('x')) {
        n.trim().parse::<f64>().ok()
    } else if let Some(n) = val.strip_suffix("dpi") {
        n.trim().parse::<f64>().ok().map(|d| d / 96.0)
    } else {
        None
    }
}

/// Registry of supported CSS properties & values for `@supports`.
#[derive(Clone, Debug, Default)]
pub struct SupportsRegistry {
    properties: BTreeMap<String, Option<Vec<String>>>,
}

impl SupportsRegistry {
    pub fn standard() -> Self {
        let mut reg = Self::default();
        reg.register_values(
            "display",
            &["block", "inline", "inline-block", "flex", "inline-flex", "grid", "inline-grid", "none", "contents", "flow-root", "table"],
        );
        reg.register_values("position", &["static", "relative", "absolute", "fixed", "sticky"]);
        reg.register_values("container-type", &["normal", "size", "inline-size"]);
        reg.register_values("overflow", &["visible", "hidden", "clip", "scroll", "auto"]);
        reg.register_values("box-sizing", &["content-box", "border-box"]);
        reg.register_values("grid-template-columns", &["subgrid", "none", "auto"]);
        for prop in [
            "color", "background", "background-color", "width", "height", "min-width", "max-width",
            "margin", "padding", "gap", "row-gap", "column-gap", "aspect-ratio", "transform",
            "opacity", "z-index", "backdrop-filter", "filter", "border", "border-radius",
            "font-size", "line-height",
        ] {
            reg.register_any(prop);
        }
        reg
    }

    pub fn register_any(&mut self, property: &str) {
        self.properties.insert(property.to_ascii_lowercase(), None);
    }

    pub fn register_values(&mut self, property: &str, values: &[&str]) {
        self.properties.insert(
            property.to_ascii_lowercase(),
            Some(values.iter().map(|v| v.to_ascii_lowercase()).collect()),
        );
    }

    pub fn supports_declaration(&self, property: &str, value: &str) -> bool {
        let (prop, val) = (property.trim().to_ascii_lowercase(), value.trim().to_ascii_lowercase());
        if prop.is_empty() || val.is_empty() { return false; }
        if prop.starts_with("--") && prop.len() > 2 { return true; }
        match self.properties.get(&prop) {
            Some(None) => true,
            Some(Some(allowed)) => {
                allowed.iter().any(|a| a == &val)
                    || matches!(val.as_str(), "inherit" | "initial" | "unset" | "revert")
            }
            None => false,
        }
    }
}

/// Evaluates a CSS `@supports` condition using `registry`.
pub fn eval_supports_query(query: &str, registry: &SupportsRegistry) -> bool {
    let q = query.trim().strip_prefix("@supports").map(str::trim).unwrap_or(query.trim());
    let tokens = tokenize_condition(q);
    let mut pos = 0usize;
    !tokens.is_empty()
        && eval_cond_or(&tokens, &mut pos, &|atom| eval_supports_atom(atom, registry))
        && pos == tokens.len()
}

/// Evaluates `@supports` against [`SupportsRegistry::standard`].
pub fn eval_supports_standard(query: &str) -> bool {
    eval_supports_query(query, &SupportsRegistry::standard())
}

fn eval_supports_atom(atom: &str, registry: &SupportsRegistry) -> bool {
    let trimmed = atom.trim();
    if let Some(rest) = trimmed.strip_prefix("selector(").or_else(|| trimmed.strip_prefix("SELECTOR(")) {
        return rest.strip_suffix(')').map(|inner| Selector4::parse(inner).is_ok()).unwrap_or(false);
    }
    split_declaration(trimmed)
        .map(|(p, v)| registry.supports_declaration(&p, &v))
        .unwrap_or(false)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CondToken { LParen, RParen, And, Or, Not, Atom(String) }

fn tokenize_condition(input: &str) -> Vec<CondToken> {
    let (bytes, mut tokens, mut i) = (input.as_bytes(), Vec::new(), 0usize);
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() { i += 1; }
        if i >= bytes.len() { break; }
        if bytes[i] == b'(' {
            if let Some(close) = find_matching_paren(input, i) {
                let inner = input[i + 1..close].trim();
                if is_compound_group(inner) {
                    tokens.push(CondToken::LParen);
                    i += 1;
                } else {
                    tokens.push(CondToken::Atom(inner.to_string()));
                    i = close + 1;
                }
            } else {
                tokens.push(CondToken::LParen);
                i += 1;
            }
            continue;
        }
        if bytes[i] == b')' {
            tokens.push(CondToken::RParen);
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'(' | b')') {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'(' {
            if let Some(close) = find_matching_paren(input, i) {
                tokens.push(CondToken::Atom(input[start..=close].to_string()));
                i = close + 1;
                continue;
            }
        }
        match input[start..i].to_ascii_lowercase().as_str() {
            "and" => tokens.push(CondToken::And),
            "or" => tokens.push(CondToken::Or),
            "not" => tokens.push(CondToken::Not),
            "only" => {}
            _ => tokens.push(CondToken::Atom(input[start..i].to_string())),
        }
    }
    tokens
}

fn find_matching_paren(s: &str, open_idx: usize) -> Option<usize> {
    let (bytes, mut depth, mut quote, mut i) = (s.as_bytes(), 0usize, None::<u8>, open_idx);
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() { i += 2; continue; }
            if b == q { quote = None; }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 { return Some(i); }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn is_compound_group(inner: &str) -> bool {
    let lower = inner.trim().to_ascii_lowercase();
    if lower.starts_with("not ") || lower.starts_with("not(") || lower.starts_with('(') {
        return true;
    }
    let (bytes, mut depth) = (lower.as_bytes(), 0usize);
    for i in 0..bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            for kw in ["and", "or"] {
                if lower[i..].starts_with(kw)
                    && i > 0
                    && bytes[i - 1].is_ascii_whitespace()
                    && bytes.get(i + kw.len()).map(|&b| b.is_ascii_whitespace() || b == b'(').unwrap_or(false)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn eval_cond_or<F: Fn(&str) -> bool>(tokens: &[CondToken], pos: &mut usize, eval: &F) -> bool {
    let mut lhs = eval_cond_and(tokens, pos, eval);
    while matches!(tokens.get(*pos), Some(CondToken::Or)) {
        *pos += 1;
        let rhs = eval_cond_and(tokens, pos, eval);
        lhs = lhs || rhs;
    }
    lhs
}

fn eval_cond_and<F: Fn(&str) -> bool>(tokens: &[CondToken], pos: &mut usize, eval: &F) -> bool {
    let mut lhs = eval_cond_not(tokens, pos, eval);
    while matches!(tokens.get(*pos), Some(CondToken::And)) {
        *pos += 1;
        let rhs = eval_cond_not(tokens, pos, eval);
        lhs = lhs && rhs;
    }
    lhs
}

fn eval_cond_not<F: Fn(&str) -> bool>(tokens: &[CondToken], pos: &mut usize, eval: &F) -> bool {
    if matches!(tokens.get(*pos), Some(CondToken::Not)) {
        *pos += 1;
        return !eval_cond_not(tokens, pos, eval);
    }
    match tokens.get(*pos) {
        Some(CondToken::LParen) => {
            *pos += 1;
            let v = eval_cond_or(tokens, pos, eval);
            if matches!(tokens.get(*pos), Some(CondToken::RParen)) { *pos += 1; }
            v
        }
        Some(CondToken::Atom(s)) => { *pos += 1; eval(s) }
        _ => false,
    }
}

// ===========================================================================
// 7. Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn test_has_child_descendant_and_sibling_matching() {
        let mut dom = DomTree::new();
        let root = dom.add_node(DomElement::new("main"));
        let card1 = dom.add_child(root, DomElement::new("article").with_class("card"));
        let _img = dom.add_child(card1, DomElement::new("img").with_attr("src", "hero.png"));
        let body1 = dom.add_child(card1, DomElement::new("div").with_class("body"));
        let _badge = dom.add_child(body1, DomElement::new("span").with_class("badge"));
        let card2 = dom.add_child(root, DomElement::new("article").with_class("card"));
        let _p = dom.add_child(card2, DomElement::new("p"));

        assert!(Selector4::parse("article.card:has(> img)").unwrap().matches(&dom, card1));
        assert!(!Selector4::parse("article.card:has(> img)").unwrap().matches(&dom, card2));
        assert!(Selector4::parse(".card:has(.badge)").unwrap().matches(&dom, card1));
        assert!(!Selector4::parse(".card:has(.badge)").unwrap().matches(&dom, card2));
        assert!(Selector4::parse(".card:has(> .body > .badge)").unwrap().matches(&dom, card1));
        assert!(Selector4::parse("article.card:has(+ article.card)").unwrap().matches(&dom, card1));
        assert!(!Selector4::parse("article.card:has(+ article.card)").unwrap().matches(&dom, card2));
    }

    #[test]
    fn test_is_where_not_has_specificity_rules() {
        assert_eq!(Selector4::parse(":is(#hero, .card, div)").unwrap().specificity(), Specificity(1, 0, 0));
        assert_eq!(Selector4::parse(":where(#hero, .card, div)").unwrap().specificity(), Specificity(0, 0, 0));
        assert_eq!(Selector4::parse("div:where(#hero, .card)").unwrap().specificity(), Specificity(0, 0, 1));
        assert_eq!(Selector4::parse("button:not(.disabled, #primary)").unwrap().specificity(), Specificity(1, 0, 1));
        assert_eq!(Selector4::parse("section:has(> img, #featured .badge)").unwrap().specificity(), Specificity(1, 1, 1));
        assert_eq!(Selector4::parse(":nth-child(2n+1 of .item, #special)").unwrap().specificity(), Specificity(1, 1, 0));
    }

    #[test]
    fn test_is_where_not_matching() {
        let mut dom = DomTree::new();
        let root = dom.add_node(DomElement::new("div"));
        let h1 = dom.add_child(root, DomElement::new("h1").with_class("title"));
        let h2 = dom.add_child(root, DomElement::new("h2").with_class("subtitle"));
        let p = dom.add_child(root, DomElement::new("p").with_class("muted"));

        let headings = Selector4::parse(":is(h1, h2)").unwrap();
        assert!(headings.matches(&dom, h1));
        assert!(headings.matches(&dom, h2));
        assert!(!headings.matches(&dom, p));

        let non_muted = Selector4::parse(":where(h1, h2, p):not(.muted, .hidden)").unwrap();
        assert!(non_muted.matches(&dom, h1));
        assert!(non_muted.matches(&dom, h2));
        assert!(!non_muted.matches(&dom, p));
    }

    #[test]
    fn test_nth_child_and_nth_last_child_of_selector() {
        let mut dom = DomTree::new();
        let ul = dom.add_node(DomElement::new("ul"));
        let li0 = dom.add_child(ul, DomElement::new("li").with_class("divider"));
        let li1 = dom.add_child(ul, DomElement::new("li").with_class("item"));
        let li2 = dom.add_child(ul, DomElement::new("li").with_class("item"));
        let li3 = dom.add_child(ul, DomElement::new("li").with_class("divider"));
        let li4 = dom.add_child(ul, DomElement::new("li").with_class("item"));
        let li5 = dom.add_child(ul, DomElement::new("li").with_class("item"));

        let odd_items = Selector4::parse("li:nth-child(2n+1 of .item)").unwrap();
        assert!(!odd_items.matches(&dom, li0));
        assert!(odd_items.matches(&dom, li1));
        assert!(!odd_items.matches(&dom, li2));
        assert!(!odd_items.matches(&dom, li3));
        assert!(odd_items.matches(&dom, li4));
        assert!(!odd_items.matches(&dom, li5));

        let first_two = Selector4::parse(":nth-child(-n+2 of .item)").unwrap();
        assert!(first_two.matches(&dom, li1));
        assert!(first_two.matches(&dom, li2));
        assert!(!first_two.matches(&dom, li4));

        let last_even = Selector4::parse(":nth-last-child(even of .item)").unwrap();
        assert!(last_even.matches(&dom, li1));
        assert!(!last_even.matches(&dom, li2));
        assert!(last_even.matches(&dom, li4));
        assert!(!last_even.matches(&dom, li5));
    }

    #[test]
    fn test_css_nesting_desugar_explicit_and_implicit() {
        let nested = r#"
            .card {
                padding: 16px;
                &.active { border-color: blue; }
                & > .item { margin: 4px; }
                .dark & { background: #111; }
                .title {
                    font-size: 20px;
                    &:hover { color: red; }
                }
            }
        "#;
        let flat = desugar_nested_css(nested).unwrap();
        let selectors: Vec<&str> = flat.iter().map(|r| r.selector.as_str()).collect();
        assert_eq!(
            selectors,
            vec![".card", ".card.active", ".card > .item", ".dark .card", ".card .title", ".card .title:hover"]
        );
        assert_eq!(flat[0].declarations, vec![("padding".into(), "16px".into())]);
        assert_eq!(flat[3].declarations, vec![("background".into(), "#111".into())]);
    }

    #[test]
    fn test_css_nesting_with_at_media_bubbling() {
        let nested = ".grid { display: grid; @media (min-width: 768px) { gap: 24px; } }";
        let flat = desugar_nested_css(nested).unwrap();
        assert_eq!(flat.len(), 2);
        assert_eq!(flat[1].selector, ".grid");
        assert_eq!(flat[1].at_rules, vec!["@media (min-width: 768px)".to_string()]);
        assert_eq!(flat[1].declarations, vec![("gap".into(), "24px".into())]);
    }

    #[test]
    fn test_css_math_calc_min_max_clamp_mixed_units() {
        let ctx = LengthContext {
            font_size_px: 20.0,
            root_font_size_px: 16.0,
            viewport_width_px: 1000.0,
            viewport_height_px: 800.0,
            dynamic_viewport_height_px: 750.0,
            percentage_base_px: 500.0,
        };
        assert!(approx_eq(eval_css_math("calc(10px + 2 * 3em)", &ctx).unwrap(), 130.0));
        assert!(approx_eq(eval_css_math("calc(50% + 1rem + 10vw - 10dvh)", &ctx).unwrap(), 291.0));
        assert!(approx_eq(eval_css_math("max(100px, min(100%, 40vh))", &ctx).unwrap(), 320.0));
        assert!(approx_eq(eval_css_math("clamp(1rem, 2vw + 0.5rem, 3rem)", &ctx).unwrap(), 28.0));
        assert!(approx_eq(eval_css_math("clamp(50px, 30px, 20px)", &ctx).unwrap(), 50.0));
    }

    #[test]
    fn test_css_math_divide_by_zero_guard() {
        let ctx = LengthContext::default();
        assert_eq!(eval_css_math("calc(100px / 0)", &ctx), Err(MathError::DivisionByZero));
        assert_eq!(eval_css_math("calc(100px / (5 - 5))", &ctx), Err(MathError::DivisionByZero));
    }

    #[test]
    fn test_custom_property_var_nested_fallback_and_inheritance() {
        let mut root = CustomPropertyEnv::new();
        root.set("--brand", "#3366ff");
        root.set("--space", "12px");

        let mut child = root.child_scope();
        child.set("--btn-bg", "var(--override, var(--brand, #000))");

        assert_eq!(child.get("--btn-bg").as_deref(), Some("#3366ff"));
        assert_eq!(
            child.resolve_var("padding: var(--missing, var(--also-missing, 16px))").as_deref(),
            Some("padding: 16px")
        );
        assert_eq!(child.resolve_var("1px solid var(--brand)").as_deref(), Some("1px solid #3366ff"));
    }

    #[test]
    fn test_custom_property_cycle_detection() {
        let mut env = CustomPropertyEnv::new();
        env.set("--a", "var(--b)");
        env.set("--b", "var(--a)");
        env.set("--self", "var(--self)");

        assert_eq!(env.get("--a"), None);
        assert_eq!(env.get("--b"), None);
        assert_eq!(env.get("--self"), None);
        assert_eq!(env.resolve_var("var(--a, 24px)").as_deref(), Some("24px"));
    }

    #[test]
    fn test_at_property_typed_validation_and_non_inheritance() {
        let mut root = CustomPropertyEnv::new();
        root.register_at_property(
            r#"@property --accent { syntax: "<color>"; inherits: true; initial-value: #ff0000; }"#,
        ).unwrap();
        root.register_at_property(
            r#"@property --gap { syntax: "<length>"; inherits: false; initial-value: 8px; }"#,
        ).unwrap();
        root.register_at_property(
            r#"@property --scale { syntax: "<number>"; inherits: true; initial-value: 1; }"#,
        ).unwrap();

        assert_eq!(root.get("--accent").as_deref(), Some("#ff0000"));
        assert_eq!(root.get("--gap").as_deref(), Some("8px"));

        root.set("--accent", "rebeccapurple");
        root.set("--gap", "24px");
        root.set("--scale", "1.5");

        let mut child = root.child_scope();
        assert_eq!(child.get("--accent").as_deref(), Some("rebeccapurple"));
        assert_eq!(child.get("--gap").as_deref(), Some("8px"));

        child.set("--accent", "not-a-color-123");
        child.set("--gap", "blue");
        child.set("--scale", "12px");
        assert_eq!(child.get("--accent").as_deref(), Some("rebeccapurple"));
        assert_eq!(child.get("--gap").as_deref(), Some("8px"));
        assert_eq!(child.get("--scale").as_deref(), Some("1.5"));
    }

    #[test]
    fn test_media_and_supports_evaluator() {
        let env = MediaEnv {
            width_px: 1024.0,
            height_px: 768.0,
            color_scheme: ColorScheme::Dark,
            reduced_motion: ReducedMotion::Reduce,
            hover: HoverCapability::Hover,
            pointer: PointerCapability::Fine,
            media_type: MediaType::Screen,
            dppx: 2.0,
            root_font_size_px: 16.0,
        };
        assert!(eval_media_query("(min-width: 768px) and (max-width: 1200px) and (prefers-color-scheme: dark)", &env));
        assert!(eval_media_query("(prefers-reduced-motion: reduce) and (hover: hover)", &env));
        assert!(!eval_media_query("(min-width: 1280px) or (prefers-color-scheme: light)", &env));
        assert!(eval_media_query("not (max-width: 600px)", &env));
        assert!(eval_media_query("(width >= 1024px)", &env));

        assert!(eval_supports_standard("(display: grid) and (not (foo: bar))"));
        assert!(!eval_supports_standard("(display: grid) and (foo: bar)"));
        assert!(eval_supports_standard("(foo: bar) or (display: flex)"));
        assert!(eval_supports_standard("selector(:has(> img))"));
    }

    #[test]
    fn test_attribute_prefix_suffix_on_multibyte_values_do_not_panic() {
        let mut dom = DomTree::new();
        let e = dom.add_node(DomElement::new("p").with_attr("title", "\u{e9}"));
        let f = dom.add_node(DomElement::new("p").with_attr("title", "caf\u{e9}-x"));
        for sel in ["[title^=a]", "[title$=a]", "[title|=a]", "[title^=a i]", "[title$=a i]"] {
            assert!(!Selector4::parse(sel).unwrap().matches(&dom, e), "{sel}");
        }
        assert!(Selector4::parse("[title^=\"caf\u{e9}\"]").unwrap().matches(&dom, f));
        assert!(Selector4::parse("[title$=X i]").unwrap().matches(&dom, f));
        assert!(Selector4::parse("[title|=\"caf\u{e9}\"]").unwrap().matches(&dom, f));
    }
}
