# Wave 34, Lane 5 — Collar Capability-Gated Web Permissions Broker

- **Branch**: `next-wave/w34-l5-collar-web-permissions`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `crates/sex-web/src/collar_web_permissions.rs` (1,553 lines), `docs/handoff/ledger/2026-12-03-w34-l5-collar-web-permissions.md` (`crates/sex-web/src/lib.rs` untouched for zero-conflict integration)

## Summary of Changes

1. **Collar Capability-Gated Web Permissions Broker (`crates/sex-web/src/collar_web_permissions.rs`)**:
   - Pure `#![no_std]` + `alloc` compatible, `#![forbid(unsafe_code)]`, zero external crate dependencies (includes self-contained pure-Rust SHA-256 and HMAC-SHA256), 1,553 lines (< 2,000-line guardrail).
   - **W3C Permissions API -> Collar Capability Mapper (`WebPermission`, `CollarCapability`, `GrantScope`, `CollarWebToken`, `CollarWebPermissionsBroker`)**:
     - Maps all 11 W3C permissions (`Camera`, `Microphone`, `Geolocation`, `Notifications`, `ClipboardRead`, `ClipboardWrite`, `Usb`, `Midi`, `WebXr`, `PersistentStorage`, `ScreenWakeLock`) to canonical SexOS Collar capabilities (`collar.media.*`, `collar.sensor.*`, `collar.clipboard.*`, `collar.device.*`, `collar.xr.*`, `collar.storage.*`, `collar.power.*`).
     - Enforces **Secure Context** (`https://`, `http://localhost`, `http://*.localhost`, `http://127.0.0.1`, `http://[::1]`) unconditionally for sensitive permissions (`Camera`, `Microphone`, `Geolocation`, `ClipboardRead`, `Usb`, `WebXr`, and media capture streams); non-HTTPS origins and lookalike hosts (e.g. `http://localhost.evil.example`) are unconditionally denied.
     - Supports per-origin grant scopes (`AllowOnce` single-use consumed on first mint/verification, `AllowSession` pruned on tab or browser close, `AllowAlways`, `Deny`, `Prompt`) with canonical `graft`/`prune` lifecycle semantics.
     - Mints HMAC-SHA256 signed, SplitMix64 nonce-bound `CollarWebToken`s tied to `(origin, permission, tab_id)` with TTL enforcement, revocation tracking, and single-use replay protection to block confused-deputy reuse across origins or tabs.
   - **Hardware Privacy Shutter & Background-Tab Auto-Revocation (`PrivacyIndicatorState`, `TabVisibility`, `MediaStreamKind`, `ActiveMediaStream`, `on_tab_visibility_change`)**:
     - Automatically suspends active `Camera` and `Microphone` streams when a tab moves to `TabVisibility::Background` unless explicitly opted into `active_call_mode`.
     - Immediately cuts off all active `Camera` and `Microphone` streams (including active-call tabs) and revokes active camera/mic tokens when the hardware Collar privacy shutter (`set_hardware_privacy_shutter`, `set_camera_shutter`, `set_microphone_shutter`) is engaged.
     - Exposes live `PrivacyIndicatorState { camera_active, mic_active, screen_share_active, active_origins }` (sorted & deduplicated) for the Silk-Shell status bar LED pill.
   - **Tamper-Evident Audit Ring (`PermissionAuditRing`, `AuditEntry`, `AuditAction`, `AuditTamperError`)**:
     - Bounded ring buffer (`DEFAULT_AUDIT_RING_CAPACITY = 256`) recording every prompt, grant, denial, revocation, token mint/check, media stream lifecycle event, and hardware shutter change with SHA-256 hash chaining (`prev_hash -> entry_hash`) and wraparound anchor tracking.
     - `verify_chain()` detects field tampering (`HashMismatch`), broken links (`BrokenChain`), and sequence tampering (`SequenceGap`).

## Verification Results

- `rustc --edition=2021 --test -D warnings crates/sex-web/src/collar_web_permissions.rs -o /tmp/w34_l5_test && /tmp/w34_l5_test`: **PASS**
  - **12/12 passed**, 0 failed, 0 ignored, 0 warnings.
  - Covers insecure HTTP denial, `AllowOnce` single-use consumption + replay rejection, `AllowSession` tab-close & browser-close revocation, cross-origin/cross-tab/cross-permission/forged `CollarWebToken` rejection, TTL expiry, hardware privacy shutter immediate cut-off, granular camera vs. microphone shutter isolation, background-tab suspension + `active_call_mode` opt-in, `PrivacyIndicatorState` accuracy, explicit `Deny` override pruning, W3C-to-Collar capability mapping, and audit ring wraparound + tamper detection.
- `#![no_std]` + `#![forbid(unsafe_code)]` + `extern crate alloc` submodule check (`rustc --edition=2021 --crate-type=lib -D warnings`): **PASS** (0 warnings).
- `crates/sex-web/src/lib.rs` left untouched; ready for clean integration (`pub mod collar_web_permissions;`).
