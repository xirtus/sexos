# Wave 6, Lane 6 — Weft BreadcrumbBar/ContextMenu & Spindle CSV/Markdown Formatters

- **Branch**: `next-wave/w6-l6-chrome-csv`
- **Worktree**: `.worktrees/next-wave/l6-toolkit-spindle`
- **Scope**: `crates/weft/`, `crates/spindle-shell/`, `docs/handoff/ledger/2026-12-02-w6-l6-chrome-csv.md`

## Changes

### 1. Weft Navigation Chrome (`crates/weft/src/nav_chrome.rs`, re-exported in `crates/weft/src/lib.rs`)
- **`BreadcrumbBar`**:
  - Parses POSIX (`/a/b/c`), SexOS scheme (`sexfiles:/...`, `linen://...`), and relative paths into clickable `BreadcrumbSegment`s (`parse_path_segments`).
  - Computes overflow ellipsis (`…`) collapse when exceeding `max_width_px`, keeping the root and as many trailing segments as fit while preserving the current segment.
  - Resolves segment clicks (`resolve_click`, `click_at`) to truncated target paths and exposes hidden middle segments on ellipsis clicks; supports `navigate_to`.
- **`ContextMenu`**:
  - Structured menu model (`ContextMenuItem`: `Action`, `Submenu`, `Separator`) with disabled states, shortcut hints, icons, checked states, and nested submenus.
  - Full keyboard navigation (`Up`, `Down`, `Right`, `Left`, `Enter`, `Space`, `Escape`, `Home`, `End`) skipping disabled items and separators, with nested submenu stack navigation.
  - Viewport edge-flip placement (`place_in_viewport`, `place_submenu_in_viewport`) that flips horizontally/vertically and clamps to viewport bounds so menus never clip off-screen.
- Added 4 unit tests in `crates/weft/src/nav_chrome.rs`.

### 2. Spindle Structured Formatters (`crates/spindle-shell/`)
- **RFC 4180 CSV (`to-csv` / `to csv`, `from-csv` / `from csv`)** in `crates/spindle-shell/src/formats.rs`, `builtins.rs`, `signature.rs`:
  - Strict RFC 4180 handling for quoted fields, embedded commas/newlines, `\r` quoting, CRLF/LF terminators, escaped `""`, malformed trailing text after closing quotes, and typed numeric/boolean inference (`Int`, `Float`, `Bool`, `String`).
  - Added `-s` / `--separator` support to `to-csv` / `to csv` alongside `from-csv` / `from csv`.
- **GitHub-Flavored Markdown Table (`to-md-table` / `to md-table`)**:
  - Added `formats::to_md_table` producing cleanly aligned GFM tables using terminal cell widths (`crate::width::str_width`), right-aligning numeric columns (`--:` / `---:`), left-aligning text columns, and escaping `|` as `\|` and newlines as `<br>`.
- Added 5 host unit tests in `crates/spindle-shell/tests/csv_and_markdown.rs`.

## Verification
- `cargo test -p weft -p spindle-shell`: **PASS** (47 `weft` unit tests + 13 `weft` UI tests + all `spindle-shell` integration suites including 5 new tests in `csv_and_markdown.rs`).
- `cargo check -p term --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS**.
