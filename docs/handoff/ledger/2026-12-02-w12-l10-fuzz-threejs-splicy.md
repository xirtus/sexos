# W12-L10 Handoff Ledger: Three.js/Canvas/IDB & Splicy Timeline Fuzz Targets

- **Date:** 2026-12-02
- **Lane:** W12-L10 (Three.js/Canvas/IDB & Splicy Timeline Fuzz Engineer)
- **Branch:** `next-wave/w12-l10-fuzz-threejs-splicy`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`

## Summary of Changes

Added two new panic-free libFuzzer harnesses, raising CI fuzz bins in `.github/workflows/assurance.yml` from **29 → 31** (57/57 total seeded fuzz targets):

1. **`fuzz/fuzz_targets/fuzz_threejs_canvas_idb.rs`** (4 seeds under `fuzz/seeds/fuzz_threejs_canvas_idb/`):
   - `sex_gl::threejs_materials`: `ShadowMap2D` depth/triangle rasterization & PCF 3x3 sampling, `SceneLights` (ambient, hemisphere, directional, point, spot, valid & out-of-range shadow map indices), direct BRDF/attenuation/tone-mapping helpers with raw arbitrary floats, and `shade_surface` across all 5 `ThreeMaterial` variants (`Basic`, `Lambert`, `Phong`, `Standard`, `Physical`) and all 4 `ToneMapping` modes.
   - `sex_canvas::path_fast`: `Canvas2DFast` over bounded buffers (`1..=32` × `1..=32`), `TransformStack` save/restore/translate/rotate/scale, `FastPath` verbs (`move_to`, `line_to`, `quadratic_to`, `cubic_to`, `rect`, `close_path`), `LinearGradientFast`/`RadialGradientFast` across all `Spread` & `FillMode` modes, and direct `flatten_quadratic`/`flatten_cubic`.
   - `sex_js::idb_store`: `IdbEngine` database lifecycle, `VersionChange`/`ReadWrite`/`ReadOnly` transactions (commit/abort/drop), `ObjectStore` + `SecondaryIndex` (`unique`, `multi_entry`), `IdbKey` (`Number` incl. NaN/`-0.0`, `String`, `Binary`, nested `Array`), and `KeyRange` (`Only`, `LowerBound`, `UpperBound`, `Bound`) queries and deletions.

2. **`fuzz/fuzz_targets/fuzz_splicy_timeline.rs`** (4 seeds under `fuzz/seeds/fuzz_splicy_timeline/`):
   - `splicy::timeline_edit`: `MagneticTimeline` linked/standalone clips, `drag_trim_in`/`drag_trim_out` across all 5 `TrimMode` variants (`Ripple`, `Roll`, `Slip`, `Slide`, `Standard`), `blade_split`/`blade_split_all_at`, `ripple_delete`, `close_magnetic_gaps`, `undo`/`redo`, `ShortcutDecoder` (J/K/L shuttle transport & modifiers), and `solve_three_column_layout` + `hit_test`.
   - `splicy::keyframe_curves`: `evaluate_cubic_bezier` and `evaluate_curve` with raw floats/NaNs, `ClipKeyframes` insertion, removal, `shift_after`, integer/subframe evaluation, and `sample_curve`.
   - `sex_web::devtools`: `DevTools` (`DomBoxInspector`, `NetworkWaterfall`, `ConsoleRing`, `FlameProfiler`) upserts, hit-testing, request timings, log filtering, nested span unwinding, and `clear_all`.
   - `sex_web::service_worker`: `normalize_scope`/`normalize_cache_key`, `ServiceWorkerEngine` registration, `SwState` transitions, `RouteRule` overrides, `CacheStorage` eviction/lookups, and `fetch` across `CacheFirst`/`NetworkFirst`/`StaleWhileRevalidate` (online & offline).

3. **Manifest & CI Registration**:
   - Registered `sex-canvas` and `sex-js` dependencies plus both `[[bin]]` targets in `fuzz/Cargo.toml` and updated `fuzz/Cargo.lock`.
   - Registered `fuzz_threejs_canvas_idb` and `fuzz_splicy_timeline` in `.github/workflows/assurance.yml` (`paths`, `cargo check --locked` 31-bin check, and time-capped fuzz smoke loop).

## Verification Results

- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings in `sexos-fuzz`).
- 31-bin `cargo check --locked --bin ...` command from `.github/workflows/assurance.yml`: **PASS** (0 errors).
- `.github/workflows/assurance.yml` YAML validation (`ruby -ryaml -e 'YAML.load_file(...)'`): **PASS** (`YAML OK`).
- `python3 scripts/tests/test_competitive_matrix.py`: **PASS** (6/6 tests OK; `ci_fuzz_bin_count=31`, `total_fuzz_targets=57`, `seeded_fuzz_targets=57`).
