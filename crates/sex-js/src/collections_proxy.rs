// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` ECMAScript Collections, Proxy/Reflect, and Lightweight Intl Runtime.
//!
//! Provides:
//! - [`JsMap`]: Insertion-ordered map with ECMAScript SameValueZero key semantics
//!   (`NaN == NaN`, `-0 === +0`, strict type discrimination).
//! - [`JsSet`]: Insertion-ordered set with SameValueZero semantics and set algebra helpers.
//! - [`JsWeakMap`]: Object-ID (`GcRef`) keyed weak map with an explicit GC sweep hook
//!   ([`JsWeakMap::sweep_dead`] / [`JsWeakMap::sweep_with_heap`]).
//! - [`JsProxy`] & [`Reflect`]: Full ECMAScript proxy traps (`get`, `set`, `has`,
//!   `delete_property`, `apply`, `construct`) plus revocable proxy support
//!   ([`JsProxy::revocable`] + [`RevokeHandle`]).
//! - [`IntlNumberFormat`] & [`IntlDateTimeFormat`]: Pure `#![no_std]` locale-aware
//!   number (decimal/currency/percent) and Gregorian date/time formatters.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use crate::fast_vm::VmValue;
use crate::generational_gc::{GcRef, GenGcHeap};

// ---------------------------------------------------------------------------
// SameValueZero Key Canonicalization (ES2022 §7.2.11)
// ---------------------------------------------------------------------------

/// ECMAScript SameValueZero equality for [`VmValue`].
///
/// Key rules:
/// - `NaN` equals `NaN`
/// - `-0.0` equals `+0.0` (and `Int(0)`)
/// - Exact integer floats equal the corresponding `Int(n)`
/// - No implicit cross-type coercion (`Int(1) != Bool(true)`)
pub fn same_value_zero(a: VmValue, b: VmValue) -> bool {
    CanonicalKey::from_vm_value(a) == CanonicalKey::from_vm_value(b)
}

/// Canonical representation of a [`VmValue`] under ECMAScript SameValueZero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum CanonicalKey {
    Undefined,
    Null,
    Bool(bool),
    Int(i64),
    FloatBits(u64),
    NaN,
    Str(u32),
    Obj(u32, u32),
    Promise(u64),
    Func(u16),
    Regex(u16),
}

impl CanonicalKey {
    fn from_vm_value(v: VmValue) -> Self {
        match v {
            VmValue::Undefined => Self::Undefined,
            VmValue::Null => Self::Null,
            VmValue::Bool(b) => Self::Bool(b),
            VmValue::Int(n) => Self::Int(n),
            VmValue::Float(f) => {
                if f.is_nan() {
                    Self::NaN
                } else if f == 0.0 {
                    // Normalize both -0.0 and +0.0 to Int(0).
                    Self::Int(0)
                } else if !f.is_infinite() {
                    let as_i = f as i64;
                    if (as_i as f64) == f {
                        Self::Int(as_i)
                    } else {
                        Self::FloatBits(f.to_bits())
                    }
                } else {
                    Self::FloatBits(f.to_bits())
                }
            }
            VmValue::Str(s) => Self::Str(s.raw()),
            VmValue::Obj(r) => Self::Obj(r.index(), r.epoch()),
            VmValue::Promise(p) => Self::Promise(p.0),
            VmValue::Func(f) => Self::Func(f),
            VmValue::Regex(rx) => Self::Regex(rx),
        }
    }
}

/// Normalizes `-0.0` to `+0.0` per ES2022 §24.1.3.9 (`Map.prototype.set` step 5)
/// and §24.2.3.1 (`Set.prototype.add` step 5).
#[inline]
fn normalize_key_value(v: VmValue) -> VmValue {
    match v {
        VmValue::Float(f) if f == 0.0 => VmValue::Float(0.0),
        other => other,
    }
}

// ---------------------------------------------------------------------------
// JsMap (ES2022 §24.1)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct MapEntry {
    canonical: CanonicalKey,
    key: VmValue,
    value: VmValue,
    alive: bool,
}

/// Insertion-ordered ECMAScript `Map` using SameValueZero key equality.
///
/// Updating an existing key preserves its insertion position; deleting and
/// re-inserting a key appends it to the end of the iteration order.
#[derive(Clone, Debug, Default)]
pub struct JsMap {
    entries: Vec<MapEntry>,
    index: BTreeMap<CanonicalKey, usize>,
    live_count: usize,
}

impl JsMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of live key-value pairs in the map (`map.size`).
    #[inline]
    pub const fn size(&self) -> usize {
        self.live_count
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.live_count == 0
    }

    /// Inserts or updates `key -> value` with SameValueZero equality.
    pub fn set(&mut self, key: VmValue, value: VmValue) -> &mut Self {
        let norm_key = normalize_key_value(key);
        let canonical = CanonicalKey::from_vm_value(norm_key);
        if let Some(&slot) = self.index.get(&canonical) {
            self.entries[slot].value = value;
        } else {
            let slot = self.entries.len();
            self.entries.push(MapEntry {
                canonical,
                key: norm_key,
                value,
                alive: true,
            });
            self.index.insert(canonical, slot);
            self.live_count += 1;
        }
        self
    }

    /// Looks up `key` using SameValueZero equality.
    pub fn get(&self, key: VmValue) -> Option<VmValue> {
        let canonical = CanonicalKey::from_vm_value(key);
        let &slot = self.index.get(&canonical)?;
        let entry = &self.entries[slot];
        if entry.alive {
            Some(entry.value)
        } else {
            None
        }
    }

    /// Returns `true` if `key` is present under SameValueZero equality.
    pub fn has(&self, key: VmValue) -> bool {
        let canonical = CanonicalKey::from_vm_value(key);
        self.index.contains_key(&canonical)
    }

    /// Removes `key` if present, returning `true` if an entry was deleted.
    pub fn delete(&mut self, key: VmValue) -> bool {
        let canonical = CanonicalKey::from_vm_value(key);
        if let Some(slot) = self.index.remove(&canonical) {
            self.entries[slot].alive = false;
            self.live_count -= 1;
            // Compact tombstones when over half the backing table is dead.
            if self.entries.len() > 32 && self.live_count * 2 < self.entries.len() {
                self.compact();
            }
            true
        } else {
            false
        }
    }

    /// Removes all entries from the map.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.index.clear();
        self.live_count = 0;
    }

    /// Returns all keys in insertion order.
    pub fn keys(&self) -> Vec<VmValue> {
        self.entries
            .iter()
            .filter(|e| e.alive)
            .map(|e| e.key)
            .collect()
    }

    /// Returns all values in insertion order.
    pub fn values(&self) -> Vec<VmValue> {
        self.entries
            .iter()
            .filter(|e| e.alive)
            .map(|e| e.value)
            .collect()
    }

    /// Returns all `(key, value)` pairs in insertion order.
    pub fn entries(&self) -> Vec<(VmValue, VmValue)> {
        self.entries
            .iter()
            .filter(|e| e.alive)
            .map(|e| (e.key, e.value))
            .collect()
    }

    /// Invokes `callback(value, key)` for every entry in insertion order (ES2022 `Map.prototype.forEach`).
    pub fn for_each(&self, mut callback: impl FnMut(VmValue, VmValue)) {
        for entry in &self.entries {
            if entry.alive {
                callback(entry.value, entry.key);
            }
        }
    }

    fn compact(&mut self) {
        let mut compacted = Vec::with_capacity(self.live_count);
        self.index.clear();
        for entry in self.entries.drain(..) {
            if entry.alive {
                let idx = compacted.len();
                self.index.insert(entry.canonical, idx);
                compacted.push(entry);
            }
        }
        self.entries = compacted;
    }
}

// ---------------------------------------------------------------------------
// JsSet (ES2022 §24.2)
// ---------------------------------------------------------------------------

/// Insertion-ordered ECMAScript `Set` using SameValueZero value equality.
#[derive(Clone, Debug, Default)]
pub struct JsSet {
    inner: JsMap,
}

impl JsSet {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub const fn size(&self) -> usize {
        self.inner.size()
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Inserts `value` if not already present (SameValueZero).
    pub fn add(&mut self, value: VmValue) -> &mut Self {
        let norm = normalize_key_value(value);
        self.inner.set(norm, norm);
        self
    }

    /// Returns `true` if `value` is in the set under SameValueZero.
    #[inline]
    pub fn has(&self, value: VmValue) -> bool {
        self.inner.has(value)
    }

    /// Removes `value` from the set, returning `true` if it was present.
    #[inline]
    pub fn delete(&mut self, value: VmValue) -> bool {
        self.inner.delete(value)
    }

    #[inline]
    pub fn clear(&mut self) {
        self.inner.clear();
    }

    /// Returns all values in insertion order.
    #[inline]
    pub fn values(&self) -> Vec<VmValue> {
        self.inner.keys()
    }

    /// Returns `(value, value)` pairs in insertion order (ES2022 `Set.prototype.entries`).
    #[inline]
    pub fn entries(&self) -> Vec<(VmValue, VmValue)> {
        self.inner.entries()
    }

    /// Invokes `callback(value)` for each value in insertion order.
    pub fn for_each(&self, mut callback: impl FnMut(VmValue)) {
        for v in self.inner.keys() {
            callback(v);
        }
    }

    /// Returns a new [`JsSet`] containing all elements from `self` and `other`.
    pub fn union(&self, other: &JsSet) -> JsSet {
        let mut out = self.clone();
        for v in other.values() {
            out.add(v);
        }
        out
    }

    /// Returns a new [`JsSet`] containing elements present in both `self` and `other`.
    pub fn intersection(&self, other: &JsSet) -> JsSet {
        let mut out = JsSet::new();
        for v in self.values() {
            if other.has(v) {
                out.add(v);
            }
        }
        out
    }

    /// Returns a new [`JsSet`] containing elements in `self` that are not in `other`.
    pub fn difference(&self, other: &JsSet) -> JsSet {
        let mut out = JsSet::new();
        for v in self.values() {
            if !other.has(v) {
                out.add(v);
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// JsWeakMap (ES2022 §24.3)
// ---------------------------------------------------------------------------

/// Object-ID (`GcRef`) keyed weak map with an explicit GC sweep hook.
///
/// Keys are `(index, epoch)` pairs from [`GcRef`], preventing ABA collisions when
/// object slots are recycled across GC cycles.
#[derive(Clone, Debug, Default)]
pub struct JsWeakMap {
    entries: BTreeMap<(u32, u32), (GcRef, VmValue)>,
}

impl JsWeakMap {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    fn key_id(r: GcRef) -> (u32, u32) {
        (r.index(), r.epoch())
    }

    /// Associates `key` (an object [`GcRef`]) with `value`.
    pub fn set(&mut self, key: GcRef, value: VmValue) -> &mut Self {
        self.entries.insert(Self::key_id(key), (key, value));
        self
    }

    /// Returns the value associated with `key`, if present.
    pub fn get(&self, key: GcRef) -> Option<VmValue> {
        self.entries.get(&Self::key_id(key)).map(|&(_, v)| v)
    }

    /// Returns `true` if `key` has an entry in this weak map.
    pub fn has(&self, key: GcRef) -> bool {
        self.entries.contains_key(&Self::key_id(key))
    }

    /// Removes `key`, returning `true` if an entry existed.
    pub fn delete(&mut self, key: GcRef) -> bool {
        self.entries.remove(&Self::key_id(key)).is_some()
    }

    /// Number of currently tracked entries (before the next GC sweep).
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// GC sweep hook: removes all entries whose object key fails `is_alive(gc_ref)`.
    ///
    /// Returns the number of dead entries swept.
    pub fn sweep_dead(&mut self, is_alive: impl Fn(GcRef) -> bool) -> usize {
        let before = self.entries.len();
        self.entries.retain(|_, (gc_ref, _)| is_alive(*gc_ref));
        before - self.entries.len()
    }

    /// Convenience GC sweep hook wired directly to [`GenGcHeap::is_alive`].
    pub fn sweep_with_heap(&mut self, heap: &GenGcHeap) -> usize {
        self.sweep_dead(|r| heap.is_alive(r))
    }
}

// ---------------------------------------------------------------------------
// JsProxy & Reflect (ES2022 §28.1 & §28.2)
// ---------------------------------------------------------------------------

/// Errors raised by [`JsProxy`] or [`Reflect`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProxyError {
    /// Attempted an operation on a revoked [`JsProxy`].
    Revoked,
    /// Target object is not callable (`apply` trap / `Reflect::apply`).
    NotCallable,
    /// Target object is not constructible (`construct` trap / `Reflect::construct`).
    NotConstructible,
    /// Custom TypeError or invariant violation raised by a trap.
    TrapError(String),
}

/// Callback signature for callable targets (`apply`).
pub type ApplyFn = Box<dyn Fn(&[VmValue]) -> Result<VmValue, ProxyError>>;
/// Callback signature for constructible targets (`construct`).
pub type ConstructFn = Box<dyn Fn(&[VmValue]) -> Result<ProxyTarget, ProxyError>>;

/// Target object wrapped by a [`JsProxy`] or operated on via [`Reflect`].
pub struct ProxyTarget {
    pub props: BTreeMap<String, VmValue>,
    pub extensible: bool,
    pub callable: Option<ApplyFn>,
    pub constructible: Option<ConstructFn>,
}

impl Default for ProxyTarget {
    fn default() -> Self {
        Self::new()
    }
}

impl ProxyTarget {
    pub fn new() -> Self {
        Self {
            props: BTreeMap::new(),
            extensible: true,
            callable: None,
            constructible: None,
        }
    }

    pub fn with_callable(
        mut self,
        f: impl Fn(&[VmValue]) -> Result<VmValue, ProxyError> + 'static,
    ) -> Self {
        self.callable = Some(Box::new(f));
        self
    }

    pub fn with_constructible(
        mut self,
        f: impl Fn(&[VmValue]) -> Result<ProxyTarget, ProxyError> + 'static,
    ) -> Self {
        self.constructible = Some(Box::new(f));
        self
    }
}

/// Default ECMAScript `Reflect` operations (ES2022 §28.1).
pub struct Reflect;

impl Reflect {
    /// `Reflect.get(target, prop)`
    pub fn get(target: &ProxyTarget, prop: &str) -> VmValue {
        target
            .props
            .get(prop)
            .copied()
            .unwrap_or(VmValue::Undefined)
    }

    /// `Reflect.set(target, prop, value)`
    pub fn set(target: &mut ProxyTarget, prop: &str, value: VmValue) -> bool {
        if !target.extensible && !target.props.contains_key(prop) {
            return false;
        }
        target.props.insert(String::from(prop), value);
        true
    }

    /// `Reflect.has(target, prop)` (`prop in target`)
    pub fn has(target: &ProxyTarget, prop: &str) -> bool {
        target.props.contains_key(prop)
    }

    /// `Reflect.deleteProperty(target, prop)` (`delete target[prop]`)
    pub fn delete_property(target: &mut ProxyTarget, prop: &str) -> bool {
        target.props.remove(prop);
        true
    }

    /// `Reflect.apply(target, args)`
    pub fn apply(target: &ProxyTarget, args: &[VmValue]) -> Result<VmValue, ProxyError> {
        match &target.callable {
            Some(f) => f(args),
            None => Err(ProxyError::NotCallable),
        }
    }

    /// `Reflect.construct(target, args)`
    pub fn construct(target: &ProxyTarget, args: &[VmValue]) -> Result<ProxyTarget, ProxyError> {
        match &target.constructible {
            Some(f) => f(args),
            None => Err(ProxyError::NotConstructible),
        }
    }

    /// `Reflect.ownKeys(target)`
    pub fn own_keys(target: &ProxyTarget) -> Vec<String> {
        target.props.keys().cloned().collect()
    }
}

/// Optional trap table for a [`JsProxy`].
///
/// Any trap set to `None` transparently falls through to the corresponding
/// [`Reflect`] operation on the target object.
#[derive(Default)]
pub struct ProxyHandler {
    pub get: Option<Box<dyn Fn(&ProxyTarget, &str) -> Result<VmValue, ProxyError>>>,
    pub set: Option<Box<dyn Fn(&mut ProxyTarget, &str, VmValue) -> Result<bool, ProxyError>>>,
    pub has: Option<Box<dyn Fn(&ProxyTarget, &str) -> Result<bool, ProxyError>>>,
    pub delete_property: Option<Box<dyn Fn(&mut ProxyTarget, &str) -> Result<bool, ProxyError>>>,
    pub apply: Option<Box<dyn Fn(&ProxyTarget, &[VmValue]) -> Result<VmValue, ProxyError>>>,
    pub construct: Option<Box<dyn Fn(&ProxyTarget, &[VmValue]) -> Result<ProxyTarget, ProxyError>>>,
}

/// Revocation handle returned by [`JsProxy::revocable`].
#[derive(Clone, Debug)]
pub struct RevokeHandle {
    revoked: Rc<Cell<bool>>,
}

impl RevokeHandle {
    /// Permanently revokes the associated [`JsProxy`].
    #[inline]
    pub fn revoke(&self) {
        self.revoked.set(true);
    }

    /// Returns `true` if the proxy has been revoked.
    #[inline]
    pub fn is_revoked(&self) -> bool {
        self.revoked.get()
    }
}

/// ECMAScript `Proxy` object supporting all 6 core traps + revocable proxies.
pub struct JsProxy {
    target: ProxyTarget,
    handler: ProxyHandler,
    revoked: Rc<Cell<bool>>,
}

impl JsProxy {
    /// Creates a non-revocable `new Proxy(target, handler)`.
    pub fn new(target: ProxyTarget, handler: ProxyHandler) -> Self {
        Self {
            target,
            handler,
            revoked: Rc::new(Cell::new(false)),
        }
    }

    /// Creates a revocable `Proxy.revocable(target, handler)` pair.
    pub fn revocable(target: ProxyTarget, handler: ProxyHandler) -> (Self, RevokeHandle) {
        let revoked = Rc::new(Cell::new(false));
        let handle = RevokeHandle {
            revoked: Rc::clone(&revoked),
        };
        let proxy = Self {
            target,
            handler,
            revoked,
        };
        (proxy, handle)
    }

    #[inline]
    pub fn is_revoked(&self) -> bool {
        self.revoked.get()
    }

    #[inline]
    fn check_revoked(&self) -> Result<(), ProxyError> {
        if self.revoked.get() {
            Err(ProxyError::Revoked)
        } else {
            Ok(())
        }
    }

    /// `[[Get]]` trap (falls back to [`Reflect::get`]).
    pub fn get(&self, prop: &str) -> Result<VmValue, ProxyError> {
        self.check_revoked()?;
        if let Some(trap) = &self.handler.get {
            trap(&self.target, prop)
        } else {
            Ok(Reflect::get(&self.target, prop))
        }
    }

    /// `[[Set]]` trap (falls back to [`Reflect::set`]).
    pub fn set(&mut self, prop: &str, value: VmValue) -> Result<bool, ProxyError> {
        self.check_revoked()?;
        if let Some(trap) = &self.handler.set {
            trap(&mut self.target, prop, value)
        } else {
            Ok(Reflect::set(&mut self.target, prop, value))
        }
    }

    /// `[[HasProperty]]` trap (falls back to [`Reflect::has`]).
    pub fn has(&self, prop: &str) -> Result<bool, ProxyError> {
        self.check_revoked()?;
        if let Some(trap) = &self.handler.has {
            trap(&self.target, prop)
        } else {
            Ok(Reflect::has(&self.target, prop))
        }
    }

    /// `[[Delete]]` trap (falls back to [`Reflect::delete_property`]).
    pub fn delete_property(&mut self, prop: &str) -> Result<bool, ProxyError> {
        self.check_revoked()?;
        if let Some(trap) = &self.handler.delete_property {
            trap(&mut self.target, prop)
        } else {
            Ok(Reflect::delete_property(&mut self.target, prop))
        }
    }

    /// `[[Call]]` trap (falls back to [`Reflect::apply`]).
    pub fn apply(&self, args: &[VmValue]) -> Result<VmValue, ProxyError> {
        self.check_revoked()?;
        if let Some(trap) = &self.handler.apply {
            trap(&self.target, args)
        } else {
            Reflect::apply(&self.target, args)
        }
    }

    /// `[[Construct]]` trap (falls back to [`Reflect::construct`]).
    pub fn construct(&self, args: &[VmValue]) -> Result<ProxyTarget, ProxyError> {
        self.check_revoked()?;
        if let Some(trap) = &self.handler.construct {
            trap(&self.target, args)
        } else {
            Reflect::construct(&self.target, args)
        }
    }

    /// Read-only access to the underlying target (if not revoked).
    pub fn target(&self) -> Result<&ProxyTarget, ProxyError> {
        self.check_revoked()?;
        Ok(&self.target)
    }
}

// ---------------------------------------------------------------------------
// Lightweight IntlNumberFormat (ECMA-402)
// ---------------------------------------------------------------------------

/// Formatting style for [`IntlNumberFormat`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NumberStyle {
    Decimal,
    Currency(String),
    Percent,
}

/// Locale formatting conventions for numbers.
#[derive(Clone, Copy, Debug)]
struct NumberLocaleSpec {
    group_sep: &'static str,
    decimal_sep: &'static str,
    currency_after: bool,
    currency_space: bool,
}

fn number_locale_spec(locale: &str) -> NumberLocaleSpec {
    let lower = locale.to_ascii_lowercase();
    if lower.starts_with("de") {
        NumberLocaleSpec {
            group_sep: ".",
            decimal_sep: ",",
            currency_after: true,
            currency_space: true,
        }
    } else if lower.starts_with("fr") {
        NumberLocaleSpec {
            group_sep: "\u{202F}",
            decimal_sep: ",",
            currency_after: true,
            currency_space: true,
        }
    } else if lower.starts_with("ja") {
        NumberLocaleSpec {
            group_sep: ",",
            decimal_sep: ".",
            currency_after: false,
            currency_space: false,
        }
    } else {
        // Default: en-US / en-GB style.
        NumberLocaleSpec {
            group_sep: ",",
            decimal_sep: ".",
            currency_after: false,
            currency_space: false,
        }
    }
}

fn currency_symbol(code: &str) -> &str {
    match code {
        "USD" => "$",
        "EUR" => "€",
        "GBP" => "£",
        "JPY" => "¥",
        other => other,
    }
}

/// Lightweight `#![no_std]` `Intl.NumberFormat` implementation.
#[derive(Clone, Debug)]
pub struct IntlNumberFormat {
    pub locale: String,
    pub style: NumberStyle,
    pub use_grouping: bool,
    pub minimum_fraction_digits: usize,
    pub maximum_fraction_digits: usize,
}

impl IntlNumberFormat {
    /// Creates a decimal formatter for `locale` (e.g. `"en-US"`, `"de-DE"`, `"fr-FR"`, `"ja-JP"`).
    pub fn new(locale: impl Into<String>) -> Self {
        Self {
            locale: locale.into(),
            style: NumberStyle::Decimal,
            use_grouping: true,
            minimum_fraction_digits: 0,
            maximum_fraction_digits: 3,
        }
    }

    /// Creates a currency formatter for `locale` and ISO-4217 currency `code` (e.g. `"USD"`, `"EUR"`, `"JPY"`).
    pub fn currency(locale: impl Into<String>, code: impl Into<String>) -> Self {
        let code_str = code.into();
        let frac = if code_str == "JPY" { 0 } else { 2 };
        Self {
            locale: locale.into(),
            style: NumberStyle::Currency(code_str),
            use_grouping: true,
            minimum_fraction_digits: frac,
            maximum_fraction_digits: frac,
        }
    }

    /// Creates a percentage formatter for `locale`.
    pub fn percent(locale: impl Into<String>) -> Self {
        Self {
            locale: locale.into(),
            style: NumberStyle::Percent,
            use_grouping: true,
            minimum_fraction_digits: 0,
            maximum_fraction_digits: 0,
        }
    }

    /// Formats an integer according to this formatter's locale and options.
    pub fn format_i64(&self, value: i64) -> String {
        self.format_f64(value as f64)
    }

    /// Formats an IEEE-754 `f64` according to this formatter's locale and options.
    pub fn format_f64(&self, value: f64) -> String {
        if value.is_nan() {
            return String::from("NaN");
        }
        let neg = value.is_sign_negative() && value != 0.0;
        let abs_val = if value < 0.0 { -value } else { value };
        if abs_val.is_infinite() {
            return if neg {
                String::from("-∞")
            } else {
                String::from("∞")
            };
        }

        let spec = number_locale_spec(&self.locale);
        let scaled_val = match self.style {
            NumberStyle::Percent => abs_val * 100.0,
            _ => abs_val,
        };

        let max_frac = self.maximum_fraction_digits.min(9);
        let min_frac = self.minimum_fraction_digits.min(max_frac);

        let mut pow10: u64 = 1;
        for _ in 0..max_frac {
            pow10 *= 10;
        }
        let rounded_scaled = (scaled_val * (pow10 as f64) + 0.5) as u64;
        let int_part = rounded_scaled / pow10;
        let frac_part = rounded_scaled % pow10;

        // Format integer part with optional 3-digit grouping.
        let int_raw = format!("{}", int_part);
        let int_formatted = if self.use_grouping && int_raw.len() > 3 {
            let bytes = int_raw.as_bytes();
            let mut out = String::with_capacity(bytes.len() + bytes.len() / 3);
            let first_group = bytes.len() % 3;
            let mut idx = 0;
            if first_group > 0 {
                out.push_str(&int_raw[..first_group]);
                idx = first_group;
            }
            while idx < bytes.len() {
                if idx > 0 {
                    out.push_str(spec.group_sep);
                }
                out.push_str(&int_raw[idx..idx + 3]);
                idx += 3;
            }
            out
        } else {
            int_raw
        };

        // Format fractional part respecting min/max fraction digits.
        let mut num_str = int_formatted;
        if max_frac > 0 {
            let mut frac_buf = format!("{:0width$}", frac_part, width = max_frac);
            while frac_buf.len() > min_frac && frac_buf.ends_with('0') {
                frac_buf.pop();
            }
            if !frac_buf.is_empty() {
                num_str.push_str(spec.decimal_sep);
                num_str.push_str(&frac_buf);
            }
        }

        let sign = if neg { "-" } else { "" };
        match &self.style {
            NumberStyle::Decimal => format!("{}{}", sign, num_str),
            NumberStyle::Percent => format!("{}{}%", sign, num_str),
            NumberStyle::Currency(code) => {
                let sym = currency_symbol(code);
                if spec.currency_after {
                    if spec.currency_space {
                        format!("{}{} {}", sign, num_str, sym)
                    } else {
                        format!("{}{}{}", sign, num_str, sym)
                    }
                } else if spec.currency_space {
                    format!("{}{} {}", sign, sym, num_str)
                } else {
                    format!("{}{}{}", sign, sym, num_str)
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Lightweight IntlDateTimeFormat (ECMA-402)
// ---------------------------------------------------------------------------

/// Date/time verbosity style for [`IntlDateTimeFormat`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateTimeStyle {
    Short,
    Medium,
    Long,
}

/// Broken-down UTC Gregorian date-time components.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateTimeParts {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// `0 = Sunday, 1 = Monday, ..., 6 = Saturday`.
    pub weekday: u8,
}

impl DateTimeParts {
    /// Converts Unix epoch milliseconds (UTC) into Gregorian [`DateTimeParts`]
    /// using Howard Hinnant's exact `#![no_std]` civil-from-days algorithm.
    pub fn from_epoch_ms(epoch_ms: i64) -> Self {
        let total_secs = epoch_ms.div_euclid(1000);
        let days = total_secs.div_euclid(86_400);
        let secs_of_day = total_secs.rem_euclid(86_400) as u32;

        let hour = (secs_of_day / 3600) as u8;
        let minute = ((secs_of_day % 3600) / 60) as u8;
        let second = (secs_of_day % 60) as u8;

        // 1970-01-01 was Thursday (4).
        let weekday = (days + 4).rem_euclid(7) as u8;

        // Civil-from-days (shift epoch from 1970-01-01 to 0000-03-01).
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = (z - era * 146_097) as u64; // [0, 146096]
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
        let y = (yoe as i64) + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
        let mp = (5 * doy + 2) / 153; // [0, 11]
        let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
        let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
        let year = (y + if m <= 2 { 1 } else { 0 }) as i32;

        Self {
            year,
            month: m as u8,
            day: d as u8,
            hour,
            minute,
            second,
            weekday,
        }
    }
}

const EN_MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const EN_MONTHS_LONG: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DE_MONTHS_LONG: [&str; 12] = [
    "Januar",
    "Februar",
    "März",
    "April",
    "Mai",
    "Juni",
    "Juli",
    "August",
    "September",
    "Oktober",
    "November",
    "Dezember",
];

/// Lightweight `#![no_std]` `Intl.DateTimeFormat` implementation.
#[derive(Clone, Debug)]
pub struct IntlDateTimeFormat {
    pub locale: String,
    pub date_style: Option<DateTimeStyle>,
    pub time_style: Option<DateTimeStyle>,
    pub hour12: Option<bool>,
}

impl IntlDateTimeFormat {
    /// Creates a date formatter for `locale` with `DateTimeStyle::Short`.
    pub fn new(locale: impl Into<String>) -> Self {
        Self {
            locale: locale.into(),
            date_style: Some(DateTimeStyle::Short),
            time_style: None,
            hour12: None,
        }
    }

    /// Configures both date and time formatting styles.
    pub fn with_styles(
        locale: impl Into<String>,
        date_style: Option<DateTimeStyle>,
        time_style: Option<DateTimeStyle>,
    ) -> Self {
        Self {
            locale: locale.into(),
            date_style,
            time_style,
            hour12: None,
        }
    }

    /// Formats a UTC Unix epoch timestamp in milliseconds.
    pub fn format_epoch_ms(&self, epoch_ms: i64) -> String {
        self.format_parts(DateTimeParts::from_epoch_ms(epoch_ms))
    }

    /// Formats broken-down [`DateTimeParts`] according to locale and styles.
    pub fn format_parts(&self, p: DateTimeParts) -> String {
        let lower = self.locale.to_ascii_lowercase();
        let m_idx = (p.month.saturating_sub(1) as usize).min(11);

        let date_str = self.date_style.map(|style| {
            if lower.starts_with("de") {
                match style {
                    DateTimeStyle::Short => format!("{:02}.{:02}.{}", p.day, p.month, p.year),
                    DateTimeStyle::Medium => {
                        format!("{:02}.{:02}.{}", p.day, p.month, p.year)
                    }
                    DateTimeStyle::Long => {
                        format!("{}. {} {}", p.day, DE_MONTHS_LONG[m_idx], p.year)
                    }
                }
            } else if lower.starts_with("ja") {
                match style {
                    DateTimeStyle::Short | DateTimeStyle::Medium => {
                        format!("{}/{:02}/{:02}", p.year, p.month, p.day)
                    }
                    DateTimeStyle::Long => {
                        format!("{}年{}月{}日", p.year, p.month, p.day)
                    }
                }
            } else if lower.starts_with("en-gb") {
                match style {
                    DateTimeStyle::Short => format!("{:02}/{:02}/{}", p.day, p.month, p.year),
                    DateTimeStyle::Medium => {
                        format!("{} {} {}", p.day, EN_MONTHS_SHORT[m_idx], p.year)
                    }
                    DateTimeStyle::Long => {
                        format!("{} {} {}", p.day, EN_MONTHS_LONG[m_idx], p.year)
                    }
                }
            } else if lower.starts_with("en") {
                match style {
                    DateTimeStyle::Short => format!("{}/{}/{}", p.month, p.day, p.year),
                    DateTimeStyle::Medium => {
                        format!("{} {}, {}", EN_MONTHS_SHORT[m_idx], p.day, p.year)
                    }
                    DateTimeStyle::Long => {
                        format!("{} {}, {}", EN_MONTHS_LONG[m_idx], p.day, p.year)
                    }
                }
            } else {
                // ISO-8601 fallback.
                format!("{:04}-{:02}-{:02}", p.year, p.month, p.day)
            }
        });

        let use_12h = self
            .hour12
            .unwrap_or_else(|| lower.starts_with("en-us"));
        let time_str = self.time_style.map(|style| {
            if use_12h {
                let (h12, ampm) = match p.hour {
                    0 => (12, "AM"),
                    1..=11 => (p.hour, "AM"),
                    12 => (12, "PM"),
                    h => (h - 12, "PM"),
                };
                match style {
                    DateTimeStyle::Short => format!("{}:{:02} {}", h12, p.minute, ampm),
                    DateTimeStyle::Medium => {
                        format!("{}:{:02}:{:02} {}", h12, p.minute, p.second, ampm)
                    }
                    DateTimeStyle::Long => {
                        format!("{}:{:02}:{:02} {} UTC", h12, p.minute, p.second, ampm)
                    }
                }
            } else {
                match style {
                    DateTimeStyle::Short => format!("{:02}:{:02}", p.hour, p.minute),
                    DateTimeStyle::Medium => {
                        format!("{:02}:{:02}:{:02}", p.hour, p.minute, p.second)
                    }
                    DateTimeStyle::Long => {
                        format!("{:02}:{:02}:{:02} UTC", p.hour, p.minute, p.second)
                    }
                }
            }
        });

        match (date_str, time_str) {
            (Some(d), Some(t)) => format!("{}, {}", d, t),
            (Some(d), None) => d,
            (None, Some(t)) => t,
            (None, None) => String::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generational_gc::{GcConfig, GenGcHeap};
    use alloc::vec;

    #[test]
    fn js_map_same_value_zero_and_insertion_order() {
        let mut map = JsMap::new();

        // NaN == NaN under SameValueZero.
        map.set(VmValue::Float(f64::NAN), VmValue::Int(100));
        assert!(map.has(VmValue::Float(f64::NAN)));
        assert_eq!(map.get(VmValue::Float(f64::NAN)), Some(VmValue::Int(100)));
        map.set(VmValue::Float(f64::NAN), VmValue::Int(101));
        assert_eq!(map.size(), 1);
        assert_eq!(map.get(VmValue::Float(f64::NAN)), Some(VmValue::Int(101)));

        // -0.0 == +0.0 == Int(0) under SameValueZero.
        map.set(VmValue::Float(-0.0), VmValue::Int(200));
        assert_eq!(map.size(), 2);
        assert_eq!(map.get(VmValue::Float(0.0)), Some(VmValue::Int(200)));
        assert_eq!(map.get(VmValue::Int(0)), Some(VmValue::Int(200)));
        map.set(VmValue::Float(0.0), VmValue::Int(202));
        assert_eq!(map.size(), 2);

        // Strict type discrimination: Int(1) != Bool(true).
        map.set(VmValue::Int(1), VmValue::Int(10));
        map.set(VmValue::Bool(true), VmValue::Int(20));
        assert_eq!(map.size(), 4);
        assert_eq!(map.get(VmValue::Int(1)), Some(VmValue::Int(10)));
        assert_eq!(map.get(VmValue::Bool(true)), Some(VmValue::Int(20)));

        // Deletion and re-insertion moves key to the end of insertion order.
        assert!(map.delete(VmValue::Int(1)));
        assert_eq!(map.size(), 3);
        map.set(VmValue::Int(1), VmValue::Int(11));
        assert_eq!(
            map.values(),
            vec![
                VmValue::Int(101),
                VmValue::Int(202),
                VmValue::Int(20),
                VmValue::Int(11),
            ]
        );
    }

    #[test]
    fn js_set_same_value_zero_and_algebra() {
        let mut a = JsSet::new();
        a.add(VmValue::Float(f64::NAN));
        a.add(VmValue::Float(f64::NAN));
        a.add(VmValue::Float(-0.0));
        a.add(VmValue::Float(0.0));
        a.add(VmValue::Int(7));
        assert_eq!(a.size(), 3);
        assert!(a.has(VmValue::Float(f64::NAN)));
        assert!(a.has(VmValue::Int(0)));
        assert!(a.has(VmValue::Int(7)));

        let mut b = JsSet::new();
        b.add(VmValue::Int(7));
        b.add(VmValue::Int(9));

        let inter = a.intersection(&b);
        assert_eq!(inter.size(), 1);
        assert!(inter.has(VmValue::Int(7)));

        let uni = a.union(&b);
        assert_eq!(uni.size(), 4);
        assert!(uni.has(VmValue::Int(9)));

        let diff = a.difference(&b);
        assert_eq!(diff.size(), 2);
        assert!(!diff.has(VmValue::Int(7)));
    }

    #[test]
    fn js_weak_map_gc_sweep_reclaims_dead_objects() {
        let mut heap = GenGcHeap::with_config(GcConfig {
            nursery_capacity_bytes: 1024,
            tenure_threshold: 1,
            large_object_threshold: 512,
        });
        let live_obj = heap.alloc_sized(1, 64);
        let dead_obj = heap.alloc_sized(1, 64);
        heap.add_root(live_obj);

        let mut wm = JsWeakMap::new();
        wm.set(live_obj, VmValue::Int(42));
        wm.set(dead_obj, VmValue::Int(99));
        assert_eq!(wm.len(), 2);
        assert_eq!(wm.get(live_obj), Some(VmValue::Int(42)));
        assert_eq!(wm.get(dead_obj), Some(VmValue::Int(99)));

        // Run a minor GC cycle: dead_obj is not rooted, so it is reclaimed.
        heap.minor_gc();
        assert!(heap.is_alive(live_obj));
        assert!(!heap.is_alive(dead_obj));

        let swept = wm.sweep_with_heap(&heap);
        assert_eq!(swept, 1);
        assert_eq!(wm.len(), 1);
        assert!(wm.has(live_obj));
        assert!(!wm.has(dead_obj));
    }

    #[test]
    fn js_proxy_traps_reflect_and_revoke() {
        let mut target = ProxyTarget::new()
            .with_callable(|args| {
                let sum: i64 = args.iter().filter_map(|v| v.as_int()).sum();
                Ok(VmValue::Int(sum))
            })
            .with_constructible(|args| {
                let mut instance = ProxyTarget::new();
                if let Some(&first) = args.first() {
                    instance.props.insert(String::from("init"), first);
                }
                Ok(instance)
            });
        Reflect::set(&mut target, "secret", VmValue::Int(7));
        Reflect::set(&mut target, "visible", VmValue::Int(10));

        let handler = ProxyHandler {
            get: Some(Box::new(|t, prop| {
                if prop == "doubled" {
                    let base = Reflect::get(t, "visible").as_int().unwrap_or(0);
                    Ok(VmValue::Int(base * 2))
                } else {
                    Ok(Reflect::get(t, prop))
                }
            })),
            set: Some(Box::new(|t, prop, val| {
                if prop == "readonly" {
                    return Err(ProxyError::TrapError(String::from("readonly property")));
                }
                Ok(Reflect::set(t, prop, val))
            })),
            has: Some(Box::new(|t, prop| {
                if prop == "secret" {
                    Ok(false)
                } else {
                    Ok(Reflect::has(t, prop))
                }
            })),
            delete_property: Some(Box::new(|t, prop| {
                if prop == "secret" {
                    Ok(false)
                } else {
                    Ok(Reflect::delete_property(t, prop))
                }
            })),
            apply: Some(Box::new(|t, args| {
                let raw = Reflect::apply(t, args)?;
                Ok(VmValue::Int(raw.as_int().unwrap_or(0) * 10))
            })),
            construct: Some(Box::new(|t, args| {
                let mut obj = Reflect::construct(t, args)?;
                obj.props
                    .insert(String::from("proxied"), VmValue::Bool(true));
                Ok(obj)
            })),
        };

        let (mut proxy, revoke) = JsProxy::revocable(target, handler);

        assert_eq!(proxy.get("doubled"), Ok(VmValue::Int(20)));
        assert_eq!(proxy.get("visible"), Ok(VmValue::Int(10)));
        assert_eq!(proxy.has("secret"), Ok(false));
        assert_eq!(proxy.has("visible"), Ok(true));
        assert_eq!(proxy.set("extra", VmValue::Int(5)), Ok(true));
        assert!(matches!(
            proxy.set("readonly", VmValue::Int(1)),
            Err(ProxyError::TrapError(_))
        ));
        assert_eq!(proxy.delete_property("secret"), Ok(false));
        assert_eq!(proxy.delete_property("extra"), Ok(true));
        assert_eq!(
            proxy.apply(&[VmValue::Int(2), VmValue::Int(3)]),
            Ok(VmValue::Int(50))
        );
        let constructed = proxy.construct(&[VmValue::Int(99)]).unwrap();
        assert_eq!(Reflect::get(&constructed, "init"), VmValue::Int(99));
        assert_eq!(Reflect::get(&constructed, "proxied"), VmValue::Bool(true));

        // Revoking disables all subsequent operations.
        revoke.revoke();
        assert!(proxy.is_revoked());
        assert_eq!(proxy.get("visible"), Err(ProxyError::Revoked));
        assert_eq!(proxy.set("a", VmValue::Int(1)), Err(ProxyError::Revoked));
        assert_eq!(proxy.has("visible"), Err(ProxyError::Revoked));
        assert_eq!(proxy.delete_property("visible"), Err(ProxyError::Revoked));
        assert_eq!(proxy.apply(&[]), Err(ProxyError::Revoked));
        assert!(matches!(proxy.construct(&[]), Err(ProxyError::Revoked)));
    }

    #[test]
    fn intl_number_and_datetime_formatters() {
        let us_dec = IntlNumberFormat::new("en-US");
        assert_eq!(us_dec.format_f64(1_234_567.89), "1,234,567.89");
        assert_eq!(us_dec.format_f64(-0.0), "0");
        assert_eq!(us_dec.format_f64(f64::NAN), "NaN");

        let de_cur = IntlNumberFormat::currency("de-DE", "EUR");
        assert_eq!(de_cur.format_f64(1234.5), "1.234,50 €");

        let us_cur = IntlNumberFormat::currency("en-US", "USD");
        assert_eq!(us_cur.format_f64(-42.5), "-$42.50");

        let jp_cur = IntlNumberFormat::currency("ja-JP", "JPY");
        assert_eq!(jp_cur.format_f64(9800.0), "¥9,800");

        let pct = IntlNumberFormat::percent("en-US");
        assert_eq!(pct.format_f64(0.75), "75%");

        // 2026-12-02T15:04:05Z -> 1796223845000 ms
        let epoch_ms: i64 = 1_796_223_845_000;
        let parts = DateTimeParts::from_epoch_ms(epoch_ms);
        assert_eq!(parts.year, 2026);
        assert_eq!(parts.month, 12);
        assert_eq!(parts.day, 2);
        assert_eq!(parts.hour, 15);
        assert_eq!(parts.minute, 4);
        assert_eq!(parts.second, 5);

        let us_dt = IntlDateTimeFormat::with_styles(
            "en-US",
            Some(DateTimeStyle::Short),
            Some(DateTimeStyle::Short),
        );
        assert_eq!(us_dt.format_epoch_ms(epoch_ms), "12/2/2026, 3:04 PM");

        let de_dt = IntlDateTimeFormat::with_styles(
            "de-DE",
            Some(DateTimeStyle::Long),
            Some(DateTimeStyle::Medium),
        );
        assert_eq!(de_dt.format_epoch_ms(epoch_ms), "2. Dezember 2026, 15:04:05");

        let jp_dt = IntlDateTimeFormat::with_styles(
            "ja-JP",
            Some(DateTimeStyle::Long),
            None,
        );
        assert_eq!(jp_dt.format_epoch_ms(epoch_ms), "2026年12月2日");
    }
}
