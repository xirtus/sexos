# Wave 36 Lane 6 — Live `SexFiles` Origin-Quota Encrypted Web Storage Store

- **Date:** 2026-12-03
- **Lane:** W36-L6
- **Branch:** `next-wave/w36-l6-sexfiles-idb-cache-backing`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Scope:** `servers/sexfiles/src/web_storage_store.rs`, `servers/sexfiles/src/io_pipeline.rs`, `docs/handoff/ledger/2026-12-03-w36-l6-sexfiles-idb-cache-backing.md`

## Summary

Implemented `SexFiles`'s **`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency** Origin-Quota Encrypted Web Storage Store in `servers/sexfiles/src/web_storage_store.rs` and mounted `pub mod web_storage_store;` in `servers/sexfiles/src/io_pipeline.rs`:

1. **Core Exported Types:** `WebStorageVault`, `StorageBucketKind` (`IndexedDb` | `HttpCache` | `CacheStorage` | `Opfs`), `OriginQuota`, `EncryptedBlobRecord`, `WebStorageError`, `EvictionReport`, `ClearSiteDataReport`, and `VaultStats`.
2. **Per-Origin Derived Keys & Pure-Rust ChaCha20 + HMAC-SHA256-128 AEAD:** Every origin derives independent 256-bit ChaCha20 encryption and HMAC-SHA256 authentication subkeys from `(master_key, origin, key_epoch, salt)`. Each record is sealed Encrypt-then-MAC with a unique 96-bit nonce and a 128-bit HMAC-SHA256-128 integrity tag binding `(origin, bucket_kind, key, key_epoch, nonce, ciphertext)` verified in constant time before decryption. Pure-Rust SHA-256, HMAC-SHA256, and ChaCha20 primitives are verified against FIPS 180-4, RFC 4231, and RFC 8439 test vectors.
3. **Per-Origin Storage Quota & Global Disk-Pressure LRU Eviction:** Enforces per-origin byte ceilings (`WebStorageError::QuotaExceededError`) and global disk-pressure LRU eviction ordered strictly by `(bucket eviction priority, last_accessed_seq)` — evicting `HttpCache` before `CacheStorage` (and non-persistent `IndexedDb`/`Opfs` last) while **never** silently evicting `PersistentStorage`-granted origins (`WebStorageError::GlobalCapacityExceeded` if only persistent records remain).
4. **Instant Cryptographic `clear_site_data(origin)`:** Purges and zeroizes all records for `origin`, zeroizes the origin's active encryption/MAC subkeys and salt, bumps `key_epoch`, and derives fresh keys with a new salt so any previously captured ciphertext is cryptographically unrecoverable without affecting other origins.

## Verification

- `rustc --edition=2021 --test -D warnings servers/sexfiles/src/web_storage_store.rs -o /tmp/w36_l6_test && /tmp/w36_l6_test`: **0 warnings, 10/10 passed**.
- `rustc --edition=2021 --test servers/sexfiles/src/io_pipeline.rs -o /tmp/w36_l6_pipe && /tmp/w36_l6_pipe`: **49/49 passed** (10 new `web_storage_store` unit tests + 39 existing `io_pipeline` & subsystem tests).
- `cargo check --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -p sexfiles`: **PASS** (0 warnings in `web_storage_store.rs`).

## Files Touched

- `servers/sexfiles/src/web_storage_store.rs` (created)
- `servers/sexfiles/src/io_pipeline.rs` (mounted `pub mod web_storage_store;`)
- `docs/handoff/ledger/2026-12-03-w36-l6-sexfiles-idb-cache-backing.md` (created)
