# Wave 14, Lane 10 — PWA/SXUI & Weft CodeEditor/Chart Fuzz Targets Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w14-l10-fuzz-pwa-weft`
- **Scope**: `fuzz/Cargo.toml`, `fuzz/fuzz_targets/fuzz_pwa_sxui.rs`, `fuzz/fuzz_targets/fuzz_weft_editor_chart.rs`, `fuzz/seeds/fuzz_pwa_sxui/`, `fuzz/seeds/fuzz_weft_editor_chart/`, `.github/workflows/assurance.yml`, `docs/handoff/ledger/2026-12-02-w14-l10-fuzz-pwa-weft.md`

## Deliverables

### 1. `fuzz_pwa_sxui` (`fuzz/fuzz_targets/fuzz_pwa_sxui.rs`)
- Fuzzes `sex_web::pwa_manifest`:
  - `WebAppManifest::parse` on raw lossy-UTF8 JSON and synthesized manifest templates, plus `title`, `label`, `effective_display`, `theme_color_argb`, `background_color_argb`, and `has_icon_at_least`.
  - `parse_css_color`, `DisplayMode::parse`, `DisplayOverride::parse`, `IconPurpose::parse`, `resolve_url`, `extract_origin`, `resolve_start_url`, `resolve_scope`, `is_in_scope`, `is_secure_context`.
  - `select_best_icon` across varied `target_px`, `dpi_scale` (including `0.0`, `-1.0`, `NaN`, `Infinity`), and `IconPurpose` filters.
  - `evaluate_installability` and `evaluate_installability_with_registry` with `ServiceWorkerRegistry`.
- Fuzzes `sex_web::sxui_bridge`:
  - `SxuiAppBridge::build_window_descriptor`, `LauncherDesktopEntry::to_desktop_entry_text`, `SxuiChromeStyle::from_manifest`, `CollarCapabilityProfile::for_pwa`, `derive_pwa_app_id`, `contrasting_foreground`.
  - Stateful `SxuiAppBridge` lifecycle: `install_from_manifest`, `install_app`, `uninstall_app`, `get_app`, `installed_apps`, `should_open_in_app_window`, `set_badge` / `clear_badge` / `badge_count`, `set_notification_permission` / `notification_permission`, `enqueue_notification` (tag dedup, scope-checked `action_url`, queue capacity bounds), `pending_notification_count`, `pop_notification`, `drain_notifications`.
- Seed corpus (4 files in `fuzz/seeds/fuzz_pwa_sxui/`):
  - `seed_raw_manifest_valid.bin`
  - `seed_css_color_and_urls.bin`
  - `seed_sxui_bridge_lifecycle.bin`
  - `seed_combined_pwa_sw.bin`

### 2. `fuzz_weft_editor_chart` (`fuzz/fuzz_targets/fuzz_weft_editor_chart.rs`)
- Fuzzes `weft::code_editor`:
  - Stateful `CodeEditorModel` multi-cursor editing (`set_cursor`, `add_cursor`, `add_cursor_at_line_col`, `clear_extra_cursors`, `select_all`, `merge_cursors`), `insert`, `insert_newline` (auto-indent), `backspace`, `delete_forward`, `undo` / `redo`, `break_undo_group`, `set_coalesce_window_ms`, `set_indent_config`, `configure_gutter` / `gutter_metrics`, `match_bracket_at`, and `PieceTable` line/boundary queries.
  - Direct `tokenize` across all 5 `Language` variants (`Plain`, `Rust`, `JavaScript`, `Json`, `Toml`) and sampled `match_bracket_at` offsets.
- Fuzzes `weft::chart_widget`:
  - `ChartWidget` multi-series layout (`Line`, `Area`, `Bar`, `Sparkline`), `LegendPosition` (`Top`, `Bottom`, `Right`, `Hidden`), `toggle_series`, explicit/auto `AxisBounds`, `compute_nice_scale` (including `NaN`/`Inf`/degenerate ranges), `set_target_ticks`, `set_include_zero_y`.
  - `ChartLayout::nearest_point`, `crosshair_at`, and `hit_test_legend` across bounded and edge-case `Rect` / `Point` inputs.
- Seed corpus (4 files in `fuzz/seeds/fuzz_weft_editor_chart/`):
  - `seed_editor_multicursor.bin`
  - `seed_tokenizer_rust_js_json_toml.bin`
  - `seed_chart_multiseries_hit.bin`
  - `seed_combined_editor_chart.bin`

### 3. Cargo & CI Wiring
- Registered `[[bin]] name = "fuzz_pwa_sxui"` and `[[bin]] name = "fuzz_weft_editor_chart"` in `fuzz/Cargo.toml`.
- Added `--bin fuzz_pwa_sxui --bin fuzz_weft_editor_chart` to `cargo check --locked` and `fuzz_pwa_sxui fuzz_weft_editor_chart` to the time-capped `cargo fuzz run` loop in `.github/workflows/assurance.yml`, bringing CI fuzz bins from 33 to **35** (61 total / 61 seeded targets).

## Verification Results
- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings in `sexos-fuzz`).
- `ruby -ryaml -e "YAML.load_file('.github/workflows/assurance.yml')"`: **PASS**.
- `python3 scripts/tests/test_competitive_matrix.py`: **PASS** (6/6 tests OK; `ci_fuzz_bin_count=35`, `total_fuzz_targets=61`, `seeded_fuzz_targets=61`).
