# Wave 16, Lane 8 — SexHTTP RFC 7541 Dynamic HPACK/Huffman & Connection Coalescer

- **Branch**: `next-wave/w16-l8-sexhttp-zeroalloc-hpack`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Write Scope**: `crates/sex-http/src/{hpack_dynamic.rs,conn_coalesce.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w16-l8-sexhttp-zeroalloc-hpack.md`

## Summary of Changes

1. **RFC 7541 Dynamic HPACK Table & Appendix B Canonical Huffman Codec (`crates/sex-http/src/hpack_dynamic.rs`)**:
   - Implemented `#![no_std]` + `alloc` `DynamicTable` with FIFO eviction, exact RFC 7541 §4.1 `name.len() + value.len() + 32` byte accounting, §4.2 `set_max_size` updates, §4.4 oversized-entry clear semantics, and combined static+dynamic lookup (`get_hpack`, `lookup`).
   - Implemented RFC 7541 Appendix B canonical Huffman codec (`huffman_encode`, `huffman_decode`, `huffman_encode_into`, `huffman_decode_into`, `huffman_encoded_len`) backed by a compile-time `const fn` canonical decode table (`CanonicalDecodeTable`) with strict §5.2 EOS padding validation (`<= 7` all-ones bits), EOS-in-data rejection, and zero-panic malformed input rejection.
   - Implemented stateful `HpackEncoder` and `HpackDecoder` supporting indexed fields, incremental/without/never-indexed literals, and wire dynamic table size updates bounded by `SETTINGS_HEADER_TABLE_SIZE`.
   - Added 6 unit tests covering RFC 7541 Appendix C Huffman vectors (`www.example.com`, `no-cache`, `custom-key`, `custom-value`), all-256-octet roundtrip, invalid EOS padding & EOS-in-data rejection, dynamic table FIFO eviction & resize, stateful encoder/decoder roundtrip with dynamic resize, and RFC 7541 Appendix C.4 wire blocks.

2. **RFC 9113 §9.1.1 / RFC 9114 HTTP/2 & HTTP/3 Connection Coalescer (`crates/sex-http/src/conn_coalesce.rs`)**:
   - Implemented `#![no_std]` + `alloc` `ConnCoalescer` matching candidate HTTPS origins against active TLS H2/H3 connections by shared resolved IPv4/IPv6 address and X.509 SAN exact or single-label leftmost wildcard matching (`san_matches_host`, e.g. `*.cdn.example.com`).
   - Implemented `record_misdirected_421` origin blacklisting per connection and primary-origin pair to split misdirected origins cleanly onto dedicated connections.
   - Enforced HTTPS-only cross-origin coalescing, draining-connection exclusion, and mTLS client-cert / credential-partition isolation, plus `CoalescerTelemetry` (`handshakes_saved`, `same_origin_reuses`, `new_connections`, `misdirected_421_splits`, `san_mismatches`).
   - Added 4 unit tests covering SAN wildcard/exact matching rules, H2/H3 shared-IP + wildcard coalescing & telemetry, `421 Misdirected Request` origin split, and non-HTTPS / draining / mTLS isolation.

3. **Module Wiring (`crates/sex-http/src/lib.rs`)**:
   - Exported `pub mod conn_coalesce;` and `pub mod hpack_dynamic;`.

## Verification Results

- `cargo test --locked -p sex-http`: **PASS**
  - **83/83 passed** (10 new tests: 6 in `hpack_dynamic`, 4 in `conn_coalesce`), 0 failed, 0 ignored, 0 new warnings.
