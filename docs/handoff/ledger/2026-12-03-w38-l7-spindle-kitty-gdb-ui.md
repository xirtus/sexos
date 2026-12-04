# Wave 38 Lane 7 — Self-Hosting `Spindle` Live Terminal, Kitty Graphics, GDB-RSP Debugger & `SXCD` Crash Inspector UI

- **Date:** 2026-12-03
- **Lane:** W38-L7
- **Branch:** `next-wave/w38-l7-spindle-kitty-gdb-ui`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Scope:** `apps/spindle/src/debugger_terminal_ui.rs`, `apps/spindle/src/main.rs`, `docs/handoff/ledger/2026-12-03-w38-l7-spindle-kitty-gdb-ui.md`

## Summary

Implemented Spindle's **`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency** self-hosting multi-pane UI controller in `apps/spindle/src/debugger_terminal_ui.rs` and wired `pub mod debugger_terminal_ui;` in `apps/spindle/src/main.rs`:

1. **Core Exported Types:** `SpindleUiController`, `SpindleAction`, `SpindleDispatchOutcome`, `SpindleUiError`, `PaneMode` (`Terminal` | `GdbDebugger` | `CrashInspector`), `PaneFocus`, `SplitLayout`, `KittyPlacementSpec`, `KittyPlacementView`, `Osc8Link`, `LinkOpenVerdict`, `LinkRejectReason`, `GdbDebuggerView`, `CrashInspectorView`, and `SpindleSnapshot`.
2. **Split-Pane Layout & Mode Switching:** Supports `Single`, `Horizontal`, and `Vertical` Silk split layouts with clamped split ratios (`20%..=80%`), focus toggling, pane swapping, and viewport resizing across `Yarn` Terminal, GDB-RSP Debugger, and `SXCD` Crash Inspector panes.
3. **Live Terminal & Kitty Graphics Inline Placements:** Tracks bounded scrollback (`MAX_TERMINAL_LINES = 1024`) and Kitty Graphics placements (`MAX_KITTY_PLACEMENTS = 128`) under a strict memory budget (`DEFAULT_KITTY_MEMORY_CAP_BYTES = 16 MiB`, configurable) with FIFO eviction on cap pressure, oversized-image rejection, and exact viewport scroll clipping (`viewport_row`, `clipped_top_rows`, `clipped_bottom_rows`, `clipped_right_cols`, `visible`).
4. **OSC 8 Clickable Hyperlink Focus & `Collar` Gate:** Provides keyboard focus cycling and strict URI scheme validation (`validate_osc8_uri`) rejecting `javascript:`, `vbscript:`, `data:`, `file:`, and control characters while routing `Collar`-granted safe URIs to `Kaleidoscope` (`https://`/`http://`), `Quil` (`quil://`), or `Linen` (`linen://`/`sex://`).
5. **Interactive GDB-RSP Debugger View:** Manages target attach/detach, software/hardware breakpoints and watchpoints (`Z0..Z4`/`z0..z4`), modulo-256 framed `$payload#xx` RSP wire commands, single-step (`vCont;s`) and continue (`vCont;c`) state transitions, register delta highlighting (`changed`), and source-line `is_current` / `has_breakpoint` markers.
6. **1-Click `SXCD` v1 Crash-Dump Inspector & Sanitized Report Export:** Parses and verifies `SXCD` v1 binary blobs (magic, version, reserved bits, bounds, IEEE CRC-32), classifies x86_64 faults (`PkuProtectionKeyViolation`, `NxExecutionFault`, `StackGuardOverflow`, `NullPointerDeref`, `WriteToReadOnly`, `DivideByZero`, `GeneralProtection`, `KernelPanic`), symbolizes unresolved stack frames, strips all raw stack bytes, redacts user home paths and bearer/basic/key-value credentials, switches focus to `CrashInspector`, and exports a clean privacy-sanitized report.
7. **Canonical SexOS UI Terminology:** Uses canonical SexOS terms (`Spindle`, `Yarn`, `Silk`, `Collar`, `Kaleidoscope`, `Quil`, `Linen`, `Graft`, `Prune`, `Hotswap`, `Reboot`) with an automated `audit_canonical_ui_terms` guard verified in unit tests.

## Verification

- `rustc --edition=2021 --test -D warnings apps/spindle/src/debugger_terminal_ui.rs -o /tmp/w38_l7_test && /tmp/w38_l7_test`: **0 warnings, 10/10 passed**.
- `cargo check --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -p spindle`: **PASS** (0 warnings in `debugger_terminal_ui.rs`).

## Files Touched

- `apps/spindle/src/debugger_terminal_ui.rs` (created)
- `apps/spindle/src/main.rs` (wired `pub mod debugger_terminal_ui;`)
- `docs/handoff/ledger/2026-12-03-w38-l7-spindle-kitty-gdb-ui.md` (created)
