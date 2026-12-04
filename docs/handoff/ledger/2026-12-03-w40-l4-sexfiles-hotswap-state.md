# Wave 40 Lane 4 (W40-L4) Handoff Ledger — `SexFiles` Zero-Drop Live Hotswap State Capsule

- **Date:** 2026-12-03
- **Wave / Lane:** Wave 40 / Lane 4 (`W40-L4`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Branch:** `next-wave/w40-l4-sexfiles-hotswap-state`
- **Base Commit:** `307894210`

## Deliverables

1. **`servers/sexfiles/src/hotswap_state.rs`** — Pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency, pure-integer-math `SexFiles` zero-drop live hotswap state capsule engine:
   - **Open File Descriptors (`PreservedOpenFd`, `FdFlags`):** Preserves `(fd, owner_pd, inode_id, offset, flags [RO / RW / Append], generation)` with strict flag validation and `(owner_pd, fd)` uniqueness enforcement.
   - **Advisory Byte-Range Locks (`PreservedByteLock`):** Preserves `(inode_id, owner_pd, start, len, exclusive)` including POSIX `len == 0` (to-EOF) semantics, enforcing cross-PD lock exclusivity invariants on export and hydrate (shared-shared allowed, any overlapping cross-PD exclusive lock rejected with `HotswapStateError::ByteLockConflict`).
   - **Unflushed WAL Journal Transactions (`PreservedJournalTxn`):** Preserves `(txn_id, target_lba, data, crc32)` verified with pure-integer IEEE 802.3 CRC-32 (`compute_journal_crc32`), rejecting corrupt transactions (`HotswapStateError::CorruptJournalTxn`) and conflicting duplicate `txn_id`s, and replaying pending transactions idempotently in strictly monotonic `txn_id` order upon hydrate (`replayed_blocks`, `last_replayed_txn_id`, `replayed_txn_count`, `skipped_txn_count`).
   - **FDE Key-Slot Handle Metadata & Web-Storage Origin Quotas (`PreservedFdeSlot`, `PreservedOriginQuota`):** Preserves active FDE key-slot metadata with zero-plaintext `Debug` redaction (`<redacted>`) and scrub-on-`Drop` (`black_box` + `SeqCst` fence, zero `unsafe`), alongside per-origin web-storage quota counters.
   - **Deterministic Binary Codec + SHA-256 Integrity Verification (`FilesHotswapCapsule`, `export_files_state`, `hydrate_files_state`, `hydrate_files_state_from_bytes`):** Canonical sorted little-endian wire encoding authenticated by a pure-Rust FIPS 180-4 SHA-256 digest checked in constant time on both binary decode and struct hydrate.
   - **Unit Tests (9 tests):** Open FD offset/flag/generation preservation, duplicate FD rejection, shared vs exclusive byte-range lock conflict detection (including EOF locks), monotonic idempotent WAL replay, CRC-32 tamper rejection, FDE key-slot preservation & `Debug` redaction + origin quotas, SHA-256 tamper refusal (wire & in-memory), deterministic encoding + FIPS 180-4 SHA-256 test vector, and truncated/conflicting-duplicate rejection.

2. **`servers/sexfiles/src/io_pipeline.rs`** — Mounted `#[path = "hotswap_state.rs"] pub mod hotswap_state;`.

3. **`docs/handoff/ledger/2026-12-03-w40-l4-sexfiles-hotswap-state.md`** (this ledger).

## Verification

Commands run in `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`:

```sh
rustc --edition=2021 --test -D warnings servers/sexfiles/src/hotswap_state.rs -o /tmp/w40_l4_test && /tmp/w40_l4_test
rustc --edition=2021 --test servers/sexfiles/src/io_pipeline.rs -o /tmp/w40_l4_pipe && /tmp/w40_l4_pipe
```

Results:
- **`hotswap_state.rs` (`-D warnings`):** `0 warnings`, `9 passed; 0 failed` (`PASS`)
- **`io_pipeline.rs`:** `58 passed; 0 failed` (`PASS`)
