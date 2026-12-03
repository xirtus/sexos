# Wave 11 / L8 — SexFiles Transparent Compression & Per-Extent AEAD

- **Date**: 2026-12-02
- **Branch**: `next-wave/w11-l8-sexfiles-compress-enc`
- **Scope**: `servers/sexfiles/src/compress.rs`, `servers/sexfiles/src/crypto_extent.rs`, `servers/sexfiles/src/lib.rs`, `servers/sexfiles/src/main.rs`

## What Changed

1. **LZ4-Lite Block Compressor & Decompressor (`servers/sexfiles/src/compress.rs`)**
   - Pure-Rust `#![no_std]` + `alloc` LZ4-lite block codec with a bounded 1024-entry (`4 KiB` stack) hash table, purely iterative loops (no recursion), and zero panics on malformed/truncated inputs.
   - 5-byte self-describing block header (`magic=0xA0 | mode`, 4-byte LE `orig_len`).
   - Automatic incompressible-block bypass: if compressed output does not beat `CompressConfig::max_ratio_permille` (default `950`, i.e., `>= 5%` savings) or would reach `>= input.len()`, emits `FLAG_RAW` with verbatim payload for zero expansion overhead on random/media data.
   - Strict decompression bounds enforcement against both header `orig_len` and caller `max_out_len`, rejecting bad headers, zero/out-of-bounds offsets, length overflows, truncated streams, and trailing bytes.

2. **RFC 8439 ChaCha20-Poly1305 Per-Extent AEAD (`servers/sexfiles/src/crypto_extent.rs`)**
   - Pure-Rust `#![no_std]` + `alloc` RFC 8439 ChaCha20-Poly1305 implementation (256-bit key, 96-bit nonce, 128-bit Poly1305 tag).
   - Per-extent `ExtentContext { inode_id, extent_idx, generation, flags }`:
     - Deterministic 96-bit nonce derived from `(inode_id, extent_idx, generation)` via domain-separated ChaCha20 permutation.
     - Canonical 16-byte AAD binding `(inode_id, extent_idx, flags)` to block cross-inode replay, extent swaps, and flag downgrades.
   - Constant-time Poly1305 26-bit limb MAC & tag comparison (`ct_eq_tag`), failed in-place decryption zeroizes the buffer before returning `CryptoError::AuthenticationFailed`.
   - Intermediate ChaCha20 state, keystream blocks, and Poly1305 state/OTK zeroized on drop via volatile writes + `SeqCst` compiler fences.

3. **Exports (`servers/sexfiles/src/lib.rs`, `servers/sexfiles/src/main.rs`)**
   - Exported `pub mod compress;` and `pub mod crypto_extent;` in `lib.rs` and wired both modules into `main.rs` (`main.rs` is 100 lines; `backends/diskfs.rs` untouched).

## Verification

| Check | Result |
| --- | --- |
| `rustc --edition=2021 -D warnings --test servers/sexfiles/src/compress.rs` | PASS (9/9 tests, 0 warnings) |
| `rustc --edition=2021 -D warnings --test servers/sexfiles/src/crypto_extent.rs` | PASS (6/6 tests incl. RFC 8439 §2.8.2 vector, 0 warnings) |
| `bash scripts/sexfiles_page_cache_host_gate.sh` | PASS (14/14 tests) |
| `cargo +nightly check -p sexfiles --target x86_64-sex.json -Z build-std=core,compiler_builtins,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec` | PASS (both `lib` and `bin`, 0 warnings in new modules) |
