# Wave 11 Lane 7 — Kernel Capability Fast-Lookup Cache

- **Date**: 2026-12-02
- **Branch**: `next-wave/w11-l7-kernel-cap-cache`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Scope**: `kernel/src/cap_fast_cache.rs`, `kernel/src/lib.rs`, `tests/cap_fast_cache.rs`

## Summary

Added a pure `#![no_std]`, zero-heap-allocation 16-entry direct-mapped O(1) capability fast-lookup cache for per-CPU / per-process hot paths:

1. **`CapFastCache` & `CapCacheEntry` (`kernel/src/cap_fast_cache.rs`, 92 non-blank lines)**:
   - Fixed-size `[CapCacheEntry; 16]` (24-byte `#[repr(C)]` entries, 64-byte cache-line-aligned container) indexed via O(1) bitmask `(cap_id as usize) & 15`, mapping sequential capability handles `1..=16` with zero collisions.
   - `lookup(cap_id, required_rights) -> Option<usize>` validates epoch liveness, `cap_id` tag match, and full rights bitmask inclusion (`entry.rights & required_rights == required_rights`).
   - `insert(cap_id, object_ptr, rights)` populates or replaces the direct-mapped slot at the active epoch.
   - `invalidate_slot(cap_id) -> bool` performs targeted O(1) single-slot eviction without disturbing aliased or sibling entries.
   - `invalidate_all()` performs O(1) bulk invalidation by bumping a wrapping `u64` epoch without zeroing slots; epoch `0` is reserved as the empty sentinel and `u64::MAX -> 0` wraparound resets `epoch` to `1` while clearing all 16 slots so stale entries can never match.
   - `CapCacheStats` tracks `hits`, `misses`, `rights_denials`, `slot_invalidations`, `bulk_invalidations`, `total_lookups()`, and integer `hit_rate_bps()` (`0..=10_000`).
2. **Kernel Module Mount (`kernel/src/lib.rs`)**:
   - Mounted `pub mod cap_fast_cache;` alongside `pub mod capability_table;` (arch-agnostic `#![no_std]`).
3. **Host Unit Tests (`tests/cap_fast_cache.rs`)**:
   - 7 standalone host tests covering layout/alignment, hit/miss & 16-slot indexing/eviction, rights mismatch denial & subset matching, targeted slot invalidation, epoch bulk invalidation, `u64::MAX -> 0 -> 1` wraparound safety, and hit-rate stats/reset.

## Verification

- `rustc --test tests/cap_fast_cache.rs -o /tmp/test_cap_fast_cache && /tmp/test_cap_fast_cache`: **7 passed, 0 failed**
- `cargo check -p sex-kernel --target x86_64-unknown-none`: **passed** (0 new warnings)
- `python3 scripts/tests/test_self_wait_source.py`: **16 passed, 0 failed**
- `kernel/src/` non-blank `.rs` line count: **24,355** (`+93` from 24,262; strictly `<= 24,700`)
