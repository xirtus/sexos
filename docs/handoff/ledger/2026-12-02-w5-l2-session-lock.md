# Wave 5, Lane 2 — Silk Shell Session Restore & Lock Screen State Machine

- **Date:** 2026-12-02
- **Branch:** `next-wave/w5-l2-session-lock` (branched from `8bfa5ef7c`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Scope:** `servers/silk-shell/`, `servers/silkbar/` (checked), `docs/handoff/ledger/2026-12-02-w5-l2-session-lock.md`

## Delivered

### 1. Workspace Session Restore (`servers/silk-shell/src/session_restore.rs`)
- Pure `#![no_std]` + `alloc` `SessionSnapshot` capturing:
  - Active Space index (`active_space`) and ordered Space names (`space_names`)
  - Open windows (`WindowSnapshot`: `app_id`, `space`, `WindowPlacement::Tiled | Floating(Rect)`, `focused`)
  - Named scratchpad state (`ScratchpadSnapshot`: `name`, `app_id`, `visible`, `rect`)
- **Deterministic line-based serialization (`encode_session` / `decode_session`):**
  - Versioned `SXSESS 1` header, ASCII percent-escaping for control/space/`%` characters with full UTF-8 preservation, and a 64-bit `FNV1A` integrity tag (`fnv1a_64`).
  - Strict validation rejecting bad headers, malformed lines, capacity overflows (`MAX_SPACES = 16`, `MAX_WINDOWS = 128`, `MAX_SCRATCHPADS = 16`), missing checksums, trailing data, and checksum mismatches.
- **Safe restore clamping (`clamp_to_bounds` / `restore_session`):**
  - Clamps `active_space`, per-window Space indices, floating window rects, and scratchpad rects to current screen bounds across `Reboot`, `hotswap`, or monitor resolution changes, and guarantees at most one focused window.

### 2. Secure Lock Screen State Machine (`servers/silk-shell/src/lock_screen.rs`)
- Pure `#![no_std]`, zero-allocation `LockScreenState` (`const fn new(now_ms)`):
  - **Idle-lock grace period (`grace_ms`):** `Unlocked -> GracePeriod { entered_at_ms } -> Locked { locked_at_ms }`; user activity during grace cancels the pending lock cleanly, while `lock_now` (or `grace_ms == 0`) locks immediately.
  - **Exponential failed-attempt lockout backoff:** `LOCKOUT_SCHEDULE_MS = [0, 0, 0, 5_000, 15_000, 60_000, 300_000]` (`0s -> 0s -> 0s -> 5s -> 15s -> 60s -> 300s`, capped at 300 s); attempts during an active lockout return `UnlockOutcome::LockedOut { remaining_ms }` without advancing failure count, and successful unlock resets counters.
  - **Constant-time token comparison (`ct_eq`):** Full-length byte-slice comparison using `core::hint::black_box` to avoid early-return short-circuiting.
  - **Media controls toggle (`allow_media_controls`):** Gates `MediaAction` dispatch while locked (disabled by default; always allowed when unlocked).
  - **Notification privacy redaction:** `NotificationPrivacy::{ShowFull, HideBody, HideAll}` (default `HideBody`) projected via zero-alloc `redact_notification(...)` while locked.
- Mounted `session_restore` and `lock_screen` cleanly in `servers/silk-shell/src/main.rs` with zero change to `wait_fingerprint('servers/silk-shell/src/main.rs')`.

## Verification

| Check | Command | Result |
|---|---|---|
| Cross target check | `cargo check -p silk-shell -p silkbar --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem` | PASS (0 errors, 0 warnings in new modules) |
| Session Restore host tests | `rustc --edition 2021 --test servers/silk-shell/src/session_restore.rs` | PASS (4/4) |
| Lock Screen host tests | `rustc --edition 2021 --test servers/silk-shell/src/lock_screen.rs` | PASS (5/5) |
| Self-wait source contract | `python3 -m unittest scripts/tests/test_self_wait_source.py` | PASS (16/16) |
| Design guardrails | Zero forbidden privilege terms; canon terminology (`Reboot`, `hotswap`, `Spindle`, `Quil`, `Jot`, `Qupid`, `Kaleidoscope`, `Collar`) | PASS |
