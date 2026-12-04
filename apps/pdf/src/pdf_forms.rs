// SPDX-License-Identifier: GPL-3.0-only
//! Interactive PDF AcroForm engine for Vellum: typed form fields (`Text`, `Checkbox`,
//! `RadioGroup`, `Dropdown`, `Signature`), page/rectangle geometry, deterministic
//! tab-order traversal (`next_field`/`prev_field`), read-only & required validation
//! (`validate_all`), and deterministic XFDF & JSON export with strict XML/JSON escaping.

use std::collections::BTreeMap;
use std::fmt;

/// Axis-aligned bounding rectangle in PDF page user-space (`x0 <= x1`, `y0 <= y1`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl FieldRect {
    /// Creates a normalized rectangle where `x0 <= x1` and `y0 <= y1`.
    pub fn new(ax: f32, ay: f32, bx: f32, by: f32) -> Self {
        Self {
            x0: ax.min(bx),
            y0: ay.min(by),
            x1: ax.max(bx),
            y1: ay.max(by),
        }
    }

    pub fn width(&self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }

    pub fn height(&self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }

    pub fn contains_point(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }

    pub fn intersects(&self, other: &Self) -> bool {
        self.x0 < other.x1 && self.x1 > other.x0 && self.y0 < other.y1 && self.y1 > other.y0
    }
}

/// One mutually exclusive choice inside a [`FieldKind::RadioGroup`].
#[derive(Clone, Debug, PartialEq)]
pub struct RadioOption {
    /// Export value submitted in XFDF/JSON when selected.
    pub value: String,
    /// Human-readable label shown beside the radio button.
    pub label: String,
    /// Widget rectangle on the field's page.
    pub rect: FieldRect,
}

impl RadioOption {
    pub fn new(value: impl Into<String>, label: impl Into<String>, rect: FieldRect) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            rect,
        }
    }
}

/// Signature metadata captured when a [`FieldKind::Signature`] field is signed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureStamp {
    pub signed_by: String,
    pub reason: Option<String>,
    pub timestamp_utc: String,
    pub digest_hex: String,
}

/// Typed interactive AcroForm field variant and its current value/options.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    /// Single-line or multi-line text input.
    Text {
        value: String,
        max_len: Option<usize>,
        multiline: bool,
        placeholder: String,
    },
    /// Boolean checkbox with a configurable XFDF export value (typically `"Yes"`).
    Checkbox {
        checked: bool,
        export_value: String,
    },
    /// Mutually exclusive group of radio button widgets.
    RadioGroup {
        options: Vec<RadioOption>,
        selected: Option<String>,
    },
    /// Choice list / combo box with optional free-text editing.
    Dropdown {
        options: Vec<String>,
        selected: Option<String>,
        editable: bool,
    },
    /// Digital signature field.
    Signature {
        stamp: Option<SignatureStamp>,
    },
}

/// A single AcroForm field positioned on a PDF page.
#[derive(Clone, Debug, PartialEq)]
pub struct FormField {
    /// Unique fully-qualified field name (e.g. `"applicant.full_name"`).
    pub id: String,
    /// Human-readable label / tooltip.
    pub label: String,
    /// Zero-based PDF page index.
    pub page: u32,
    /// Bounding box of the field widget on `page`.
    pub rect: FieldRect,
    /// Optional explicit tab-order priority (lower numbers come first within a page).
    pub tab_index: Option<u32>,
    /// Whether the field must have a non-empty / selected / signed value before submission.
    pub required: bool,
    /// Whether interactive edits are forbidden.
    pub read_only: bool,
    /// Typed field kind and current value.
    pub kind: FieldKind,
}

impl FormField {
    pub fn text(
        id: impl Into<String>,
        label: impl Into<String>,
        page: u32,
        rect: FieldRect,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            page,
            rect,
            tab_index: None,
            required: false,
            read_only: false,
            kind: FieldKind::Text {
                value: String::new(),
                max_len: None,
                multiline: false,
                placeholder: String::new(),
            },
        }
    }

    pub fn checkbox(
        id: impl Into<String>,
        label: impl Into<String>,
        page: u32,
        rect: FieldRect,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            page,
            rect,
            tab_index: None,
            required: false,
            read_only: false,
            kind: FieldKind::Checkbox {
                checked: false,
                export_value: "Yes".to_string(),
            },
        }
    }

    pub fn radio_group(
        id: impl Into<String>,
        label: impl Into<String>,
        page: u32,
        rect: FieldRect,
        options: Vec<RadioOption>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            page,
            rect,
            tab_index: None,
            required: false,
            read_only: false,
            kind: FieldKind::RadioGroup {
                options,
                selected: None,
            },
        }
    }

    pub fn dropdown(
        id: impl Into<String>,
        label: impl Into<String>,
        page: u32,
        rect: FieldRect,
        options: Vec<String>,
        editable: bool,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            page,
            rect,
            tab_index: None,
            required: false,
            read_only: false,
            kind: FieldKind::Dropdown {
                options,
                selected: None,
                editable,
            },
        }
    }

    pub fn signature(
        id: impl Into<String>,
        label: impl Into<String>,
        page: u32,
        rect: FieldRect,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            page,
            rect,
            tab_index: None,
            required: false,
            read_only: false,
            kind: FieldKind::Signature { stamp: None },
        }
    }

    pub fn with_tab_index(mut self, idx: u32) -> Self {
        self.tab_index = Some(idx);
        self
    }

    pub fn with_required(mut self, required: bool) -> Self {
        self.required = required;
        self
    }

    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    pub fn with_max_len(mut self, max_len: usize) -> Self {
        if let FieldKind::Text {
            max_len: ref mut slot,
            ..
        } = self.kind
        {
            *slot = Some(max_len);
        }
        self
    }

    pub fn with_multiline(mut self, multiline: bool) -> Self {
        if let FieldKind::Text {
            multiline: ref mut slot,
            ..
        } = self.kind
        {
            *slot = multiline;
        }
        self
    }

    /// Returns the canonical string representation used for XFDF/JSON export.
    pub fn export_value(&self) -> String {
        match &self.kind {
            FieldKind::Text { value, .. } => value.clone(),
            FieldKind::Checkbox {
                checked,
                export_value,
            } => {
                if *checked {
                    export_value.clone()
                } else {
                    "Off".to_string()
                }
            }
            FieldKind::RadioGroup { selected, .. } => {
                selected.clone().unwrap_or_else(|| "Off".to_string())
            }
            FieldKind::Dropdown { selected, .. } => selected.clone().unwrap_or_default(),
            FieldKind::Signature { stamp } => match stamp {
                Some(s) => format!("Signed by {} ({}) [{}]", s.signed_by, s.timestamp_utc, s.digest_hex),
                None => String::new(),
            },
        }
    }

    /// Returns true if the point `(x, y)` hits this field (or any option widget of a radio group).
    pub fn hit_test(&self, page: u32, x: f32, y: f32) -> bool {
        if self.page != page {
            return false;
        }
        if self.rect.contains_point(x, y) {
            return true;
        }
        if let FieldKind::RadioGroup { options, .. } = &self.kind {
            return options.iter().any(|opt| opt.rect.contains_point(x, y));
        }
        false
    }
}

/// Errors returned by interactive AcroForm operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormError {
    DuplicateFieldId(String),
    NotFound(String),
    ReadOnly(String),
    TypeMismatch {
        field_id: String,
        expected: &'static str,
    },
    MaxLengthExceeded {
        field_id: String,
        max_len: usize,
        actual_len: usize,
    },
    InvalidOption {
        field_id: String,
        attempted: String,
    },
    EmptySigner(String),
    EmptyDigest(String),
}

impl fmt::Display for FormError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateFieldId(id) => write!(f, "duplicate form field id: {id}"),
            Self::NotFound(id) => write!(f, "form field not found: {id}"),
            Self::ReadOnly(id) => write!(f, "form field is read-only: {id}"),
            Self::TypeMismatch { field_id, expected } => {
                write!(f, "form field '{field_id}' is not a {expected}")
            }
            Self::MaxLengthExceeded {
                field_id,
                max_len,
                actual_len,
            } => write!(
                f,
                "form field '{field_id}' exceeds max length {max_len} (got {actual_len})"
            ),
            Self::InvalidOption {
                field_id,
                attempted,
            } => write!(
                f,
                "invalid option '{attempted}' for form field '{field_id}'"
            ),
            Self::EmptySigner(id) => write!(f, "signature field '{id}' requires a non-empty signer"),
            Self::EmptyDigest(id) => write!(f, "signature field '{id}' requires a non-empty digest"),
        }
    }
}

/// Validation failure kind for a single field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValidationKind {
    MissingRequired,
    InvalidOption(String),
    MaxLengthExceeded { max_len: usize, actual_len: usize },
}

/// A single validation issue discovered by [`AcroForm::validate_all`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationIssue {
    pub field_id: String,
    pub kind: ValidationKind,
    pub message: String,
}

/// Aggregated validation result for an [`AcroForm`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ValidationReport {
    pub issues: Vec<ValidationIssue>,
}

impl ValidationReport {
    pub fn is_valid(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Interactive PDF AcroForm container managing fields, focus/tab traversal,
/// validation, and deterministic XFDF/JSON export.
#[derive(Clone, Debug, Default)]
pub struct AcroForm {
    document_href: String,
    fields: BTreeMap<String, FormField>,
    focused_id: Option<String>,
}

impl AcroForm {
    pub fn new(document_href: impl Into<String>) -> Self {
        Self {
            document_href: document_href.into(),
            fields: BTreeMap::new(),
            focused_id: None,
        }
    }

    pub fn document_href(&self) -> &str {
        &self.document_href
    }

    pub fn len(&self) -> usize {
        self.fields.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Registers a new form field. Fails if `field.id` already exists.
    pub fn add_field(&mut self, field: FormField) -> Result<(), FormError> {
        if self.fields.contains_key(&field.id) {
            return Err(FormError::DuplicateFieldId(field.id));
        }
        self.fields.insert(field.id.clone(), field);
        Ok(())
    }

    pub fn field(&self, id: &str) -> Option<&FormField> {
        self.fields.get(id)
    }

    pub fn fields(&self) -> impl Iterator<Item = &FormField> {
        self.fields.values()
    }

    /// Returns the currently focused field id, if any.
    pub fn focused_field(&self) -> Option<&str> {
        self.focused_id.as_deref()
    }

    /// Explicitly focuses an interactive (non-read-only) field by id.
    pub fn focus_field(&mut self, id: &str) -> Result<(), FormError> {
        let field = self
            .fields
            .get(id)
            .ok_or_else(|| FormError::NotFound(id.to_string()))?;
        if field.read_only {
            return Err(FormError::ReadOnly(id.to_string()));
        }
        self.focused_id = Some(field.id.clone());
        Ok(())
    }

    /// Clears the current focus.
    pub fn clear_focus(&mut self) {
        self.focused_id = None;
    }

    /// Computes deterministic tab order over all fields:
    /// sorted by `(page, tab_index.unwrap_or(u32::MAX), rect.y0, rect.x0, id)`.
    pub fn tab_order_all(&self) -> Vec<&str> {
        let mut refs: Vec<&FormField> = self.fields.values().collect();
        refs.sort_by(|a, b| {
            a.page
                .cmp(&b.page)
                .then_with(|| a.tab_index.unwrap_or(u32::MAX).cmp(&b.tab_index.unwrap_or(u32::MAX)))
                .then_with(|| a.rect.y0.total_cmp(&b.rect.y0))
                .then_with(|| a.rect.x0.total_cmp(&b.rect.x0))
                .then_with(|| a.id.cmp(&b.id))
        });
        refs.into_iter().map(|f| f.id.as_str()).collect()
    }

    /// Computes deterministic tab order over interactive (non-read-only) fields only.
    pub fn focusable_tab_order(&self) -> Vec<&str> {
        let mut refs: Vec<&FormField> = self.fields.values().filter(|f| !f.read_only).collect();
        refs.sort_by(|a, b| {
            a.page
                .cmp(&b.page)
                .then_with(|| a.tab_index.unwrap_or(u32::MAX).cmp(&b.tab_index.unwrap_or(u32::MAX)))
                .then_with(|| a.rect.y0.total_cmp(&b.rect.y0))
                .then_with(|| a.rect.x0.total_cmp(&b.rect.x0))
                .then_with(|| a.id.cmp(&b.id))
        });
        refs.into_iter().map(|f| f.id.as_str()).collect()
    }

    /// Advances focus to the next focusable field in tab order, wrapping from last to first.
    pub fn next_field(&mut self) -> Option<&str> {
        let order: Vec<String> = self
            .focusable_tab_order()
            .into_iter()
            .map(str::to_string)
            .collect();
        if order.is_empty() {
            self.focused_id = None;
            return None;
        }
        let next_idx = match self
            .focused_id
            .as_deref()
            .and_then(|cur| order.iter().position(|id| id == cur))
        {
            Some(idx) => (idx + 1) % order.len(),
            None => 0,
        };
        self.focused_id = Some(order[next_idx].clone());
        self.focused_id.as_deref()
    }

    /// Moves focus to the previous focusable field in tab order, wrapping from first to last.
    pub fn prev_field(&mut self) -> Option<&str> {
        let order: Vec<String> = self
            .focusable_tab_order()
            .into_iter()
            .map(str::to_string)
            .collect();
        if order.is_empty() {
            self.focused_id = None;
            return None;
        }
        let prev_idx = match self
            .focused_id
            .as_deref()
            .and_then(|cur| order.iter().position(|id| id == cur))
        {
            Some(0) | None => order.len() - 1,
            Some(idx) => idx - 1,
        };
        self.focused_id = Some(order[prev_idx].clone());
        self.focused_id.as_deref()
    }

    /// Finds the first field on `page` containing `(x, y)` in tab order.
    pub fn hit_test(&self, page: u32, x: f32, y: f32) -> Option<&FormField> {
        for id in self.tab_order_all() {
            if let Some(field) = self.fields.get(id) {
                if field.hit_test(page, x, y) {
                    return Some(field);
                }
            }
        }
        None
    }

    /// Sets the value of a [`FieldKind::Text`] field.
    pub fn set_text(&mut self, id: &str, value: impl Into<String>) -> Result<(), FormError> {
        let field = self
            .fields
            .get_mut(id)
            .ok_or_else(|| FormError::NotFound(id.to_string()))?;
        if field.read_only {
            return Err(FormError::ReadOnly(id.to_string()));
        }
        let new_val = value.into();
        match &mut field.kind {
            FieldKind::Text {
                value: slot,
                max_len,
                ..
            } => {
                if let Some(limit) = *max_len {
                    let char_count = new_val.chars().count();
                    if char_count > limit {
                        return Err(FormError::MaxLengthExceeded {
                            field_id: id.to_string(),
                            max_len: limit,
                            actual_len: char_count,
                        });
                    }
                }
                *slot = new_val;
                Ok(())
            }
            _ => Err(FormError::TypeMismatch {
                field_id: id.to_string(),
                expected: "Text",
            }),
        }
    }

    /// Sets the checked state of a [`FieldKind::Checkbox`] field.
    pub fn set_checkbox(&mut self, id: &str, checked: bool) -> Result<(), FormError> {
        let field = self
            .fields
            .get_mut(id)
            .ok_or_else(|| FormError::NotFound(id.to_string()))?;
        if field.read_only {
            return Err(FormError::ReadOnly(id.to_string()));
        }
        match &mut field.kind {
            FieldKind::Checkbox { checked: slot, .. } => {
                *slot = checked;
                Ok(())
            }
            _ => Err(FormError::TypeMismatch {
                field_id: id.to_string(),
                expected: "Checkbox",
            }),
        }
    }

    /// Toggles a [`FieldKind::Checkbox`] field and returns its new state.
    pub fn toggle_checkbox(&mut self, id: &str) -> Result<bool, FormError> {
        let field = self
            .fields
            .get_mut(id)
            .ok_or_else(|| FormError::NotFound(id.to_string()))?;
        if field.read_only {
            return Err(FormError::ReadOnly(id.to_string()));
        }
        match &mut field.kind {
            FieldKind::Checkbox { checked, .. } => {
                *checked = !*checked;
                Ok(*checked)
            }
            _ => Err(FormError::TypeMismatch {
                field_id: id.to_string(),
                expected: "Checkbox",
            }),
        }
    }

    /// Selects a single option in a [`FieldKind::RadioGroup`], enforcing mutual exclusion
    /// and rejecting values not present in the group's option list.
    pub fn select_radio(&mut self, id: &str, option_value: &str) -> Result<(), FormError> {
        let field = self
            .fields
            .get_mut(id)
            .ok_or_else(|| FormError::NotFound(id.to_string()))?;
        if field.read_only {
            return Err(FormError::ReadOnly(id.to_string()));
        }
        match &mut field.kind {
            FieldKind::RadioGroup { options, selected } => {
                if !options.iter().any(|opt| opt.value == option_value) {
                    return Err(FormError::InvalidOption {
                        field_id: id.to_string(),
                        attempted: option_value.to_string(),
                    });
                }
                *selected = Some(option_value.to_string());
                Ok(())
            }
            _ => Err(FormError::TypeMismatch {
                field_id: id.to_string(),
                expected: "RadioGroup",
            }),
        }
    }

    /// Clears selection on a [`FieldKind::RadioGroup`].
    pub fn clear_radio(&mut self, id: &str) -> Result<(), FormError> {
        let field = self
            .fields
            .get_mut(id)
            .ok_or_else(|| FormError::NotFound(id.to_string()))?;
        if field.read_only {
            return Err(FormError::ReadOnly(id.to_string()));
        }
        match &mut field.kind {
            FieldKind::RadioGroup { selected, .. } => {
                *selected = None;
                Ok(())
            }
            _ => Err(FormError::TypeMismatch {
                field_id: id.to_string(),
                expected: "RadioGroup",
            }),
        }
    }

    /// Selects an option in a [`FieldKind::Dropdown`]. Rejects unknown values unless `editable` is true.
    pub fn select_dropdown(&mut self, id: &str, value: &str) -> Result<(), FormError> {
        let field = self
            .fields
            .get_mut(id)
            .ok_or_else(|| FormError::NotFound(id.to_string()))?;
        if field.read_only {
            return Err(FormError::ReadOnly(id.to_string()));
        }
        match &mut field.kind {
            FieldKind::Dropdown {
                options,
                selected,
                editable,
            } => {
                if !*editable && !options.iter().any(|opt| opt == value) {
                    return Err(FormError::InvalidOption {
                        field_id: id.to_string(),
                        attempted: value.to_string(),
                    });
                }
                *selected = Some(value.to_string());
                Ok(())
            }
            _ => Err(FormError::TypeMismatch {
                field_id: id.to_string(),
                expected: "Dropdown",
            }),
        }
    }

    /// Signs a [`FieldKind::Signature`] field.
    pub fn sign_field(
        &mut self,
        id: &str,
        signed_by: impl Into<String>,
        reason: Option<String>,
        timestamp_utc: impl Into<String>,
        digest_hex: impl Into<String>,
    ) -> Result<(), FormError> {
        let field = self
            .fields
            .get_mut(id)
            .ok_or_else(|| FormError::NotFound(id.to_string()))?;
        if field.read_only {
            return Err(FormError::ReadOnly(id.to_string()));
        }
        let signer = signed_by.into();
        if signer.trim().is_empty() {
            return Err(FormError::EmptySigner(id.to_string()));
        }
        let digest = digest_hex.into();
        if digest.trim().is_empty() {
            return Err(FormError::EmptyDigest(id.to_string()));
        }
        match &mut field.kind {
            FieldKind::Signature { stamp } => {
                *stamp = Some(SignatureStamp {
                    signed_by: signer,
                    reason,
                    timestamp_utc: timestamp_utc.into(),
                    digest_hex: digest,
                });
                Ok(())
            }
            _ => Err(FormError::TypeMismatch {
                field_id: id.to_string(),
                expected: "Signature",
            }),
        }
    }

    /// Clears a [`FieldKind::Signature`] field (unless read-only).
    pub fn clear_signature(&mut self, id: &str) -> Result<(), FormError> {
        let field = self
            .fields
            .get_mut(id)
            .ok_or_else(|| FormError::NotFound(id.to_string()))?;
        if field.read_only {
            return Err(FormError::ReadOnly(id.to_string()));
        }
        match &mut field.kind {
            FieldKind::Signature { stamp } => {
                *stamp = None;
                Ok(())
            }
            _ => Err(FormError::TypeMismatch {
                field_id: id.to_string(),
                expected: "Signature",
            }),
        }
    }

    /// Validates all fields in deterministic ID order, checking required-field completeness,
    /// text `max_len`, and option membership for radio groups and non-editable dropdowns.
    pub fn validate_all(&self) -> ValidationReport {
        let mut issues = Vec::new();
        for field in self.fields.values() {
            match &field.kind {
                FieldKind::Text { value, max_len, .. } => {
                    if field.required && value.trim().is_empty() {
                        issues.push(ValidationIssue {
                            field_id: field.id.clone(),
                            kind: ValidationKind::MissingRequired,
                            message: format!("required text field '{}' is empty", field.id),
                        });
                    }
                    if let Some(limit) = *max_len {
                        let actual_len = value.chars().count();
                        if actual_len > limit {
                            issues.push(ValidationIssue {
                                field_id: field.id.clone(),
                                kind: ValidationKind::MaxLengthExceeded {
                                    max_len: limit,
                                    actual_len,
                                },
                                message: format!(
                                    "text field '{}' exceeds max_len {} (got {})",
                                    field.id, limit, actual_len
                                ),
                            });
                        }
                    }
                }
                FieldKind::Checkbox { checked, .. } => {
                    if field.required && !*checked {
                        issues.push(ValidationIssue {
                            field_id: field.id.clone(),
                            kind: ValidationKind::MissingRequired,
                            message: format!("required checkbox '{}' must be checked", field.id),
                        });
                    }
                }
                FieldKind::RadioGroup { options, selected } => match selected {
                    None => {
                        if field.required {
                            issues.push(ValidationIssue {
                                field_id: field.id.clone(),
                                kind: ValidationKind::MissingRequired,
                                message: format!(
                                    "required radio group '{}' has no selection",
                                    field.id
                                ),
                            });
                        }
                    }
                    Some(val) => {
                        if !options.iter().any(|opt| opt.value == *val) {
                            issues.push(ValidationIssue {
                                field_id: field.id.clone(),
                                kind: ValidationKind::InvalidOption(val.clone()),
                                message: format!(
                                    "radio group '{}' has invalid selection '{}'",
                                    field.id, val
                                ),
                            });
                        }
                    }
                },
                FieldKind::Dropdown {
                    options,
                    selected,
                    editable,
                } => match selected {
                    None => {
                        if field.required {
                            issues.push(ValidationIssue {
                                field_id: field.id.clone(),
                                kind: ValidationKind::MissingRequired,
                                message: format!(
                                    "required dropdown '{}' has no selection",
                                    field.id
                                ),
                            });
                        }
                    }
                    Some(val) => {
                        if field.required && val.trim().is_empty() {
                            issues.push(ValidationIssue {
                                field_id: field.id.clone(),
                                kind: ValidationKind::MissingRequired,
                                message: format!(
                                    "required dropdown '{}' has an empty value",
                                    field.id
                                ),
                            });
                        } else if !*editable && !options.iter().any(|opt| opt == val) {
                            issues.push(ValidationIssue {
                                field_id: field.id.clone(),
                                kind: ValidationKind::InvalidOption(val.clone()),
                                message: format!(
                                    "dropdown '{}' has invalid option '{}'",
                                    field.id, val
                                ),
                            });
                        }
                    }
                },
                FieldKind::Signature { stamp } => {
                    if field.required && stamp.is_none() {
                        issues.push(ValidationIssue {
                            field_id: field.id.clone(),
                            kind: ValidationKind::MissingRequired,
                            message: format!("required signature field '{}' is unsigned", field.id),
                        });
                    }
                }
            }
        }
        ValidationReport { issues }
    }

    /// Exports all form fields as deterministic XFDF 1.0 XML with strict XML escaping.
    pub fn export_xfdf(&self) -> String {
        let mut out = String::new();
        out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        out.push_str("<xfdf xmlns=\"http://ns.adobe.com/xfdf/\" xml:space=\"preserve\">\n");
        out.push_str("  <f href=\"");
        out.push_str(&escape_xml(&self.document_href));
        out.push_str("\"/>\n");
        out.push_str("  <fields>\n");
        for field in self.fields.values() {
            out.push_str("    <field name=\"");
            out.push_str(&escape_xml(&field.id));
            out.push_str("\">\n");
            out.push_str("      <value>");
            out.push_str(&escape_xml(&field.export_value()));
            out.push_str("</value>\n");
            out.push_str("    </field>\n");
        }
        out.push_str("  </fields>\n");
        out.push_str("</xfdf>\n");
        out
    }

    /// Exports all form fields as deterministic JSON with strict string escaping.
    pub fn export_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\n");
        out.push_str("  \"document\": \"");
        out.push_str(&escape_json(&self.document_href));
        out.push_str("\",\n");
        out.push_str("  \"fields\": {\n");
        let total = self.fields.len();
        for (idx, field) in self.fields.values().enumerate() {
            out.push_str("    \"");
            out.push_str(&escape_json(&field.id));
            out.push_str("\": \"");
            out.push_str(&escape_json(&field.export_value()));
            out.push('"');
            if idx + 1 < total {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("  }\n");
        out.push_str("}\n");
        out
    }
}

/// Strictly escapes XML 1.0 text and attribute characters (`&`, `<`, `>`, `"`, `'`)
/// and strips disallowed XML 1.0 control characters (`< 0x20` except `\t`, `\n`, `\r`).
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(ch),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

/// Strictly escapes a string for JSON output.
pub fn escape_json(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_form() -> AcroForm {
        let mut form = AcroForm::new("contracts/nda_2026.pdf");

        form.add_field(
            FormField::text(
                "applicant.name",
                "Full Name",
                0,
                FieldRect::new(72.0, 100.0, 320.0, 120.0),
            )
            .with_tab_index(1)
            .with_required(true)
            .with_max_len(64),
        )
        .unwrap();

        form.add_field(
            FormField::checkbox(
                "applicant.agree",
                "Agree to Terms",
                0,
                FieldRect::new(72.0, 140.0, 88.0, 156.0),
            )
            .with_tab_index(2)
            .with_required(true),
        )
        .unwrap();

        form.add_field(
            FormField::radio_group(
                "billing.plan",
                "Billing Plan",
                0,
                FieldRect::new(72.0, 180.0, 300.0, 210.0),
                vec![
                    RadioOption::new(
                        "monthly",
                        "Monthly",
                        FieldRect::new(72.0, 180.0, 150.0, 200.0),
                    ),
                    RadioOption::new(
                        "annual",
                        "Annual",
                        FieldRect::new(160.0, 180.0, 240.0, 200.0),
                    ),
                ],
            )
            .with_tab_index(3)
            .with_required(true),
        )
        .unwrap();

        form.add_field(
            FormField::dropdown(
                "billing.country",
                "Country",
                0,
                FieldRect::new(72.0, 220.0, 240.0, 242.0),
                vec!["US".into(), "CA".into(), "DE".into(), "JP".into()],
                false,
            )
            .with_tab_index(4)
            .with_required(true),
        )
        .unwrap();

        form.add_field(
            FormField::text(
                "meta.document_id",
                "Document ID",
                0,
                FieldRect::new(400.0, 40.0, 540.0, 60.0),
            )
            .with_tab_index(0)
            .with_read_only(true),
        )
        .unwrap();

        form.add_field(
            FormField::signature(
                "applicant.signature",
                "Signature",
                1,
                FieldRect::new(72.0, 500.0, 320.0, 560.0),
            )
            .with_tab_index(1)
            .with_required(true),
        )
        .unwrap();

        form
    }

    #[test]
    fn text_checkbox_and_signature_editing() {
        let mut form = sample_form();

        form.set_text("applicant.name", "Ada Lovelace").unwrap();
        assert_eq!(form.field("applicant.name").unwrap().export_value(), "Ada Lovelace");

        // Exceeding max_len is rejected without mutating existing value.
        let err = form
            .set_text("applicant.name", "x".repeat(65))
            .unwrap_err();
        assert_eq!(
            err,
            FormError::MaxLengthExceeded {
                field_id: "applicant.name".into(),
                max_len: 64,
                actual_len: 65,
            }
        );
        assert_eq!(form.field("applicant.name").unwrap().export_value(), "Ada Lovelace");

        assert!(form.toggle_checkbox("applicant.agree").unwrap());
        assert_eq!(form.field("applicant.agree").unwrap().export_value(), "Yes");
        form.set_checkbox("applicant.agree", false).unwrap();
        assert_eq!(form.field("applicant.agree").unwrap().export_value(), "Off");

        form.sign_field(
            "applicant.signature",
            "Ada Lovelace",
            Some("Approved".into()),
            "2026-12-02T20:00:00Z",
            "deadbeef01234567",
        )
        .unwrap();
        assert!(form
            .field("applicant.signature")
            .unwrap()
            .export_value()
            .contains("Signed by Ada Lovelace"));

        // Empty signer is rejected.
        assert_eq!(
            form.sign_field(
                "applicant.signature",
                "   ",
                None,
                "2026-12-02T20:00:00Z",
                "abcd"
            ),
            Err(FormError::EmptySigner("applicant.signature".into()))
        );
    }

    #[test]
    fn radio_group_mutual_exclusion_and_option_validation() {
        let mut form = sample_form();

        form.select_radio("billing.plan", "monthly").unwrap();
        assert_eq!(form.field("billing.plan").unwrap().export_value(), "monthly");

        // Selecting "annual" replaces "monthly" — only one option active at a time.
        form.select_radio("billing.plan", "annual").unwrap();
        if let FieldKind::RadioGroup { selected, .. } = &form.field("billing.plan").unwrap().kind {
            assert_eq!(selected.as_deref(), Some("annual"));
        } else {
            panic!("expected RadioGroup");
        }

        // Unknown option is rejected and preserves previous selection.
        assert_eq!(
            form.select_radio("billing.plan", "lifetime"),
            Err(FormError::InvalidOption {
                field_id: "billing.plan".into(),
                attempted: "lifetime".into(),
            })
        );
        assert_eq!(form.field("billing.plan").unwrap().export_value(), "annual");

        form.clear_radio("billing.plan").unwrap();
        assert_eq!(form.field("billing.plan").unwrap().export_value(), "Off");
    }

    #[test]
    fn dropdown_option_validation_editable_vs_strict() {
        let mut form = sample_form();

        // Strict dropdown rejects invalid options.
        assert_eq!(
            form.select_dropdown("billing.country", "ZZ"),
            Err(FormError::InvalidOption {
                field_id: "billing.country".into(),
                attempted: "ZZ".into(),
            })
        );
        form.select_dropdown("billing.country", "JP").unwrap();
        assert_eq!(form.field("billing.country").unwrap().export_value(), "JP");

        // Editable dropdown allows custom entries.
        form.add_field(FormField::dropdown(
            "billing.role",
            "Role",
            0,
            FieldRect::new(72.0, 260.0, 240.0, 282.0),
            vec!["Engineer".into(), "Counsel".into()],
            true,
        ))
        .unwrap();
        form.select_dropdown("billing.role", "Principal Architect")
            .unwrap();
        assert_eq!(
            form.field("billing.role").unwrap().export_value(),
            "Principal Architect"
        );
    }

    #[test]
    fn required_and_read_only_validation() {
        let mut form = sample_form();

        // Read-only field blocks edits and focus.
        assert_eq!(
            form.set_text("meta.document_id", "hacked"),
            Err(FormError::ReadOnly("meta.document_id".into()))
        );
        assert_eq!(
            form.focus_field("meta.document_id"),
            Err(FormError::ReadOnly("meta.document_id".into()))
        );

        // Initially all 5 required fields fail validation.
        let report = form.validate_all();
        assert!(!report.is_valid());
        assert_eq!(report.issues.len(), 5);
        assert!(report
            .issues
            .iter()
            .all(|i| i.kind == ValidationKind::MissingRequired));

        // Fill all required fields -> report becomes valid.
        form.set_text("applicant.name", "Grace Hopper").unwrap();
        form.set_checkbox("applicant.agree", true).unwrap();
        form.select_radio("billing.plan", "annual").unwrap();
        form.select_dropdown("billing.country", "US").unwrap();
        form.sign_field(
            "applicant.signature",
            "Grace Hopper",
            None,
            "2026-12-02T20:10:00Z",
            "0123456789abcdef",
        )
        .unwrap();

        let report = form.validate_all();
        assert!(report.is_valid(), "unexpected issues: {:?}", report.issues);
    }

    #[test]
    fn tab_order_cycling_skips_read_only_and_wraps() {
        let mut form = sample_form();

        // Focusable tab order skips read-only `meta.document_id` and sorts by (page, tab_index).
        assert_eq!(
            form.focusable_tab_order(),
            vec![
                "applicant.name",
                "applicant.agree",
                "billing.plan",
                "billing.country",
                "applicant.signature",
            ]
        );

        // Forward cycling wraps from last back to first.
        assert_eq!(form.next_field(), Some("applicant.name"));
        assert_eq!(form.next_field(), Some("applicant.agree"));
        assert_eq!(form.next_field(), Some("billing.plan"));
        assert_eq!(form.next_field(), Some("billing.country"));
        assert_eq!(form.next_field(), Some("applicant.signature"));
        assert_eq!(form.next_field(), Some("applicant.name"));

        // Backward cycling wraps from first back to last.
        assert_eq!(form.prev_field(), Some("applicant.signature"));
        assert_eq!(form.prev_field(), Some("billing.country"));

        // Hit testing matches both regular rects and radio option rects.
        assert_eq!(
            form.hit_test(0, 170.0, 190.0).map(|f| f.id.as_str()),
            Some("billing.plan")
        );
        assert!(form.hit_test(0, 5.0, 5.0).is_none());
    }

    #[test]
    fn xfdf_and_json_export_strict_escaping_and_determinism() {
        let mut form = AcroForm::new("docs/Q&A <2026> \"final\" 'v1'.pdf");
        form.add_field(FormField::text(
            "notes<1>&\"a\"'b'",
            "Notes",
            0,
            FieldRect::new(10.0, 10.0, 200.0, 30.0),
        ))
        .unwrap();
        form.add_field(FormField::checkbox(
            "a.accept",
            "Accept",
            0,
            FieldRect::new(10.0, 40.0, 24.0, 54.0),
        ))
        .unwrap();

        form.set_text(
            "notes<1>&\"a\"'b'",
            "5 < 10 & 20 > 15 \"quoted\" 'single'\x00\x07\nline2",
        )
        .unwrap();
        form.set_checkbox("a.accept", true).unwrap();

        let xfdf1 = form.export_xfdf();
        let xfdf2 = form.export_xfdf();
        assert_eq!(xfdf1, xfdf2, "XFDF export must be strictly deterministic");

        // Verify XML escaping on href, field name, and value (and NUL/BEL stripped).
        assert!(xfdf1.contains(
            "<f href=\"docs/Q&amp;A &lt;2026&gt; &quot;final&quot; &apos;v1&apos;.pdf\"/>"
        ));
        assert!(xfdf1.contains("<field name=\"notes&lt;1&gt;&amp;&quot;a&quot;&apos;b&apos;\">"));
        assert!(xfdf1.contains(
            "<value>5 &lt; 10 &amp; 20 &gt; 15 &quot;quoted&quot; &apos;single&apos;\nline2</value>"
        ));
        assert!(!xfdf1.contains('\x00'));
        assert!(!xfdf1.contains('\x07'));

        // BTreeMap guarantees `a.accept` precedes `notes...`.
        let pos_a = xfdf1.find("name=\"a.accept\"").unwrap();
        let pos_notes = xfdf1.find("name=\"notes&lt;1&gt;").unwrap();
        assert!(pos_a < pos_notes);

        let json = form.export_json();
        assert!(json.contains("\\\"quoted\\\""));
        assert!(json.contains("\\u0000"));
        assert!(json.contains("\\nline2"));
    }
}
