// SPDX-License-Identifier: GPL-3.0-only
//! CSS Containment Level 3 `@container` parser, evaluator, and container-query length units.
//!
//! `#![no_std]` + `alloc` implementation supporting:
//! - Container types: [`ContainerType::Size`], [`ContainerType::InlineSize`], [`ContainerType::Normal`].
//! - Named and unnamed ancestor container lookup via [`ContainerContext`].
//! - Size feature queries in both range syntax (`(width >= 400px)`,
//!   `(300px <= inline-size <= 800px)`, `(800px >= width > 300px)`) and legacy
//!   `min-`/`max-` colon syntax (`(min-width: 400px)`, `(orientation: landscape)`,
//!   `(aspect-ratio >= 16/9)`).
//! - Boolean combinators: `and`, `or`, `not`, with arbitrary parenthesized nesting.
//! - Style queries: `style(--theme: dark)`, `style(--flag)`, `style(not (--theme: light))`,
//!   and compound `style((--a: 1) and (--b: 2))`.
//! - Container-query length units: `cqw`, `cqh`, `cqi`, `cqb`, `cqmin`, `cqmax`.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// no_std f32 helpers
// ---------------------------------------------------------------------------

#[inline]
fn f32_min(a: f32, b: f32) -> f32 {
    if a < b {
        a
    } else if b.is_nan() {
        a
    } else {
        b
    }
}

#[inline]
fn f32_max(a: f32, b: f32) -> f32 {
    if a > b {
        a
    } else if b.is_nan() {
        a
    } else {
        b
    }
}

#[inline]
fn f32_abs(x: f32) -> f32 {
    if x < 0.0 { -x } else { x }
}

// ---------------------------------------------------------------------------
// Container types & writing mode
// ---------------------------------------------------------------------------

/// CSS `container-type` property value (CSS Containment Level 3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContainerType {
    /// Establishes a query container for both inline-axis and block-axis size queries
    /// as well as style queries.
    Size,
    /// Establishes a query container for inline-axis size queries as well as style queries.
    InlineSize,
    /// Does not establish a size query container, but remains a style query container.
    #[default]
    Normal,
}

impl ContainerType {
    /// Parses a CSS `container-type` keyword (`size`, `inline-size`, `normal`).
    pub fn parse(input: &str) -> Option<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "size" => Some(Self::Size),
            "inline-size" => Some(Self::InlineSize),
            "normal" => Some(Self::Normal),
            _ => None,
        }
    }

    /// True if this container supports inline-axis size queries (`inline-size`, `cqi`, etc.).
    #[inline]
    pub const fn supports_inline_size(self) -> bool {
        matches!(self, Self::Size | Self::InlineSize)
    }

    /// True if this container supports block-axis size queries (`block-size`, `aspect-ratio`,
    /// `orientation`, `cqb`, `cqmin`, `cqmax`).
    #[inline]
    pub const fn supports_block_size(self) -> bool {
        matches!(self, Self::Size)
    }

    /// True if this container supports style queries (all elements are style containers).
    #[inline]
    pub const fn supports_style_queries(self) -> bool {
        true
    }
}

/// Writing mode affecting logical (`inline-size`/`block-size`, `cqi`/`cqb`) vs physical
/// (`width`/`height`, `cqw`/`cqh`) mapping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WritingMode {
    /// Standard horizontal top-to-bottom (`inline-size == width`, `block-size == height`).
    #[default]
    HorizontalTb,
    /// Vertical right-to-left (`inline-size == height`, `block-size == width`).
    VerticalRl,
    /// Vertical left-to-right (`inline-size == height`, `block-size == width`).
    VerticalLr,
}

impl WritingMode {
    #[inline]
    pub const fn is_vertical(self) -> bool {
        matches!(self, Self::VerticalRl | Self::VerticalLr)
    }
}

/// Containment capability required to evaluate a query or resolve a container length unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainmentRequirement {
    /// Only style containment is needed (any `ContainerType` qualifies).
    StyleOnly,
    /// Inline-axis size containment is needed (`InlineSize` or `Size`).
    InlineSize,
    /// Full 2D size containment is needed (`Size`).
    BlockSize,
}

impl ContainmentRequirement {
    /// Combines two requirements, returning the stricter of the two.
    #[inline]
    pub const fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::BlockSize, _) | (_, Self::BlockSize) => Self::BlockSize,
            (Self::InlineSize, _) | (_, Self::InlineSize) => Self::InlineSize,
            (Self::StyleOnly, Self::StyleOnly) => Self::StyleOnly,
        }
    }

    /// True if `ct` satisfies this requirement.
    #[inline]
    pub const fn satisfied_by(self, ct: ContainerType) -> bool {
        match self {
            Self::StyleOnly => ct.supports_style_queries(),
            Self::InlineSize => ct.supports_inline_size(),
            Self::BlockSize => ct.supports_block_size(),
        }
    }
}

// ---------------------------------------------------------------------------
// Container context (ancestor chain)
// ---------------------------------------------------------------------------

/// Runtime container geometry, style properties, and ancestor chain used to evaluate
/// `@container` queries and resolve container-query length units.
#[derive(Clone, Debug, PartialEq)]
pub struct ContainerContext {
    /// Space-separated `container-name` identifiers established on this container.
    pub names: Vec<String>,
    /// `container-type` of this container.
    pub container_type: ContainerType,
    /// Physical width in CSS pixels.
    pub width: f32,
    /// Physical height in CSS pixels.
    pub height: f32,
    /// Writing mode of this container.
    pub writing_mode: WritingMode,
    /// Computed `font-size` of this container in CSS pixels (for `em` units in queries).
    pub font_size: f32,
    /// Document root `font-size` in CSS pixels (for `rem` units in queries).
    pub root_font_size: f32,
    /// Computed custom properties (`--name` -> trimmed value) and style values on this container.
    pub styles: BTreeMap<String, String>,
    /// Nearest enclosing ancestor container, if any.
    pub parent: Option<Rc<ContainerContext>>,
}

impl Default for ContainerContext {
    fn default() -> Self {
        Self {
            names: Vec::new(),
            container_type: ContainerType::Normal,
            width: 0.0,
            height: 0.0,
            writing_mode: WritingMode::HorizontalTb,
            font_size: 16.0,
            root_font_size: 16.0,
            styles: BTreeMap::new(),
            parent: None,
        }
    }
}

impl ContainerContext {
    /// Creates an unnamed container context with the given type and physical dimensions.
    pub fn new(container_type: ContainerType, width: f32, height: f32) -> Self {
        Self {
            container_type,
            width: f32_max(width, 0.0),
            height: f32_max(height, 0.0),
            ..Self::default()
        }
    }

    /// Creates a named container context (supports space-separated multiple names).
    pub fn named(name: &str, container_type: ContainerType, width: f32, height: f32) -> Self {
        let mut ctx = Self::new(container_type, width, height);
        ctx.names = parse_container_names(name);
        ctx
    }

    /// Attaches a parent container context to form an ancestor lookup chain.
    pub fn with_parent(mut self, parent: Rc<ContainerContext>) -> Self {
        self.parent = Some(parent);
        self
    }

    /// Sets the writing mode of this container.
    pub fn with_writing_mode(mut self, writing_mode: WritingMode) -> Self {
        self.writing_mode = writing_mode;
        self
    }

    /// Sets the local and root font sizes (in px) for `em`/`rem` resolution.
    pub fn with_font_sizes(mut self, font_size: f32, root_font_size: f32) -> Self {
        self.font_size = f32_max(font_size, 1.0);
        self.root_font_size = f32_max(root_font_size, 1.0);
        self
    }

    /// Inserts a custom property or style value (e.g. `("--theme", "dark")`).
    pub fn with_style(mut self, property: &str, value: &str) -> Self {
        self.styles
            .insert(property.trim().to_string(), value.trim().to_string());
        self
    }

    /// Inserts multiple style entries.
    pub fn with_styles<'a>(mut self, entries: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        for (k, v) in entries {
            self.styles.insert(k.trim().to_string(), v.trim().to_string());
        }
        self
    }

    /// Returns true if `name` is one of this container's `container-name` identifiers.
    pub fn has_name(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }

    /// Logical inline-size in CSS pixels (`width` in horizontal-tb, `height` in vertical modes).
    #[inline]
    pub fn inline_size(&self) -> f32 {
        if self.writing_mode.is_vertical() {
            self.height
        } else {
            self.width
        }
    }

    /// Logical block-size in CSS pixels (`height` in horizontal-tb, `width` in vertical modes).
    #[inline]
    pub fn block_size(&self) -> f32 {
        if self.writing_mode.is_vertical() {
            self.width
        } else {
            self.height
        }
    }

    /// Finds the nearest matching container starting from `self` and walking up `self.parent`.
    ///
    /// Use this when `self` already represents the queried element's parent container.
    pub fn find_container(
        &self,
        name: Option<&str>,
        req: ContainmentRequirement,
    ) -> Option<&ContainerContext> {
        let mut cur = Some(self);
        while let Some(ctx) = cur {
            let name_ok = match name {
                Some(n) => ctx.has_name(n),
                None => true,
            };
            if name_ok && req.satisfied_by(ctx.container_type) {
                return Some(ctx);
            }
            cur = ctx.parent.as_deref();
        }
        None
    }

    /// Finds the nearest matching strict ancestor container (skipping `self`).
    ///
    /// Per CSS Containment Level 3, an element's own `@container` query never matches itself.
    pub fn find_ancestor(
        &self,
        name: Option<&str>,
        req: ContainmentRequirement,
    ) -> Option<&ContainerContext> {
        self.parent
            .as_deref()
            .and_then(|p| p.find_container(name, req))
    }

    /// Evaluates a [`ContainerQuery`] starting from `self` as the nearest candidate container
    /// (walking up the `parent` chain to find the nearest eligible container).
    pub fn evaluate(&self, query: &ContainerQuery) -> bool {
        let req = query.condition.requirement(self.writing_mode);
        let Some(target) = self.find_container(query.name.as_deref(), req) else {
            return false;
        };
        target.eval_condition(&query.condition)
    }

    /// Evaluates a [`ContainerQuery`] strictly against ancestors (skipping `self`).
    pub fn evaluate_ancestors(&self, query: &ContainerQuery) -> bool {
        match self.parent.as_deref() {
            Some(p) => p.evaluate(query),
            None => false,
        }
    }

    /// Resolves a container-query length unit against the nearest eligible container in this
    /// chain (`self` or an ancestor). Returns `None` if no eligible container exists.
    pub fn resolve_unit(&self, value: f32, unit: ContainerUnit) -> Option<f32> {
        let req = unit.requirement(self.writing_mode);
        let target = self.find_container(None, req)?;
        Some(target.unit_basis(unit) * (value / 100.0))
    }

    /// Resolves a container-query length unit, falling back to `fallback_viewport` `(width, height)`
    /// if no eligible query container exists in the chain (per CSS Containment Level 3 §4).
    pub fn resolve_unit_with_fallback(
        &self,
        value: f32,
        unit: ContainerUnit,
        fallback_viewport: (f32, f32),
    ) -> f32 {
        if let Some(px) = self.resolve_unit(value, unit) {
            return px;
        }
        let (vw, vh) = fallback_viewport;
        let basis = match unit {
            ContainerUnit::Cqw => vw,
            ContainerUnit::Cqh => vh,
            ContainerUnit::Cqi => {
                if self.writing_mode.is_vertical() { vh } else { vw }
            }
            ContainerUnit::Cqb => {
                if self.writing_mode.is_vertical() { vw } else { vh }
            }
            ContainerUnit::Cqmin => f32_min(vw, vh),
            ContainerUnit::Cqmax => f32_max(vw, vh),
        };
        basis * (value / 100.0)
    }

    /// Parses and resolves a CSS container-query length string such as `"50cqw"` or `"12.5cqi"`.
    pub fn resolve_length(&self, input: &str) -> Option<f32> {
        let (val, unit) = parse_container_length(input)?;
        self.resolve_unit(val, unit)
    }

    fn unit_basis(&self, unit: ContainerUnit) -> f32 {
        match unit {
            ContainerUnit::Cqw => self.width,
            ContainerUnit::Cqh => self.height,
            ContainerUnit::Cqi => self.inline_size(),
            ContainerUnit::Cqb => self.block_size(),
            ContainerUnit::Cqmin => f32_min(self.inline_size(), self.block_size()),
            ContainerUnit::Cqmax => f32_max(self.inline_size(), self.block_size()),
        }
    }

    fn eval_condition(&self, cond: &ContainerCondition) -> bool {
        match cond {
            ContainerCondition::Not(inner) => !self.eval_condition(inner),
            ContainerCondition::And(list) => list.iter().all(|c| self.eval_condition(c)),
            ContainerCondition::Or(list) => list.iter().any(|c| self.eval_condition(c)),
            ContainerCondition::Size(feat) => self.eval_size_feature(feat),
            ContainerCondition::Style(sq) => self.eval_style_query(sq),
        }
    }

    fn eval_size_feature(&self, feat: &SizeFeature) -> bool {
        match feat {
            SizeFeature::Boolean(dim) => self.dimension_value(*dim) > 0.0,
            SizeFeature::Compare { dim, op, value } => {
                let lhs = self.dimension_value(*dim);
                let rhs = self.resolve_query_value(*value);
                op.eval(lhs, rhs)
            }
            SizeFeature::Range {
                low,
                low_op,
                dim,
                high_op,
                high,
            } => {
                let mid = self.dimension_value(*dim);
                let lo = self.resolve_query_value(*low);
                let hi = self.resolve_query_value(*high);
                low_op.eval(lo, mid) && high_op.eval(mid, hi)
            }
            SizeFeature::Orientation(orient) => match orient {
                Orientation::Landscape => self.width > self.height,
                Orientation::Portrait => self.height >= self.width,
            },
        }
    }

    fn dimension_value(&self, dim: SizeDimension) -> f32 {
        match dim {
            SizeDimension::Width => self.width,
            SizeDimension::Height => self.height,
            SizeDimension::InlineSize => self.inline_size(),
            SizeDimension::BlockSize => self.block_size(),
            SizeDimension::AspectRatio => {
                if self.height <= 0.0 {
                    if self.width > 0.0 { f32::INFINITY } else { 0.0 }
                } else {
                    self.width / self.height
                }
            }
        }
    }

    fn resolve_query_value(&self, val: QueryValue) -> f32 {
        match val {
            QueryValue::Px(v) => v,
            QueryValue::Em(v) => v * self.font_size,
            QueryValue::Rem(v) => v * self.root_font_size,
            QueryValue::Container(v, unit) => self.unit_basis(unit) * (v / 100.0),
            QueryValue::Ratio(num, den) => {
                if den == 0.0 { f32::INFINITY } else { num / den }
            }
        }
    }

    fn eval_style_query(&self, sq: &StyleQuery) -> bool {
        match sq {
            StyleQuery::Property { name, expected } => {
                let actual = self.styles.get(name).map(|s| s.trim());
                match expected {
                    Some(exp) => actual.map_or(false, |v| v == exp.trim()),
                    None => actual.map_or(false, |v| {
                        !v.is_empty() && !v.eq_ignore_ascii_case("initial")
                    }),
                }
            }
            StyleQuery::Not(inner) => !self.eval_style_query(inner),
            StyleQuery::And(list) => list.iter().all(|s| self.eval_style_query(s)),
            StyleQuery::Or(list) => list.iter().any(|s| self.eval_style_query(s)),
        }
    }
}

/// Parses space-separated `container-name` values (`"none"` yields an empty list).
pub fn parse_container_names(input: &str) -> Vec<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    trimmed
        .split_ascii_whitespace()
        .filter(|s| {
            !s.eq_ignore_ascii_case("none")
                && !s.eq_ignore_ascii_case("and")
                && !s.eq_ignore_ascii_case("or")
                && !s.eq_ignore_ascii_case("not")
        })
        .map(String::from)
        .collect()
}

// ---------------------------------------------------------------------------
// Container-query length units
// ---------------------------------------------------------------------------

/// CSS Containment Level 3 container-query relative length units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerUnit {
    /// `1%` of a query container's width.
    Cqw,
    /// `1%` of a query container's height.
    Cqh,
    /// `1%` of a query container's inline size.
    Cqi,
    /// `1%` of a query container's block size.
    Cqb,
    /// Smaller value of `cqi` or `cqb`.
    Cqmin,
    /// Larger value of `cqi` or `cqb`.
    Cqmax,
}

impl ContainerUnit {
    /// Parses a unit suffix (`cqw`, `cqh`, `cqi`, `cqb`, `cqmin`, `cqmax`, case-insensitive).
    pub fn parse(unit: &str) -> Option<Self> {
        match unit.trim().to_ascii_lowercase().as_str() {
            "cqw" => Some(Self::Cqw),
            "cqh" => Some(Self::Cqh),
            "cqi" => Some(Self::Cqi),
            "cqb" => Some(Self::Cqb),
            "cqmin" => Some(Self::Cqmin),
            "cqmax" => Some(Self::Cqmax),
            _ => None,
        }
    }

    /// Containment requirement for resolving this unit in the given writing mode.
    pub const fn requirement(self, mode: WritingMode) -> ContainmentRequirement {
        match self {
            Self::Cqi => ContainmentRequirement::InlineSize,
            Self::Cqb | Self::Cqmin | Self::Cqmax => ContainmentRequirement::BlockSize,
            Self::Cqw => {
                if mode.is_vertical() {
                    ContainmentRequirement::BlockSize
                } else {
                    ContainmentRequirement::InlineSize
                }
            }
            Self::Cqh => {
                if mode.is_vertical() {
                    ContainmentRequirement::InlineSize
                } else {
                    ContainmentRequirement::BlockSize
                }
            }
        }
    }
}

/// Parses a CSS container-query length token such as `"50cqw"`, `"12.5cqi"`, or `"-4cqmin"`.
pub fn parse_container_length(input: &str) -> Option<(f32, ContainerUnit)> {
    let s = input.trim();
    for (suffix, unit) in [
        ("cqmin", ContainerUnit::Cqmin),
        ("cqmax", ContainerUnit::Cqmax),
        ("cqw", ContainerUnit::Cqw),
        ("cqh", ContainerUnit::Cqh),
        ("cqi", ContainerUnit::Cqi),
        ("cqb", ContainerUnit::Cqb),
    ] {
        if let Some(num) = strip_suffix_ci(s, suffix) {
            if let Ok(v) = num.trim().parse::<f32>() {
                if v.is_finite() {
                    return Some((v, unit));
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// @container AST
// ---------------------------------------------------------------------------

/// A parsed `@container` query with an optional container name and condition tree.
#[derive(Clone, Debug, PartialEq)]
pub struct ContainerQuery {
    /// Optional target `container-name` (e.g. `sidebar` in `@container sidebar (width >= 400px)`).
    pub name: Option<String>,
    /// Condition tree to evaluate against the selected query container.
    pub condition: ContainerCondition,
}

/// Boolean condition tree inside `@container`.
#[derive(Clone, Debug, PartialEq)]
pub enum ContainerCondition {
    Not(Box<ContainerCondition>),
    And(Vec<ContainerCondition>),
    Or(Vec<ContainerCondition>),
    Size(SizeFeature),
    Style(StyleQuery),
}

impl ContainerCondition {
    /// Returns the strictest [`ContainmentRequirement`] needed to evaluate this condition.
    pub fn requirement(&self, mode: WritingMode) -> ContainmentRequirement {
        match self {
            Self::Not(inner) => inner.requirement(mode),
            Self::And(list) | Self::Or(list) => list
                .iter()
                .fold(ContainmentRequirement::StyleOnly, |acc, c| {
                    acc.merge(c.requirement(mode))
                }),
            Self::Size(feat) => feat.requirement(mode),
            Self::Style(_) => ContainmentRequirement::StyleOnly,
        }
    }
}

/// Container size dimension queried in a size feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeDimension {
    Width,
    Height,
    InlineSize,
    BlockSize,
    AspectRatio,
}

impl SizeDimension {
    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "width" => Some(Self::Width),
            "height" => Some(Self::Height),
            "inline-size" => Some(Self::InlineSize),
            "block-size" => Some(Self::BlockSize),
            "aspect-ratio" => Some(Self::AspectRatio),
            _ => None,
        }
    }

    const fn requirement(self, mode: WritingMode) -> ContainmentRequirement {
        match self {
            Self::InlineSize => ContainmentRequirement::InlineSize,
            Self::BlockSize | Self::AspectRatio => ContainmentRequirement::BlockSize,
            Self::Width => {
                if mode.is_vertical() {
                    ContainmentRequirement::BlockSize
                } else {
                    ContainmentRequirement::InlineSize
                }
            }
            Self::Height => {
                if mode.is_vertical() {
                    ContainmentRequirement::InlineSize
                } else {
                    ContainmentRequirement::BlockSize
                }
            }
        }
    }
}

/// Comparison operator for range-syntax container queries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareOp {
    Lt,
    Le,
    Eq,
    Ge,
    Gt,
}

impl CompareOp {
    #[inline]
    fn eval(self, lhs: f32, rhs: f32) -> bool {
        const EPS: f32 = 1e-4;
        match self {
            Self::Lt => lhs < rhs - EPS,
            Self::Le => lhs <= rhs + EPS,
            Self::Eq => f32_abs(lhs - rhs) <= EPS,
            Self::Ge => lhs >= rhs - EPS,
            Self::Gt => lhs > rhs + EPS,
        }
    }

    #[inline]
    const fn flip(self) -> Self {
        match self {
            Self::Lt => Self::Gt,
            Self::Le => Self::Ge,
            Self::Eq => Self::Eq,
            Self::Ge => Self::Le,
            Self::Gt => Self::Lt,
        }
    }

    #[inline]
    const fn is_ascending(self) -> bool {
        matches!(self, Self::Lt | Self::Le)
    }

    #[inline]
    const fn is_descending(self) -> bool {
        matches!(self, Self::Gt | Self::Ge)
    }
}

/// Orientation keyword for `(orientation: landscape | portrait)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Landscape,
    Portrait,
}

/// Value operand in a size feature comparison.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum QueryValue {
    Px(f32),
    Em(f32),
    Rem(f32),
    Container(f32, ContainerUnit),
    Ratio(f32, f32),
}

/// A single size feature predicate inside `@container`.
#[derive(Clone, Debug, PartialEq)]
pub enum SizeFeature {
    /// Boolean presence check, e.g. `(width)` (true when > 0).
    Boolean(SizeDimension),
    /// Single comparison, e.g. `(width >= 400px)` or `(min-width: 400px)`.
    Compare {
        dim: SizeDimension,
        op: CompareOp,
        value: QueryValue,
    },
    /// Chained range comparison, e.g. `(300px <= inline-size <= 800px)`.
    Range {
        low: QueryValue,
        low_op: CompareOp,
        dim: SizeDimension,
        high_op: CompareOp,
        high: QueryValue,
    },
    /// `(orientation: landscape)` / `(orientation: portrait)`.
    Orientation(Orientation),
}

impl SizeFeature {
    fn requirement(&self, mode: WritingMode) -> ContainmentRequirement {
        match self {
            Self::Boolean(d) | Self::Compare { dim: d, .. } | Self::Range { dim: d, .. } => {
                d.requirement(mode)
            }
            Self::Orientation(_) => ContainmentRequirement::BlockSize,
        }
    }
}

/// A `style(...)` container query predicate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StyleQuery {
    /// Custom property or style check: `style(--theme: dark)` or `style(--flag)`.
    Property {
        name: String,
        expected: Option<String>,
    },
    Not(Box<StyleQuery>),
    And(Vec<StyleQuery>),
    Or(Vec<StyleQuery>),
}

/// Error returned when parsing an invalid `@container` query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerQueryError {
    pub message: String,
}

impl ContainerQueryError {
    fn new(msg: &str) -> Self {
        Self { message: msg.to_string() }
    }
}

// ---------------------------------------------------------------------------
// @container parser
// ---------------------------------------------------------------------------

impl ContainerQuery {
    /// Parses a `@container` query prelude (with or without leading `@container` and trailing `{`).
    ///
    /// Examples:
    /// - `"@container (width >= 400px)"`
    /// - `"sidebar (300px <= inline-size <= 800px)"`
    /// - `"card (min-width: 300px) and style(--theme: dark)"`
    /// - `"not (width < 200px)"`
    pub fn parse(input: &str) -> Result<Self, ContainerQueryError> {
        let mut s = input.trim();
        if let Some(rest) = strip_prefix_ci(s, "@container") {
            if rest.is_empty() || rest.as_bytes()[0].is_ascii_whitespace() {
                s = rest.trim();
            }
        }
        if let Some(before_brace) = s.strip_suffix('{') {
            s = before_brace.trim();
        }
        if s.is_empty() {
            return Err(ContainerQueryError::new("empty @container query"));
        }

        // Optional container-name before the condition.
        // A container-name is an identifier that is NOT `not`, `and`, `or`, or `style(...)`.
        let (name, rest) = split_optional_container_name(s);
        let condition = parse_condition(rest.trim())?;
        Ok(Self { name, condition })
    }
}

fn split_optional_container_name(s: &str) -> (Option<String>, &str) {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes[0] == b'(' {
        return (None, s);
    }
    // Scan first identifier token.
    let mut end = 0;
    while end < bytes.len()
        && !bytes[end].is_ascii_whitespace()
        && bytes[end] != b'('
        && bytes[end] != b')'
    {
        end += 1;
    }
    let word = &s[..end];
    let after = &s[end..];

    // `style(...)` is a style query function, not a container name.
    if word.eq_ignore_ascii_case("style") && after.starts_with('(') {
        return (None, s);
    }
    // `not` is a boolean operator, not a container name.
    if word.eq_ignore_ascii_case("not") || word.eq_ignore_ascii_case("and") || word.eq_ignore_ascii_case("or") {
        return (None, s);
    }
    let rest = after.trim_start();
    if rest.is_empty() {
        return (None, s);
    }
    (Some(word.to_string()), rest)
}

fn parse_condition(input: &str) -> Result<ContainerCondition, ContainerQueryError> {
    let s = input.trim();
    if s.is_empty() {
        return Err(ContainerQueryError::new("empty container condition"));
    }

    // Split top-level `or` first (lowest precedence).
    let or_parts = split_top_level_keyword(s, "or");
    if or_parts.len() > 1 {
        let mut items = Vec::with_capacity(or_parts.len());
        for part in or_parts {
            items.push(parse_condition(part)?);
        }
        return Ok(ContainerCondition::Or(items));
    }

    // Split top-level `and`.
    let and_parts = split_top_level_keyword(s, "and");
    if and_parts.len() > 1 {
        let mut items = Vec::with_capacity(and_parts.len());
        for part in and_parts {
            items.push(parse_condition(part)?);
        }
        return Ok(ContainerCondition::And(items));
    }

    // Leading `not <cond>`.
    if let Some(rest) = strip_leading_keyword(s, "not") {
        return Ok(ContainerCondition::Not(Box::new(parse_condition(rest)?)));
    }

    // `style(...)` query.
    if let Some(inner) = strip_func_ci(s, "style") {
        return Ok(ContainerCondition::Style(parse_style_query(inner)?));
    }

    // Parenthesized group or size feature.
    if let Some(inner) = strip_outer_parens(s) {
        let inner = inner.trim();
        // Check if it's a nested compound condition (contains top-level `and`/`or`, starts with `not `,
        // starts with `style(`, or starts with `(`).
        if inner.starts_with('(')
            || strip_leading_keyword(inner, "not").is_some()
            || strip_func_ci(inner, "style").is_some()
            || split_top_level_keyword(inner, "and").len() > 1
            || split_top_level_keyword(inner, "or").len() > 1
        {
            return parse_condition(inner);
        }
        return Ok(ContainerCondition::Size(parse_size_feature(inner)?));
    }

    Err(ContainerQueryError::new("unrecognized container condition"))
}

fn parse_style_query(input: &str) -> Result<StyleQuery, ContainerQueryError> {
    let s = input.trim();
    if s.is_empty() {
        return Err(ContainerQueryError::new("empty style() query"));
    }

    let or_parts = split_top_level_keyword(s, "or");
    if or_parts.len() > 1 {
        let mut items = Vec::with_capacity(or_parts.len());
        for part in or_parts {
            items.push(parse_style_query(part)?);
        }
        return Ok(StyleQuery::Or(items));
    }

    let and_parts = split_top_level_keyword(s, "and");
    if and_parts.len() > 1 {
        let mut items = Vec::with_capacity(and_parts.len());
        for part in and_parts {
            items.push(parse_style_query(part)?);
        }
        return Ok(StyleQuery::And(items));
    }

    if let Some(rest) = strip_leading_keyword(s, "not") {
        return Ok(StyleQuery::Not(Box::new(parse_style_query(rest)?)));
    }

    if let Some(inner) = strip_outer_parens(s) {
        return parse_style_query(inner);
    }

    // `prop: value` or `prop`
    if let Some(colon) = s.find(':') {
        let name = s[..colon].trim();
        let val = s[colon + 1..].trim();
        if name.is_empty() {
            return Err(ContainerQueryError::new("empty property name in style()"));
        }
        Ok(StyleQuery::Property {
            name: name.to_string(),
            expected: Some(val.to_string()),
        })
    } else {
        Ok(StyleQuery::Property {
            name: s.to_string(),
            expected: None,
        })
    }
}

fn parse_size_feature(inner: &str) -> Result<SizeFeature, ContainerQueryError> {
    let s = inner.trim();
    if s.is_empty() {
        return Err(ContainerQueryError::new("empty size feature"));
    }

    // Colon syntax: `(min-width: 400px)`, `(orientation: landscape)`, `(aspect-ratio: 16/9)`
    if let Some(colon) = s.find(':') {
        let feat = s[..colon].trim().to_ascii_lowercase();
        let val_str = s[colon + 1..].trim();
        if feat == "orientation" {
            return match val_str.to_ascii_lowercase().as_str() {
                "landscape" => Ok(SizeFeature::Orientation(Orientation::Landscape)),
                "portrait" => Ok(SizeFeature::Orientation(Orientation::Portrait)),
                _ => Err(ContainerQueryError::new("invalid orientation value")),
            };
        }
        let (dim, op) = if let Some(rest) = feat.strip_prefix("min-") {
            let d = SizeDimension::parse(rest)
                .ok_or_else(|| ContainerQueryError::new("unknown min- dimension"))?;
            (d, CompareOp::Ge)
        } else if let Some(rest) = feat.strip_prefix("max-") {
            let d = SizeDimension::parse(rest)
                .ok_or_else(|| ContainerQueryError::new("unknown max- dimension"))?;
            (d, CompareOp::Le)
        } else {
            let d = SizeDimension::parse(&feat)
                .ok_or_else(|| ContainerQueryError::new("unknown size dimension"))?;
            (d, CompareOp::Eq)
        };
        let value = parse_query_value(val_str, dim == SizeDimension::AspectRatio)?;
        return Ok(SizeFeature::Compare { dim, op, value });
    }

    // Range syntax: tokenize around `<`, `<=`, `=`, `>=`, `>`.
    let (operands, ops) = split_range_operators(s);
    match ops.len() {
        0 => {
            let dim = SizeDimension::parse(operands[0])
                .ok_or_else(|| ContainerQueryError::new("unknown boolean size feature"))?;
            Ok(SizeFeature::Boolean(dim))
        }
        1 => {
            let op = ops[0];
            let left = operands[0].trim();
            let right = operands[1].trim();
            if let Some(dim) = SizeDimension::parse(left) {
                let value = parse_query_value(right, dim == SizeDimension::AspectRatio)?;
                Ok(SizeFeature::Compare { dim, op, value })
            } else if let Some(dim) = SizeDimension::parse(right) {
                let value = parse_query_value(left, dim == SizeDimension::AspectRatio)?;
                Ok(SizeFeature::Compare {
                    dim,
                    op: op.flip(),
                    value,
                })
            } else {
                Err(ContainerQueryError::new("missing size dimension in comparison"))
            }
        }
        2 => {
            let op1 = ops[0];
            let op2 = ops[1];
            let valid_dir = (op1.is_ascending() && op2.is_ascending())
                || (op1.is_descending() && op2.is_descending());
            if !valid_dir {
                return Err(ContainerQueryError::new("inconsistent range comparison direction"));
            }
            let dim = SizeDimension::parse(operands[1].trim())
                .ok_or_else(|| ContainerQueryError::new("middle range operand must be a dimension"))?;
            let is_ratio = dim == SizeDimension::AspectRatio;
            let low = parse_query_value(operands[0].trim(), is_ratio)?;
            let high = parse_query_value(operands[2].trim(), is_ratio)?;
            Ok(SizeFeature::Range {
                low,
                low_op: op1,
                dim,
                high_op: op2,
                high,
            })
        }
        _ => Err(ContainerQueryError::new("too many comparison operators in size feature")),
    }
}

fn parse_query_value(s: &str, allow_ratio: bool) -> Result<QueryValue, ContainerQueryError> {
    let t = s.trim();
    if allow_ratio {
        if let Some(slash) = t.find('/') {
            let num = t[..slash]
                .trim()
                .parse::<f32>()
                .map_err(|_| ContainerQueryError::new("invalid ratio numerator"))?;
            let den = t[slash + 1..]
                .trim()
                .parse::<f32>()
                .map_err(|_| ContainerQueryError::new("invalid ratio denominator"))?;
            return Ok(QueryValue::Ratio(num, den));
        }
        if let Ok(v) = t.parse::<f32>() {
            return Ok(QueryValue::Ratio(v, 1.0));
        }
    }
    if let Some((v, unit)) = parse_container_length(t) {
        return Ok(QueryValue::Container(v, unit));
    }
    if let Some(num) = strip_suffix_ci(t, "px") {
        let v = num
            .trim()
            .parse::<f32>()
            .map_err(|_| ContainerQueryError::new("invalid px length"))?;
        return Ok(QueryValue::Px(v));
    }
    if let Some(num) = strip_suffix_ci(t, "rem") {
        let v = num
            .trim()
            .parse::<f32>()
            .map_err(|_| ContainerQueryError::new("invalid rem length"))?;
        return Ok(QueryValue::Rem(v));
    }
    if let Some(num) = strip_suffix_ci(t, "em") {
        let v = num
            .trim()
            .parse::<f32>()
            .map_err(|_| ContainerQueryError::new("invalid em length"))?;
        return Ok(QueryValue::Em(v));
    }
    if let Ok(v) = t.parse::<f32>() {
        if v == 0.0 {
            return Ok(QueryValue::Px(0.0));
        }
    }
    Err(ContainerQueryError::new("invalid length or value in container query"))
}

// ---------------------------------------------------------------------------
// Lexing / string splitting helpers
// ---------------------------------------------------------------------------

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() {
        return None;
    }
    if s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes()) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    if s.len() < suffix.len() {
        return None;
    }
    let split = s.len() - suffix.len();
    if s.as_bytes()[split..].eq_ignore_ascii_case(suffix.as_bytes()) {
        Some(&s[..split])
    } else {
        None
    }
}

fn strip_leading_keyword<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let rest = strip_prefix_ci(s, kw)?;
    if rest.is_empty() {
        return None;
    }
    let first = rest.as_bytes()[0];
    if first.is_ascii_whitespace() || first == b'(' {
        Some(rest.trim_start())
    } else {
        None
    }
}

fn strip_func_ci<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let rest = strip_prefix_ci(s, name)?;
    strip_outer_parens(rest)
}

/// Strips matching outer `(` ... `)` only if they wrap the entire string.
fn strip_outer_parens(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'(' || bytes[bytes.len() - 1] != b')' {
        return None;
    }
    let mut depth = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth = depth.saturating_sub(1);
            if depth == 0 && i + 1 < bytes.len() {
                return None;
            }
        }
    }
    if depth == 0 {
        Some(&s[1..s.len() - 1])
    } else {
        None
    }
}

/// Splits `s` on a top-level (depth 0) case-insensitive keyword (`and` / `or`) surrounded
/// by whitespace or parenthesis boundaries.
fn split_top_level_keyword<'a>(s: &'a str, kw: &str) -> Vec<&'a str> {
    let bytes = s.as_bytes();
    let kw_len = kw.len();
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'(' {
            depth += 1;
            i += 1;
            continue;
        }
        if b == b')' {
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if depth == 0
            && i + kw_len <= bytes.len()
            && bytes[i..i + kw_len].eq_ignore_ascii_case(kw.as_bytes())
        {
            let before_ok = i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b')';
            let after_ok = i + kw_len == bytes.len()
                || bytes[i + kw_len].is_ascii_whitespace()
                || bytes[i + kw_len] == b'(';
            if before_ok && after_ok {
                parts.push(s[start..i].trim());
                i += kw_len;
                start = i;
                continue;
            }
        }
        i += 1;
    }
    parts.push(s[start..].trim());
    parts
}

fn split_range_operators(s: &str) -> (Vec<&str>, Vec<CompareOp>) {
    let bytes = s.as_bytes();
    let mut operands = Vec::new();
    let mut ops = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        let op = if i + 1 < bytes.len() && bytes[i] == b'<' && bytes[i + 1] == b'=' {
            Some((CompareOp::Le, 2))
        } else if i + 1 < bytes.len() && bytes[i] == b'>' && bytes[i + 1] == b'=' {
            Some((CompareOp::Ge, 2))
        } else if bytes[i] == b'<' {
            Some((CompareOp::Lt, 1))
        } else if bytes[i] == b'>' {
            Some((CompareOp::Gt, 1))
        } else if bytes[i] == b'=' {
            Some((CompareOp::Eq, 1))
        } else {
            None
        };

        if let Some((cmp, len)) = op {
            operands.push(s[start..i].trim());
            ops.push(cmp);
            i += len;
            start = i;
        } else {
            i += 1;
        }
    }
    operands.push(s[start..].trim());
    (operands, ops)
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_and_between_size_queries() {
        let q1 = ContainerQuery::parse("@container (width >= 400px)").unwrap();
        let q2 = ContainerQuery::parse("(300px <= inline-size <= 800px)").unwrap();
        let q3 = ContainerQuery::parse("(800px >= width > 300px)").unwrap();

        let small = ContainerContext::new(ContainerType::InlineSize, 250.0, 400.0);
        let mid = ContainerContext::new(ContainerType::InlineSize, 500.0, 400.0);
        let edge_lo = ContainerContext::new(ContainerType::InlineSize, 300.0, 400.0);
        let large = ContainerContext::new(ContainerType::InlineSize, 900.0, 400.0);

        assert!(!small.evaluate(&q1));
        assert!(mid.evaluate(&q1));
        assert!(large.evaluate(&q1));

        assert!(!small.evaluate(&q2));
        assert!(edge_lo.evaluate(&q2));
        assert!(mid.evaluate(&q2));
        assert!(!large.evaluate(&q2));

        assert!(!edge_lo.evaluate(&q3)); // strict `> 300px`
        assert!(mid.evaluate(&q3));
        assert!(!large.evaluate(&q3));
    }

    #[test]
    fn named_ancestor_lookup_skips_unmatched_and_ineligible() {
        // Outer "page" has full Size containment (1000x700).
        // Middle "sidebar" has InlineSize containment (350x600).
        // Inner "card" has Normal containment (200x100) with `--theme: dark`.
        let page = Rc::new(ContainerContext::named("page layout", ContainerType::Size, 1000.0, 700.0));
        let sidebar = Rc::new(
            ContainerContext::named("sidebar", ContainerType::InlineSize, 350.0, 600.0)
                .with_parent(Rc::clone(&page)),
        );
        let card = ContainerContext::named("card", ContainerType::Normal, 200.0, 100.0)
            .with_style("--theme", "dark")
            .with_parent(Rc::clone(&sidebar));

        // Unnamed inline-size query skips Normal `card`, matches `sidebar` (width 350).
        let q_inline = ContainerQuery::parse("(width >= 300px) and (width < 400px)").unwrap();
        assert!(card.evaluate(&q_inline));

        // Unnamed block-size query skips Normal `card` AND InlineSize `sidebar`, matches `page` (height 700).
        let q_block = ContainerQuery::parse("(height >= 650px)").unwrap();
        assert!(card.evaluate(&q_block));

        // Named query `page` finds outer container via multi-name list.
        let q_page = ContainerQuery::parse("@container layout (width >= 900px)").unwrap();
        assert!(card.evaluate(&q_page));

        // Named query `card` with size feature fails because `card` is ContainerType::Normal.
        let q_card_size = ContainerQuery::parse("card (width >= 100px)").unwrap();
        assert!(!card.evaluate(&q_card_size));

        // Named query `card` with style() succeeds because Normal containers are style containers!
        let q_card_style = ContainerQuery::parse("card style(--theme: dark)").unwrap();
        assert!(card.evaluate(&q_card_style));
    }

    #[test]
    fn style_queries_and_boolean_combinators() {
        let ctx = ContainerContext::named("panel", ContainerType::InlineSize, 480.0, 320.0)
            .with_style("--theme", "dark")
            .with_style("--density", "compact");

        let q_both =
            ContainerQuery::parse("@container panel (width >= 400px) and style(--theme: dark)")
                .unwrap();
        assert!(ctx.evaluate(&q_both));

        let q_not = ContainerQuery::parse("not (width < 400px)").unwrap();
        assert!(ctx.evaluate(&q_not));

        let q_or =
            ContainerQuery::parse("style(--theme: light) or style((--theme: dark) and (--density: compact))")
                .unwrap();
        assert!(ctx.evaluate(&q_or));

        let q_style_not = ContainerQuery::parse("style(not (--theme: light))").unwrap();
        assert!(ctx.evaluate(&q_style_not));

        let q_presence = ContainerQuery::parse("style(--density)").unwrap();
        assert!(ctx.evaluate(&q_presence));

        let q_missing = ContainerQuery::parse("style(--nonexistent)").unwrap();
        assert!(!ctx.evaluate(&q_missing));
    }

    #[test]
    fn legacy_min_max_aspect_ratio_and_orientation() {
        let ctx = ContainerContext::new(ContainerType::Size, 800.0, 450.0);

        let q_min_max =
            ContainerQuery::parse("(min-width: 600px) and (max-width: 900px)").unwrap();
        assert!(ctx.evaluate(&q_min_max));

        let q_ratio = ContainerQuery::parse("(aspect-ratio >= 16/9)").unwrap();
        assert!(ctx.evaluate(&q_ratio)); // 800/450 == 16/9

        let q_orient = ContainerQuery::parse("(orientation: landscape)").unwrap();
        assert!(ctx.evaluate(&q_orient));

        let q_portrait = ContainerQuery::parse("(orientation: portrait)").unwrap();
        assert!(!ctx.evaluate(&q_portrait));
    }

    #[test]
    fn container_query_units_resolution_and_vertical_writing_mode() {
        // Outer Size container: 1000x500
        let outer = Rc::new(ContainerContext::new(ContainerType::Size, 1000.0, 500.0));
        // Inner InlineSize container: 400x200
        let inner = ContainerContext::new(ContainerType::InlineSize, 400.0, 200.0)
            .with_parent(Rc::clone(&outer));

        // cqw & cqi resolve against `inner` (InlineSize: width=400).
        assert_eq!(inner.resolve_length("50cqw"), Some(200.0));
        assert_eq!(inner.resolve_length("25cqi"), Some(100.0));

        // cqh, cqb, cqmin, cqmax require ContainerType::Size -> skip `inner`, resolve against `outer` (1000x500).
        assert_eq!(inner.resolve_length("10cqh"), Some(50.0));
        assert_eq!(inner.resolve_length("20cqb"), Some(100.0));
        assert_eq!(inner.resolve_length("10cqmin"), Some(50.0)); // min(1000, 500) * 0.1
        assert_eq!(inner.resolve_length("10cqmax"), Some(100.0)); // max(1000, 500) * 0.1

        // Vertical writing mode swaps inline-size (height=600) and block-size (width=300).
        let vert = ContainerContext::new(ContainerType::Size, 300.0, 600.0)
            .with_writing_mode(WritingMode::VerticalRl);
        assert_eq!(vert.resolve_length("50cqi"), Some(300.0)); // 50% of height=600
        assert_eq!(vert.resolve_length("50cqb"), Some(150.0)); // 50% of width=300
        assert_eq!(vert.resolve_length("50cqw"), Some(150.0)); // physical width=300
        assert_eq!(vert.resolve_length("50cqh"), Some(300.0)); // physical height=600

        // Fallback to viewport when no container qualifies.
        let normal = ContainerContext::new(ContainerType::Normal, 200.0, 100.0);
        assert_eq!(normal.resolve_length("50cqw"), None);
        assert_eq!(
            normal.resolve_unit_with_fallback(50.0, ContainerUnit::Cqw, (1280.0, 720.0)),
            640.0
        );
    }

    #[test]
    fn evaluate_ancestors_skips_self() {
        let parent = Rc::new(ContainerContext::named("outer", ContainerType::InlineSize, 600.0, 400.0));
        let child = ContainerContext::named("outer", ContainerType::InlineSize, 200.0, 400.0)
            .with_parent(parent);

        let q = ContainerQuery::parse("@container outer (width >= 500px)").unwrap();
        // Starting at `child`, `evaluate` checks `child` first (200 < 500 -> false).
        assert!(!child.evaluate(&q));
        // `evaluate_ancestors` skips `child` and checks `parent` (600 >= 500 -> true).
        assert!(child.evaluate_ancestors(&q));
    }

    #[test]
    fn em_rem_reversed_operands_and_parse_errors() {
        let ctx = ContainerContext::new(ContainerType::InlineSize, 480.0, 300.0)
            .with_font_sizes(20.0, 16.0);

        // 24em * 20px = 480px; 30rem * 16px = 480px.
        let q_em = ContainerQuery::parse("(24em <= inline-size)").unwrap();
        let q_rem = ContainerQuery::parse("(width = 30rem)").unwrap();
        assert!(ctx.evaluate(&q_em));
        assert!(ctx.evaluate(&q_rem));

        // Invalid queries return Err.
        assert!(ContainerQuery::parse("").is_err());
        assert!(ContainerQuery::parse("(300px <= width >= 500px)").is_err());
    }
}
