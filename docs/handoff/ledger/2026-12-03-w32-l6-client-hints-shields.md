# Wave 32 Lane 6 — User-Agent Client Hints, Permissions-Policy & Anti-Fingerprinting Shields

- **Date**: 2026-12-03
- **Branch**: `next-wave/w32-l6-client-hints-shields`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Scope**: `crates/sex-web/src/client_hints_shields.rs`, `docs/handoff/ledger/2026-12-03-w32-l6-client-hints-shields.md` (`crates/sex-web/src/lib.rs` intentionally untouched for conflict-free integration)

## Summary

Implemented `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency User-Agent Client Hints, `Permissions-Policy`, and deterministic anti-fingerprinting shields in `crates/sex-web/src/client_hints_shields.rs`:

1. **User-Agent Client Hints (`UserAgentHints`, `ClientHint`, `AcceptChStore`, `BrandVersion`, `Origin`)**:
   - Always emits low-entropy hints (`Sec-CH-UA`, `Sec-CH-UA-Mobile`, `Sec-CH-UA-Platform`) formatted per RFC 8941 Structured Fields with deterministic GREASE brand rotation (defaulting to `"Not(A:Brand";v="99"`).
   - Strictly gates high-entropy hints (`Sec-CH-UA-Full-Version-List`, `Sec-CH-UA-Arch`, `Sec-CH-UA-Bitness`, `Sec-CH-UA-Model`, `Sec-CH-UA-Platform-Version`) on HTTPS origins with explicit `Accept-CH` opt-in stored in `AcceptChStore`.
   - Never leaks high-entropy hints to third-party subresources unless explicitly delegated by the document's `Permissions-Policy` (`ch-ua-*` features), and suppresses all high-entropy hints under `ShieldLevel::Strict`.
2. **`Permissions-Policy` Engine (`PermissionsPolicy`, `PolicyFeature`, `Allowlist`, `FramePolicyContext`)**:
   - Supports `Camera`, `Microphone`, `Geolocation`, `Fullscreen`, `Payment`, `Usb`, `Midi`, `WebXr` (`xr-spatial-tracking` / `webxr`), `ClipboardWrite`, and `ch-ua-*` delegation directives.
   - Parses RFC 8941 structured dictionary headers (`camera=()`, `geolocation=(self "https://maps.example.com")`, `fullscreen=*`, `payment=("https://pay.example.com")`).
   - Evaluates allowlists across arbitrary document and nested `<iframe>` ancestor chains, honoring both per-frame HTTP `Permissions-Policy` headers and `<iframe allow="...">` container policies.
3. **Deterministic Anti-Fingerprinting Shields (`FingerprintShield`, `ShieldLevel`)**:
   - `ShieldLevel::Off`, `ShieldLevel::Standard`, and `ShieldLevel::Strict`.
   - Per-origin + per-session keyed FNV-1a + SplitMix64 PRNG injecting sub-perceptual `±1` LSB noise into Canvas2D/WebGL RGBA8 readbacks (skipping alpha and fully transparent pixels) and `±AUDIO_LSB_EPSILON` (`2^-23`) noise into `AudioBuffer` float32 probes — deterministic within the same `(session, origin)` and unlinkable across origins or sessions.
   - Bucketizes `navigator.hardwareConcurrency` (`4` or `8`) and `navigator.deviceMemory` (`4` or `8` GiB), and caps local font enumeration to `STANDARD_SYSTEM_FONTS` / `STRICT_SYSTEM_FONTS`.

## Verification

- `rustc --edition=2021 --test -D warnings crates/sex-web/src/client_hints_shields.rs -o /tmp/w32_l6_test && /tmp/w32_l6_test`: **12 passed, 0 failed, 0 warnings**
- `#![no_std]` + `extern crate alloc;` submodule compile (`--crate-type=lib -D warnings` and `--test -D warnings`): **12 passed, 0 failed, 0 warnings**
- `crates/sex-web/src/lib.rs` untouched (ready for integration wiring via `pub mod client_hints_shields;`).
