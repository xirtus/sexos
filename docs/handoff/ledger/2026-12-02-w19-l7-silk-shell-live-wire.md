# Wave 19 Lane 7 — Silk-Shell Unified Event Router Wiring

- **Date**: 2026-12-02
- **Branch**: `next-wave/w19-l7-silk-shell-live-wire`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Scope**: `servers/silk-shell/src/shell_router.rs`, `servers/silk-shell/src/desktop_hub.rs` (`main.rs` untouched)

## Summary

Wired a `#![no_std]` + `alloc` deterministic event-dispatch hub over `DesktopHub` for Silk Shell:

1. **Unified Event Router (`servers/silk-shell/src/shell_router.rs`)**:
   - `ShellEventRouter` wraps `DesktopHub`, `CollarConsentState`, and optional `MonitorProfile` registrations, dispatching `ShellEvent`s into structured `Vec<ShellEffect>` outputs for the compositor and IPC layer:
     - `ShellEvent::WindowOpened { id, app_id, title }`: evaluates `window_rules`, resolves workspace and monitor assignment via `monitor_workspaces` (including per-monitor centering for floating rules and scratchpad binding), and enforces `FocusStealGuard` plus lock-screen and active-Collar modal focus protection.
     - `ShellEvent::KeyChord(chord)`: routes `Super+Space` / `Super+K` (`command_palette`), `Super+Q` (`quick_settings`), `Super+V` (`clipboard`), `Super+Grave` (`scratchpads`), `Alt+Tab` / `Alt+Release` (`switcher`), `Super+D`, `Super+L`, `Super+O`, and `Super+<N>` through `DesktopHub` while keeping `MonitorWorkspaceManager` synchronized.
     - `ShellEvent::MonitorHotplug { monitor_id, connected }`: gracefully migrates orphaned workspaces/windows on disconnect, rejects disconnecting the last remaining monitor, and restores home workspaces/windows on reconnect.
     - `ShellEvent::PaletteExecute(action)`: executes canonical SexOS system actions (`graft`, `prune`, `hotswap`, `Reboot`, `Sleep`, `Screenshot`), DND toggle, lock screen, window focus, workspace switch, app launch, setting open, clipboard paste, and calculator copy.
     - `ShellEvent::CollarPrompt { app_id, capability }` & `ShellEvent::CollarDecide { prompt_id, decision }`: routes Collar consent requests through a bounded FIFO queue with lock-screen and Do-Not-Disturb deferral, automatic promotion when DND turns off or an active card resolves, and focus restoration to the previously focused window.
2. **Module Wiring (`servers/silk-shell/src/desktop_hub.rs`)**:
   - Mounted `pub mod shell_router;` via `#[path = "shell_router.rs"]` and re-exported `ShellEventRouter`, `ShellEvent`, `ShellEffect`, `SystemIpcCommand`, `CollarConsentState`, `CollarDecision`, `CollarDeferReason`, `CollarPromptEntry`, and `MonitorProfile`.

## Verification

- `rustc --edition=2021 --test servers/silk-shell/src/desktop_hub.rs`: **72 passed, 0 failed** (+6 new integration tests in `shell_router::tests`)
- `cargo check -p silk-shell --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 warnings in `shell_router.rs` / `desktop_hub.rs`)
- `python3 scripts/tests/test_self_wait_source.py`: **16/16 PASS**
- `python3 scripts/tests/test_ui_naming_guardrails.py`: **6/6 PASS**
