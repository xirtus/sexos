// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc` ECMAScript Standard Library & Web Platform Core Builtins
//! for Kaleidoscope (`sex-js`).
//!
//! Provides:
//! - [`JsVal`] / [`JsObject`] / [`PropertyDescriptor`]: Dynamic ECMAScript value model
//!   and `Object` builtins (`define_property`, `get_own_property_descriptor`, `assign`,
//!   `keys`, `values`, `entries`, `from_entries`, `freeze`, `seal`, `is_frozen`, `is_sealed`).
//! - `Array.prototype` suite: `map`, `filter`, `reduce`, `reduce_right`, `flat`, `flat_map`,
//!   `find`, `find_index`, `some`, `every`, `includes` (`SameValueZero`), `slice`, `splice`,
//!   and a spec-compliant stable **TimSort** (`array_sort`).
//! - `String.prototype` Unicode methods: UTF-16 code-unit aware `slice`, `substring`,
//!   `split`, `trim`/`trim_start`/`trim_end`, `pad_start`/`pad_end`, `replace_all`,
//!   `starts_with`/`ends_with`/`includes`, `at`.
//! - Full RFC 8259 `JSON.parse` (surrogate pairs, depth limit `MAX_JSON_DEPTH = 128`,
//!   `reviver`) and `JSON.stringify` (cycle detection `TypeError`, `replacer`, `space`).
//! - Web Platform Core Builtins:
//!   - [`Url`] & [`UrlSearchParams`] (WHATWG URL parsing, resolution, percent-encoding).
//!   - [`TextEncoder`] / [`TextDecoder`] (UTF-8 with `U+FFFD` replacement & fatal mode).
//!   - [`base64_encode`] (`btoa`) / [`base64_decode`] (`atob`).
//!   - [`structured_clone`] & [`structured_clone_heap`] (cycle-safe deep clone, rejecting `Symbol`).
//!   - [`JsDate`] (UTC epoch ms <-> ISO-8601 with Howard Hinnant civil calendar math).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt;

// ============================================================================
// Pure-core float helpers (no_std safe — no libm/std dependency)
// ============================================================================

#[inline]
fn f64_abs(x: f64) -> f64 {
    f64::from_bits(x.to_bits() & 0x7FFF_FFFF_FFFF_FFFF)
}

#[inline]
fn f64_trunc(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let abs = f64_abs(x);
    if abs >= 4_503_599_627_370_496.0 {
        // 2^52: already an exact integer
        return x;
    }
    let i = x as i64;
    if i == 0 && x.is_sign_negative() {
        -0.0
    } else {
        i as f64
    }
}

#[inline]
fn f64_floor(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let t = f64_trunc(x);
    if x < t {
        t - 1.0
    } else {
        t
    }
}

// ============================================================================
// Error & Dynamic Value Model
// ============================================================================

/// ECMAScript / Web Platform runtime error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsError {
    TypeError(String),
    RangeError(String),
    SyntaxError(String),
    DataCloneError(String),
    UriError(String),
}

impl fmt::Display for JsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JsError::TypeError(msg) => write!(f, "TypeError: {}", msg),
            JsError::RangeError(msg) => write!(f, "RangeError: {}", msg),
            JsError::SyntaxError(msg) => write!(f, "SyntaxError: {}", msg),
            JsError::DataCloneError(msg) => write!(f, "DataCloneError: {}", msg),
            JsError::UriError(msg) => write!(f, "URIError: {}", msg),
        }
    }
}

/// Dynamic ECMAScript value model.
#[derive(Clone, Debug, PartialEq)]
pub enum JsVal {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    BigInt(i128),
    Str(String),
    Symbol(u64, String),
    Array(Vec<JsVal>),
    Object(JsObject),
}

impl JsVal {
    /// ECMAScript `SameValue(x, y)` (ES2022 §7.2.10):
    /// `NaN` equals `NaN`, `+0.0` does NOT equal `-0.0`.
    pub fn same_value(&self, other: &JsVal) -> bool {
        match (self, other) {
            (JsVal::Undefined, JsVal::Undefined) => true,
            (JsVal::Null, JsVal::Null) => true,
            (JsVal::Bool(a), JsVal::Bool(b)) => a == b,
            (JsVal::Number(a), JsVal::Number(b)) => {
                if a.is_nan() && b.is_nan() {
                    true
                } else {
                    a.to_bits() == b.to_bits()
                }
            }
            (JsVal::BigInt(a), JsVal::BigInt(b)) => a == b,
            (JsVal::Str(a), JsVal::Str(b)) => a == b,
            (JsVal::Symbol(a, _), JsVal::Symbol(b, _)) => a == b,
            (JsVal::Array(a), JsVal::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.same_value(y))
            }
            (JsVal::Object(a), JsVal::Object(b)) => {
                if a.id != 0 && b.id != 0 {
                    a.id == b.id
                } else {
                    a == b
                }
            }
            _ => false,
        }
    }

    /// ECMAScript `SameValueZero(x, y)` (ES2022 §7.2.11):
    /// `NaN` equals `NaN`, `+0.0` equals `-0.0`.
    pub fn same_value_zero(&self, other: &JsVal) -> bool {
        match (self, other) {
            (JsVal::Number(a), JsVal::Number(b)) => {
                if a.is_nan() && b.is_nan() {
                    true
                } else {
                    a == b
                }
            }
            _ => self.same_value(other),
        }
    }

    /// ECMAScript `IsStrictlyEqual(x, y)` (`===`):
    /// `NaN` never equals `NaN`, `+0.0` equals `-0.0`.
    pub fn strict_eq(&self, other: &JsVal) -> bool {
        match (self, other) {
            (JsVal::Number(a), JsVal::Number(b)) => {
                if a.is_nan() || b.is_nan() {
                    false
                } else {
                    a == b
                }
            }
            _ => self.same_value(other),
        }
    }

    /// ECMAScript `ToBoolean` (ES2022 §7.1.2).
    pub fn is_truthy(&self) -> bool {
        match self {
            JsVal::Undefined | JsVal::Null => false,
            JsVal::Bool(b) => *b,
            JsVal::Number(n) => !n.is_nan() && *n != 0.0,
            JsVal::BigInt(n) => *n != 0,
            JsVal::Str(s) => !s.is_empty(),
            JsVal::Symbol(_, _) | JsVal::Array(_) | JsVal::Object(_) => true,
        }
    }

    /// ECMAScript `typeof` operator string.
    pub fn type_of(&self) -> &'static str {
        match self {
            JsVal::Undefined => "undefined",
            JsVal::Null => "object",
            JsVal::Bool(_) => "boolean",
            JsVal::Number(_) => "number",
            JsVal::BigInt(_) => "bigint",
            JsVal::Str(_) => "string",
            JsVal::Symbol(_, _) => "symbol",
            JsVal::Array(_) | JsVal::Object(_) => "object",
        }
    }

    /// ECMAScript `ToString` conversion.
    pub fn to_js_string(&self) -> String {
        match self {
            JsVal::Undefined => String::from("undefined"),
            JsVal::Null => String::from("null"),
            JsVal::Bool(true) => String::from("true"),
            JsVal::Bool(false) => String::from("false"),
            JsVal::Number(n) => format_js_number(*n),
            JsVal::BigInt(n) => format!("{}", n),
            JsVal::Str(s) => s.clone(),
            JsVal::Symbol(_, desc) => format!("Symbol({})", desc),
            JsVal::Array(items) => {
                let mut out = String::new();
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    match item {
                        JsVal::Undefined | JsVal::Null => {}
                        other => out.push_str(&other.to_js_string()),
                    }
                }
                out
            }
            JsVal::Object(_) => String::from("[object Object]"),
        }
    }

    /// ECMAScript `ToNumber` conversion for primitives.
    pub fn to_number(&self) -> f64 {
        match self {
            JsVal::Undefined => f64::NAN,
            JsVal::Null => 0.0,
            JsVal::Bool(true) => 1.0,
            JsVal::Bool(false) => 0.0,
            JsVal::Number(n) => *n,
            JsVal::BigInt(n) => *n as f64,
            JsVal::Str(s) => {
                let trimmed = str_trim(s);
                if trimmed.is_empty() {
                    0.0
                } else if trimmed == "Infinity" || trimmed == "+Infinity" {
                    f64::INFINITY
                } else if trimmed == "-Infinity" {
                    f64::NEG_INFINITY
                } else {
                    trimmed.parse::<f64>().unwrap_or(f64::NAN)
                }
            }
            JsVal::Symbol(_, _) | JsVal::Array(_) | JsVal::Object(_) => f64::NAN,
        }
    }
}

/// Format an `f64` according to ECMAScript `Number::toString`.
pub fn format_js_number(n: f64) -> String {
    if n.is_nan() {
        return String::from("NaN");
    }
    if n == 0.0 {
        return String::from("0");
    }
    if n.is_infinite() {
        return if n.is_sign_negative() {
            String::from("-Infinity")
        } else {
            String::from("Infinity")
        };
    }
    if f64_trunc(n) == n && f64_abs(n) < 1e15 {
        return format!("{}", n as i64);
    }
    format!("{}", n)
}

// ============================================================================
// Object Builtins & Property Descriptors (ES2022 §10.1.6 / §20.1.2)
// ============================================================================

/// ECMAScript Data Property Descriptor.
#[derive(Clone, Debug, PartialEq)]
pub struct PropertyDescriptor {
    pub value: JsVal,
    pub writable: bool,
    pub enumerable: bool,
    pub configurable: bool,
}

impl PropertyDescriptor {
    /// Standard mutable, enumerable, configurable data descriptor.
    pub fn data(value: JsVal) -> Self {
        Self {
            value,
            writable: true,
            enumerable: true,
            configurable: true,
        }
    }

    /// Read-only, non-configurable, enumerable data descriptor.
    pub fn readonly(value: JsVal) -> Self {
        Self {
            value,
            writable: false,
            enumerable: true,
            configurable: false,
        }
    }

    /// Default `Object.defineProperty` descriptor (all booleans default to `false`).
    pub fn default_defined(value: JsVal) -> Self {
        Self {
            value,
            writable: false,
            enumerable: false,
            configurable: false,
        }
    }
}

/// ECMAScript ordinary object with insertion-ordered properties, descriptors,
/// extensibility flag, and optional object identity for cycle detection.
#[derive(Clone, Debug, PartialEq)]
pub struct JsObject {
    /// Optional non-zero identity ID used by cycle detection in `JSON.stringify`
    /// and `SameValue` reference checks. `0` indicates an anonymous value object.
    pub id: u64,
    properties: Vec<(String, PropertyDescriptor)>,
    extensible: bool,
}

impl Default for JsObject {
    fn default() -> Self {
        Self::new()
    }
}

impl JsObject {
    pub fn new() -> Self {
        Self {
            id: 0,
            properties: Vec::new(),
            extensible: true,
        }
    }

    pub fn with_id(id: u64) -> Self {
        Self {
            id,
            properties: Vec::new(),
            extensible: true,
        }
    }

    pub fn is_extensible(&self) -> bool {
        self.extensible
    }

    pub fn prevent_extensions(&mut self) {
        self.extensible = false;
    }

    pub fn len(&self) -> usize {
        self.properties.len()
    }

    pub fn is_empty(&self) -> bool {
        self.properties.is_empty()
    }

    /// Get property value if present.
    pub fn get(&self, key: &str) -> Option<&JsVal> {
        self.properties
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, d)| &d.value)
    }

    /// Check whether object has own property `key`.
    pub fn has_own(&self, key: &str) -> bool {
        self.properties.iter().any(|(k, _)| k == key)
    }

    /// Set property value respecting `writable` and `extensible` invariants.
    pub fn set(&mut self, key: impl Into<String>, value: JsVal) -> Result<(), JsError> {
        let key_str = key.into();
        if let Some((_, desc)) = self.properties.iter_mut().find(|(k, _)| *k == key_str) {
            if !desc.writable {
                return Err(JsError::TypeError(format!(
                    "Cannot assign to read only property '{}'",
                    key_str
                )));
            }
            desc.value = value;
            return Ok(());
        }
        if !self.extensible {
            return Err(JsError::TypeError(format!(
                "Cannot add property '{}', object is not extensible",
                key_str
            )));
        }
        self.properties
            .push((key_str, PropertyDescriptor::data(value)));
        Ok(())
    }

    /// Delete own property (strict mode semantics: returns `TypeError` if non-configurable).
    pub fn delete(&mut self, key: &str) -> Result<bool, JsError> {
        if let Some(pos) = self.properties.iter().position(|(k, _)| k == key) {
            if !self.properties[pos].1.configurable {
                return Err(JsError::TypeError(format!(
                    "Cannot delete property '{}' of object",
                    key
                )));
            }
            self.properties.remove(pos);
            Ok(true)
        } else {
            Ok(true)
        }
    }

    /// Return own property indices in ECMAScript `OrdinaryOwnPropertyKeys` order:
    /// 1. Array index keys (`0 <= n < 2^32 - 1`) in ascending numeric order
    /// 2. Other string keys in chronological insertion order
    fn ordered_property_indices(&self, enumerable_only: bool) -> Vec<usize> {
        let mut array_indices: Vec<(u32, usize)> = Vec::new();
        let mut string_indices: Vec<usize> = Vec::new();
        for (idx, (k, d)) in self.properties.iter().enumerate() {
            if enumerable_only && !d.enumerable {
                continue;
            }
            if let Some(arr_idx) = parse_canonical_array_index(k) {
                array_indices.push((arr_idx, idx));
            } else {
                string_indices.push(idx);
            }
        }
        array_indices.sort_by_key(|&(n, _)| n);
        let mut result = Vec::with_capacity(array_indices.len() + string_indices.len());
        for (_, idx) in array_indices {
            result.push(idx);
        }
        result.extend(string_indices);
        result
    }
}

/// Parses a canonical ECMAScript array index (`0..=u32::MAX - 1`, no leading zeros except `"0"`).
fn parse_canonical_array_index(s: &str) -> Option<u32> {
    if s.is_empty() || (s.len() > 1 && s.as_bytes()[0] == b'0') {
        return None;
    }
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val = s.parse::<u32>().ok()?;
    if val == u32::MAX {
        None
    } else {
        Some(val)
    }
}

/// `Object.defineProperty(obj, key, descriptor)` enforcing ES2022 §10.1.6.3 invariants.
pub fn define_property(
    obj: &mut JsObject,
    key: &str,
    desc: PropertyDescriptor,
) -> Result<(), JsError> {
    if let Some((_, current)) = obj.properties.iter_mut().find(|(k, _)| k == key) {
        if !current.configurable {
            if desc.configurable {
                return Err(JsError::TypeError(format!(
                    "Cannot redefine property '{}': configurable cannot become true",
                    key
                )));
            }
            if desc.enumerable != current.enumerable {
                return Err(JsError::TypeError(format!(
                    "Cannot redefine property '{}': enumerable cannot change",
                    key
                )));
            }
            if !current.writable {
                if desc.writable {
                    return Err(JsError::TypeError(format!(
                        "Cannot redefine property '{}': writable cannot become true",
                        key
                    )));
                }
                if !desc.value.same_value(&current.value) {
                    return Err(JsError::TypeError(format!(
                        "Cannot redefine non-writable property '{}'",
                        key
                    )));
                }
            }
        }
        *current = desc;
        return Ok(());
    }
    if !obj.extensible {
        return Err(JsError::TypeError(format!(
            "Cannot define property '{}', object is not extensible",
            key
        )));
    }
    obj.properties.push((String::from(key), desc));
    Ok(())
}

/// `Object.getOwnPropertyDescriptor(obj, key)`.
pub fn get_own_property_descriptor(obj: &JsObject, key: &str) -> Option<PropertyDescriptor> {
    obj.properties
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, d)| d.clone())
}

/// `Object.assign(target, ...sources)` — copies enumerable own properties in spec key order.
pub fn object_assign(target: &mut JsObject, sources: &[&JsObject]) -> Result<(), JsError> {
    for src in sources {
        let indices = src.ordered_property_indices(true);
        for idx in indices {
            let (k, d) = &src.properties[idx];
            target.set(k.clone(), d.value.clone())?;
        }
    }
    Ok(())
}

/// `Object.keys(obj)` — enumerable own keys in ECMAScript property order.
pub fn object_keys(obj: &JsObject) -> Vec<String> {
    obj.ordered_property_indices(true)
        .into_iter()
        .map(|idx| obj.properties[idx].0.clone())
        .collect()
}

/// `Object.values(obj)` — enumerable own values in ECMAScript property order.
pub fn object_values(obj: &JsObject) -> Vec<JsVal> {
    obj.ordered_property_indices(true)
        .into_iter()
        .map(|idx| obj.properties[idx].1.value.clone())
        .collect()
}

/// `Object.entries(obj)` — enumerable own `(key, value)` pairs in ECMAScript property order.
pub fn object_entries(obj: &JsObject) -> Vec<(String, JsVal)> {
    obj.ordered_property_indices(true)
        .into_iter()
        .map(|idx| {
            let (k, d) = &obj.properties[idx];
            (k.clone(), d.value.clone())
        })
        .collect()
}

/// `Object.fromEntries(entries)`.
pub fn object_from_entries(entries: &[(String, JsVal)]) -> JsObject {
    let mut obj = JsObject::new();
    for (k, v) in entries {
        let _ = obj.set(k.clone(), v.clone());
    }
    obj
}

/// `Object.freeze(obj)` — prevents extensions and marks all own properties non-writable & non-configurable.
pub fn object_freeze(obj: &mut JsObject) {
    obj.extensible = false;
    for (_, d) in &mut obj.properties {
        d.writable = false;
        d.configurable = false;
    }
}

/// `Object.seal(obj)` — prevents extensions and marks all own properties non-configurable.
pub fn object_seal(obj: &mut JsObject) {
    obj.extensible = false;
    for (_, d) in &mut obj.properties {
        d.configurable = false;
    }
}

/// `Object.isFrozen(obj)`.
pub fn object_is_frozen(obj: &JsObject) -> bool {
    !obj.extensible
        && obj
            .properties
            .iter()
            .all(|(_, d)| !d.configurable && !d.writable)
}

/// `Object.isSealed(obj)`.
pub fn object_is_sealed(obj: &JsObject) -> bool {
    !obj.extensible && obj.properties.iter().all(|(_, d)| !d.configurable)
}

// ============================================================================
// Array.prototype Suite & Stable TimSort (ES2019+)
// ============================================================================

/// `Array.prototype.map`.
pub fn array_map<F>(arr: &[JsVal], mut f: F) -> Vec<JsVal>
where
    F: FnMut(&JsVal, usize) -> JsVal,
{
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        out.push(f(item, i));
    }
    out
}

/// `Array.prototype.filter`.
pub fn array_filter<F>(arr: &[JsVal], mut f: F) -> Vec<JsVal>
where
    F: FnMut(&JsVal, usize) -> bool,
{
    let mut out = Vec::new();
    for (i, item) in arr.iter().enumerate() {
        if f(item, i) {
            out.push(item.clone());
        }
    }
    out
}

/// `Array.prototype.reduce`.
pub fn array_reduce<F>(
    arr: &[JsVal],
    initial: Option<JsVal>,
    mut f: F,
) -> Result<JsVal, JsError>
where
    F: FnMut(JsVal, &JsVal, usize) -> JsVal,
{
    let (mut acc, start) = match initial {
        Some(init) => (init, 0),
        None => {
            if arr.is_empty() {
                return Err(JsError::TypeError(String::from(
                    "Reduce of empty array with no initial value",
                )));
            }
            (arr[0].clone(), 1)
        }
    };
    for (i, item) in arr.iter().enumerate().skip(start) {
        acc = f(acc, item, i);
    }
    Ok(acc)
}

/// `Array.prototype.reduceRight`.
pub fn array_reduce_right<F>(
    arr: &[JsVal],
    initial: Option<JsVal>,
    mut f: F,
) -> Result<JsVal, JsError>
where
    F: FnMut(JsVal, &JsVal, usize) -> JsVal,
{
    let (mut acc, end) = match initial {
        Some(init) => (init, arr.len()),
        None => {
            if arr.is_empty() {
                return Err(JsError::TypeError(String::from(
                    "Reduce of empty array with no initial value",
                )));
            }
            (arr[arr.len() - 1].clone(), arr.len() - 1)
        }
    };
    for i in (0..end).rev() {
        acc = f(acc, &arr[i], i);
    }
    Ok(acc)
}

/// `Array.prototype.flat(depth)`.
pub fn array_flat(arr: &[JsVal], depth: usize) -> Vec<JsVal> {
    let mut out = Vec::new();
    flatten_into(arr, depth, &mut out);
    out
}

fn flatten_into(arr: &[JsVal], depth: usize, out: &mut Vec<JsVal>) {
    for item in arr {
        if depth > 0 {
            if let JsVal::Array(inner) = item {
                flatten_into(inner, depth - 1, out);
                continue;
            }
        }
        out.push(item.clone());
    }
}

/// `Array.prototype.flatMap`.
pub fn array_flat_map<F>(arr: &[JsVal], mut f: F) -> Vec<JsVal>
where
    F: FnMut(&JsVal, usize) -> JsVal,
{
    let mut out = Vec::new();
    for (i, item) in arr.iter().enumerate() {
        match f(item, i) {
            JsVal::Array(inner) => out.extend(inner),
            other => out.push(other),
        }
    }
    out
}

/// `Array.prototype.find`.
pub fn array_find<F>(arr: &[JsVal], mut f: F) -> Option<JsVal>
where
    F: FnMut(&JsVal, usize) -> bool,
{
    for (i, item) in arr.iter().enumerate() {
        if f(item, i) {
            return Some(item.clone());
        }
    }
    None
}

/// `Array.prototype.findIndex` (returns `-1` if not found).
pub fn array_find_index<F>(arr: &[JsVal], mut f: F) -> isize
where
    F: FnMut(&JsVal, usize) -> bool,
{
    for (i, item) in arr.iter().enumerate() {
        if f(item, i) {
            return i as isize;
        }
    }
    -1
}

/// `Array.prototype.some`.
pub fn array_some<F>(arr: &[JsVal], mut f: F) -> bool
where
    F: FnMut(&JsVal, usize) -> bool,
{
    for (i, item) in arr.iter().enumerate() {
        if f(item, i) {
            return true;
        }
    }
    false
}

/// `Array.prototype.every`.
pub fn array_every<F>(arr: &[JsVal], mut f: F) -> bool
where
    F: FnMut(&JsVal, usize) -> bool,
{
    for (i, item) in arr.iter().enumerate() {
        if !f(item, i) {
            return false;
        }
    }
    true
}

/// `Array.prototype.includes(searchElement, fromIndex)` using `SameValueZero`.
pub fn array_includes(arr: &[JsVal], search: &JsVal, from_index: isize) -> bool {
    let len = arr.len();
    if len == 0 {
        return false;
    }
    let start = resolve_index(from_index, len);
    if start >= len {
        return false;
    }
    for item in &arr[start..] {
        if item.same_value_zero(search) {
            return true;
        }
    }
    false
}

/// `Array.prototype.slice(start, end)`.
pub fn array_slice(arr: &[JsVal], start: Option<isize>, end: Option<isize>) -> Vec<JsVal> {
    let len = arr.len();
    let s = start.map_or(0, |i| resolve_index(i, len));
    let e = end.map_or(len, |i| resolve_index(i, len));
    if s >= e || s >= len {
        return Vec::new();
    }
    arr[s..e].to_vec()
}

/// `Array.prototype.splice(start, deleteCount, ...items)`.
pub fn array_splice(
    arr: &mut Vec<JsVal>,
    start: isize,
    delete_count: Option<usize>,
    items: Vec<JsVal>,
) -> Vec<JsVal> {
    let len = arr.len();
    let actual_start = resolve_index(start, len);
    let max_del = len.saturating_sub(actual_start);
    let actual_del = match delete_count {
        Some(dc) => dc.min(max_del),
        None => max_del,
    };
    arr.splice(actual_start..(actual_start + actual_del), items)
        .collect()
}

#[inline]
fn resolve_index(index: isize, len: usize) -> usize {
    if index < 0 {
        let offset = (-index) as usize;
        len.saturating_sub(offset)
    } else {
        (index as usize).min(len)
    }
}

/// Default ECMAScript `Array.prototype.sort` comparator:
/// `Undefined` elements are sorted to the end; all other values are compared by
/// UTF-16 code unit order of their `ToString()` representation.
pub fn default_js_compare(a: &JsVal, b: &JsVal) -> Ordering {
    match (a, b) {
        (JsVal::Undefined, JsVal::Undefined) => Ordering::Equal,
        (JsVal::Undefined, _) => Ordering::Greater,
        (_, JsVal::Undefined) => Ordering::Less,
        _ => {
            let sa = a.to_js_string();
            let sb = b.to_js_string();
            sa.encode_utf16().cmp(sb.encode_utf16())
        }
    }
}

/// Stable `Array.prototype.sort` using a pure-Rust **TimSort** (ES2019+ stability guarantee).
pub fn array_sort<F>(arr: &mut [JsVal], mut compare: F)
where
    F: FnMut(&JsVal, &JsVal) -> Ordering,
{
    timsort(arr, &mut compare);
}

/// Stable `Array.prototype.sort()` with default ECMAScript lexicographic UTF-16 comparator.
pub fn array_sort_default(arr: &mut [JsVal]) {
    timsort(arr, &mut default_js_compare);
}

const TIMSORT_MIN_MERGE: usize = 32;

fn timsort_min_run(mut n: usize) -> usize {
    let mut r = 0usize;
    while n >= TIMSORT_MIN_MERGE {
        r |= n & 1;
        n >>= 1;
    }
    n + r
}

#[derive(Clone, Copy)]
struct Run {
    start: usize,
    len: usize,
}

/// Stable TimSort over any `Clone` slice.
fn timsort<T, F>(slice: &mut [T], cmp: &mut F)
where
    T: Clone,
    F: FnMut(&T, &T) -> Ordering,
{
    let n = slice.len();
    if n < 2 {
        return;
    }
    if n < TIMSORT_MIN_MERGE {
        let init_run = count_run_and_make_ascending(slice, 0, n, cmp);
        binary_insertion_sort(slice, 0, n, init_run, cmp);
        return;
    }

    let min_run = timsort_min_run(n);
    let mut runs: Vec<Run> = Vec::new();
    let mut lo = 0usize;
    let mut remaining = n;

    while remaining > 0 {
        let mut run_len = count_run_and_make_ascending(slice, lo, n, cmp);
        if run_len < min_run {
            let force = remaining.min(min_run);
            binary_insertion_sort(slice, lo, lo + force, lo + run_len, cmp);
            run_len = force;
        }
        runs.push(Run {
            start: lo,
            len: run_len,
        });
        merge_collapse(slice, &mut runs, cmp);
        lo += run_len;
        remaining -= run_len;
    }

    merge_force_collapse(slice, &mut runs, cmp);
}

/// Identifies a natural ascending or strictly-descending run starting at `lo`.
/// Strictly-descending runs are reversed in place (strict `<` preserves stability!).
fn count_run_and_make_ascending<T, F>(slice: &mut [T], lo: usize, hi: usize, cmp: &mut F) -> usize
where
    F: FnMut(&T, &T) -> Ordering,
{
    let mut run_hi = lo + 1;
    if run_hi == hi {
        return 1;
    }
    if cmp(&slice[run_hi], &slice[lo]) == Ordering::Less {
        // Strictly descending run
        run_hi += 1;
        while run_hi < hi && cmp(&slice[run_hi], &slice[run_hi - 1]) == Ordering::Less {
            run_hi += 1;
        }
        slice[lo..run_hi].reverse();
    } else {
        // Non-decreasing run
        run_hi += 1;
        while run_hi < hi && cmp(&slice[run_hi], &slice[run_hi - 1]) != Ordering::Less {
            run_hi += 1;
        }
    }
    run_hi - lo
}

/// Stable binary insertion sort extending `slice[lo..start]` to `slice[lo..hi]`.
fn binary_insertion_sort<T, F>(
    slice: &mut [T],
    lo: usize,
    hi: usize,
    mut start: usize,
    cmp: &mut F,
) where
    F: FnMut(&T, &T) -> Ordering,
{
    if start == lo {
        start += 1;
    }
    for i in start..hi {
        let mut left = lo;
        let mut right = i;
        while left < right {
            let mid = left + (right - left) / 2;
            if cmp(&slice[i], &slice[mid]) == Ordering::Less {
                right = mid;
            } else {
                // Equal elements go to the right of existing elements => stable!
                left = mid + 1;
            }
        }
        slice[left..=i].rotate_right(1);
    }
}

fn merge_collapse<T, F>(slice: &mut [T], runs: &mut Vec<Run>, cmp: &mut F)
where
    T: Clone,
    F: FnMut(&T, &T) -> Ordering,
{
    while runs.len() > 1 {
        let mut n = runs.len() - 2;
        let cond1 = n > 0 && runs[n - 1].len <= runs[n].len + runs[n + 1].len;
        let cond2 = n > 1 && runs[n - 2].len <= runs[n - 1].len + runs[n].len;
        if cond1 || cond2 {
            if runs[n - 1].len < runs[n + 1].len {
                n -= 1;
            }
            merge_at(slice, runs, n, cmp);
        } else if runs[n].len <= runs[n + 1].len {
            merge_at(slice, runs, n, cmp);
        } else {
            break;
        }
    }
}

fn merge_force_collapse<T, F>(slice: &mut [T], runs: &mut Vec<Run>, cmp: &mut F)
where
    T: Clone,
    F: FnMut(&T, &T) -> Ordering,
{
    while runs.len() > 1 {
        let mut n = runs.len() - 2;
        if n > 0 && runs[n - 1].len < runs[n + 1].len {
            n -= 1;
        }
        merge_at(slice, runs, n, cmp);
    }
}

fn merge_at<T, F>(slice: &mut [T], runs: &mut Vec<Run>, i: usize, cmp: &mut F)
where
    T: Clone,
    F: FnMut(&T, &T) -> Ordering,
{
    let run1 = runs[i];
    let run2 = runs[i + 1];
    runs[i] = Run {
        start: run1.start,
        len: run1.len + run2.len,
    };
    runs.remove(i + 1);
    stable_merge(slice, run1.start, run1.len, run2.len, cmp);
}

fn stable_merge<T, F>(
    slice: &mut [T],
    start: usize,
    left_len: usize,
    right_len: usize,
    cmp: &mut F,
) where
    T: Clone,
    F: FnMut(&T, &T) -> Ordering,
{
    let mid = start + left_len;
    let end = mid + right_len;
    if left_len <= right_len {
        let left_buf: Vec<T> = slice[start..mid].to_vec();
        let mut li = 0usize;
        let mut ri = mid;
        let mut dst = start;
        while li < left_buf.len() && ri < end {
            if cmp(&slice[ri], &left_buf[li]) == Ordering::Less {
                slice[dst] = slice[ri].clone();
                ri += 1;
            } else {
                slice[dst] = left_buf[li].clone();
                li += 1;
            }
            dst += 1;
        }
        while li < left_buf.len() {
            slice[dst] = left_buf[li].clone();
            li += 1;
            dst += 1;
        }
    } else {
        let right_buf: Vec<T> = slice[mid..end].to_vec();
        let mut li = mid;
        let mut ri = right_buf.len();
        let mut dst = end;
        while li > start && ri > 0 {
            dst -= 1;
            if cmp(&right_buf[ri - 1], &slice[li - 1]) == Ordering::Less {
                li -= 1;
                slice[dst] = slice[li].clone();
            } else {
                ri -= 1;
                slice[dst] = right_buf[ri].clone();
            }
        }
        while ri > 0 {
            dst -= 1;
            ri -= 1;
            slice[dst] = right_buf[ri].clone();
        }
    }
}

// ============================================================================
// String.prototype Unicode & UTF-16 Methods (ES2022 §22.1.3)
// ============================================================================

/// Returns the ECMAScript `.length` (number of UTF-16 code units).
pub fn str_utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Returns the UTF-16 code unit at `index` (`String.prototype.charCodeAt`).
pub fn str_char_code_at(s: &str, index: usize) -> Option<u16> {
    s.encode_utf16().nth(index)
}

/// Returns the Unicode code point at UTF-16 code unit offset `index` (`String.prototype.codePointAt`).
pub fn str_code_point_at(s: &str, index: usize) -> Option<u32> {
    let mut pos = 0usize;
    for ch in s.chars() {
        let len16 = ch.len_utf16();
        if index == pos {
            return Some(ch as u32);
        }
        if len16 == 2 && index == pos + 1 {
            let mut buf = [0u16; 2];
            ch.encode_utf16(&mut buf);
            return Some(buf[1] as u32);
        }
        pos += len16;
    }
    None
}

/// Helper: decodes a slice of UTF-16 code units into a Rust `String` (replacing lone surrogates with U+FFFD).
fn utf16_slice_to_string(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .map(|r| r.unwrap_or('\u{FFFD}'))
        .collect()
}

/// `String.prototype.slice(start, end)` with UTF-16 code-unit indexing.
pub fn str_slice(s: &str, start: isize, end: Option<isize>) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let len = units.len();
    let from = resolve_index(start, len);
    let to = end.map_or(len, |e| resolve_index(e, len));
    if from >= to {
        return String::new();
    }
    utf16_slice_to_string(&units[from..to])
}

/// `String.prototype.substring(start, end)` with UTF-16 code-unit indexing.
pub fn str_substring(s: &str, start: isize, end: Option<isize>) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let len = units.len();
    let a = if start < 0 {
        0
    } else {
        (start as usize).min(len)
    };
    let b = match end {
        None => len,
        Some(e) if e < 0 => 0,
        Some(e) => (e as usize).min(len),
    };
    let (from, to) = if a <= b { (a, b) } else { (b, a) };
    utf16_slice_to_string(&units[from..to])
}

/// `String.prototype.at(index)` with negative UTF-16 code-unit indexing.
pub fn str_at(s: &str, index: isize) -> Option<String> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let len = units.len() as isize;
    let resolved = if index < 0 { len + index } else { index };
    if resolved < 0 || resolved >= len {
        return None;
    }
    let idx = resolved as usize;
    Some(utf16_slice_to_string(&units[idx..idx + 1]))
}

/// `String.prototype.split(separator, limit)`.
pub fn str_split(s: &str, separator: Option<&str>, limit: Option<usize>) -> Vec<String> {
    let lim = limit.unwrap_or(usize::MAX);
    if lim == 0 {
        return Vec::new();
    }
    let Some(sep) = separator else {
        return vec![String::from(s)];
    };
    if sep.is_empty() {
        let units: Vec<u16> = s.encode_utf16().collect();
        return units
            .into_iter()
            .take(lim)
            .map(|u| utf16_slice_to_string(&[u]))
            .collect();
    }
    let mut out = Vec::new();
    let mut rest = s;
    while out.len() < lim {
        if let Some(pos) = rest.find(sep) {
            out.push(String::from(&rest[..pos]));
            rest = &rest[pos + sep.len()..];
        } else {
            out.push(String::from(rest));
            break;
        }
    }
    out
}

/// ECMAScript `WhiteSpace` and `LineTerminator` code points (ES2022 §12.2 / §12.3).
#[inline]
fn is_es_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}' // TAB
        | '\u{000A}' // LF
        | '\u{000B}' // VT
        | '\u{000C}' // FF
        | '\u{000D}' // CR
        | '\u{0020}' // SP
        | '\u{00A0}' // NBSP
        | '\u{1680}'
        | '\u{2000}'..='\u{200A}'
        | '\u{2028}' // LS
        | '\u{2029}' // PS
        | '\u{202F}'
        | '\u{205F}'
        | '\u{3000}'
        | '\u{FEFF}' // BOM
    )
}

/// `String.prototype.trim()`.
pub fn str_trim(s: &str) -> &str {
    s.trim_matches(is_es_whitespace)
}

/// `String.prototype.trimStart()`.
pub fn str_trim_start(s: &str) -> &str {
    s.trim_start_matches(is_es_whitespace)
}

/// `String.prototype.trimEnd()`.
pub fn str_trim_end(s: &str) -> &str {
    s.trim_end_matches(is_es_whitespace)
}

/// `String.prototype.padStart(targetLength, padString)` (UTF-16 code-unit length).
pub fn str_pad_start(s: &str, target_len: usize, pad_str: &str) -> String {
    let cur_len = str_utf16_len(s);
    if target_len <= cur_len || pad_str.is_empty() {
        return String::from(s);
    }
    let fill_len = target_len - cur_len;
    let pad_units: Vec<u16> = pad_str.encode_utf16().collect();
    let mut prefix_units = Vec::with_capacity(fill_len);
    for i in 0..fill_len {
        prefix_units.push(pad_units[i % pad_units.len()]);
    }
    let mut out = utf16_slice_to_string(&prefix_units);
    out.push_str(s);
    out
}

/// `String.prototype.padEnd(targetLength, padString)` (UTF-16 code-unit length).
pub fn str_pad_end(s: &str, target_len: usize, pad_str: &str) -> String {
    let cur_len = str_utf16_len(s);
    if target_len <= cur_len || pad_str.is_empty() {
        return String::from(s);
    }
    let fill_len = target_len - cur_len;
    let pad_units: Vec<u16> = pad_str.encode_utf16().collect();
    let mut suffix_units = Vec::with_capacity(fill_len);
    for i in 0..fill_len {
        suffix_units.push(pad_units[i % pad_units.len()]);
    }
    let mut out = String::from(s);
    out.push_str(&utf16_slice_to_string(&suffix_units));
    out
}

/// `String.prototype.replaceAll(searchValue, replaceValue)`.
pub fn str_replace_all(s: &str, search: &str, replacement: &str) -> String {
    if search.is_empty() {
        let mut out = String::new();
        out.push_str(replacement);
        for ch in s.chars() {
            out.push(ch);
            out.push_str(replacement);
        }
        return out;
    }
    s.replace(search, replacement)
}

/// `String.prototype.startsWith(searchString, position)` (UTF-16 position).
pub fn str_starts_with(s: &str, search: &str, position: usize) -> bool {
    let hay: Vec<u16> = s.encode_utf16().collect();
    let needle: Vec<u16> = search.encode_utf16().collect();
    let start = position.min(hay.len());
    if start + needle.len() > hay.len() {
        return false;
    }
    hay[start..start + needle.len()] == needle[..]
}

/// `String.prototype.endsWith(searchString, endPosition)` (UTF-16 end position).
pub fn str_ends_with(s: &str, search: &str, end_position: Option<usize>) -> bool {
    let hay: Vec<u16> = s.encode_utf16().collect();
    let needle: Vec<u16> = search.encode_utf16().collect();
    let end = end_position.map_or(hay.len(), |e| e.min(hay.len()));
    if needle.len() > end {
        return false;
    }
    hay[end - needle.len()..end] == needle[..]
}

/// `String.prototype.includes(searchString, position)` (UTF-16 position).
pub fn str_includes(s: &str, search: &str, position: usize) -> bool {
    let hay: Vec<u16> = s.encode_utf16().collect();
    let needle: Vec<u16> = search.encode_utf16().collect();
    let start = position.min(hay.len());
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len().saturating_sub(start) {
        return false;
    }
    hay[start..].windows(needle.len()).any(|w| w == needle.as_slice())
}

// ============================================================================
// Full RFC 8259 JSON.parse & JSON.stringify
// ============================================================================

/// Maximum allowed nesting depth for JSON parsing and stringification.
pub const MAX_JSON_DEPTH: usize = 128;

/// `JSON.parse(text)` (RFC 8259 compliant, surrogate pair decoding, depth limit 128).
pub fn json_parse(input: &str) -> Result<JsVal, JsError> {
    let mut parser = JsonParser::new(input);
    parser.skip_ws();
    let val = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos < parser.bytes.len() {
        return Err(JsError::SyntaxError(format!(
            "Unexpected token at byte {}",
            parser.pos
        )));
    }
    Ok(val)
}

/// `JSON.parse(text, reviver)` with bottom-up post-order reviver walk.
pub fn json_parse_with_reviver<F>(input: &str, mut reviver: F) -> Result<JsVal, JsError>
where
    F: FnMut(&str, JsVal) -> JsVal,
{
    let root = json_parse(input)?;
    Ok(revive_walk("", root, &mut reviver))
}

fn revive_walk<F>(key: &str, val: JsVal, reviver: &mut F) -> JsVal
where
    F: FnMut(&str, JsVal) -> JsVal,
{
    let transformed = match val {
        JsVal::Array(items) => {
            let mut new_items = Vec::with_capacity(items.len());
            for (i, item) in items.into_iter().enumerate() {
                let k = format!("{}", i);
                new_items.push(revive_walk(&k, item, reviver));
            }
            JsVal::Array(new_items)
        }
        JsVal::Object(obj) => {
            let mut new_obj = JsObject::with_id(obj.id);
            for (k, d) in obj.properties {
                let revived = revive_walk(&k, d.value, reviver);
                if !matches!(revived, JsVal::Undefined) {
                    let _ = new_obj.set(k, revived);
                }
            }
            JsVal::Object(new_obj)
        }
        other => other,
    };
    reviver(key, transformed)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsVal, JsError> {
        self.skip_ws();
        let b = self
            .peek()
            .ok_or_else(|| JsError::SyntaxError(String::from("Unexpected end of JSON input")))?;
        match b {
            b'n' => self.parse_literal(b"null", JsVal::Null),
            b't' => self.parse_literal(b"true", JsVal::Bool(true)),
            b'f' => self.parse_literal(b"false", JsVal::Bool(false)),
            b'"' => self.parse_string().map(JsVal::Str),
            b'[' => self.parse_array(depth),
            b'{' => self.parse_object(depth),
            b'-' | b'0'..=b'9' => self.parse_number().map(JsVal::Number),
            _ => Err(JsError::SyntaxError(format!(
                "Unexpected character '{}' at byte {}",
                b as char, self.pos
            ))),
        }
    }

    fn parse_literal(&mut self, expected: &[u8], val: JsVal) -> Result<JsVal, JsError> {
        if self.bytes[self.pos..].starts_with(expected) {
            self.pos += expected.len();
            Ok(val)
        } else {
            Err(JsError::SyntaxError(format!(
                "Invalid literal at byte {}",
                self.pos
            )))
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsVal, JsError> {
        if depth >= MAX_JSON_DEPTH {
            return Err(JsError::RangeError(String::from(
                "Maximum JSON nesting depth exceeded",
            )));
        }
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsVal::Array(items));
        }
        loop {
            let v = self.parse_value(depth + 1)?;
            items.push(v);
            self.skip_ws();
            match self.next_byte() {
                Some(b',') => continue,
                Some(b']') => return Ok(JsVal::Array(items)),
                _ => {
                    return Err(JsError::SyntaxError(format!(
                        "Expected ',' or ']' at byte {}",
                        self.pos
                    )))
                }
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsVal, JsError> {
        if depth >= MAX_JSON_DEPTH {
            return Err(JsError::RangeError(String::from(
                "Maximum JSON nesting depth exceeded",
            )));
        }
        self.pos += 1; // '{'
        self.skip_ws();
        let mut obj = JsObject::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsVal::Object(obj));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(JsError::SyntaxError(format!(
                    "Expected property name string at byte {}",
                    self.pos
                )));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.next_byte() != Some(b':') {
                return Err(JsError::SyntaxError(format!(
                    "Expected ':' after property name at byte {}",
                    self.pos
                )));
            }
            let val = self.parse_value(depth + 1)?;
            let _ = obj.set(key, val);
            self.skip_ws();
            match self.next_byte() {
                Some(b',') => continue,
                Some(b'}') => return Ok(JsVal::Object(obj)),
                _ => {
                    return Err(JsError::SyntaxError(format!(
                        "Expected ',' or '}}' at byte {}",
                        self.pos
                    )))
                }
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, JsError> {
        self.pos += 1; // opening '"'
        let mut out = String::new();
        while let Some(b) = self.peek() {
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = self.next_byte().ok_or_else(|| {
                        JsError::SyntaxError(String::from("Unterminated escape sequence"))
                    })?;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                // High surrogate: check for trailing \uXXXX low surrogate
                                if self.bytes[self.pos..].starts_with(b"\\u") {
                                    let saved = self.pos;
                                    self.pos += 2;
                                    let low = self.parse_hex4()?;
                                    if (0xDC00..=0xDFFF).contains(&low) {
                                        let scalar = 0x10000
                                            + (((code as u32) - 0xD800) << 10)
                                            + ((low as u32) - 0xDC00);
                                        if let Some(ch) = char::from_u32(scalar) {
                                            out.push(ch);
                                        } else {
                                            out.push('\u{FFFD}');
                                        }
                                    } else {
                                        self.pos = saved;
                                        out.push('\u{FFFD}');
                                    }
                                } else {
                                    out.push('\u{FFFD}');
                                }
                            } else if (0xDC00..=0xDFFF).contains(&code) {
                                out.push('\u{FFFD}');
                            } else if let Some(ch) = char::from_u32(code as u32) {
                                out.push(ch);
                            } else {
                                out.push('\u{FFFD}');
                            }
                        }
                        _ => {
                            return Err(JsError::SyntaxError(format!(
                                "Invalid escape sequence '\\{}'",
                                esc as char
                            )))
                        }
                    }
                }
                0x00..=0x1F => {
                    return Err(JsError::SyntaxError(format!(
                        "Unescaped control character 0x{:02X} in JSON string",
                        b
                    )))
                }
                _ => {
                    // Valid UTF-8 slice since input is &str
                    let s = core::str::from_utf8(&self.bytes[self.pos..]).map_err(|_| {
                        JsError::SyntaxError(String::from("Invalid UTF-8 in JSON string"))
                    })?;
                    let ch = s.chars().next().ok_or_else(|| {
                        JsError::SyntaxError(String::from("Unterminated JSON string"))
                    })?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        Err(JsError::SyntaxError(String::from(
            "Unterminated JSON string",
        )))
    }

    fn parse_hex4(&mut self) -> Result<u16, JsError> {
        if self.pos + 4 > self.bytes.len() {
            return Err(JsError::SyntaxError(String::from(
                "Incomplete \\uXXXX escape",
            )));
        }
        let mut val = 0u16;
        for i in 0..4 {
            let b = self.bytes[self.pos + i];
            let digit = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => {
                    return Err(JsError::SyntaxError(String::from(
                        "Invalid hex digit in \\uXXXX escape",
                    )))
                }
            };
            val = (val << 4) | digit;
        }
        self.pos += 4;
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<f64, JsError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(JsError::SyntaxError(String::from(
                        "Leading zeros are not permitted in JSON numbers",
                    )));
                }
            }
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => {
                return Err(JsError::SyntaxError(format!(
                    "Invalid number at byte {}",
                    start
                )))
            }
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(JsError::SyntaxError(String::from(
                    "Expected digit after decimal point",
                )));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(JsError::SyntaxError(String::from(
                    "Expected digit in exponent",
                )));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let num_str = core::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| JsError::SyntaxError(String::from("Invalid number UTF-8")))?;
        num_str
            .parse::<f64>()
            .map_err(|_| JsError::SyntaxError(format!("Invalid number '{}'", num_str)))
    }
}

/// `JSON.stringify(value, null, space)`.
pub fn json_stringify(val: &JsVal, space: Option<&str>) -> Result<Option<String>, JsError> {
    json_stringify_with_replacer::<fn(&str, &JsVal) -> JsVal>(val, None, space)
}

/// `JSON.stringify(value, replacer, space)` with cycle detection, optional replacer, and indentation.
pub fn json_stringify_with_replacer<F>(
    val: &JsVal,
    mut replacer: Option<F>,
    space: Option<&str>,
) -> Result<Option<String>, JsError>
where
    F: FnMut(&str, &JsVal) -> JsVal,
{
    let gap: String = space
        .map(|s| s.chars().take(10).collect())
        .unwrap_or_default();
    let mut active_ids = BTreeSet::new();
    let root_val = match replacer.as_mut() {
        Some(f) => f("", val),
        None => val.clone(),
    };
    let mut out = String::new();
    let written = stringify_val(
        &root_val,
        &mut replacer,
        &gap,
        0,
        &mut active_ids,
        &mut out,
    )?;
    if written {
        Ok(Some(out))
    } else {
        Ok(None)
    }
}

fn stringify_val<F>(
    val: &JsVal,
    replacer: &mut Option<F>,
    gap: &str,
    depth: usize,
    active_ids: &mut BTreeSet<u64>,
    out: &mut String,
) -> Result<bool, JsError>
where
    F: FnMut(&str, &JsVal) -> JsVal,
{
    if depth > MAX_JSON_DEPTH {
        return Err(JsError::RangeError(String::from(
            "Maximum JSON serialization depth exceeded",
        )));
    }
    match val {
        JsVal::Undefined | JsVal::Symbol(_, _) => Ok(false),
        JsVal::Null => {
            out.push_str("null");
            Ok(true)
        }
        JsVal::Bool(true) => {
            out.push_str("true");
            Ok(true)
        }
        JsVal::Bool(false) => {
            out.push_str("false");
            Ok(true)
        }
        JsVal::Number(n) => {
            if n.is_finite() {
                out.push_str(&format_js_number(*n));
            } else {
                out.push_str("null");
            }
            Ok(true)
        }
        JsVal::BigInt(_) => Err(JsError::TypeError(String::from(
            "Do not know how to serialize a BigInt",
        ))),
        JsVal::Str(s) => {
            write_json_escaped_string(s, out);
            Ok(true)
        }
        JsVal::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return Ok(true);
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if !gap.is_empty() {
                    out.push('\n');
                    push_indent(out, gap, depth + 1);
                }
                let key_str = format!("{}", i);
                let replaced;
                let effective = match replacer.as_mut() {
                    Some(f) => {
                        replaced = f(&key_str, item);
                        &replaced
                    }
                    None => item,
                };
                let mut elem_buf = String::new();
                if stringify_val(effective, replacer, gap, depth + 1, active_ids, &mut elem_buf)? {
                    out.push_str(&elem_buf);
                } else {
                    out.push_str("null");
                }
            }
            if !gap.is_empty() {
                out.push('\n');
                push_indent(out, gap, depth);
            }
            out.push(']');
            Ok(true)
        }
        JsVal::Object(obj) => {
            if obj.id != 0 && !active_ids.insert(obj.id) {
                return Err(JsError::TypeError(String::from(
                    "Converting circular structure to JSON",
                )));
            }
            let indices = obj.ordered_property_indices(true);
            let mut entries_out: Vec<(String, String)> = Vec::new();
            for idx in indices {
                let (k, d) = &obj.properties[idx];
                let replaced;
                let effective = match replacer.as_mut() {
                    Some(f) => {
                        replaced = f(k, &d.value);
                        &replaced
                    }
                    None => &d.value,
                };
                let mut val_buf = String::new();
                if stringify_val(effective, replacer, gap, depth + 1, active_ids, &mut val_buf)? {
                    entries_out.push((k.clone(), val_buf));
                }
            }
            if obj.id != 0 {
                active_ids.remove(&obj.id);
            }
            if entries_out.is_empty() {
                out.push_str("{}");
                return Ok(true);
            }
            out.push('{');
            for (i, (k, v_json)) in entries_out.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if !gap.is_empty() {
                    out.push('\n');
                    push_indent(out, gap, depth + 1);
                }
                write_json_escaped_string(k, out);
                out.push(':');
                if !gap.is_empty() {
                    out.push(' ');
                }
                out.push_str(v_json);
            }
            if !gap.is_empty() {
                out.push('\n');
                push_indent(out, gap, depth);
            }
            out.push('}');
            Ok(true)
        }
    }
}

fn push_indent(out: &mut String, gap: &str, depth: usize) {
    for _ in 0..depth {
        out.push_str(gap);
    }
}

fn write_json_escaped_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

// ============================================================================
// Web Platform Builtin 1: WHATWG URL & URLSearchParams
// ============================================================================

/// Percent-encode a string (RFC 3986 unreserved characters preserved).
pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// Percent-encode for `application/x-www-form-urlencoded` (spaces become `+`).
pub fn form_urlencoded_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b == b' ' {
            out.push('+');
        } else if b.is_ascii_alphanumeric() || matches!(b, b'*' | b'-' | b'.' | b'_') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// Percent-decode a string (returns `UriError` on malformed `%XX` or invalid UTF-8).
pub fn percent_decode(input: &str) -> Result<String, JsError> {
    percent_decode_inner(input, false)
}

/// Decode `application/x-www-form-urlencoded` (`+` becomes space).
pub fn form_urlencoded_decode(input: &str) -> Result<String, JsError> {
    percent_decode_inner(input, true)
}

fn percent_decode_inner(input: &str, plus_as_space: bool) -> Result<String, JsError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if plus_as_space && bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(JsError::UriError(String::from("Incomplete percent-encoding")));
            }
            let hi = hex_nibble(bytes[i + 1])
                .ok_or_else(|| JsError::UriError(String::from("Invalid percent-encoding")))?;
            let lo = hex_nibble(bytes[i + 2])
                .ok_or_else(|| JsError::UriError(String::from("Invalid percent-encoding")))?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| JsError::UriError(String::from("Invalid UTF-8 in URI")))
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// WHATWG `URLSearchParams`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UrlSearchParams {
    params: Vec<(String, String)>,
}

impl UrlSearchParams {
    pub fn new() -> Self {
        Self { params: Vec::new() }
    }

    pub fn parse(query: &str) -> Self {
        let stripped = query.strip_prefix('?').unwrap_or(query);
        let mut params = Vec::new();
        if stripped.is_empty() {
            return Self { params };
        }
        for pair in stripped.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (raw_k, raw_v) = match pair.find('=') {
                Some(idx) => (&pair[..idx], &pair[idx + 1..]),
                None => (pair, ""),
            };
            let k = form_urlencoded_decode(raw_k).unwrap_or_else(|_| String::from(raw_k));
            let v = form_urlencoded_decode(raw_v).unwrap_or_else(|_| String::from(raw_v));
            params.push((k, v));
        }
        Self { params }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn get_all(&self, name: &str) -> Vec<&str> {
        self.params
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    pub fn has(&self, name: &str) -> bool {
        self.params.iter().any(|(k, _)| k == name)
    }

    pub fn append(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.params.push((name.into(), value.into()));
    }

    pub fn set(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name_str = name.into();
        let val_str = value.into();
        let mut found = false;
        let mut i = 0;
        while i < self.params.len() {
            if self.params[i].0 == name_str {
                if !found {
                    self.params[i].1 = val_str.clone();
                    found = true;
                    i += 1;
                } else {
                    self.params.remove(i);
                }
            } else {
                i += 1;
            }
        }
        if !found {
            self.params.push((name_str, val_str));
        }
    }

    pub fn delete(&mut self, name: &str) {
        self.params.retain(|(k, _)| k != name);
    }

    /// Stable sort by UTF-16 code unit order of parameter names (WHATWG spec).
    pub fn sort(&mut self) {
        timsort(&mut self.params, &mut |a, b| {
            a.0.encode_utf16().cmp(b.0.encode_utf16())
        });
    }

    pub fn entries(&self) -> &[(String, String)] {
        &self.params
    }

    pub fn len(&self) -> usize {
        self.params.len()
    }

    pub fn is_empty(&self) -> bool {
        self.params.is_empty()
    }

    pub fn to_query_string(&self) -> String {
        let mut out = String::new();
        for (i, (k, v)) in self.params.iter().enumerate() {
            if i > 0 {
                out.push('&');
            }
            out.push_str(&form_urlencoded_encode(k));
            out.push('=');
            out.push_str(&form_urlencoded_encode(v));
        }
        out
    }
}

/// WHATWG `URL` parser and serializer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    pub username: String,
    pub password: String,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

fn default_port_for_scheme(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

impl Url {
    /// Parse an absolute URL.
    pub fn parse(input: &str) -> Result<Self, JsError> {
        let trimmed = input.trim();
        let colon = trimmed
            .find(':')
            .ok_or_else(|| JsError::TypeError(format!("Invalid URL: '{}'", input)))?;
        let raw_scheme = &trimmed[..colon];
        if raw_scheme.is_empty()
            || !raw_scheme.as_bytes()[0].is_ascii_alphabetic()
            || !raw_scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return Err(JsError::TypeError(format!(
                "Invalid URL scheme: '{}'",
                raw_scheme
            )));
        }
        let scheme = raw_scheme.to_ascii_lowercase();
        let after_colon = &trimmed[colon + 1..];

        // Extract fragment
        let (before_frag, fragment) = match after_colon.find('#') {
            Some(idx) => (&after_colon[..idx], Some(String::from(&after_colon[idx + 1..]))),
            None => (after_colon, None),
        };
        // Extract query
        let (before_query, query) = match before_frag.find('?') {
            Some(idx) => (&before_frag[..idx], Some(String::from(&before_frag[idx + 1..]))),
            None => (before_frag, None),
        };

        let (username, password, host, port, raw_path) =
            if let Some(after_slashes) = before_query.strip_prefix("//") {
                let auth_end = after_slashes.find('/').unwrap_or(after_slashes.len());
                let authority = &after_slashes[..auth_end];
                let path_part = &after_slashes[auth_end..];
                let (user, pass, host_port) = match authority.rfind('@') {
                    Some(at) => {
                        let userinfo = &authority[..at];
                        let hp = &authority[at + 1..];
                        match userinfo.find(':') {
                            Some(c) => (&userinfo[..c], &userinfo[c + 1..], hp),
                            None => (userinfo, "", hp),
                        }
                    }
                    None => ("", "", authority),
                };
                let (h, p) = parse_host_port(host_port, &scheme)?;
                (
                    String::from(user),
                    String::from(pass),
                    h,
                    p,
                    if path_part.is_empty() { "/" } else { path_part },
                )
            } else {
                (
                    String::new(),
                    String::new(),
                    String::new(),
                    None,
                    before_query,
                )
            };

        let path = if !host.is_empty() || raw_path.starts_with('/') {
            normalize_path(raw_path)
        } else {
            String::from(raw_path)
        };

        Ok(Url {
            scheme,
            username,
            password,
            host,
            port,
            path,
            query,
            fragment,
        })
    }

    /// Resolve `input` relative to `base` (WHATWG / RFC 3986 resolution).
    pub fn parse_with_base(input: &str, base: &Url) -> Result<Self, JsError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            let mut u = base.clone();
            u.fragment = None;
            return Ok(u);
        }
        // Check if input has a valid scheme
        if let Some(colon) = trimmed.find(':') {
            let candidate = &trimmed[..colon];
            if !candidate.is_empty()
                && candidate.as_bytes()[0].is_ascii_alphabetic()
                && candidate
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
            {
                return Url::parse(trimmed);
            }
        }
        // Scheme-relative URL: //host/path
        if trimmed.starts_with("//") {
            return Url::parse(&format!("{}:{}", base.scheme, trimmed));
        }
        // Fragment-only
        if let Some(frag) = trimmed.strip_prefix('#') {
            let mut u = base.clone();
            u.fragment = Some(String::from(frag));
            return Ok(u);
        }
        // Query-only
        if let Some(rest) = trimmed.strip_prefix('?') {
            let (q, f) = match rest.find('#') {
                Some(idx) => (&rest[..idx], Some(String::from(&rest[idx + 1..]))),
                None => (rest, None),
            };
            let mut u = base.clone();
            u.query = Some(String::from(q));
            u.fragment = f;
            return Ok(u);
        }
        // Split path, query, fragment
        let (before_frag, fragment) = match trimmed.find('#') {
            Some(idx) => (&trimmed[..idx], Some(String::from(&trimmed[idx + 1..]))),
            None => (trimmed, None),
        };
        let (rel_path, query) = match before_frag.find('?') {
            Some(idx) => (&before_frag[..idx], Some(String::from(&before_frag[idx + 1..]))),
            None => (before_frag, None),
        };
        let merged_path = if rel_path.starts_with('/') {
            normalize_path(rel_path)
        } else {
            let base_dir = match base.path.rfind('/') {
                Some(idx) => &base.path[..=idx],
                None => "/",
            };
            normalize_path(&format!("{}{}", base_dir, rel_path))
        };
        let mut u = base.clone();
        u.path = merged_path;
        u.query = query;
        u.fragment = fragment;
        Ok(u)
    }

    pub fn origin(&self) -> String {
        if self.host.is_empty() {
            return String::from("null");
        }
        match self.port {
            Some(p) => format!("{}://{}:{}", self.scheme, self.host, p),
            None => format!("{}://{}", self.scheme, self.host),
        }
    }

    pub fn href(&self) -> String {
        let mut out = format!("{}:", self.scheme);
        if !self.host.is_empty() {
            out.push_str("//");
            if !self.username.is_empty() || !self.password.is_empty() {
                out.push_str(&self.username);
                if !self.password.is_empty() {
                    out.push(':');
                    out.push_str(&self.password);
                }
                out.push('@');
            }
            out.push_str(&self.host);
            if let Some(p) = self.port {
                out.push(':');
                out.push_str(&format!("{}", p));
            }
        }
        out.push_str(&self.path);
        if let Some(q) = &self.query {
            out.push('?');
            out.push_str(q);
        }
        if let Some(f) = &self.fragment {
            out.push('#');
            out.push_str(f);
        }
        out
    }

    pub fn search_params(&self) -> UrlSearchParams {
        match &self.query {
            Some(q) => UrlSearchParams::parse(q),
            None => UrlSearchParams::new(),
        }
    }

    pub fn set_search_params(&mut self, params: &UrlSearchParams) {
        if params.is_empty() {
            self.query = None;
        } else {
            self.query = Some(params.to_query_string());
        }
    }
}

fn parse_host_port(host_port: &str, scheme: &str) -> Result<(String, Option<u16>), JsError> {
    if host_port.is_empty() {
        return Err(JsError::TypeError(String::from("Missing host in URL")));
    }
    let (raw_host, raw_port) = if host_port.starts_with('[') {
        // IPv6 literal
        let close = host_port
            .find(']')
            .ok_or_else(|| JsError::TypeError(String::from("Unterminated IPv6 host")))?;
        let h = &host_port[..=close];
        let rest = &host_port[close + 1..];
        if rest.is_empty() {
            (h, None)
        } else if let Some(p_str) = rest.strip_prefix(':') {
            (h, Some(p_str))
        } else {
            return Err(JsError::TypeError(String::from("Invalid IPv6 host/port")));
        }
    } else if let Some(colon) = host_port.rfind(':') {
        (&host_port[..colon], Some(&host_port[colon + 1..]))
    } else {
        (host_port, None)
    };

    let host = raw_host.to_ascii_lowercase();
    let port = match raw_port {
        None | Some("") => None,
        Some(p_str) => {
            let p = p_str
                .parse::<u16>()
                .map_err(|_| JsError::TypeError(format!("Invalid URL port: '{}'", p_str)))?;
            if default_port_for_scheme(scheme) == Some(p) {
                None
            } else {
                Some(p)
            }
        }
    };
    Ok((host, port))
}

fn normalize_path(raw: &str) -> String {
    let trailing_slash = raw.ends_with('/') || raw.ends_with("/.") || raw.ends_with("/..");
    let mut segments: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            s => segments.push(s),
        }
    }
    if segments.is_empty() {
        return String::from("/");
    }
    let mut out = String::new();
    for s in segments {
        out.push('/');
        out.push_str(s);
    }
    if trailing_slash && !out.ends_with('/') {
        out.push('/');
    }
    out
}

// ============================================================================
// Web Platform Builtin 2: TextEncoder & TextDecoder (WHATWG Encoding)
// ============================================================================

/// WHATWG `TextEncoder` (UTF-8).
#[derive(Clone, Copy, Debug, Default)]
pub struct TextEncoder;

impl TextEncoder {
    pub const fn new() -> Self {
        Self
    }

    pub fn encoding(&self) -> &'static str {
        "utf-8"
    }

    pub fn encode(&self, input: &str) -> Vec<u8> {
        input.as_bytes().to_vec()
    }

    /// Encodes as many complete UTF-8 scalar values as fit into `dest`.
    /// Returns `(read_utf16_units, written_bytes)`.
    pub fn encode_into(&self, input: &str, dest: &mut [u8]) -> (usize, usize) {
        let mut read_u16 = 0usize;
        let mut written = 0usize;
        let mut buf = [0u8; 4];
        for ch in input.chars() {
            let encoded = ch.encode_utf8(&mut buf);
            if written + encoded.len() > dest.len() {
                break;
            }
            dest[written..written + encoded.len()].copy_from_slice(encoded.as_bytes());
            written += encoded.len();
            read_u16 += ch.len_utf16();
        }
        (read_u16, written)
    }
}

/// WHATWG `TextDecoder` (UTF-8 with replacement char `U+FFFD` & fatal mode).
#[derive(Clone, Copy, Debug, Default)]
pub struct TextDecoder {
    pub fatal: bool,
    pub ignore_bom: bool,
}

impl TextDecoder {
    pub const fn new(fatal: bool, ignore_bom: bool) -> Self {
        Self { fatal, ignore_bom }
    }

    pub fn encoding(&self) -> &'static str {
        "utf-8"
    }

    /// Decodes UTF-8 bytes per WHATWG Encoding Standard §8.1.1.
    pub fn decode(&self, input: &[u8]) -> Result<String, JsError> {
        let bytes = if !self.ignore_bom && input.starts_with(&[0xEF, 0xBB, 0xBF]) {
            &input[3..]
        } else {
            input
        };
        let mut out = String::with_capacity(bytes.len());
        let mut i = 0usize;
        while i < bytes.len() {
            let b0 = bytes[i];
            if b0 <= 0x7F {
                out.push(b0 as char);
                i += 1;
            } else if (0xC2..=0xDF).contains(&b0) {
                if i + 1 < bytes.len() && (0x80..=0xBF).contains(&bytes[i + 1]) {
                    let cp = (((b0 & 0x1F) as u32) << 6) | ((bytes[i + 1] & 0x3F) as u32);
                    out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                    i += 2;
                } else {
                    if self.fatal {
                        return Err(JsError::TypeError(String::from(
                            "The encoded data was not valid UTF-8",
                        )));
                    }
                    out.push('\u{FFFD}');
                    i += 1;
                }
            } else if (0xE0..=0xEF).contains(&b0) {
                let lower = if b0 == 0xE0 { 0xA0 } else { 0x80 };
                let upper = if b0 == 0xED { 0x9F } else { 0xBF };
                if i + 2 < bytes.len()
                    && (lower..=upper).contains(&bytes[i + 1])
                    && (0x80..=0xBF).contains(&bytes[i + 2])
                {
                    let cp = (((b0 & 0x0F) as u32) << 12)
                        | (((bytes[i + 1] & 0x3F) as u32) << 6)
                        | ((bytes[i + 2] & 0x3F) as u32);
                    out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                    i += 3;
                } else {
                    if self.fatal {
                        return Err(JsError::TypeError(String::from(
                            "The encoded data was not valid UTF-8",
                        )));
                    }
                    out.push('\u{FFFD}');
                    // Advance by maximal valid subpart
                    if i + 1 < bytes.len() && (lower..=upper).contains(&bytes[i + 1]) {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            } else if (0xF0..=0xF4).contains(&b0) {
                let lower = if b0 == 0xF0 { 0x90 } else { 0x80 };
                let upper = if b0 == 0xF4 { 0x8F } else { 0xBF };
                if i + 3 < bytes.len()
                    && (lower..=upper).contains(&bytes[i + 1])
                    && (0x80..=0xBF).contains(&bytes[i + 2])
                    && (0x80..=0xBF).contains(&bytes[i + 3])
                {
                    let cp = (((b0 & 0x07) as u32) << 18)
                        | (((bytes[i + 1] & 0x3F) as u32) << 12)
                        | (((bytes[i + 2] & 0x3F) as u32) << 6)
                        | ((bytes[i + 3] & 0x3F) as u32);
                    out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                    i += 4;
                } else {
                    if self.fatal {
                        return Err(JsError::TypeError(String::from(
                            "The encoded data was not valid UTF-8",
                        )));
                    }
                    out.push('\u{FFFD}');
                    if i + 1 < bytes.len() && (lower..=upper).contains(&bytes[i + 1]) {
                        if i + 2 < bytes.len() && (0x80..=0xBF).contains(&bytes[i + 2]) {
                            i += 3;
                        } else {
                            i += 2;
                        }
                    } else {
                        i += 1;
                    }
                }
            } else {
                if self.fatal {
                    return Err(JsError::TypeError(String::from(
                        "The encoded data was not valid UTF-8",
                    )));
                }
                out.push('\u{FFFD}');
                i += 1;
            }
        }
        Ok(out)
    }
}

// ============================================================================
// Web Platform Builtin 3: Base64 (`btoa` / `atob`)
// ============================================================================

const B64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard RFC 4648 Base64 encoding with `=` padding.
pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0usize;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(B64_ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64_ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        out.push(B64_ALPHABET[((n >> 6) & 0x3F) as usize] as char);
        out.push(B64_ALPHABET[(n & 0x3F) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(B64_ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64_ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(B64_ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64_ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        out.push(B64_ALPHABET[((n >> 6) & 0x3F) as usize] as char);
        out.push('=');
    }
    out
}

/// Strict Base64 decoding with ASCII whitespace stripping and padding validation.
pub fn base64_decode(input: &str) -> Result<Vec<u8>, JsError> {
    // Strip WHATWG ASCII whitespace (TAB, LF, FF, CR, SPACE)
    let cleaned: Vec<u8> = input
        .bytes()
        .filter(|b| !matches!(b, b'\t' | b'\n' | b'\x0C' | b'\r' | b' '))
        .collect();

    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    if cleaned.len() % 4 == 1 {
        return Err(JsError::RangeError(String::from(
            "Invalid Base64 string length",
        )));
    }
    // Check padding placement: '=' may only appear in the last 1 or 2 chars of a multiple-of-4 input
    let pad_count = cleaned.iter().rev().take_while(|&&b| b == b'=').count();
    if pad_count > 2 {
        return Err(JsError::RangeError(String::from("Excessive Base64 padding")));
    }
    if pad_count > 0 && cleaned.len() % 4 != 0 {
        return Err(JsError::RangeError(String::from(
            "Misaligned Base64 padding",
        )));
    }
    let data = &cleaned[..cleaned.len() - pad_count];
    if data.contains(&b'=') {
        return Err(JsError::RangeError(String::from(
            "Unexpected '=' inside Base64 payload",
        )));
    }

    let mut out = Vec::with_capacity((data.len() * 3) / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for &b in data {
        let val = decode_b64_char(b).ok_or_else(|| {
            JsError::RangeError(format!("Invalid Base64 character '{}'", b as char))
        })?;
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    // Reject non-zero trailing unused bits
    if bits > 0 && (buf & ((1u32 << bits) - 1)) != 0 {
        return Err(JsError::RangeError(String::from(
            "Non-zero trailing bits in Base64 input",
        )));
    }
    Ok(out)
}

#[inline]
fn decode_b64_char(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Web `btoa(data)`: encodes a Latin-1 string (code points `<= 0xFF`) to Base64.
pub fn btoa(input: &str) -> Result<String, JsError> {
    let mut bytes = Vec::with_capacity(input.len());
    for ch in input.chars() {
        let cp = ch as u32;
        if cp > 0xFF {
            return Err(JsError::RangeError(String::from(
                "The string to be encoded contains characters outside of the Latin1 range",
            )));
        }
        bytes.push(cp as u8);
    }
    Ok(base64_encode(&bytes))
}

/// Web `atob(encodedData)`: decodes Base64 into a Latin-1 string.
pub fn atob(input: &str) -> Result<String, JsError> {
    let bytes = base64_decode(input)?;
    Ok(bytes.into_iter().map(|b| b as char).collect())
}

// ============================================================================
// Web Platform Builtin 4: structuredClone & Cycle-Safe Object Graphs
// ============================================================================

/// Deep-clones a [`JsVal`] per the HTML Structured Clone Algorithm.
/// Supports `Array`, `Object`, `BigInt`, and all JSON primitives; rejects `Symbol`
/// with [`JsError::DataCloneError`].
pub fn structured_clone(val: &JsVal) -> Result<JsVal, JsError> {
    let mut active_ids = BTreeSet::new();
    structured_clone_val(val, &mut active_ids)
}

fn structured_clone_val(val: &JsVal, active_ids: &mut BTreeSet<u64>) -> Result<JsVal, JsError> {
    match val {
        JsVal::Undefined => Ok(JsVal::Undefined),
        JsVal::Null => Ok(JsVal::Null),
        JsVal::Bool(b) => Ok(JsVal::Bool(*b)),
        JsVal::Number(n) => Ok(JsVal::Number(*n)),
        JsVal::BigInt(n) => Ok(JsVal::BigInt(*n)),
        JsVal::Str(s) => Ok(JsVal::Str(s.clone())),
        JsVal::Symbol(_, _) => Err(JsError::DataCloneError(String::from(
            "Symbol could not be cloned",
        ))),
        JsVal::Array(items) => {
            let mut cloned = Vec::with_capacity(items.len());
            for item in items {
                cloned.push(structured_clone_val(item, active_ids)?);
            }
            Ok(JsVal::Array(cloned))
        }
        JsVal::Object(obj) => {
            if obj.id != 0 && !active_ids.insert(obj.id) {
                return Err(JsError::DataCloneError(String::from(
                    "Use structured_clone_heap for cyclic object graphs",
                )));
            }
            let mut cloned = JsObject::new();
            for idx in obj.ordered_property_indices(true) {
                let (k, d) = &obj.properties[idx];
                let v = structured_clone_val(&d.value, active_ids)?;
                let _ = cloned.set(k.clone(), v);
            }
            if obj.id != 0 {
                active_ids.remove(&obj.id);
            }
            Ok(JsVal::Object(cloned))
        }
    }
}

/// Handle to a node in a [`JsHeap`] (supports cyclic graphs and shared references).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HeapRef(pub usize);

/// Node value inside a [`JsHeap`].
#[derive(Clone, Debug, PartialEq)]
pub enum HeapVal {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    BigInt(i128),
    Str(String),
    Symbol(u64, String),
    Array(Vec<HeapVal>),
    Object(Vec<(String, HeapVal)>),
    Ref(HeapRef),
}

/// Arena-backed object graph enabling true cyclic references for `structured_clone_heap`
/// and `json_stringify_heap`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JsHeap {
    nodes: Vec<HeapVal>,
}

impl JsHeap {
    pub fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    pub fn alloc(&mut self, val: HeapVal) -> HeapRef {
        let id = HeapRef(self.nodes.len());
        self.nodes.push(val);
        id
    }

    pub fn get(&self, r: HeapRef) -> Option<&HeapVal> {
        self.nodes.get(r.0)
    }

    pub fn get_mut(&mut self, r: HeapRef) -> Option<&mut HeapVal> {
        self.nodes.get_mut(r.0)
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

/// Cycle-safe `structuredClone` over a [`JsHeap`].
/// Preserves self-cycles, mutual cycles, and shared diamond references in a fresh [`JsHeap`];
/// rejects any reachable `Symbol` with [`JsError::DataCloneError`].
pub fn structured_clone_heap(
    src: &JsHeap,
    root: HeapRef,
) -> Result<(JsHeap, HeapRef), JsError> {
    let mut dst = JsHeap::new();
    let mut memo: BTreeMap<HeapRef, HeapRef> = BTreeMap::new();
    let cloned_root = clone_heap_ref(src, root, &mut dst, &mut memo)?;
    Ok((dst, cloned_root))
}

fn clone_heap_ref(
    src: &JsHeap,
    r: HeapRef,
    dst: &mut JsHeap,
    memo: &mut BTreeMap<HeapRef, HeapRef>,
) -> Result<HeapRef, JsError> {
    if let Some(&existing) = memo.get(&r) {
        return Ok(existing);
    }
    let node = src
        .get(r)
        .ok_or_else(|| JsError::DataCloneError(String::from("Dangling HeapRef")))?;
    // Pre-allocate slot so cycles resolve to `new_ref`
    let new_ref = dst.alloc(HeapVal::Undefined);
    memo.insert(r, new_ref);
    let cloned_val = clone_heap_val(src, node, dst, memo)?;
    if let Some(slot) = dst.get_mut(new_ref) {
        *slot = cloned_val;
    }
    Ok(new_ref)
}

fn clone_heap_val(
    src: &JsHeap,
    val: &HeapVal,
    dst: &mut JsHeap,
    memo: &mut BTreeMap<HeapRef, HeapRef>,
) -> Result<HeapVal, JsError> {
    match val {
        HeapVal::Undefined => Ok(HeapVal::Undefined),
        HeapVal::Null => Ok(HeapVal::Null),
        HeapVal::Bool(b) => Ok(HeapVal::Bool(*b)),
        HeapVal::Number(n) => Ok(HeapVal::Number(*n)),
        HeapVal::BigInt(n) => Ok(HeapVal::BigInt(*n)),
        HeapVal::Str(s) => Ok(HeapVal::Str(s.clone())),
        HeapVal::Symbol(_, _) => Err(JsError::DataCloneError(String::from(
            "Symbol could not be cloned",
        ))),
        HeapVal::Ref(target) => {
            let cloned_target = clone_heap_ref(src, *target, dst, memo)?;
            Ok(HeapVal::Ref(cloned_target))
        }
        HeapVal::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(clone_heap_val(src, item, dst, memo)?);
            }
            Ok(HeapVal::Array(out))
        }
        HeapVal::Object(entries) => {
            let mut out = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                out.push((k.clone(), clone_heap_val(src, v, dst, memo)?));
            }
            Ok(HeapVal::Object(out))
        }
    }
}

/// `JSON.stringify` over a [`JsHeap`] with true cycle detection (`TypeError`) while permitting
/// shared non-cyclic DAG nodes.
pub fn json_stringify_heap(
    heap: &JsHeap,
    root: HeapRef,
    space: Option<&str>,
) -> Result<Option<String>, JsError> {
    let gap: String = space
        .map(|s| s.chars().take(10).collect())
        .unwrap_or_default();
    let mut active = BTreeSet::new();
    let mut out = String::new();
    let written = stringify_heap_val(heap, &HeapVal::Ref(root), &gap, 0, &mut active, &mut out)?;
    if written {
        Ok(Some(out))
    } else {
        Ok(None)
    }
}

fn stringify_heap_val(
    heap: &JsHeap,
    val: &HeapVal,
    gap: &str,
    depth: usize,
    active: &mut BTreeSet<HeapRef>,
    out: &mut String,
) -> Result<bool, JsError> {
    if depth > MAX_JSON_DEPTH {
        return Err(JsError::RangeError(String::from(
            "Maximum JSON serialization depth exceeded",
        )));
    }
    match val {
        HeapVal::Undefined | HeapVal::Symbol(_, _) => Ok(false),
        HeapVal::Null => {
            out.push_str("null");
            Ok(true)
        }
        HeapVal::Bool(true) => {
            out.push_str("true");
            Ok(true)
        }
        HeapVal::Bool(false) => {
            out.push_str("false");
            Ok(true)
        }
        HeapVal::Number(n) => {
            if n.is_finite() {
                out.push_str(&format_js_number(*n));
            } else {
                out.push_str("null");
            }
            Ok(true)
        }
        HeapVal::BigInt(_) => Err(JsError::TypeError(String::from(
            "Do not know how to serialize a BigInt",
        ))),
        HeapVal::Str(s) => {
            write_json_escaped_string(s, out);
            Ok(true)
        }
        HeapVal::Ref(r) => {
            if !active.insert(*r) {
                return Err(JsError::TypeError(String::from(
                    "Converting circular structure to JSON",
                )));
            }
            let node = heap
                .get(*r)
                .ok_or_else(|| JsError::TypeError(String::from("Dangling HeapRef")))?;
            let res = stringify_heap_val(heap, node, gap, depth, active, out);
            active.remove(r);
            res
        }
        HeapVal::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return Ok(true);
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if !gap.is_empty() {
                    out.push('\n');
                    push_indent(out, gap, depth + 1);
                }
                let mut buf = String::new();
                if stringify_heap_val(heap, item, gap, depth + 1, active, &mut buf)? {
                    out.push_str(&buf);
                } else {
                    out.push_str("null");
                }
            }
            if !gap.is_empty() {
                out.push('\n');
                push_indent(out, gap, depth);
            }
            out.push(']');
            Ok(true)
        }
        HeapVal::Object(entries) => {
            let mut rendered = Vec::new();
            for (k, v) in entries {
                let mut buf = String::new();
                if stringify_heap_val(heap, v, gap, depth + 1, active, &mut buf)? {
                    rendered.push((k.as_str(), buf));
                }
            }
            if rendered.is_empty() {
                out.push_str("{}");
                return Ok(true);
            }
            out.push('{');
            for (i, (k, v_json)) in rendered.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if !gap.is_empty() {
                    out.push('\n');
                    push_indent(out, gap, depth + 1);
                }
                write_json_escaped_string(k, out);
                out.push(':');
                if !gap.is_empty() {
                    out.push(' ');
                }
                out.push_str(v_json);
            }
            if !gap.is_empty() {
                out.push('\n');
                push_indent(out, gap, depth);
            }
            out.push('}');
            Ok(true)
        }
    }
}

// ============================================================================
// Web Platform Builtin 5: JsDate (Howard Hinnant Civil Calendar Math)
// ============================================================================

/// Maximum valid ECMAScript Date magnitude in milliseconds (`±8.64e15`).
pub const MAX_DATE_MS: f64 = 8_640_000_000_000_000.0;
const MS_PER_DAY: i64 = 86_400_000;
const MS_PER_HOUR: i64 = 3_600_000;
const MS_PER_MINUTE: i64 = 60_000;
const MS_PER_SECOND: i64 = 1_000;

/// Decomposed UTC date/time components.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UtcDateParts {
    pub year: i64,
    /// 1..=12
    pub month: u32,
    /// 1..=31
    pub day: u32,
    /// 0..=23
    pub hour: u32,
    /// 0..=59
    pub minute: u32,
    /// 0..=59
    pub second: u32,
    /// 0..=999
    pub millisecond: u32,
    /// 0 = Sunday ..= 6 = Saturday
    pub weekday: u32,
}

/// Howard Hinnant's `days_from_civil`: converts proleptic Gregorian `(year, month 1..=12, day 1..=31)`
/// to days since 1970-01-01.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64; // [0, 399]
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + (doe as i64) - 719_468
}

/// Howard Hinnant's `civil_from_days`: converts days since 1970-01-01 to
/// proleptic Gregorian `(year, month 1..=12, day 1..=31)`.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}

/// Returns `true` if `year` is a proleptic Gregorian leap year.
pub fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

/// Number of days in `month` (1..=12) of `year`.
pub fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Pure `#![no_std]` ECMAScript `Date` implementation.
#[derive(Clone, Copy, Debug)]
pub struct JsDate {
    epoch_ms: f64,
}

impl JsDate {
    /// Construct from epoch milliseconds (TimeClip per ES2022 §21.4.1.15).
    pub fn from_epoch_ms(ms: f64) -> Self {
        if !ms.is_finite() || f64_abs(ms) > MAX_DATE_MS {
            Self { epoch_ms: f64::NAN }
        } else {
            let clipped = f64_trunc(ms);
            Self {
                epoch_ms: if clipped == 0.0 { 0.0 } else { clipped },
            }
        }
    }

    /// Construct an invalid Date (`NaN`).
    pub const fn invalid() -> Self {
        Self { epoch_ms: f64::NAN }
    }

    /// Construct from UTC calendar components (`month` 1..=12, `day` 1..=31).
    pub fn from_utc_parts(
        year: i64,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
        millisecond: u32,
    ) -> Self {
        // Outside these ranges `days_from_civil` would underflow or overflow; the
        // year bound is far beyond the +-275,760-year ECMAScript time range.
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(-1_000_000..=1_000_000).contains(&year) {
            return Self::invalid();
        }
        let days = days_from_civil(year, month, day);
        let total_ms = days
            .saturating_mul(MS_PER_DAY)
            .saturating_add((hour as i64) * MS_PER_HOUR)
            .saturating_add((minute as i64) * MS_PER_MINUTE)
            .saturating_add((second as i64) * MS_PER_SECOND)
            .saturating_add(millisecond as i64);
        Self::from_epoch_ms(total_ms as f64)
    }

    pub fn is_valid(&self) -> bool {
        self.epoch_ms.is_finite()
    }

    pub fn get_time(&self) -> f64 {
        self.epoch_ms
    }

    /// Decompose into UTC calendar components.
    pub fn utc_parts(&self) -> Option<UtcDateParts> {
        if !self.is_valid() {
            return None;
        }
        let ms_total = f64_floor(self.epoch_ms) as i64;
        let days = ms_total.div_euclid(MS_PER_DAY);
        let day_ms = ms_total.rem_euclid(MS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        let hour = (day_ms / MS_PER_HOUR) as u32;
        let minute = ((day_ms % MS_PER_HOUR) / MS_PER_MINUTE) as u32;
        let second = ((day_ms % MS_PER_MINUTE) / MS_PER_SECOND) as u32;
        let millisecond = (day_ms % MS_PER_SECOND) as u32;
        // 1970-01-01 was Thursday (4)
        let weekday = (days + 4).rem_euclid(7) as u32;
        Some(UtcDateParts {
            year,
            month,
            day,
            hour,
            minute,
            second,
            millisecond,
            weekday,
        })
    }

    /// `Date.prototype.toISOString()`.
    pub fn to_iso_string(&self) -> Result<String, JsError> {
        let p = self
            .utc_parts()
            .ok_or_else(|| JsError::RangeError(String::from("Invalid time value")))?;
        let year_str = if (0..=9999).contains(&p.year) {
            format!("{:04}", p.year)
        } else if p.year < 0 {
            format!("-{:06}", -p.year)
        } else {
            format!("+{:06}", p.year)
        };
        Ok(format!(
            "{}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            year_str, p.month, p.day, p.hour, p.minute, p.second, p.millisecond
        ))
    }

    /// `Date.parse(str)` supporting ISO-8601 date-time formats with optional `Z` or `±HH:MM` offset.
    pub fn parse(input: &str) -> Self {
        parse_iso8601_date(input.trim()).unwrap_or_else(JsDate::invalid)
    }
}

fn parse_iso8601_date(s: &str) -> Option<JsDate> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut pos = 0usize;

    // Year: YYYY or ±YYYYYY
    let year: i64 = if bytes[0] == b'+' || bytes[0] == b'-' {
        let neg = bytes[0] == b'-';
        pos += 1;
        let y = parse_fixed_digits(bytes, &mut pos, 6)? as i64;
        if neg {
            if y == 0 {
                return None; // -000000 is invalid per ES spec
            }
            -y
        } else {
            y
        }
    } else {
        parse_fixed_digits(bytes, &mut pos, 4)? as i64
    };

    let mut month = 1u32;
    let mut day = 1u32;
    if pos < bytes.len() && bytes[pos] == b'-' {
        pos += 1;
        month = parse_fixed_digits(bytes, &mut pos, 2)?;
        if !(1..=12).contains(&month) {
            return None;
        }
        if pos < bytes.len() && bytes[pos] == b'-' {
            pos += 1;
            day = parse_fixed_digits(bytes, &mut pos, 2)?;
            let max_day = days_in_month(year, month);
            if day < 1 || day > max_day {
                return None;
            }
        }
    }

    let mut hour = 0u32;
    let mut minute = 0u32;
    let mut second = 0u32;
    let mut ms = 0u32;
    let mut tz_offset_ms: i64 = 0;

    if pos < bytes.len() {
        if bytes[pos] != b'T' && bytes[pos] != b't' && bytes[pos] != b' ' {
            return None;
        }
        pos += 1;
        hour = parse_fixed_digits(bytes, &mut pos, 2)?;
        if pos >= bytes.len() || bytes[pos] != b':' {
            return None;
        }
        pos += 1;
        minute = parse_fixed_digits(bytes, &mut pos, 2)?;
        if hour > 24 || minute > 59 || (hour == 24 && minute > 0) {
            return None;
        }
        if pos < bytes.len() && bytes[pos] == b':' {
            pos += 1;
            second = parse_fixed_digits(bytes, &mut pos, 2)?;
            if second > 59 || (hour == 24 && second > 0) {
                return None;
            }
            if pos < bytes.len() && bytes[pos] == b'.' {
                pos += 1;
                let frac_start = pos;
                while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                    pos += 1;
                }
                let frac_len = pos - frac_start;
                if frac_len == 0 {
                    return None;
                }
                let d0 = (bytes[frac_start] - b'0') as u32;
                let d1 = if frac_len >= 2 {
                    (bytes[frac_start + 1] - b'0') as u32
                } else {
                    0
                };
                let d2 = if frac_len >= 3 {
                    (bytes[frac_start + 2] - b'0') as u32
                } else {
                    0
                };
                ms = d0 * 100 + d1 * 10 + d2;
                if hour == 24 && ms > 0 {
                    return None;
                }
            }
        }

        // Optional timezone: Z or ±HH:MM
        if pos < bytes.len() {
            match bytes[pos] {
                b'Z' | b'z' => {
                    pos += 1;
                }
                b'+' | b'-' => {
                    let sign: i64 = if bytes[pos] == b'+' { 1 } else { -1 };
                    pos += 1;
                    let tz_h = parse_fixed_digits(bytes, &mut pos, 2)? as i64;
                    if pos < bytes.len() && bytes[pos] == b':' {
                        pos += 1;
                    }
                    let tz_m = parse_fixed_digits(bytes, &mut pos, 2)? as i64;
                    if tz_h > 23 || tz_m > 59 {
                        return None;
                    }
                    tz_offset_ms = sign * (tz_h * MS_PER_HOUR + tz_m * MS_PER_MINUTE);
                }
                _ => return None,
            }
        }
    }

    if pos != bytes.len() {
        return None;
    }

    let base = JsDate::from_utc_parts(year, month, day, hour, minute, second, ms);
    if !base.is_valid() {
        return None;
    }
    Some(JsDate::from_epoch_ms(base.get_time() - (tz_offset_ms as f64)))
}

fn parse_fixed_digits(bytes: &[u8], pos: &mut usize, count: usize) -> Option<u32> {
    if *pos + count > bytes.len() {
        return None;
    }
    let mut acc = 0u32;
    for i in 0..count {
        let b = bytes[*pos + i];
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc * 10 + (b - b'0') as u32;
    }
    *pos += count;
    Some(acc)
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_object_descriptors_and_freeze_seal_invariants() {
        let mut obj = JsObject::new();
        define_property(&mut obj, "a", PropertyDescriptor::data(JsVal::Number(1.0))).unwrap();
        define_property(
            &mut obj,
            "hidden",
            PropertyDescriptor {
                value: JsVal::Str(String::from("secret")),
                writable: true,
                enumerable: false,
                configurable: true,
            },
        )
        .unwrap();

        let desc = get_own_property_descriptor(&obj, "hidden").unwrap();
        assert!(!desc.enumerable);
        assert_eq!(desc.value, JsVal::Str(String::from("secret")));

        // Seal: allows modifying writable property value, forbids adding/deleting/reconfiguring
        object_seal(&mut obj);
        assert!(object_is_sealed(&obj));
        assert!(!object_is_frozen(&obj));
        assert!(obj.set("a", JsVal::Number(2.0)).is_ok());
        assert!(obj.set("new_prop", JsVal::Bool(true)).is_err());
        assert!(obj.delete("a").is_err());

        // Freeze: forbids all value mutations too
        object_freeze(&mut obj);
        assert!(object_is_frozen(&obj));
        assert!(object_is_sealed(&obj));
        assert!(obj.set("a", JsVal::Number(3.0)).is_err());
        assert!(define_property(
            &mut obj,
            "a",
            PropertyDescriptor {
                value: JsVal::Number(99.0),
                writable: false,
                enumerable: true,
                configurable: false,
            },
        )
        .is_err());
        // No-op redefinition with SameValue succeeds per ES spec
        assert!(define_property(
            &mut obj,
            "a",
            PropertyDescriptor {
                value: JsVal::Number(2.0),
                writable: false,
                enumerable: true,
                configurable: false,
            },
        )
        .is_ok());
    }

    #[test]
    fn test_object_assign_keys_values_entries_from_entries() {
        let mut src = JsObject::new();
        src.set("b", JsVal::Number(2.0)).unwrap();
        src.set("10", JsVal::Str(String::from("ten"))).unwrap();
        src.set("2", JsVal::Str(String::from("two"))).unwrap();
        src.set("a", JsVal::Number(1.0)).unwrap();
        define_property(
            &mut src,
            "non_enum",
            PropertyDescriptor::default_defined(JsVal::Bool(true)),
        )
        .unwrap();

        // Array indices come first in numeric order, then string keys in insertion order
        assert_eq!(object_keys(&src), vec!["2", "10", "b", "a"]);
        assert_eq!(
            object_values(&src),
            vec![
                JsVal::Str(String::from("two")),
                JsVal::Str(String::from("ten")),
                JsVal::Number(2.0),
                JsVal::Number(1.0),
            ]
        );

        let entries = object_entries(&src);
        let rebuilt = object_from_entries(&entries);
        assert_eq!(object_keys(&rebuilt), vec!["2", "10", "b", "a"]);
        assert!(!rebuilt.has_own("non_enum"));

        let mut target = JsObject::new();
        target.set("b", JsVal::Number(0.0)).unwrap();
        object_assign(&mut target, &[&src]).unwrap();
        assert_eq!(target.get("b"), Some(&JsVal::Number(2.0)));
        assert!(!target.has_own("non_enum"));

        // Assign into frozen target must fail with TypeError
        object_freeze(&mut target);
        assert!(matches!(
            object_assign(&mut target, &[&src]),
            Err(JsError::TypeError(_))
        ));
    }

    #[test]
    fn test_array_hof_map_filter_reduce_flat_find_some_every() {
        let nums: Vec<JsVal> = (1..=5).map(|n| JsVal::Number(n as f64)).collect();

        let doubled = array_map(&nums, |v, _| JsVal::Number(v.to_number() * 2.0));
        assert_eq!(doubled[4], JsVal::Number(10.0));

        let evens = array_filter(&nums, |v, _| (v.to_number() as i64) % 2 == 0);
        assert_eq!(evens, vec![JsVal::Number(2.0), JsVal::Number(4.0)]);

        let sum = array_reduce(&nums, Some(JsVal::Number(0.0)), |acc, v, _| {
            JsVal::Number(acc.to_number() + v.to_number())
        })
        .unwrap();
        assert_eq!(sum, JsVal::Number(15.0));

        // Empty reduce without initial value throws TypeError
        assert!(matches!(
            array_reduce(&[], None, |a, _, _| a),
            Err(JsError::TypeError(_))
        ));

        let concat_right = array_reduce_right(
            &[
                JsVal::Str(String::from("a")),
                JsVal::Str(String::from("b")),
                JsVal::Str(String::from("c")),
            ],
            None,
            |acc, v, _| JsVal::Str(format!("{}{}", acc.to_js_string(), v.to_js_string())),
        )
        .unwrap();
        assert_eq!(concat_right, JsVal::Str(String::from("cba")));

        let nested = vec![
            JsVal::Number(1.0),
            JsVal::Array(vec![
                JsVal::Number(2.0),
                JsVal::Array(vec![JsVal::Number(3.0)]),
            ]),
        ];
        assert_eq!(
            array_flat(&nested, 2),
            vec![JsVal::Number(1.0), JsVal::Number(2.0), JsVal::Number(3.0)]
        );
        let flat_mapped = array_flat_map(&nums[..2], |v, _| {
            JsVal::Array(vec![v.clone(), JsVal::Number(v.to_number() * 10.0)])
        });
        assert_eq!(
            flat_mapped,
            vec![
                JsVal::Number(1.0),
                JsVal::Number(10.0),
                JsVal::Number(2.0),
                JsVal::Number(20.0),
            ]
        );

        assert_eq!(
            array_find(&nums, |v, _| v.to_number() > 3.0),
            Some(JsVal::Number(4.0))
        );
        assert_eq!(array_find_index(&nums, |v, _| v.to_number() == 99.0), -1);
        assert!(array_some(&nums, |v, _| v.to_number() == 5.0));
        assert!(array_every(&nums, |v, _| v.to_number() > 0.0));
    }

    #[test]
    fn test_array_includes_same_value_zero_slice_splice() {
        let arr = vec![
            JsVal::Number(1.0),
            JsVal::Number(f64::NAN),
            JsVal::Number(-0.0),
            JsVal::Str(String::from("kaleidoscope")),
        ];
        assert!(array_includes(&arr, &JsVal::Number(f64::NAN), 0));
        assert!(array_includes(&arr, &JsVal::Number(0.0), 0));
        assert!(!array_includes(&arr, &JsVal::Number(f64::NAN), 2));
        assert!(array_includes(&arr, &JsVal::Str(String::from("kaleidoscope")), -1));

        let sliced = array_slice(&arr, Some(-2), None);
        assert_eq!(sliced.len(), 2);
        assert_eq!(sliced[1], JsVal::Str(String::from("kaleidoscope")));

        let mut mutable = vec![
            JsVal::Number(10.0),
            JsVal::Number(20.0),
            JsVal::Number(30.0),
            JsVal::Number(40.0),
        ];
        let removed = array_splice(
            &mut mutable,
            1,
            Some(2),
            vec![JsVal::Number(25.0)],
        );
        assert_eq!(removed, vec![JsVal::Number(20.0), JsVal::Number(30.0)]);
        assert_eq!(
            mutable,
            vec![JsVal::Number(10.0), JsVal::Number(25.0), JsVal::Number(40.0)]
        );
    }

    #[test]
    fn test_array_timsort_stability_and_default_sort() {
        // Build 120 tagged objects with 6 distinct keys to exercise TimSort multi-run merging
        let mut items: Vec<JsVal> = Vec::with_capacity(120);
        for i in 0..120usize {
            let key = ((i * 7 + 3) % 6) as f64;
            let mut obj = JsObject::new();
            obj.set("k", JsVal::Number(key)).unwrap();
            obj.set("seq", JsVal::Number(i as f64)).unwrap();
            items.push(JsVal::Object(obj));
        }

        array_sort(&mut items, |a, b| {
            let ka = match a {
                JsVal::Object(o) => o.get("k").unwrap().to_number(),
                _ => 0.0,
            };
            let kb = match b {
                JsVal::Object(o) => o.get("k").unwrap().to_number(),
                _ => 0.0,
            };
            ka.total_cmp(&kb)
        });

        // Verify sorted order AND strict stability (equal keys preserve original `seq` order)
        for pair in items.windows(2) {
            let (JsVal::Object(a), JsVal::Object(b)) = (&pair[0], &pair[1]) else {
                panic!("expected objects");
            };
            let ka = a.get("k").unwrap().to_number();
            let kb = b.get("k").unwrap().to_number();
            assert!(ka <= kb);
            if ka == kb {
                let sa = a.get("seq").unwrap().to_number();
                let sb = b.get("seq").unwrap().to_number();
                assert!(sa < sb, "TimSort violated stability: {} >= {}", sa, sb);
            }
        }

        // Default JS sort puts Undefined at the end and sorts numbers lexicographically
        let mut mixed = vec![
            JsVal::Number(10.0),
            JsVal::Undefined,
            JsVal::Number(2.0),
            JsVal::Number(1.0),
        ];
        array_sort_default(&mut mixed);
        assert_eq!(
            mixed,
            vec![
                JsVal::Number(1.0),
                JsVal::Number(10.0),
                JsVal::Number(2.0),
                JsVal::Undefined,
            ]
        );
    }

    #[test]
    fn test_string_unicode_utf16_slice_substring_at() {
        // "A😀B" has UTF-16 code units: 'A'(0), 0xD83D(1), 0xDE00(2), 'B'(3) => len 4
        let s = "A😀B";
        assert_eq!(str_utf16_len(s), 4);
        assert_eq!(str_char_code_at(s, 0), Some(b'A' as u16));
        assert_eq!(str_char_code_at(s, 1), Some(0xD83D));
        assert_eq!(str_char_code_at(s, 2), Some(0xDE00));
        assert_eq!(str_code_point_at(s, 1), Some(0x1F600));

        assert_eq!(str_slice(s, 1, Some(3)), "😀");
        assert_eq!(str_slice(s, -1, None), "B");
        assert_eq!(str_substring(s, 3, Some(1)), "😀");
        assert_eq!(str_substring(s, -5, Some(1)), "A");
        assert_eq!(str_at(s, -1), Some(String::from("B")));
        assert_eq!(str_at(s, 10), None);
    }

    #[test]
    fn test_string_split_trim_pad_replace_all_search() {
        let ws = "\u{FEFF}\u{00A0}  hello\u{2028} ";
        assert_eq!(str_trim(ws), "hello");
        assert_eq!(str_trim_start(ws), "hello\u{2028} ");
        assert_eq!(str_trim_end(ws), "\u{FEFF}\u{00A0}  hello");

        assert_eq!(str_pad_start("5", 4, "0"), "0005");
        assert_eq!(str_pad_end("hi", 5, "._"), "hi._.");
        assert_eq!(str_replace_all("a-b-c", "-", "::"), "a::b::c");
        assert_eq!(str_replace_all("ab", "", "|"), "|a|b|");

        assert_eq!(str_split("a,b,c,d", Some(","), Some(2)), vec!["a", "b"]);
        assert_eq!(str_split("abc", Some(""), None), vec!["a", "b", "c"]);
        assert!(str_starts_with("hello world", "world", 6));
        assert!(str_ends_with("hello world", "hello", Some(5)));
        assert!(str_includes("hello world", "lo wo", 3));
        assert!(!str_includes("hello world", "hello", 1));
    }

    #[test]
    fn test_json_parse_surrogate_pairs_depth_limit_and_reviver() {
        let parsed = json_parse(r#"{"emoji":"\uD83D\uDE00","nums":[1,2.5,-3e2],"ok":true}"#)
            .unwrap();
        let JsVal::Object(obj) = parsed else {
            panic!("expected object");
        };
        assert_eq!(obj.get("emoji"), Some(&JsVal::Str(String::from("😀"))));
        assert_eq!(
            obj.get("nums"),
            Some(&JsVal::Array(vec![
                JsVal::Number(1.0),
                JsVal::Number(2.5),
                JsVal::Number(-300.0),
            ]))
        );

        // Reviver doubles numbers and drops key "drop"
        let revived = json_parse_with_reviver(r#"{"a":3,"drop":99}"#, |k, v| {
            if k == "drop" {
                JsVal::Undefined
            } else if let JsVal::Number(n) = v {
                JsVal::Number(n * 2.0)
            } else {
                v
            }
        })
        .unwrap();
        let JsVal::Object(robj) = revived else {
            panic!("expected object");
        };
        assert_eq!(robj.get("a"), Some(&JsVal::Number(6.0)));
        assert!(!robj.has_own("drop"));

        // Depth limit exceeded (129 nested arrays)
        let deep = format!("{}{}", "[".repeat(MAX_JSON_DEPTH + 1), "]".repeat(MAX_JSON_DEPTH + 1));
        assert!(matches!(json_parse(&deep), Err(JsError::RangeError(_))));

        // Invalid leading zero rejected per RFC 8259
        assert!(matches!(json_parse("01"), Err(JsError::SyntaxError(_))));
    }

    #[test]
    fn test_json_stringify_cycle_replacer_and_space() {
        // 1. Cycle detection via JsObject::id
        let mut inner = JsObject::with_id(42);
        inner.set("x", JsVal::Number(1.0)).unwrap();
        let mut outer = JsObject::with_id(42);
        outer.set("self", JsVal::Object(inner)).unwrap();
        assert!(matches!(
            json_stringify(&JsVal::Object(outer), None),
            Err(JsError::TypeError(_))
        ));

        // 2. True cyclic graph via JsHeap -> TypeError; shared DAG -> allowed
        let mut heap = JsHeap::new();
        let shared = heap.alloc(HeapVal::Object(vec![(
            String::from("v"),
            HeapVal::Number(7.0),
        )]));
        let dag = heap.alloc(HeapVal::Array(vec![
            HeapVal::Ref(shared),
            HeapVal::Ref(shared),
        ]));
        assert_eq!(
            json_stringify_heap(&heap, dag, None).unwrap(),
            Some(String::from("[{\"v\":7},{\"v\":7}]"))
        );

        let cyc = heap.alloc(HeapVal::Object(Vec::new()));
        if let Some(HeapVal::Object(entries)) = heap.get_mut(cyc) {
            entries.push((String::from("loop"), HeapVal::Ref(cyc)));
        }
        assert!(matches!(
            json_stringify_heap(&heap, cyc, None),
            Err(JsError::TypeError(_))
        ));

        // 3. BigInt throws TypeError; NaN/Infinity become null; replacer + space works
        assert!(matches!(
            json_stringify(&JsVal::BigInt(123), None),
            Err(JsError::TypeError(_))
        ));
        let mut obj = JsObject::new();
        obj.set("n", JsVal::Number(f64::NAN)).unwrap();
        obj.set("keep", JsVal::Number(5.0)).unwrap();
        obj.set("secret", JsVal::Str(String::from("hide"))).unwrap();
        let pretty = json_stringify_with_replacer(
            &JsVal::Object(obj),
            Some(|k: &str, v: &JsVal| {
                if k == "secret" {
                    JsVal::Undefined
                } else {
                    v.clone()
                }
            }),
            Some("  "),
        )
        .unwrap()
        .unwrap();
        assert_eq!(pretty, "{\n  \"n\": null,\n  \"keep\": 5\n}");
    }

    #[test]
    fn test_url_parsing_resolution_and_search_params() {
        let base = Url::parse("https://Example.COM:443/a/b/c.html?x=1&y=hello+world#top").unwrap();
        assert_eq!(base.scheme, "https");
        assert_eq!(base.host, "example.com");
        assert_eq!(base.port, None); // default 443 stripped
        assert_eq!(base.origin(), "https://example.com");
        assert_eq!(base.href(), "https://example.com/a/b/c.html?x=1&y=hello+world#top");

        let resolved = Url::parse_with_base("../d/./e.js?q=rust%20os#sec", &base).unwrap();
        assert_eq!(resolved.href(), "https://example.com/a/d/e.js?q=rust%20os#sec");

        let mut sp = base.search_params();
        assert_eq!(sp.get("y"), Some("hello world"));
        sp.append("a", "first");
        sp.set("x", "42");
        sp.sort();
        assert_eq!(sp.to_query_string(), "a=first&x=42&y=hello+world");
    }

    #[test]
    fn test_text_encoder_decoder_utf8_and_fatal_mode() {
        let enc = TextEncoder::new();
        let bytes = enc.encode("Hello 🌐");
        let dec = TextDecoder::new(false, false);
        assert_eq!(dec.decode(&bytes).unwrap(), "Hello 🌐");

        // encode_into respects buffer boundary without splitting multibyte char
        let mut dst = [0u8; 7];
        let (read_u16, written) = enc.encode_into("Hello 🌐", &mut dst);
        assert_eq!(read_u16, 6); // "Hello "
        assert_eq!(written, 6);

        // BOM stripping vs ignore_bom
        let with_bom = [0xEF, 0xBB, 0xBF, b'o', b'k'];
        assert_eq!(dec.decode(&with_bom).unwrap(), "ok");
        let keep_bom = TextDecoder::new(false, true);
        assert_eq!(keep_bom.decode(&with_bom).unwrap(), "\u{FEFF}ok");

        // Invalid UTF-8: replacement in non-fatal, TypeError in fatal
        let invalid = [b'a', 0xFF, 0xC0, 0xAF, b'b'];
        assert_eq!(dec.decode(&invalid).unwrap(), "a\u{FFFD}\u{FFFD}\u{FFFD}b");
        let fatal_dec = TextDecoder::new(true, false);
        assert!(matches!(
            fatal_dec.decode(&invalid),
            Err(JsError::TypeError(_))
        ));
    }

    #[test]
    fn test_base64_btoa_atob_strict_validation() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(btoa("Kaleidoscope!").unwrap(), "S2FsZWlkb3Njb3BlIQ==");
        assert_eq!(atob("S2FsZWlk\n b3Njb3BlIQ==").unwrap(), "Kaleidoscope!");

        // Reject > 0xFF in btoa
        assert!(btoa("emoji 😀").is_err());
        // Reject bad length, bad char, misplaced padding
        assert!(base64_decode("A").is_err());
        assert!(base64_decode("Zm9$").is_err());
        assert!(base64_decode("Z=9v").is_err());
    }

    #[test]
    fn test_structured_clone_cycles_bigint_and_symbol_rejection() {
        // Value clone preserves BigInt and rejects Symbol
        let mut obj = JsObject::new();
        obj.set("big", JsVal::BigInt(170_141_183_460_469_231_731_687_303_715_884_105_727))
            .unwrap();
        let cloned = structured_clone(&JsVal::Object(obj.clone())).unwrap();
        assert_eq!(cloned, JsVal::Object(obj));

        let with_sym = JsVal::Array(vec![JsVal::Symbol(1, String::from("s"))]);
        assert!(matches!(
            structured_clone(&with_sym),
            Err(JsError::DataCloneError(_))
        ));

        // Cycle-safe graph clone preserves self-cycle & mutual cycle in fresh heap
        let mut heap = JsHeap::new();
        let a = heap.alloc(HeapVal::Object(Vec::new()));
        let b = heap.alloc(HeapVal::Object(vec![
            (String::from("back"), HeapVal::Ref(a)),
            (String::from("big"), HeapVal::BigInt(-999_999_999_999)),
        ]));
        if let Some(HeapVal::Object(entries)) = heap.get_mut(a) {
            entries.push((String::from("self"), HeapVal::Ref(a)));
            entries.push((String::from("peer"), HeapVal::Ref(b)));
        }

        let (cloned_heap, cloned_a) = structured_clone_heap(&heap, a).unwrap();
        assert_eq!(cloned_heap.len(), 2);
        let HeapVal::Object(a_entries) = cloned_heap.get(cloned_a).unwrap() else {
            panic!("expected cloned object");
        };
        assert_eq!(a_entries[0], (String::from("self"), HeapVal::Ref(cloned_a)));
        let HeapVal::Ref(cloned_b) = a_entries[1].1 else {
            panic!("expected peer ref");
        };
        let HeapVal::Object(b_entries) = cloned_heap.get(cloned_b).unwrap() else {
            panic!("expected peer object");
        };
        assert_eq!(b_entries[0], (String::from("back"), HeapVal::Ref(cloned_a)));
        assert_eq!(
            b_entries[1],
            (String::from("big"), HeapVal::BigInt(-999_999_999_999))
        );

        // Heap containing Symbol is rejected with DataCloneError
        let mut bad_heap = JsHeap::new();
        let sym_root = bad_heap.alloc(HeapVal::Array(vec![HeapVal::Symbol(
            9,
            String::from("nope"),
        )]));
        assert!(matches!(
            structured_clone_heap(&bad_heap, sym_root),
            Err(JsError::DataCloneError(_))
        ));
    }

    #[test]
    fn test_js_date_iso8601_leap_years_and_timezones() {
        // Unix epoch
        let epoch = JsDate::from_epoch_ms(0.0);
        assert_eq!(epoch.to_iso_string().unwrap(), "1970-01-01T00:00:00.000Z");
        assert_eq!(epoch.utc_parts().unwrap().weekday, 4); // Thursday

        // Leap years: 2000 & 2024 valid; 1900 & 2023 invalid Feb 29
        let leap_2000 = JsDate::parse("2000-02-29T12:34:56.789Z");
        assert!(leap_2000.is_valid());
        assert_eq!(leap_2000.to_iso_string().unwrap(), "2000-02-29T12:34:56.789Z");

        let leap_2024 = JsDate::parse("2024-02-29T00:00:00Z");
        assert!(leap_2024.is_valid());
        assert_eq!(leap_2024.to_iso_string().unwrap(), "2024-02-29T00:00:00.000Z");

        assert!(!JsDate::parse("1900-02-29T00:00:00Z").is_valid());
        assert!(!JsDate::parse("2023-02-29T00:00:00Z").is_valid());

        // Timezone offset normalization (+02:00 -> subtract 2h for UTC)
        let tz = JsDate::parse("2026-12-03T14:30:00+02:00");
        assert_eq!(tz.to_iso_string().unwrap(), "2026-12-03T12:30:00.000Z");

        // Pre-1970 negative epoch timestamp
        let moon = JsDate::parse("1969-07-20T20:17:40.000Z");
        assert!(moon.get_time() < 0.0);
        assert_eq!(moon.to_iso_string().unwrap(), "1969-07-20T20:17:40.000Z");

        // Invalid date toISOString throws RangeError
        assert!(matches!(
            JsDate::invalid().to_iso_string(),
            Err(JsError::RangeError(_))
        ));
    }

    #[test]
    fn from_utc_parts_out_of_range_is_invalid_not_a_panic() {
        // Found by fuzz_es2024_stdlib_crypto: day 0 underflowed in days_from_civil.
        assert!(!JsDate::from_utc_parts(2020, 1, 0, 0, 0, 0, 0).is_valid());
        assert!(!JsDate::from_utc_parts(2020, 0, 1, 0, 0, 0, 0).is_valid());
        assert!(!JsDate::from_utc_parts(2020, 13, 1, 0, 0, 0, 0).is_valid());
        assert!(!JsDate::from_utc_parts(i64::MAX, 1, 1, 0, 0, 0, 0).is_valid());
        assert!(JsDate::from_utc_parts(2020, 2, 29, 0, 0, 0, 0).is_valid());
    }
}
