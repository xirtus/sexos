# W16-L10 Handoff Ledger: JS RegExp/Promise & CSS Container/WebXR Fuzz Targets

- **Wave / Lane:** W16-L10
- **Branch:** `next-wave/w16-l10-fuzz-js-css-xr`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`

## Summary of Changes

1. **Added `fuzz/fuzz_targets/fuzz_js_regexp_promise.rs`:**
   - Fuzzes `sex_js::regexp_engine` (`RegExpFlags::parse`, `RegExp::new`/`with_flags`, `is_match`, `find`, `find_at` including non-char-boundary/OOB offsets, bounded stateful `exec`, `find_all`, `replace`, `replace_all`, plus adversarial ReDoS patterns `^(a+)+b$`, `(a|aa)+b`, `([a-zA-Z]+)*$`, `(a*)*b` with bounded haystacks to prove zero panics and zero ReDoS hangs).
   - Fuzzes `sex_js::promise_microtask` (`PromiseRuntime` `create_pending`/`fulfill`/`reject`/`resolve_with` including self-cycle detection, `.then`/`.catch`/`.finally` chaining, `Promise::resolve`/`reject`/`all`/`race`/`all_settled`, `enqueue_microtask`, `run_next_microtask`/`drain_microtasks`, rejection tracking, and `AsyncTaskRunner::spawn` multi-step `async`/`await` state machines).
2. **Added `fuzz/fuzz_targets/fuzz_css_container_xr.rs`:**
   - Fuzzes `sex_html::container_queries` (`ContainerType::parse`, `parse_container_names`, `ContainerUnit::parse`, `parse_container_length`, `ContainerQuery::parse`, ancestor `ContainerContext` range/style evaluation, and `cqw`/`cqh`/`cqi`/`cqb`/`cqmin`/`cqmax` unit resolution).
   - Fuzzes `sex_html::cascade_layers` (`LayerTree` `register_at_layer`/`declare`/`declare_anonymous`/`lookup`/`ordered_layers`/`normal_rank`/`resolve_winner`, `parse_subgrid_template`, and `SubgridTrackResolver::slice_parent_axis`/`resolve_axis_with_parent`).
   - Fuzzes `sex_gl::webxr_stereo` (quaternion/mat4 math, `XrRigidTransform` compose/inverse/slerp/matrices, asymmetric `XrFov` across all 4 `ProjectionZMode` variants, `XrSession` stereo frames & bounds, `FoveationGrid` generate/recenter/tile queries, and 25-joint `XrHandPose` + `XrInputTracker`).
3. **Fuzz-driven panic/OOM hardening:**
   - `crates/sex-html/src/container_queries.rs`: fixed UTF-8 char-boundary slicing panics in `strip_prefix_ci`, `strip_suffix_ci`, and `split_top_level_keyword` by comparing ASCII bytes.
   - `crates/sex-html/src/cascade_layers.rs`: fixed UTF-8 char-boundary slicing panic in `strip_prefix_ci` and capped `repeat(N, ...)` expansion in `parse_line_name_list` against OOM.
   - `crates/sex-gl/src/webxr_stereo.rs`: guarded `FoveationGrid::rebuild` against `NaN` `inner_radius`/`mid_radius` causing `f32::clamp(min=NaN, max=1.0)` panic.
4. **Registered targets & CI workflow:**
   - Added `fuzz_js_regexp_promise` and `fuzz_css_container_xr` `[[bin]]` entries to `fuzz/Cargo.toml`.
   - Registered both targets in `.github/workflows/assurance.yml` (check & time-capped fuzz smoke loops), bringing CI fuzz bins from **37 → 39** (total seeded fuzz targets: **65/65**, **182** seed files).
5. **Added 8 corpus seed files (4 per target):**
   - `fuzz/seeds/fuzz_js_regexp_promise/`: `seed_regexp_captures_replace.bin`, `seed_regexp_redos_linear.bin`, `seed_promise_combinators_cycle.bin`, `seed_async_task_runner_microtasks.bin`
   - `fuzz/seeds/fuzz_css_container_xr/`: `seed_container_range_style.bin`, `seed_cascade_layers_subgrid.bin`, `seed_webxr_stereo_foveation.bin`, `seed_utf8_nan_edge_cases.bin`

## Verification

- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings in `sexos-fuzz`).
- `.github/workflows/assurance.yml` YAML validation (`ruby -ryaml`): **PASS** (valid YAML, 6 jobs).
- `python3 scripts/tests/test_competitive_matrix.py`: **PASS** (6/6 tests OK; `ci_fuzz_bin_count=39`, `total_fuzz_targets=65`, `seeded_fuzz_targets=65`, `total_seed_files=182`).
- `cargo test -p sex-html --lib container_queries`, `cargo test -p sex-html --lib cascade_layers`, `cargo test -p sex-gl --lib webxr_stereo`: **PASS**.
