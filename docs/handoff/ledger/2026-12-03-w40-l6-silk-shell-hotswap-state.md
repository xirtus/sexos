# Wave 40 Lane 6 (W40-L6) — Silk Shell Zero-Drop Live `hotswap` State Capsule

- **Date:** 2026-12-03
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Branch:** `next-wave/w40-l6-silk-shell-hotswap-state`
- **Guardrails:** `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, pure integer math (`+soft-float` safe), canonical SexOS UI terminology (`graft`, `prune`, `hotswap`, `Reboot`), `servers/silk-shell/src/main.rs` untouched.

## Summary of Changes

1. **Created `servers/silk-shell/src/hotswap_state.rs`**:
   - Implemented the integrity-protected live `hotswap` state capsule (`ShellHotswapCapsule`, `PreservedWorkspace`, `PreservedWindowEntry`, `PreservedWindowRule`, `PreservedLockState`, `PreservedOobeState`, `PreservedX9Peer`, `HotswapCapsuleError`, `HydrationReport`).
   - Implemented pure-Rust `#![no_std]` FIPS 180-4 SHA-256 (`sha256`) and deterministic little-endian binary codec (`to_bytes` / `from_bytes`, header magic `SXHS0001`, schema v1) with constant-time digest verification (`lock_screen::ct_eq`).
   - Implemented `export_shell_state`, `hydrate_shell_state`, and `hydrate_shell_state_bytes` preserving:
     - Active workspaces, workspace names, window counts, and monitor bindings.
     - Complete window focus stack in MRU order (`window_id`, `owner_pd`, `app_id`, `app_name`, `title`, `workspace_id`, `x/y/w/h`, `floating`, `fullscreen`, `minimized`, `focus_rank`) with zero closed windows.
     - Active declarative window rules (`RuleEngine`), OOBE completion/configuration state (`OobeWizard`), WCAG-AA wallpaper accent tokens (`>= 450`, i.e. 4.50:1), and trusted X9 Continuity peers (excluding untrusted peers).
   - Enforced the **Fail-Closed Lock Screen Invariant**:
     - If `session_locked == true` before `hotswap`, if the target `DesktopHub` is already locked, OR if the capsule fails SHA-256 verification / decode / schema checks, transient overlays are dismissed and `hub.lock.lock_now(...)` is engaged (`session_locked == true`).
2. **Mounted module in `servers/silk-shell/src/desktop_hub.rs`**:
   - Added `#[path = "hotswap_state.rs"] pub mod hotswap_state;` and re-exported public capsule types and functions from `desktop_hub`.
   - Left `servers/silk-shell/src/main.rs` completely untouched (preserving `wait_fingerprint`).

## Verification Results

- `rustc --edition=2021 --test -D warnings servers/silk-shell/src/desktop_hub.rs -o /tmp/w40_l6_test && /tmp/w40_l6_test`:
  - **PASS** — `107 passed; 0 failed` (including 10 new unit tests in `hotswap_state::tests`: FIPS 180-4 SHA-256 vectors, multi-workspace & focus-stack zero-drop preservation, locked-session preservation, corrupt/truncated/bad-magic/bad-schema fail-closed lock default, in-memory & wire-byte SHA-256 tamper refusal, active window rules preservation, OOBE & WCAG-AA accent preservation, trusted X9 peers preservation, monotonic locked-hub invariant, and canonical terminology audit).
- `python3 -m unittest scripts/tests/test_self_wait_source.py scripts/tests/test_ui_naming_guardrails.py`:
  - **PASS** — `Ran 22 tests — OK`.
- `cargo check -p silk-shell --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec`:
  - **PASS** — exit code `0`, `0` warnings in `hotswap_state.rs`.
