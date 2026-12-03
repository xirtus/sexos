# Wave 32 Lane 4 — Strict PKU Site Isolation & Out-of-Process `<iframe>` (OOPIF) Architecture

- **Date**: 2026-12-03
- **Branch**: `next-wave/w32-l4-oopif-site-isolation`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Scope**: `crates/sex-web/src/oopif_isolation.rs`, `docs/handoff/ledger/2026-12-03-w32-l4-oopif-site-isolation.md` (intentionally did not modify `crates/sex-web/src/lib.rs` so integration wiring has zero merge conflicts)

## Summary

Implemented pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-external-dependency Strict PKU Site Isolation and OOPIF `<iframe>` primitives in `crates/sex-web/src/oopif_isolation.rs` (1,938 lines):

1. **Origin-Keyed Agent Clusters & PKU Domain Allocation (`OriginTuple`, `Origin`, `SiteInstance`, `SiteIsolationManager`)**:
   - Normalizes and parses tuple origins `(scheme, host, port)` (including IPv6 literals and default scheme ports) alongside unique `Origin::Opaque(OpaqueOriginId)` sandbox origins.
   - Maps each distinct active origin to a dedicated `SiteInstance` with its own hardware PKU key (`pku_key: u8` in `1..=15`), `ProcessId`, `ProtectionDomainId`, and `JsHeapId`, plus `compute_site_pkru_mask` / `pkru_key_perm` helpers verifying mutual `PKRU_DENY_ALL` isolation between cross-origin domains and `PKRU_READ_ONLY` on key `0`.
   - Reference-counts `frame_count` per `SiteInstance` to reclaim PKU keys on frame removal or cross-origin navigation, returning `SiteIsolationError::PkuKeysExhausted` rather than ever aliasing two cross-origin frames onto one PKU key.
   - Provides `verify_isolation_invariant()` auditing full key/process/PD/heap/origin disjointness.
2. **Frame Tree & OOPIF `<iframe>` Manager (`FrameTree`, `FrameNode`, `SandboxFlags`, `XFrameOptions`, `CspFrameAncestors`, `FrameNavigationPolicy`)**:
   - Enforces HTML `sandbox` bitflags (`ALLOW_SCRIPTS`, `ALLOW_SAME_ORIGIN`, `ALLOW_FORMS`, `ALLOW_POPUPS`, `ALLOW_MODALS`) with `SandboxFlags::parse_attribute`. Any sandboxed iframe lacking `ALLOW_SAME_ORIGIN` receives a newly minted unique `Origin::Opaque` and its own OOPIF `SiteInstance` / PKU key even when its URL matches its parent.
   - Enforces `X-Frame-Options` (`Deny`, `SameOrigin`) and CSP `frame-ancestors` (`'none'`, `'self'`, origin list, scheme source, `*`) across the **entire ancestor chain** before committing `create_iframe` or `navigate_frame` (blocking nested `A -> B -> A` and `B -> A -> A` clickjacking chains, as well as opaque ancestors).
   - Implements CSP Level 2/3 precedence where `frame-ancestors` overrides `X-Frame-Options`.
   - Enforces `MAX_IFRAME_DEPTH = 16` (`FrameError::MaxDepthExceeded`) and supports recursive subtree removal with automatic PKU key reclamation.
3. **Cross-Frame `window.postMessage` Router (`PostMessageEnvelope`, `TargetOrigin`, `Transferable`, `DeliveredPostMessage`, `FrameTree::post_message`)**:
   - Authoritatively stamps `source_origin` from the sender frame's active origin.
   - Validates `TargetOrigin::Exact(OriginTuple)` against the recipient frame's **current** `active_origin` at delivery time, dropping mismatched messages with `PostMessageError::OriginMismatch` (including post-navigation origin swaps and opaque sandbox targets) for zero credential leakage.
   - Supports `Transferable::MessagePort` and `Transferable::ArrayBuffer` (re-tagging `owner_pku_key` to the recipient's PKU key), duplicate transfer ID rejection, and `MAX_POST_MESSAGE_BYTES` / `MAX_POST_MESSAGE_TRANSFERS` bounds.

## Integration Note

At integration, wire `pub mod oopif_isolation;` in `crates/sex-web/src/lib.rs` (and optional re-exports of `OriginTuple`, `Origin`, `SiteInstance`, `SiteIsolationManager`, `SandboxFlags`, `XFrameOptions`, `CspFrameAncestors`, `FrameNavigationPolicy`, `FrameTree`, `FrameNode`, `PostMessageEnvelope`, `TargetOrigin`, `Transferable`, `MAX_IFRAME_DEPTH`).

## Verification

- `rustc --edition=2021 --test -D warnings crates/sex-web/src/oopif_isolation.rs -o /tmp/w32_l4_test && /tmp/w32_l4_test`: **12 passed, 0 failed** (0 warnings)
- `#![no_std]` + `extern crate alloc;` submodule compile (`rustc --edition=2021 --crate-type lib -D warnings`): **PASS** (0 warnings)
- `#![no_std]` + `extern crate alloc;` submodule test run (`rustc --edition=2021 --test -D warnings`): **12 passed, 0 failed** (0 warnings)
