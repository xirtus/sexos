# Wave 19, Lane 10 — SexFiles Compress/AEAD/Snapshot & Web Autofill/Shields Fuzz Targets

- **Branch**: `next-wave/w19-l10-fuzz-sexfiles-store`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`
- **Write Scope**: `fuzz/Cargo.toml`, `fuzz/fuzz_targets/fuzz_sexfiles_compress_aead.rs`, `fuzz/fuzz_targets/fuzz_web_autofill_shields.rs`, `fuzz/seeds/fuzz_sexfiles_compress_aead/*`, `fuzz/seeds/fuzz_web_autofill_shields/*`, `.github/workflows/assurance.yml`, `docs/handoff/ledger/2026-12-02-w19-l10-fuzz-sexfiles-store.md`

## Summary of Changes

1. **SexFiles Storage Pipeline Fuzz Target (`fuzz/fuzz_targets/fuzz_sexfiles_compress_aead.rs`)**:
   - Includes the 5 self-contained pure-Rust `servers/sexfiles/src/` modules directly via `#[path = "../../servers/sexfiles/src/..."]` (`compress`, `crypto_extent`, `extent_btree`, `snapshot_diff`, `quota_guard`), avoiding `sex-pdx` x86_64 inline-asm host incompatibility and keeping `fuzz/Cargo.lock` untouched.
   - Fuzzes LZ4-lite header parsing, raw/forged-header decompression, and `compress_block_with_config` round-trips; ChaCha20-Poly1305 per-extent nonce/AAD derivation, seal/open round-trips, tamper detection, and failure zeroization; `ExtentBTree` insert/lookup/split/punch_hole/truncate with `verify_invariants()`; `snapshot_diff` raw & re-checksummed `SXSD` send-stream decoding plus full `diff_snapshots` -> `encode_send_stream` -> `decode_send_stream` -> `apply_send_stream` SHA-256 convergence; and `QuotaGuard` two-phase reserve/commit/rollback/release & token-bucket IOPS rate limiting.
   - Added 4 seed files under `fuzz/seeds/fuzz_sexfiles_compress_aead/`.

2. **Web Autofill/Passkey & Privacy Shields Fuzz Target (`fuzz/fuzz_targets/fuzz_web_autofill_shields.rs`)**:
   - Fuzzes `sex_web::autofill_passkey` (`AutofillController`, `AutofillPolicy`, `has_punycode_label`, `has_non_ascii_host`, phishing/lookalike inspection, secure-context / cross-origin / hidden-field / user-gesture gates, and Conditional-UI Passkey + Chastity password/OTP candidate ranking & fills).
   - Fuzzes `sex_web::privacy_shields` (`etld_plus_one`, `FingerprintGuard` Canvas2D/WebGL alpha-preserving farbling & AudioContext micro-jitter, `PrivacyShields` CNAME-cloaking unwrapping, bounce-tracking redirect-chain detection & ephemeral storage purges, and `Sec-GPC` header application).
   - Added 4 seed files under `fuzz/seeds/fuzz_web_autofill_shields/`.

3. **CI & Manifest Registration (`fuzz/Cargo.toml`, `.github/workflows/assurance.yml`)**:
   - Registered `fuzz_sexfiles_compress_aead` and `fuzz_web_autofill_shields` in `fuzz/Cargo.toml` and `.github/workflows/assurance.yml`, bringing CI fuzz bins from **43** to **45** (`total_fuzz_targets = 71`, `seeded_fuzz_targets = 71`).
   - Added `servers/sexfiles/**` to the `pull_request` and `push` path triggers in `.github/workflows/assurance.yml`.

## Verification Results

- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings in both new targets; `fuzz/Cargo.lock` unchanged).
- `.github/workflows/assurance.yml` YAML validation (`ruby -ryaml`): **PASS** (valid YAML; all 6 jobs intact).
- `python3 scripts/tests/test_competitive_matrix.py`: **PASS** (6/6 tests OK; `ci_fuzz_bin_count=45`, `total_fuzz_targets=71`, `seeded_fuzz_targets=71`).
