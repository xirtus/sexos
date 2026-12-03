# Wave 16 Lane 7 — SexFiles Sequential Readahead & B+Tree Extent Map

- **Date**: 2026-12-02
- **Branch**: `next-wave/w16-l7-sexfiles-prefetch-btree`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Scope**: `servers/sexfiles/`

## Summary

Added two `#![no_std]` + `alloc` modules to `servers/sexfiles`, exported them from `servers/sexfiles/src/lib.rs`, and declared them in `servers/sexfiles/src/main.rs`:

1. **Adaptive Sequential & Strided Readahead Predictor (`servers/sexfiles/src/readahead.rs`)**:
   - Per-file `ReadaheadPredictor` (plus multi-inode `ReadaheadTable`) that detects contiguous sequential streams (`AccessPattern::Sequential`) and fixed forward/reverse strides (`AccessPattern::Strided { stride }`, confirmed after configurable `min_stride_confirmations`).
   - Exponential prefetch window ramp-up (`1 -> 2 -> 4 -> ... -> max_window` extents) on consecutive hits with bounded FIFO deduplication (`pending_prefetches`) so already-scheduled extents are never re-emitted.
   - Immediate prefetch cancellation (`RandomSeekPolicy::Cancel`) or halving (`RandomSeekPolicy::Halve`) on random seeks, flushing unconsumed pending prefetches to prevent cache pollution.
   - Tracks `ReadaheadTelemetry` (`total_reads`, `sequential_hits`, `strided_hits`, `random_seeks`, `prefetches_issued`, `prefetches_hit`, `prefetches_wasted`, `prefetches_cancelled`, plus permille hit/waste ratios).

2. **Cache-Friendly B+Tree Extent Map (`servers/sexfiles/src/extent_btree.rs`)**:
   - Order-16 B+Tree (`ExtentBTree`, `FileExtent { logical_block, physical_block, block_count, flags }`) with 512-byte sorted leaf arrays (`MAX_LEAF_ENTRIES = 16`) for cache-line-friendly binary search and $O(\log N)$ logical-to-physical translation (`lookup`, `lookup_extent`, `lookup_range`).
   - Automatic adjacent extent coalescing on `insert` (left-merge, right-merge, and two-sided bridge merge when logical ranges, physical ranges, and flags match), with overwrite handling for overlapping ranges.
   - Explicit range `split_extent`, `punch_hole`, and `truncate` with full B+Tree deletion rebalancing (sibling borrow, sibling merge, and root collapse) and `verify_invariants()`.
   - `FragmentationStats` telemetry (`extent_count`, `total_blocks`, `logical_span_blocks`, `hole_blocks`, `tree_height`, `node_count`, `avg_extent_blocks`, `fragmentation_permille`, `coalesced_merges`).

## Verification

- `rustc --edition=2021 --test servers/sexfiles/src/readahead.rs`: **5 passed, 0 failed**
- `rustc --edition=2021 --test servers/sexfiles/src/extent_btree.rs`: **6 passed, 0 failed**
- `bash scripts/sexfiles_page_cache_host_gate.sh`: **14 passed, 0 failed** (`[gate.sexfiles_page_cache_host.result] PASS`)
- `cargo +nightly check -p sexfiles --target x86_64-sex.json -Z build-std=core,compiler_builtins,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 warnings in `readahead.rs` and `extent_btree.rs`)
