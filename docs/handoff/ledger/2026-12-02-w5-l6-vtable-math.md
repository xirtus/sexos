# Wave 5, Lane 6 — Weft Virtualized 100k-Row DataTable & Spindle Math/Group-By Pipelines

- **Branch**: `next-wave/w5-l6-vtable-math`
- **Date**: 2026-12-02
- **Scope**: `crates/weft/`, `crates/spindle-shell/`, `docs/handoff/ledger/2026-12-02-w5-l6-vtable-math.md`

## Summary of Changes

### 1. Weft Virtualized 100k-Row `VirtualList` & Sortable `DataTableModel` (`crates/weft/`)
- **`crates/weft/src/virtual_list.rs`** (`#[forbid(unsafe_code)]`, `no_std` + `alloc`):
  - `VirtualList`: O(1) `f64`-precision viewport calculation (`visible_range() -> VisibleWindow`) yielding exact `visible: Range<usize>`, overscan `render: Range<usize>`, clamped `scroll_offset`, `top_spacer_px`, `bottom_spacer_px`, and `total_height_px` for `100_000+` rows.
  - O(1) hit-testing (`row_at_viewport_y`), minimal `ensure_visible(index)`, and keyboard selection (`handle_key` / `move_selection` supporting `Up`, `Down`, `PageUp`, `PageDown`, `Home`, `End`).
  - `DataTableModel`: typed column definitions (`TableColumn`, `ColumnType`, `CellValue`), multi-column stable sorting (`SortKey`, `SortOrder::{Asc, Desc}`, `set_sort`, `toggle_sort`, `clear_sort`), sticky header geometry (`StickyHeaderGeometry`, `HeaderCellRect`, `sticky_header_geometry`, `column_at`), live filter index projection (`set_filter`, `set_column_filter`, `apply_custom_filter`, `clear_filter`), and `ListModel` trait implementation.
  - 5 host unit tests covering 150k-row O(1) windowing/overscan/hit-testing, keyboard navigation + `ensure_visible`, multi-column stable sorting, live filter projection + `ListModel`, and sticky header geometry/hit-testing.
- Re-exported `virtual_list` and its public API from `crates/weft/src/lib.rs`.

### 2. Spindle Advanced Structured Pipeline Verbs (`crates/spindle-shell/`)
- **`crates/spindle-shell/src/builtins.rs` & `crates/spindle-shell/src/signature.rs`**:
  - `skip <n>` & `reverse`: verified on lists and tables with full error diagnostics.
  - `uniq`: supports global unique deduplication (default), consecutive/adjacent deduplication (`--consecutive` / `-a`), and `{ value, count }` aggregation (`--count` / `-c`).
  - `group-by <col>`: groups table rows by column value into `{ key, count, items }` records preserving first-seen key order and typed keys (with `-r`/`--record` option for record-keyed output).
  - `math <sum|avg|min|max> [col]`: numeric aggregation over lists, single table columns (`[col]` with column Tab-completion), or all compatible columns of a table.
- **`crates/spindle-shell/tests/pipeline_math_groupby.rs` & `tests/commands.rs`**:
  - Added 4 comprehensive host test suites covering `skip`, `reverse`, `uniq` (unique/consecutive/count), `group-by` (`{ key, count, items }` records + composition), and `math <sum|avg|min|max> [col]` across ints, floats, filesizes, durations, and multi-stage pipelines.

## Verification
- `cargo test -p weft -p spindle-shell`: PASS (89 `spindle-shell` tests + 56 `weft` tests, 0 failures, 0 warnings in touched crates).
- `cargo check -p term --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: PASS.
- Guardrails check: zero edits to `kernel/src/` or `servers/`; SexOS canon naming respected.
