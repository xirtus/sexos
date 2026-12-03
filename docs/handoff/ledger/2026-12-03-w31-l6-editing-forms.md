# Wave 31, Lane 6 — HTML Forms, Constraint Validation, `contenteditable`, Selection/Caret, Undo/Redo, IME & HTML Clipboard Sanitizer

- **Branch**: `next-wave/w31-l6-editing-forms`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Write Scope**: `crates/sex-html/src/editing_forms.rs`, `docs/handoff/ledger/2026-12-03-w31-l6-editing-forms.md` (`crates/sex-html/src/lib.rs` untouched for zero-conflict integration)

## Summary of Changes

1. **HTML Forms, `contenteditable`, IME & Clipboard Sanitizer (`crates/sex-html/src/editing_forms.rs`, 1,881 lines)**:
   - Pure `#![no_std]` + `alloc` compatible, `#![forbid(unsafe_code)]`, zero external crate dependencies.
   - **HTML Forms & Constraint Validation (`FormElement`, `FormControl`, `InputKind`, `InputControl`, `Textarea`, `Select`, `SelectOption`, `ValidityState`, `FormData`)**:
     - Supports `InputKind` variants: `Text`, `Email`, `Url`, `Number`, `Password`, `Checkbox`, `Radio`, `Hidden`, `Submit`, plus `Textarea` and `Select`.
     - Validates `required` (including radio-group `required` semantics), Unicode-char `minlength`/`maxlength`, numeric `min`/`max`/`step` (`no_std` float helpers), HTML5 `email`/`url` syntax, `set_custom_validity`, `check_validity`, and form/control `reset()`.
     - Enforces radio group mutual exclusion (`add_control`, `set_radio_checked`, `check_radio_by_value`) and `FormData` serialization (`form_data`, `form_data_with_submitter`, `to_url_encoded`) skipping disabled, unnamed, unchecked controls, and non-activating submit buttons.
   - **Rich Text `contenteditable` & `Selection`/`Caret` (`EditableDocument`, `Caret`, `SelectionRange`, `CaretMovement`, `InlineFormat`, `FormatSpan`)**:
     - UTF-8 char-boundary safe caret navigation (`Left`, `Right`, `WordLeft`, `WordRight`, `LineStart`, `LineEnd`, `DocStart`, `DocEnd`) with `extend: bool` Shift-selection support.
     - Editing operations: `insert_text`, `delete_backward`, `delete_forward`, `toggle_inline_format` (`Bold`/`Italic`/`Underline`/`Code`), sanitized `paste_html`, and `to_html`.
     - Bounded Undo/Redo transaction stack (`DEFAULT_MAX_UNDO_DEPTH = 256`, configurable via `set_max_undo_depth`) with contiguous typing-burst coalescing and automatic redo clearing on new edits.
   - **IME Composition State Machine (`ImeSession`, `ImeState`)**:
     - `composition_start`, `composition_update(preedit, underline_range)`, `composition_end(commit_text)` (single atomic undoable commit), and `composition_cancel()` restoring exact pre-composition text, spans, and selection without polluting the undo stack.
   - **Allowlist-Based HTML Clipboard Sanitizer (`sanitize_pasted_html`, `is_safe_href`)**:
     - Preserves safe formatting tags (`<b>`, `<i>`, `<u>`, `<em>`, `<strong>`, `<code>`, `<p>`, `<br>`, `<ul>`, `<ol>`, `<li>`, `<a href="...">`).
     - Unconditionally strips `<script>`, `<iframe>`, `<object>`, `<svg>`, `<style>` (and their inner content, including nested/malformed `<scr<script>ipt>` attempts), all `on*` event handler attributes, and dangerous `javascript:` / `vbscript:` / `data:` URLs (including entity-encoded and whitespace/control-obfuscated variants).

## Verification Results

- `rustc --edition=2021 --test -D warnings crates/sex-html/src/editing_forms.rs -o /tmp/w31_l6_test && /tmp/w31_l6_test`: **PASS**
  - **13/13 passed**, 0 failed, 0 ignored, 0 warnings.
- `#![no_std]` + `extern crate alloc` submodule check (`rustc --edition=2021 --crate-type=lib -D warnings`): **PASS** (0 warnings).
- `crates/sex-html/src/lib.rs` left untouched; ready for clean integration (`pub mod editing_forms;`).
