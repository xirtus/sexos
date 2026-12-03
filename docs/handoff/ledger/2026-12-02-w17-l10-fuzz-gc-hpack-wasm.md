# W17-L10 Handoff Ledger: GC/Interner/Scheduler & HPACK/Wasm-Opt Fuzz Targets

- **Wave / Lane:** W17-L10
- **Branch:** `next-wave/w17-l10-fuzz-gc-hpack-wasm`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`

## Summary of Changes

1. **Added `fuzz/fuzz_targets/fuzz_gc_intern_sched.rs`:**
   - Fuzzes `sex_js::generational_gc` (`GenGcHeap` `with_config`, `alloc`/`alloc_sized`/`alloc_with_tag`, `add_root`/`remove_root`, `add_edge`/`set_children`/`remove_edge`/`clear_edges`, `write_barrier`, `minor_gc`/`minor_gc_with_roots`, `start_major_gc`/`start_major_gc_with_roots`, incremental `step_mark`/`step_sweep`/`step_major_gc`, and live-object/generation invariants).
   - Fuzzes `sex_js::string_intern` (`StringInterner` `with_capacity`, `intern`/`intern_pinned`, `lookup`/`resolve`/`is_pinned`, `clear_marks`/`mark`/`sweep_unmarked`, `evict_lru`, `fnv1a_64`, and pinned-survival/LRU invariants).
   - Fuzzes `sex_web::frame_scheduler` (`FrameScheduler` `with_weights`, `set_refresh_hz`, `enqueue_input` across all 7 `InputEventKind` variants including Idle-phase preemption, `request_animation_frame`/`request_animation_frame_coalesced`/`cancel_animation_frame`, `request_idle_callback`/`cancel_idle_callback`, full 5-phase frame lifecycle, and `FrameTelemetry`).
   - Fuzzes `sex_web::memory_compactor` (`TabMemoryCompactor` `new`/`set_config`/`set_global_caches`, `upsert_tab`/`remove_tab`, `recommend_pressure`/`enforce_watermark`, `compact` across `Nominal`/`Warning`/`Critical` L1/L2/L3 eviction tiers, bounded audit log, and L3 protection invariants).
2. **Added `fuzz/fuzz_targets/fuzz_hpack_wasm_opt.rs`:**
   - Fuzzes `sex_http::hpack_dynamic` (raw `huffman_decode`/`huffman_decode_into`, `huffman_encode` roundtrip, `DynamicTable` insert/resize/get/lookup/clear, raw `HpackDecoder` on arbitrary wire bytes, and stateful `HpackEncoder` ↔ `HpackDecoder` roundtrip across all 3 `IndexingMode` variants and table resizes).
   - Fuzzes `sex_http::conn_coalesce` (direct `san_matches_host` on arbitrary UTF-8 and wildcard prefixes, plus stateful `ConnCoalescer` H2/H3 registration, IPv4/IPv6 SAN matching, `select_connection`, `record_misdirected_421` split/blacklisting, `mark_draining`, and `remove_connection`).
   - Fuzzes `sex_wasm::peephole_opt` (`optimize_peephole` across all 26 `WasmIrOp` variants including boundary constants, superinstructions, dead-stack elimination, and idempotence/non-growth checks).
   - Fuzzes `sex_wasm::linear_mem_guard` (`classify_access`, `max_elidable_static_offset`, and `evaluate_access_in_region` across standard 4 GiB+4 GiB, custom guard sizes, `memory64`, non-guard-paged, and arbitrary/overflow policies, asserting that elided accesses never escape the guard region).
3. **Fuzz-driven panic hardening:**
   - `crates/sex-http/src/conn_coalesce.rs`: guarded `host.split_at(split_at)` in `san_matches_host` with `host.is_char_boundary(split_at)` to prevent panics on multi-byte UTF-8 hosts.
4. **Registered targets & CI workflow:**
   - Added `fuzz_gc_intern_sched` and `fuzz_hpack_wasm_opt` `[[bin]]` entries to `fuzz/Cargo.toml`.
   - Registered both targets in `.github/workflows/assurance.yml` (check & time-capped fuzz smoke loops), bringing CI fuzz bins from **39 → 41** (total seeded fuzz targets: **67/67**, **190** seed files).
5. **Added 8 corpus seed files (4 per target):**
   - `fuzz/seeds/fuzz_gc_intern_sched/`: `seed_gc_nursery_promotion_barrier.bin`, `seed_string_intern_sweep_lru.bin`, `seed_frame_sched_240hz_preempt.bin`, `seed_memory_compactor_l1_l2_l3.bin`
   - `fuzz/seeds/fuzz_hpack_wasm_opt/`: `seed_hpack_huffman_dynamic.bin`, `seed_conn_coalesce_san_421.bin`, `seed_wasm_peephole_superops.bin`, `seed_wasm_linear_mem_guard.bin`

## Verification

- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings in `sexos-fuzz`).
- `.github/workflows/assurance.yml` YAML validation (`ruby -ryaml`): **PASS** (valid YAML, 6 jobs).
- `python3 scripts/tests/test_competitive_matrix.py`: **PASS** (6/6 tests OK; `ci_fuzz_bin_count=41`, `total_fuzz_targets=67`, `seeded_fuzz_targets=67`, `total_seed_files=190`).
- `cargo test -p sex-http --lib conn_coalesce`: **PASS** (4/4 tests OK).
