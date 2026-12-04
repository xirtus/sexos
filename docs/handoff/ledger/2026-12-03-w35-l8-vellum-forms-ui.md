# Wave 35 Lane 8 — Vellum PDF Live AcroForm Editor & Cryptographic Redaction Tool UI

- **Date**: 2026-12-03
- **Branch**: `next-wave/w35-l8-vellum-forms-ui`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Scope**:
  - `apps/pdf/src/vellum_forms_ui.rs`
  - `apps/pdf/src/main.rs`
  - `docs/handoff/ledger/2026-12-03-w35-l8-vellum-forms-ui.md`

## Summary

Implemented Vellum PDF's Live AcroForm Editor & Cryptographic Redaction Tool UI in `apps/pdf/src/vellum_forms_ui.rs` (`#![forbid(unsafe_code)]`) and wired `pub mod vellum_forms_ui;` into `apps/pdf/src/main.rs`:

- **`VellumUiController` & `VellumAction` & `VellumUiSnapshot`**:
  - Drives `pdf_forms::AcroForm` with click-to-focus (`ClickPoint`, `FocusField`, `ClearFocus`), deterministic `Tab` / `Shift+Tab` focus traversal (`TabNext`, `TabPrev`) that skips read-only fields and tracks active page changes, and live edits across all 5 field kinds (`SetText`, `SetCheckbox`, `ToggleCheckbox`, `SelectRadio`, `ClearRadio`, `SelectDropdown`, `SignField`, `ClearSignature`).
  - Projects a live `ValidationBanner` in every `VellumUiSnapshot` highlighting missing required fields and per-field validation errors, plus one-click deterministic XFDF and JSON export (`ExportXfdf`, `ExportJson`) capturing export validity and issue counts.
- **`RedactionDraftState` & Cryptographic Redaction Flow**:
  - Drives `pdf_redact` with interactive click-and-drag rectangle staging (`BeginDragRedaction`, `UpdateDragRedaction`, `CommitDragRedaction`, `CancelDragRedaction`) and direct draft management (`AddDraftRect`, `RemoveDraftRect`, `ClearDrafts`, `AddScrubMetadataKey`, `AddVerificationTerm`).
  - Enforces an explicit two-step irreversible-apply confirmation (`RequestApplyRedactions` -> deterministic confirmation token -> `ConfirmApplyRedactions`); any draft edit invalidates pending tokens and unconfirmed/mismatched calls are refused without mutating page layers.
  - Automatically enforces `pdf_redact::verify_zero_residue()` and `RedactionCertificate::verify_integrity()` on every affected page before committing atomically; any residue leak aborts the commit and preserves original page layers.
  - Populates `CertificateInspectorPanel` in `VellumUiSnapshot` showing pre/post SHA-256 and FNV-1a hashes, redaction counts, zero-residue status, and live tamper-evident integrity verification on every snapshot.

## Verification

- `cargo test -p pdf`: **54 passed, 0 failed, 0 ignored** (including 10 new unit tests in `vellum_forms_ui::tests`), **0 warnings in `pdf`**.
- `cargo check -p pdf`: **0 warnings in `vellum_forms_ui.rs`** (3 pre-existing host `dead_code` warnings in `sample.rs` outside scope).

### New Unit Tests (`vellum_forms_ui::tests`)
1. `tab_and_shift_tab_focus_traversal_skips_read_only_and_tracks_page`
2. `click_to_focus_field_handles_hits_read_only_and_empty_space`
3. `live_form_edits_update_validation_banner_across_all_field_kinds`
4. `one_click_xfdf_and_json_export_reflects_edits_and_validity`
5. `interactive_drag_and_direct_redaction_draft_staging_remove_and_clear`
6. `two_step_confirmation_refuses_unconfirmed_empty_or_mismatched_token`
7. `editing_drafts_invalidates_pending_confirmation_token`
8. `irreversible_redaction_enforces_zero_residue_and_populates_certificate_inspector`
9. `zero_residue_violation_blocks_commit_and_preserves_original_page_layer`
10. `certificate_inspector_detects_tampering_live_on_snapshot`
