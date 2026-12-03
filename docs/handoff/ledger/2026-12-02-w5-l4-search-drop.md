# Wave 5, Lane 4 — Instant Trigram File Search & AirDrop-Style LAN Drop Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w5-l4-search-drop` (base: `8bfa5ef7c`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Exclusive Scope**: `servers/sexfiles/`, `servers/sexnet/`, `docs/handoff/ledger/2026-12-02-w5-l4-search-drop.md`
- **`servers/sexnet/src/main.rs` SHA-256**: Untouched (pin in `scripts/self_wait_pins.py` preserved; `test_self_wait_source.py` 16/16 PASS).

## Implemented Changes

### 1. Instant Incremental Trigram File Search Index (`servers/sexfiles/src/search_index.rs`, `lib.rs`, `main.rs`)
- Implemented a `#![no_std]` + `alloc` [`FileSearchIndex`] indexing `(id, path, size, mtime, is_dir)` using packed lowercase ASCII trigram inverted lists (`BTreeMap<Trigram, Vec<FileId>>`) with sorted `FileId` postings.
- Executes queries via shortest-posting-list-first intersection (switching between two-pointer merge and galloping binary search) with substring verification to eliminate trigram false positives, plus a fallback scan for 1–2 byte queries.
- Ranks hits deterministically with integer-only scoring favoring exact full-path matches, exact basename matches, basename prefixes, basename substrings, full-path prefixes, segment prefixes, and tighter paths, returning top-K [`SearchHit`]s in microseconds across thousands of paths.
- Supports incremental `upsert`, `remove`, and `rename` updates with sorted trigram diffing and automatic empty-posting pruning.
- Mounted as `pub mod search_index;` in `servers/sexfiles/src/lib.rs` and `#[allow(dead_code)] mod search_index;` in `servers/sexfiles/src/main.rs`.

### 2. AirDrop-Style LAN Peer Discovery & Verified File Drop (`servers/sexnet/src/lan_drop.rs`, `web.rs`)
- Mounted `servers/sexnet/src/lan_drop.rs` via `#[allow(dead_code)] #[path = "lan_drop.rs"] pub mod lan_drop;` inside `servers/sexnet/src/web.rs` so `servers/sexnet/src/main.rs` remains untouched.
- Implemented `#![no_std]` + `alloc` [`LanDropSession`] with:
  - Bounded LAN peer table (`MAX_PEERS = 16`) tracking device name, IPv4/IPv6 [`LanEndpoint`], TTL expiry (`expire_peers` + automatic eviction on announce), and trust state (`PeerTrust::{Unknown, PinPending, Trusted}`).
  - 6-digit decimal [`PairingPin`] verification using constant-time byte comparison (`constant_time_eq_6`), PIN expiry, and 5-attempt lockout before untrusted peers can submit offers.
  - Chunked resumable drop state machine (`DropState::{Offer, Accepted, Receiving, Verified, Rejected, Cancelled}`) supporting `resume_offset`, idempotent duplicate-chunk acknowledgements on reconnect, path-traversal filename sanitization (`sanitize_filename`), and incremental 64-bit FNV-1a integrity verification (`Fnv1a64`).

## Verification

| Check | Result |
| --- | --- |
| `rustc --edition=2021 --test servers/sexfiles/src/search_index.rs` | PASS (4/4 tests) |
| `rustc --edition=2021 --test servers/sexnet/src/lan_drop.rs` | PASS (4/4 tests) |
| `bash scripts/sexfiles_page_cache_host_gate.sh` | PASS (14/14 tests) |
| `bash scripts/sexnet_jobs_host_gate.sh` | PASS (all suites) |
| `python3 -m unittest scripts/tests/test_self_wait_source.py` | PASS (16/16 tests) |
| `cargo check --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -p sexfiles -p sexnet` | PASS |
