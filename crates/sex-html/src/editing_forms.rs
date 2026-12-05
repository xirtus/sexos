// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` HTML Forms, Constraint Validation, `contenteditable`,
//! Selection/Caret, Bounded Undo/Redo, IME Composition, and HTML Clipboard Sanitizer.
//!
//! Provides:
//! - **HTML Forms & Constraint Validation** ([`FormElement`], [`FormControl`],
//!   [`InputKind`], [`InputControl`], [`Textarea`], [`Select`], [`SelectOption`],
//!   [`ValidityState`], [`FormData`]): validates `required`, `minlength`/`maxlength`,
//!   `min`/`max`/`step`, `email`/`url` syntax, `set_custom_validity`, `check_validity`,
//!   radio group mutual exclusion, and `FormData` serialization.
//! - **Rich Text `contenteditable` & `Selection`/`Caret`** ([`EditableDocument`],
//!   [`Caret`], [`SelectionRange`], [`CaretMovement`], [`InlineFormat`], [`FormatSpan`]):
//!   UTF-8 char-boundary safe caret & word movement with `extend` (Shift-selection),
//!   editing ops (`insert_text`, `delete_backward`, `delete_forward`,
//!   `toggle_inline_format`, sanitized `paste_html`), and a bounded Undo/Redo
//!   transaction stack with consecutive typing-burst coalescing.
//! - **IME Composition State Machine** ([`ImeSession`], [`ImeState`]):
//!   `composition_start`, `composition_update`, `composition_end`, and
//!   `composition_cancel` restoring pre-composition state cleanly.
//! - **HTML Clipboard Sanitizer** ([`sanitize_pasted_html`]):
//!   allowlist-based sanitizer preserving safe inline/block formatting while
//!   unconditionally stripping `<script>`, `<iframe>`, `<object>`, `<svg>`, `<style>`,
//!   all `on*` event handlers, and `javascript:`/`vbscript:`/`data:` URLs.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

// ===========================================================================
// 0. `no_std` Float & UTF-8 Boundary Helpers
// ===========================================================================

#[inline]
fn abs_f64(x: f64) -> f64 { if x < 0.0 { -x } else { x } }

#[inline]
fn round_f64(x: f64) -> f64 {
    if x >= 0.0 { ((x + 0.5) as i64) as f64 } else { ((x - 0.5) as i64) as f64 }
}

#[inline]
fn is_word_char(c: char) -> bool { c.is_alphanumeric() || c == '_' }

fn clamp_char_boundary(s: &str, offset: usize) -> usize {
    let mut idx = offset.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) { idx -= 1; }
    idx
}

fn prev_char_boundary(s: &str, offset: usize) -> usize {
    let idx = clamp_char_boundary(s, offset);
    if idx == 0 { return 0; }
    let mut prev = idx - 1;
    while prev > 0 && !s.is_char_boundary(prev) { prev -= 1; }
    prev
}

fn next_char_boundary(s: &str, offset: usize) -> usize {
    let idx = clamp_char_boundary(s, offset);
    if idx >= s.len() { return s.len(); }
    let mut next = idx + 1;
    while next < s.len() && !s.is_char_boundary(next) { next += 1; }
    next
}

// ===========================================================================
// 1. HTML Forms & Constraint Validation
// ===========================================================================

/// HTML `<input type="...">` control kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    Text, Email, Url, Number, Password, Checkbox, Radio, Hidden, Submit,
}

/// HTML Living Standard `ValidityState` flags for a form control.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ValidityState {
    pub value_missing: bool,
    pub type_mismatch: bool,
    pub too_long: bool,
    pub too_short: bool,
    pub range_underflow: bool,
    pub range_overflow: bool,
    pub step_mismatch: bool,
    pub bad_input: bool,
    pub custom_error: bool,
}

impl ValidityState {
    /// Returns `true` iff no constraint validation errors are active.
    #[inline]
    pub fn is_valid(&self) -> bool {
        !(self.value_missing || self.type_mismatch || self.too_long || self.too_short
            || self.range_underflow || self.range_overflow || self.step_mismatch
            || self.bad_input || self.custom_error)
    }

    /// Returns a human-readable validation message (empty when valid).
    pub fn validation_message(&self, custom_msg: &str) -> String {
        if self.custom_error { return String::from(custom_msg); }
        if self.value_missing { return String::from("Please fill out this field."); }
        if self.bad_input { return String::from("Please enter a valid number."); }
        if self.type_mismatch { return String::from("Please enter a valid value for this field type."); }
        if self.too_short { return String::from("Value is shorter than the minimum length."); }
        if self.too_long { return String::from("Value exceeds the maximum length."); }
        if self.range_underflow { return String::from("Value is less than the minimum allowed."); }
        if self.range_overflow { return String::from("Value is greater than the maximum allowed."); }
        if self.step_mismatch { return String::from("Value does not match the required step."); }
        String::new()
    }
}

/// Validates an `<input type="email">` value per HTML Living Standard §4.10.5.1.5.
pub fn is_valid_email(value: &str) -> bool {
    if value.is_empty() { return true; }
    let mut parts = value.split('@');
    let Some(local) = parts.next().filter(|s| !s.is_empty()) else { return false; };
    let Some(domain) = parts.next().filter(|s| !s.is_empty()) else { return false; };
    if parts.next().is_some() { return false; }

    let local_ok = local.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'.' | b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+'
                    | b'/' | b'=' | b'?' | b'^' | b'_' | b'`' | b'{' | b'|' | b'}' | b'~' | b'-'
            )
    });
    if !local_ok { return false; }

    for label in domain.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 || bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
            return false;
        }
        if !bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-') { return false; }
    }
    true
}

/// Validates an `<input type="url">` absolute URL value.
pub fn is_valid_url(value: &str) -> bool {
    if value.is_empty() { return true; }
    if value.bytes().any(|b| b <= 0x20 || b == 0x7F || b == b'<' || b == b'>') { return false; }
    let Some(colon) = value.find(':').filter(|&i| i > 0) else { return false; };
    let scheme = &value[..colon];
    let sb = scheme.as_bytes();
    if !sb[0].is_ascii_alphabetic()
        || !sb[1..].iter().all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'+' | b'-' | b'.'))
    {
        return false;
    }
    let rest = &value[colon + 1..];
    if rest.is_empty() { return false; }
    let lower_scheme = scheme.to_ascii_lowercase();
    if matches!(lower_scheme.as_str(), "http" | "https" | "ftp" | "ws" | "wss") {
        let Some(after) = rest.strip_prefix("//").filter(|s| !s.is_empty()) else { return false; };
        let auth_end = after.find(|c| matches!(c, '/' | '?' | '#')).unwrap_or(after.len());
        let auth = &after[..auth_end];
        if auth.is_empty() { return false; }
        let host_port = auth.rfind('@').map(|at| &auth[at + 1..]).unwrap_or(auth);
        if host_port.is_empty() { return false; }
        if let Some(end_b) = host_port.find(']') {
            if !host_port.starts_with('[') || end_b <= 1 { return false; }
            let tail = &host_port[end_b + 1..];
            if !tail.is_empty() {
                let Some(port) = tail.strip_prefix(':').filter(|p| !p.is_empty()) else { return false; };
                if !port.bytes().all(|b| b.is_ascii_digit()) { return false; }
            }
            return true;
        }
        let (host, port_opt) = match host_port.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (host_port, None),
        };
        if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')) {
            return false;
        }
        if let Some(port) = port_opt {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) { return false; }
        }
    }
    true
}

/// HTML `<input>` control.
#[derive(Clone, Debug, PartialEq)]
pub struct InputControl {
    pub kind: InputKind,
    pub name: String,
    pub value: String,
    pub default_value: String,
    pub checked: bool,
    pub default_checked: bool,
    pub disabled: bool,
    pub readonly: bool,
    pub required: bool,
    pub minlength: Option<usize>,
    pub maxlength: Option<usize>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub step_any: bool,
    pub custom_validity: String,
}

impl InputControl {
    pub fn new(kind: InputKind, name: impl Into<String>) -> Self {
        Self {
            kind,
            name: name.into(),
            value: String::new(),
            default_value: String::new(),
            checked: false,
            default_checked: false,
            disabled: false,
            readonly: false,
            required: false,
            minlength: None,
            maxlength: None,
            min: None,
            max: None,
            step: None,
            step_any: false,
            custom_validity: String::new(),
        }
    }

    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        let v = value.into();
        self.default_value = v.clone();
        self.value = v;
        self
    }
    pub fn with_checked(mut self, c: bool) -> Self { self.checked = c; self.default_checked = c; self }
    pub fn with_disabled(mut self, d: bool) -> Self { self.disabled = d; self }
    pub fn with_readonly(mut self, r: bool) -> Self { self.readonly = r; self }
    pub fn with_required(mut self, r: bool) -> Self { self.required = r; self }
    pub fn with_minlength(mut self, min: usize) -> Self { self.minlength = Some(min); self }
    pub fn with_maxlength(mut self, max: usize) -> Self { self.maxlength = Some(max); self }
    pub fn with_min(mut self, min: f64) -> Self { self.min = Some(min); self }
    pub fn with_max(mut self, max: f64) -> Self { self.max = Some(max); self }
    pub fn with_step(mut self, step: f64) -> Self { self.step = Some(step); self.step_any = false; self }
    pub fn with_step_any(mut self) -> Self { self.step = None; self.step_any = true; self }
    pub fn set_custom_validity(&mut self, msg: impl Into<String>) { self.custom_validity = msg.into(); }

    pub fn will_validate(&self) -> bool {
        !self.disabled && !self.readonly && !matches!(self.kind, InputKind::Hidden | InputKind::Submit)
    }

    pub fn validity(&self) -> ValidityState {
        let mut v = ValidityState::default();
        if !self.will_validate() { return v; }
        if !self.custom_validity.is_empty() { v.custom_error = true; }
        match self.kind {
            InputKind::Checkbox | InputKind::Radio => {
                if self.required && !self.checked { v.value_missing = true; }
            }
            InputKind::Text | InputKind::Password | InputKind::Email | InputKind::Url => {
                if self.required && self.value.is_empty() { v.value_missing = true; }
                let len = self.value.chars().count();
                if let Some(min_l) = self.minlength {
                    if !self.value.is_empty() && len < min_l { v.too_short = true; }
                }
                if let Some(max_l) = self.maxlength {
                    if len > max_l { v.too_long = true; }
                }
                if !self.value.is_empty() {
                    if self.kind == InputKind::Email && !is_valid_email(&self.value) { v.type_mismatch = true; }
                    if self.kind == InputKind::Url && !is_valid_url(&self.value) { v.type_mismatch = true; }
                }
            }
            InputKind::Number => {
                let trimmed = self.value.trim();
                if trimmed.is_empty() {
                    if self.required { v.value_missing = true; }
                } else if let Some(num) = trimmed.parse::<f64>().ok().filter(|n| n.is_finite()) {
                    if let Some(min_v) = self.min { if num < min_v { v.range_underflow = true; } }
                    if let Some(max_v) = self.max { if num > max_v { v.range_overflow = true; } }
                    if !self.step_any {
                        let step = self.step.unwrap_or(1.0);
                        if step > 0.0 && step.is_finite() {
                            let ratio = (num - self.min.unwrap_or(0.0)) / step;
                            if abs_f64(ratio - round_f64(ratio)) > 1e-9 { v.step_mismatch = true; }
                        }
                    }
                } else {
                    v.bad_input = true;
                }
            }
            InputKind::Hidden | InputKind::Submit => {}
        }
        v
    }

    pub fn check_validity(&self) -> bool { self.validity().is_valid() }
    pub fn reset(&mut self) { self.value = self.default_value.clone(); self.checked = self.default_checked; }
}

/// HTML `<textarea>` control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Textarea {
    pub name: String,
    pub value: String,
    pub default_value: String,
    pub disabled: bool,
    pub readonly: bool,
    pub required: bool,
    pub minlength: Option<usize>,
    pub maxlength: Option<usize>,
    pub rows: u32,
    pub cols: u32,
    pub custom_validity: String,
}

impl Textarea {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: String::new(),
            default_value: String::new(),
            disabled: false,
            readonly: false,
            required: false,
            minlength: None,
            maxlength: None,
            rows: 2,
            cols: 20,
            custom_validity: String::new(),
        }
    }

    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        let v = value.into();
        self.default_value = v.clone();
        self.value = v;
        self
    }
    pub fn with_disabled(mut self, d: bool) -> Self { self.disabled = d; self }
    pub fn with_readonly(mut self, r: bool) -> Self { self.readonly = r; self }
    pub fn with_required(mut self, r: bool) -> Self { self.required = r; self }
    pub fn with_minlength(mut self, min: usize) -> Self { self.minlength = Some(min); self }
    pub fn with_maxlength(mut self, max: usize) -> Self { self.maxlength = Some(max); self }
    pub fn set_custom_validity(&mut self, msg: impl Into<String>) { self.custom_validity = msg.into(); }
    pub fn will_validate(&self) -> bool { !self.disabled && !self.readonly }

    pub fn validity(&self) -> ValidityState {
        let mut v = ValidityState::default();
        if !self.will_validate() { return v; }
        if !self.custom_validity.is_empty() { v.custom_error = true; }
        if self.required && self.value.is_empty() { v.value_missing = true; }
        let len = self.value.chars().count();
        if let Some(min_l) = self.minlength {
            if !self.value.is_empty() && len < min_l { v.too_short = true; }
        }
        if let Some(max_l) = self.maxlength {
            if len > max_l { v.too_long = true; }
        }
        v
    }

    pub fn check_validity(&self) -> bool { self.validity().is_valid() }
    pub fn reset(&mut self) { self.value = self.default_value.clone(); }
}

/// One `<option>` inside a [`Select`] control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectOption {
    pub value: String,
    pub label: String,
    pub selected: bool,
    pub default_selected: bool,
    pub disabled: bool,
}

impl SelectOption {
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self { value: value.into(), label: label.into(), selected: false, default_selected: false, disabled: false }
    }
    pub fn with_selected(mut self, s: bool) -> Self { self.selected = s; self.default_selected = s; self }
    pub fn with_disabled(mut self, d: bool) -> Self { self.disabled = d; self }
}

/// HTML `<select>` control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Select {
    pub name: String,
    pub options: Vec<SelectOption>,
    pub multiple: bool,
    pub disabled: bool,
    pub required: bool,
    pub custom_validity: String,
}

impl Select {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            options: Vec::new(),
            multiple: false,
            disabled: false,
            required: false,
            custom_validity: String::new(),
        }
    }

    pub fn with_multiple(mut self, m: bool) -> Self { self.multiple = m; self }
    pub fn with_disabled(mut self, d: bool) -> Self { self.disabled = d; self }
    pub fn with_required(mut self, r: bool) -> Self { self.required = r; self }
    pub fn set_custom_validity(&mut self, msg: impl Into<String>) { self.custom_validity = msg.into(); }
    pub fn will_validate(&self) -> bool { !self.disabled }

    pub fn with_option(mut self, opt: SelectOption) -> Self {
        if !self.multiple && opt.selected {
            for existing in &mut self.options { existing.selected = false; }
        }
        self.options.push(opt);
        self
    }

    pub fn select_index(&mut self, index: usize) -> bool {
        if index >= self.options.len() || self.options[index].disabled { return false; }
        if !self.multiple {
            for opt in &mut self.options { opt.selected = false; }
        }
        self.options[index].selected = true;
        true
    }

    pub fn select_value(&mut self, val: &str) -> bool {
        self.options.iter().position(|o| !o.disabled && o.value == val).map(|i| self.select_index(i)).unwrap_or(false)
    }

    pub fn selected_values(&self) -> Vec<&str> {
        self.options.iter().filter(|o| o.selected && !o.disabled).map(|o| o.value.as_str()).collect()
    }

    pub fn value(&self) -> Option<&str> {
        self.options.iter().find(|o| o.selected && !o.disabled).map(|o| o.value.as_str())
    }

    pub fn validity(&self) -> ValidityState {
        let mut v = ValidityState::default();
        if !self.will_validate() { return v; }
        if !self.custom_validity.is_empty() { v.custom_error = true; }
        if self.required && !self.options.iter().any(|o| o.selected && !o.disabled && !o.value.is_empty()) {
            v.value_missing = true;
        }
        v
    }

    pub fn check_validity(&self) -> bool { self.validity().is_valid() }
    pub fn reset(&mut self) { for opt in &mut self.options { opt.selected = opt.default_selected; } }
}

/// Tagged union of supported HTML form controls.
#[derive(Clone, Debug, PartialEq)]
pub enum FormControl {
    Input(InputControl),
    Textarea(Textarea),
    Select(Select),
}

impl FormControl {
    pub fn name(&self) -> &str {
        match self { FormControl::Input(i) => &i.name, FormControl::Textarea(t) => &t.name, FormControl::Select(s) => &s.name }
    }
    pub fn is_disabled(&self) -> bool {
        match self { FormControl::Input(i) => i.disabled, FormControl::Textarea(t) => t.disabled, FormControl::Select(s) => s.disabled }
    }
    pub fn set_custom_validity(&mut self, msg: impl Into<String>) {
        match self { FormControl::Input(i) => i.set_custom_validity(msg), FormControl::Textarea(t) => t.set_custom_validity(msg), FormControl::Select(s) => s.set_custom_validity(msg) }
    }
    pub fn custom_validity(&self) -> &str {
        match self { FormControl::Input(i) => &i.custom_validity, FormControl::Textarea(t) => &t.custom_validity, FormControl::Select(s) => &s.custom_validity }
    }
    pub fn validity(&self) -> ValidityState {
        match self { FormControl::Input(i) => i.validity(), FormControl::Textarea(t) => t.validity(), FormControl::Select(s) => s.validity() }
    }
    pub fn check_validity(&self) -> bool { self.validity().is_valid() }
    pub fn validation_message(&self) -> String { self.validity().validation_message(self.custom_validity()) }
    pub fn reset(&mut self) {
        match self { FormControl::Input(i) => i.reset(), FormControl::Textarea(t) => t.reset(), FormControl::Select(s) => s.reset() }
    }
}

/// Ordered key-value pairs produced by HTML form submission (`FormData`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormData {
    entries: Vec<(String, String)>,
}

impl FormData {
    pub fn new() -> Self { Self { entries: Vec::new() } }
    pub fn append(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.entries.push((name.into(), value.into()));
    }
    pub fn set(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let (name, value) = (name.into(), value.into());
        let mut replaced = false;
        let mut i = 0;
        while i < self.entries.len() {
            if self.entries[i].0 == name {
                if !replaced { self.entries[i].1 = value.clone(); replaced = true; i += 1; }
                else { self.entries.remove(i); }
            } else { i += 1; }
        }
        if !replaced { self.entries.push((name, value)); }
    }
    pub fn delete(&mut self, name: &str) { self.entries.retain(|(k, _)| k != name); }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.entries.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    pub fn get_all(&self, name: &str) -> Vec<&str> {
        self.entries.iter().filter(|(k, _)| k == name).map(|(_, v)| v.as_str()).collect()
    }
    pub fn has(&self, name: &str) -> bool { self.entries.iter().any(|(k, _)| k == name) }
    pub fn entries(&self) -> &[(String, String)] { &self.entries }
    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }

    /// Serializes entries as `application/x-www-form-urlencoded`.
    pub fn to_url_encoded(&self) -> String {
        let mut out = String::new();
        for (idx, (k, v)) in self.entries.iter().enumerate() {
            if idx > 0 { out.push('&'); }
            push_url_encoded(&mut out, k);
            out.push('=');
            push_url_encoded(&mut out, v);
        }
        out
    }
}

fn push_url_encoded(out: &mut String, s: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => out.push(b as char),
            b' ' => out.push('+'),
            other => {
                out.push('%');
                out.push(HEX[(other >> 4) as usize] as char);
                out.push(HEX[(other & 0x0F) as usize] as char);
            }
        }
    }
}

/// HTML `<form>` container managing controls, radio group mutual exclusion,
/// constraint validation, and [`FormData`] serialization.
#[derive(Clone, Debug, PartialEq)]
pub struct FormElement {
    pub action: String,
    pub method: String,
    pub novalidate: bool,
    pub controls: Vec<FormControl>,
}

impl Default for FormElement {
    fn default() -> Self { Self::new() }
}

impl FormElement {
    pub fn new() -> Self {
        Self { action: String::new(), method: String::from("GET"), novalidate: false, controls: Vec::new() }
    }

    /// Adds a control to the form, enforcing radio group mutual exclusion.
    pub fn add_control(&mut self, control: FormControl) -> usize {
        if let FormControl::Input(ref inp) = control {
            if inp.kind == InputKind::Radio && inp.checked && !inp.name.is_empty() {
                let group = inp.name.clone();
                self.uncheck_radio_group(&group);
            }
        }
        let idx = self.controls.len();
        self.controls.push(control);
        idx
    }

    fn uncheck_radio_group(&mut self, group_name: &str) {
        for ctrl in &mut self.controls {
            if let FormControl::Input(ref mut inp) = ctrl {
                if inp.kind == InputKind::Radio && inp.name == group_name { inp.checked = false; }
            }
        }
    }

    /// Checks the radio control at `index` and unchecks sibling radios in the same group.
    pub fn set_radio_checked(&mut self, index: usize) -> bool {
        let group = match self.controls.get(index) {
            Some(FormControl::Input(i)) if i.kind == InputKind::Radio && !i.disabled => i.name.clone(),
            _ => return false,
        };
        if !group.is_empty() { self.uncheck_radio_group(&group); }
        if let Some(FormControl::Input(i)) = self.controls.get_mut(index) { i.checked = true; true } else { false }
    }

    /// Checks the first non-disabled radio matching `(name, value)`.
    pub fn check_radio_by_value(&mut self, name: &str, value: &str) -> bool {
        let target = self.controls.iter().position(|c| {
            matches!(c, FormControl::Input(i) if i.kind == InputKind::Radio && !i.disabled && i.name == name && i.value == value)
        });
        target.map(|idx| self.set_radio_checked(idx)).unwrap_or(false)
    }

    /// Computes [`ValidityState`] for control `index` (including radio-group `required`).
    pub fn control_validity(&self, index: usize) -> Option<ValidityState> {
        let ctrl = self.controls.get(index)?;
        let mut v = ctrl.validity();
        if let FormControl::Input(inp) = ctrl {
            if inp.kind == InputKind::Radio && inp.will_validate() && !inp.name.is_empty() {
                let mut any_req = false;
                let mut any_chk = false;
                for sib in &self.controls {
                    if let FormControl::Input(s) = sib {
                        if s.kind == InputKind::Radio && s.name == inp.name && !s.disabled {
                            if s.required { any_req = true; }
                            if s.checked { any_chk = true; }
                        }
                    }
                }
                v.value_missing = any_req && !any_chk;
            }
        }
        Some(v)
    }

    pub fn check_validity(&self) -> bool {
        (0..self.controls.len()).all(|i| self.control_validity(i).map(|v| v.is_valid()).unwrap_or(true))
    }

    pub fn invalid_controls(&self) -> Vec<(usize, ValidityState)> {
        (0..self.controls.len())
            .filter_map(|i| self.control_validity(i).filter(|v| !v.is_valid()).map(|v| (i, v)))
            .collect()
    }

    pub fn reset(&mut self) { for c in &mut self.controls { c.reset(); } }

    /// Serializes successful controls into [`FormData`], skipping disabled,
    /// unnamed, unchecked controls, and non-activating submit buttons.
    pub fn form_data(&self) -> FormData { self.form_data_with_submitter(None) }

    pub fn form_data_with_submitter(&self, submitter_index: Option<usize>) -> FormData {
        let mut data = FormData::new();
        for (idx, ctrl) in self.controls.iter().enumerate() {
            if ctrl.is_disabled() || ctrl.name().is_empty() { continue; }
            match ctrl {
                FormControl::Input(inp) => match inp.kind {
                    InputKind::Checkbox | InputKind::Radio => {
                        if inp.checked {
                            let val = if inp.value.is_empty() { "on" } else { inp.value.as_str() };
                            data.append(inp.name.clone(), val);
                        }
                    }
                    InputKind::Submit => {
                        if submitter_index == Some(idx) { data.append(inp.name.clone(), inp.value.clone()); }
                    }
                    _ => data.append(inp.name.clone(), inp.value.clone()),
                },
                FormControl::Textarea(ta) => data.append(ta.name.clone(), ta.value.clone()),
                FormControl::Select(sel) => {
                    for opt in &sel.options {
                        if opt.selected && !opt.disabled { data.append(sel.name.clone(), opt.value.clone()); }
                    }
                }
            }
        }
        data
    }
}

// ===========================================================================
// 2. Rich Text `contenteditable`, Selection/Caret & Bounded Undo/Redo
// ===========================================================================

/// Default maximum number of undo transactions retained by [`EditableDocument`].
pub const DEFAULT_MAX_UNDO_DEPTH: usize = 256;

/// UTF-8 byte offset caret position (always aligned to a char boundary).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Caret {
    pub offset: usize,
}

impl Caret {
    #[inline]
    pub const fn new(offset: usize) -> Self { Self { offset } }
}

/// Direction-aware selection (`anchor` -> `focus`) within an [`EditableDocument`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelectionRange {
    pub anchor: Caret,
    pub focus: Caret,
}

impl SelectionRange {
    #[inline]
    pub const fn new(anchor: usize, focus: usize) -> Self {
        Self { anchor: Caret::new(anchor), focus: Caret::new(focus) }
    }
    #[inline]
    pub const fn collapsed(offset: usize) -> Self { Self::new(offset, offset) }
    #[inline]
    pub const fn is_collapsed(&self) -> bool { self.anchor.offset == self.focus.offset }
    #[inline]
    pub fn start(&self) -> usize { self.anchor.offset.min(self.focus.offset) }
    #[inline]
    pub fn end(&self) -> usize { self.anchor.offset.max(self.focus.offset) }
    #[inline]
    pub const fn is_backward(&self) -> bool { self.focus.offset < self.anchor.offset }
}

/// Caret navigation operations supported by [`EditableDocument::move_caret`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaretMovement {
    Left, Right, WordLeft, WordRight, LineStart, LineEnd, DocStart, DocEnd,
}

/// Inline rich-text formatting styles supported by `contenteditable`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum InlineFormat {
    Bold, Italic, Underline, Code,
}

/// A formatted byte range `[start, end)` within an [`EditableDocument`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormatSpan {
    pub start: usize,
    pub end: usize,
    pub format: InlineFormat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditKind {
    InsertTyping, DeleteBackward, DeleteForward, Format, Paste, ImeCommit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UndoEntry {
    before_text: String,
    before_spans: Vec<FormatSpan>,
    before_selection: SelectionRange,
    after_text: String,
    after_spans: Vec<FormatSpan>,
    after_selection: SelectionRange,
    kind: EditKind,
    coalesce_open: bool,
}

/// Rich text `contenteditable` document with UTF-8 safe selection/caret,
/// inline formatting spans, sanitized HTML paste, and bounded Undo/Redo.
#[derive(Clone, Debug)]
pub struct EditableDocument {
    text: String,
    spans: Vec<FormatSpan>,
    selection: SelectionRange,
    undo_stack: VecDeque<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    max_undo_depth: usize,
}

impl Default for EditableDocument {
    fn default() -> Self { Self::new() }
}

impl EditableDocument {
    pub fn new() -> Self {
        Self {
            text: String::new(),
            spans: Vec::new(),
            selection: SelectionRange::collapsed(0),
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            max_undo_depth: DEFAULT_MAX_UNDO_DEPTH,
        }
    }

    pub fn from_text(text: impl Into<String>) -> Self {
        let text = text.into();
        let end = text.len();
        Self {
            text,
            spans: Vec::new(),
            selection: SelectionRange::collapsed(end),
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            max_undo_depth: DEFAULT_MAX_UNDO_DEPTH,
        }
    }

    #[inline] pub fn text(&self) -> &str { &self.text }
    #[inline] pub fn selection(&self) -> SelectionRange { self.selection }
    #[inline] pub fn caret(&self) -> Caret { self.selection.focus }
    #[inline] pub fn spans(&self) -> &[FormatSpan] { &self.spans }
    #[inline] pub fn undo_len(&self) -> usize { self.undo_stack.len() }
    #[inline] pub fn redo_len(&self) -> usize { self.redo_stack.len() }

    pub fn selected_text(&self) -> &str { &self.text[self.selection.start()..self.selection.end()] }

    pub fn set_max_undo_depth(&mut self, depth: usize) {
        self.max_undo_depth = depth.max(1);
        while self.undo_stack.len() > self.max_undo_depth { self.undo_stack.pop_front(); }
    }

    pub fn break_undo_coalescing(&mut self) {
        if let Some(top) = self.undo_stack.back_mut() { top.coalesce_open = false; }
    }

    pub fn set_selection(&mut self, anchor: usize, focus: usize) {
        let a = clamp_char_boundary(&self.text, anchor);
        let f = clamp_char_boundary(&self.text, focus);
        self.selection = SelectionRange::new(a, f);
        self.break_undo_coalescing();
    }

    pub fn set_caret(&mut self, offset: usize) {
        let o = clamp_char_boundary(&self.text, offset);
        self.selection = SelectionRange::collapsed(o);
        self.break_undo_coalescing();
    }

    /// Moves caret; when `extend` is `true`, preserves `anchor` (Shift-selection).
    pub fn move_caret(&mut self, movement: CaretMovement, extend: bool) {
        self.break_undo_coalescing();
        if !extend && !self.selection.is_collapsed() {
            match movement {
                CaretMovement::Left => { self.selection = SelectionRange::collapsed(self.selection.start()); return; }
                CaretMovement::Right => { self.selection = SelectionRange::collapsed(self.selection.end()); return; }
                _ => {}
            }
        }
        let cur = self.selection.focus.offset;
        let next = match movement {
            CaretMovement::Left => prev_char_boundary(&self.text, cur),
            CaretMovement::Right => next_char_boundary(&self.text, cur),
            CaretMovement::WordLeft => word_left(&self.text, cur),
            CaretMovement::WordRight => word_right(&self.text, cur),
            CaretMovement::LineStart => line_start(&self.text, cur),
            CaretMovement::LineEnd => line_end(&self.text, cur),
            CaretMovement::DocStart => 0,
            CaretMovement::DocEnd => self.text.len(),
        };
        if extend { self.selection.focus = Caret::new(next); }
        else { self.selection = SelectionRange::collapsed(next); }
    }

    /// Inserts `input` at the caret (replacing active selection) with typing-burst coalescing.
    pub fn insert_text(&mut self, input: &str) {
        if input.is_empty() && self.selection.is_collapsed() { return; }
        let (before_text, before_spans, before_selection) = (self.text.clone(), self.spans.clone(), self.selection);

        let (start, end) = (self.selection.start(), self.selection.end());
        self.replace_range_raw(start, end, input, &[]);
        self.selection = SelectionRange::collapsed(start + input.len());

        let can_coalesce = before_selection.is_collapsed()
            && !input.contains('\n')
            && input.chars().count() <= 4
            && self.undo_stack.back().map(|t| {
                t.coalesce_open && t.kind == EditKind::InsertTyping && t.after_selection == before_selection
            }).unwrap_or(false);

        if can_coalesce {
            if let Some(top) = self.undo_stack.back_mut() {
                top.after_text = self.text.clone();
                top.after_spans = self.spans.clone();
                top.after_selection = self.selection;
            }
            self.redo_stack.clear();
        } else {
            self.push_undo(UndoEntry {
                before_text, before_spans, before_selection,
                after_text: self.text.clone(), after_spans: self.spans.clone(), after_selection: self.selection,
                kind: EditKind::InsertTyping, coalesce_open: !input.contains('\n'),
            });
        }
    }

    pub fn delete_backward(&mut self) -> bool {
        let (start, end) = if !self.selection.is_collapsed() {
            (self.selection.start(), self.selection.end())
        } else {
            let cur = self.selection.focus.offset;
            if cur == 0 { return false; }
            (prev_char_boundary(&self.text, cur), cur)
        };
        self.delete_range_with_undo(start, end, EditKind::DeleteBackward);
        true
    }

    pub fn delete_forward(&mut self) -> bool {
        let (start, end) = if !self.selection.is_collapsed() {
            (self.selection.start(), self.selection.end())
        } else {
            let cur = self.selection.focus.offset;
            if cur >= self.text.len() { return false; }
            (cur, next_char_boundary(&self.text, cur))
        };
        self.delete_range_with_undo(start, end, EditKind::DeleteForward);
        true
    }

    fn delete_range_with_undo(&mut self, start: usize, end: usize, kind: EditKind) {
        let (before_text, before_spans, before_selection) = (self.text.clone(), self.spans.clone(), self.selection);
        self.replace_range_raw(start, end, "", &[]);
        self.selection = SelectionRange::collapsed(start);
        self.push_undo(UndoEntry {
            before_text, before_spans, before_selection,
            after_text: self.text.clone(), after_spans: self.spans.clone(), after_selection: self.selection,
            kind, coalesce_open: false,
        });
    }

    pub fn toggle_inline_format(&mut self, format: InlineFormat) -> bool {
        if self.selection.is_collapsed() { return false; }
        let (start, end) = (self.selection.start(), self.selection.end());
        let (before_text, before_spans, before_selection) = (self.text.clone(), self.spans.clone(), self.selection);

        if self.has_format_on_range(start, end, format) {
            remove_format_range(&mut self.spans, start, end, format);
        } else {
            self.spans.push(FormatSpan { start, end, format });
            normalize_spans(&mut self.spans, self.text.len());
        }
        self.push_undo(UndoEntry {
            before_text, before_spans, before_selection,
            after_text: self.text.clone(), after_spans: self.spans.clone(), after_selection: self.selection,
            kind: EditKind::Format, coalesce_open: false,
        });
        true
    }

    pub fn has_format_on_range(&self, start: usize, end: usize, format: InlineFormat) -> bool {
        if start >= end { return false; }
        let mut covered = start;
        let mut matching: Vec<(usize, usize)> = self.spans.iter()
            .filter(|s| s.format == format && s.end > start && s.start < end)
            .map(|s| (s.start.max(start), s.end.min(end)))
            .collect();
        matching.sort_unstable();
        for (s, e) in matching {
            if s > covered { return false; }
            if e > covered { covered = e; }
            if covered >= end { return true; }
        }
        covered >= end
    }

    /// Sanitizes `raw_html` via [`sanitize_pasted_html`] and pastes its text and
    /// inline formatting spans at the active selection as one undoable edit.
    pub fn paste_html(&mut self, raw_html: &str) -> String {
        let sanitized = sanitize_pasted_html(raw_html);
        let (pasted_text, pasted_spans) = extract_text_and_spans_from_safe_html(&sanitized);
        let (before_text, before_spans, before_selection) = (self.text.clone(), self.spans.clone(), self.selection);

        let (start, end) = (self.selection.start(), self.selection.end());
        self.replace_range_raw(start, end, &pasted_text, &pasted_spans);
        self.selection = SelectionRange::collapsed(start + pasted_text.len());
        self.push_undo(UndoEntry {
            before_text, before_spans, before_selection,
            after_text: self.text.clone(), after_spans: self.spans.clone(), after_selection: self.selection,
            kind: EditKind::Paste, coalesce_open: false,
        });
        sanitized
    }

    pub fn undo(&mut self) -> bool {
        let Some(entry) = self.undo_stack.pop_back() else { return false; };
        self.text = entry.before_text.clone();
        self.spans = entry.before_spans.clone();
        self.selection = entry.before_selection;
        self.redo_stack.push(entry);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(mut entry) = self.redo_stack.pop() else { return false; };
        self.text = entry.after_text.clone();
        self.spans = entry.after_spans.clone();
        self.selection = entry.after_selection;
        entry.coalesce_open = false;
        self.undo_stack.push_back(entry);
        true
    }

    pub fn to_html(&self) -> String {
        let mut bounds: Vec<usize> = vec![0, self.text.len()];
        for sp in &self.spans { bounds.push(sp.start); bounds.push(sp.end); }
        bounds.sort_unstable();
        bounds.dedup();
        let mut out = String::new();
        for pair in bounds.windows(2) {
            let (s, e) = (pair[0], pair[1]);
            if s >= e { continue; }
            let active: Vec<InlineFormat> = [InlineFormat::Bold, InlineFormat::Italic, InlineFormat::Underline, InlineFormat::Code]
                .into_iter().filter(|f| self.has_format_on_range(s, e, *f)).collect();
            for f in &active { out.push_str(open_format_tag(*f)); }
            push_escaped_html_text(&mut out, &self.text[s..e]);
            for f in active.iter().rev() { out.push_str(close_format_tag(*f)); }
        }
        out
    }

    fn push_undo(&mut self, entry: UndoEntry) {
        self.redo_stack.clear();
        if self.undo_stack.len() >= self.max_undo_depth { self.undo_stack.pop_front(); }
        self.undo_stack.push_back(entry);
    }

    fn replace_range_raw(&mut self, start: usize, end: usize, replacement: &str, extra_spans: &[FormatSpan]) {
        let start = clamp_char_boundary(&self.text, start);
        let end = clamp_char_boundary(&self.text, end).max(start);
        let removed = end - start;
        let inserted = replacement.len();

        let mut new_text = String::with_capacity(self.text.len() - removed + inserted);
        new_text.push_str(&self.text[..start]);
        new_text.push_str(replacement);
        new_text.push_str(&self.text[end..]);
        self.text = new_text;

        let mut updated = Vec::with_capacity(self.spans.len() + extra_spans.len());
        for sp in &self.spans {
            if sp.end <= start {
                updated.push(*sp);
            } else if sp.start >= end {
                updated.push(FormatSpan { start: sp.start - removed + inserted, end: sp.end - removed + inserted, format: sp.format });
            } else if sp.start < start && sp.end > end {
                updated.push(FormatSpan { start: sp.start, end: sp.end - removed + inserted, format: sp.format });
            } else {
                let ns = if sp.start < start { sp.start } else { start + inserted };
                let ne = if sp.end > end { sp.end - removed + inserted } else { start };
                if ns < ne { updated.push(FormatSpan { start: ns, end: ne, format: sp.format }); }
            }
        }
        for sp in extra_spans {
            if sp.start < sp.end {
                updated.push(FormatSpan { start: start + sp.start, end: start + sp.end, format: sp.format });
            }
        }
        self.spans = updated;
        normalize_spans(&mut self.spans, self.text.len());
    }
}

fn open_format_tag(f: InlineFormat) -> &'static str {
    match f { InlineFormat::Bold => "<b>", InlineFormat::Italic => "<i>", InlineFormat::Underline => "<u>", InlineFormat::Code => "<code>" }
}
fn close_format_tag(f: InlineFormat) -> &'static str {
    match f { InlineFormat::Bold => "</b>", InlineFormat::Italic => "</i>", InlineFormat::Underline => "</u>", InlineFormat::Code => "</code>" }
}

fn remove_format_range(spans: &mut Vec<FormatSpan>, start: usize, end: usize, format: InlineFormat) {
    let mut next = Vec::with_capacity(spans.len());
    for sp in spans.drain(..) {
        if sp.format != format || sp.end <= start || sp.start >= end { next.push(sp); continue; }
        if sp.start < start { next.push(FormatSpan { start: sp.start, end: start, format }); }
        if sp.end > end { next.push(FormatSpan { start: end, end: sp.end, format }); }
    }
    *spans = next;
}

fn normalize_spans(spans: &mut Vec<FormatSpan>, max_len: usize) {
    spans.retain(|s| s.start < s.end && s.start < max_len);
    for sp in spans.iter_mut() { if sp.end > max_len { sp.end = max_len; } }
    spans.sort_unstable_by_key(|s| (s.format, s.start, s.end));
    let mut merged: Vec<FormatSpan> = Vec::with_capacity(spans.len());
    for sp in spans.drain(..) {
        if let Some(last) = merged.last_mut() {
            if last.format == sp.format && sp.start <= last.end {
                if sp.end > last.end { last.end = sp.end; }
                continue;
            }
        }
        merged.push(sp);
    }
    *spans = merged;
}

fn word_left(s: &str, offset: usize) -> usize {
    let mut pos = clamp_char_boundary(s, offset);
    while pos > 0 {
        let prev = prev_char_boundary(s, pos);
        if is_word_char(s[prev..pos].chars().next().unwrap_or(' ')) { break; }
        pos = prev;
    }
    while pos > 0 {
        let prev = prev_char_boundary(s, pos);
        if !is_word_char(s[prev..pos].chars().next().unwrap_or(' ')) { break; }
        pos = prev;
    }
    pos
}

fn word_right(s: &str, offset: usize) -> usize {
    let mut pos = clamp_char_boundary(s, offset);
    let len = s.len();
    while pos < len {
        let next = next_char_boundary(s, pos);
        if is_word_char(s[pos..next].chars().next().unwrap_or(' ')) { break; }
        pos = next;
    }
    while pos < len {
        let next = next_char_boundary(s, pos);
        if !is_word_char(s[pos..next].chars().next().unwrap_or(' ')) { break; }
        pos = next;
    }
    pos
}

fn line_start(s: &str, offset: usize) -> usize {
    let pos = clamp_char_boundary(s, offset);
    s[..pos].rfind('\n').map(|nl| nl + 1).unwrap_or(0)
}

fn line_end(s: &str, offset: usize) -> usize {
    let pos = clamp_char_boundary(s, offset);
    s[pos..].find('\n').map(|rel| pos + rel).unwrap_or(s.len())
}

// ===========================================================================
// 3. IME Composition State Machine
// ===========================================================================

/// Lifecycle state of an [`ImeSession`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImeState {
    #[default]
    Idle,
    Composing,
}

#[derive(Clone, Debug)]
struct ImeSnapshot {
    text: String,
    spans: Vec<FormatSpan>,
    selection: SelectionRange,
    anchor_offset: usize,
}

/// Input Method Editor (IME) composition state machine operating over an [`EditableDocument`].
#[derive(Clone, Debug, Default)]
pub struct ImeSession {
    state: ImeState,
    preedit: String,
    underline_range: Option<(usize, usize)>,
    snapshot: Option<ImeSnapshot>,
}

impl ImeSession {
    pub fn new() -> Self { Self::default() }
    #[inline] pub fn state(&self) -> ImeState { self.state }
    #[inline] pub fn is_composing(&self) -> bool { self.state == ImeState::Composing }
    #[inline] pub fn preedit(&self) -> &str { &self.preedit }
    #[inline] pub fn underline_range(&self) -> Option<(usize, usize)> { self.underline_range }

    pub fn composition_range(&self) -> Option<(usize, usize)> {
        self.snapshot.as_ref().map(|s| (s.anchor_offset, s.anchor_offset + self.preedit.len()))
    }

    pub fn composition_start(&mut self, doc: &mut EditableDocument) {
        if self.state == ImeState::Composing { self.composition_cancel(doc); }
        doc.break_undo_coalescing();
        let sel = doc.selection;
        let anchor_offset = sel.start();
        self.snapshot = Some(ImeSnapshot {
            text: doc.text.clone(), spans: doc.spans.clone(), selection: sel, anchor_offset,
        });
        if !sel.is_collapsed() {
            doc.replace_range_raw(sel.start(), sel.end(), "", &[]);
            doc.selection = SelectionRange::collapsed(anchor_offset);
        }
        self.preedit.clear();
        self.underline_range = None;
        self.state = ImeState::Composing;
    }

    pub fn composition_update(
        &mut self,
        doc: &mut EditableDocument,
        preedit: &str,
        underline_range: Option<(usize, usize)>,
    ) {
        if self.state != ImeState::Composing { self.composition_start(doc); }
        let Some(snap) = self.snapshot.as_ref() else { return; };
        let old_start = snap.anchor_offset;
        let old_end = old_start + self.preedit.len();
        doc.replace_range_raw(old_start, old_end, preedit, &[]);
        self.preedit = String::from(preedit);
        self.underline_range = underline_range.map(|(s, e)| {
            let cs = clamp_char_boundary(&self.preedit, s);
            (cs, clamp_char_boundary(&self.preedit, e).max(cs))
        });
        doc.selection = SelectionRange::collapsed(old_start + self.preedit.len());
    }

    pub fn composition_end(&mut self, doc: &mut EditableDocument, commit_text: &str) {
        let Some(snap) = self.snapshot.take() else {
            self.state = ImeState::Idle;
            self.preedit.clear();
            self.underline_range = None;
            return;
        };
        doc.text = snap.text.clone();
        doc.spans = snap.spans.clone();
        doc.selection = snap.selection;

        let (start, end) = (snap.selection.start(), snap.selection.end());
        doc.replace_range_raw(start, end, commit_text, &[]);
        doc.selection = SelectionRange::collapsed(start + commit_text.len());
        doc.push_undo(UndoEntry {
            before_text: snap.text, before_spans: snap.spans, before_selection: snap.selection,
            after_text: doc.text.clone(), after_spans: doc.spans.clone(), after_selection: doc.selection,
            kind: EditKind::ImeCommit, coalesce_open: false,
        });
        self.preedit.clear();
        self.underline_range = None;
        self.state = ImeState::Idle;
    }

    pub fn composition_cancel(&mut self, doc: &mut EditableDocument) {
        if let Some(snap) = self.snapshot.take() {
            doc.text = snap.text;
            doc.spans = snap.spans;
            doc.selection = snap.selection;
        }
        self.preedit.clear();
        self.underline_range = None;
        self.state = ImeState::Idle;
    }
}

// ===========================================================================
// 4. Allowlist-Based HTML Clipboard Sanitizer
// ===========================================================================

fn is_allowed_tag(tag: &str) -> bool {
    matches!(tag, "b" | "i" | "u" | "em" | "strong" | "code" | "p" | "br" | "ul" | "ol" | "li" | "a")
}

fn is_drop_content_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script" | "iframe" | "object" | "embed" | "applet" | "svg" | "math"
            | "style" | "template" | "noscript" | "head" | "title" | "meta" | "link" | "base"
    )
}

/// Checks whether an `href` URL is safe (blocks `javascript:`, `vbscript:`, `data:`,
/// and any non-allowlisted scheme even after entity decoding and whitespace stripping).
pub fn is_safe_href(raw_url: &str) -> bool {
    let decoded = decode_html_entities(raw_url);
    let cleaned: String = decoded.trim().chars()
        .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() { return false; }
    if cleaned.starts_with('#') { return true; }
    if cleaned.starts_with('/') { return !cleaned.starts_with("//"); }
    let delim = cleaned.find(|c| matches!(c, '/' | '?' | '#')).unwrap_or(cleaned.len());
    if let Some(colon) = cleaned[..delim].find(':') {
        matches!(cleaned[..colon].to_ascii_lowercase().as_str(), "https" | "http" | "mailto")
    } else {
        !cleaned.starts_with("//")
    }
}

/// Allowlist-based HTML clipboard sanitizer.
///
/// Preserves safe formatting tags (`<b>`, `<i>`, `<u>`, `<em>`, `<strong>`,
/// `<code>`, `<p>`, `<br>`, `<ul>`, `<ol>`, `<li>`, `<a href="https://...">`),
/// while unconditionally stripping `<script>`, `<iframe>`, `<object>`, `<svg>`,
/// `<style>`, all `on*` event handler attributes, and dangerous `javascript:` /
/// `vbscript:` / `data:` URLs.
pub fn sanitize_pasted_html(raw_html: &str) -> String {
    let bytes = raw_html.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut out = String::with_capacity(len);
    let mut open_allowed: Vec<String> = Vec::new();
    let mut drop_stack: Vec<String> = Vec::new();

    while pos < len {
        if bytes[pos] != b'<' {
            let next_lt = raw_html[pos..].find('<').map(|r| pos + r).unwrap_or(len);
            if drop_stack.is_empty() {
                push_escaped_html_text(&mut out, &decode_html_entities(&raw_html[pos..next_lt]));
            }
            pos = next_lt;
            continue;
        }
        if raw_html[pos..].starts_with("<!--") {
            pos = raw_html[pos + 4..].find("-->").map(|r| pos + 4 + r + 3).unwrap_or(len);
            continue;
        }
        if pos + 1 < len && (bytes[pos + 1] == b'!' || bytes[pos + 1] == b'?') {
            pos = raw_html[pos + 2..].find('>').map(|r| pos + 2 + r + 1).unwrap_or(len);
            continue;
        }

        let tag_start = pos + 1;
        let is_closing = tag_start < len && bytes[tag_start] == b'/';
        let name_start = if is_closing { tag_start + 1 } else { tag_start };
        if name_start >= len || !bytes[name_start].is_ascii_alphabetic() {
            if drop_stack.is_empty() { out.push_str("&lt;"); }
            pos += 1;
            continue;
        }

        let mut name_end = name_start;
        while name_end < len && (bytes[name_end].is_ascii_alphanumeric() || matches!(bytes[name_end], b'-' | b':')) {
            name_end += 1;
        }
        let tag_name = raw_html[name_start..name_end].to_ascii_lowercase();

        let mut cursor = name_end;
        let mut in_quote: Option<u8> = None;
        let mut saw_nested_lt = false;
        while cursor < len {
            let b = bytes[cursor];
            if let Some(q) = in_quote {
                if b == q { in_quote = None; }
                cursor += 1;
            } else if b == b'"' || b == b'\'' {
                in_quote = Some(b);
                cursor += 1;
            } else if b == b'<' {
                saw_nested_lt = true;
                break;
            } else if b == b'>' {
                break;
            } else {
                cursor += 1;
            }
        }
        if saw_nested_lt { pos = cursor; continue; }

        let attrs_slice = &raw_html[name_end..cursor];
        let next_pos = if cursor < len { cursor + 1 } else { len };

        if !drop_stack.is_empty() {
            if is_closing {
                if let Some(idx) = drop_stack.iter().rposition(|t| t == &tag_name) { drop_stack.truncate(idx); }
            } else if is_drop_content_tag(&tag_name) && !is_self_closing(attrs_slice) {
                drop_stack.push(tag_name);
            }
            pos = next_pos;
            continue;
        }

        if is_closing {
            if is_allowed_tag(&tag_name) && tag_name != "br" {
                if let Some(idx) = open_allowed.iter().rposition(|t| t == &tag_name) {
                    while open_allowed.len() > idx {
                        if let Some(t) = open_allowed.pop() {
                            out.push_str("</"); out.push_str(&t); out.push('>');
                        }
                    }
                }
            }
            pos = next_pos;
            continue;
        }

        if is_drop_content_tag(&tag_name) {
            if !is_self_closing(attrs_slice) { drop_stack.push(tag_name); }
            pos = next_pos;
            continue;
        }

        if is_allowed_tag(&tag_name) {
            if tag_name == "br" {
                out.push_str("<br>");
            } else if tag_name == "a" {
                out.push_str("<a");
                if let Some(href) = extract_safe_href_attr(attrs_slice) {
                    out.push_str(" href=\"");
                    push_escaped_html_attr(&mut out, &href);
                    out.push('"');
                }
                out.push('>');
                if !is_self_closing(attrs_slice) { open_allowed.push(tag_name); } else { out.push_str("</a>"); }
            } else {
                out.push('<'); out.push_str(&tag_name); out.push('>');
                if !is_self_closing(attrs_slice) { open_allowed.push(tag_name); }
                else { out.push_str("</"); out.push_str(&tag_name); out.push('>'); }
            }
        }
        pos = next_pos;
    }

    while let Some(t) = open_allowed.pop() {
        out.push_str("</"); out.push_str(&t); out.push('>');
    }
    out
}

fn is_self_closing(attrs: &str) -> bool { attrs.trim_end().ends_with('/') }

fn extract_safe_href_attr(attrs: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') { i += 1; }
        if i >= len { break; }
        let name_start = i;
        while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' && bytes[i] != b'/' { i += 1; }
        let attr_name = attrs[name_start..i].to_ascii_lowercase();
        while i < len && bytes[i].is_ascii_whitespace() { i += 1; }
        let mut attr_val = String::new();
        if i < len && bytes[i] == b'=' {
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() { i += 1; }
            if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let vs = i;
                while i < len && bytes[i] != q { i += 1; }
                attr_val.push_str(&attrs[vs..i]);
                if i < len { i += 1; }
            } else {
                let vs = i;
                while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'/' { i += 1; }
                attr_val.push_str(&attrs[vs..i]);
            }
        }
        if attr_name == "href" {
            let decoded = decode_html_entities(&attr_val);
            let trimmed = decoded.trim();
            return if is_safe_href(trimmed) { Some(String::from(trimmed)) } else { None };
        }
    }
    None
}

fn push_escaped_html_text(out: &mut String, text: &str) {
    for c in text.chars() {
        match c { '&' => out.push_str("&amp;"), '<' => out.push_str("&lt;"), '>' => out.push_str("&gt;"), o => out.push(o) }
    }
}

fn push_escaped_html_attr(out: &mut String, val: &str) {
    for c in val.chars() {
        match c { '&' => out.push_str("&amp;"), '"' => out.push_str("&quot;"), '<' => out.push_str("&lt;"), '>' => out.push_str("&gt;"), o => out.push(o) }
    }
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i] == b'&' {
            if let Some(semi) = input[i + 1..].find(';').filter(|&r| r > 0 && r <= 12) {
                if let Some(ch) = decode_single_entity(&input[i + 1..i + 1 + semi]) {
                    out.push(ch);
                    i += semi + 2;
                    continue;
                }
            }
        }
        let next = next_char_boundary(input, i);
        out.push_str(&input[i..next]);
        i = next;
    }
    out
}

fn decode_single_entity(entity: &str) -> Option<char> {
    if let Some(hex) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
        return u32::from_str_radix(hex, 16).ok().and_then(char::from_u32);
    }
    if let Some(dec) = entity.strip_prefix('#') {
        return dec.parse::<u32>().ok().and_then(char::from_u32);
    }
    match entity.to_ascii_lowercase().as_str() {
        "amp" => Some('&'), "lt" => Some('<'), "gt" => Some('>'), "quot" => Some('"'),
        "apos" => Some('\''), "nbsp" => Some(' '), "colon" => Some(':'), "tab" => Some('\t'), "newline" => Some('\n'),
        _ => None,
    }
}

fn extract_text_and_spans_from_safe_html(safe_html: &str) -> (String, Vec<FormatSpan>) {
    let mut text = String::new();
    let mut spans = Vec::new();
    let mut open_formats: Vec<(InlineFormat, usize)> = Vec::new();
    let bytes = safe_html.as_bytes();
    let len = bytes.len();
    let mut pos = 0;
    while pos < len {
        if bytes[pos] != b'<' {
            let next_lt = safe_html[pos..].find('<').map(|r| pos + r).unwrap_or(len);
            text.push_str(&decode_html_entities(&safe_html[pos..next_lt]));
            pos = next_lt;
            continue;
        }
        let Some(rel) = safe_html[pos..].find('>') else { break; };
        let close_gt = pos + rel;
        let inside = safe_html[pos + 1..close_gt].trim();
        let (is_closing, rest) = inside.strip_prefix('/').map(|r| (true, r.trim())).unwrap_or((false, inside));
        let tag_name = rest.split(|c: char| c.is_ascii_whitespace() || c == '/').next().unwrap_or("").to_ascii_lowercase();
        let fmt_opt = match tag_name.as_str() {
            "b" | "strong" => Some(InlineFormat::Bold),
            "i" | "em" => Some(InlineFormat::Italic),
            "u" => Some(InlineFormat::Underline),
            "code" => Some(InlineFormat::Code),
            _ => None,
        };
        if let Some(fmt) = fmt_opt {
            if !is_closing { open_formats.push((fmt, text.len())); }
            else if let Some(idx) = open_formats.iter().rposition(|(f, _)| *f == fmt) {
                let (_, start) = open_formats.remove(idx);
                if start < text.len() { spans.push(FormatSpan { start, end: text.len(), format: fmt }); }
            }
        } else if (tag_name == "br" || (is_closing && matches!(tag_name.as_str(), "p" | "li")))
            && !text.ends_with('\n') && !text.is_empty()
        {
            text.push('\n');
        }
        pos = close_gt + 1;
    }
    while text.ends_with('\n') && !safe_html.ends_with("<br>") { text.pop(); }
    normalize_spans(&mut spans, text.len());
    (text, spans)
}

/// Formats a compact summary of a [`FormData`] object for debugging.
pub fn debug_format_form_data(data: &FormData) -> String {
    data.entries().iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")
}

// ===========================================================================
// 5. Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_form_required_minlength_maxlength_validation() {
        let mut username = InputControl::new(InputKind::Text, "username")
            .with_required(true).with_minlength(3).with_maxlength(8);

        let v = username.validity();
        assert!(v.value_missing && !v.too_short && !v.is_valid());

        // Multi-byte UTF-8 counts Unicode scalar values, not bytes
        username.value = String::from("日本");
        let v = username.validity();
        assert!(!v.value_missing && v.too_short && !v.is_valid());

        username.value = String::from("日本語");
        assert!(username.check_validity());

        username.value = String::from("123456789");
        assert!(username.validity().too_long && !username.check_validity());
    }

    #[test]
    fn test_form_email_and_url_syntax_validation() {
        let mut email = InputControl::new(InputKind::Email, "email").with_required(true);
        email.value = String::from("not-an-email");
        assert!(email.validity().type_mismatch && !email.check_validity());
        email.value = String::from("user@bad-.example.com");
        assert!(email.validity().type_mismatch);
        email.value = String::from("alice.smith+tag@sub.example.com");
        assert!(email.check_validity());

        let mut url = InputControl::new(InputKind::Url, "website");
        url.value = String::from("http://");
        assert!(url.validity().type_mismatch);
        url.value = String::from("not a url");
        assert!(url.validity().type_mismatch);
        url.value = String::from("https://example.org:8443/docs?q=1#top");
        assert!(url.check_validity());
    }

    #[test]
    fn test_form_number_min_max_step_and_custom_validity() {
        let mut qty = InputControl::new(InputKind::Number, "qty")
            .with_min(10.0).with_max(100.0).with_step(5.0);

        qty.value = String::from("abc");
        assert!(qty.validity().bad_input && !qty.check_validity());
        qty.value = String::from("5");
        assert!(qty.validity().range_underflow);
        qty.value = String::from("105");
        assert!(qty.validity().range_overflow);
        qty.value = String::from("12");
        assert!(qty.validity().step_mismatch);
        qty.value = String::from("25");
        assert!(qty.check_validity());

        qty.set_custom_validity("Out of stock");
        let v = qty.validity();
        assert!(v.custom_error && !v.is_valid());
        assert_eq!(v.validation_message(&qty.custom_validity), "Out of stock");
        qty.set_custom_validity("");
        assert!(qty.check_validity());
    }

    #[test]
    fn test_radio_mutual_exclusion_and_form_data_serialization() {
        let mut form = FormElement::new();
        let r1 = form.add_control(FormControl::Input(
            InputControl::new(InputKind::Radio, "plan").with_value("free").with_required(true),
        ));
        let r2 = form.add_control(FormControl::Input(
            InputControl::new(InputKind::Radio, "plan").with_value("pro"),
        ));
        form.add_control(FormControl::Input(
            InputControl::new(InputKind::Text, "ignored").with_value("nope").with_disabled(true),
        ));
        form.add_control(FormControl::Input(
            InputControl::new(InputKind::Text, "").with_value("nameless"),
        ));
        form.add_control(FormControl::Input(
            InputControl::new(InputKind::Checkbox, "newsletter").with_value("yes").with_checked(false),
        ));
        form.add_control(FormControl::Input(
            InputControl::new(InputKind::Checkbox, "tos").with_checked(true),
        ));
        form.add_control(FormControl::Select(
            Select::new("role")
                .with_option(SelectOption::new("dev", "Developer").with_selected(true))
                .with_option(SelectOption::new("ops", "Ops")),
        ));
        let submit_idx = form.add_control(FormControl::Input(
            InputControl::new(InputKind::Submit, "action").with_value("Save"),
        ));

        assert!(!form.check_validity());
        assert!(form.control_validity(r1).unwrap().value_missing);
        assert!(form.control_validity(r2).unwrap().value_missing);

        assert!(form.set_radio_checked(r1));
        assert!(form.check_validity());
        assert!(form.check_radio_by_value("plan", "pro"));

        assert!(matches!(&form.controls[r1], FormControl::Input(i) if !i.checked));
        assert!(matches!(&form.controls[r2], FormControl::Input(i) if i.checked));

        let fd = form.form_data();
        assert_eq!(fd.get("plan"), Some("pro"));
        assert_eq!(fd.get("tos"), Some("on"));
        assert_eq!(fd.get("role"), Some("dev"));
        assert!(!fd.has("ignored") && !fd.has("newsletter") && !fd.has("action"));
        assert_eq!(fd.to_url_encoded(), "plan=pro&tos=on&role=dev");

        let fd_sub = form.form_data_with_submitter(Some(submit_idx));
        assert_eq!(fd_sub.get("action"), Some("Save"));
    }

    #[test]
    fn test_utf8_multibyte_caret_and_word_movement() {
        let mut doc = EditableDocument::from_text("café 日本語\nhello 🚀 world");
        doc.move_caret(CaretMovement::DocStart, false);
        assert_eq!(doc.caret().offset, 0);

        for _ in 0..4 { doc.move_caret(CaretMovement::Right, false); }
        assert_eq!(doc.caret().offset, "café".len());

        doc.move_caret(CaretMovement::WordRight, false);
        assert_eq!(doc.caret().offset, "café 日本語".len());

        doc.move_caret(CaretMovement::Right, false);
        assert_eq!(doc.caret().offset, "café 日本語\n".len());
        doc.move_caret(CaretMovement::LineEnd, false);
        assert_eq!(doc.caret().offset, doc.text().len());
        doc.move_caret(CaretMovement::LineStart, false);
        assert_eq!(doc.caret().offset, "café 日本語\n".len());

        doc.move_caret(CaretMovement::WordRight, false);
        assert_eq!(doc.caret().offset, "café 日本語\nhello".len());
        doc.move_caret(CaretMovement::WordRight, false);
        assert_eq!(doc.caret().offset, doc.text().len());

        doc.move_caret(CaretMovement::WordLeft, false);
        assert_eq!(&doc.text()[doc.caret().offset..], "world");
    }

    #[test]
    fn test_shift_selection_replacement_and_inline_formatting() {
        let mut doc = EditableDocument::from_text("Hello world!");
        doc.set_caret(6);
        doc.move_caret(CaretMovement::WordRight, true);
        assert_eq!(doc.selected_text(), "world");

        doc.insert_text("Rust");
        assert_eq!(doc.text(), "Hello Rust!");
        assert!(doc.selection().is_collapsed());

        doc.move_caret(CaretMovement::WordLeft, true);
        assert_eq!(doc.selected_text(), "Rust");
        assert!(doc.selection().is_backward());

        assert!(doc.toggle_inline_format(InlineFormat::Bold));
        assert!(doc.toggle_inline_format(InlineFormat::Italic));
        assert_eq!(doc.to_html(), "Hello <b><i>Rust</i></b>!");

        assert!(doc.toggle_inline_format(InlineFormat::Bold));
        assert_eq!(doc.to_html(), "Hello <i>Rust</i>!");
    }

    #[test]
    fn test_undo_redo_coalescing_and_redo_clearing() {
        let mut doc = EditableDocument::new();
        for ch in ["H", "e", "l", "l", "o"] { doc.insert_text(ch); }
        assert_eq!(doc.text(), "Hello");
        assert_eq!(doc.undo_len(), 1);

        doc.move_caret(CaretMovement::DocEnd, false);
        for ch in [" ", "W", "o", "r", "l", "d"] { doc.insert_text(ch); }
        assert_eq!(doc.text(), "Hello World");
        assert_eq!(doc.undo_len(), 2);

        assert!(doc.undo());
        assert_eq!(doc.text(), "Hello");
        assert_eq!(doc.redo_len(), 1);

        assert!(doc.redo());
        assert_eq!(doc.text(), "Hello World");
        assert_eq!(doc.redo_len(), 0);

        assert!(doc.undo());
        assert_eq!(doc.text(), "Hello");
        assert_eq!(doc.redo_len(), 1);

        doc.insert_text("!");
        assert_eq!(doc.text(), "Hello!");
        assert_eq!(doc.redo_len(), 0);
        assert!(!doc.redo());
    }

    #[test]
    fn test_undo_stack_bounded_depth() {
        let mut doc = EditableDocument::new();
        doc.set_max_undo_depth(3);
        for i in 0..5 {
            doc.break_undo_coalescing();
            doc.insert_text(&format!("{i}"));
        }
        assert_eq!(doc.text(), "01234");
        assert_eq!(doc.undo_len(), 3);
        assert!(doc.undo() && doc.undo() && doc.undo() && !doc.undo());
        assert_eq!(doc.text(), "01");
    }

    #[test]
    fn test_ime_composition_update_commit_and_undo() {
        let mut doc = EditableDocument::from_text("Say ");
        let mut ime = ImeSession::new();
        assert!(!ime.is_composing());

        ime.composition_start(&mut doc);
        assert!(ime.is_composing());

        ime.composition_update(&mut doc, "ni", Some((0, 2)));
        assert_eq!(doc.text(), "Say ni");
        assert_eq!(ime.preedit(), "ni");
        assert_eq!(ime.underline_range(), Some((0, 2)));
        assert_eq!(ime.composition_range(), Some((4, 6)));
        assert_eq!(doc.undo_len(), 0);

        ime.composition_update(&mut doc, "nihon", Some((0, 5)));
        assert_eq!(doc.text(), "Say nihon");
        assert_eq!(doc.undo_len(), 0);

        ime.composition_end(&mut doc, "日本");
        assert!(!ime.is_composing());
        assert_eq!(doc.text(), "Say 日本");
        assert_eq!(doc.undo_len(), 1);

        assert!(doc.undo());
        assert_eq!(doc.text(), "Say ");
    }

    #[test]
    fn test_ime_composition_cancel_restores_selection() {
        let mut doc = EditableDocument::from_text("Hello world");
        doc.set_selection(6, 11);
        let mut ime = ImeSession::new();

        ime.composition_start(&mut doc);
        ime.composition_update(&mut doc, "かな", Some((0, 6)));
        assert_eq!(doc.text(), "Hello かな");

        ime.composition_cancel(&mut doc);
        assert!(!ime.is_composing());
        assert_eq!(doc.text(), "Hello world");
        assert_eq!(doc.selection(), SelectionRange::new(6, 11));
        assert_eq!(doc.selected_text(), "world");
        assert_eq!(doc.undo_len(), 0);
    }

    #[test]
    fn test_sanitize_pasted_html_strips_xss_and_preserves_safe_tags() {
        let malicious = concat!(
            "<p>Hello <b>bold</b> and <em>italic</em> ",
            "<script>alert('xss')</script>",
            "<script><script>evil()</script>still_evil()</script>",
            "<iframe src=\"https://evil.test\">frame</iframe>",
            "<object data=\"x.swf\">obj</object>",
            "<svg onload=\"alert(1)\"><circle r=\"10\"/></svg>",
            "<style>body{display:none}</style>",
            "<a href=\"https://example.com/docs\" onclick=\"steal()\" onmouseover=\"x()\">Safe</a> ",
            "<a href=\"JaVaScRiPt:alert(1)\">BadJS</a> ",
            "<a href=\"  &#106;avascript:alert(2)\">EntityJS</a> ",
            "<a href=\"vbscript:msgbox(1)\">BadVBS</a> ",
            "<a href=\"data:text/html,<script>alert(3)</script>\">BadData</a>",
            "<img src=x onerror=\"alert(4)\">",
            "</p>"
        );

        let clean = sanitize_pasted_html(malicious);
        assert!(!clean.contains("<script") && !clean.contains("alert("));
        assert!(!clean.contains("<iframe") && !clean.contains("<object"));
        assert!(!clean.contains("<svg") && !clean.contains("<style"));
        assert!(!clean.contains("onclick") && !clean.contains("onmouseover") && !clean.contains("onerror"));
        let lower = clean.to_ascii_lowercase();
        assert!(!lower.contains("javascript:") && !lower.contains("vbscript:") && !lower.contains("data:text/html"));

        assert!(clean.contains("<b>bold</b>"));
        assert!(clean.contains("<em>italic</em>"));
        assert!(clean.contains("<a href=\"https://example.com/docs\">Safe</a>"));
        assert!(clean.contains("<a>BadJS</a>"));
        assert!(clean.contains("<a>EntityJS</a>"));
        assert!(clean.contains("<a>BadVBS</a>"));
        assert!(clean.contains("<a>BadData</a>"));
    }

    #[test]
    fn test_sanitize_malformed_nested_script_and_paste_html_into_doc() {
        let tricky = "<scr<script>ipt>alert(1)</script><p><b>Clean</b> <code>code()</code></p>";
        let mut doc = EditableDocument::from_text("Prefix: ");
        let sanitized = doc.paste_html(tricky);

        assert!(!sanitized.to_ascii_lowercase().contains("<script"));
        assert!(!sanitized.contains("alert(1)"));
        assert_eq!(sanitized, "<p><b>Clean</b> <code>code()</code></p>");
        assert_eq!(doc.text(), "Prefix: Clean code()");
        assert_eq!(doc.to_html(), "Prefix: <b>Clean</b> <code>code()</code>");
    }

    #[test]
    fn test_textarea_and_select_validation_and_reset() {
        let mut ta = Textarea::new("bio").with_value("initial").with_required(true).with_minlength(4);
        assert!(ta.check_validity());
        ta.value = String::from("hi");
        assert!(ta.validity().too_short);
        ta.reset();
        assert_eq!(ta.value, "initial");
        assert!(ta.check_validity());

        let mut sel = Select::new("country")
            .with_required(true)
            .with_option(SelectOption::new("", "-- Choose --").with_selected(true))
            .with_option(SelectOption::new("us", "United States"))
            .with_option(SelectOption::new("jp", "Japan"));
        assert!(sel.validity().value_missing);
        assert!(sel.select_value("jp"));
        assert_eq!(sel.value(), Some("jp"));
        assert!(sel.check_validity());
        sel.reset();
        assert_eq!(sel.value(), Some(""));
        assert!(sel.validity().value_missing);
    }
}
