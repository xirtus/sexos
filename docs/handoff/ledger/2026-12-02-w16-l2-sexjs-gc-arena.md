# Wave 16 Lane 2 — Kaleidoscope JS Generational Incremental GC & String Interner

- **Date**: 2026-12-02
- **Branch**: `next-wave/w16-l2-sexjs-gc-arena`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Scope**: `crates/sex-js/`

## Summary

Added `#![no_std]` + `alloc` generational incremental GC and FNV-1a string interning primitives to `crates/sex-js` and exported them from `crates/sex-js/src/lib.rs`:

1. **Generational Nursery + Incremental Tri-Color Mark-Sweep GC (`crates/sex-js/src/generational_gc.rs`)**:
   - `GenGcHeap`, `GcRef` (epoch-checked stable handles), `GcColor::{White, Gray, Black}`, `Generation::{Nursery, Tenured}`, `MajorPhase::{Idle, Marking, Sweeping}`, `GcConfig`, and `GcStats`.
   - **Fast bump-style Nursery** (`from_space` / `to_space` semi-spaces with 8-byte aligned bump cursor) + automatic minor GC scavenge & configurable `tenure_threshold` survivor promotion to `Tenured` (plus direct-tenured large-object fast path).
   - **Write-Barrier Remembered Set** (`write_barrier(parent, child)`): tracks `Tenured -> Nursery` references so minor GC never scans the full old generation, and enforces the Dijkstra strong tri-color invariant (`Black -> White` shades `Gray`) during active incremental major marking.
   - **Incremental Tri-Color Major GC** (`start_major_gc`, `step_mark(work_budget)`, `step_sweep(work_budget)`, `step_major_gc`, `run_major_gc`): bounded per-frame work budgets eliminating stop-the-world pauses while reclaiming cyclic tenured garbage, with `GcStats` telemetry (`minor_collections`, `major_collections`, `bytes_reclaimed`, `objects_promoted`, `remembered_set_scans`, `max_step_work`).
2. **FNV-1a Open-Addressed String Interner (`crates/sex-js/src/string_intern.rs`)**:
   - `StringInterner`, `InternedStr(u32)` (O(1) handle equality), `fnv1a_64`, and `InternStats`.
   - Linear-probed open-addressed table with tombstone recycling, automatic power-of-two rehashing at 70% load, and deduplication of JS property keys/identifiers.
   - Supports pinned static strings (`intern_pinned`), GC mark-sweep reclamation of unmarked dynamic strings (`clear_marks`, `mark`, `sweep_unmarked`), LRU eviction (`evict_lru`), and memory-saved telemetry (`bytes_saved`, `dedup_hits`, `dedup_hit_rate_bps`, `bytes_reclaimed`).

## Verification

- `cargo test --locked -p sex-js`: **148 passed, 0 failed** (0 new warnings)
  - `src/lib.rs` unit tests: **42 passed, 0 failed** (including 5 new `generational_gc` tests and 4 new `string_intern` tests)
  - Integration tests (`capture`, `dom`, `extensions`, `parser`, `recorder`, `rtc`, `storage`, `webaudio`, `worlds`): **106 passed, 0 failed**
