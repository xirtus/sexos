# Wave 7, Lane 2 — Modern Boot Policy & Legacy Boot Cleanup

- **Date:** 2026-12-02
- **Branch:** `next-wave/w7-l2-modern-boot` (branched from `d93817abb`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Scope:** `servers/silk-shell/`, `servers/silkbar/`, `docs/handoff/ledger/2026-12-02-w7-l2-modern-boot.md`

## Delivered

### 1. Declarative Boot Desktop Policy (`servers/silk-shell/src/boot_policy.rs`)
- Pure `#![no_std]`, zero-heap, host-testable boot desktop policy engine:
  - **`BootProfile` (`VmGateLegacy`, `BareMetalModern`, `KioskMinimal`, `CrashRecovery`):**
    - Deterministic precedence via `BootProfile::detect(in_vm, restarts, kiosk_mode)`: `CrashRecovery` (`restarts > 0`) > `VmGateLegacy` (`in_vm`) > `KioskMinimal` (`kiosk_mode`) > `BareMetalModern`.
    - `VmGateLegacy`: keeps all legacy reference gate surfaces (`Linen`, `Quil`, `Kaleidoscope`, `Spindle`) untouched (`BootAction::KeepVisible`) so every QEMU CI desktop gate remains 100% green.
    - `BareMetalModern`: marks obsolete boot windows (`Linen`, `Quil`) and unrequested boot surfaces (`Kaleidoscope`) as `BootAction::SuppressBeforePaint` (0 ms settle delay instead of paint-then-wait-1500ms-then-minimize) and focuses **Spindle** immediately on frame 0 (`BootAction::FocusOnFrameZero`).
    - `KioskMinimal`: suppresses all non-essential boot windows before paint and focuses **Spindle** on frame 0.
    - `CrashRecovery`: preserves every running user window untouched across Silk Shell restart or `hotswap`.
  - **Canonical App Replacements (`CANONICAL_REPLACEMENTS`, `resolve_canonical_replacement`, `canonical_app_id_for_profile`, `canonical_for_surface`):**
    - Maps `Linen -> Loom (apps/files)`, `Quil -> Jot/Assuit`, and `Web` / `Browser -> Kaleidoscope` for instant launcher and session restore under modern profiles while preserving legacy IDs in `VmGateLegacy` / `CrashRecovery`.
  - **Deterministic Boot State Machine (`BootTracker` / `BootStep`):**
    - Drives per-tick suppression and frame-0 Spindle focus without hardware dependencies, supporting clean timeout at `GIVE_UP_TICKS` (60,000 ms).

### 2. Flicker-Free Bare-Metal Wiring (`servers/silk-shell/src/boot_windows.rs`, `servers/silk-shell/src/main.rs`)
- Replaced the legacy `SETTLE_TICKS = 1_500` post-paint wait loop in `servers/silk-shell/src/boot_windows.rs` with `boot_policy::BootTracker`.
- On bare metal (`BootProfile::BareMetalModern`), `boot_windows::poll()` runs before deferred Linen paint in the main loop, suppressing obsolete boot windows on frame 0 and focusing Spindle immediately without waiting for legacy surfaces to paint or settle.
- Exposed `boot_windows::active_profile()` and `boot_windows::should_suppress_on_boot(sid)` for other Shell subsystems.
- Mounted `mod boot_policy;` in `servers/silk-shell/src/main.rs` with zero change to `wait_fingerprint('servers/silk-shell/src/main.rs')`.

## Verification

| Check | Command | Result |
|---|---|---|
| Cross-target check | `cargo check -p silk-shell -p silkbar --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem` | PASS (0 errors) |
| Boot policy host unit tests | `rustc --edition 2021 --test servers/silk-shell/src/boot_policy.rs -o /tmp/boot_policy_test && /tmp/boot_policy_test` | PASS (7/7) |
| Self-wait source contract | `python3 -m unittest scripts/tests/test_self_wait_source.py` | PASS (16/16) |
| Design guardrails | Zero forbidden privilege terms; canon terminology (`Spindle`, `Loom`, `Jot/Assuit`, `Kaleidoscope`, `hotswap`, `Reboot`) | PASS |
