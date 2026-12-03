# Wave 30, Lane 3 — W3C WebCrypto (`crypto.subtle`) Engine

- **Branch**: `next-wave/w30-l3-webcrypto-subtle`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Scope**: `crates/sex-js/src/webcrypto_subtle.rs` (standalone module; `crates/sex-js/src/lib.rs` intentionally untouched for 0-conflict integration)

## Summary of Changes

1. **Pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, Zero-Dependency WebCrypto Core (`crates/sex-js/src/webcrypto_subtle.rs`)**:
   - **FIPS 180-4 Hash Primitives**: `sha256`, `sha384`, `sha512`, `digest_hash`, plus streaming `Sha256`, `Sha384`, `Sha512` hashers.
   - **RFC 2104 HMAC**: `hmac`, `hmac_sha256`, `hmac_sha384`, `hmac_sha512`, and constant-time `hmac_verify` built on `ct_eq`, with temporary key/pad scrubbing via `zeroize`.
   - **RFC 5869 HKDF**: `hkdf_extract`, `hkdf_expand` (enforcing `<= 255 * HashLen` and PRK length), and `hkdf_derive_bits` (enforcing byte-aligned bit lengths).
   - **RFC 8018 PBKDF2**: `pbkdf2_derive_bits` (rejecting `iterations == 0` and non-byte-aligned bit lengths with `CryptoError::OperationError`).
   - **NIST SP 800-38D AES-GCM**: Full FIPS 197 AES-128 & AES-256 key schedule, S-Box, `SubBytes`/`ShiftRows`/`MixColumns`, GCTR counter mode, branchless constant-time GF(2^128) `gf128_mul` & GHASH, 96-bit and arbitrary-length IV `J0` derivation, 128-bit (and configurable W3C) authentication tag, and constant-time tag verification that zeroizes the plaintext buffer and returns `Err(CryptoError::OperationError)` on authentication failure.
   - **CSPRNG (`ChaCha20Rng`)**: RFC 8439 20-round ChaCha20 generator exposing `get_random_values` (enforcing the W3C 65,536-byte `QuotaExceededError` limit) and RFC 4122 v4 `random_uuid`.
   - **W3C `CryptoKey` & `SubtleCrypto` API**:
     - `KeyUsage` bitflags (`ENCRYPT`, `DECRYPT`, `SIGN`, `VERIFY`, `DERIVE_KEY`, `DERIVE_BITS`, `WRAP_KEY`, `UNWRAP_KEY`) with strict per-operation enforcement.
     - `extractable` enforcement refusing `export_key` with `CryptoError::InvalidAccessError` when `extractable == false`, plus `Drop` zeroization of key material.
     - `import_key` / `export_key` supporting `KeyFormat::Raw` and `KeyFormat::Jwk` (unpadded Base64URL `kty: "oct"`, `k`, `alg`, `ext`, `key_ops`).
     - `digest`, `generate_key`, `sign`, `verify`, `encrypt`, `decrypt`, `derive_bits`, `get_random_values`, `random_uuid`.

## Integration Note

Wire in `crates/sex-js/src/lib.rs` at merge time with:
```rust
pub mod webcrypto_subtle;
```

## Verification

1. **Standalone test binary (`-D warnings`)**:
   - Command: `rustc --edition=2021 --test -D warnings crates/sex-js/src/webcrypto_subtle.rs -o /tmp/w30_l3_test && /tmp/w30_l3_test`
   - Result: **12 passed; 0 failed; 0 ignored; 0 warnings**
   - Covered NIST/RFC vectors & invariants:
     - FIPS 180-4 SHA-256, SHA-384, SHA-512 (including streaming equivalence)
     - RFC 4231 HMAC-SHA256 (Cases 1, 2, 6 + 1-bit tamper rejection)
     - RFC 5869 HKDF-SHA256 Case 1 (PRK, OKM, and max-length overflow rejection)
     - RFC 6070 PBKDF2-HMAC-SHA256 (`c = 1, 2, 4096` + `c = 0` rejection)
     - NIST SP 800-38D AES-128-GCM (Cases 1, 2, 4, and Case 5 non-96-bit IV)
     - NIST SP 800-38D AES-256-GCM (Case 16 + tampered ciphertext, AAD, and tag rejection)
     - Non-extractable key export refusal & HKDF extractable import refusal
     - `KeyUsage` bit enforcement across AES-GCM, HMAC, and HKDF
     - JWK import/export round-trip (`kty: "oct"`, `alg`, `ext`, `key_ops`, `k`)
     - `SubtleCrypto::digest` & `SubtleCrypto::derive_bits`
     - `ChaCha20Rng::get_random_values` 65,536-byte `QuotaExceededError` boundary & RFC 4122 v4 `random_uuid` format/uniqueness
2. **`#![no_std]` submodule compile check (`-D warnings`)**:
   - Compiled `webcrypto_subtle.rs` as a `pub mod` inside a `#![no_std]` + `extern crate alloc;` library crate: **0 errors, 0 warnings**.
