// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` ES2024 Lexer, Recursive-Descent & Pratt Parser, and
//! Static Scope / Hoisting / TDZ / Closure-Capture Analyzer.
//!
//! Designed for modern web applications (React, Next.js, YouTube, Discord, Figma):
//! - Full ES2024 lexical & syntactic coverage: destructuring (object/array, defaults, rest),
//!   classes (`extends`, `static`, `get`/`set`, `#private` fields & methods, `static {}` blocks),
//!   arrow functions, `async` functions, generators (`function*`), async generators
//!   (`async function*`), `yield`/`yield*`, `await`, `for await (const x of y)`,
//!   optional chaining (`?.`, `?.[i]`, `?.()`), nullish coalescing (`??`) with ES spec
//!   prohibition on unparenthesized `??` + `||`/`&&` mixing, logical assignment
//!   (`??=`, `||=`, `&&=`), `try`/`catch`/`finally` (including optional catch binding),
//!   nested template literals (`${...}`), `BigInt` (`123n`), numeric separators (`1_000_000`),
//!   and ES `import`/`export` declarations.
//! - [`ScopeAnalyzer`]: lexical scope tree, `var` hoisting, `let`/`const` TDZ detection,
//!   duplicate lexical binding detection, `const` reassignment checks, closure upvalue
//!   capture resolution, and strict-mode validation.
//! - Depth-limit guard ([`MAX_PARSE_DEPTH`]) preventing stack overflow on adversarial input.

#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

/// Maximum recursion depth allowed by the parser before failing with
/// [`ParseError::MaxDepthExceeded`].
pub const MAX_PARSE_DEPTH: usize = 128;

// ===========================================================================
// Source Spans & Errors
// ===========================================================================

/// Byte-offset and 1-based line/column span in the source text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub col: usize,
}

/// Errors produced by the ES2024 lexer and parser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    UnexpectedEof {
        line: usize,
        col: usize,
        expected: String,
    },
    UnexpectedToken {
        line: usize,
        col: usize,
        found: String,
        expected: String,
    },
    InvalidNumber {
        line: usize,
        col: usize,
        message: String,
    },
    UnterminatedString {
        line: usize,
        col: usize,
    },
    UnterminatedTemplate {
        line: usize,
        col: usize,
    },
    UnterminatedComment {
        line: usize,
        col: usize,
    },
    InvalidNullishMix {
        line: usize,
        col: usize,
    },
    InvalidSyntax {
        line: usize,
        col: usize,
        message: String,
    },
    MaxDepthExceeded {
        line: usize,
        col: usize,
        limit: usize,
    },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::UnexpectedEof {
                line,
                col,
                expected,
            } => write!(f, "{}:{}: unexpected EOF, expected {}", line, col, expected),
            ParseError::UnexpectedToken {
                line,
                col,
                found,
                expected,
            } => write!(
                f,
                "{}:{}: unexpected token `{}`, expected {}",
                line, col, found, expected
            ),
            ParseError::InvalidNumber { line, col, message } => {
                write!(f, "{}:{}: invalid number: {}", line, col, message)
            }
            ParseError::UnterminatedString { line, col } => {
                write!(f, "{}:{}: unterminated string literal", line, col)
            }
            ParseError::UnterminatedTemplate { line, col } => {
                write!(f, "{}:{}: unterminated template literal", line, col)
            }
            ParseError::UnterminatedComment { line, col } => {
                write!(f, "{}:{}: unterminated block comment", line, col)
            }
            ParseError::InvalidNullishMix { line, col } => write!(
                f,
                "{}:{}: cannot mix `??` with `||` or `&&` without parentheses",
                line, col
            ),
            ParseError::InvalidSyntax { line, col, message } => {
                write!(f, "{}:{}: {}", line, col, message)
            }
            ParseError::MaxDepthExceeded { line, col, limit } => write!(
                f,
                "{}:{}: maximum parse depth ({}) exceeded",
                line, col, limit
            ),
        }
    }
}

// ===========================================================================
// ES2024 Typed AST
// ===========================================================================

/// Whether the parsed unit is a classic script or an ES module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceType {
    Script,
    Module,
}

/// Top-level parsed ES2024 program.
#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub body: Vec<Stmt>,
    pub strict: bool,
    pub source_type: SourceType,
}

/// Variable declaration kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarKind {
    Var,
    Let,
    Const,
}

/// A single declarator inside `var` / `let` / `const`.
#[derive(Clone, Debug, PartialEq)]
pub struct VarDeclarator {
    pub id: Pattern,
    pub init: Option<Expr>,
    pub span: Span,
}

/// Initializer clause in a classic `for (init; test; update)` loop.
#[derive(Clone, Debug, PartialEq)]
pub enum ForInit {
    VarDecl {
        kind: VarKind,
        decls: Vec<VarDeclarator>,
    },
    Expr(Expr),
}

/// Left-hand side of a `for..in` or `for..of` loop.
#[derive(Clone, Debug, PartialEq)]
pub enum ForEachLeft {
    VarDecl { kind: VarKind, id: Pattern },
    Pattern(Pattern),
}

/// A `case` or `default` clause inside a `switch` statement.
#[derive(Clone, Debug, PartialEq)]
pub struct SwitchCase {
    pub test: Option<Expr>,
    pub consequent: Vec<Stmt>,
}

/// `catch` clause of a `try` statement (`param` is `None` for ES2019+ optional catch binding).
#[derive(Clone, Debug, PartialEq)]
pub struct CatchClause {
    pub param: Option<Pattern>,
    pub body: Vec<Stmt>,
    pub span: Span,
}

/// Function declaration (`function`, `async function`, `function*`, `async function*`).
#[derive(Clone, Debug, PartialEq)]
pub struct FuncDecl {
    pub name: String,
    pub params: Vec<Param>,
    pub body: Vec<Stmt>,
    pub is_async: bool,
    pub is_generator: bool,
    pub span: Span,
}

/// Class declaration or expression body.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassDecl {
    pub name: Option<String>,
    pub super_class: Option<Box<Expr>>,
    pub members: Vec<ClassMember>,
    pub span: Span,
}

/// A member inside a `class { ... }` body.
#[derive(Clone, Debug, PartialEq)]
pub enum ClassMember {
    Method(MethodDef),
    Field(FieldDef),
    StaticBlock(Vec<Stmt>),
}

/// Kind of class or object method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MethodKind {
    Constructor,
    Method,
    Get,
    Set,
}

/// A method definition in a class or object literal.
#[derive(Clone, Debug, PartialEq)]
pub struct MethodDef {
    pub key: PropertyKey,
    pub kind: MethodKind,
    pub is_static: bool,
    pub is_async: bool,
    pub is_generator: bool,
    pub params: Vec<Param>,
    pub body: Vec<Stmt>,
    pub span: Span,
}

/// A class field definition (public, `#private`, or `static`).
#[derive(Clone, Debug, PartialEq)]
pub struct FieldDef {
    pub key: PropertyKey,
    pub is_static: bool,
    pub init: Option<Expr>,
    pub span: Span,
}

/// Property / member key.
#[derive(Clone, Debug, PartialEq)]
pub enum PropertyKey {
    Ident(String),
    Private(String),
    String(String),
    Number(f64),
    Computed(Box<Expr>),
}

/// Function / method / arrow parameter.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub pattern: Pattern,
    pub default: Option<Expr>,
    pub is_rest: bool,
    pub span: Span,
}

/// Binding / destructuring pattern.
#[derive(Clone, Debug, PartialEq)]
pub enum Pattern {
    Ident(String),
    Array {
        elements: Vec<Option<Pattern>>,
        rest: Option<Box<Pattern>>,
    },
    Object {
        props: Vec<ObjectPatProp>,
        rest: Option<Box<Pattern>>,
    },
    Assign {
        left: Box<Pattern>,
        right: Box<Expr>,
    },
    /// Member expression target (valid only in destructuring assignments).
    Member(Box<Expr>),
}

/// Single property in an object destructuring pattern.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectPatProp {
    pub key: PropertyKey,
    pub value: Pattern,
    pub shorthand: bool,
}

/// ES module `import` specifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportSpecifier {
    Default(String),
    Namespace(String),
    Named { imported: String, local: String },
}

/// ES module `import` declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportDecl {
    pub specifiers: Vec<ImportSpecifier>,
    pub source: String,
    pub span: Span,
}

/// Named export specifier `local as exported`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportSpecifier {
    pub local: String,
    pub exported: String,
}

/// ES module `export` declaration.
#[derive(Clone, Debug, PartialEq)]
pub enum ExportDecl {
    DefaultExpr(Expr),
    DefaultFunc(FuncDecl),
    DefaultClass(ClassDecl),
    Decl(Box<Stmt>),
    Named {
        specifiers: Vec<ExportSpecifier>,
        source: Option<String>,
    },
    All {
        exported: Option<String>,
        source: String,
    },
}

/// ES2024 Statement AST node.
#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    Empty,
    Block(Vec<Stmt>),
    Expr(Expr),
    VarDecl {
        kind: VarKind,
        decls: Vec<VarDeclarator>,
        span: Span,
    },
    If {
        test: Expr,
        consequent: Box<Stmt>,
        alternate: Option<Box<Stmt>>,
    },
    While {
        test: Expr,
        body: Box<Stmt>,
    },
    DoWhile {
        body: Box<Stmt>,
        test: Expr,
    },
    For {
        init: Option<ForInit>,
        test: Option<Expr>,
        update: Option<Expr>,
        body: Box<Stmt>,
    },
    ForIn {
        left: ForEachLeft,
        right: Expr,
        body: Box<Stmt>,
    },
    ForOf {
        is_await: bool,
        left: ForEachLeft,
        right: Expr,
        body: Box<Stmt>,
    },
    Switch {
        discriminant: Expr,
        cases: Vec<SwitchCase>,
    },
    Return(Option<Expr>),
    Break(Option<String>),
    Continue(Option<String>),
    Throw(Expr),
    Try {
        block: Vec<Stmt>,
        handler: Option<CatchClause>,
        finalizer: Option<Vec<Stmt>>,
    },
    FuncDecl(FuncDecl),
    ClassDecl(ClassDecl),
    Import(ImportDecl),
    Export(ExportDecl),
    Labeled {
        label: String,
        body: Box<Stmt>,
    },
    Debugger,
}

/// BigInt literal (e.g. `123n`, `1_000_000n`, `0xffn`, `0b1010n`, `0o77n`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BigIntLit {
    /// Normalized digits without underscores, prefix (`0x`/`0b`/`0o`), or trailing `n`.
    pub digits: String,
    /// Numeric radix: 2, 8, 10, or 16.
    pub radix: u8,
}

impl BigIntLit {
    /// Attempts to convert the BigInt literal to `u128`.
    pub fn to_u128(&self) -> Option<u128> {
        u128::from_str_radix(&self.digits, self.radix as u32).ok()
    }
}

/// Segment of a template literal.
#[derive(Clone, Debug, PartialEq)]
pub enum TemplatePart {
    Cooked(String),
    Expr(Expr),
}

/// Element of an array literal.
#[derive(Clone, Debug, PartialEq)]
pub enum ArrayElement {
    Expr(Expr),
    Spread(Expr),
}

/// Property of an object literal.
#[derive(Clone, Debug, PartialEq)]
pub enum ObjectProp {
    KeyValue { key: PropertyKey, value: Expr },
    Shorthand(String),
    Method(MethodDef),
    Spread(Expr),
}

/// Argument in a function or `new` call.
#[derive(Clone, Debug, PartialEq)]
pub enum CallArg {
    Expr(Expr),
    Spread(Expr),
}

/// Property access target in a member expression.
#[derive(Clone, Debug, PartialEq)]
pub enum MemberProp {
    Ident(String),
    Private(String),
    Computed(Box<Expr>),
}

/// Body of an arrow function.
#[derive(Clone, Debug, PartialEq)]
pub enum ArrowBody {
    Expr(Box<Expr>),
    Block(Vec<Stmt>),
}

/// Unary prefix operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    BitNot,
    Plus,
    Neg,
    TypeOf,
    Void,
    Delete,
}

/// Prefix/postfix update operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateOp {
    Inc,
    Dec,
}

/// Binary arithmetic, comparison, bitwise, and relational operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Exp,
    Eq,
    Neq,
    StrictEq,
    StrictNeq,
    Lt,
    Lte,
    Gt,
    Gte,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    UShr,
    In,
    InstanceOf,
}

/// Short-circuiting logical operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogicalOp {
    And,
    Or,
    Nullish,
}

/// Assignment and compound/logical assignment operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    ModAssign,
    ExpAssign,
    BitAndAssign,
    BitOrAssign,
    BitXorAssign,
    ShlAssign,
    ShrAssign,
    UShrAssign,
    AndAssign,
    OrAssign,
    NullishAssign,
}

/// Target of an assignment expression.
#[derive(Clone, Debug, PartialEq)]
pub enum AssignTarget {
    Expr(Box<Expr>),
    Pattern(Pattern),
}

/// ES2024 Expression AST node.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Null,
    Bool(bool),
    Number(f64),
    BigInt(BigIntLit),
    String(String),
    Template {
        tag: Option<Box<Expr>>,
        parts: Vec<TemplatePart>,
    },
    Ident(String),
    PrivateIdent(String),
    This,
    Super,
    Array(Vec<Option<ArrayElement>>),
    Object(Vec<ObjectProp>),
    Function {
        name: Option<String>,
        params: Vec<Param>,
        body: Vec<Stmt>,
        is_async: bool,
        is_generator: bool,
    },
    Arrow {
        params: Vec<Param>,
        body: ArrowBody,
        is_async: bool,
    },
    Class(ClassDecl),
    Unary {
        op: UnaryOp,
        arg: Box<Expr>,
    },
    Update {
        op: UpdateOp,
        arg: Box<Expr>,
        prefix: bool,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Logical {
        op: LogicalOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Assign {
        op: AssignOp,
        left: AssignTarget,
        right: Box<Expr>,
    },
    Conditional {
        test: Box<Expr>,
        consequent: Box<Expr>,
        alternate: Box<Expr>,
    },
    Sequence(Vec<Expr>),
    Member {
        object: Box<Expr>,
        property: MemberProp,
        optional: bool,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<CallArg>,
        optional: bool,
    },
    New {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
    Await(Box<Expr>),
    Yield {
        arg: Option<Box<Expr>>,
        delegate: bool,
    },
    ImportCall(Box<Expr>),
}

// ===========================================================================
// Lexer
// ===========================================================================

#[derive(Clone, Debug, PartialEq)]
enum TokenKind {
    Ident(String),
    PrivateIdent(String),
    Number(f64),
    BigInt(BigIntLit),
    String(String),
    NoSubTemplate(String),
    TemplateHead(String),
    TemplateMiddle(String),
    TemplateTail(String),
    // Keywords
    KwBreak,
    KwCase,
    KwCatch,
    KwClass,
    KwConst,
    KwContinue,
    KwDebugger,
    KwDefault,
    KwDelete,
    KwDo,
    KwElse,
    KwExport,
    KwExtends,
    KwFalse,
    KwFinally,
    KwFor,
    KwFunction,
    KwIf,
    KwImport,
    KwIn,
    KwInstanceOf,
    KwLet,
    KwNew,
    KwNull,
    KwReturn,
    KwSuper,
    KwSwitch,
    KwThis,
    KwThrow,
    KwTrue,
    KwTry,
    KwTypeOf,
    KwVar,
    KwVoid,
    KwWhile,
    KwWith,
    KwYield,
    // Punctuators
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Comma,
    Colon,
    Dot,
    Ellipsis,
    Question,
    QuestionDot,
    Nullish,
    NullishAssign,
    Arrow,
    Plus,
    Minus,
    Star,
    StarStar,
    Slash,
    Percent,
    PlusPlus,
    MinusMinus,
    Bang,
    Tilde,
    Eq,
    EqEq,
    EqEqEq,
    BangEq,
    BangEqEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Shl,
    Shr,
    UShr,
    Amp,
    Pipe,
    Caret,
    AmpAmp,
    PipePipe,
    PlusAssign,
    MinusAssign,
    StarAssign,
    StarStarAssign,
    SlashAssign,
    PercentAssign,
    ShlAssign,
    ShrAssign,
    UShrAssign,
    AmpAssign,
    PipeAssign,
    CaretAssign,
    AmpAmpAssign,
    PipePipeAssign,
    Eof,
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokenKind,
    span: Span,
    had_newline_before: bool,
}

struct Lexer<'a> {
    bytes: &'a [u8],
    pos: usize,
    line: usize,
    col: usize,
    template_brace_depths: Vec<usize>,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
            col: 1,
            template_brace_depths: Vec::new(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.bytes.get(self.pos).copied()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(b)
    }

    fn skip_ws_and_comments(&mut self) -> Result<bool, ParseError> {
        let mut saw_newline = false;
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | 0x0B | 0x0C) => {
                    self.bump();
                }
                Some(b'\r') => {
                    self.bump();
                    if self.peek() == Some(b'\n') {
                        self.bump();
                    }
                    saw_newline = true;
                }
                Some(b'\n') => {
                    self.bump();
                    saw_newline = true;
                }
                Some(b'/') if self.peek_at(1) == Some(b'/') => {
                    self.bump();
                    self.bump();
                    while let Some(c) = self.peek() {
                        if c == b'\n' || c == b'\r' {
                            break;
                        }
                        self.bump();
                    }
                }
                Some(b'/') if self.peek_at(1) == Some(b'*') => {
                    let start_line = self.line;
                    let start_col = self.col;
                    self.bump();
                    self.bump();
                    let mut closed = false;
                    while let Some(c) = self.bump() {
                        if c == b'\n' || c == b'\r' {
                            saw_newline = true;
                        }
                        if c == b'*' && self.peek() == Some(b'/') {
                            self.bump();
                            closed = true;
                            break;
                        }
                    }
                    if !closed {
                        return Err(ParseError::UnterminatedComment {
                            line: start_line,
                            col: start_col,
                        });
                    }
                }
                _ => break,
            }
        }
        Ok(saw_newline)
    }

    fn tokenize_all(&mut self) -> Result<Vec<Token>, ParseError> {
        let mut out = Vec::new();
        loop {
            let had_newline = self.skip_ws_and_comments()?;
            let start = self.pos;
            let line = self.line;
            let col = self.col;

            let Some(b) = self.peek() else {
                out.push(Token {
                    kind: TokenKind::Eof,
                    span: Span {
                        start,
                        end: start,
                        line,
                        col,
                    },
                    had_newline_before: had_newline,
                });
                break;
            };

            let kind = match b {
                b'"' | b'\'' => self.lex_string(b)?,
                b'`' => {
                    self.bump();
                    self.lex_template_chunk(true, line, col)?
                }
                b'{' => {
                    self.bump();
                    if let Some(top) = self.template_brace_depths.last_mut() {
                        *top += 1;
                    }
                    TokenKind::LBrace
                }
                b'}' => {
                    self.bump();
                    if let Some(top) = self.template_brace_depths.last_mut() {
                        if *top > 0 {
                            *top -= 1;
                            TokenKind::RBrace
                        } else {
                            self.template_brace_depths.pop();
                            self.lex_template_chunk(false, line, col)?
                        }
                    } else {
                        TokenKind::RBrace
                    }
                }
                b'#' => {
                    self.bump();
                    let name = self.lex_ident_raw(line, col)?;
                    TokenKind::PrivateIdent(name)
                }
                b'0'..=b'9' => self.lex_number(line, col)?,
                b'.' if matches!(self.peek_at(1), Some(b'0'..=b'9')) => {
                    self.lex_number(line, col)?
                }
                c if is_ident_start(c) => {
                    let word = self.lex_ident_raw(line, col)?;
                    keyword_or_ident(word)
                }
                _ => self.lex_punct(line, col)?,
            };

            let end = self.pos;
            out.push(Token {
                kind,
                span: Span {
                    start,
                    end,
                    line,
                    col,
                },
                had_newline_before: had_newline,
            });
        }
        Ok(out)
    }

    fn lex_ident_raw(&mut self, line: usize, col: usize) -> Result<String, ParseError> {
        let start = self.pos;
        match self.peek() {
            Some(c) if is_ident_start(c) => {
                self.bump();
            }
            _ => {
                return Err(ParseError::InvalidSyntax {
                    line,
                    col,
                    message: "expected identifier".to_string(),
                });
            }
        }
        while let Some(c) = self.peek() {
            if is_ident_continue(c) {
                self.bump();
            } else {
                break;
            }
        }
        let s = core::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| {
            ParseError::InvalidSyntax {
                line,
                col,
                message: "invalid UTF-8 in identifier".to_string(),
            }
        })?;
        Ok(s.to_string())
    }

    fn lex_string(&mut self, quote: u8) -> Result<TokenKind, ParseError> {
        let start_line = self.line;
        let start_col = self.col;
        self.bump(); // opening quote
        let mut buf = String::new();
        while let Some(c) = self.bump() {
            if c == quote {
                return Ok(TokenKind::String(buf));
            }
            if c == b'\n' || c == b'\r' {
                return Err(ParseError::UnterminatedString {
                    line: start_line,
                    col: start_col,
                });
            }
            if c == b'\\' {
                self.lex_escape(&mut buf, start_line, start_col)?;
            } else {
                buf.push(c as char);
            }
        }
        Err(ParseError::UnterminatedString {
            line: start_line,
            col: start_col,
        })
    }

    fn lex_template_chunk(
        &mut self,
        is_head: bool,
        start_line: usize,
        start_col: usize,
    ) -> Result<TokenKind, ParseError> {
        let mut buf = String::new();
        while let Some(c) = self.bump() {
            if c == b'`' {
                return Ok(if is_head {
                    TokenKind::NoSubTemplate(buf)
                } else {
                    TokenKind::TemplateTail(buf)
                });
            }
            if c == b'$' && self.peek() == Some(b'{') {
                self.bump();
                self.template_brace_depths.push(0);
                return Ok(if is_head {
                    TokenKind::TemplateHead(buf)
                } else {
                    TokenKind::TemplateMiddle(buf)
                });
            }
            if c == b'\\' {
                self.lex_escape(&mut buf, start_line, start_col)?;
            } else {
                buf.push(c as char);
            }
        }
        Err(ParseError::UnterminatedTemplate {
            line: start_line,
            col: start_col,
        })
    }

    fn lex_escape(
        &mut self,
        buf: &mut String,
        line: usize,
        col: usize,
    ) -> Result<(), ParseError> {
        let Some(esc) = self.bump() else {
            return Err(ParseError::UnterminatedString { line, col });
        };
        match esc {
            b'n' => buf.push('\n'),
            b'r' => buf.push('\r'),
            b't' => buf.push('\t'),
            b'\\' => buf.push('\\'),
            b'\'' => buf.push('\''),
            b'"' => buf.push('"'),
            b'`' => buf.push('`'),
            b'$' => buf.push('$'),
            b'0' => buf.push('\0'),
            b'\n' => {}
            b'\r' => {
                if self.peek() == Some(b'\n') {
                    self.bump();
                }
            }
            b'x' => {
                let mut val: u32 = 0;
                for _ in 0..2 {
                    let d = self.bump().and_then(hex_val).ok_or_else(|| {
                        ParseError::InvalidSyntax {
                            line,
                            col,
                            message: "invalid hex escape".to_string(),
                        }
                    })?;
                    val = (val << 4) | d;
                }
                if let Some(ch) = char::from_u32(val) {
                    buf.push(ch);
                }
            }
            b'u' => {
                if self.peek() == Some(b'{') {
                    self.bump();
                    let mut val: u32 = 0;
                    let mut count = 0;
                    while let Some(c) = self.bump() {
                        if c == b'}' {
                            break;
                        }
                        let d = hex_val(c).ok_or_else(|| ParseError::InvalidSyntax {
                            line,
                            col,
                            message: "invalid unicode escape".to_string(),
                        })?;
                        val = (val << 4) | d;
                        count += 1;
                    }
                    if count == 0 {
                        return Err(ParseError::InvalidSyntax {
                            line,
                            col,
                            message: "empty unicode escape".to_string(),
                        });
                    }
                    if let Some(ch) = char::from_u32(val) {
                        buf.push(ch);
                    }
                } else {
                    let mut val: u32 = 0;
                    for _ in 0..4 {
                        let d = self.bump().and_then(hex_val).ok_or_else(|| {
                            ParseError::InvalidSyntax {
                                line,
                                col,
                                message: "invalid unicode escape".to_string(),
                            }
                        })?;
                        val = (val << 4) | d;
                    }
                    if let Some(ch) = char::from_u32(val) {
                        buf.push(ch);
                    }
                }
            }
            other => buf.push(other as char),
        }
        Ok(())
    }

    fn lex_number(&mut self, line: usize, col: usize) -> Result<TokenKind, ParseError> {
        // Check prefixed integer: 0x, 0b, 0o
        if self.peek() == Some(b'0') {
            if let Some(prefix @ (b'x' | b'X' | b'b' | b'B' | b'o' | b'O')) = self.peek_at(1) {
                self.bump();
                self.bump();
                let radix: u8 = match prefix {
                    b'x' | b'X' => 16,
                    b'b' | b'B' => 2,
                    _ => 8,
                };
                let digits = self.lex_digits(radix, line, col)?;
                if digits.is_empty() {
                    return Err(ParseError::InvalidNumber {
                        line,
                        col,
                        message: "expected digits after radix prefix".to_string(),
                    });
                }
                if self.peek() == Some(b'n') {
                    self.bump();
                    return Ok(TokenKind::BigInt(BigIntLit { digits, radix }));
                }
                let val = u128::from_str_radix(&digits, radix as u32).map_err(|_| {
                    ParseError::InvalidNumber {
                        line,
                        col,
                        message: "integer literal overflow".to_string(),
                    }
                })?;
                return Ok(TokenKind::Number(val as f64));
            }
        }

        let mut num_str = String::new();
        let mut is_float = false;

        if self.peek() != Some(b'.') {
            let int_part = self.lex_digits(10, line, col)?;
            num_str.push_str(&int_part);
        }

        if self.peek() == Some(b'.') {
            is_float = true;
            self.bump();
            num_str.push('.');
            if matches!(self.peek(), Some(b'0'..=b'9')) {
                let frac = self.lex_digits(10, line, col)?;
                num_str.push_str(&frac);
            } else if self.peek() == Some(b'_') {
                return Err(ParseError::InvalidNumber {
                    line,
                    col,
                    message: "numeric separator cannot follow decimal point".to_string(),
                });
            }
        }

        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.bump();
            num_str.push('e');
            if matches!(self.peek(), Some(b'+' | b'-')) {
                num_str.push(self.bump().unwrap() as char);
            }
            let exp = self.lex_digits(10, line, col)?;
            if exp.is_empty() {
                return Err(ParseError::InvalidNumber {
                    line,
                    col,
                    message: "missing exponent digits".to_string(),
                });
            }
            num_str.push_str(&exp);
        }

        if self.peek() == Some(b'n') {
            if is_float {
                return Err(ParseError::InvalidNumber {
                    line,
                    col,
                    message: "BigInt literal cannot have fractional or exponent part".to_string(),
                });
            }
            self.bump();
            return Ok(TokenKind::BigInt(BigIntLit {
                digits: num_str,
                radix: 10,
            }));
        }

        let val: f64 = num_str.parse().map_err(|_| ParseError::InvalidNumber {
            line,
            col,
            message: format!("failed to parse number `{}`", num_str),
        })?;
        Ok(TokenKind::Number(val))
    }

    fn lex_digits(&mut self, radix: u8, line: usize, col: usize) -> Result<String, ParseError> {
        let mut digits = String::new();
        let mut prev_sep = false;
        while let Some(c) = self.peek() {
            if c == b'_' {
                if digits.is_empty() || prev_sep {
                    return Err(ParseError::InvalidNumber {
                        line,
                        col,
                        message: "invalid numeric separator placement".to_string(),
                    });
                }
                prev_sep = true;
                self.bump();
                continue;
            }
            let valid = match radix {
                2 => matches!(c, b'0' | b'1'),
                8 => matches!(c, b'0'..=b'7'),
                10 => c.is_ascii_digit(),
                16 => c.is_ascii_hexdigit(),
                _ => false,
            };
            if valid {
                prev_sep = false;
                digits.push(c as char);
                self.bump();
            } else {
                break;
            }
        }
        if prev_sep {
            return Err(ParseError::InvalidNumber {
                line,
                col,
                message: "trailing numeric separator".to_string(),
            });
        }
        Ok(digits)
    }

    fn lex_punct(&mut self, line: usize, col: usize) -> Result<TokenKind, ParseError> {
        let b = self.bump().unwrap();
        let kind = match b {
            b'(' => TokenKind::LParen,
            b')' => TokenKind::RParen,
            b'[' => TokenKind::LBracket,
            b']' => TokenKind::RBracket,
            b';' => TokenKind::Semi,
            b',' => TokenKind::Comma,
            b':' => TokenKind::Colon,
            b'~' => TokenKind::Tilde,
            b'.' => {
                if self.peek() == Some(b'.') && self.peek_at(1) == Some(b'.') {
                    self.bump();
                    self.bump();
                    TokenKind::Ellipsis
                } else {
                    TokenKind::Dot
                }
            }
            b'?' => match self.peek() {
                Some(b'?') => {
                    self.bump();
                    if self.peek() == Some(b'=') {
                        self.bump();
                        TokenKind::NullishAssign
                    } else {
                        TokenKind::Nullish
                    }
                }
                Some(b'.') if !matches!(self.peek_at(1), Some(b'0'..=b'9')) => {
                    self.bump();
                    TokenKind::QuestionDot
                }
                _ => TokenKind::Question,
            },
            b'+' => match self.peek() {
                Some(b'+') => {
                    self.bump();
                    TokenKind::PlusPlus
                }
                Some(b'=') => {
                    self.bump();
                    TokenKind::PlusAssign
                }
                _ => TokenKind::Plus,
            },
            b'-' => match self.peek() {
                Some(b'-') => {
                    self.bump();
                    TokenKind::MinusMinus
                }
                Some(b'=') => {
                    self.bump();
                    TokenKind::MinusAssign
                }
                _ => TokenKind::Minus,
            },
            b'*' => match self.peek() {
                Some(b'*') => {
                    self.bump();
                    if self.peek() == Some(b'=') {
                        self.bump();
                        TokenKind::StarStarAssign
                    } else {
                        TokenKind::StarStar
                    }
                }
                Some(b'=') => {
                    self.bump();
                    TokenKind::StarAssign
                }
                _ => TokenKind::Star,
            },
            b'/' => {
                if self.peek() == Some(b'=') {
                    self.bump();
                    TokenKind::SlashAssign
                } else {
                    TokenKind::Slash
                }
            }
            b'%' => {
                if self.peek() == Some(b'=') {
                    self.bump();
                    TokenKind::PercentAssign
                } else {
                    TokenKind::Percent
                }
            }
            b'=' => match self.peek() {
                Some(b'>') => {
                    self.bump();
                    TokenKind::Arrow
                }
                Some(b'=') => {
                    self.bump();
                    if self.peek() == Some(b'=') {
                        self.bump();
                        TokenKind::EqEqEq
                    } else {
                        TokenKind::EqEq
                    }
                }
                _ => TokenKind::Eq,
            },
            b'!' => match self.peek() {
                Some(b'=') => {
                    self.bump();
                    if self.peek() == Some(b'=') {
                        self.bump();
                        TokenKind::BangEqEq
                    } else {
                        TokenKind::BangEq
                    }
                }
                _ => TokenKind::Bang,
            },
            b'<' => match self.peek() {
                Some(b'<') => {
                    self.bump();
                    if self.peek() == Some(b'=') {
                        self.bump();
                        TokenKind::ShlAssign
                    } else {
                        TokenKind::Shl
                    }
                }
                Some(b'=') => {
                    self.bump();
                    TokenKind::LtEq
                }
                _ => TokenKind::Lt,
            },
            b'>' => match self.peek() {
                Some(b'>') => {
                    self.bump();
                    match self.peek() {
                        Some(b'>') => {
                            self.bump();
                            if self.peek() == Some(b'=') {
                                self.bump();
                                TokenKind::UShrAssign
                            } else {
                                TokenKind::UShr
                            }
                        }
                        Some(b'=') => {
                            self.bump();
                            TokenKind::ShrAssign
                        }
                        _ => TokenKind::Shr,
                    }
                }
                Some(b'=') => {
                    self.bump();
                    TokenKind::GtEq
                }
                _ => TokenKind::Gt,
            },
            b'&' => match self.peek() {
                Some(b'&') => {
                    self.bump();
                    if self.peek() == Some(b'=') {
                        self.bump();
                        TokenKind::AmpAmpAssign
                    } else {
                        TokenKind::AmpAmp
                    }
                }
                Some(b'=') => {
                    self.bump();
                    TokenKind::AmpAssign
                }
                _ => TokenKind::Amp,
            },
            b'|' => match self.peek() {
                Some(b'|') => {
                    self.bump();
                    if self.peek() == Some(b'=') {
                        self.bump();
                        TokenKind::PipePipeAssign
                    } else {
                        TokenKind::PipePipe
                    }
                }
                Some(b'=') => {
                    self.bump();
                    TokenKind::PipeAssign
                }
                _ => TokenKind::Pipe,
            },
            b'^' => {
                if self.peek() == Some(b'=') {
                    self.bump();
                    TokenKind::CaretAssign
                } else {
                    TokenKind::Caret
                }
            }
            other => {
                return Err(ParseError::InvalidSyntax {
                    line,
                    col,
                    message: format!("unexpected character `{}`", other as char),
                });
            }
        };
        Ok(kind)
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$' || b >= 0x80
}

fn is_ident_continue(b: u8) -> bool {
    is_ident_start(b) || b.is_ascii_digit()
}

fn hex_val(b: u8) -> Option<u32> {
    match b {
        b'0'..=b'9' => Some((b - b'0') as u32),
        b'a'..=b'f' => Some((b - b'a' + 10) as u32),
        b'A'..=b'F' => Some((b - b'A' + 10) as u32),
        _ => None,
    }
}

fn keyword_or_ident(word: String) -> TokenKind {
    match word.as_str() {
        "break" => TokenKind::KwBreak,
        "case" => TokenKind::KwCase,
        "catch" => TokenKind::KwCatch,
        "class" => TokenKind::KwClass,
        "const" => TokenKind::KwConst,
        "continue" => TokenKind::KwContinue,
        "debugger" => TokenKind::KwDebugger,
        "default" => TokenKind::KwDefault,
        "delete" => TokenKind::KwDelete,
        "do" => TokenKind::KwDo,
        "else" => TokenKind::KwElse,
        "export" => TokenKind::KwExport,
        "extends" => TokenKind::KwExtends,
        "false" => TokenKind::KwFalse,
        "finally" => TokenKind::KwFinally,
        "for" => TokenKind::KwFor,
        "function" => TokenKind::KwFunction,
        "if" => TokenKind::KwIf,
        "import" => TokenKind::KwImport,
        "in" => TokenKind::KwIn,
        "instanceof" => TokenKind::KwInstanceOf,
        "let" => TokenKind::KwLet,
        "new" => TokenKind::KwNew,
        "null" => TokenKind::KwNull,
        "return" => TokenKind::KwReturn,
        "super" => TokenKind::KwSuper,
        "switch" => TokenKind::KwSwitch,
        "this" => TokenKind::KwThis,
        "throw" => TokenKind::KwThrow,
        "true" => TokenKind::KwTrue,
        "try" => TokenKind::KwTry,
        "typeof" => TokenKind::KwTypeOf,
        "var" => TokenKind::KwVar,
        "void" => TokenKind::KwVoid,
        "while" => TokenKind::KwWhile,
        "with" => TokenKind::KwWith,
        "yield" => TokenKind::KwYield,
        _ => TokenKind::Ident(word),
    }
}

// ===========================================================================
// Recursive-Descent & Pratt Expression Parser
// ===========================================================================

/// Tracks unparenthesized logical operator kind for ES2020+ `??` mixing check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LogicalKind {
    None,
    Nullish,
    OrAnd,
}

/// ES2024 Parser.
pub struct Es2024Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
    source_type: SourceType,
}

impl Es2024Parser {
    /// Parses an ES2024 script or module from source text.
    pub fn parse(src: &str, source_type: SourceType) -> Result<Program, ParseError> {
        let mut lexer = Lexer::new(src);
        let tokens = lexer.tokenize_all()?;
        let mut parser = Self {
            tokens,
            pos: 0,
            depth: 0,
            source_type,
        };
        parser.parse_program()
    }

    /// Convenience helper for parsing a script (`SourceType::Script`).
    pub fn parse_script(src: &str) -> Result<Program, ParseError> {
        Self::parse(src, SourceType::Script)
    }

    /// Convenience helper for parsing an ES module (`SourceType::Module`).
    pub fn parse_module(src: &str) -> Result<Program, ParseError> {
        Self::parse(src, SourceType::Module)
    }

    fn enter_depth(&mut self) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > MAX_PARSE_DEPTH {
            let sp = self.cur_span();
            return Err(ParseError::MaxDepthExceeded {
                line: sp.line,
                col: sp.col,
                limit: MAX_PARSE_DEPTH,
            });
        }
        Ok(())
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn cur(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek(&self, offset: usize) -> &Token {
        let idx = (self.pos + offset).min(self.tokens.len() - 1);
        &self.tokens[idx]
    }

    fn cur_span(&self) -> Span {
        self.cur().span
    }

    fn at(&self, kind: &TokenKind) -> bool {
        &self.cur().kind == kind
    }

    fn at_eof(&self) -> bool {
        matches!(self.cur().kind, TokenKind::Eof)
    }

    fn at_contextual(&self, name: &str) -> bool {
        matches!(&self.cur().kind, TokenKind::Ident(s) if s == name)
    }

    fn advance(&mut self) -> Token {
        let tok = self.cur().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.at(kind) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind, label: &str) -> Result<Token, ParseError> {
        if self.at(kind) {
            Ok(self.advance())
        } else {
            let t = self.cur();
            if matches!(t.kind, TokenKind::Eof) {
                Err(ParseError::UnexpectedEof {
                    line: t.span.line,
                    col: t.span.col,
                    expected: label.to_string(),
                })
            } else {
                Err(ParseError::UnexpectedToken {
                    line: t.span.line,
                    col: t.span.col,
                    found: format!("{:?}", t.kind),
                    expected: label.to_string(),
                })
            }
        }
    }

    fn expect_ident(&mut self) -> Result<String, ParseError> {
        match &self.cur().kind {
            TokenKind::Ident(s) => {
                let name = s.clone();
                self.advance();
                Ok(name)
            }
            TokenKind::KwLet => {
                self.advance();
                Ok("let".to_string())
            }
            TokenKind::KwYield => {
                self.advance();
                Ok("yield".to_string())
            }
            _ => {
                let t = self.cur();
                Err(ParseError::UnexpectedToken {
                    line: t.span.line,
                    col: t.span.col,
                    found: format!("{:?}", t.kind),
                    expected: "identifier".to_string(),
                })
            }
        }
    }

    fn expect_property_name_str(&mut self) -> Result<String, ParseError> {
        let tok = self.advance();
        match tok.kind {
            TokenKind::Ident(s) => Ok(s),
            TokenKind::KwBreak => Ok("break".to_string()),
            TokenKind::KwCase => Ok("case".to_string()),
            TokenKind::KwCatch => Ok("catch".to_string()),
            TokenKind::KwClass => Ok("class".to_string()),
            TokenKind::KwConst => Ok("const".to_string()),
            TokenKind::KwContinue => Ok("continue".to_string()),
            TokenKind::KwDebugger => Ok("debugger".to_string()),
            TokenKind::KwDefault => Ok("default".to_string()),
            TokenKind::KwDelete => Ok("delete".to_string()),
            TokenKind::KwDo => Ok("do".to_string()),
            TokenKind::KwElse => Ok("else".to_string()),
            TokenKind::KwExport => Ok("export".to_string()),
            TokenKind::KwExtends => Ok("extends".to_string()),
            TokenKind::KwFalse => Ok("false".to_string()),
            TokenKind::KwFinally => Ok("finally".to_string()),
            TokenKind::KwFor => Ok("for".to_string()),
            TokenKind::KwFunction => Ok("function".to_string()),
            TokenKind::KwIf => Ok("if".to_string()),
            TokenKind::KwImport => Ok("import".to_string()),
            TokenKind::KwIn => Ok("in".to_string()),
            TokenKind::KwInstanceOf => Ok("instanceof".to_string()),
            TokenKind::KwLet => Ok("let".to_string()),
            TokenKind::KwNew => Ok("new".to_string()),
            TokenKind::KwNull => Ok("null".to_string()),
            TokenKind::KwReturn => Ok("return".to_string()),
            TokenKind::KwSuper => Ok("super".to_string()),
            TokenKind::KwSwitch => Ok("switch".to_string()),
            TokenKind::KwThis => Ok("this".to_string()),
            TokenKind::KwThrow => Ok("throw".to_string()),
            TokenKind::KwTrue => Ok("true".to_string()),
            TokenKind::KwTry => Ok("try".to_string()),
            TokenKind::KwTypeOf => Ok("typeof".to_string()),
            TokenKind::KwVar => Ok("var".to_string()),
            TokenKind::KwVoid => Ok("void".to_string()),
            TokenKind::KwWhile => Ok("while".to_string()),
            TokenKind::KwWith => Ok("with".to_string()),
            TokenKind::KwYield => Ok("yield".to_string()),
            other => Err(ParseError::UnexpectedToken {
                line: tok.span.line,
                col: tok.span.col,
                found: format!("{:?}", other),
                expected: "property name".to_string(),
            }),
        }
    }

    fn consume_semi(&mut self) -> Result<(), ParseError> {
        if self.eat(&TokenKind::Semi) {
            return Ok(());
        }
        if self.at_eof() || self.at(&TokenKind::RBrace) || self.cur().had_newline_before {
            return Ok(());
        }
        let t = self.cur();
        Err(ParseError::UnexpectedToken {
            line: t.span.line,
            col: t.span.col,
            found: format!("{:?}", t.kind),
            expected: "`;` or newline".to_string(),
        })
    }

    // -----------------------------------------------------------------------
    // Program & Statements
    // -----------------------------------------------------------------------

    fn parse_program(&mut self) -> Result<Program, ParseError> {
        let mut body = Vec::new();
        while !self.at_eof() {
            body.push(self.parse_stmt()?);
        }
        let has_use_strict = has_use_strict_directive(&body);
        let strict = self.source_type == SourceType::Module || has_use_strict;
        Ok(Program {
            body,
            strict,
            source_type: self.source_type,
        })
    }

    fn parse_stmt(&mut self) -> Result<Stmt, ParseError> {
        self.enter_depth()?;
        let res = self.parse_stmt_inner();
        self.leave_depth();
        res
    }

    fn parse_stmt_inner(&mut self) -> Result<Stmt, ParseError> {
        match &self.cur().kind {
            TokenKind::Semi => {
                self.advance();
                Ok(Stmt::Empty)
            }
            TokenKind::LBrace => {
                let stmts = self.parse_block_stmts()?;
                Ok(Stmt::Block(stmts))
            }
            TokenKind::KwVar => self.parse_var_stmt(VarKind::Var),
            TokenKind::KwLet => self.parse_var_stmt(VarKind::Let),
            TokenKind::KwConst => self.parse_var_stmt(VarKind::Const),
            TokenKind::KwIf => self.parse_if_stmt(),
            TokenKind::KwWhile => self.parse_while_stmt(),
            TokenKind::KwDo => self.parse_do_while_stmt(),
            TokenKind::KwFor => self.parse_for_stmt(),
            TokenKind::KwSwitch => self.parse_switch_stmt(),
            TokenKind::KwReturn => self.parse_return_stmt(),
            TokenKind::KwBreak => self.parse_break_stmt(),
            TokenKind::KwContinue => self.parse_continue_stmt(),
            TokenKind::KwThrow => self.parse_throw_stmt(),
            TokenKind::KwTry => self.parse_try_stmt(),
            TokenKind::KwFunction => {
                let f = self.parse_func_decl(false)?;
                Ok(Stmt::FuncDecl(f))
            }
            TokenKind::KwClass => {
                let c = self.parse_class(true)?;
                Ok(Stmt::ClassDecl(c))
            }
            TokenKind::KwImport if !matches!(self.peek(1).kind, TokenKind::LParen | TokenKind::Dot) => {
                let imp = self.parse_import_decl()?;
                Ok(Stmt::Import(imp))
            }
            TokenKind::KwExport => {
                let exp = self.parse_export_decl()?;
                Ok(Stmt::Export(exp))
            }
            TokenKind::KwDebugger => {
                self.advance();
                self.consume_semi()?;
                Ok(Stmt::Debugger)
            }
            TokenKind::Ident(s)
                if s == "async"
                    && matches!(self.peek(1).kind, TokenKind::KwFunction)
                    && !self.peek(1).had_newline_before =>
            {
                self.advance(); // consume `async`
                let f = self.parse_func_decl(true)?;
                Ok(Stmt::FuncDecl(f))
            }
            TokenKind::Ident(_) if matches!(self.peek(1).kind, TokenKind::Colon) => {
                let label = self.expect_ident()?;
                self.advance(); // `:`
                let body = self.parse_stmt()?;
                Ok(Stmt::Labeled {
                    label,
                    body: Box::new(body),
                })
            }
            _ => {
                let expr = self.parse_expr()?;
                self.consume_semi()?;
                Ok(Stmt::Expr(expr))
            }
        }
    }

    fn parse_block_stmts(&mut self) -> Result<Vec<Stmt>, ParseError> {
        self.enter_depth()?;
        let res = (|| {
            self.expect(&TokenKind::LBrace, "`{`")?;
            let mut stmts = Vec::new();
            while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                stmts.push(self.parse_stmt()?);
            }
            self.expect(&TokenKind::RBrace, "`}`")?;
            Ok(stmts)
        })();
        self.leave_depth();
        res
    }

    fn parse_var_stmt(&mut self, kind: VarKind) -> Result<Stmt, ParseError> {
        let span = self.cur_span();
        self.advance(); // var / let / const
        let decls = self.parse_var_declarators(true)?;
        self.consume_semi()?;
        Ok(Stmt::VarDecl { kind, decls, span })
    }

    fn parse_var_declarators(&mut self, allow_in: bool) -> Result<Vec<VarDeclarator>, ParseError> {
        let mut decls = Vec::new();
        loop {
            let span = self.cur_span();
            let id = self.parse_pattern()?;
            let init = if self.eat(&TokenKind::Eq) {
                Some(self.parse_assignment_expr(allow_in)?)
            } else {
                None
            };
            decls.push(VarDeclarator { id, init, span });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        Ok(decls)
    }

    fn parse_if_stmt(&mut self) -> Result<Stmt, ParseError> {
        self.advance(); // `if`
        self.expect(&TokenKind::LParen, "`(`")?;
        let test = self.parse_expr()?;
        self.expect(&TokenKind::RParen, "`)`")?;
        let consequent = Box::new(self.parse_stmt()?);
        let alternate = if self.eat(&TokenKind::KwElse) {
            Some(Box::new(self.parse_stmt()?))
        } else {
            None
        };
        Ok(Stmt::If {
            test,
            consequent,
            alternate,
        })
    }

    fn parse_while_stmt(&mut self) -> Result<Stmt, ParseError> {
        self.advance(); // `while`
        self.expect(&TokenKind::LParen, "`(`")?;
        let test = self.parse_expr()?;
        self.expect(&TokenKind::RParen, "`)`")?;
        let body = Box::new(self.parse_stmt()?);
        Ok(Stmt::While { test, body })
    }

    fn parse_do_while_stmt(&mut self) -> Result<Stmt, ParseError> {
        self.advance(); // `do`
        let body = Box::new(self.parse_stmt()?);
        self.expect(&TokenKind::KwWhile, "`while`")?;
        self.expect(&TokenKind::LParen, "`(`")?;
        let test = self.parse_expr()?;
        self.expect(&TokenKind::RParen, "`)`")?;
        let _ = self.eat(&TokenKind::Semi);
        Ok(Stmt::DoWhile { body, test })
    }

    fn parse_for_stmt(&mut self) -> Result<Stmt, ParseError> {
        self.advance(); // `for`
        let is_await = if self.at_contextual("await") {
            self.advance();
            true
        } else {
            false
        };
        self.expect(&TokenKind::LParen, "`(`")?;

        if is_await {
            let left = self.parse_for_each_left()?;
            if !self.at_contextual("of") {
                let sp = self.cur_span();
                return Err(ParseError::InvalidSyntax {
                    line: sp.line,
                    col: sp.col,
                    message: "`for await` requires `of`".to_string(),
                });
            }
            self.advance(); // `of`
            let right = self.parse_assignment_expr(true)?;
            self.expect(&TokenKind::RParen, "`)`")?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::ForOf {
                is_await: true,
                left,
                right,
                body,
            });
        }

        // Empty init: `for (; ...)`
        if self.eat(&TokenKind::Semi) {
            return self.finish_classic_for(None);
        }

        // `for (var/let/const ...)`
        if matches!(
            self.cur().kind,
            TokenKind::KwVar | TokenKind::KwLet | TokenKind::KwConst
        ) {
            let kind = match self.advance().kind {
                TokenKind::KwVar => VarKind::Var,
                TokenKind::KwLet => VarKind::Let,
                _ => VarKind::Const,
            };
            let saved = self.pos;
            if let Ok(pat) = self.parse_pattern() {
                if self.eat(&TokenKind::KwIn) {
                    let right = self.parse_expr()?;
                    self.expect(&TokenKind::RParen, "`)`")?;
                    let body = Box::new(self.parse_stmt()?);
                    return Ok(Stmt::ForIn {
                        left: ForEachLeft::VarDecl { kind, id: pat },
                        right,
                        body,
                    });
                }
                if self.at_contextual("of") {
                    self.advance();
                    let right = self.parse_assignment_expr(true)?;
                    self.expect(&TokenKind::RParen, "`)`")?;
                    let body = Box::new(self.parse_stmt()?);
                    return Ok(Stmt::ForOf {
                        is_await: false,
                        left: ForEachLeft::VarDecl { kind, id: pat },
                        right,
                        body,
                    });
                }
            }
            self.pos = saved;
            let decls = self.parse_var_declarators(false)?;
            self.expect(&TokenKind::Semi, "`;`")?;
            return self.finish_classic_for(Some(ForInit::VarDecl { kind, decls }));
        }

        // Expression or destructuring target
        let expr = self.parse_expr_no_in()?;
        if self.eat(&TokenKind::KwIn) {
            let pat = expr_to_pattern(expr, self.cur_span())?;
            let right = self.parse_expr()?;
            self.expect(&TokenKind::RParen, "`)`")?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::ForIn {
                left: ForEachLeft::Pattern(pat),
                right,
                body,
            });
        }
        if self.at_contextual("of") {
            self.advance();
            let pat = expr_to_pattern(expr, self.cur_span())?;
            let right = self.parse_assignment_expr(true)?;
            self.expect(&TokenKind::RParen, "`)`")?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::ForOf {
                is_await: false,
                left: ForEachLeft::Pattern(pat),
                right,
                body,
            });
        }
        self.expect(&TokenKind::Semi, "`;`")?;
        self.finish_classic_for(Some(ForInit::Expr(expr)))
    }

    fn parse_for_each_left(&mut self) -> Result<ForEachLeft, ParseError> {
        if matches!(
            self.cur().kind,
            TokenKind::KwVar | TokenKind::KwLet | TokenKind::KwConst
        ) {
            let kind = match self.advance().kind {
                TokenKind::KwVar => VarKind::Var,
                TokenKind::KwLet => VarKind::Let,
                _ => VarKind::Const,
            };
            let id = self.parse_pattern()?;
            Ok(ForEachLeft::VarDecl { kind, id })
        } else {
            let pat = self.parse_pattern()?;
            Ok(ForEachLeft::Pattern(pat))
        }
    }

    fn finish_classic_for(&mut self, init: Option<ForInit>) -> Result<Stmt, ParseError> {
        let test = if !self.at(&TokenKind::Semi) {
            Some(self.parse_expr()?)
        } else {
            None
        };
        self.expect(&TokenKind::Semi, "`;`")?;
        let update = if !self.at(&TokenKind::RParen) {
            Some(self.parse_expr()?)
        } else {
            None
        };
        self.expect(&TokenKind::RParen, "`)`")?;
        let body = Box::new(self.parse_stmt()?);
        Ok(Stmt::For {
            init,
            test,
            update,
            body,
        })
    }

    fn parse_switch_stmt(&mut self) -> Result<Stmt, ParseError> {
        self.advance(); // `switch`
        self.expect(&TokenKind::LParen, "`(`")?;
        let discriminant = self.parse_expr()?;
        self.expect(&TokenKind::RParen, "`)`")?;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut cases = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            let test = if self.eat(&TokenKind::KwCase) {
                let e = self.parse_expr()?;
                self.expect(&TokenKind::Colon, "`:`")?;
                Some(e)
            } else {
                self.expect(&TokenKind::KwDefault, "`case` or `default`")?;
                self.expect(&TokenKind::Colon, "`:`")?;
                None
            };
            let mut consequent = Vec::new();
            while !matches!(
                self.cur().kind,
                TokenKind::KwCase | TokenKind::KwDefault | TokenKind::RBrace | TokenKind::Eof
            ) {
                consequent.push(self.parse_stmt()?);
            }
            cases.push(SwitchCase { test, consequent });
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(Stmt::Switch {
            discriminant,
            cases,
        })
    }

    fn parse_return_stmt(&mut self) -> Result<Stmt, ParseError> {
        self.advance(); // `return`
        if self.at(&TokenKind::Semi)
            || self.at(&TokenKind::RBrace)
            || self.at_eof()
            || self.cur().had_newline_before
        {
            let _ = self.eat(&TokenKind::Semi);
            return Ok(Stmt::Return(None));
        }
        let expr = self.parse_expr()?;
        self.consume_semi()?;
        Ok(Stmt::Return(Some(expr)))
    }

    fn parse_break_stmt(&mut self) -> Result<Stmt, ParseError> {
        self.advance(); // `break`
        let label = if !self.cur().had_newline_before
            && matches!(self.cur().kind, TokenKind::Ident(_))
        {
            Some(self.expect_ident()?)
        } else {
            None
        };
        self.consume_semi()?;
        Ok(Stmt::Break(label))
    }

    fn parse_continue_stmt(&mut self) -> Result<Stmt, ParseError> {
        self.advance(); // `continue`
        let label = if !self.cur().had_newline_before
            && matches!(self.cur().kind, TokenKind::Ident(_))
        {
            Some(self.expect_ident()?)
        } else {
            None
        };
        self.consume_semi()?;
        Ok(Stmt::Continue(label))
    }

    fn parse_throw_stmt(&mut self) -> Result<Stmt, ParseError> {
        self.advance(); // `throw`
        if self.cur().had_newline_before {
            let sp = self.cur_span();
            return Err(ParseError::InvalidSyntax {
                line: sp.line,
                col: sp.col,
                message: "illegal newline after `throw`".to_string(),
            });
        }
        let expr = self.parse_expr()?;
        self.consume_semi()?;
        Ok(Stmt::Throw(expr))
    }

    fn parse_try_stmt(&mut self) -> Result<Stmt, ParseError> {
        self.advance(); // `try`
        let block = self.parse_block_stmts()?;
        let handler = if self.at(&TokenKind::KwCatch) {
            let span = self.cur_span();
            self.advance(); // `catch`
            let param = if self.eat(&TokenKind::LParen) {
                let p = self.parse_pattern()?;
                self.expect(&TokenKind::RParen, "`)`")?;
                Some(p)
            } else {
                None
            };
            let body = self.parse_block_stmts()?;
            Some(CatchClause { param, body, span })
        } else {
            None
        };
        let finalizer = if self.eat(&TokenKind::KwFinally) {
            Some(self.parse_block_stmts()?)
        } else {
            None
        };
        if handler.is_none() && finalizer.is_none() {
            let sp = self.cur_span();
            return Err(ParseError::InvalidSyntax {
                line: sp.line,
                col: sp.col,
                message: "`try` statement requires `catch` or `finally`".to_string(),
            });
        }
        Ok(Stmt::Try {
            block,
            handler,
            finalizer,
        })
    }

    // -----------------------------------------------------------------------
    // Functions & Classes
    // -----------------------------------------------------------------------

    fn parse_func_decl(&mut self, is_async: bool) -> Result<FuncDecl, ParseError> {
        let span = self.cur_span();
        self.expect(&TokenKind::KwFunction, "`function`")?;
        let is_generator = self.eat(&TokenKind::Star);
        let name = self.expect_ident()?;
        let params = self.parse_param_list()?;
        let body = self.parse_block_stmts()?;
        Ok(FuncDecl {
            name,
            params,
            body,
            is_async,
            is_generator,
            span,
        })
    }

    fn parse_param_list(&mut self) -> Result<Vec<Param>, ParseError> {
        self.expect(&TokenKind::LParen, "`(`")?;
        let mut params = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.at_eof() {
            let span = self.cur_span();
            let is_rest = self.eat(&TokenKind::Ellipsis);
            let pattern = self.parse_pattern()?;
            let default = if !is_rest && self.eat(&TokenKind::Eq) {
                Some(self.parse_assignment_expr(true)?)
            } else {
                None
            };
            params.push(Param {
                pattern,
                default,
                is_rest,
                span,
            });
            if is_rest {
                if self.at(&TokenKind::Comma) {
                    let sp = self.cur_span();
                    return Err(ParseError::InvalidSyntax {
                        line: sp.line,
                        col: sp.col,
                        message: "rest parameter must be last formal parameter".to_string(),
                    });
                }
                break;
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "`)`")?;
        Ok(params)
    }

    fn parse_class(&mut self, require_name: bool) -> Result<ClassDecl, ParseError> {
        self.enter_depth()?;
        let res = (|| {
            let span = self.cur_span();
            self.expect(&TokenKind::KwClass, "`class`")?;
            let name = if matches!(self.cur().kind, TokenKind::Ident(_)) {
                Some(self.expect_ident()?)
            } else if require_name {
                return Err(ParseError::InvalidSyntax {
                    line: span.line,
                    col: span.col,
                    message: "class declaration requires a name".to_string(),
                });
            } else {
                None
            };
            let super_class = if self.eat(&TokenKind::KwExtends) {
                Some(Box::new(self.parse_lhs_expr()?))
            } else {
                None
            };
            self.expect(&TokenKind::LBrace, "`{`")?;
            let mut members = Vec::new();
            while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                if self.eat(&TokenKind::Semi) {
                    continue;
                }
                members.push(self.parse_class_member()?);
            }
            self.expect(&TokenKind::RBrace, "`}`")?;
            Ok(ClassDecl {
                name,
                super_class,
                members,
                span,
            })
        })();
        self.leave_depth();
        res
    }

    fn parse_class_member(&mut self) -> Result<ClassMember, ParseError> {
        let span = self.cur_span();

        // `static { ... }` initialization block
        if self.at_contextual("static") && matches!(self.peek(1).kind, TokenKind::LBrace) {
            self.advance();
            let stmts = self.parse_block_stmts()?;
            return Ok(ClassMember::StaticBlock(stmts));
        }

        let is_static = if self.at_contextual("static")
            && !matches!(
                self.peek(1).kind,
                TokenKind::LParen | TokenKind::Eq | TokenKind::Semi | TokenKind::RBrace
            ) {
            self.advance();
            true
        } else {
            false
        };

        // Check `async`, `get`, `set`, `*`
        let mut is_async = false;
        let mut is_generator = false;
        let mut kind = MethodKind::Method;

        if self.at_contextual("async")
            && !self.peek(1).had_newline_before
            && !matches!(
                self.peek(1).kind,
                TokenKind::LParen | TokenKind::Eq | TokenKind::Semi | TokenKind::RBrace
            )
        {
            self.advance();
            is_async = true;
        }

        if self.eat(&TokenKind::Star) {
            is_generator = true;
        } else if !is_async
            && (self.at_contextual("get") || self.at_contextual("set"))
            && !matches!(
                self.peek(1).kind,
                TokenKind::LParen | TokenKind::Eq | TokenKind::Semi | TokenKind::RBrace
            )
        {
            let kw = self.expect_ident()?;
            kind = if kw == "get" {
                MethodKind::Get
            } else {
                MethodKind::Set
            };
        }

        let key = self.parse_property_key()?;

        if self.at(&TokenKind::LParen) {
            if !is_static
                && !is_async
                && !is_generator
                && kind == MethodKind::Method
                && matches!(&key, PropertyKey::Ident(n) if n == "constructor")
            {
                kind = MethodKind::Constructor;
            }
            let params = self.parse_param_list()?;
            let body = self.parse_block_stmts()?;
            Ok(ClassMember::Method(MethodDef {
                key,
                kind,
                is_static,
                is_async,
                is_generator,
                params,
                body,
                span,
            }))
        } else {
            if is_async || is_generator || kind != MethodKind::Method {
                return Err(ParseError::InvalidSyntax {
                    line: span.line,
                    col: span.col,
                    message: "expected `(` for class method".to_string(),
                });
            }
            let init = if self.eat(&TokenKind::Eq) {
                Some(self.parse_assignment_expr(true)?)
            } else {
                None
            };
            self.consume_semi()?;
            Ok(ClassMember::Field(FieldDef {
                key,
                is_static,
                init,
                span,
            }))
        }
    }

    fn parse_property_key(&mut self) -> Result<PropertyKey, ParseError> {
        match &self.cur().kind {
            TokenKind::LBracket => {
                self.advance();
                let expr = self.parse_assignment_expr(true)?;
                self.expect(&TokenKind::RBracket, "`]`")?;
                Ok(PropertyKey::Computed(Box::new(expr)))
            }
            TokenKind::PrivateIdent(name) => {
                let n = name.clone();
                self.advance();
                Ok(PropertyKey::Private(n))
            }
            TokenKind::String(s) => {
                let v = s.clone();
                self.advance();
                Ok(PropertyKey::String(v))
            }
            TokenKind::Number(n) => {
                let v = *n;
                self.advance();
                Ok(PropertyKey::Number(v))
            }
            _ => {
                let name = self.expect_property_name_str()?;
                Ok(PropertyKey::Ident(name))
            }
        }
    }

    // -----------------------------------------------------------------------
    // ES Modules (`import` / `export`)
    // -----------------------------------------------------------------------

    fn parse_import_decl(&mut self) -> Result<ImportDecl, ParseError> {
        let span = self.cur_span();
        self.expect(&TokenKind::KwImport, "`import`")?;

        // Side-effect import: `import "mod";`
        if let TokenKind::String(src) = &self.cur().kind {
            let source = src.clone();
            self.advance();
            self.consume_semi()?;
            return Ok(ImportDecl {
                specifiers: Vec::new(),
                source,
                span,
            });
        }

        let mut specifiers = Vec::new();
        if matches!(self.cur().kind, TokenKind::Ident(_)) {
            let local = self.expect_ident()?;
            specifiers.push(ImportSpecifier::Default(local));
            if self.eat(&TokenKind::Comma) {
                self.parse_import_clause_tail(&mut specifiers)?;
            }
        } else {
            self.parse_import_clause_tail(&mut specifiers)?;
        }

        self.expect_contextual("from")?;
        let source = self.expect_string()?;
        self.consume_semi()?;
        Ok(ImportDecl {
            specifiers,
            source,
            span,
        })
    }

    fn parse_import_clause_tail(
        &mut self,
        specifiers: &mut Vec<ImportSpecifier>,
    ) -> Result<(), ParseError> {
        if self.eat(&TokenKind::Star) {
            self.expect_contextual("as")?;
            let local = self.expect_ident()?;
            specifiers.push(ImportSpecifier::Namespace(local));
        } else if self.eat(&TokenKind::LBrace) {
            while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                let imported = self.expect_property_name_str()?;
                let local = if self.at_contextual("as") {
                    self.advance();
                    self.expect_ident()?
                } else {
                    imported.clone()
                };
                specifiers.push(ImportSpecifier::Named { imported, local });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBrace, "`}`")?;
        } else {
            let sp = self.cur_span();
            return Err(ParseError::InvalidSyntax {
                line: sp.line,
                col: sp.col,
                message: "expected `* as` or `{ ... }` in import declaration".to_string(),
            });
        }
        Ok(())
    }

    fn parse_export_decl(&mut self) -> Result<ExportDecl, ParseError> {
        self.expect(&TokenKind::KwExport, "`export`")?;

        if self.eat(&TokenKind::KwDefault) {
            if self.at(&TokenKind::KwFunction) {
                let f = self.parse_func_decl_opt_name(false)?;
                return Ok(ExportDecl::DefaultFunc(f));
            }
            if self.at_contextual("async")
                && matches!(self.peek(1).kind, TokenKind::KwFunction)
                && !self.peek(1).had_newline_before
            {
                self.advance();
                let f = self.parse_func_decl_opt_name(true)?;
                return Ok(ExportDecl::DefaultFunc(f));
            }
            if self.at(&TokenKind::KwClass) {
                let c = self.parse_class(false)?;
                return Ok(ExportDecl::DefaultClass(c));
            }
            let expr = self.parse_assignment_expr(true)?;
            self.consume_semi()?;
            return Ok(ExportDecl::DefaultExpr(expr));
        }

        if self.eat(&TokenKind::Star) {
            let exported = if self.at_contextual("as") {
                self.advance();
                Some(self.expect_property_name_str()?)
            } else {
                None
            };
            self.expect_contextual("from")?;
            let source = self.expect_string()?;
            self.consume_semi()?;
            return Ok(ExportDecl::All { exported, source });
        }

        if self.eat(&TokenKind::LBrace) {
            let mut specifiers = Vec::new();
            while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                let local = self.expect_property_name_str()?;
                let exported = if self.at_contextual("as") {
                    self.advance();
                    self.expect_property_name_str()?
                } else {
                    local.clone()
                };
                specifiers.push(ExportSpecifier { local, exported });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBrace, "`}`")?;
            let source = if self.at_contextual("from") {
                self.advance();
                Some(self.expect_string()?)
            } else {
                None
            };
            self.consume_semi()?;
            return Ok(ExportDecl::Named { specifiers, source });
        }

        let stmt = self.parse_stmt()?;
        Ok(ExportDecl::Decl(Box::new(stmt)))
    }

    fn parse_func_decl_opt_name(&mut self, is_async: bool) -> Result<FuncDecl, ParseError> {
        let span = self.cur_span();
        self.expect(&TokenKind::KwFunction, "`function`")?;
        let is_generator = self.eat(&TokenKind::Star);
        let name = if matches!(self.cur().kind, TokenKind::Ident(_)) {
            self.expect_ident()?
        } else {
            "default".to_string()
        };
        let params = self.parse_param_list()?;
        let body = self.parse_block_stmts()?;
        Ok(FuncDecl {
            name,
            params,
            body,
            is_async,
            is_generator,
            span,
        })
    }

    fn expect_contextual(&mut self, word: &str) -> Result<(), ParseError> {
        if self.at_contextual(word) {
            self.advance();
            Ok(())
        } else {
            let t = self.cur();
            Err(ParseError::UnexpectedToken {
                line: t.span.line,
                col: t.span.col,
                found: format!("{:?}", t.kind),
                expected: format!("`{}`", word),
            })
        }
    }

    fn expect_string(&mut self) -> Result<String, ParseError> {
        if let TokenKind::String(s) = &self.cur().kind {
            let v = s.clone();
            self.advance();
            Ok(v)
        } else {
            let t = self.cur();
            Err(ParseError::UnexpectedToken {
                line: t.span.line,
                col: t.span.col,
                found: format!("{:?}", t.kind),
                expected: "string literal".to_string(),
            })
        }
    }

    // -----------------------------------------------------------------------
    // Patterns (Destructuring)
    // -----------------------------------------------------------------------

    fn parse_pattern(&mut self) -> Result<Pattern, ParseError> {
        self.enter_depth()?;
        let res = match &self.cur().kind {
            TokenKind::LBracket => self.parse_array_pattern(),
            TokenKind::LBrace => self.parse_object_pattern(),
            _ => {
                let name = self.expect_ident()?;
                Ok(Pattern::Ident(name))
            }
        };
        self.leave_depth();
        res
    }

    fn parse_array_pattern(&mut self) -> Result<Pattern, ParseError> {
        self.expect(&TokenKind::LBracket, "`[`")?;
        let mut elements = Vec::new();
        let mut rest = None;
        while !self.at(&TokenKind::RBracket) && !self.at_eof() {
            if self.eat(&TokenKind::Comma) {
                elements.push(None);
                continue;
            }
            if self.eat(&TokenKind::Ellipsis) {
                let r = self.parse_pattern()?;
                rest = Some(Box::new(r));
                if self.at(&TokenKind::Comma) {
                    let sp = self.cur_span();
                    return Err(ParseError::InvalidSyntax {
                        line: sp.line,
                        col: sp.col,
                        message: "rest element must be last in array pattern".to_string(),
                    });
                }
                break;
            }
            let pat = self.parse_pattern_with_default()?;
            elements.push(Some(pat));
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBracket, "`]`")?;
        Ok(Pattern::Array { elements, rest })
    }

    fn parse_object_pattern(&mut self) -> Result<Pattern, ParseError> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut props = Vec::new();
        let mut rest = None;
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            if self.eat(&TokenKind::Ellipsis) {
                let r = self.parse_pattern()?;
                rest = Some(Box::new(r));
                if self.at(&TokenKind::Comma) {
                    let sp = self.cur_span();
                    return Err(ParseError::InvalidSyntax {
                        line: sp.line,
                        col: sp.col,
                        message: "rest property must be last in object pattern".to_string(),
                    });
                }
                break;
            }
            let key = self.parse_property_key()?;
            if self.eat(&TokenKind::Colon) {
                let value = self.parse_pattern_with_default()?;
                props.push(ObjectPatProp {
                    key,
                    value,
                    shorthand: false,
                });
            } else {
                let name = match &key {
                    PropertyKey::Ident(n) => n.clone(),
                    _ => {
                        let sp = self.cur_span();
                        return Err(ParseError::InvalidSyntax {
                            line: sp.line,
                            col: sp.col,
                            message: "shorthand object pattern requires identifier key".to_string(),
                        });
                    }
                };
                let mut value = Pattern::Ident(name);
                if self.eat(&TokenKind::Eq) {
                    let default = self.parse_assignment_expr(true)?;
                    value = Pattern::Assign {
                        left: Box::new(value),
                        right: Box::new(default),
                    };
                }
                props.push(ObjectPatProp {
                    key,
                    value,
                    shorthand: true,
                });
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(Pattern::Object { props, rest })
    }

    fn parse_pattern_with_default(&mut self) -> Result<Pattern, ParseError> {
        let pat = self.parse_pattern()?;
        if self.eat(&TokenKind::Eq) {
            let right = self.parse_assignment_expr(true)?;
            Ok(Pattern::Assign {
                left: Box::new(pat),
                right: Box::new(right),
            })
        } else {
            Ok(pat)
        }
    }

    // -----------------------------------------------------------------------
    // Expressions (Pratt + Recursive Descent)
    // -----------------------------------------------------------------------

    fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        let first = self.parse_assignment_expr(true)?;
        if !self.at(&TokenKind::Comma) {
            return Ok(first);
        }
        let mut items = vec![first];
        while self.eat(&TokenKind::Comma) {
            items.push(self.parse_assignment_expr(true)?);
        }
        Ok(Expr::Sequence(items))
    }

    fn parse_expr_no_in(&mut self) -> Result<Expr, ParseError> {
        let first = self.parse_assignment_expr(false)?;
        if !self.at(&TokenKind::Comma) {
            return Ok(first);
        }
        let mut items = vec![first];
        while self.eat(&TokenKind::Comma) {
            items.push(self.parse_assignment_expr(false)?);
        }
        Ok(Expr::Sequence(items))
    }

    fn parse_assignment_expr(&mut self, allow_in: bool) -> Result<Expr, ParseError> {
        self.enter_depth()?;
        let res = self.parse_assignment_expr_inner(allow_in);
        self.leave_depth();
        res
    }

    fn parse_assignment_expr_inner(&mut self, allow_in: bool) -> Result<Expr, ParseError> {
        // `yield` / `yield*`
        if self.at(&TokenKind::KwYield) {
            self.advance();
            if self.cur().had_newline_before
                || matches!(
                    self.cur().kind,
                    TokenKind::Semi
                        | TokenKind::RBrace
                        | TokenKind::RParen
                        | TokenKind::RBracket
                        | TokenKind::Comma
                        | TokenKind::Colon
                        | TokenKind::Eof
                )
            {
                return Ok(Expr::Yield {
                    arg: None,
                    delegate: false,
                });
            }
            let delegate = self.eat(&TokenKind::Star);
            let arg = self.parse_assignment_expr(allow_in)?;
            return Ok(Expr::Yield {
                arg: Some(Box::new(arg)),
                delegate,
            });
        }

        // Arrow function lookahead:
        // 1. `async (params) => ...` or `async x => ...`
        if self.at_contextual("async") && !self.peek(1).had_newline_before {
            if let Some(arrow) = self.try_parse_arrow(true, allow_in)? {
                return Ok(arrow);
            }
        }
        // 2. `(params) => ...` or `x => ...`
        if matches!(self.cur().kind, TokenKind::LParen | TokenKind::Ident(_)) {
            if let Some(arrow) = self.try_parse_arrow(false, allow_in)? {
                return Ok(arrow);
            }
        }

        let (lhs, _) = self.parse_binary_bp(0, allow_in)?;

        // Ternary `test ? cons : alt`
        if self.eat(&TokenKind::Question) {
            let consequent = self.parse_assignment_expr(true)?;
            self.expect(&TokenKind::Colon, "`:`")?;
            let alternate = self.parse_assignment_expr(allow_in)?;
            return Ok(Expr::Conditional {
                test: Box::new(lhs),
                consequent: Box::new(consequent),
                alternate: Box::new(alternate),
            });
        }

        // Assignment operators (`=`, `+=`, `??=`, `||=`, `&&=`, ...)
        if let Some(op) = token_to_assign_op(&self.cur().kind) {
            let op_span = self.cur_span();
            self.advance();
            let right = self.parse_assignment_expr(allow_in)?;
            let left = match lhs {
                Expr::Array(_) | Expr::Object(_) => {
                    if op != AssignOp::Assign {
                        return Err(ParseError::InvalidSyntax {
                            line: op_span.line,
                            col: op_span.col,
                            message: "destructuring target only supports `=`".to_string(),
                        });
                    }
                    AssignTarget::Pattern(expr_to_pattern(lhs, op_span)?)
                }
                other => AssignTarget::Expr(Box::new(other)),
            };
            return Ok(Expr::Assign {
                op,
                left,
                right: Box::new(right),
            });
        }

        Ok(lhs)
    }

    fn try_parse_arrow(
        &mut self,
        is_async: bool,
        allow_in: bool,
    ) -> Result<Option<Expr>, ParseError> {
        let saved = self.pos;
        if is_async {
            self.advance(); // consume `async`
        }

        let params = if self.at(&TokenKind::LParen) {
            match self.parse_param_list() {
                Ok(p) => p,
                Err(_) => {
                    self.pos = saved;
                    return Ok(None);
                }
            }
        } else if matches!(self.cur().kind, TokenKind::Ident(_)) {
            let span = self.cur_span();
            let name = self.expect_ident()?;
            vec![Param {
                pattern: Pattern::Ident(name),
                default: None,
                is_rest: false,
                span,
            }]
        } else {
            self.pos = saved;
            return Ok(None);
        };

        if !self.at(&TokenKind::Arrow) || self.cur().had_newline_before {
            self.pos = saved;
            return Ok(None);
        }
        self.advance(); // `=>`

        let body = if self.at(&TokenKind::LBrace) {
            ArrowBody::Block(self.parse_block_stmts()?)
        } else {
            ArrowBody::Expr(Box::new(self.parse_assignment_expr(allow_in)?))
        };

        Ok(Some(Expr::Arrow {
            params,
            body,
            is_async,
        }))
    }

    /// Pratt expression parser for binary and logical operators.
    fn parse_binary_bp(
        &mut self,
        min_bp: u8,
        allow_in: bool,
    ) -> Result<(Expr, LogicalKind), ParseError> {
        self.enter_depth()?;
        let res = self.parse_binary_bp_inner(min_bp, allow_in);
        self.leave_depth();
        res
    }

    fn parse_binary_bp_inner(
        &mut self,
        min_bp: u8,
        allow_in: bool,
    ) -> Result<(Expr, LogicalKind), ParseError> {
        let lhs_starts_with_paren = self.at(&TokenKind::LParen);
        let mut lhs = self.parse_unary_expr()?;
        let mut lhs_log = LogicalKind::None;

        loop {
            let Some((l_bp, r_bp, op_kind)) = infix_bp(&self.cur().kind, allow_in) else {
                break;
            };
            if l_bp < min_bp {
                break;
            }
            let op_span = self.cur_span();

            // ES2016: unary operator cannot be unparenthesized LHS of `**`
            if matches!(op_kind, InfixOp::Binary(BinaryOp::Exp))
                && !lhs_starts_with_paren
                && matches!(lhs, Expr::Unary { .. } | Expr::Await(_))
            {
                return Err(ParseError::InvalidSyntax {
                    line: op_span.line,
                    col: op_span.col,
                    message: "unary expression on left-hand side of `**` requires parentheses"
                        .to_string(),
                });
            }

            self.advance();
            let (rhs, rhs_log) = self.parse_binary_bp(r_bp, allow_in)?;

            match op_kind {
                InfixOp::Binary(op) => {
                    lhs = Expr::Binary {
                        op,
                        left: Box::new(lhs),
                        right: Box::new(rhs),
                    };
                    lhs_log = LogicalKind::None;
                }
                InfixOp::Logical(op) => {
                    match op {
                        LogicalOp::Nullish => {
                            if lhs_log == LogicalKind::OrAnd || rhs_log == LogicalKind::OrAnd {
                                return Err(ParseError::InvalidNullishMix {
                                    line: op_span.line,
                                    col: op_span.col,
                                });
                            }
                            lhs_log = LogicalKind::Nullish;
                        }
                        LogicalOp::Or | LogicalOp::And => {
                            if lhs_log == LogicalKind::Nullish || rhs_log == LogicalKind::Nullish {
                                return Err(ParseError::InvalidNullishMix {
                                    line: op_span.line,
                                    col: op_span.col,
                                });
                            }
                            lhs_log = LogicalKind::OrAnd;
                        }
                    }
                    lhs = Expr::Logical {
                        op,
                        left: Box::new(lhs),
                        right: Box::new(rhs),
                    };
                }
            }
        }

        Ok((lhs, lhs_log))
    }

    fn parse_unary_expr(&mut self) -> Result<Expr, ParseError> {
        self.enter_depth()?;
        let res = (|| {
            if self.at_contextual("await") {
                self.advance();
                let arg = self.parse_unary_expr()?;
                return Ok(Expr::Await(Box::new(arg)));
            }
            match self.cur().kind {
                TokenKind::Bang => {
                    self.advance();
                    Ok(Expr::Unary {
                        op: UnaryOp::Not,
                        arg: Box::new(self.parse_unary_expr()?),
                    })
                }
                TokenKind::Tilde => {
                    self.advance();
                    Ok(Expr::Unary {
                        op: UnaryOp::BitNot,
                        arg: Box::new(self.parse_unary_expr()?),
                    })
                }
                TokenKind::Plus => {
                    self.advance();
                    Ok(Expr::Unary {
                        op: UnaryOp::Plus,
                        arg: Box::new(self.parse_unary_expr()?),
                    })
                }
                TokenKind::Minus => {
                    self.advance();
                    Ok(Expr::Unary {
                        op: UnaryOp::Neg,
                        arg: Box::new(self.parse_unary_expr()?),
                    })
                }
                TokenKind::KwTypeOf => {
                    self.advance();
                    Ok(Expr::Unary {
                        op: UnaryOp::TypeOf,
                        arg: Box::new(self.parse_unary_expr()?),
                    })
                }
                TokenKind::KwVoid => {
                    self.advance();
                    Ok(Expr::Unary {
                        op: UnaryOp::Void,
                        arg: Box::new(self.parse_unary_expr()?),
                    })
                }
                TokenKind::KwDelete => {
                    self.advance();
                    Ok(Expr::Unary {
                        op: UnaryOp::Delete,
                        arg: Box::new(self.parse_unary_expr()?),
                    })
                }
                TokenKind::PlusPlus => {
                    self.advance();
                    Ok(Expr::Update {
                        op: UpdateOp::Inc,
                        arg: Box::new(self.parse_unary_expr()?),
                        prefix: true,
                    })
                }
                TokenKind::MinusMinus => {
                    self.advance();
                    Ok(Expr::Update {
                        op: UpdateOp::Dec,
                        arg: Box::new(self.parse_unary_expr()?),
                        prefix: true,
                    })
                }
                _ => self.parse_postfix_expr(),
            }
        })();
        self.leave_depth();
        res
    }

    fn parse_postfix_expr(&mut self) -> Result<Expr, ParseError> {
        let expr = self.parse_lhs_expr()?;
        if !self.cur().had_newline_before {
            match self.cur().kind {
                TokenKind::PlusPlus => {
                    self.advance();
                    return Ok(Expr::Update {
                        op: UpdateOp::Inc,
                        arg: Box::new(expr),
                        prefix: false,
                    });
                }
                TokenKind::MinusMinus => {
                    self.advance();
                    return Ok(Expr::Update {
                        op: UpdateOp::Dec,
                        arg: Box::new(expr),
                        prefix: false,
                    });
                }
                _ => {}
            }
        }
        Ok(expr)
    }

    fn parse_lhs_expr(&mut self) -> Result<Expr, ParseError> {
        let mut expr = if self.at(&TokenKind::KwNew) {
            self.parse_new_expr()?
        } else {
            self.parse_primary_expr()?
        };

        loop {
            match &self.cur().kind {
                TokenKind::Dot => {
                    self.advance();
                    let property = self.parse_member_prop_after_dot()?;
                    expr = Expr::Member {
                        object: Box::new(expr),
                        property,
                        optional: false,
                    };
                }
                TokenKind::QuestionDot => {
                    self.advance();
                    if self.at(&TokenKind::LBracket) {
                        self.advance();
                        let index = self.parse_expr()?;
                        self.expect(&TokenKind::RBracket, "`]`")?;
                        expr = Expr::Member {
                            object: Box::new(expr),
                            property: MemberProp::Computed(Box::new(index)),
                            optional: true,
                        };
                    } else if self.at(&TokenKind::LParen) {
                        let args = self.parse_call_args()?;
                        expr = Expr::Call {
                            callee: Box::new(expr),
                            args,
                            optional: true,
                        };
                    } else {
                        let property = self.parse_member_prop_after_dot()?;
                        expr = Expr::Member {
                            object: Box::new(expr),
                            property,
                            optional: true,
                        };
                    }
                }
                TokenKind::LBracket => {
                    self.advance();
                    let index = self.parse_expr()?;
                    self.expect(&TokenKind::RBracket, "`]`")?;
                    expr = Expr::Member {
                        object: Box::new(expr),
                        property: MemberProp::Computed(Box::new(index)),
                        optional: false,
                    };
                }
                TokenKind::LParen => {
                    let args = self.parse_call_args()?;
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                        optional: false,
                    };
                }
                TokenKind::NoSubTemplate(_) | TokenKind::TemplateHead(_) => {
                    let parts = self.parse_template_parts()?;
                    expr = Expr::Template {
                        tag: Some(Box::new(expr)),
                        parts,
                    };
                }
                _ => break,
            }
        }

        Ok(expr)
    }

    fn parse_member_prop_after_dot(&mut self) -> Result<MemberProp, ParseError> {
        if let TokenKind::PrivateIdent(name) = &self.cur().kind {
            let n = name.clone();
            self.advance();
            Ok(MemberProp::Private(n))
        } else {
            let name = self.expect_property_name_str()?;
            Ok(MemberProp::Ident(name))
        }
    }

    fn parse_new_expr(&mut self) -> Result<Expr, ParseError> {
        self.enter_depth()?;
        let res = (|| {
            self.expect(&TokenKind::KwNew, "`new`")?;
            let mut callee = if self.at(&TokenKind::KwNew) {
                self.parse_new_expr()?
            } else {
                self.parse_primary_expr()?
            };
            loop {
                match self.cur().kind {
                    TokenKind::Dot => {
                        self.advance();
                        let property = self.parse_member_prop_after_dot()?;
                        callee = Expr::Member {
                            object: Box::new(callee),
                            property,
                            optional: false,
                        };
                    }
                    TokenKind::LBracket => {
                        self.advance();
                        let index = self.parse_expr()?;
                        self.expect(&TokenKind::RBracket, "`]`")?;
                        callee = Expr::Member {
                            object: Box::new(callee),
                            property: MemberProp::Computed(Box::new(index)),
                            optional: false,
                        };
                    }
                    _ => break,
                }
            }
            let args = if self.at(&TokenKind::LParen) {
                self.parse_call_args()?
            } else {
                Vec::new()
            };
            Ok(Expr::New {
                callee: Box::new(callee),
                args,
            })
        })();
        self.leave_depth();
        res
    }

    fn parse_call_args(&mut self) -> Result<Vec<CallArg>, ParseError> {
        self.expect(&TokenKind::LParen, "`(`")?;
        let mut args = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.at_eof() {
            if self.eat(&TokenKind::Ellipsis) {
                let expr = self.parse_assignment_expr(true)?;
                args.push(CallArg::Spread(expr));
            } else {
                let expr = self.parse_assignment_expr(true)?;
                args.push(CallArg::Expr(expr));
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "`)`")?;
        Ok(args)
    }

    fn parse_primary_expr(&mut self) -> Result<Expr, ParseError> {
        self.enter_depth()?;
        let res = self.parse_primary_expr_inner();
        self.leave_depth();
        res
    }

    fn parse_primary_expr_inner(&mut self) -> Result<Expr, ParseError> {
        match &self.cur().kind {
            TokenKind::KwNull => {
                self.advance();
                Ok(Expr::Null)
            }
            TokenKind::KwTrue => {
                self.advance();
                Ok(Expr::Bool(true))
            }
            TokenKind::KwFalse => {
                self.advance();
                Ok(Expr::Bool(false))
            }
            TokenKind::KwThis => {
                self.advance();
                Ok(Expr::This)
            }
            TokenKind::KwSuper => {
                self.advance();
                Ok(Expr::Super)
            }
            TokenKind::Number(n) => {
                let v = *n;
                self.advance();
                Ok(Expr::Number(v))
            }
            TokenKind::BigInt(b) => {
                let v = b.clone();
                self.advance();
                Ok(Expr::BigInt(v))
            }
            TokenKind::String(s) => {
                let v = s.clone();
                self.advance();
                Ok(Expr::String(v))
            }
            TokenKind::PrivateIdent(s) => {
                let v = s.clone();
                self.advance();
                Ok(Expr::PrivateIdent(v))
            }
            TokenKind::NoSubTemplate(_) | TokenKind::TemplateHead(_) => {
                let parts = self.parse_template_parts()?;
                Ok(Expr::Template { tag: None, parts })
            }
            TokenKind::LParen => {
                self.advance();
                let expr = self.parse_expr()?;
                self.expect(&TokenKind::RParen, "`)`")?;
                Ok(expr)
            }
            TokenKind::LBracket => self.parse_array_literal(),
            TokenKind::LBrace => self.parse_object_literal(),
            TokenKind::KwFunction => self.parse_func_expr(false),
            TokenKind::Ident(s)
                if s == "async"
                    && matches!(self.peek(1).kind, TokenKind::KwFunction)
                    && !self.peek(1).had_newline_before =>
            {
                self.advance(); // `async`
                self.parse_func_expr(true)
            }
            TokenKind::KwClass => {
                let c = self.parse_class(false)?;
                Ok(Expr::Class(c))
            }
            TokenKind::KwImport if matches!(self.peek(1).kind, TokenKind::LParen) => {
                self.advance(); // `import`
                self.advance(); // `(`
                let spec = self.parse_assignment_expr(true)?;
                let _ = self.eat(&TokenKind::Comma);
                self.expect(&TokenKind::RParen, "`)`")?;
                Ok(Expr::ImportCall(Box::new(spec)))
            }
            TokenKind::Ident(s) => {
                let v = s.clone();
                self.advance();
                Ok(Expr::Ident(v))
            }
            TokenKind::KwLet => {
                self.advance();
                Ok(Expr::Ident("let".to_string()))
            }
            other => {
                let sp = self.cur_span();
                Err(ParseError::UnexpectedToken {
                    line: sp.line,
                    col: sp.col,
                    found: format!("{:?}", other),
                    expected: "expression".to_string(),
                })
            }
        }
    }

    fn parse_template_parts(&mut self) -> Result<Vec<TemplatePart>, ParseError> {
        let mut parts = Vec::new();
        match &self.cur().kind {
            TokenKind::NoSubTemplate(s) => {
                let v = s.clone();
                self.advance();
                parts.push(TemplatePart::Cooked(v));
                Ok(parts)
            }
            TokenKind::TemplateHead(s) => {
                let v = s.clone();
                self.advance();
                parts.push(TemplatePart::Cooked(v));
                loop {
                    let expr = self.parse_expr()?;
                    parts.push(TemplatePart::Expr(expr));
                    match &self.cur().kind {
                        TokenKind::TemplateMiddle(m) => {
                            let mv = m.clone();
                            self.advance();
                            parts.push(TemplatePart::Cooked(mv));
                        }
                        TokenKind::TemplateTail(t) => {
                            let tv = t.clone();
                            self.advance();
                            parts.push(TemplatePart::Cooked(tv));
                            break;
                        }
                        other => {
                            let sp = self.cur_span();
                            return Err(ParseError::UnexpectedToken {
                                line: sp.line,
                                col: sp.col,
                                found: format!("{:?}", other),
                                expected: "template continuation or closing `` ` ``".to_string(),
                            });
                        }
                    }
                }
                Ok(parts)
            }
            other => {
                let sp = self.cur_span();
                Err(ParseError::UnexpectedToken {
                    line: sp.line,
                    col: sp.col,
                    found: format!("{:?}", other),
                    expected: "template literal".to_string(),
                })
            }
        }
    }

    fn parse_array_literal(&mut self) -> Result<Expr, ParseError> {
        self.expect(&TokenKind::LBracket, "`[`")?;
        let mut elements = Vec::new();
        while !self.at(&TokenKind::RBracket) && !self.at_eof() {
            if self.eat(&TokenKind::Comma) {
                elements.push(None);
                continue;
            }
            if self.eat(&TokenKind::Ellipsis) {
                let expr = self.parse_assignment_expr(true)?;
                elements.push(Some(ArrayElement::Spread(expr)));
            } else {
                let expr = self.parse_assignment_expr(true)?;
                elements.push(Some(ArrayElement::Expr(expr)));
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBracket, "`]`")?;
        Ok(Expr::Array(elements))
    }

    fn parse_object_literal(&mut self) -> Result<Expr, ParseError> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut props = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            if self.eat(&TokenKind::Ellipsis) {
                let expr = self.parse_assignment_expr(true)?;
                props.push(ObjectProp::Spread(expr));
            } else {
                let span = self.cur_span();
                let mut is_async = false;
                let mut is_generator = false;
                let mut method_kind = MethodKind::Method;

                if self.at_contextual("async")
                    && !self.peek(1).had_newline_before
                    && !matches!(
                        self.peek(1).kind,
                        TokenKind::Colon | TokenKind::Comma | TokenKind::RBrace | TokenKind::LParen
                    )
                {
                    self.advance();
                    is_async = true;
                }
                if self.eat(&TokenKind::Star) {
                    is_generator = true;
                } else if !is_async
                    && (self.at_contextual("get") || self.at_contextual("set"))
                    && !matches!(
                        self.peek(1).kind,
                        TokenKind::Colon | TokenKind::Comma | TokenKind::RBrace | TokenKind::LParen
                    )
                {
                    let kw = self.expect_ident()?;
                    method_kind = if kw == "get" {
                        MethodKind::Get
                    } else {
                        MethodKind::Set
                    };
                }

                let key = self.parse_property_key()?;
                if self.at(&TokenKind::LParen) {
                    let params = self.parse_param_list()?;
                    let body = self.parse_block_stmts()?;
                    props.push(ObjectProp::Method(MethodDef {
                        key,
                        kind: method_kind,
                        is_static: false,
                        is_async,
                        is_generator,
                        params,
                        body,
                        span,
                    }));
                } else if self.eat(&TokenKind::Colon) {
                    let value = self.parse_assignment_expr(true)?;
                    props.push(ObjectProp::KeyValue { key, value });
                } else if let PropertyKey::Ident(name) = key {
                    if self.eat(&TokenKind::Eq) {
                        // CoverInitializedName for object destructuring assignment `({ a = 1 } = x)`
                        let default = self.parse_assignment_expr(true)?;
                        props.push(ObjectProp::KeyValue {
                            key: PropertyKey::Ident(name.clone()),
                            value: Expr::Assign {
                                op: AssignOp::Assign,
                                left: AssignTarget::Expr(Box::new(Expr::Ident(name))),
                                right: Box::new(default),
                            },
                        });
                    } else {
                        props.push(ObjectProp::Shorthand(name));
                    }
                } else {
                    return Err(ParseError::InvalidSyntax {
                        line: span.line,
                        col: span.col,
                        message: "expected `:` or `(` in object literal property".to_string(),
                    });
                }
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(Expr::Object(props))
    }

    fn parse_func_expr(&mut self, is_async: bool) -> Result<Expr, ParseError> {
        self.expect(&TokenKind::KwFunction, "`function`")?;
        let is_generator = self.eat(&TokenKind::Star);
        let name = if matches!(self.cur().kind, TokenKind::Ident(_)) {
            Some(self.expect_ident()?)
        } else {
            None
        };
        let params = self.parse_param_list()?;
        let body = self.parse_block_stmts()?;
        Ok(Expr::Function {
            name,
            params,
            body,
            is_async,
            is_generator,
        })
    }
}

#[derive(Clone, Copy)]
enum InfixOp {
    Binary(BinaryOp),
    Logical(LogicalOp),
}

fn infix_bp(kind: &TokenKind, allow_in: bool) -> Option<(u8, u8, InfixOp)> {
    match kind {
        TokenKind::Nullish => Some((4, 5, InfixOp::Logical(LogicalOp::Nullish))),
        TokenKind::PipePipe => Some((4, 5, InfixOp::Logical(LogicalOp::Or))),
        TokenKind::AmpAmp => Some((6, 7, InfixOp::Logical(LogicalOp::And))),
        TokenKind::Pipe => Some((8, 9, InfixOp::Binary(BinaryOp::BitOr))),
        TokenKind::Caret => Some((10, 11, InfixOp::Binary(BinaryOp::BitXor))),
        TokenKind::Amp => Some((12, 13, InfixOp::Binary(BinaryOp::BitAnd))),
        TokenKind::EqEq => Some((14, 15, InfixOp::Binary(BinaryOp::Eq))),
        TokenKind::BangEq => Some((14, 15, InfixOp::Binary(BinaryOp::Neq))),
        TokenKind::EqEqEq => Some((14, 15, InfixOp::Binary(BinaryOp::StrictEq))),
        TokenKind::BangEqEq => Some((14, 15, InfixOp::Binary(BinaryOp::StrictNeq))),
        TokenKind::Lt => Some((16, 17, InfixOp::Binary(BinaryOp::Lt))),
        TokenKind::LtEq => Some((16, 17, InfixOp::Binary(BinaryOp::Lte))),
        TokenKind::Gt => Some((16, 17, InfixOp::Binary(BinaryOp::Gt))),
        TokenKind::GtEq => Some((16, 17, InfixOp::Binary(BinaryOp::Gte))),
        TokenKind::KwInstanceOf => Some((16, 17, InfixOp::Binary(BinaryOp::InstanceOf))),
        TokenKind::KwIn if allow_in => Some((16, 17, InfixOp::Binary(BinaryOp::In))),
        TokenKind::Shl => Some((18, 19, InfixOp::Binary(BinaryOp::Shl))),
        TokenKind::Shr => Some((18, 19, InfixOp::Binary(BinaryOp::Shr))),
        TokenKind::UShr => Some((18, 19, InfixOp::Binary(BinaryOp::UShr))),
        TokenKind::Plus => Some((20, 21, InfixOp::Binary(BinaryOp::Add))),
        TokenKind::Minus => Some((20, 21, InfixOp::Binary(BinaryOp::Sub))),
        TokenKind::Star => Some((22, 23, InfixOp::Binary(BinaryOp::Mul))),
        TokenKind::Slash => Some((22, 23, InfixOp::Binary(BinaryOp::Div))),
        TokenKind::Percent => Some((22, 23, InfixOp::Binary(BinaryOp::Mod))),
        // Right-associative exponentiation
        TokenKind::StarStar => Some((25, 24, InfixOp::Binary(BinaryOp::Exp))),
        _ => None,
    }
}

fn token_to_assign_op(kind: &TokenKind) -> Option<AssignOp> {
    match kind {
        TokenKind::Eq => Some(AssignOp::Assign),
        TokenKind::PlusAssign => Some(AssignOp::AddAssign),
        TokenKind::MinusAssign => Some(AssignOp::SubAssign),
        TokenKind::StarAssign => Some(AssignOp::MulAssign),
        TokenKind::SlashAssign => Some(AssignOp::DivAssign),
        TokenKind::PercentAssign => Some(AssignOp::ModAssign),
        TokenKind::StarStarAssign => Some(AssignOp::ExpAssign),
        TokenKind::AmpAssign => Some(AssignOp::BitAndAssign),
        TokenKind::PipeAssign => Some(AssignOp::BitOrAssign),
        TokenKind::CaretAssign => Some(AssignOp::BitXorAssign),
        TokenKind::ShlAssign => Some(AssignOp::ShlAssign),
        TokenKind::ShrAssign => Some(AssignOp::ShrAssign),
        TokenKind::UShrAssign => Some(AssignOp::UShrAssign),
        TokenKind::AmpAmpAssign => Some(AssignOp::AndAssign),
        TokenKind::PipePipeAssign => Some(AssignOp::OrAssign),
        TokenKind::NullishAssign => Some(AssignOp::NullishAssign),
        _ => None,
    }
}

fn expr_to_pattern(expr: Expr, span: Span) -> Result<Pattern, ParseError> {
    match expr {
        Expr::Ident(name) => Ok(Pattern::Ident(name)),
        Expr::Member { .. } => Ok(Pattern::Member(Box::new(expr))),
        Expr::Assign {
            op: AssignOp::Assign,
            left,
            right,
        } => {
            let pat = match left {
                AssignTarget::Pattern(p) => p,
                AssignTarget::Expr(e) => expr_to_pattern(*e, span)?,
            };
            Ok(Pattern::Assign {
                left: Box::new(pat),
                right,
            })
        }
        Expr::Array(elems) => {
            let mut out = Vec::new();
            let mut rest = None;
            let len = elems.len();
            for (idx, item) in elems.into_iter().enumerate() {
                match item {
                    None => out.push(None),
                    Some(ArrayElement::Expr(e)) => out.push(Some(expr_to_pattern(e, span)?)),
                    Some(ArrayElement::Spread(e)) => {
                        if idx + 1 != len {
                            return Err(ParseError::InvalidSyntax {
                                line: span.line,
                                col: span.col,
                                message: "rest element must be last in array destructuring"
                                    .to_string(),
                            });
                        }
                        rest = Some(Box::new(expr_to_pattern(e, span)?));
                    }
                }
            }
            Ok(Pattern::Array {
                elements: out,
                rest,
            })
        }
        Expr::Object(props) => {
            let mut out = Vec::new();
            let mut rest = None;
            let len = props.len();
            for (idx, prop) in props.into_iter().enumerate() {
                match prop {
                    ObjectProp::Shorthand(name) => out.push(ObjectPatProp {
                        key: PropertyKey::Ident(name.clone()),
                        value: Pattern::Ident(name),
                        shorthand: true,
                    }),
                    ObjectProp::KeyValue { key, value } => out.push(ObjectPatProp {
                        key,
                        value: expr_to_pattern(value, span)?,
                        shorthand: false,
                    }),
                    ObjectProp::Spread(e) => {
                        if idx + 1 != len {
                            return Err(ParseError::InvalidSyntax {
                                line: span.line,
                                col: span.col,
                                message: "rest property must be last in object destructuring"
                                    .to_string(),
                            });
                        }
                        rest = Some(Box::new(expr_to_pattern(e, span)?));
                    }
                    ObjectProp::Method(_) => {
                        return Err(ParseError::InvalidSyntax {
                            line: span.line,
                            col: span.col,
                            message: "method not allowed in destructuring target".to_string(),
                        });
                    }
                }
            }
            Ok(Pattern::Object { props: out, rest })
        }
        _ => Err(ParseError::InvalidSyntax {
            line: span.line,
            col: span.col,
            message: "invalid assignment / destructuring target".to_string(),
        }),
    }
}

fn has_use_strict_directive(stmts: &[Stmt]) -> bool {
    for stmt in stmts {
        match stmt {
            Stmt::Expr(Expr::String(s)) => {
                if s == "use strict" {
                    return true;
                }
            }
            _ => break,
        }
    }
    false
}

// ===========================================================================
// Static Scope, Hoisting, TDZ & Closure Capture Analyzer
// ===========================================================================

/// Identifier for a lexical scope in [`ScopeTree`].
pub type ScopeId = usize;

/// Kind of lexical scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeKind {
    Global,
    Module,
    Function,
    Block,
    Class,
    Catch,
    StaticBlock,
}

/// Kind of binding declared in a scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingKind {
    Var,
    Let,
    Const,
    Function,
    Class,
    Param,
    CatchParam,
    Import,
}

impl BindingKind {
    /// Returns `true` if the binding is block-scoped with TDZ semantics.
    pub fn is_lexical(self) -> bool {
        matches!(
            self,
            BindingKind::Let | BindingKind::Const | BindingKind::Class | BindingKind::Import
        )
    }

    /// Returns `true` if reassignment is forbidden (`const` or ES module `import`).
    pub fn is_immutable(self) -> bool {
        matches!(self, BindingKind::Const | BindingKind::Import)
    }
}

/// Metadata for a single declared binding inside a [`Scope`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingInfo {
    pub name: String,
    pub kind: BindingKind,
    /// `true` once the binding's initializer / declaration has been reached in control flow.
    pub initialized: bool,
    /// `true` if captured by a nested closure.
    pub captured: bool,
}

/// Closure upvalue capture record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedVar {
    pub name: String,
    pub from_scope: ScopeId,
    pub to_scope: ScopeId,
    pub is_mutable: bool,
}

/// Static semantic / scoping error detected by [`ScopeAnalyzer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScopeError {
    DuplicateDeclaration { scope: ScopeId, name: String },
    TdzViolation { scope: ScopeId, name: String },
    ConstReassignment { scope: ScopeId, name: String },
    ConstMissingInitializer { scope: ScopeId, name: String },
    DuplicateParameter { scope: ScopeId, name: String },
    StrictReservedName { scope: ScopeId, name: String },
    StrictDeleteIdent { scope: ScopeId, name: String },
}

/// A single lexical scope node in [`ScopeTree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub id: ScopeId,
    pub parent: Option<ScopeId>,
    pub kind: ScopeKind,
    pub strict: bool,
    pub bindings: BTreeMap<String, BindingInfo>,
    pub hoisted_vars: Vec<String>,
    pub captures: Vec<CapturedVar>,
    pub children: Vec<ScopeId>,
}

/// Full lexical scope tree and static diagnostics produced by [`ScopeAnalyzer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeTree {
    pub scopes: Vec<Scope>,
    pub errors: Vec<ScopeError>,
}

impl ScopeTree {
    /// Returns the root (global or module) scope.
    pub fn root(&self) -> &Scope {
        &self.scopes[0]
    }

    /// Returns all captured upvalues across all scopes.
    pub fn all_captures(&self) -> Vec<&CapturedVar> {
        self.scopes
            .iter()
            .flat_map(|s| s.captures.iter())
            .collect()
    }
}

/// Static scope, hoisting, TDZ, closure-capture, and strict-mode analyzer.
pub struct ScopeAnalyzer {
    scopes: Vec<Scope>,
    errors: Vec<ScopeError>,
}

impl ScopeAnalyzer {
    /// Analyzes a parsed [`Program`] and returns its [`ScopeTree`] and diagnostics.
    pub fn analyze(program: &Program) -> ScopeTree {
        let root_kind = match program.source_type {
            SourceType::Script => ScopeKind::Global,
            SourceType::Module => ScopeKind::Module,
        };
        let mut analyzer = Self {
            scopes: vec![Scope {
                id: 0,
                parent: None,
                kind: root_kind,
                strict: program.strict,
                bindings: BTreeMap::new(),
                hoisted_vars: Vec::new(),
                captures: Vec::new(),
                children: Vec::new(),
            }],
            errors: Vec::new(),
        };
        analyzer.analyze_stmt_list(0, &program.body, true);
        ScopeTree {
            scopes: analyzer.scopes,
            errors: analyzer.errors,
        }
    }

    fn push_scope(&mut self, parent: ScopeId, kind: ScopeKind, strict_override: bool) -> ScopeId {
        let id = self.scopes.len();
        let strict = strict_override || self.scopes[parent].strict;
        self.scopes.push(Scope {
            id,
            parent: Some(parent),
            kind,
            strict,
            bindings: BTreeMap::new(),
            hoisted_vars: Vec::new(),
            captures: Vec::new(),
            children: Vec::new(),
        });
        self.scopes[parent].children.push(id);
        id
    }

    fn nearest_var_scope(&self, mut scope: ScopeId) -> ScopeId {
        loop {
            match self.scopes[scope].kind {
                ScopeKind::Global
                | ScopeKind::Module
                | ScopeKind::Function
                | ScopeKind::StaticBlock => return scope,
                _ => match self.scopes[scope].parent {
                    Some(p) => scope = p,
                    None => return scope,
                },
            }
        }
    }

    fn nearest_function_scope(&self, mut scope: ScopeId) -> Option<ScopeId> {
        loop {
            if self.scopes[scope].kind == ScopeKind::Function {
                return Some(scope);
            }
            scope = self.scopes[scope].parent?;
        }
    }

    fn is_strict(&self, scope: ScopeId) -> bool {
        self.scopes[scope].strict
    }

    fn check_strict_binding_name(&mut self, scope: ScopeId, name: &str) {
        if self.is_strict(scope) && is_strict_forbidden_binding(name) {
            self.errors.push(ScopeError::StrictReservedName {
                scope,
                name: name.to_string(),
            });
        }
    }

    fn declare_binding(&mut self, scope: ScopeId, name: &str, kind: BindingKind, initialized: bool) {
        self.check_strict_binding_name(scope, name);

        if kind == BindingKind::Var {
            let var_scope = self.nearest_var_scope(scope);
            // Check for lexical conflict along the chain from `scope` up to `var_scope`
            let mut cur = scope;
            loop {
                if let Some(existing) = self.scopes[cur].bindings.get(name) {
                    if existing.kind.is_lexical() {
                        self.errors.push(ScopeError::DuplicateDeclaration {
                            scope: cur,
                            name: name.to_string(),
                        });
                        return;
                    }
                }
                if cur == var_scope {
                    break;
                }
                match self.scopes[cur].parent {
                    Some(p) => cur = p,
                    None => break,
                }
            }
            let target = &mut self.scopes[var_scope];
            if !target.hoisted_vars.iter().any(|v| v == name) {
                target.hoisted_vars.push(name.to_string());
            }
            target.bindings.entry(name.to_string()).or_insert(BindingInfo {
                name: name.to_string(),
                kind: BindingKind::Var,
                initialized: true,
                captured: false,
            });
            return;
        }

        // Lexical / function / param / catch / import binding
        if let Some(existing) = self.scopes[scope].bindings.get(name) {
            let conflict = kind.is_lexical()
                || existing.kind.is_lexical()
                || (kind == BindingKind::Function && existing.kind == BindingKind::Function && self.is_strict(scope));
            if conflict {
                self.errors.push(ScopeError::DuplicateDeclaration {
                    scope,
                    name: name.to_string(),
                });
                return;
            }
        }
        self.scopes[scope].bindings.insert(
            name.to_string(),
            BindingInfo {
                name: name.to_string(),
                kind,
                initialized,
                captured: false,
            },
        );
    }

    fn mark_initialized(&mut self, scope: ScopeId, name: &str) {
        if let Some(b) = self.scopes[scope].bindings.get_mut(name) {
            b.initialized = true;
        }
    }

    fn collect_pattern_names(pat: &Pattern, out: &mut Vec<String>) {
        match pat {
            Pattern::Ident(n) => out.push(n.clone()),
            Pattern::Assign { left, .. } => Self::collect_pattern_names(left, out),
            Pattern::Array { elements, rest } => {
                for el in elements.iter().flatten() {
                    Self::collect_pattern_names(el, out);
                }
                if let Some(r) = rest {
                    Self::collect_pattern_names(r, out);
                }
            }
            Pattern::Object { props, rest } => {
                for p in props {
                    Self::collect_pattern_names(&p.value, out);
                }
                if let Some(r) = rest {
                    Self::collect_pattern_names(r, out);
                }
            }
            Pattern::Member(_) => {}
        }
    }

    /// Pass 1 (hoisting & TDZ pre-registration) + Pass 2 (ordered traversal) on a statement list.
    fn analyze_stmt_list(&mut self, scope: ScopeId, stmts: &[Stmt], defer_func_bodies: bool) {
        // Pre-pass: register hoisted `var`, `function`, `import`, and uninitialized TDZ lexical bindings
        for stmt in stmts {
            self.predeclare_stmt(scope, stmt);
        }

        // Main pass: walk statements in execution order
        for stmt in stmts {
            self.visit_stmt(scope, stmt, defer_func_bodies);
        }
    }

    fn predeclare_stmt(&mut self, scope: ScopeId, stmt: &Stmt) {
        match stmt {
            Stmt::VarDecl { kind, decls, .. } => {
                let mut names = Vec::new();
                for d in decls {
                    Self::collect_pattern_names(&d.id, &mut names);
                }
                match kind {
                    VarKind::Var => {
                        for n in names {
                            self.declare_binding(scope, &n, BindingKind::Var, true);
                        }
                    }
                    VarKind::Let => {
                        for n in names {
                            self.declare_binding(scope, &n, BindingKind::Let, false);
                        }
                    }
                    VarKind::Const => {
                        for n in names {
                            self.declare_binding(scope, &n, BindingKind::Const, false);
                        }
                    }
                }
            }
            Stmt::FuncDecl(f) => {
                self.declare_binding(scope, &f.name, BindingKind::Function, true);
            }
            Stmt::ClassDecl(c) => {
                if let Some(name) = &c.name {
                    self.declare_binding(scope, name, BindingKind::Class, false);
                }
            }
            Stmt::Import(imp) => {
                for spec in &imp.specifiers {
                    let local = match spec {
                        ImportSpecifier::Default(n)
                        | ImportSpecifier::Namespace(n)
                        | ImportSpecifier::Named { local: n, .. } => n,
                    };
                    self.declare_binding(scope, local, BindingKind::Import, true);
                }
            }
            Stmt::Export(ExportDecl::Decl(inner)) => {
                self.predeclare_stmt(scope, inner);
            }
            Stmt::Export(ExportDecl::DefaultFunc(f)) => {
                if f.name != "default" {
                    self.declare_binding(scope, &f.name, BindingKind::Function, true);
                }
            }
            Stmt::Export(ExportDecl::DefaultClass(c)) => {
                if let Some(name) = &c.name {
                    self.declare_binding(scope, name, BindingKind::Class, false);
                }
            }
            // Hoist nested `var` declarations from blocks / control flow
            Stmt::Block(inner) => {
                for s in inner {
                    self.hoist_vars_only(scope, s);
                }
            }
            Stmt::If {
                consequent,
                alternate,
                ..
            } => {
                self.hoist_vars_only(scope, consequent);
                if let Some(alt) = alternate {
                    self.hoist_vars_only(scope, alt);
                }
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::Labeled { body, .. } => {
                self.hoist_vars_only(scope, body);
            }
            Stmt::For { init, body, .. } => {
                if let Some(ForInit::VarDecl {
                    kind: VarKind::Var,
                    decls,
                }) = init
                {
                    let mut names = Vec::new();
                    for d in decls {
                        Self::collect_pattern_names(&d.id, &mut names);
                    }
                    for n in names {
                        self.declare_binding(scope, &n, BindingKind::Var, true);
                    }
                }
                self.hoist_vars_only(scope, body);
            }
            Stmt::ForIn { left, body, .. } | Stmt::ForOf { left, body, .. } => {
                if let ForEachLeft::VarDecl {
                    kind: VarKind::Var,
                    id,
                } = left
                {
                    let mut names = Vec::new();
                    Self::collect_pattern_names(id, &mut names);
                    for n in names {
                        self.declare_binding(scope, &n, BindingKind::Var, true);
                    }
                }
                self.hoist_vars_only(scope, body);
            }
            Stmt::Try {
                block,
                handler,
                finalizer,
            } => {
                for s in block {
                    self.hoist_vars_only(scope, s);
                }
                if let Some(h) = handler {
                    for s in &h.body {
                        self.hoist_vars_only(scope, s);
                    }
                }
                if let Some(fin) = finalizer {
                    for s in fin {
                        self.hoist_vars_only(scope, s);
                    }
                }
            }
            Stmt::Switch { cases, .. } => {
                for c in cases {
                    for s in &c.consequent {
                        self.hoist_vars_only(scope, s);
                    }
                }
            }
            _ => {}
        }
    }

    fn hoist_vars_only(&mut self, scope: ScopeId, stmt: &Stmt) {
        match stmt {
            Stmt::VarDecl {
                kind: VarKind::Var,
                decls,
                ..
            } => {
                let mut names = Vec::new();
                for d in decls {
                    Self::collect_pattern_names(&d.id, &mut names);
                }
                for n in names {
                    self.declare_binding(scope, &n, BindingKind::Var, true);
                }
            }
            Stmt::Block(stmts) => {
                for s in stmts {
                    self.hoist_vars_only(scope, s);
                }
            }
            Stmt::If {
                consequent,
                alternate,
                ..
            } => {
                self.hoist_vars_only(scope, consequent);
                if let Some(alt) = alternate {
                    self.hoist_vars_only(scope, alt);
                }
            }
            Stmt::While { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::For { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ForOf { body, .. }
            | Stmt::Labeled { body, .. } => {
                self.hoist_vars_only(scope, body);
            }
            Stmt::Try {
                block,
                handler,
                finalizer,
            } => {
                for s in block {
                    self.hoist_vars_only(scope, s);
                }
                if let Some(h) = handler {
                    for s in &h.body {
                        self.hoist_vars_only(scope, s);
                    }
                }
                if let Some(fin) = finalizer {
                    for s in fin {
                        self.hoist_vars_only(scope, s);
                    }
                }
            }
            Stmt::Switch { cases, .. } => {
                for c in cases {
                    for s in &c.consequent {
                        self.hoist_vars_only(scope, s);
                    }
                }
            }
            _ => {}
        }
    }

    fn visit_stmt(&mut self, scope: ScopeId, stmt: &Stmt, _defer: bool) {
        match stmt {
            Stmt::Empty | Stmt::Debugger | Stmt::Import(_) => {}
            Stmt::Block(stmts) => {
                let block_scope = self.push_scope(scope, ScopeKind::Block, false);
                self.analyze_stmt_list(block_scope, stmts, true);
            }
            Stmt::Expr(expr) => self.visit_expr(scope, expr),
            Stmt::VarDecl { kind, decls, .. } => {
                for d in decls {
                    if *kind == VarKind::Const && d.init.is_none() {
                        let mut names = Vec::new();
                        Self::collect_pattern_names(&d.id, &mut names);
                        for n in names {
                            self.errors.push(ScopeError::ConstMissingInitializer {
                                scope,
                                name: n,
                            });
                        }
                    }
                    // Visit default expressions inside pattern & initializer BEFORE marking initialized (TDZ!)
                    self.visit_pattern_defaults(scope, &d.id);
                    if let Some(init) = &d.init {
                        self.visit_expr(scope, init);
                    }
                    if *kind != VarKind::Var {
                        let mut names = Vec::new();
                        Self::collect_pattern_names(&d.id, &mut names);
                        for n in names {
                            self.mark_initialized(scope, &n);
                        }
                    }
                }
            }
            Stmt::If {
                test,
                consequent,
                alternate,
            } => {
                self.visit_expr(scope, test);
                self.visit_stmt(scope, consequent, true);
                if let Some(alt) = alternate {
                    self.visit_stmt(scope, alt, true);
                }
            }
            Stmt::While { test, body } => {
                self.visit_expr(scope, test);
                self.visit_stmt(scope, body, true);
            }
            Stmt::DoWhile { body, test } => {
                self.visit_stmt(scope, body, true);
                self.visit_expr(scope, test);
            }
            Stmt::For {
                init,
                test,
                update,
                body,
            } => {
                let for_scope = self.push_scope(scope, ScopeKind::Block, false);
                if let Some(init) = init {
                    match init {
                        ForInit::VarDecl { kind, decls } => {
                            let s = Stmt::VarDecl {
                                kind: *kind,
                                decls: decls.clone(),
                                span: Span::default(),
                            };
                            self.predeclare_stmt(for_scope, &s);
                            self.visit_stmt(for_scope, &s, true);
                        }
                        ForInit::Expr(e) => self.visit_expr(for_scope, e),
                    }
                }
                if let Some(t) = test {
                    self.visit_expr(for_scope, t);
                }
                if let Some(u) = update {
                    self.visit_expr(for_scope, u);
                }
                self.visit_stmt(for_scope, body, true);
            }
            Stmt::ForIn { left, right, body } | Stmt::ForOf { left, right, body, .. } => {
                let loop_scope = self.push_scope(scope, ScopeKind::Block, false);
                self.visit_expr(scope, right);
                match left {
                    ForEachLeft::VarDecl { kind, id } => {
                        let mut names = Vec::new();
                        Self::collect_pattern_names(id, &mut names);
                        let bk = match kind {
                            VarKind::Var => BindingKind::Var,
                            VarKind::Let => BindingKind::Let,
                            VarKind::Const => BindingKind::Const,
                        };
                        for n in names {
                            self.declare_binding(loop_scope, &n, bk, true);
                        }
                    }
                    ForEachLeft::Pattern(p) => self.visit_pattern_assign(loop_scope, p),
                }
                self.visit_stmt(loop_scope, body, true);
            }
            Stmt::Switch {
                discriminant,
                cases,
            } => {
                self.visit_expr(scope, discriminant);
                let sw_scope = self.push_scope(scope, ScopeKind::Block, false);
                for c in cases {
                    for s in &c.consequent {
                        self.predeclare_stmt(sw_scope, s);
                    }
                }
                for c in cases {
                    if let Some(t) = &c.test {
                        self.visit_expr(sw_scope, t);
                    }
                    for s in &c.consequent {
                        self.visit_stmt(sw_scope, s, true);
                    }
                }
            }
            Stmt::Return(Some(e)) | Stmt::Throw(e) => self.visit_expr(scope, e),
            Stmt::Return(None) | Stmt::Break(_) | Stmt::Continue(_) => {}
            Stmt::Try {
                block,
                handler,
                finalizer,
            } => {
                let try_scope = self.push_scope(scope, ScopeKind::Block, false);
                self.analyze_stmt_list(try_scope, block, true);
                if let Some(h) = handler {
                    let catch_scope = self.push_scope(scope, ScopeKind::Catch, false);
                    if let Some(p) = &h.param {
                        let mut names = Vec::new();
                        Self::collect_pattern_names(p, &mut names);
                        for n in names {
                            self.declare_binding(catch_scope, &n, BindingKind::CatchParam, true);
                        }
                    }
                    self.analyze_stmt_list(catch_scope, &h.body, true);
                }
                if let Some(fin) = finalizer {
                    let fin_scope = self.push_scope(scope, ScopeKind::Block, false);
                    self.analyze_stmt_list(fin_scope, fin, true);
                }
            }
            Stmt::FuncDecl(f) => {
                self.analyze_function(scope, None, &f.params, &f.body);
            }
            Stmt::ClassDecl(c) => {
                self.analyze_class(scope, c);
                if let Some(name) = &c.name {
                    self.mark_initialized(scope, name);
                }
            }
            Stmt::Export(exp) => match exp {
                ExportDecl::DefaultExpr(e) => self.visit_expr(scope, e),
                ExportDecl::DefaultFunc(f) => self.analyze_function(scope, None, &f.params, &f.body),
                ExportDecl::DefaultClass(c) => {
                    self.analyze_class(scope, c);
                    if let Some(name) = &c.name {
                        self.mark_initialized(scope, name);
                    }
                }
                ExportDecl::Decl(inner) => self.visit_stmt(scope, inner, true),
                ExportDecl::Named { specifiers, source } => {
                    if source.is_none() {
                        for sp in specifiers {
                            self.resolve_reference(scope, &sp.local, false);
                        }
                    }
                }
                ExportDecl::All { .. } => {}
            },
            Stmt::Labeled { body, .. } => self.visit_stmt(scope, body, true),
        }
    }

    fn analyze_function(
        &mut self,
        parent: ScopeId,
        expr_name: Option<&str>,
        params: &[Param],
        body: &[Stmt],
    ) {
        let strict = self.is_strict(parent) || has_use_strict_directive(body);
        let fn_scope = self.push_scope(parent, ScopeKind::Function, strict);

        if let Some(name) = expr_name {
            self.declare_binding(fn_scope, name, BindingKind::Function, true);
        }

        let has_non_simple_params = params
            .iter()
            .any(|p| p.is_rest || p.default.is_some() || !matches!(p.pattern, Pattern::Ident(_)));

        let mut seen_params = BTreeSet::new();
        for p in params {
            self.visit_pattern_defaults(fn_scope, &p.pattern);
            if let Some(def) = &p.default {
                self.visit_expr(fn_scope, def);
            }
            let mut names = Vec::new();
            Self::collect_pattern_names(&p.pattern, &mut names);
            for n in names {
                if (strict || has_non_simple_params) && !seen_params.insert(n.clone()) {
                    self.errors.push(ScopeError::DuplicateParameter {
                        scope: fn_scope,
                        name: n.clone(),
                    });
                }
                self.declare_binding(fn_scope, &n, BindingKind::Param, true);
            }
        }

        self.analyze_stmt_list(fn_scope, body, true);
    }

    fn analyze_class(&mut self, parent: ScopeId, class: &ClassDecl) {
        // Class bodies are always strict mode in ES6+
        let class_scope = self.push_scope(parent, ScopeKind::Class, true);
        if let Some(name) = &class.name {
            self.declare_binding(class_scope, name, BindingKind::Class, true);
        }
        if let Some(sup) = &class.super_class {
            self.visit_expr(parent, sup);
        }
        for member in &class.members {
            match member {
                ClassMember::Method(m) => {
                    if let PropertyKey::Computed(e) = &m.key {
                        self.visit_expr(class_scope, e);
                    }
                    self.analyze_function(class_scope, None, &m.params, &m.body);
                }
                ClassMember::Field(f) => {
                    if let PropertyKey::Computed(e) = &f.key {
                        self.visit_expr(class_scope, e);
                    }
                    if let Some(init) = &f.init {
                        self.visit_expr(class_scope, init);
                    }
                }
                ClassMember::StaticBlock(stmts) => {
                    let sb_scope = self.push_scope(class_scope, ScopeKind::StaticBlock, true);
                    self.analyze_stmt_list(sb_scope, stmts, true);
                }
            }
        }
    }

    fn visit_pattern_defaults(&mut self, scope: ScopeId, pat: &Pattern) {
        match pat {
            Pattern::Assign { left, right } => {
                self.visit_pattern_defaults(scope, left);
                self.visit_expr(scope, right);
            }
            Pattern::Array { elements, rest } => {
                for el in elements.iter().flatten() {
                    self.visit_pattern_defaults(scope, el);
                }
                if let Some(r) = rest {
                    self.visit_pattern_defaults(scope, r);
                }
            }
            Pattern::Object { props, rest } => {
                for p in props {
                    if let PropertyKey::Computed(e) = &p.key {
                        self.visit_expr(scope, e);
                    }
                    self.visit_pattern_defaults(scope, &p.value);
                }
                if let Some(r) = rest {
                    self.visit_pattern_defaults(scope, r);
                }
            }
            Pattern::Ident(_) | Pattern::Member(_) => {}
        }
    }

    fn visit_pattern_assign(&mut self, scope: ScopeId, pat: &Pattern) {
        match pat {
            Pattern::Ident(n) => self.resolve_reference(scope, n, true),
            Pattern::Member(e) => self.visit_expr(scope, e),
            Pattern::Assign { left, right } => {
                self.visit_pattern_assign(scope, left);
                self.visit_expr(scope, right);
            }
            Pattern::Array { elements, rest } => {
                for el in elements.iter().flatten() {
                    self.visit_pattern_assign(scope, el);
                }
                if let Some(r) = rest {
                    self.visit_pattern_assign(scope, r);
                }
            }
            Pattern::Object { props, rest } => {
                for p in props {
                    if let PropertyKey::Computed(e) = &p.key {
                        self.visit_expr(scope, e);
                    }
                    self.visit_pattern_assign(scope, &p.value);
                }
                if let Some(r) = rest {
                    self.visit_pattern_assign(scope, r);
                }
            }
        }
    }

    fn visit_expr(&mut self, scope: ScopeId, expr: &Expr) {
        match expr {
            Expr::Null
            | Expr::Bool(_)
            | Expr::Number(_)
            | Expr::BigInt(_)
            | Expr::String(_)
            | Expr::PrivateIdent(_)
            | Expr::This
            | Expr::Super => {}
            Expr::Ident(name) => self.resolve_reference(scope, name, false),
            Expr::Template { tag, parts } => {
                if let Some(t) = tag {
                    self.visit_expr(scope, t);
                }
                for p in parts {
                    if let TemplatePart::Expr(e) = p {
                        self.visit_expr(scope, e);
                    }
                }
            }
            Expr::Array(elems) => {
                for el in elems.iter().flatten() {
                    match el {
                        ArrayElement::Expr(e) | ArrayElement::Spread(e) => {
                            self.visit_expr(scope, e)
                        }
                    }
                }
            }
            Expr::Object(props) => {
                for p in props {
                    match p {
                        ObjectProp::KeyValue { key, value } => {
                            if let PropertyKey::Computed(e) = key {
                                self.visit_expr(scope, e);
                            }
                            self.visit_expr(scope, value);
                        }
                        ObjectProp::Shorthand(name) => self.resolve_reference(scope, name, false),
                        ObjectProp::Method(m) => {
                            if let PropertyKey::Computed(e) = &m.key {
                                self.visit_expr(scope, e);
                            }
                            self.analyze_function(scope, None, &m.params, &m.body);
                        }
                        ObjectProp::Spread(e) => self.visit_expr(scope, e),
                    }
                }
            }
            Expr::Function {
                name, params, body, ..
            } => {
                self.analyze_function(scope, name.as_deref(), params, body);
            }
            Expr::Arrow { params, body, .. } => {
                let stmts = match body {
                    ArrowBody::Block(s) => s.clone(),
                    ArrowBody::Expr(e) => vec![Stmt::Return(Some((**e).clone()))],
                };
                self.analyze_function(scope, None, params, &stmts);
            }
            Expr::Class(c) => self.analyze_class(scope, c),
            Expr::Unary { op, arg } => {
                if *op == UnaryOp::Delete && self.is_strict(scope) {
                    if let Expr::Ident(name) = arg.as_ref() {
                        self.errors.push(ScopeError::StrictDeleteIdent {
                            scope,
                            name: name.clone(),
                        });
                    }
                }
                self.visit_expr(scope, arg);
            }
            Expr::Update { arg, .. } => {
                if let Expr::Ident(name) = arg.as_ref() {
                    self.resolve_reference(scope, name, true);
                } else {
                    self.visit_expr(scope, arg);
                }
            }
            Expr::Binary { left, right, .. } | Expr::Logical { left, right, .. } => {
                self.visit_expr(scope, left);
                self.visit_expr(scope, right);
            }
            Expr::Assign { left, right, .. } => {
                match left {
                    AssignTarget::Expr(e) => {
                        if let Expr::Ident(name) = e.as_ref() {
                            self.resolve_reference(scope, name, true);
                        } else {
                            self.visit_expr(scope, e);
                        }
                    }
                    AssignTarget::Pattern(p) => self.visit_pattern_assign(scope, p),
                }
                self.visit_expr(scope, right);
            }
            Expr::Conditional {
                test,
                consequent,
                alternate,
            } => {
                self.visit_expr(scope, test);
                self.visit_expr(scope, consequent);
                self.visit_expr(scope, alternate);
            }
            Expr::Sequence(items) => {
                for e in items {
                    self.visit_expr(scope, e);
                }
            }
            Expr::Member {
                object, property, ..
            } => {
                self.visit_expr(scope, object);
                if let MemberProp::Computed(e) = property {
                    self.visit_expr(scope, e);
                }
            }
            Expr::Call { callee, args, .. } | Expr::New { callee, args } => {
                self.visit_expr(scope, callee);
                for a in args {
                    match a {
                        CallArg::Expr(e) | CallArg::Spread(e) => self.visit_expr(scope, e),
                    }
                }
            }
            Expr::Await(e) | Expr::ImportCall(e) => self.visit_expr(scope, e),
            Expr::Yield { arg, .. } => {
                if let Some(e) = arg {
                    self.visit_expr(scope, e);
                }
            }
        }
    }

    fn resolve_reference(&mut self, from_scope: ScopeId, name: &str, is_write: bool) {
        if is_write && self.is_strict(from_scope) && (name == "eval" || name == "arguments") {
            self.errors.push(ScopeError::StrictReservedName {
                scope: from_scope,
                name: name.to_string(),
            });
        }

        let mut cur = from_scope;
        let mut crossed_function = false;
        loop {
            if let Some(binding) = self.scopes[cur].bindings.get(name).cloned() {
                // TDZ check: synchronous access in same function/block before initializer
                if !crossed_function && binding.kind.is_lexical() && !binding.initialized {
                    self.errors.push(ScopeError::TdzViolation {
                        scope: from_scope,
                        name: name.to_string(),
                    });
                }

                // Const / import reassignment check
                if is_write && binding.kind.is_immutable() {
                    self.errors.push(ScopeError::ConstReassignment {
                        scope: from_scope,
                        name: name.to_string(),
                    });
                }

                // Closure capture: crossed at least one function boundary and target is not global
                if crossed_function && self.scopes[cur].kind != ScopeKind::Global {
                    if let Some(b) = self.scopes[cur].bindings.get_mut(name) {
                        b.captured = true;
                    }
                    let capture_owner = self.nearest_function_scope(from_scope).unwrap_or(from_scope);
                    let already = self.scopes[capture_owner]
                        .captures
                        .iter()
                        .any(|c| c.name == name && c.from_scope == cur);
                    if !already {
                        self.scopes[capture_owner].captures.push(CapturedVar {
                            name: name.to_string(),
                            from_scope: cur,
                            to_scope: capture_owner,
                            is_mutable: !binding.kind.is_immutable(),
                        });
                    }
                }
                return;
            }

            if self.scopes[cur].kind == ScopeKind::Function {
                crossed_function = true;
            }
            match self.scopes[cur].parent {
                Some(p) => cur = p,
                None => return,
            }
        }
    }
}

fn is_strict_forbidden_binding(name: &str) -> bool {
    matches!(
        name,
        "eval"
            | "arguments"
            | "implements"
            | "interface"
            | "package"
            | "private"
            | "protected"
            | "public"
            | "static"
            | "yield"
    )
}

// ===========================================================================
// Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_destructuring_object_array_defaults_rest() {
        let src = r#"
            const { a: x = 1, b = 2, [dynKey]: c, ...rest } = obj;
            const [p, , q = 3, ...tail] = arr;
            ({ x, y = 10 } = target);
            [p, q] = [q, p];
        "#;
        let prog = Es2024Parser::parse_script(src).expect("parse destructuring");
        assert_eq!(prog.body.len(), 4);

        match &prog.body[0] {
            Stmt::VarDecl {
                kind: VarKind::Const,
                decls,
                ..
            } => {
                assert_eq!(decls.len(), 1);
                match &decls[0].id {
                    Pattern::Object { props, rest } => {
                        assert_eq!(props.len(), 3);
                        assert_eq!(props[0].key, PropertyKey::Ident("a".to_string()));
                        assert!(!props[0].shorthand);
                        assert!(matches!(props[0].value, Pattern::Assign { .. }));
                        assert!(props[1].shorthand);
                        assert!(matches!(props[2].key, PropertyKey::Computed(_)));
                        assert_eq!(rest.as_deref(), Some(&Pattern::Ident("rest".to_string())));
                    }
                    other => panic!("expected object pattern, got {:?}", other),
                }
            }
            other => panic!("expected const decl, got {:?}", other),
        }

        match &prog.body[1] {
            Stmt::VarDecl { decls, .. } => match &decls[0].id {
                Pattern::Array { elements, rest } => {
                    assert_eq!(elements.len(), 3);
                    assert_eq!(elements[0], Some(Pattern::Ident("p".to_string())));
                    assert_eq!(elements[1], None); // elision hole
                    assert!(matches!(elements[2], Some(Pattern::Assign { .. })));
                    assert_eq!(rest.as_deref(), Some(&Pattern::Ident("tail".to_string())));
                }
                other => panic!("expected array pattern, got {:?}", other),
            },
            other => panic!("expected var decl, got {:?}", other),
        }
    }

    #[test]
    fn test_classes_extends_private_static_blocks_getters_setters() {
        let src = r#"
            class Store extends EventTarget {
                #state = 0;
                static #instances = 0;
                static {
                    Store.#instances = 1;
                }
                constructor(init) {
                    super();
                    this.#state = init;
                }
                get state() { return this.#state; }
                set state(v) { this.#state = v; }
                static get count() { return Store.#instances; }
                async #sync(url) { return await fetch(url); }
            }
        "#;
        let prog = Es2024Parser::parse_script(src).expect("parse ES2024 class");
        assert_eq!(prog.body.len(), 1);
        match &prog.body[0] {
            Stmt::ClassDecl(cls) => {
                assert_eq!(cls.name.as_deref(), Some("Store"));
                assert!(cls.super_class.is_some());
                assert_eq!(cls.members.len(), 8);
                assert!(matches!(
                    &cls.members[0],
                    ClassMember::Field(FieldDef {
                        key: PropertyKey::Private(n),
                        is_static: false,
                        ..
                    }) if n == "state"
                ));
                assert!(matches!(
                    &cls.members[1],
                    ClassMember::Field(FieldDef {
                        key: PropertyKey::Private(n),
                        is_static: true,
                        ..
                    }) if n == "instances"
                ));
                assert!(matches!(&cls.members[2], ClassMember::StaticBlock(s) if s.len() == 1));
                assert!(matches!(
                    &cls.members[3],
                    ClassMember::Method(MethodDef {
                        kind: MethodKind::Constructor,
                        ..
                    })
                ));
                assert!(matches!(
                    &cls.members[4],
                    ClassMember::Method(MethodDef {
                        kind: MethodKind::Get,
                        ..
                    })
                ));
                assert!(matches!(
                    &cls.members[5],
                    ClassMember::Method(MethodDef {
                        kind: MethodKind::Set,
                        ..
                    })
                ));
                assert!(matches!(
                    &cls.members[7],
                    ClassMember::Method(MethodDef {
                        key: PropertyKey::Private(n),
                        is_async: true,
                        ..
                    }) if n == "sync"
                ));
            }
            other => panic!("expected class decl, got {:?}", other),
        }
    }

    #[test]
    fn test_arrows_async_generators_yield_for_await() {
        let src = r#"
            const add = (a, b = 1, ...rest) => a + b + rest.length;
            const id = x => x;
            const fetchUser = async ({ id }) => await api.get(id);
            function* range(n) {
                for (let i = 0; i < n; i++) {
                    yield i;
                }
            }
            async function* streamPages(urls) {
                for await (const page of urls) {
                    yield* await parsePage(page);
                }
            }
        "#;
        let prog = Es2024Parser::parse_script(src).expect("parse async/generators");
        assert_eq!(prog.body.len(), 5);

        match &prog.body[3] {
            Stmt::FuncDecl(f) => {
                assert_eq!(f.name, "range");
                assert!(!f.is_async);
                assert!(f.is_generator);
            }
            other => panic!("expected generator decl, got {:?}", other),
        }

        match &prog.body[4] {
            Stmt::FuncDecl(f) => {
                assert_eq!(f.name, "streamPages");
                assert!(f.is_async);
                assert!(f.is_generator);
                assert!(matches!(
                    &f.body[0],
                    Stmt::ForOf { is_await: true, .. }
                ));
            }
            other => panic!("expected async generator decl, got {:?}", other),
        }
    }

    #[test]
    fn test_optional_chaining_nullish_and_logical_assignments() {
        let src = r#"
            const title = resp?.data?.items?.[0]?.getTitle?.("en") ?? "Untitled";
            let cfg = {};
            cfg.retries ??= 3;
            cfg.name ||= "default";
            cfg.active &&= isReady();
            const ternary = flag ? .5 : 1.5;
        "#;
        let prog = Es2024Parser::parse_script(src).expect("parse optional chaining & logical assign");
        assert_eq!(prog.body.len(), 6);

        // Verify optional chaining + nullish coalescing
        match &prog.body[0] {
            Stmt::VarDecl { decls, .. } => {
                match decls[0].init.as_ref().unwrap() {
                    Expr::Logical {
                        op: LogicalOp::Nullish,
                        left,
                        right,
                    } => {
                        assert_eq!(**right, Expr::String("Untitled".to_string()));
                        assert!(matches!(**left, Expr::Call { optional: true, .. }));
                    }
                    other => panic!("expected nullish coalescing, got {:?}", other),
                }
            }
            other => panic!("expected var decl, got {:?}", other),
        }

        // Verify `??=`, `||=`, `&&=`
        assert!(matches!(
            &prog.body[2],
            Stmt::Expr(Expr::Assign {
                op: AssignOp::NullishAssign,
                ..
            })
        ));
        assert!(matches!(
            &prog.body[3],
            Stmt::Expr(Expr::Assign {
                op: AssignOp::OrAssign,
                ..
            })
        ));
        assert!(matches!(
            &prog.body[4],
            Stmt::Expr(Expr::Assign {
                op: AssignOp::AndAssign,
                ..
            })
        ));
        // Verify `flag ? .5 : 1.5` was NOT mislexed as `?.`
        match &prog.body[5] {
            Stmt::VarDecl { decls, .. } => {
                assert!(matches!(
                    decls[0].init.as_ref(),
                    Some(Expr::Conditional { .. })
                ));
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn test_nullish_coalescing_precedence_syntax_error() {
        // Mixing `??` with `||` or `&&` without parentheses MUST be a syntax error
        for bad in &[
            "a ?? b || c;",
            "a || b ?? c;",
            "a ?? b && c;",
            "a && b ?? c;",
        ] {
            let err = Es2024Parser::parse_script(bad).expect_err(bad);
            assert!(
                matches!(err, ParseError::InvalidNullishMix { .. }),
                "expected InvalidNullishMix for `{}`, got {:?}",
                bad,
                err
            );
        }

        // Parenthesized combinations MUST succeed
        for ok in &[
            "(a ?? b) || c;",
            "a ?? (b || c);",
            "(a && b) ?? c;",
            "a && (b ?? c);",
        ] {
            Es2024Parser::parse_script(ok).expect(ok);
        }
    }

    #[test]
    fn test_try_catch_finally_and_optional_catch_binding() {
        let src = r#"
            try {
                risky();
            } catch (err) {
                log(err);
            } finally {
                cleanup();
            }
            try {
                JSON.parse(raw);
            } catch {
                fallback();
            }
        "#;
        let prog = Es2024Parser::parse_script(src).expect("parse try/catch/finally");
        assert_eq!(prog.body.len(), 2);

        match &prog.body[0] {
            Stmt::Try {
                handler: Some(h),
                finalizer: Some(_),
                ..
            } => {
                assert_eq!(h.param, Some(Pattern::Ident("err".to_string())));
            }
            other => panic!("expected try/catch/finally, got {:?}", other),
        }

        match &prog.body[1] {
            Stmt::Try {
                handler: Some(h),
                finalizer: None,
                ..
            } => {
                assert_eq!(h.param, None);
            }
            other => panic!("expected optional catch binding, got {:?}", other),
        }
    }

    #[test]
    fn test_nested_templates_bigint_numeric_separators_symbol() {
        let src = r#"
            const big = 1_000_000_000_000n;
            const hexBig = 0xff_ffn;
            const million = 1_000_000;
            const sym = Symbol("react.element");
            const msg = `outer ${`inner ${1 + 2}`} end`;
            const tagged = css`color: ${theme.primary};`;
        "#;
        let prog = Es2024Parser::parse_script(src).expect("parse templates/bigint/separators");
        assert_eq!(prog.body.len(), 6);

        match &prog.body[0] {
            Stmt::VarDecl { decls, .. } => match decls[0].init.as_ref().unwrap() {
                Expr::BigInt(b) => {
                    assert_eq!(b.radix, 10);
                    assert_eq!(b.to_u128(), Some(1_000_000_000_000));
                }
                other => panic!("expected BigInt, got {:?}", other),
            },
            _ => unreachable!(),
        }

        match &prog.body[1] {
            Stmt::VarDecl { decls, .. } => match decls[0].init.as_ref().unwrap() {
                Expr::BigInt(b) => {
                    assert_eq!(b.radix, 16);
                    assert_eq!(b.to_u128(), Some(0xffff));
                }
                other => panic!("expected hex BigInt, got {:?}", other),
            },
            _ => unreachable!(),
        }

        match &prog.body[4] {
            Stmt::VarDecl { decls, .. } => match decls[0].init.as_ref().unwrap() {
                Expr::Template { tag: None, parts } => {
                    assert_eq!(parts.len(), 3);
                    assert_eq!(parts[0], TemplatePart::Cooked("outer ".to_string()));
                    assert!(matches!(parts[1], TemplatePart::Expr(Expr::Template { .. })));
                    assert_eq!(parts[2], TemplatePart::Cooked(" end".to_string()));
                }
                other => panic!("expected nested template, got {:?}", other),
            },
            _ => unreachable!(),
        }

        match &prog.body[5] {
            Stmt::VarDecl { decls, .. } => {
                assert!(matches!(
                    decls[0].init.as_ref(),
                    Some(Expr::Template { tag: Some(_), .. })
                ));
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn test_es_modules_import_export() {
        let src = r#"
            import "polyfill";
            import React, { useState, useEffect as onEffect } from "react";
            import * as Utils from "./utils.js";
            export const VERSION = 2024;
            export { useState as stateHook };
            export * as ReExport from "./re.js";
            export default function App() { return React; }
        "#;
        let prog = Es2024Parser::parse_module(src).expect("parse ES module");
        assert!(prog.strict);
        assert_eq!(prog.source_type, SourceType::Module);
        assert_eq!(prog.body.len(), 7);
        assert!(matches!(&prog.body[0], Stmt::Import(i) if i.specifiers.is_empty()));
        assert!(matches!(&prog.body[1], Stmt::Import(i) if i.specifiers.len() == 3));
        assert!(matches!(&prog.body[2], Stmt::Import(i) if i.specifiers.len() == 1));
        assert!(matches!(&prog.body[3], Stmt::Export(ExportDecl::Decl(_))));
        assert!(matches!(&prog.body[4], Stmt::Export(ExportDecl::Named { .. })));
        assert!(matches!(&prog.body[5], Stmt::Export(ExportDecl::All { exported: Some(_), .. })));
        assert!(matches!(&prog.body[6], Stmt::Export(ExportDecl::DefaultFunc(_))));
    }

    #[test]
    fn test_scope_analyzer_hoisting_tdz_and_duplicates() {
        let src = r#"
            function demo() {
                // `var` hoisting is legal before declaration
                const beforeVar = hoisted;
                var hoisted = 42;

                // TDZ violation: reading `let` before its declaration
                const bad = tdzVar;
                let tdzVar = 10;

                // Duplicate lexical declaration
                let dup = 1;
                let dup = 2;

                // Const reassignment
                const PI = 3.14;
                PI = 3;
            }
        "#;
        let prog = Es2024Parser::parse_script(src).expect("parse scope demo");
        let tree = ScopeAnalyzer::analyze(&prog);

        // Function scope should have hoisted `hoisted`
        let fn_scope = &tree.scopes[1];
        assert_eq!(fn_scope.kind, ScopeKind::Function);
        assert!(fn_scope.hoisted_vars.contains(&"hoisted".to_string()));

        // Check expected diagnostics
        assert!(tree.errors.iter().any(|e| matches!(
            e,
            ScopeError::TdzViolation { name, .. } if name == "tdzVar"
        )));
        assert!(tree.errors.iter().any(|e| matches!(
            e,
            ScopeError::DuplicateDeclaration { name, .. } if name == "dup"
        )));
        assert!(tree.errors.iter().any(|e| matches!(
            e,
            ScopeError::ConstReassignment { name, .. } if name == "PI"
        )));
        // `hoisted` must NOT trigger TDZ
        assert!(!tree.errors.iter().any(|e| matches!(
            e,
            ScopeError::TdzViolation { name, .. } if name == "hoisted"
        )));
    }

    #[test]
    fn test_scope_analyzer_closure_capture_and_strict_mode() {
        let src = r#"
            "use strict";
            function makeCounter(start) {
                let count = start;
                const step = 1;
                return () => {
                    count += step;
                    return count;
                };
            }
            function badStrict(a, a) {
                let eval = 1;
                delete a;
            }
        "#;
        let prog = Es2024Parser::parse_script(src).expect("parse closure & strict");
        assert!(prog.strict);
        let tree = ScopeAnalyzer::analyze(&prog);

        let captures = tree.all_captures();
        assert!(captures
            .iter()
            .any(|c| c.name == "count" && c.is_mutable));
        assert!(captures
            .iter()
            .any(|c| c.name == "step" && !c.is_mutable));

        // Strict-mode errors in `badStrict`
        assert!(tree.errors.iter().any(|e| matches!(
            e,
            ScopeError::DuplicateParameter { name, .. } if name == "a"
        )));
        assert!(tree.errors.iter().any(|e| matches!(
            e,
            ScopeError::StrictReservedName { name, .. } if name == "eval"
        )));
        assert!(tree.errors.iter().any(|e| matches!(
            e,
            ScopeError::StrictDeleteIdent { name, .. } if name == "a"
        )));
    }

    #[test]
    fn test_exponentiation_right_assoc_and_unary_guard() {
        let prog = Es2024Parser::parse_script("const x = 2 ** 3 ** 2;").expect("parse exp");
        match &prog.body[0] {
            Stmt::VarDecl { decls, .. } => match decls[0].init.as_ref().unwrap() {
                Expr::Binary {
                    op: BinaryOp::Exp,
                    left,
                    right,
                } => {
                    assert_eq!(**left, Expr::Number(2.0));
                    assert!(matches!(
                        **right,
                        Expr::Binary {
                            op: BinaryOp::Exp,
                            ..
                        }
                    ));
                }
                other => panic!("expected right-assoc Exp, got {:?}", other),
            },
            _ => unreachable!(),
        }

        // `-2 ** 2` must be rejected without parens
        assert!(Es2024Parser::parse_script("-2 ** 2;").is_err());
        assert!(Es2024Parser::parse_script("(-2) ** 2;").is_ok());
    }

    #[test]
    fn test_max_parse_depth_protection() {
        let mut deep_parens = String::new();
        for _ in 0..200 {
            deep_parens.push('(');
        }
        deep_parens.push('1');
        for _ in 0..200 {
            deep_parens.push(')');
        }
        let err = Es2024Parser::parse_script(&deep_parens).expect_err("must hit depth limit");
        assert!(
            matches!(
                err,
                ParseError::MaxDepthExceeded {
                    limit: MAX_PARSE_DEPTH,
                    ..
                }
            ),
            "expected MaxDepthExceeded, got {:?}",
            err
        );

        let mut deep_blocks = String::new();
        for _ in 0..200 {
            deep_blocks.push('{');
        }
        for _ in 0..200 {
            deep_blocks.push('}');
        }
        let err2 = Es2024Parser::parse_script(&deep_blocks).expect_err("blocks must hit depth limit");
        assert!(matches!(err2, ParseError::MaxDepthExceeded { .. }));
    }
}
