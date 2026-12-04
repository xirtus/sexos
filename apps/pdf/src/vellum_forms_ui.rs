// SPDX-License-Identifier: GPL-3.0-only
//! Vellum PDF Live AcroForm Editor & Cryptographic Redaction Tool UI.
//!
//! Provides a headless, deterministic UI controller (`VellumUiController`) that drives:
//! - Interactive AcroForm filling (`pdf_forms::AcroForm`): click-to-focus, `Tab` / `Shift+Tab`
//!   focus traversal, live edits across Text, Checkbox, RadioGroup, Dropdown, and Signature
//!   fields, a live validation banner highlighting missing required fields, and one-click
//!   deterministic XFDF / JSON export.
//! - True cryptographic PDF redaction (`pdf_redact`): interactive click-and-drag redaction
//!   rectangle staging (`RedactionDraftState`), explicit two-step irreversible-apply confirmation
//!   (`RequestApplyRedactions` -> `ConfirmApplyRedactions`), automatic `verify_zero_residue()`
//!   enforcement before committing, and a `RedactionCertificate` inspector panel showing pre/post
//!   SHA-256 hashes and live tamper-evident integrity verification.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::pdf_forms::{
    AcroForm, FieldKind, FieldRect, FormError, FormField, ValidationIssue, ValidationKind,
};
use crate::pdf_redact::{
    redact_page, sha256_hex, verify_zero_residue, PdfPageTextLayer, PdfRect, RedactionCertificate,
    RedactionRect, ResidueLeak,
};

/// Active tool mode in the Vellum interactive forms & redaction UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VellumToolMode {
    /// Interactive AcroForm filling, tab traversal, validation, and export.
    FormEditor,
    /// Interactive click-and-drag redaction staging and irreversible apply.
    Redaction,
    /// Tamper-evident `RedactionCertificate` audit inspector panel.
    CertificateInspector,
}

/// Export format for one-click AcroForm serialization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Xfdf,
    Json,
}

/// Result of a one-click AcroForm XFDF or JSON export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormExportArtifact {
    pub format: ExportFormat,
    pub content: String,
    pub valid_at_export: bool,
    pub issue_count: usize,
}

/// Live validation banner projected into the Vellum UI snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationBanner {
    pub is_valid: bool,
    pub missing_required_fields: Vec<String>,
    pub issues: Vec<ValidationIssue>,
    pub summary: String,
}

/// UI-ready view of a single AcroForm field.
#[derive(Clone, Debug, PartialEq)]
pub struct FormFieldView {
    pub id: String,
    pub label: String,
    pub page: u32,
    pub rect: FieldRect,
    pub required: bool,
    pub read_only: bool,
    pub focused: bool,
    pub has_validation_error: bool,
    pub validation_message: Option<String>,
    pub export_value: String,
    pub kind_label: &'static str,
}

/// A single staged redaction rectangle awaiting explicit two-step confirmation.
#[derive(Clone, Debug, PartialEq)]
pub struct RedactionDraftRect {
    pub draft_id: u64,
    pub page: u32,
    pub rect: PdfRect,
    pub reason: Option<String>,
}

/// Live pointer drag gesture preview while drawing a redaction rectangle.
#[derive(Clone, Debug, PartialEq)]
pub struct RedactionDragPreview {
    pub page: u32,
    pub start_x: f32,
    pub start_y: f32,
    pub current_x: f32,
    pub current_y: f32,
    pub reason: Option<String>,
}

impl RedactionDragPreview {
    /// Normalized bounding rectangle of the in-progress drag gesture.
    pub fn preview_rect(&self) -> PdfRect {
        PdfRect::new(self.start_x, self.start_y, self.current_x, self.current_y)
    }
}

/// Explicit confirmation challenge issued by `RequestApplyRedactions` and required by
/// `ConfirmApplyRedactions` before irreversible cryptographic redaction runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedactionConfirmationRequest {
    pub confirmation_token: String,
    pub staged_count: usize,
    pub affected_pages: Vec<u32>,
    pub warning_message: String,
}

/// Complete redaction staging state exposed in snapshots and managed by `VellumUiController`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RedactionDraftState {
    pub active_drag: Option<RedactionDragPreview>,
    pub staged: Vec<RedactionDraftRect>,
    pub metadata_keys_to_scrub: Vec<String>,
    pub forbidden_verification_terms: Vec<String>,
    pub pending_confirmation: Option<RedactionConfirmationRequest>,
    next_draft_id: u64,
}

impl RedactionDraftState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.staged.is_empty()
    }

    pub fn len(&self) -> usize {
        self.staged.len()
    }

    fn alloc_draft_id(&mut self) -> u64 {
        self.next_draft_id += 1;
        self.next_draft_id
    }

    fn invalidate_confirmation(&mut self) {
        self.pending_confirmation = None;
    }

    fn compute_confirmation_token(&self) -> String {
        let mut payload = String::from("VELLUM-CONFIRM-V1");
        for draft in &self.staged {
            payload.push_str(&format!(
                "|id={}:p={}:{:08x}:{:08x}:{:08x}:{:08x}:r={}",
                draft.draft_id,
                draft.page,
                draft.rect.x0.to_bits(),
                draft.rect.y0.to_bits(),
                draft.rect.x1.to_bits(),
                draft.rect.y1.to_bits(),
                draft.reason.as_deref().unwrap_or("")
            ));
        }
        for key in &self.metadata_keys_to_scrub {
            payload.push_str("|scrub=");
            payload.push_str(key);
        }
        for term in &self.forbidden_verification_terms {
            payload.push_str("|forbid=");
            payload.push_str(term);
        }
        let digest = sha256_hex(payload.as_bytes());
        format!("REDACT-{}", &digest[..16])
    }
}

/// One audit record in the `RedactionCertificate` inspector panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertificateInspectorEntry {
    pub certificate: RedactionCertificate,
    pub integrity_valid: bool,
    pub zero_residue_verified: bool,
    pub removed_fragment_count: usize,
}

/// Inspector panel state showing applied `RedactionCertificate`s, pre/post SHA-256 hashes,
/// and live cryptographic integrity verification status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CertificateInspectorPanel {
    pub entries: Vec<CertificateInspectorEntry>,
    pub selected_index: Option<usize>,
    pub all_certificates_valid: bool,
}

impl CertificateInspectorPanel {
    pub fn selected(&self) -> Option<&CertificateInspectorEntry> {
        self.selected_index.and_then(|idx| self.entries.get(idx))
    }
}

/// Errors produced by `VellumUiController::dispatch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VellumUiError {
    Form(FormError),
    NoActiveDrag,
    EmptyRedactionRect,
    DraftNotFound(u64),
    NoRedactionsStaged,
    ConfirmationRequired,
    ConfirmationTokenMismatch { expected: String, provided: String },
    PageNotFound(u32),
    ZeroResidueViolation { page: u32, leaks: Vec<ResidueLeak> },
    CertificateIntegrityFailed { page: u32 },
    CertificateNotFound(usize),
}

impl From<FormError> for VellumUiError {
    fn from(err: FormError) -> Self {
        Self::Form(err)
    }
}

impl fmt::Display for VellumUiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Form(err) => write!(f, "{err}"),
            Self::NoActiveDrag => write!(f, "no active redaction drag gesture"),
            Self::EmptyRedactionRect => write!(f, "redaction rectangle must have positive area"),
            Self::DraftNotFound(id) => write!(f, "redaction draft #{id} not found"),
            Self::NoRedactionsStaged => write!(f, "no redaction rectangles staged"),
            Self::ConfirmationRequired => write!(
                f,
                "irreversible redaction refused: call RequestApplyRedactions first"
            ),
            Self::ConfirmationTokenMismatch { expected, provided } => write!(
                f,
                "confirmation token mismatch (expected '{expected}', got '{provided}')"
            ),
            Self::PageNotFound(page) => write!(f, "page {page} text layer not loaded"),
            Self::ZeroResidueViolation { page, leaks } => write!(
                f,
                "zero-residue verification failed on page {page} with {} leak(s)",
                leaks.len()
            ),
            Self::CertificateIntegrityFailed { page } => {
                write!(f, "redaction certificate integrity failed on page {page}")
            }
            Self::CertificateNotFound(idx) => write!(f, "certificate index {idx} out of range"),
        }
    }
}

/// User actions dispatched into `VellumUiController`.
#[derive(Clone, Debug, PartialEq)]
pub enum VellumAction {
    SetMode(VellumToolMode),
    SetActivePage(u32),
    /// Click-to-focus a form field at `(page, x, y)`, or clear focus if empty space is clicked.
    ClickPoint {
        page: u32,
        x: f32,
        y: f32,
    },
    FocusField(String),
    ClearFocus,
    /// `Tab` forward focus traversal across interactive form fields.
    TabNext,
    /// `Shift+Tab` backward focus traversal across interactive form fields.
    TabPrev,
    SetText {
        field_id: String,
        value: String,
    },
    SetCheckbox {
        field_id: String,
        checked: bool,
    },
    ToggleCheckbox {
        field_id: String,
    },
    SelectRadio {
        field_id: String,
        option_value: String,
    },
    ClearRadio {
        field_id: String,
    },
    SelectDropdown {
        field_id: String,
        value: String,
    },
    SignField {
        field_id: String,
        signed_by: String,
        reason: Option<String>,
        timestamp_utc: String,
        digest_hex: String,
    },
    ClearSignature {
        field_id: String,
    },
    ExportXfdf,
    ExportJson,
    /// Starts an interactive click-and-drag redaction rectangle gesture.
    BeginDragRedaction {
        page: u32,
        start_x: f32,
        start_y: f32,
        reason: Option<String>,
    },
    /// Updates the live drag preview endpoint.
    UpdateDragRedaction {
        current_x: f32,
        current_y: f32,
    },
    /// Commits the current drag preview into `RedactionDraftState::staged`.
    CommitDragRedaction,
    CancelDragRedaction,
    /// Directly stages a redaction rectangle.
    AddDraftRect {
        page: u32,
        rect: PdfRect,
        reason: Option<String>,
    },
    /// Removes a previously staged redaction rectangle by draft ID.
    RemoveDraftRect {
        draft_id: u64,
    },
    /// Clears all staged redaction rectangles and any active drag/confirmation state.
    ClearDrafts,
    AddScrubMetadataKey(String),
    AddVerificationTerm(String),
    /// Step 1 of two-step irreversible redaction: generates a confirmation challenge.
    RequestApplyRedactions,
    CancelApplyRedactions,
    /// Step 2 of two-step irreversible redaction: executes `redact_page`, enforces
    /// `verify_zero_residue`, verifies certificate integrity, and commits atomically.
    ConfirmApplyRedactions {
        confirmation_token: String,
        timestamp_utc: String,
    },
    SelectCertificate(usize),
}

/// Structured outcome returned by `VellumUiController::dispatch`.
#[derive(Clone, Debug, PartialEq)]
pub enum VellumActionOutcome {
    Updated,
    Focused(Option<String>),
    Exported(FormExportArtifact),
    DraftStaged(u64),
    ConfirmationRequested(RedactionConfirmationRequest),
    RedactionsApplied {
        certificates: Vec<RedactionCertificate>,
    },
}

/// Complete immutable snapshot of the Vellum Forms & Redaction UI for rendering/testing.
#[derive(Clone, Debug, PartialEq)]
pub struct VellumUiSnapshot {
    pub mode: VellumToolMode,
    pub active_page: u32,
    pub focused_field: Option<String>,
    pub fields: Vec<FormFieldView>,
    pub validation_banner: ValidationBanner,
    pub last_export: Option<FormExportArtifact>,
    pub redaction_drafts: RedactionDraftState,
    pub certificate_inspector: CertificateInspectorPanel,
    pub status_message: String,
}

/// Stateful controller driving Vellum's Live AcroForm Editor and Cryptographic Redaction UI.
#[derive(Clone, Debug)]
pub struct VellumUiController {
    form: AcroForm,
    pages: BTreeMap<u32, PdfPageTextLayer>,
    mode: VellumToolMode,
    active_page: u32,
    drafts: RedactionDraftState,
    certificates: Vec<CertificateInspectorEntry>,
    selected_certificate: Option<usize>,
    last_export: Option<FormExportArtifact>,
    status_message: String,
}

impl VellumUiController {
    /// Creates a new Vellum UI controller over an `AcroForm` and per-page text layers.
    pub fn new(form: AcroForm, pages: Vec<PdfPageTextLayer>) -> Self {
        let mut page_map = BTreeMap::new();
        for layer in pages {
            page_map.insert(layer.page, layer);
        }
        Self {
            form,
            pages: page_map,
            mode: VellumToolMode::FormEditor,
            active_page: 0,
            drafts: RedactionDraftState::new(),
            certificates: Vec::new(),
            selected_certificate: None,
            last_export: None,
            status_message: "Ready".to_string(),
        }
    }

    pub fn form(&self) -> &AcroForm {
        &self.form
    }

    pub fn page_layer(&self, page: u32) -> Option<&PdfPageTextLayer> {
        self.pages.get(&page)
    }

    pub fn add_page_layer(&mut self, layer: PdfPageTextLayer) {
        self.pages.insert(layer.page, layer);
    }

    pub fn redaction_drafts(&self) -> &RedactionDraftState {
        &self.drafts
    }

    pub fn certificates(&self) -> &[CertificateInspectorEntry] {
        &self.certificates
    }

    pub fn certificates_mut(&mut self) -> &mut [CertificateInspectorEntry] {
        &mut self.certificates
    }

    /// Dispatches a UI action and updates controller state deterministically.
    pub fn dispatch(&mut self, action: VellumAction) -> Result<VellumActionOutcome, VellumUiError> {
        match action {
            VellumAction::SetMode(mode) => {
                self.mode = mode;
                self.status_message = match mode {
                    VellumToolMode::FormEditor => "Mode: Form Editor".to_string(),
                    VellumToolMode::Redaction => "Mode: Cryptographic Redaction".to_string(),
                    VellumToolMode::CertificateInspector => {
                        "Mode: Redaction Certificate Inspector".to_string()
                    }
                };
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::SetActivePage(page) => {
                self.active_page = page;
                self.status_message = format!("Active page set to {page}");
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::ClickPoint { page, x, y } => {
                self.active_page = page;
                let hit_id = self.form.hit_test(page, x, y).map(|f| f.id.clone());
                match hit_id {
                    Some(id) => {
                        self.form.focus_field(&id)?;
                        self.status_message = format!("Focused field '{id}'");
                        Ok(VellumActionOutcome::Focused(Some(id)))
                    }
                    None => {
                        self.form.clear_focus();
                        self.status_message = "Cleared form focus".to_string();
                        Ok(VellumActionOutcome::Focused(None))
                    }
                }
            }
            VellumAction::FocusField(id) => {
                self.form.focus_field(&id)?;
                if let Some(field) = self.form.field(&id) {
                    self.active_page = field.page;
                }
                self.status_message = format!("Focused field '{id}'");
                Ok(VellumActionOutcome::Focused(Some(id)))
            }
            VellumAction::ClearFocus => {
                self.form.clear_focus();
                self.status_message = "Cleared form focus".to_string();
                Ok(VellumActionOutcome::Focused(None))
            }
            VellumAction::TabNext => {
                let focused = self.form.next_field().map(str::to_string);
                if let Some(ref id) = focused {
                    if let Some(field) = self.form.field(id) {
                        self.active_page = field.page;
                    }
                    self.status_message = format!("Tab -> '{id}'");
                } else {
                    self.status_message = "No focusable form fields".to_string();
                }
                Ok(VellumActionOutcome::Focused(focused))
            }
            VellumAction::TabPrev => {
                let focused = self.form.prev_field().map(str::to_string);
                if let Some(ref id) = focused {
                    if let Some(field) = self.form.field(id) {
                        self.active_page = field.page;
                    }
                    self.status_message = format!("Shift+Tab -> '{id}'");
                } else {
                    self.status_message = "No focusable form fields".to_string();
                }
                Ok(VellumActionOutcome::Focused(focused))
            }
            VellumAction::SetText { field_id, value } => {
                self.form.set_text(&field_id, value)?;
                self.status_message = format!("Updated text field '{field_id}'");
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::SetCheckbox { field_id, checked } => {
                self.form.set_checkbox(&field_id, checked)?;
                self.status_message = format!("Set checkbox '{field_id}' = {checked}");
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::ToggleCheckbox { field_id } => {
                let checked = self.form.toggle_checkbox(&field_id)?;
                self.status_message = format!("Toggled checkbox '{field_id}' = {checked}");
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::SelectRadio {
                field_id,
                option_value,
            } => {
                self.form.select_radio(&field_id, &option_value)?;
                self.status_message = format!("Selected '{option_value}' in '{field_id}'");
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::ClearRadio { field_id } => {
                self.form.clear_radio(&field_id)?;
                self.status_message = format!("Cleared radio group '{field_id}'");
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::SelectDropdown { field_id, value } => {
                self.form.select_dropdown(&field_id, &value)?;
                self.status_message = format!("Selected '{value}' in '{field_id}'");
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::SignField {
                field_id,
                signed_by,
                reason,
                timestamp_utc,
                digest_hex,
            } => {
                self.form
                    .sign_field(&field_id, signed_by, reason, timestamp_utc, digest_hex)?;
                self.status_message = format!("Signed field '{field_id}'");
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::ClearSignature { field_id } => {
                self.form.clear_signature(&field_id)?;
                self.status_message = format!("Cleared signature '{field_id}'");
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::ExportXfdf => {
                let report = self.form.validate_all();
                let artifact = FormExportArtifact {
                    format: ExportFormat::Xfdf,
                    content: self.form.export_xfdf(),
                    valid_at_export: report.is_valid(),
                    issue_count: report.issues.len(),
                };
                self.last_export = Some(artifact.clone());
                self.status_message = format!(
                    "Exported XFDF ({} bytes, {} validation issue(s))",
                    artifact.content.len(),
                    artifact.issue_count
                );
                Ok(VellumActionOutcome::Exported(artifact))
            }
            VellumAction::ExportJson => {
                let report = self.form.validate_all();
                let artifact = FormExportArtifact {
                    format: ExportFormat::Json,
                    content: self.form.export_json(),
                    valid_at_export: report.is_valid(),
                    issue_count: report.issues.len(),
                };
                self.last_export = Some(artifact.clone());
                self.status_message = format!(
                    "Exported JSON ({} bytes, {} validation issue(s))",
                    artifact.content.len(),
                    artifact.issue_count
                );
                Ok(VellumActionOutcome::Exported(artifact))
            }
            VellumAction::BeginDragRedaction {
                page,
                start_x,
                start_y,
                reason,
            } => {
                self.mode = VellumToolMode::Redaction;
                self.active_page = page;
                self.drafts.active_drag = Some(RedactionDragPreview {
                    page,
                    start_x,
                    start_y,
                    current_x: start_x,
                    current_y: start_y,
                    reason,
                });
                self.status_message = format!("Dragging redaction rect on page {page}");
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::UpdateDragRedaction {
                current_x,
                current_y,
            } => {
                let drag = self
                    .drafts
                    .active_drag
                    .as_mut()
                    .ok_or(VellumUiError::NoActiveDrag)?;
                drag.current_x = current_x;
                drag.current_y = current_y;
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::CommitDragRedaction => {
                let drag = self
                    .drafts
                    .active_drag
                    .take()
                    .ok_or(VellumUiError::NoActiveDrag)?;
                let rect = drag.preview_rect();
                if rect.width() <= 0.0 || rect.height() <= 0.0 {
                    return Err(VellumUiError::EmptyRedactionRect);
                }
                let draft_id = self.drafts.alloc_draft_id();
                self.drafts.staged.push(RedactionDraftRect {
                    draft_id,
                    page: drag.page,
                    rect,
                    reason: drag.reason,
                });
                self.drafts.invalidate_confirmation();
                self.status_message =
                    format!("Staged redaction draft #{draft_id} on page {}", drag.page);
                Ok(VellumActionOutcome::DraftStaged(draft_id))
            }
            VellumAction::CancelDragRedaction => {
                self.drafts.active_drag = None;
                self.status_message = "Cancelled redaction drag".to_string();
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::AddDraftRect { page, rect, reason } => {
                if rect.width() <= 0.0 || rect.height() <= 0.0 {
                    return Err(VellumUiError::EmptyRedactionRect);
                }
                let draft_id = self.drafts.alloc_draft_id();
                self.drafts.staged.push(RedactionDraftRect {
                    draft_id,
                    page,
                    rect,
                    reason,
                });
                self.drafts.invalidate_confirmation();
                self.status_message = format!("Staged redaction draft #{draft_id} on page {page}");
                Ok(VellumActionOutcome::DraftStaged(draft_id))
            }
            VellumAction::RemoveDraftRect { draft_id } => {
                let before = self.drafts.staged.len();
                self.drafts.staged.retain(|d| d.draft_id != draft_id);
                if self.drafts.staged.len() == before {
                    return Err(VellumUiError::DraftNotFound(draft_id));
                }
                self.drafts.invalidate_confirmation();
                self.status_message = format!("Removed redaction draft #{draft_id}");
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::ClearDrafts => {
                self.drafts.active_drag = None;
                self.drafts.staged.clear();
                self.drafts.invalidate_confirmation();
                self.status_message = "Cleared all staged redaction drafts".to_string();
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::AddScrubMetadataKey(key) => {
                if !key.is_empty() && !self.drafts.metadata_keys_to_scrub.contains(&key) {
                    self.drafts.metadata_keys_to_scrub.push(key);
                    self.drafts.invalidate_confirmation();
                }
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::AddVerificationTerm(term) => {
                if !term.is_empty() && !self.drafts.forbidden_verification_terms.contains(&term) {
                    self.drafts.forbidden_verification_terms.push(term);
                    self.drafts.invalidate_confirmation();
                }
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::RequestApplyRedactions => {
                if self.drafts.staged.is_empty() {
                    return Err(VellumUiError::NoRedactionsStaged);
                }
                let affected_pages: Vec<u32> = self
                    .drafts
                    .staged
                    .iter()
                    .map(|d| d.page)
                    .collect::<BTreeSet<u32>>()
                    .into_iter()
                    .collect();
                let token = self.drafts.compute_confirmation_token();
                let request = RedactionConfirmationRequest {
                    confirmation_token: token,
                    staged_count: self.drafts.staged.len(),
                    affected_pages: affected_pages.clone(),
                    warning_message: format!(
                        "IRREVERSIBLE ACTION: Permanently redact {} region(s) across {} page(s)? Deleted text and glyphs cannot be recovered.",
                        self.drafts.staged.len(),
                        affected_pages.len()
                    ),
                };
                self.drafts.pending_confirmation = Some(request.clone());
                self.status_message = "Awaiting explicit confirmation to apply redactions".to_string();
                Ok(VellumActionOutcome::ConfirmationRequested(request))
            }
            VellumAction::CancelApplyRedactions => {
                self.drafts.invalidate_confirmation();
                self.status_message = "Cancelled redaction confirmation".to_string();
                Ok(VellumActionOutcome::Updated)
            }
            VellumAction::ConfirmApplyRedactions {
                confirmation_token,
                timestamp_utc,
            } => self.execute_confirmed_redactions(&confirmation_token, &timestamp_utc),
            VellumAction::SelectCertificate(idx) => {
                if idx >= self.certificates.len() {
                    return Err(VellumUiError::CertificateNotFound(idx));
                }
                self.selected_certificate = Some(idx);
                self.mode = VellumToolMode::CertificateInspector;
                self.status_message = format!("Inspecting redaction certificate #{idx}");
                Ok(VellumActionOutcome::Updated)
            }
        }
    }

    fn execute_confirmed_redactions(
        &mut self,
        confirmation_token: &str,
        timestamp_utc: &str,
    ) -> Result<VellumActionOutcome, VellumUiError> {
        let pending = self
            .drafts
            .pending_confirmation
            .as_ref()
            .ok_or(VellumUiError::ConfirmationRequired)?;
        if pending.confirmation_token != confirmation_token {
            return Err(VellumUiError::ConfirmationTokenMismatch {
                expected: pending.confirmation_token.clone(),
                provided: confirmation_token.to_string(),
            });
        }
        if self.drafts.staged.is_empty() {
            return Err(VellumUiError::NoRedactionsStaged);
        }

        // Group staged redactions by page in deterministic page order.
        let mut by_page: BTreeMap<u32, Vec<RedactionRect>> = BTreeMap::new();
        for draft in &self.drafts.staged {
            by_page
                .entry(draft.page)
                .or_default()
                .push(RedactionRect::new(
                    draft.page,
                    draft.rect,
                    draft.reason.clone(),
                ));
        }

        // Verify all target pages exist before running or mutating anything.
        for &page in by_page.keys() {
            if !self.pages.contains_key(&page) {
                return Err(VellumUiError::PageNotFound(page));
            }
        }

        let scrub_refs: Vec<&str> = self
            .drafts
            .metadata_keys_to_scrub
            .iter()
            .map(String::as_str)
            .collect();
        let forbidden_refs: Vec<&str> = self
            .drafts
            .forbidden_verification_terms
            .iter()
            .map(String::as_str)
            .collect();

        // Execute redaction + zero-residue proof + certificate integrity check atomically
        // into staging buffers before mutating `self.pages`.
        let mut updated_layers: Vec<(u32, PdfPageTextLayer)> = Vec::with_capacity(by_page.len());
        let mut new_entries: Vec<CertificateInspectorEntry> = Vec::with_capacity(by_page.len());
        let mut issued_certs: Vec<RedactionCertificate> = Vec::with_capacity(by_page.len());

        for (page, page_redactions) in by_page {
            let layer = &self.pages[&page];
            let report = redact_page(layer, &page_redactions, &scrub_refs, timestamp_utc);

            // Automatic zero-residue enforcement.
            verify_zero_residue(&report.redacted_layer, &forbidden_refs, &page_redactions)
                .map_err(|leaks| VellumUiError::ZeroResidueViolation { page, leaks })?;

            // Cryptographic certificate integrity check.
            if !report.certificate.verify_integrity() {
                return Err(VellumUiError::CertificateIntegrityFailed { page });
            }

            updated_layers.push((page, report.redacted_layer));
            issued_certs.push(report.certificate.clone());
            new_entries.push(CertificateInspectorEntry {
                certificate: report.certificate,
                integrity_valid: true,
                zero_residue_verified: true,
                removed_fragment_count: report.removed_fragments.len(),
            });
        }

        // All pages verified with zero residue and valid certificates -> commit atomically.
        for (page, layer) in updated_layers {
            self.pages.insert(page, layer);
        }
        self.certificates.extend(new_entries);
        self.selected_certificate = self.certificates.len().checked_sub(1);
        self.drafts.active_drag = None;
        self.drafts.staged.clear();
        self.drafts.invalidate_confirmation();
        self.mode = VellumToolMode::CertificateInspector;
        self.status_message = format!(
            "Applied irreversible redactions across {} page(s); zero-residue verified",
            issued_certs.len()
        );

        Ok(VellumActionOutcome::RedactionsApplied {
            certificates: issued_certs,
        })
    }

    /// Produces a complete, deterministic UI snapshot including live validation banner
    /// and live-verified `RedactionCertificate` inspector status.
    pub fn snapshot(&self) -> VellumUiSnapshot {
        let validation = self.form.validate_all();
        let mut issue_by_field: BTreeMap<&str, &ValidationIssue> = BTreeMap::new();
        let mut missing_required_fields = Vec::new();
        for issue in &validation.issues {
            issue_by_field.entry(issue.field_id.as_str()).or_insert(issue);
            if issue.kind == ValidationKind::MissingRequired {
                missing_required_fields.push(issue.field_id.clone());
            }
        }

        let summary = if validation.is_valid() {
            "All form fields valid".to_string()
        } else if !missing_required_fields.is_empty() {
            format!(
                "{} required field(s) missing: {}",
                missing_required_fields.len(),
                missing_required_fields.join(", ")
            )
        } else {
            format!("{} validation issue(s) found", validation.issues.len())
        };

        let validation_banner = ValidationBanner {
            is_valid: validation.is_valid(),
            missing_required_fields,
            issues: validation.issues.clone(),
            summary,
        };

        let focused = self.form.focused_field();
        let fields = self
            .form
            .tab_order_all()
            .into_iter()
            .filter_map(|id| self.form.field(id))
            .map(|field| {
                let issue = issue_by_field.get(field.id.as_str()).copied();
                FormFieldView {
                    id: field.id.clone(),
                    label: field.label.clone(),
                    page: field.page,
                    rect: field.rect,
                    required: field.required,
                    read_only: field.read_only,
                    focused: focused == Some(field.id.as_str()),
                    has_validation_error: issue.is_some(),
                    validation_message: issue.map(|i| i.message.clone()),
                    export_value: field.export_value(),
                    kind_label: field_kind_label(field),
                }
            })
            .collect();

        // Re-verify every certificate's cryptographic seal live when building the inspector panel.
        let mut all_valid = true;
        let entries: Vec<CertificateInspectorEntry> = self
            .certificates
            .iter()
            .map(|entry| {
                let live_ok = entry.certificate.verify_integrity();
                if !live_ok {
                    all_valid = false;
                }
                CertificateInspectorEntry {
                    certificate: entry.certificate.clone(),
                    integrity_valid: live_ok,
                    zero_residue_verified: entry.zero_residue_verified,
                    removed_fragment_count: entry.removed_fragment_count,
                }
            })
            .collect();

        let certificate_inspector = CertificateInspectorPanel {
            entries,
            selected_index: self.selected_certificate,
            all_certificates_valid: all_valid,
        };

        VellumUiSnapshot {
            mode: self.mode,
            active_page: self.active_page,
            focused_field: focused.map(str::to_string),
            fields,
            validation_banner,
            last_export: self.last_export.clone(),
            redaction_drafts: self.drafts.clone(),
            certificate_inspector,
            status_message: self.status_message.clone(),
        }
    }
}

fn field_kind_label(field: &FormField) -> &'static str {
    match &field.kind {
        FieldKind::Text { .. } => "Text",
        FieldKind::Checkbox { .. } => "Checkbox",
        FieldKind::RadioGroup { .. } => "RadioGroup",
        FieldKind::Dropdown { .. } => "Dropdown",
        FieldKind::Signature { .. } => "Signature",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf_forms::RadioOption;
    use crate::pdf_redact::TextSpan;

    fn sample_form() -> AcroForm {
        let mut form = AcroForm::new("contracts/vellum_nda_2026.pdf");

        form.add_field(
            FormField::text(
                "meta.case_no",
                "Case Number",
                0,
                FieldRect::new(400.0, 20.0, 540.0, 40.0),
            )
            .with_tab_index(0)
            .with_read_only(true),
        )
        .unwrap();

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
                "Agree to NDA",
                0,
                FieldRect::new(72.0, 140.0, 88.0, 156.0),
            )
            .with_tab_index(2)
            .with_required(true),
        )
        .unwrap();

        form.add_field(
            FormField::radio_group(
                "billing.tier",
                "Tier",
                0,
                FieldRect::new(72.0, 180.0, 280.0, 205.0),
                vec![
                    RadioOption::new(
                        "standard",
                        "Standard",
                        FieldRect::new(72.0, 180.0, 150.0, 200.0),
                    ),
                    RadioOption::new(
                        "enterprise",
                        "Enterprise",
                        FieldRect::new(170.0, 180.0, 260.0, 200.0),
                    ),
                ],
            )
            .with_tab_index(3)
            .with_required(true),
        )
        .unwrap();

        form.add_field(
            FormField::dropdown(
                "billing.region",
                "Region",
                0,
                FieldRect::new(72.0, 220.0, 220.0, 242.0),
                vec!["US".into(), "EU".into(), "APAC".into()],
                false,
            )
            .with_tab_index(4)
            .with_required(true),
        )
        .unwrap();

        form.add_field(
            FormField::signature(
                "applicant.signature",
                "Authorized Signature",
                1,
                FieldRect::new(72.0, 500.0, 320.0, 560.0),
            )
            .with_tab_index(1)
            .with_required(true),
        )
        .unwrap();

        form
    }

    fn sample_page0() -> PdfPageTextLayer {
        let mut page = PdfPageTextLayer::new(0);
        page.add_span(TextSpan::new(
            "TOP SECRET",
            PdfRect::new(50.0, 20.0, 150.0, 34.0),
        ));
        // 27 chars across x=0..270 -> 10pt per char:
        // "SSN: " = 0..50, "123-45-6789" = 50..160, " (verified)" = 160..270
        page.add_span(TextSpan::new(
            "SSN: 123-45-6789 (verified)",
            PdfRect::new(0.0, 60.0, 270.0, 74.0),
        ));
        page.add_span(TextSpan::new(
            "Public summary line.",
            PdfRect::new(0.0, 100.0, 200.0, 114.0),
        ));
        page.set_metadata("Subject", "Filing for SSN 123-45-6789");
        page.set_metadata("Author", "Confidential Legal Team");
        page.set_metadata("Title", "NDA 2026");
        page
    }

    #[test]
    fn tab_and_shift_tab_focus_traversal_skips_read_only_and_tracks_page() {
        let mut ui = VellumUiController::new(sample_form(), vec![sample_page0()]);

        // Forward Tab skips read-only `meta.case_no` and traverses page 0 -> page 1 -> wraps.
        assert_eq!(
            ui.dispatch(VellumAction::TabNext).unwrap(),
            VellumActionOutcome::Focused(Some("applicant.name".into()))
        );
        assert_eq!(ui.snapshot().active_page, 0);

        assert_eq!(
            ui.dispatch(VellumAction::TabNext).unwrap(),
            VellumActionOutcome::Focused(Some("applicant.agree".into()))
        );
        assert_eq!(
            ui.dispatch(VellumAction::TabNext).unwrap(),
            VellumActionOutcome::Focused(Some("billing.tier".into()))
        );
        assert_eq!(
            ui.dispatch(VellumAction::TabNext).unwrap(),
            VellumActionOutcome::Focused(Some("billing.region".into()))
        );
        assert_eq!(
            ui.dispatch(VellumAction::TabNext).unwrap(),
            VellumActionOutcome::Focused(Some("applicant.signature".into()))
        );
        // Active page automatically followed the focused signature field onto page 1.
        assert_eq!(ui.snapshot().active_page, 1);

        // Wrapping forward returns to first focusable field on page 0.
        assert_eq!(
            ui.dispatch(VellumAction::TabNext).unwrap(),
            VellumActionOutcome::Focused(Some("applicant.name".into()))
        );
        assert_eq!(ui.snapshot().active_page, 0);

        // Shift+Tab wraps backward from first to last focusable field on page 1.
        assert_eq!(
            ui.dispatch(VellumAction::TabPrev).unwrap(),
            VellumActionOutcome::Focused(Some("applicant.signature".into()))
        );
        assert_eq!(ui.snapshot().active_page, 1);

        assert_eq!(
            ui.dispatch(VellumAction::TabPrev).unwrap(),
            VellumActionOutcome::Focused(Some("billing.region".into()))
        );
        assert_eq!(ui.snapshot().active_page, 0);
    }

    #[test]
    fn click_to_focus_field_handles_hits_read_only_and_empty_space() {
        let mut ui = VellumUiController::new(sample_form(), vec![sample_page0()]);

        // Click inside the "Enterprise" radio option focuses `billing.tier`.
        let out = ui
            .dispatch(VellumAction::ClickPoint {
                page: 0,
                x: 200.0,
                y: 190.0,
            })
            .unwrap();
        assert_eq!(out, VellumActionOutcome::Focused(Some("billing.tier".into())));
        let snap = ui.snapshot();
        assert_eq!(snap.focused_field.as_deref(), Some("billing.tier"));
        assert!(snap
            .fields
            .iter()
            .find(|f| f.id == "billing.tier")
            .unwrap()
            .focused);

        // Clicking a read-only field returns ReadOnly error without replacing focus.
        let err = ui
            .dispatch(VellumAction::ClickPoint {
                page: 0,
                x: 450.0,
                y: 30.0,
            })
            .unwrap_err();
        assert_eq!(err, VellumUiError::Form(FormError::ReadOnly("meta.case_no".into())));

        // Clicking empty space clears focus.
        let out = ui
            .dispatch(VellumAction::ClickPoint {
                page: 0,
                x: 10.0,
                y: 10.0,
            })
            .unwrap();
        assert_eq!(out, VellumActionOutcome::Focused(None));
        assert!(ui.snapshot().focused_field.is_none());
    }

    #[test]
    fn live_form_edits_update_validation_banner_across_all_field_kinds() {
        let mut ui = VellumUiController::new(sample_form(), vec![sample_page0()]);

        // Initially all 5 required fields appear in the live validation banner.
        let snap0 = ui.snapshot();
        assert!(!snap0.validation_banner.is_valid);
        assert_eq!(snap0.validation_banner.missing_required_fields.len(), 5);
        assert!(snap0.validation_banner.summary.contains("5 required field(s) missing"));
        assert!(snap0
            .fields
            .iter()
            .find(|f| f.id == "applicant.name")
            .unwrap()
            .has_validation_error);

        // Fill all 5 field kinds: Text, Checkbox, RadioGroup, Dropdown, Signature.
        ui.dispatch(VellumAction::SetText {
            field_id: "applicant.name".into(),
            value: "Ada Lovelace".into(),
        })
        .unwrap();
        ui.dispatch(VellumAction::ToggleCheckbox {
            field_id: "applicant.agree".into(),
        })
        .unwrap();
        ui.dispatch(VellumAction::SelectRadio {
            field_id: "billing.tier".into(),
            option_value: "enterprise".into(),
        })
        .unwrap();
        ui.dispatch(VellumAction::SelectDropdown {
            field_id: "billing.region".into(),
            value: "EU".into(),
        })
        .unwrap();

        // Still 1 missing required field (signature).
        let snap_mid = ui.snapshot();
        assert!(!snap_mid.validation_banner.is_valid);
        assert_eq!(
            snap_mid.validation_banner.missing_required_fields,
            vec!["applicant.signature".to_string()]
        );

        // Sign the signature field -> validation banner turns green.
        ui.dispatch(VellumAction::SignField {
            field_id: "applicant.signature".into(),
            signed_by: "Ada Lovelace".into(),
            reason: Some("Executed NDA".into()),
            timestamp_utc: "2026-12-03T18:00:00Z".into(),
            digest_hex: "abcdef0123456789".into(),
        })
        .unwrap();

        let snap_done = ui.snapshot();
        assert!(snap_done.validation_banner.is_valid);
        assert!(snap_done.validation_banner.missing_required_fields.is_empty());
        assert_eq!(snap_done.validation_banner.summary, "All form fields valid");
        assert!(snap_done.fields.iter().all(|f| !f.has_validation_error));
    }

    #[test]
    fn one_click_xfdf_and_json_export_reflects_edits_and_validity() {
        let mut ui = VellumUiController::new(sample_form(), vec![sample_page0()]);

        // Export while incomplete records invalid status + issue count.
        let xfdf_incomplete = match ui.dispatch(VellumAction::ExportXfdf).unwrap() {
            VellumActionOutcome::Exported(art) => art,
            other => panic!("expected Exported, got {other:?}"),
        };
        assert_eq!(xfdf_incomplete.format, ExportFormat::Xfdf);
        assert!(!xfdf_incomplete.valid_at_export);
        assert_eq!(xfdf_incomplete.issue_count, 5);
        assert!(xfdf_incomplete.content.contains("<xfdf "));

        // Complete all required fields and export both XFDF & JSON.
        ui.dispatch(VellumAction::SetText {
            field_id: "applicant.name".into(),
            value: "Grace & Hopper".into(),
        })
        .unwrap();
        ui.dispatch(VellumAction::SetCheckbox {
            field_id: "applicant.agree".into(),
            checked: true,
        })
        .unwrap();
        ui.dispatch(VellumAction::SelectRadio {
            field_id: "billing.tier".into(),
            option_value: "standard".into(),
        })
        .unwrap();
        ui.dispatch(VellumAction::SelectDropdown {
            field_id: "billing.region".into(),
            value: "US".into(),
        })
        .unwrap();
        ui.dispatch(VellumAction::SignField {
            field_id: "applicant.signature".into(),
            signed_by: "Grace Hopper".into(),
            reason: None,
            timestamp_utc: "2026-12-03T18:05:00Z".into(),
            digest_hex: "0011223344556677".into(),
        })
        .unwrap();

        let xfdf = match ui.dispatch(VellumAction::ExportXfdf).unwrap() {
            VellumActionOutcome::Exported(art) => art,
            other => panic!("expected Exported, got {other:?}"),
        };
        assert!(xfdf.valid_at_export);
        assert_eq!(xfdf.issue_count, 0);
        assert!(xfdf.content.contains("<value>Grace &amp; Hopper</value>"));
        assert!(xfdf.content.contains("<value>standard</value>"));
        assert!(xfdf.content.contains("<value>US</value>"));

        let json = match ui.dispatch(VellumAction::ExportJson).unwrap() {
            VellumActionOutcome::Exported(art) => art,
            other => panic!("expected Exported, got {other:?}"),
        };
        assert_eq!(json.format, ExportFormat::Json);
        assert!(json.valid_at_export);
        assert!(json.content.contains("\"applicant.name\": \"Grace & Hopper\""));
        assert_eq!(ui.snapshot().last_export.as_ref(), Some(&json));
    }

    #[test]
    fn interactive_drag_and_direct_redaction_draft_staging_remove_and_clear() {
        let mut ui = VellumUiController::new(sample_form(), vec![sample_page0()]);

        // Interactive click-and-drag in reverse coordinates normalizes cleanly.
        ui.dispatch(VellumAction::BeginDragRedaction {
            page: 0,
            start_x: 160.0,
            start_y: 76.0,
            reason: Some("SSN".into()),
        })
        .unwrap();
        ui.dispatch(VellumAction::UpdateDragRedaction {
            current_x: 50.0,
            current_y: 58.0,
        })
        .unwrap();

        let preview = ui.snapshot().redaction_drafts.active_drag.unwrap();
        assert_eq!(preview.preview_rect(), PdfRect::new(50.0, 58.0, 160.0, 76.0));

        let id1 = match ui.dispatch(VellumAction::CommitDragRedaction).unwrap() {
            VellumActionOutcome::DraftStaged(id) => id,
            other => panic!("expected DraftStaged, got {other:?}"),
        };
        assert!(ui.snapshot().redaction_drafts.active_drag.is_none());
        assert_eq!(ui.redaction_drafts().len(), 1);

        // Zero-area rect is rejected.
        assert_eq!(
            ui.dispatch(VellumAction::AddDraftRect {
                page: 0,
                rect: PdfRect::new(10.0, 10.0, 10.0, 20.0),
                reason: None,
            }),
            Err(VellumUiError::EmptyRedactionRect)
        );

        // Direct AddDraftRect stages a second draft.
        let id2 = match ui
            .dispatch(VellumAction::AddDraftRect {
                page: 0,
                rect: PdfRect::new(40.0, 15.0, 160.0, 40.0),
                reason: Some("Classified".into()),
            })
            .unwrap()
        {
            VellumActionOutcome::DraftStaged(id) => id,
            other => panic!("expected DraftStaged, got {other:?}"),
        };
        assert_eq!(ui.redaction_drafts().len(), 2);

        // RemoveDraftRect removes only the specified draft.
        ui.dispatch(VellumAction::RemoveDraftRect { draft_id: id1 })
            .unwrap();
        assert_eq!(ui.redaction_drafts().len(), 1);
        assert_eq!(ui.redaction_drafts().staged[0].draft_id, id2);

        // Removing an unknown draft returns DraftNotFound.
        assert_eq!(
            ui.dispatch(VellumAction::RemoveDraftRect { draft_id: 999 }),
            Err(VellumUiError::DraftNotFound(999))
        );

        // ClearDrafts empties all staged drafts.
        ui.dispatch(VellumAction::ClearDrafts).unwrap();
        assert!(ui.redaction_drafts().is_empty());
    }

    #[test]
    fn two_step_confirmation_refuses_unconfirmed_empty_or_mismatched_token() {
        let mut ui = VellumUiController::new(sample_form(), vec![sample_page0()]);

        // Requesting apply with no drafts is refused.
        assert_eq!(
            ui.dispatch(VellumAction::RequestApplyRedactions),
            Err(VellumUiError::NoRedactionsStaged)
        );

        // Stage a draft, then try to ConfirmApplyRedactions directly without step 1.
        ui.dispatch(VellumAction::AddDraftRect {
            page: 0,
            rect: PdfRect::new(40.0, 15.0, 160.0, 40.0),
            reason: Some("Classified".into()),
        })
        .unwrap();

        assert_eq!(
            ui.dispatch(VellumAction::ConfirmApplyRedactions {
                confirmation_token: "FORGED-TOKEN".into(),
                timestamp_utc: "2026-12-03T18:10:00Z".into(),
            }),
            Err(VellumUiError::ConfirmationRequired)
        );
        // Page layer remains completely untouched!
        assert!(ui.page_layer(0).unwrap().plain_text().contains("TOP SECRET"));

        // Issue step 1 confirmation challenge, then supply wrong token.
        let req = match ui.dispatch(VellumAction::RequestApplyRedactions).unwrap() {
            VellumActionOutcome::ConfirmationRequested(req) => req,
            other => panic!("expected ConfirmationRequested, got {other:?}"),
        };
        assert_eq!(req.staged_count, 1);
        assert_eq!(req.affected_pages, vec![0]);
        assert!(req.warning_message.contains("IRREVERSIBLE"));

        let err = ui
            .dispatch(VellumAction::ConfirmApplyRedactions {
                confirmation_token: "WRONG-TOKEN".into(),
                timestamp_utc: "2026-12-03T18:10:00Z".into(),
            })
            .unwrap_err();
        assert!(matches!(
            err,
            VellumUiError::ConfirmationTokenMismatch { .. }
        ));
        assert!(ui.page_layer(0).unwrap().plain_text().contains("TOP SECRET"));
    }

    #[test]
    fn editing_drafts_invalidates_pending_confirmation_token() {
        let mut ui = VellumUiController::new(sample_form(), vec![sample_page0()]);

        ui.dispatch(VellumAction::AddDraftRect {
            page: 0,
            rect: PdfRect::new(40.0, 15.0, 160.0, 40.0),
            reason: Some("Classified".into()),
        })
        .unwrap();

        let req = match ui.dispatch(VellumAction::RequestApplyRedactions).unwrap() {
            VellumActionOutcome::ConfirmationRequested(req) => req,
            other => panic!("expected ConfirmationRequested, got {other:?}"),
        };
        assert!(ui.snapshot().redaction_drafts.pending_confirmation.is_some());

        // Adding another draft invalidates the previous confirmation challenge.
        ui.dispatch(VellumAction::AddDraftRect {
            page: 0,
            rect: PdfRect::new(50.0, 58.0, 160.0, 76.0),
            reason: Some("SSN".into()),
        })
        .unwrap();
        assert!(ui.snapshot().redaction_drafts.pending_confirmation.is_none());

        // Stale token is now refused with ConfirmationRequired.
        assert_eq!(
            ui.dispatch(VellumAction::ConfirmApplyRedactions {
                confirmation_token: req.confirmation_token,
                timestamp_utc: "2026-12-03T18:12:00Z".into(),
            }),
            Err(VellumUiError::ConfirmationRequired)
        );
    }

    #[test]
    fn irreversible_redaction_enforces_zero_residue_and_populates_certificate_inspector() {
        let mut ui = VellumUiController::new(sample_form(), vec![sample_page0()]);

        ui.dispatch(VellumAction::AddDraftRect {
            page: 0,
            rect: PdfRect::new(40.0, 15.0, 160.0, 40.0),
            reason: Some("Classified".into()),
        })
        .unwrap();
        ui.dispatch(VellumAction::AddDraftRect {
            page: 0,
            rect: PdfRect::new(50.0, 58.0, 160.0, 76.0),
            reason: Some("SSN".into()),
        })
        .unwrap();
        ui.dispatch(VellumAction::AddScrubMetadataKey("Author".into()))
            .unwrap();
        ui.dispatch(VellumAction::AddVerificationTerm("TOP SECRET".into()))
            .unwrap();
        ui.dispatch(VellumAction::AddVerificationTerm("123-45-6789".into()))
            .unwrap();

        // Step 1: request confirmation.
        let req = match ui.dispatch(VellumAction::RequestApplyRedactions).unwrap() {
            VellumActionOutcome::ConfirmationRequested(req) => req,
            other => panic!("expected ConfirmationRequested, got {other:?}"),
        };

        // Step 2: confirm with exact token.
        let certs = match ui
            .dispatch(VellumAction::ConfirmApplyRedactions {
                confirmation_token: req.confirmation_token,
                timestamp_utc: "2026-12-03T18:15:00Z".into(),
            })
            .unwrap()
        {
            VellumActionOutcome::RedactionsApplied { certificates } => certificates,
            other => panic!("expected RedactionsApplied, got {other:?}"),
        };

        assert_eq!(certs.len(), 1);
        let cert = &certs[0];
        assert!(cert.verify_integrity());
        assert_ne!(cert.pre_redaction_sha256, cert.post_redaction_sha256);
        assert_eq!(cert.pre_redaction_sha256.len(), 64);
        assert_eq!(cert.post_redaction_sha256.len(), 64);
        assert_eq!(cert.redacted_rect_count, 2);
        assert_eq!(cert.stripped_span_count, 1);
        assert_eq!(cert.split_span_count, 1);
        assert_eq!(cert.scrubbed_metadata_keys, 2); // "Subject" auto-scrubbed + "Author" explicit

        // Surviving text layer has zero residue and preserved surrounding text.
        let layer = ui.page_layer(0).unwrap();
        let text = layer.plain_text();
        assert!(!text.contains("TOP SECRET"));
        assert!(!text.contains("123-45-6789"));
        assert!(text.contains("SSN: "));
        assert!(text.contains(" (verified)"));
        assert!(text.contains("Public summary line."));
        assert_eq!(layer.metadata.get("Title").map(String::as_str), Some("NDA 2026"));
        assert!(!layer.metadata.contains_key("Subject"));
        assert!(!layer.metadata.contains_key("Author"));

        // Snapshot exposes CertificateInspectorPanel with valid hashes and empty draft queue.
        let snap = ui.snapshot();
        assert_eq!(snap.mode, VellumToolMode::CertificateInspector);
        assert!(snap.redaction_drafts.is_empty());
        assert!(snap.certificate_inspector.all_certificates_valid);
        let selected = snap.certificate_inspector.selected().unwrap();
        assert!(selected.integrity_valid);
        assert!(selected.zero_residue_verified);
        assert_eq!(selected.certificate.pre_redaction_sha256, cert.pre_redaction_sha256);
        assert_eq!(selected.certificate.post_redaction_sha256, cert.post_redaction_sha256);
    }

    #[test]
    fn zero_residue_violation_blocks_commit_and_preserves_original_page_layer() {
        let mut ui = VellumUiController::new(sample_form(), vec![sample_page0()]);

        // Stage only the "TOP SECRET" rect, but require zero residue for "123-45-6789" too.
        ui.dispatch(VellumAction::AddDraftRect {
            page: 0,
            rect: PdfRect::new(40.0, 15.0, 160.0, 40.0),
            reason: Some("Classified".into()),
        })
        .unwrap();
        ui.dispatch(VellumAction::AddVerificationTerm("123-45-6789".into()))
            .unwrap();

        let req = match ui.dispatch(VellumAction::RequestApplyRedactions).unwrap() {
            VellumActionOutcome::ConfirmationRequested(req) => req,
            other => panic!("expected ConfirmationRequested, got {other:?}"),
        };

        let err = ui
            .dispatch(VellumAction::ConfirmApplyRedactions {
                confirmation_token: req.confirmation_token,
                timestamp_utc: "2026-12-03T18:20:00Z".into(),
            })
            .unwrap_err();
        match err {
            VellumUiError::ZeroResidueViolation { page, leaks } => {
                assert_eq!(page, 0);
                assert!(!leaks.is_empty());
            }
            other => panic!("expected ZeroResidueViolation, got {other:?}"),
        }

        // Because verification failed, original page layer was NOT mutated and no cert was issued.
        assert!(ui.page_layer(0).unwrap().plain_text().contains("TOP SECRET"));
        assert!(ui.certificates().is_empty());
    }

    #[test]
    fn certificate_inspector_detects_tampering_live_on_snapshot() {
        let mut ui = VellumUiController::new(sample_form(), vec![sample_page0()]);

        ui.dispatch(VellumAction::AddDraftRect {
            page: 0,
            rect: PdfRect::new(40.0, 15.0, 160.0, 40.0),
            reason: Some("Classified".into()),
        })
        .unwrap();

        let req = match ui.dispatch(VellumAction::RequestApplyRedactions).unwrap() {
            VellumActionOutcome::ConfirmationRequested(req) => req,
            other => panic!("expected ConfirmationRequested, got {other:?}"),
        };
        ui.dispatch(VellumAction::ConfirmApplyRedactions {
            confirmation_token: req.confirmation_token,
            timestamp_utc: "2026-12-03T18:25:00Z".into(),
        })
        .unwrap();

        assert!(ui.snapshot().certificate_inspector.all_certificates_valid);

        // Tamper with the stored certificate's stripped_char_count in memory.
        ui.certificates_mut()[0].certificate.stripped_char_count += 1;

        let snap = ui.snapshot();
        assert!(!snap.certificate_inspector.all_certificates_valid);
        assert!(!snap.certificate_inspector.selected().unwrap().integrity_valid);
    }
}
