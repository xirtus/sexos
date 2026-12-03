# Wave 14, Lane 6 — Silk-Shell Declarative Window Rules & Multi-Monitor Workspaces

- **Branch**: `next-wave/w14-l6-silk-window-rules`
- **Exclusive write scope**: `servers/silk-shell/src/window_rules.rs`, `servers/silk-shell/src/monitor_workspaces.rs`, `servers/silk-shell/src/desktop_hub.rs`, `docs/handoff/ledger/2026-12-02-w14-l6-silk-window-rules.md`
- **Guardrails**: `servers/silk-shell/src/main.rs` untouched; zero forbidden UI naming terms (`sudo`, `uid 0`, `hotwire`, `inject`).
- **Status**: COMPLETE

---

## Summary of Changes

1. **`servers/silk-shell/src/window_rules.rs`** (`#![no_std]` + `alloc`):
   - Hyprland/Omarchy-grade declarative window rules engine (`WindowRule`, `RuleEngine`, `MatchSpec`, `MatchPattern`, `RuleAction`, `PlacementMode`, `WindowActions`).
   - Supports matching `app_id` and `title` via exact, prefix, iterative UTF-8-safe glob (`*` / `?`), and ASCII case-insensitive substring matchers with optional per-field negation.
   - Actions: `Float`, `Tile`, `PinWorkspace(u8)`, `AssignScratchpad(u8)`, `Opacity(u8)`, `PreferredSize(u16, u16)`, `CenterOnMonitor`, `FocusStealGuard`.
   - Ordered rule evaluation sorted by `(priority ASC, insertion_seq ASC)` with merge semantics, priority override, `stop_on_match` early termination, and `should_allow_focus` focus-steal guard helper.

2. **`servers/silk-shell/src/monitor_workspaces.rs`** (`#![no_std]` + `alloc`):
   - Per-monitor independent workspace manager (`MonitorWorkspaceManager`, `MonitorInfo`, `MonitorRect`, `WorkspaceBinding`, `DisconnectReport`, `ReconnectReport`, `MonitorError`).
   - Binds workspace IDs independently to physical monitor IDs (`home_monitor` + `current_monitor`) with instant monitor focus switching/cycling and cross-monitor window/workspace movement.
   - Graceful hotplug disconnect/reconnect: migrates orphaned workspaces (and windows) to the primary monitor (promoting a secondary monitor to primary if the primary disconnects) while preserving `home_monitor`, and automatically restores workspaces and last-active workspace state when the disconnected monitor reconnects.

3. **Module Wiring (`servers/silk-shell/src/desktop_hub.rs`)**:
   - Wired `pub mod window_rules;` and `pub mod monitor_workspaces;` directly from `desktop_hub.rs` (keeping `main.rs` untouched), re-exported public types, embedded `window_rules: RuleEngine` and `monitor_workspaces: MonitorWorkspaceManager` into `DesktopHub`, and added `DesktopHub::apply_window_rules`.

---

## Verification

- `rustc --edition=2021 --test servers/silk-shell/src/window_rules.rs`: **5 passed, 0 failed, 0 warnings**
- `rustc --edition=2021 --test servers/silk-shell/src/monitor_workspaces.rs`: **4 passed, 0 failed, 0 warnings**
- `rustc --edition=2021 --test servers/silk-shell/src/desktop_hub.rs`: **56 passed, 0 failed, 0 warnings** (46 existing + 10 new)
- `cargo check -p silk-shell --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS (0 warnings in touched files)**
- `python3 scripts/tests/test_self_wait_source.py`: **16 passed, 0 failed**
- `python3 scripts/tests/test_ui_naming_guardrails.py`: **6 passed, 0 failed**
