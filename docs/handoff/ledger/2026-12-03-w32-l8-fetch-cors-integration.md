# Wave 32 Lane 8 — OAuth 2.0 + PKCE (RFC 7636), OIDC CSRF/Nonce Guard, W3C FedCM & Credential Management API

- **Date:** 2026-12-03
- **Lane:** W32-L8
- **Branch:** `next-wave/w32-l8-fetch-cors-integration`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`

## Summary

Created `crates/sex-web/src/oauth_auth_flow.rs` (1,926 lines, pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external crate dependencies) without modifying `crates/sex-web/src/lib.rs` (ready for conflict-free integration wiring via `pub mod oauth_auth_flow;`).

## Implemented Subsystems

| Subsystem | Key Types & Functions | Security Guarantees |
|---|---|---|
| **RFC 7636 PKCE (`S256`)** | `Sha256`, `sha256`, `base64url_encode_no_pad`, `constant_time_eq`, `PkceChallenge`, `PkceMethod`, `validate_pkce_verifier`, `generate_pkce_s256`, `generate_pkce_s256_from_entropy`, `verify_pkce_s256` | Built-in FIPS 180-4 SHA-256 + RFC 4648 Base64URL (no padding), enforces `43..=128` RFC 7636 unreserved alphabet, constant-time challenge verification, redacted `Debug` for `code_verifier` |
| **OAuth 2.0 / OIDC Auth Session State Machine** | `OAuthFlowManager`, `OAuthRequest`, `OAuthCallback`, `VerifiedOAuthSession`, `OAuthError`, `is_valid_https_url`, `is_valid_redirect_uri` | Enforces HTTPS redirect URIs (or `http://127.0.0.1` loopback per RFC 8252 §7.3, rejecting `#` fragments), binds one-shot cryptographic `state` + OIDC `nonce` tokens with TTL expiration, rejects mismatched `state`, replayed callbacks (`StateReplayed`), expired sessions (`SessionExpired`), and OIDC `nonce` tampering (`NonceMismatch`) |
| **W3C FedCM Broker** | `FedCmBroker`, `IdentityProviderConfig`, `FedCmAccount`, `FedCmConsent`, `FedCmRequest`, `FedCmTokenAssertion`, `FedCmError` | Browser-mediated account chooser requiring explicit `UserApproved` / `CollarApproved` consent before releasing an ID token to `rp_origin`, same-origin IdP `config_url` enforcement, returning-user `auto_reauthn` gating, and `prevent_silent_access()` logout mediation |
| **Credential Management API** | `CredentialVault`, `CredentialKind` (`Password` \| `Federated` \| `PublicKeyPasskey`), `StoredCredential`, `CredentialMediation` (`Silent` \| `Optional` \| `Required`), `HttpsOrigin`, `CredentialError` | Strict normalized HTTPS origin isolation (`a.com` never leaks to `b.com`, subdomains, or alternate ports), mediation enforcement, `prevent_silent_access()`, and zero-plaintext `Debug` redaction across all secret fields |

## Verification

1. **Standalone Unit Test Suite (`-D warnings`):**
   ```bash
   rustc --edition=2021 --test -D warnings crates/sex-web/src/oauth_auth_flow.rs -o /tmp/w32_l8_test && /tmp/w32_l8_test
   ```
   - **Warnings:** 0
   - **Tests:** 12 passed, 0 failed, 0 ignored (0.00s)
   - Coverage includes: RFC 7636 Appendix B official `S256` test vector, verifier length/alphabet & entropy validation, HTTPS + `http://127.0.0.1` loopback redirect enforcement, OAuth `state` mismatch & callback replay rejection, TTL expiry & pruning, OIDC `nonce` requirement & verification, FedCM Collar consent gating & `auto_reauthn`, FedCM `prevent_silent_access()` logout mediation, cross-origin `config_url` / HTTP RP rejection, strict origin-bound `CredentialVault` isolation, mediation modes, and zero-plaintext `Debug` redaction across all secret types.

2. **`#![no_std]` Submodule Compilation (`-D warnings`):**
   - Compiled as `pub mod oauth_auth_flow;` inside a `#![no_std]` + `extern crate alloc;` library crate (`--crate-type=lib -D warnings`) and test crate (`--test -D warnings`): **0 warnings, 12/12 PASS**.

## Files Touched

- `crates/sex-web/src/oauth_auth_flow.rs` (created, 1,926 lines)
- `docs/handoff/ledger/2026-12-03-w32-l8-fetch-cors-integration.md` (created)
