# Wave 38 Lane 6 — Self-Hosting `Jot` IDE Live Workspace Controller

- **Date:** 2026-12-03
- **Lane:** W38-L6
- **Branch:** `next-wave/w38-l6-jot-lsp-dap-ui`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Scope:** `apps/jot/src/ide_workspace_ui.rs`, `apps/jot/src/main.rs`, `docs/handoff/ledger/2026-12-03-w38-l6-jot-lsp-dap-ui.md`

## Summary

Implemented the self-hosting `Jot` IDE live workspace controller (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external crate dependencies) in `apps/jot/src/ide_workspace_ui.rs` and mounted `pub mod ide_workspace_ui;` in `apps/jot/src/main.rs`:

1. **Core Exported Types:** `JotWorkspaceUi`, `IdeAction`, `IdeOutcome`, `LspDiagnostic`, `DiagnosticSeverity`, `CompletionItem`, `CompletionKind`, `SymbolLocation`, `JumpPoint`, `DapRunState`, `DapStepKind`, `DapBreakpoint`, `WatchVariable`, `CallStackFrame`, `GutterDiffKind`, `GutterMarker`, `BlameLineInfo`, `BlameTooltip`, `TabBuffer`, `TabSnapshot`, and `IdeSnapshot`.
2. **Multi-Tab Buffer Management:** Deterministic open/select/close tab lifecycle, 1-based cursor clamping, text insertion, line replacement, full-buffer replacement, and `saved_lines`-based dirty tracking (`SaveActiveTab` clears dirty while preserving the Git HEAD baseline).
3. **LSP Diagnostics & Jump-to-Next-Error:** Stores normalized `Error`/`Warning`/`Hint` squiggle diagnostics sorted by `(line, col_start, severity)`, computes per-tab and workspace-wide counts, and cycles deterministically through errors via `IdeAction::JumpToNextError` with wrap-around.
4. **Prefix-Filtered Autocomplete Popup:** Ranks exact-case prefix matches ahead of ASCII case-folded matches, then `sort_priority` and lexicographical label order; supports live refiltering, wrapping next/prev navigation, dismiss, and `AcceptAutocomplete` (replaces typed prefix in the active buffer and marks dirty).
5. **Goto-Definition & Jump History:** Resolves explicit symbols or the identifier under/before the cursor via `SymbolLocation`, pushes prior locations onto a bounded jump stack (`MAX_JUMP_HISTORY = 64`), switches/focuses the target tab and coordinates, and supports `NavigateBack`.
6. **DAP Breakpoint / Step / Watch Drawer:** Toggles per-line breakpoints, tracks `Disconnected`/`Running`/`Paused`/`Terminated` state, hit counts, `DapStepOver`/`DapStepInto`/`DapStepOut` call-stack transitions with editor cursor sync, and live watch variable change detection.
7. **Git-Blame & Gutter Diff Markers:** Computes deterministic LCS-based `Added`/`Modified`/`Deleted` gutter bars (`compute_git_diff_markers`), merges them with breakpoints, paused execution line, and highest-severity diagnostics into `GutterMarker`, and renders formatted inline `BlameTooltip` annotations on line hover.
8. **Immutable `IdeSnapshot` View-Model:** Generates a complete, revision-stamped UI view-model including tab headers, active diagnostics, autocomplete state, DAP drawer state, combined gutter markers, blame tooltip, and canonical SexOS `Jot` status bar line.

## Verification

- `rustc --edition=2021 --test -D warnings apps/jot/src/ide_workspace_ui.rs -o /tmp/w38_l6_test && /tmp/w38_l6_test`: **0 warnings, 10/10 passed**.
- `cargo check -p jot --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 warnings in `jot`).

## Files Touched

- `apps/jot/src/ide_workspace_ui.rs` (created)
- `apps/jot/src/main.rs` (mounted `pub mod ide_workspace_ui;`)
- `docs/handoff/ledger/2026-12-03-w38-l6-jot-lsp-dap-ui.md` (created)
