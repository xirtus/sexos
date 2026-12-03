# Wave 8, Lane 3 — SexDisplay Final Slimming (`< 4,800` Lines)

- **Branch**: `next-wave/w8-l3-display-slim` (from `3251e018b`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Write scope**: `servers/sexdisplay/` and `docs/handoff/ledger/2026-12-02-w8-l3-display-slim.md`

## Line Count Summary

| File | Before | After | Delta |
|---|---:|---:|---:|
| `servers/sexdisplay/src/main.rs` | 5,992 | **4,507** | **-1,485** (strictly `< 4,800`) |
| `servers/sexdisplay/src/font_5x7.rs` | — | 234 | +234 (new) |
| `servers/sexdisplay/src/row_raster.rs` | — | 615 | +615 (new) |
| `servers/sexdisplay/src/panel_render.rs` | — | 681 | +681 (new) |

## Extracted Modules (Zero Behavior Change)

1. **`servers/sexdisplay/src/font_5x7.rs` (234 lines)**
   - Extracted finite 5×7 bitmap font ROM tables (`FONT`, `FONT_ASCII_5X7`, `FONT_UNICODE_5X7`, `FONT_UNSUPPORTED_5X7`) and pure glyph lookup helpers (`scalar_glyph`, `ascii_glyph_index`).
2. **`servers/sexdisplay/src/row_raster.rs` (615 lines)**
   - Extracted per-row and per-pixel surface/chrome/content rasterization helpers (`composite_pixel`, `composite_pixel_selected`, `composite_pixel_source`, `fast_content_run`, `fast_content_row`, `text_run`, `fast_chrome_run`, `fast_chrome_row`, `selected_row_start`, `selected_pixel`, `raster_row`, `raster_rows`, `fill_row_band`, `raster_row_with`, `fill_rect_color`, `bitmap_viewport`, `bitmap_viewport_for`, `bitmap_color`, `bitmap_surface_damage`) plus row scratch buffers (`SEL_ROW`, `SEL_KEY`, `SLOW_PIXELS`, `ROW_BAND`).
3. **`servers/sexdisplay/src/panel_render.rs` (681 lines)**
   - Extracted top-bar (SilkBar) panel rendering, tray/battery/menu/phase5 indicators, launcher mark cache, `bar_body`, and civil clock formatting/label/bell badge helpers (`noir_bar_accent`, `bar_pill_bg`, `bar_slot_bg`, `workspace_color`, `bluetooth_chip`, `status_left`, `chip_color`, `panel_title_fg_at`, `panel_battery_poll`, `panel_battery_at`, `top_bar_menu_fg_at`, `top_strip_pixel`, `bar_color`, `launcher_mark_at`, `bar_body`, `civil_clock_date`, `civil_clock_lines`, `civil_clock_maya`, `civil_clock_caption`, `ui_label_at`, `ui_label_at_scaled`, `panel_caption_at`, `civil_clock_fg_at`, `civil_clock_fg_at_scaled`, `civil_clock_drawn`, `clock_fg_at`, `clock_fg_at_scaled`, `bell_badge_at`, `bell_badge_at_scaled`).

All source-controlled functions, statics, structs, and pipeline statements checked by `scripts/display_frame_output_host_gate.sh` remain untouched in `servers/sexdisplay/src/main.rs`.

## Verification Results

1. **`bash scripts/display_frame_output_host_gate.sh`** — **PASS**
   - 50 host test cases (`layout`: 7, `paint_batch`: 14, `pipeline`: 13, `store`: 10, `va`: 6)
   - 14 runtime mutants rejected (11 compiled + 3 `paint_batch`)
   - 4 compiler trait controls rejected (`Copy`, `Clone`, `Send`, `Sync`)
   - 7 source controls rejected; all 9 wiring invariants preserved
2. **`rustc --edition=2021 --test tests/glass_panels.rs` (with `silkbar_model`)** — **PASS**
   - 25 passed; 0 failed
3. **`cargo check --manifest-path servers/sexdisplay/Cargo.toml --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec --release`** — **PASS**
   - Finished `release` profile cleanly (0 errors)
