# Wave 28, Lane 9 — Vellum Interactive AcroForm Engine & True Cryptographic PDF Redaction

- **Branch**: `next-wave/w28-l9-vellum-forms-sign`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l9-kvm-scoreboard`
- **Write Scope**: `apps/pdf/src/{pdf_forms.rs,pdf_redact.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w28-l9-vellum-forms-sign.md`

## Summary of Changes

1. **Interactive PDF AcroForm Engine (`apps/pdf/src/pdf_forms.rs`)**:
   - Implemented `AcroForm`, `FormField`, `FieldRect`, `RadioOption`, `SignatureStamp`, and typed `FieldKind::{Text, Checkbox, RadioGroup, Dropdown, Signature}`.
   - Added page/rectangle hit-testing (including per-option radio widget rects), deterministic tab-order sorting (`tab_order_all` / `focusable_tab_order`), and cyclic focus traversal (`next_field` / `prev_field`) that skips read-only fields and wraps cleanly.
   - Enforced interactive constraints: `read_only` guards on all mutations and focus changes, `max_len` checks on text fields, mutual exclusion & option membership on `RadioGroup`, strict vs. editable option validation on `Dropdown`, non-empty signer/digest validation on `Signature`, and `validate_all()` returning a structured `ValidationReport`.
   - Implemented deterministic `export_xfdf()` with strict XML 1.0 escaping (`&`, `<`, `>`, `"`, `'` + control-char stripping) and deterministic `export_json()` with strict JSON escaping.
   - Added 6 unit tests covering text/checkbox/signature editing, radio mutual exclusion & invalid option rejection, strict vs. editable dropdown validation, required/read-only validation, tab-order cycling & hit-testing, and deterministic XFDF/JSON escaping.

2. **True Cryptographic PDF Redaction Engine (`apps/pdf/src/pdf_redact.rs`)**:
   - Implemented `PdfPageTextLayer`, `TextSpan`, `PdfRect`, `RedactionRect`, `RedactionReport`, and `RedactionCertificate`.
   - Implemented `redact_page()` which physically deletes all characters/glyphs whose bounding boxes intersect any `RedactionRect` for the target page (supporting both exact per-glyph bounds and uniform linear glyph subdivision), cleanly splitting partially overlapping `TextSpan`s into surviving sub-spans with recomputed bounding boxes, and scrubbing matching or explicitly requested metadata entries.
   - Implemented `verify_zero_residue()` verifying no forbidden substring survives in any span, across concatenated spans, or in metadata keys/values, and that no surviving glyph bounding box intersects any applied `RedactionRect`.
   - Implemented pure-Rust FNV-1a 64-bit (`fnv1a_64`) and FIPS 180-4 SHA-256 (`sha256` / `sha256_hex`) hashing to emit a tamper-evident `RedactionCertificate` recording pre/post FNV-1a and SHA-256 hashes, redacted rect count, stripped/split span counts, stripped char count, scrubbed metadata count, UTC timestamp, and a self-verifying `certificate_sha256` seal (`verify_integrity()`).
   - Added 5 unit tests covering SHA-256 NIST vectors, full & partial span physical deletion + metadata scrubbing, explicit glyph bounds with multi-rect cuts, zero-residue leak detection (cross-span, metadata, geometry), and certificate tamper detection.

3. **Module Wiring (`apps/pdf/src/main.rs`)**:
   - Wired `pub mod pdf_forms;` and `pub mod pdf_redact;` into `apps/pdf/src/main.rs`.

## Verification Results

- `cargo test -p pdf`: **PASS**
  - **44/44 passed**, 0 failed, 0 ignored (11 new tests: 6 in `pdf_forms`, 5 in `pdf_redact`), 0 warnings in `pdf_forms.rs`, `pdf_redact.rs`, and `main.rs`.
