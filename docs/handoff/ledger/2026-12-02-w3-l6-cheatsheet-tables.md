# Wave 3, Lane 6 — Weft Universal Shortcut Cheatsheet & Spindle Structured Pipelines

- **Branch**: `next-wave/w3-l6-cheatsheet-tables`
- **Date**: 2026-12-02
- **Scope**: `crates/weft/`, `crates/spindle-shell/`, `docs/handoff/ledger/2026-12-02-w3-l6-cheatsheet-tables.md`

## Summary of Changes

### 1. Weft Universal Shortcut Cheatsheet (`crates/weft/src/overlays.rs`, `crates/weft/src/lib.rs`)
- Added `ShortcutCategory` (`System`, `Window`, `Navigation`, `Editing`, `App`) with canonical display ordering (`ShortcutCategory::all()`) and labels.
- Added `ShortcutBinding` with builder methods (`new`, `with_description`, `with_command`) and `ShortcutRegistry` with:
  - `ShortcutRegistry::with_sexos_defaults()` pre-populated with SexOS / Omarchy desktop and universal app bindings (including `Super+?` for the cheatsheet, Silk Launcher, Spindle, Atlas Overview, Bell Notifications, Reboot/hotswap menu, window tiling/workspace chords, tabs, and editing chords).
  - `register` (in-place override by `command_id` or `(category, chord)`) and `extend_from_commands(&Commands, ShortcutCategory)` for automatic Weft app command ingestion.
  - `filter(&str)` fuzzy search ranked across label, chord, description, and category with deterministic tie-breaking.
  - `grouped(&str)` grouped category listing in canonical category order.
  - `layout(Rect, &str) -> CheatsheetLayout` deterministic responsive 1- or 2-column centered overlay geometry helper (`CheatsheetLayout`, `CheatsheetSection`, `CheatsheetRow`).
- Re-exported all cheatsheet types from `crates/weft/src/lib.rs`.
- Added 3 host unit tests in `crates/weft/src/overlays.rs`.

### 2. Spindle Structured Data Pipeline Verbs (`crates/spindle-shell/`)
- Added `Op::Contains` (`contains`) in `src/ast.rs`, `src/eval.rs`, and `KEYWORDS` in `src/signature.rs` supporting string substring matching, list membership, and record key checks in `where` conditions alongside `==`, `!=`, `>`, `>=`, `<`, `<=`.
- Added `--desc` (`-d`) descending sort flag to `sort-by` in `src/signature.rs` and `src/builtins.rs` (alongside `--reverse` / `-r`).
- Added first-class `count` built-in in `src/signature.rs` and `src/builtins.rs` counting table rows, list items, or record fields.
- Added first-class `to-json` built-in (with `--raw` / `-r`) in `src/signature.rs` and `src/builtins.rs` alongside `to json` for clean JSON array serialization of structured rows.
- Updated `sort-by` flag assertions in `tests/commands.rs`, `tests/complete.rs`, and `tests/parse.rs`.
- Added `crates/spindle-shell/tests/structured_pipelines.rs` with 4 comprehensive integration tests covering all operators and multi-stage pipelines (including `ls | where size > 1000 | sort-by size --desc | select name size | first 3 | to-json` and `ps` pipelines).

## Verification
- `cargo test -p weft -p spindle-shell`: PASS (80 `spindle-shell` tests + 44 `weft` tests, 0 failures).
- `cargo check -p term --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: PASS.
- Guardrails check: zero kernel/server edits; SexOS canon naming respected (`graft`, `prune`, `hotswap`, `Reboot`, zero forbidden words).
