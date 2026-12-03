# Wave 18, Lane 2 — Kaleidoscope Autofill/Passkey Controller & Privacy Shields v2 Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w18-l2-sexweb-browser-suite` (base: `8219d1e5b`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Exclusive Scope**: `crates/sex-web/src/autofill_passkey.rs`, `crates/sex-web/src/privacy_shields.rs`, `crates/sex-web/src/lib.rs`, `docs/handoff/ledger/2026-12-02-w18-l2-sexweb-browser-suite.md`

## Implemented Changes

### 1. Unified Chastity/Passkey Autofill Controller (`crates/sex-web/src/autofill_passkey.rs`, exported from `crates/sex-web/src/lib.rs`)
- Implemented `#![no_std]` + `alloc` [`AutofillController`], [`FormFieldKind`] (`Username`, `Password`, `NewPassword`, `OneTimeCode`, `PasskeyConditional`), and [`AutofillPolicy`]:
  - **Strict Same-Origin & Secure Context Enforcement**: Normalizes origins (`scheme://host[:port]`, stripping default ports `443`/`80`), enforces HTTPS (with configurable `http://localhost` / `*.localhost` / loopback exception), and matches Chastity password/OTP entries strictly by canonical origin while validating Passkey RP IDs through `webauthn::validate_rp_id`.
  - **Zero Silent / Cross-Origin / Hidden-Field Autofill**: Rejects hidden, offscreen, zero-opacity, readonly, and disabled inputs (`HiddenOrInertField`), cross-origin iframes (`CrossOriginFrame`), cross-origin form submission targets (`CrossOriginFormAction`), and any fill call lacking an explicit user gesture (`UserGestureRequired`).
  - **Phishing & Lookalike Warning Gate**: Flags punycode (`xn--`) IDN labels, non-ASCII homoglyphs, and confusable-skeleton / bounded-edit-distance lookalikes against saved origins (`PhishingWarning`), gating fill execution behind explicit user acknowledgement (`acknowledged_warning`).
  - **Conditional-UI Candidate Ranking**: Integrates `PasskeyVault` and Chastity `PasswordCredential` entries with deterministic passkey-first, exact-origin, pinned, frequency, and recency ranking; suppresses existing passwords on `NewPassword`, scopes `OneTimeCode` to OTP-enabled entries, and enforces `user_verified` for Passkey fills.
- Added 4 unit tests covering same-origin/HTTPS gating, hidden-field/cross-origin/no-gesture rejection, punycode/lookalike phishing warnings, and Conditional-UI passkey/password/OTP ranking.

### 2. Kaleidoscope Privacy Shields v2 (`crates/sex-web/src/privacy_shields.rs`, exported from `crates/sex-web/src/lib.rs`)
- Implemented `#![no_std]` + `alloc` [`PrivacyShields`], [`ShieldLevel`] (`Standard`, `Strict`, `Custom(ShieldConfig)`), and [`FingerprintGuard`]:
  - **CNAME-Cloaked Tracker Unwrapping**: Extends `DomainBlocker` with `DEFAULT_CNAME_TRACKER_RULES` and inspects resolved DNS CNAME chains (`check_request_with_cname`), blocking first-party subdomains that resolve across `eTLD+1` boundaries to known tracker targets (`BlockedCnameCloak`) while honoring per-site shield overrides and exceptions.
  - **Deterministic Per-`eTLD+1`-Session Fingerprint Farbling (`FingerprintGuard`)**: Derives SHA-256 keyed 64-bit seeds per `(session_secret, eTLD+1, surface)` across `Canvas2d`, `WebGl`, and `AudioContext` readbacks; applies layout-preserving `±1` RGB LSB farbling (alpha untouched) and sub-audible `±1e-6` audio micro-jitter that remain stable across subdomains within a session but unlinkable across sites or rotated sessions.
  - **Bounce-Tracking Redirect Chain Detector & Storage Purge**: Tracks intermediate stateful redirect hops lacking user interaction (`inspect_redirect_chain`), exempts user-interacted SSO origins (`record_user_interaction`), queues ephemeral storage purges with configurable grace windows (`3_600_000ms` Standard, `0ms` Strict), and drains due purges (`collect_due_storage_purges`).
  - **`Sec-GPC: 1` Header Policy**: Exposes `gpc_header_for_site` and idempotent `apply_privacy_headers` honoring per-site shield overrides.
- Added 4 unit tests covering CNAME-cloaking unwrapping, deterministic per-`eTLD+1` fingerprint jitter stability and unlinkability, bounce-tracker detection/SSO exemption/storage purge, and `Sec-GPC: 1` policy.

## Verification

| Check | Result |
| --- | --- |
| `cargo test --locked -p sex-web` | **PASS** (134 unit tests incl. 8 new + 29 integration tests = 163 passed, 0 failed, 0 warnings in `sex-web`) |
