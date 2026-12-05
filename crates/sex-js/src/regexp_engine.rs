// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` pure-Rust Thompson NFA (PikeVM) linear-time RegExp engine.
//!
//! Guarantees `O(N * M)` worst-case matching time (where `N` is input length and `M` is
//! compiled NFA instruction count) with **zero catastrophic backtracking** even on
//! adversarial patterns such as `(a+)+b` against long runs of `'a'`.
//!
//! Supported syntax & features:
//! - Flags (`RegExpFlags`): `i` (ignoreCase), `m` (multiline), `g` (global), `s` (dotAll).
//! - Literals and escapes (`\\`, `\.`, `\n`, `\r`, `\t`, `\f`, `\v`, `\0`, `\xHH`, etc.).
//! - Wildcard `.` (respecting `s` / `dotAll`).
//! - Anchors `^`, `$` (respecting `m` / `multiline`), word boundaries `\b`, `\B`.
//! - Character classes `[a-z]`, negated `[^...]`, and shorthand classes `\d`/`\D`, `\w`/`\W`, `\s`/`\S`.
//! - Alternation `|`, grouping `(...)` (capturing) and `(?:...)` (non-capturing).
//! - Greedy and lazy quantifiers: `*`, `+`, `?`, `{m}`, `{m,}`, `{m,n}`, `*?`, `+?`, `??`, `{m,n}?`.
//! - Submatch capture groups (`RegExpMatch`) and replacement (`replace`, `replace_all`).

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Upper bound on compiled NFA instructions to prevent memory exhaustion on
/// pathological bounded quantifiers like `a{1000000}`.
const MAX_NFA_INSTS: usize = 65_536;

/// Upper bound on nesting depth during pattern parsing.
const MAX_PARSE_DEPTH: usize = 128;

/// Errors returned when compiling an invalid or oversized regular expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegExpError {
    /// Unknown flag character in flags string.
    InvalidFlag(char),
    /// Unmatched `(` without closing `)`.
    UnclosedGroup,
    /// Unexpected closing `)`.
    UnmatchedParen,
    /// Unclosed character class `[...]`.
    UnclosedClass,
    /// Invalid range inside character class (e.g., `[z-a]`).
    InvalidClassRange,
    /// Quantifier applied to nothing (e.g., `*abc` or `|+`).
    NothingToRepeat,
    /// Invalid `{m,n}` quantifier syntax or `m > n`.
    InvalidQuantifier,
    /// Trailing backslash `\` with no escaped character.
    TrailingEscape,
    /// Pattern exceeds maximum nesting depth.
    NestingTooDeep,
    /// Compiled NFA exceeds [`MAX_NFA_INSTS`].
    PatternTooLarge,
}

/// ECMAScript RegExp flags (`i`, `m`, `g`, `s`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RegExpFlags {
    /// `i`: case-insensitive matching.
    pub ignore_case: bool,
    /// `m`: `^` and `$` match start/end of each line.
    pub multiline: bool,
    /// `g`: global stateful matching (`exec` advances `last_index`).
    pub global: bool,
    /// `s`: `.` matches line terminators (`\n`, `\r`, `\u{2028}`, `\u{2029}`).
    pub dot_all: bool,
}

impl RegExpFlags {
    /// Parses a flags string containing any combination of `i`, `m`, `g`, `s`.
    pub fn parse(flags: &str) -> Result<Self, RegExpError> {
        let mut out = Self::default();
        for ch in flags.chars() {
            match ch {
                'i' => out.ignore_case = true,
                'm' => out.multiline = true,
                'g' => out.global = true,
                's' => out.dot_all = true,
                other => return Err(RegExpError::InvalidFlag(other)),
            }
        }
        Ok(out)
    }
}

/// A single match result with byte span and capturing group spans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegExpMatch {
    /// Start byte offset of the full match in the input string.
    pub start: usize,
    /// End byte offset (exclusive) of the full match in the input string.
    pub end: usize,
    /// Capture group spans. Index `0` is always the full match `Some((start, end))`;
    /// indices `1..=group_count` correspond to parenthesized capturing groups `(...)`.
    pub captures: Vec<Option<(usize, usize)>>,
}

impl RegExpMatch {
    /// Returns the matched substring for the full match (group 0).
    pub fn as_str<'a>(&self, input: &'a str) -> &'a str {
        &input[self.start..self.end]
    }

    /// Returns the matched substring for capture group `index` (0 = full match).
    pub fn group<'a>(&self, input: &'a str, index: usize) -> Option<&'a str> {
        let (s, e) = (*self.captures.get(index)?)?;
        Some(&input[s..e])
    }
}

// ---------------------------------------------------------------------------
// Character class representation
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum ClassAtom {
    Range(char, char),
    Digit { negated: bool },
    Word { negated: bool },
    Space { negated: bool },
}

#[derive(Clone, Debug)]
struct CharClass {
    atoms: Vec<ClassAtom>,
    negated: bool,
    ignore_case: bool,
}

impl CharClass {
    fn matches(&self, ch: char) -> bool {
        let mut hit = false;
        for atom in &self.atoms {
            let m = match *atom {
                ClassAtom::Range(lo, hi) => {
                    if self.ignore_case {
                        char_in_range_ci(ch, lo, hi)
                    } else {
                        ch >= lo && ch <= hi
                    }
                }
                ClassAtom::Digit { negated } => ch.is_ascii_digit() ^ negated,
                ClassAtom::Word { negated } => is_word_char(ch) ^ negated,
                ClassAtom::Space { negated } => is_js_whitespace(ch) ^ negated,
            };
            if m {
                hit = true;
                break;
            }
        }
        hit ^ self.negated
    }
}

#[inline]
fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

#[inline]
fn is_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

#[inline]
fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\t' | '\n' | '\r' | '\x0B' | '\x0C' | '\u{00A0}' | '\u{FEFF}'
    ) || ch.is_whitespace()
}

#[inline]
fn chars_eq_ci(a: char, b: char) -> bool {
    if a == b {
        return true;
    }
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(&b);
    }
    a.to_lowercase().eq(b.to_lowercase())
}

#[inline]
fn char_in_range_ci(ch: char, lo: char, hi: char) -> bool {
    if ch >= lo && ch <= hi {
        return true;
    }
    if ch.is_ascii() && lo.is_ascii() && hi.is_ascii() {
        let lower = ch.to_ascii_lowercase();
        let upper = ch.to_ascii_uppercase();
        return (lower >= lo && lower <= hi) || (upper >= lo && upper <= hi);
    }
    let mut lower_it = ch.to_lowercase();
    if let Some(lc) = lower_it.next() {
        if lower_it.next().is_none() && lc >= lo && lc <= hi {
            return true;
        }
    }
    let mut upper_it = ch.to_uppercase();
    if let Some(uc) = upper_it.next() {
        if upper_it.next().is_none() && uc >= lo && uc <= hi {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// AST & recursive-descent parser
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Ast {
    Empty,
    Literal(char),
    Any,
    Class(CharClass),
    AssertStart,
    AssertEnd,
    AssertWordBoundary { negated: bool },
    Concat(Vec<Ast>),
    Alt(Vec<Ast>),
    Repeat {
        expr: alloc::boxed::Box<Ast>,
        min: usize,
        max: Option<usize>,
        greedy: bool,
    },
    Group {
        index: Option<usize>,
        expr: alloc::boxed::Box<Ast>,
    },
}

struct Parser<'a> {
    chars: Vec<char>,
    pos: usize,
    flags: RegExpFlags,
    group_count: usize,
    depth: usize,
    _marker: core::marker::PhantomData<&'a str>,
}

impl<'a> Parser<'a> {
    fn new(pattern: &'a str, flags: RegExpFlags) -> Self {
        Self {
            chars: pattern.chars().collect(),
            pos: 0,
            flags,
            group_count: 0,
            depth: 0,
            _marker: core::marker::PhantomData,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse(mut self) -> Result<(Ast, usize), RegExpError> {
        let ast = self.parse_alt()?;
        if self.pos < self.chars.len() {
            return Err(RegExpError::UnmatchedParen);
        }
        Ok((ast, self.group_count))
    }

    fn parse_alt(&mut self) -> Result<Ast, RegExpError> {
        let mut branches = Vec::new();
        branches.push(self.parse_concat()?);
        while self.peek() == Some('|') {
            self.bump();
            branches.push(self.parse_concat()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(Ast::Alt(branches))
        }
    }

    fn parse_concat(&mut self) -> Result<Ast, RegExpError> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == '|' || ch == ')' {
                break;
            }
            items.push(self.parse_quantified()?);
        }
        match items.len() {
            0 => Ok(Ast::Empty),
            1 => Ok(items.pop().unwrap()),
            _ => Ok(Ast::Concat(items)),
        }
    }

    fn parse_quantified(&mut self) -> Result<Ast, RegExpError> {
        let atom = self.parse_atom()?;
        let mut node = atom;
        while let Some(ch) = self.peek() {
            let (min, max) = match ch {
                '*' => {
                    self.bump();
                    (0, None)
                }
                '+' => {
                    self.bump();
                    (1, None)
                }
                '?' => {
                    self.bump();
                    (0, Some(1))
                }
                '{' => {
                    if let Some(bounds) = self.try_parse_brace_quantifier()? {
                        bounds
                    } else {
                        break;
                    }
                }
                _ => break,
            };
            let greedy = if self.peek() == Some('?') {
                self.bump();
                false
            } else {
                true
            };
            node = Ast::Repeat {
                expr: alloc::boxed::Box::new(node),
                min,
                max,
                greedy,
            };
        }
        Ok(node)
    }

    fn try_parse_brace_quantifier(&mut self) -> Result<Option<(usize, Option<usize>)>, RegExpError> {
        let saved = self.pos;
        if self.bump() != Some('{') {
            return Ok(None);
        }
        let min = match self.parse_uint() {
            Some(v) => v,
            None => {
                self.pos = saved;
                return Ok(None);
            }
        };
        let max = match self.peek() {
            Some('}') => {
                self.bump();
                Some(min)
            }
            Some(',') => {
                self.bump();
                if self.peek() == Some('}') {
                    self.bump();
                    None
                } else {
                    let hi = match self.parse_uint() {
                        Some(v) => v,
                        None => {
                            self.pos = saved;
                            return Ok(None);
                        }
                    };
                    if self.bump() != Some('}') {
                        self.pos = saved;
                        return Ok(None);
                    }
                    if hi < min {
                        return Err(RegExpError::InvalidQuantifier);
                    }
                    Some(hi)
                }
            }
            _ => {
                self.pos = saved;
                return Ok(None);
            }
        };
        Ok(Some((min, max)))
    }

    fn parse_uint(&mut self) -> Option<usize> {
        let start = self.pos;
        let mut val: usize = 0;
        while let Some(ch) = self.peek() {
            if let Some(d) = ch.to_digit(10) {
                val = val.saturating_mul(10).saturating_add(d as usize);
                self.bump();
            } else {
                break;
            }
        }
        if self.pos == start {
            None
        } else {
            Some(val)
        }
    }

    fn parse_atom(&mut self) -> Result<Ast, RegExpError> {
        let ch = match self.bump() {
            Some(c) => c,
            None => return Ok(Ast::Empty),
        };
        match ch {
            '.' => Ok(Ast::Any),
            '^' => Ok(Ast::AssertStart),
            '$' => Ok(Ast::AssertEnd),
            '*' | '+' | '?' => Err(RegExpError::NothingToRepeat),
            '(' => {
                self.depth += 1;
                if self.depth > MAX_PARSE_DEPTH {
                    return Err(RegExpError::NestingTooDeep);
                }
                let index = if self.peek() == Some('?')
                    && self.chars.get(self.pos + 1).copied() == Some(':')
                {
                    self.pos += 2;
                    None
                } else {
                    self.group_count += 1;
                    Some(self.group_count)
                };
                let expr = self.parse_alt()?;
                if self.bump() != Some(')') {
                    return Err(RegExpError::UnclosedGroup);
                }
                self.depth -= 1;
                Ok(Ast::Group {
                    index,
                    expr: alloc::boxed::Box::new(expr),
                })
            }
            '[' => self.parse_class(),
            '\\' => self.parse_escape(),
            other => Ok(Ast::Literal(other)),
        }
    }

    fn parse_escape(&mut self) -> Result<Ast, RegExpError> {
        let ch = self.bump().ok_or(RegExpError::TrailingEscape)?;
        match ch {
            'd' => Ok(Ast::Class(CharClass {
                atoms: vec![ClassAtom::Digit { negated: false }],
                negated: false,
                ignore_case: false,
            })),
            'D' => Ok(Ast::Class(CharClass {
                atoms: vec![ClassAtom::Digit { negated: true }],
                negated: false,
                ignore_case: false,
            })),
            'w' => Ok(Ast::Class(CharClass {
                atoms: vec![ClassAtom::Word { negated: false }],
                negated: false,
                ignore_case: false,
            })),
            'W' => Ok(Ast::Class(CharClass {
                atoms: vec![ClassAtom::Word { negated: true }],
                negated: false,
                ignore_case: false,
            })),
            's' => Ok(Ast::Class(CharClass {
                atoms: vec![ClassAtom::Space { negated: false }],
                negated: false,
                ignore_case: false,
            })),
            'S' => Ok(Ast::Class(CharClass {
                atoms: vec![ClassAtom::Space { negated: true }],
                negated: false,
                ignore_case: false,
            })),
            'b' => Ok(Ast::AssertWordBoundary { negated: false }),
            'B' => Ok(Ast::AssertWordBoundary { negated: true }),
            other => Ok(Ast::Literal(self.decode_escaped_char(other))),
        }
    }

    fn decode_escaped_char(&mut self, ch: char) -> char {
        match ch {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'f' => '\x0C',
            'v' => '\x0B',
            '0' => '\0',
            'x' => {
                if let Some(c) = self.try_parse_hex(2) {
                    c
                } else {
                    'x'
                }
            }
            'u' => {
                if let Some(c) = self.try_parse_hex(4) {
                    c
                } else {
                    'u'
                }
            }
            other => other,
        }
    }

    fn try_parse_hex(&mut self, digits: usize) -> Option<char> {
        if self.pos + digits > self.chars.len() {
            return None;
        }
        let mut val: u32 = 0;
        for i in 0..digits {
            let d = self.chars[self.pos + i].to_digit(16)?;
            val = (val << 4) | d;
        }
        let c = char::from_u32(val)?;
        self.pos += digits;
        Some(c)
    }

    fn parse_class(&mut self) -> Result<Ast, RegExpError> {
        let negated = if self.peek() == Some('^') {
            self.bump();
            true
        } else {
            false
        };
        let mut atoms = Vec::new();
        let mut first = true;
        loop {
            let ch = self.bump().ok_or(RegExpError::UnclosedClass)?;
            if ch == ']' && !first {
                break;
            }
            first = false;
            let item = if ch == '\\' {
                let esc = self.bump().ok_or(RegExpError::TrailingEscape)?;
                match esc {
                    'd' => {
                        atoms.push(ClassAtom::Digit { negated: false });
                        continue;
                    }
                    'D' => {
                        atoms.push(ClassAtom::Digit { negated: true });
                        continue;
                    }
                    'w' => {
                        atoms.push(ClassAtom::Word { negated: false });
                        continue;
                    }
                    'W' => {
                        atoms.push(ClassAtom::Word { negated: true });
                        continue;
                    }
                    's' => {
                        atoms.push(ClassAtom::Space { negated: false });
                        continue;
                    }
                    'S' => {
                        atoms.push(ClassAtom::Space { negated: true });
                        continue;
                    }
                    other => self.decode_escaped_char(other),
                }
            } else {
                ch
            };

            if self.peek() == Some('-') && self.chars.get(self.pos + 1).copied() != Some(']') {
                self.bump(); // consume '-'
                let end_raw = self.bump().ok_or(RegExpError::UnclosedClass)?;
                let end_ch = if end_raw == '\\' {
                    let esc = self.bump().ok_or(RegExpError::TrailingEscape)?;
                    self.decode_escaped_char(esc)
                } else {
                    end_raw
                };
                if end_ch < item {
                    return Err(RegExpError::InvalidClassRange);
                }
                atoms.push(ClassAtom::Range(item, end_ch));
            } else {
                atoms.push(ClassAtom::Range(item, item));
            }
        }
        Ok(Ast::Class(CharClass {
            atoms,
            negated,
            ignore_case: self.flags.ignore_case,
        }))
    }
}

// ---------------------------------------------------------------------------
// Thompson NFA bytecode compiler
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Inst {
    Char { ch: char, ignore_case: bool },
    Any { dot_all: bool },
    Class(CharClass),
    AssertStart { multiline: bool },
    AssertEnd { multiline: bool },
    AssertWordBoundary { negated: bool },
    Jmp(usize),
    /// Ordered split: `first` has higher priority than `second`.
    Split(usize, usize),
    /// Save current byte offset into capture slot.
    Save(usize),
    /// Accepting state.
    Match,
}

struct Compiler {
    insts: Vec<Inst>,
    flags: RegExpFlags,
}

impl Compiler {
    fn new(flags: RegExpFlags) -> Self {
        Self {
            insts: Vec::new(),
            flags,
        }
    }

    fn emit(&mut self, inst: Inst) -> Result<usize, RegExpError> {
        if self.insts.len() >= MAX_NFA_INSTS {
            return Err(RegExpError::PatternTooLarge);
        }
        let idx = self.insts.len();
        self.insts.push(inst);
        Ok(idx)
    }

    fn compile_root(mut self, ast: &Ast) -> Result<Vec<Inst>, RegExpError> {
        // Wrap in lazy unanchored prefix `.*?` so PikeVM finds the leftmost-first
        // match in a single O(N * M) pass:
        //   0: Split(3, 1)
        //   1: Any { dot_all: true }
        //   2: Jmp(0)
        //   3: Save(0)
        //   ...pattern...
        //   Save(1)
        //   Match
        let prefix_split = self.emit(Inst::Split(3, 1))?;
        let _prefix_any = self.emit(Inst::Any { dot_all: true })?;
        let _prefix_jmp = self.emit(Inst::Jmp(prefix_split))?;
        self.emit(Inst::Save(0))?;
        self.compile_ast(ast)?;
        self.emit(Inst::Save(1))?;
        self.emit(Inst::Match)?;
        Ok(self.insts)
    }

    fn compile_ast(&mut self, ast: &Ast) -> Result<(), RegExpError> {
        match ast {
            Ast::Empty => Ok(()),
            Ast::Literal(ch) => {
                self.emit(Inst::Char {
                    ch: *ch,
                    ignore_case: self.flags.ignore_case,
                })?;
                Ok(())
            }
            Ast::Any => {
                self.emit(Inst::Any {
                    dot_all: self.flags.dot_all,
                })?;
                Ok(())
            }
            Ast::Class(cls) => {
                self.emit(Inst::Class(cls.clone()))?;
                Ok(())
            }
            Ast::AssertStart => {
                self.emit(Inst::AssertStart {
                    multiline: self.flags.multiline,
                })?;
                Ok(())
            }
            Ast::AssertEnd => {
                self.emit(Inst::AssertEnd {
                    multiline: self.flags.multiline,
                })?;
                Ok(())
            }
            Ast::AssertWordBoundary { negated } => {
                self.emit(Inst::AssertWordBoundary { negated: *negated })?;
                Ok(())
            }
            Ast::Concat(items) => {
                for item in items {
                    self.compile_ast(item)?;
                }
                Ok(())
            }
            Ast::Alt(branches) => {
                if branches.is_empty() {
                    return Ok(());
                }
                if branches.len() == 1 {
                    return self.compile_ast(&branches[0]);
                }
                let mut end_jmps = Vec::with_capacity(branches.len() - 1);
                for (i, branch) in branches.iter().enumerate() {
                    let is_last = i + 1 == branches.len();
                    if !is_last {
                        let split_idx = self.emit(Inst::Split(0, 0))?;
                        let branch_start = self.insts.len();
                        self.compile_ast(branch)?;
                        let jmp_idx = self.emit(Inst::Jmp(0))?;
                        end_jmps.push(jmp_idx);
                        let next_branch = self.insts.len();
                        self.insts[split_idx] = Inst::Split(branch_start, next_branch);
                    } else {
                        self.compile_ast(branch)?;
                    }
                }
                let end = self.insts.len();
                for jmp_idx in end_jmps {
                    self.insts[jmp_idx] = Inst::Jmp(end);
                }
                Ok(())
            }
            Ast::Group { index, expr } => {
                if let Some(group_idx) = index {
                    self.emit(Inst::Save(group_idx * 2))?;
                    self.compile_ast(expr)?;
                    self.emit(Inst::Save(group_idx * 2 + 1))?;
                } else {
                    self.compile_ast(expr)?;
                }
                Ok(())
            }
            Ast::Repeat {
                expr,
                min,
                max,
                greedy,
            } => {
                // Emit `min` mandatory copies.
                for _ in 0..*min {
                    self.compile_ast(expr)?;
                }
                match *max {
                    None => {
                        // Zero-or-more loop:
                        //   split_idx: Split(body, after) if greedy else Split(after, body)
                        //   body: <expr>
                        //   Jmp(split_idx)
                        //   after:
                        let split_idx = self.emit(Inst::Split(0, 0))?;
                        let body = self.insts.len();
                        self.compile_ast(expr)?;
                        self.emit(Inst::Jmp(split_idx))?;
                        let after = self.insts.len();
                        self.insts[split_idx] = if *greedy {
                            Inst::Split(body, after)
                        } else {
                            Inst::Split(after, body)
                        };
                    }
                    Some(max_n) => {
                        // Emit `max_n - min` optional copies.
                        let extra = max_n.saturating_sub(*min);
                        for _ in 0..extra {
                            let split_idx = self.emit(Inst::Split(0, 0))?;
                            let body = self.insts.len();
                            self.compile_ast(expr)?;
                            let after = self.insts.len();
                            self.insts[split_idx] = if *greedy {
                                Inst::Split(body, after)
                            } else {
                                Inst::Split(after, body)
                            };
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

// ---------------------------------------------------------------------------
// PikeVM linear-time O(N * M) simulator
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Thread {
    pc: usize,
    slots: Vec<Option<usize>>,
}

/// Compiled linear-time Thompson NFA regular expression.
#[derive(Clone, Debug)]
pub struct RegExp {
    source: String,
    flags: RegExpFlags,
    insts: Vec<Inst>,
    group_count: usize,
    /// Stateful cursor used by [`RegExp::exec`] when `flags.global` is set.
    pub last_index: usize,
}

impl RegExp {
    /// Compiles `pattern` with the given `flags` string (`i`, `m`, `g`, `s`).
    pub fn new(pattern: &str, flags: &str) -> Result<Self, RegExpError> {
        let parsed_flags = RegExpFlags::parse(flags)?;
        Self::with_flags(pattern, parsed_flags)
    }

    /// Compiles `pattern` with explicit [`RegExpFlags`].
    pub fn with_flags(pattern: &str, flags: RegExpFlags) -> Result<Self, RegExpError> {
        let parser = Parser::new(pattern, flags);
        let (ast, group_count) = parser.parse()?;
        let compiler = Compiler::new(flags);
        let insts = compiler.compile_root(&ast)?;
        Ok(Self {
            source: String::from(pattern),
            flags,
            insts,
            group_count,
            last_index: 0,
        })
    }

    /// Returns the original pattern source string.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Returns the compiled flags.
    pub fn flags(&self) -> RegExpFlags {
        self.flags
    }

    /// Returns the number of capturing groups (excluding group 0).
    pub fn group_count(&self) -> usize {
        self.group_count
    }

    /// Returns the number of compiled NFA bytecode instructions (`M`).
    pub fn instruction_count(&self) -> usize {
        self.insts.len()
    }

    /// Returns `true` if `input` matches anywhere.
    pub fn is_match(&self, input: &str) -> bool {
        self.find_at(input, 0).is_some()
    }

    /// Finds the leftmost-first match in `input`.
    pub fn find(&self, input: &str) -> Option<RegExpMatch> {
        self.find_at(input, 0)
    }

    /// ECMAScript-style stateful `exec`: when `global` is set, starts at
    /// `self.last_index` and updates `self.last_index` to `m.end` (or `0` on miss).
    pub fn exec(&mut self, input: &str) -> Option<RegExpMatch> {
        let start = if self.flags.global {
            if self.last_index > input.len() {
                self.last_index = 0;
                return None;
            }
            self.last_index
        } else {
            0
        };
        match self.find_at(input, start) {
            Some(m) => {
                if self.flags.global {
                    self.last_index = m.end;
                }
                Some(m)
            }
            None => {
                if self.flags.global {
                    self.last_index = 0;
                }
                None
            }
        }
    }

    /// Finds all non-overlapping matches in `input`.
    pub fn find_all(&self, input: &str) -> Vec<RegExpMatch> {
        let mut out = Vec::new();
        let mut pos = 0;
        while pos <= input.len() {
            match self.find_at(input, pos) {
                Some(m) => {
                    // An empty match restarts one character after where it matched
                    // (not after `pos`, which can lie before an empty match found
                    // further on); an empty match at the end of the input is the last.
                    let next_pos = if m.end > m.start {
                        m.end
                    } else if m.end < input.len() {
                        m.end + input[m.end..].chars().next().map_or(1, char::len_utf8)
                    } else {
                        out.push(m);
                        break;
                    };
                    out.push(m);
                    pos = next_pos;
                }
                None => break,
            }
        }
        out
    }

    /// Replaces the first match in `input` using `replacement` (supports `$&`, `$1`..`$9`, `$$`).
    pub fn replace(&self, input: &str, replacement: &str) -> String {
        match self.find(input) {
            Some(m) => {
                let mut out = String::with_capacity(input.len());
                out.push_str(&input[..m.start]);
                expand_replacement(&mut out, input, &m, replacement);
                out.push_str(&input[m.end..]);
                out
            }
            None => String::from(input),
        }
    }

    /// Replaces all non-overlapping matches in `input` using `replacement`
    /// (supports `$&`, `$1`..`$9`, `$$`).
    pub fn replace_all(&self, input: &str, replacement: &str) -> String {
        let matches = self.find_all(input);
        if matches.is_empty() {
            return String::from(input);
        }
        let mut out = String::with_capacity(input.len());
        let mut last = 0;
        for m in &matches {
            out.push_str(&input[last..m.start]);
            expand_replacement(&mut out, input, m, replacement);
            last = m.end;
        }
        out.push_str(&input[last..]);
        out
    }

    /// Finds the leftmost-first match starting at or after byte offset `start_byte`.
    ///
    /// Runs in guaranteed `O(N * M)` time with zero exponential backtracking.
    pub fn find_at(&self, input: &str, start_byte: usize) -> Option<RegExpMatch> {
        if start_byte > input.len() || !input.is_char_boundary(start_byte) {
            return None;
        }
        let num_slots = (self.group_count + 1) * 2;
        let num_insts = self.insts.len();
        let mut visited: Vec<u32> = vec![0; num_insts];
        let mut gen: u32 = 1;

        let mut current: Vec<Thread> = Vec::new();
        let mut next: Vec<Thread> = Vec::new();
        let mut best_match: Option<Vec<Option<usize>>> = None;

        // Precompute character boundary sequence starting from `start_byte`.
        let prev_before_start = input[..start_byte].chars().next_back();
        let mut iter = input[start_byte..].char_indices().peekable();

        let first_next_char = iter.peek().map(|&(_, c)| c);
        self.add_thread(
            &mut current,
            0,
            vec![None; num_slots],
            &mut visited,
            gen,
            input.len(),
            start_byte,
            prev_before_start,
            first_next_char,
        );

        let mut byte_pos = start_byte;

        loop {
            let next_char = iter.peek().map(|&(_, c)| c);
            let char_len = next_char.map_or(0, char::len_utf8);
            let next_byte_pos = byte_pos + char_len;

            // Advance generation for `next` thread list.
            gen = gen.wrapping_add(1);
            if gen == 0 {
                visited.fill(0);
                gen = 1;
            }
            next.clear();

            // Peek the character AFTER the one we are about to consume, for assertions at `next_byte_pos`.
            let after_next_char = if let Some(c) = next_char {
                input[byte_pos + c.len_utf8()..].chars().next()
            } else {
                None
            };

            for thread in current.drain(..) {
                match &self.insts[thread.pc] {
                    Inst::Match => {
                        best_match = Some(thread.slots);
                        // All remaining threads in `current` have lower priority (either
                        // lower-priority branches from the same start or later starts).
                        break;
                    }
                    Inst::Char { ch, ignore_case } => {
                        if let Some(c) = next_char {
                            let matched = if *ignore_case {
                                chars_eq_ci(c, *ch)
                            } else {
                                c == *ch
                            };
                            if matched {
                                self.add_thread(
                                    &mut next,
                                    thread.pc + 1,
                                    thread.slots,
                                    &mut visited,
                                    gen,
                                    input.len(),
                                    next_byte_pos,
                                    next_char,
                                    after_next_char,
                                );
                            }
                        }
                    }
                    Inst::Any { dot_all } => {
                        if let Some(c) = next_char {
                            // If this is the unanchored prefix loop (pc == 1) and we already
                            // found a match at an earlier start position, stop spawning later starts.
                            if thread.pc == 1 && best_match.is_some() {
                                continue;
                            }
                            if *dot_all || !is_line_terminator(c) {
                                self.add_thread(
                                    &mut next,
                                    thread.pc + 1,
                                    thread.slots,
                                    &mut visited,
                                    gen,
                                    input.len(),
                                    next_byte_pos,
                                    next_char,
                                    after_next_char,
                                );
                            }
                        }
                    }
                    Inst::Class(cls) => {
                        if let Some(c) = next_char {
                            if cls.matches(c) {
                                self.add_thread(
                                    &mut next,
                                    thread.pc + 1,
                                    thread.slots,
                                    &mut visited,
                                    gen,
                                    input.len(),
                                    next_byte_pos,
                                    next_char,
                                    after_next_char,
                                );
                            }
                        }
                    }
                    // Epsilon instructions are resolved inside `add_thread`.
                    Inst::Jmp(_)
                    | Inst::Split(_, _)
                    | Inst::Save(_)
                    | Inst::AssertStart { .. }
                    | Inst::AssertEnd { .. }
                    | Inst::AssertWordBoundary { .. } => {}
                }
            }

            if next.is_empty() || next_char.is_none() {
                break;
            }

            core::mem::swap(&mut current, &mut next);
            let _ = iter.next();
            byte_pos = next_byte_pos;
        }

        let slots = best_match?;
        let start = slots[0]?;
        let end = slots[1]?;
        let mut captures = Vec::with_capacity(self.group_count + 1);
        for g in 0..=self.group_count {
            let s = slots[g * 2];
            let e = slots[g * 2 + 1];
            captures.push(match (s, e) {
                (Some(a), Some(b)) => Some((a, b)),
                _ => None,
            });
        }
        Some(RegExpMatch {
            start,
            end,
            captures,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn add_thread(
        &self,
        list: &mut Vec<Thread>,
        start_pc: usize,
        start_slots: Vec<Option<usize>>,
        visited: &mut [u32],
        gen: u32,
        input_len: usize,
        byte_pos: usize,
        prev_char: Option<char>,
        next_char: Option<char>,
    ) {
        let mut stack: Vec<(usize, Vec<Option<usize>>)> = Vec::new();
        stack.push((start_pc, start_slots));

        while let Some((pc, mut slots)) = stack.pop() {
            if visited[pc] == gen {
                continue;
            }
            visited[pc] = gen;

            match &self.insts[pc] {
                Inst::Jmp(target) => {
                    stack.push((*target, slots));
                }
                Inst::Split(first, second) => {
                    // Push `second` first so `first` is popped and explored first (priority order).
                    stack.push((*second, slots.clone()));
                    stack.push((*first, slots));
                }
                Inst::Save(slot) => {
                    if *slot < slots.len() {
                        slots[*slot] = Some(byte_pos);
                    }
                    stack.push((pc + 1, slots));
                }
                Inst::AssertStart { multiline } => {
                    let ok = byte_pos == 0
                        || (*multiline && prev_char.is_some_and(is_line_terminator));
                    if ok {
                        stack.push((pc + 1, slots));
                    }
                }
                Inst::AssertEnd { multiline } => {
                    let ok = byte_pos == input_len
                        || (*multiline && next_char.is_some_and(is_line_terminator));
                    if ok {
                        stack.push((pc + 1, slots));
                    }
                }
                Inst::AssertWordBoundary { negated } => {
                    let prev_word = prev_char.is_some_and(is_word_char);
                    let next_word = next_char.is_some_and(is_word_char);
                    let is_boundary = prev_word != next_word;
                    if is_boundary ^ *negated {
                        stack.push((pc + 1, slots));
                    }
                }
                Inst::Char { .. } | Inst::Any { .. } | Inst::Class(_) | Inst::Match => {
                    list.push(Thread { pc, slots });
                }
            }
        }
    }
}

/// Expands ECMAScript replacement tokens (`$$`, `$&`, `$1`..`$9`) into `out`.
fn expand_replacement(out: &mut String, input: &str, m: &RegExpMatch, replacement: &str) {
    let bytes = replacement.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'$' => {
                    out.push('$');
                    i += 2;
                    continue;
                }
                b'&' => {
                    out.push_str(m.as_str(input));
                    i += 2;
                    continue;
                }
                b'1'..=b'9' => {
                    let idx = (bytes[i + 1] - b'0') as usize;
                    if let Some(captured) = m.group(input, idx) {
                        out.push_str(captured);
                    }
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        let ch = replacement[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_anchors_and_dot() {
        let re = RegExp::new("^hello.world$", "").unwrap();
        assert!(re.is_match("hello world"));
        assert!(re.is_match("hello-world"));
        assert!(!re.is_match("hello\nworld"));
        assert!(!re.is_match("say hello world"));

        // dotAll (`s`) allows `.` to match newlines.
        let re_s = RegExp::new("^hello.world$", "s").unwrap();
        assert!(re_s.is_match("hello\nworld"));
    }

    #[test]
    fn flags_ignore_case_and_multiline() {
        let re_i = RegExp::new("kaleidoscope", "i").unwrap();
        let m = re_i.find("Welcome to KaLeIdOsCoPe!").unwrap();
        assert_eq!(m.as_str("Welcome to KaLeIdOsCoPe!"), "KaLeIdOsCoPe");

        let re_m = RegExp::new("^item=\\d+$", "m").unwrap();
        let text = "header\nitem=42\nfooter\nitem=99";
        let matches = re_m.find_all(text);
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].as_str(text), "item=42");
        assert_eq!(matches[1].as_str(text), "item=99");
    }

    #[test]
    fn character_classes_and_shorthands() {
        let re = RegExp::new("^[a-zA-Z_][\\w]*\\s*=\\s*[^\\s;]+;$", "").unwrap();
        assert!(re.is_match("foo_1 = 42;"));
        assert!(!re.is_match("1foo = 42;"));

        let negated = RegExp::new("[^0-9]+", "").unwrap();
        let m = negated.find("1234abc567").unwrap();
        assert_eq!(m.as_str("1234abc567"), "abc");

        let ci_class = RegExp::new("^[a-f]+$", "i").unwrap();
        assert!(ci_class.is_match("DeAdBeEf"));
        assert!(!ci_class.is_match("DeAdBeEg"));
    }

    #[test]
    fn greedy_and_lazy_quantifiers_with_captures() {
        let greedy = RegExp::new("<(.+)>", "").unwrap();
        let html = "<b>one</b><i>two</i>";
        let mg = greedy.find(html).unwrap();
        assert_eq!(mg.group(html, 1), Some("b>one</b><i>two</i"));

        let lazy = RegExp::new("<(.+?)>", "").unwrap();
        let ml = lazy.find(html).unwrap();
        assert_eq!(ml.group(html, 1), Some("b"));

        let bounded = RegExp::new("^a{2,4}b{1,2}?c$", "").unwrap();
        assert!(!bounded.is_match("abc"));
        assert!(bounded.is_match("aabc"));
        assert!(bounded.is_match("aaaabbc"));
        assert!(!bounded.is_match("aaaaabc"));
    }

    #[test]
    fn alternation_and_nested_captures() {
        let re = RegExp::new("(cat|dog)-(\\d{2,4})", "").unwrap();
        let m = re.find("pet: dog-2026!").unwrap();
        assert_eq!(m.as_str("pet: dog-2026!"), "dog-2026");
        assert_eq!(m.group("pet: dog-2026!", 1), Some("dog"));
        assert_eq!(m.group("pet: dog-2026!", 2), Some("2026"));

        let non_cap = RegExp::new("(?:https?|ftp)://([^/]+)", "").unwrap();
        let url = "https://kaleidoscope.sex/index.html";
        let mu = non_cap.find(url).unwrap();
        assert_eq!(non_cap.group_count(), 1);
        assert_eq!(mu.group(url, 1), Some("kaleidoscope.sex"));
    }

    #[test]
    fn global_exec_and_replace_all() {
        let mut re = RegExp::new("(\\w+)=(\\d+)", "g").unwrap();
        let input = "a=1, b=22, c=333";
        let m1 = re.exec(input).unwrap();
        assert_eq!(m1.as_str(input), "a=1");
        let m2 = re.exec(input).unwrap();
        assert_eq!(m2.as_str(input), "b=22");
        let m3 = re.exec(input).unwrap();
        assert_eq!(m3.as_str(input), "c=333");
        assert!(re.exec(input).is_none());
        assert_eq!(re.last_index, 0);

        let replaced = re.replace_all(input, "$1:$2");
        assert_eq!(replaced, "a:1, b:22, c:333");

        let wrapped = re.replace_all("x=7 y=8", "[$&]");
        assert_eq!(wrapped, "[x=7] [y=8]");

        let dollar = re.replace("x=7", "$$1=$2");
        assert_eq!(dollar, "$1=7");
    }

    #[test]
    fn adversarial_redos_linear_time_check() {
        // Classic catastrophic backtracking ReDoS patterns:
        // On a backtracking engine, `(a+)+b` against 30+ 'a's takes O(2^N) time.
        // On Thompson NFA / PikeVM, even 2,000 'a's runs in strictly O(N * M) time.
        let re1 = RegExp::new("^(a+)+b$", "").unwrap();
        let mut evil = String::with_capacity(2001);
        for _ in 0..2000 {
            evil.push('a');
        }
        evil.push('c');
        assert!(!re1.is_match(&evil));

        // Positive match at the end of 2,000 'a's also completes linearly.
        evil.pop();
        evil.push('b');
        let m = re1.find(&evil).unwrap();
        assert_eq!(m.start, 0);
        assert_eq!(m.end, 2001);

        // Nested alternation + Kleene star ReDoS: `(a|aa)+b`
        let re2 = RegExp::new("^(a|aa)+b$", "").unwrap();
        let mut evil2 = String::with_capacity(1001);
        for _ in 0..1000 {
            evil2.push('a');
        }
        evil2.push('!');
        assert!(!re2.is_match(&evil2));
    }

    #[test]
    fn error_handling_invalid_patterns() {
        assert_eq!(RegExp::new("abc", "z").unwrap_err(), RegExpError::InvalidFlag('z'));
        assert_eq!(RegExp::new("(abc", "").unwrap_err(), RegExpError::UnclosedGroup);
        assert_eq!(RegExp::new("abc)", "").unwrap_err(), RegExpError::UnmatchedParen);
        assert_eq!(RegExp::new("[abc", "").unwrap_err(), RegExpError::UnclosedClass);
        assert_eq!(RegExp::new("[z-a]", "").unwrap_err(), RegExpError::InvalidClassRange);
        assert_eq!(RegExp::new("*abc", "").unwrap_err(), RegExpError::NothingToRepeat);
        assert_eq!(RegExp::new("a{5,2}", "").unwrap_err(), RegExpError::InvalidQuantifier);
        assert_eq!(RegExp::new("abc\\", "").unwrap_err(), RegExpError::TrailingEscape);
        assert_eq!(
            RegExp::new("a{100000}", "").unwrap_err(),
            RegExpError::PatternTooLarge
        );
    }

    #[test]
    fn empty_matches_do_not_repeat_after_a_later_empty_match() {
        // `$` matches once, at the end; it used to be found again from every position.
        let re = RegExp::new("$", "g").unwrap();
        let all = re.find_all("abc");
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].start, all[0].end), (3, 3));
        assert_eq!(re.replace_all("abc", "X"), "abcX");

        // Empty matches between characters still occur once per position.
        let empty = RegExp::new("", "g").unwrap();
        assert_eq!(empty.find_all("ab").len(), 3);
        assert_eq!(empty.replace_all("ab", "-"), "-a-b-");

        // Mixed: `b*` on "abc" matches "" at 0, "b" at 1, "" at 2 and "" at 3.
        let bs = RegExp::new("b*", "g").unwrap();
        assert_eq!(bs.replace_all("abc", "X"), "XaXXcX");
        assert_eq!(RegExp::new("$", "g").unwrap().replace_all("", "X"), "X");
    }
}
