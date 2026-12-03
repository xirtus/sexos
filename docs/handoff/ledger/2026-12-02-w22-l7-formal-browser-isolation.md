# W22-L7 Handoff Ledger — Formal Browser Origin-Isolation & Security Invariant Proofs

- **Date**: 2026-12-02
- **Lane**: W22-L7 (Formal Browser Origin-Isolation & Security Invariant Proofs)
- **Worktree**: `.worktrees/next-wave/l7-browser-creative`
- **Branch**: `next-wave/w22-l7-formal-browser-isolation`

## Summary

Added a machine-checked integration proof suite in `crates/sex-web/tests/formal_origin_isolation.rs` (16 proof tests) verifying the five core browser security boundaries across `cinema_handoff`, `autofill_passkey`, `privacy_shields`, `webauthn`, and `fetch_streams`.

## Proof Coverage (`crates/sex-web/tests/formal_origin_isolation.rs`)

1. **SXCH Cinema Handoff Origin-Isolation Proof (5 tests)**
   - `proof_sxch_rejects_cross_origin_cookies_on_encode_and_decode`: proves cross-origin cookies (host, subdomain, port mismatch) are rejected on both `encode_cinema_handoff` and forged valid-checksum `SXCH` wire packets in `decode_cinema_handoff`.
   - `proof_sxch_rejects_cross_origin_referrers_on_encode_and_decode`: proves cross-origin referrers are rejected on both encode and forged wire decode.
   - `proof_sxch_rejects_https_to_http_scheme_downgrades`: proves `https -> http` scheme downgrades on stream URL or referrer are rejected.
   - `proof_sxch_rejects_forbidden_schemes_javascript_file_data`: proves `javascript:`, `file:`, `data:`, `blob:`, `ftp:`, `about:`, `ws:`, `wss:` (including mixed-case) are rejected across `stream_url`, `security_scope.origin`, and `referrer`.
   - `proof_sxch_rejects_crlf_and_nul_header_injection`: proves `\r`, `\n`, `\r\n`, `\0`, and empty cookie tokens are rejected on both encode and forged wire decode, with a positive round-trip control.

2. **Autofill/Passkey Zero-Leakage Proof (5 tests)**
   - `proof_autofill_never_fills_on_insecure_non_localhost_http`: proves `query_candidates`, `fill_password`, `fill_one_time_code`, and `fill_passkey` reject insecure `http://` (non-localhost), `ftp://`, and `file://` origins; validates `allow_localhost_http` toggle.
   - `proof_autofill_never_fills_cross_origin_iframes_or_form_actions`: proves cross-origin iframe and cross-origin `form_action_origin` fills are rejected with zero credentials leaked.
   - `proof_autofill_never_fills_hidden_zero_opacity_or_inert_fields`: proves `visible=false`, `opacity_zero=true`, `offscreen=true`, `readonly=true`, and `disabled=true` fields are always rejected.
   - `proof_autofill_never_fills_without_explicit_user_gesture`: proves `user_gesture=false` blocks password, TOTP, and passkey fills, and `user_verified=false` blocks passkey fills.
   - `proof_autofill_always_flags_punycode_homoglyph_and_lookalike_domains`: proves ACE punycode (`xn--`), Cyrillic/Greek non-ASCII homoglyphs, and ASCII confusable lookalikes always emit `PhishingWarning` and block unacknowledged fills.

3. **Privacy Shields v2 Determinism & Isolation Proof (2 tests)**
   - `proof_fingerprint_guard_determinism_within_etld_and_isolation_across_origins`: proves `FingerprintGuard` produces bit-identical Canvas2D, WebGL, and AudioContext seeds/jitter within `(session, eTLD+1)` (including multi-label public suffixes), preserves Alpha and sub-perceptual bounds, produces pairwise-distinct jitter across distinct `eTLD+1` origins, and rotates cleanly on `rotate_session`.
   - `proof_privacy_shields_catches_cname_cloaked_trackers_and_bounce_chains`: proves all `DEFAULT_CNAME_TRACKER_RULES` cloaked behind first-party subdomains are caught as `BlockedCnameCloak` (while same-`eTLD+1` CNAMEs are allowed), and validates bounce-tracking redirect chain detection, user-interaction exemption, Standard grace window, and Strict immediate purge.

4. **WebAuthn Monotonic SignCount & RP ID Proof (2 tests)**
   - `proof_webauthn_monotonic_sign_count_rejects_cloned_authenticator_rollback`: proves `verify_sign_count` and `PasskeyVault::verify_assertion_auth_data` reject any `signCount <= previous_sign_count` without mutating vault state, and enforce `rpIdHash`, `UP`, and `BS -> BE` flag invariants.
   - `proof_webauthn_enforces_strict_registrable_suffix_rp_id_rules`: proves exact-origin and registrable parent-suffix matching, localhost HTTP exception, and rejection of bare TLDs, multi-label public suffixes, partial-label attacks, sibling/subdomain escalations, insecure HTTP, and IP literals (including end-to-end `PasskeyVault::authenticate` cross-origin rejection).

5. **Fetch CORS & Forbidden Header Proof (2 tests)**
   - `proof_fetch_request_guard_blocks_all_forbidden_headers_case_insensitively`: proves `Headers` with `HeaderGuard::Request` (and `FetchRequest::with_header`) blocks `Cookie`, `Host`, `Origin`, `Sec-*`, `Proxy-*`, and all Fetch forbidden headers across lowercase, UPPERCASE, Title-Case, and alternating-case permutations on `set`/`append`/`delete`, plus CRLF value injection, `HeaderGuard::Response`, and `HeaderGuard::Immutable`.
   - `proof_fetch_cors_same_origin_preflight_and_credential_invariants`: proves forbidden methods (`CONNECT`/`TRACE`/`TRACK`), `CorsMode::SameOrigin` enforcement, CORS preflight `OPTIONS` generation without credentials, and `FetchResponse::validate_cors` rules (including wildcard `*` rejection with `CredentialsMode::Include`).

## Verification

- `cargo test --locked -p sex-web --test formal_origin_isolation` — **16 passed, 0 failed, 0 warnings**
- `cargo test --locked -p sex-web` — **187 passed, 0 failed, 0 warnings** (142 unit + 45 integration across 9 test binaries)

## Files Touched

- `crates/sex-web/tests/formal_origin_isolation.rs` (new)
- `docs/handoff/ledger/2026-12-02-w22-l7-formal-browser-isolation.md` (new)
