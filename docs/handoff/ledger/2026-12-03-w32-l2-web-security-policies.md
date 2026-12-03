# Wave 32 Lane 2 — Kaleidoscope Full Web Security Policy Engine

- **Date:** 2026-12-03
- **Lane:** W32-L2
- **Branch:** `next-wave/w32-l2-web-security-policies`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`

## Summary

Implemented Kaleidoscope's standalone `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency **Web Security Policy Engine** in `crates/sex-http/src/web_security_policy.rs` (2,204 lines) without modifying `crates/sex-http/src/lib.rs` (deferred to integration to guarantee zero merge conflicts).

## Architecture & Spec Coverage

- **URL, Origin & Schemeful-Site Primitives:**
  - `ParsedUrl`, `Origin` (`Opaque`, `Tuple`), `registrable_domain` (with IP literal and common two-label public-suffix handling), `is_same_origin`, `is_same_site` (schemeful), `schemeful_site`, and `is_potentially_trustworthy`.
- **CORS Engine (`CorsPolicy`, `CorsRequest`, `CorsDecision`, `CorsCredentialsMode`, `CorsPreflightCache`):**
  - Fetch §2.2.2 classification of CORS-safelisted methods (`GET`, `HEAD`, `POST`) and CORS-safelisted request headers (`accept`, `accept-language`, `content-language`, simple `range`, and safelisted `content-type` essences with 128-byte and unsafe-byte checks) vs. preflight-required (`OPTIONS`) requests.
  - Evaluates `Access-Control-Allow-Origin`, `Access-Control-Allow-Credentials` (case-sensitive `"true"`), `Access-Control-Allow-Methods`, `Access-Control-Allow-Headers` (excluding `authorization` from `*`), `Access-Control-Expose-Headers`, and `Access-Control-Max-Age` preflight caching (capped at 7200s).
  - Enforces the critical Fetch spec invariant: **`Access-Control-Allow-Origin: *` is rejected (`WildcardOriginWithCredentials`) whenever `credentials == Include`**.
- **Content Security Policy Level 3 (`CspPolicy`, `CspDirective`, `CspSource`, `CspViolationReport`):**
  - Multi-directive parser (`default-src`, `script-src`, `style-src`, `img-src`, `connect-src`, `font-src`, `media-src`, `object-src`, `frame-src`, `frame-ancestors`, `base-uri`, `form-action`, `upgrade-insecure-requests`, `block-all-mixed-content`, `report-uri`, `report-to`) with first-directive-wins duplicate handling and `Enforce` / `Report` dispositions.
  - Supports `'none'`, `'self'`, `'unsafe-inline'` (ignored when nonce/hash/`'strict-dynamic'` present), `'unsafe-eval'`, `'strict-dynamic'`, `'nonce-...'`, `'sha256-...'`/`'sha384-...'`/`'sha512-...'`, scheme sources (`https:`, `data:`), `*`, and host wildcards (`*.cdn.example.com`) with `default-src` fallback (excluding `frame-ancestors`/`base-uri`/`form-action`), URL upgrading, and JSON violation report serialization (`CspViolationReport::to_json`).
- **Cross-Origin Isolation (`CoopPolicy`, `CoepPolicy`, `CorpPolicy`, `is_cross_origin_isolated`, `can_unlock_shared_array_buffer`, `check_corp`):**
  - Enforces `COOP: same-origin` + `COEP: require-corp | credentialless` to compute `crossOriginIsolated` and unlock `SharedArrayBuffer` in secure contexts.
  - Enforces `Cross-Origin-Resource-Policy` (`same-origin`, `same-site`, `cross-origin`) and `COEP: require-corp` blocking on cross-origin no-CORS resources lacking CORP.
- **CHIPS Partitioned SameSite Cookies (`PartitionedCookieJar`, `SameSite`, `PartitionedCookie`, `CookiePartitionKey`):**
  - Enforces `SameSite=None` requires `Secure`, `Partitioned` requires `Secure`, `Secure` requires a trustworthy origin, and `__Secure-` / `__Host-` prefix invariants.
  - Partitions third-party cookies by `(top_level_site, cookie_domain)` so cross-site trackers cannot correlate users across top-level sites, alongside `SameSite::{Strict, Lax, None}` request filtering.
- **Referrer-Policy (`ReferrerPolicy`, `compute_referrer`):**
  - Implements `no-referrer`, `no-referrer-when-downgrade`, `origin`, `origin-when-cross-origin`, `same-origin`, `strict-origin`, `strict-origin-when-cross-origin` (default: full URL on same-origin, origin-only on cross-origin, stripped entirely on `https` -> `http` downgrade), and `unsafe-url`, with last-valid-token comma-list parsing.
- **Unified Facade (`DocumentSecurityPolicy`):**
  - Aggregates CSP (enforce + report-only), COOP, COEP, and Referrer-Policy from HTTP response headers for a document context.

## Verification

1. Standalone unit test suite (`-D warnings`):
   ```bash
   rustc --edition=2021 --test -D warnings crates/sex-http/src/web_security_policy.rs -o /tmp/w32_l2_test && /tmp/w32_l2_test
   ```
   - **Warnings:** 0
   - **Tests:** 12 passed, 0 failed, 0 ignored (0.00s)
   - Coverage: CORS safelisted vs. preflight classification, wildcard-with-credentials refusal, `Authorization` wildcard exclusion + `Access-Control-Max-Age` cache expiry, CSP3 `nonce-`/`sha256-`/`'unsafe-inline'` override + JSON violation report, `'none'`/`default-src` fallback/`*.cdn.example.com`/`upgrade-insecure-requests`, `frame-ancestors` (no `default-src` fallback) + `'strict-dynamic'`, COOP+COEP `crossOriginIsolated` truth table + `SharedArrayBuffer` gating, CORP + `COEP: require-corp` blocking, CHIPS partitioned cookie isolation across top-level sites, `SameSite=None`/`Partitioned`/`__Host-` Secure invariants + `SameSite` modes, `ReferrerPolicy` `https` -> `http` downgrade stripping, and `DocumentSecurityPolicy` facade integration.

2. `#![no_std]` submodule compilation check (`-D warnings`):
   ```bash
   rustc --edition=2021 --crate-type lib -D warnings /tmp/w32_l2_nostd_check.rs -o /tmp/libw32_l2_nostd_check.rlib
   ```
   - **Warnings:** 0, **Errors:** 0 (`#![no_std]` + `alloc` + `#![forbid(unsafe_code)]`).

## Files Touched

- `crates/sex-http/src/web_security_policy.rs` (created, 2,204 lines)
- `docs/handoff/ledger/2026-12-03-w32-l2-web-security-policies.md` (created)
