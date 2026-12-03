# Wave 2, Lane 8 — Daily-Driver Apps (Loom, Tatami & Vegavis) Polish Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w2-l8-daily-apps`
- **Worktree**: `.worktrees/next-wave/l8-office-ai-suite`
- **Exclusive Write Scope**: `apps/files/`, `apps/settings/`, `apps/vegavis/`, `docs/handoff/ledger/2026-12-02-w2-l8-daily-apps.md`

## Summary of Changes

### 1. Loom (`apps/files/`) — macOS Quick Look Preview & Fuzzy Filter
- Added `apps/files/src/quicklook.rs`:
  - Instant side-pane preview synthesis (`synthesize`, `QuickLookPreview`, `QuickLookState`, `render_pane`) with strict size caps (`MAX_PREVIEW_BYTES = 16 KiB`, `MAX_SNIPPET_LINES = 24`, `MAX_LINE_CHARS = 96`, `MAX_OUTLINE_HEADINGS = 16`, `MAX_HEX_BYTES = 128`) so large files never stall the UI.
  - Language detection (`detect_language`) for Rust, C/C++, Python, JS/TS, Markdown, TOML, JSON, YAML, Shell/Qlue, HTML, CSS, SQL, Assembly, Go, Zig, Lua, Makefile, Dockerfile, etc.
  - Line-numbered UTF-8 text/code snippet preview and Markdown ATX heading outline extraction (`extract_markdown_outline`, skipping fenced code blocks).
  - Container header dimension inspection (`inspect_image_header`) for PNG (IHDR), JPEG (SOF0..SOF15), BMP (DIB), and PPM/PGM/PBM (`P1`..`P6`).
  - Binary magic signature detection (`detect_magic`) and bounded hex/ASCII dump (`format_hex_dump`).
  - Added 6 host unit tests.
- Enhanced `apps/files/src/search.rs`:
  - Added fuzzy live-filter scoring (`fuzzy_score`, `fuzzy_filter_names`) and stateful `LiveFilter` for `/` instant directory filtering.
  - Added keyboard navigation decoder (`NavAction`, `decode_nav_key`) supporting `j`/`k`, `Enter`, `Backspace`, `Space` (toggle Quick Look), `/` (start filter), and `Esc`.
  - Added 4 host unit tests.
- Wired Quick Look (`Space`), `/` live fuzzy filter, and `j`/`k` navigation into `apps/files/src/main.rs`.

### 2. Tatami (`apps/settings/`) — Theme Picker, Trackpad & Collar Rights Panes
- Enhanced `apps/settings/src/model.rs` & `apps/settings/src/noir_ui.rs`:
  - Added `SystemTheme` enum and `SYSTEM_THEMES` palette specs + `theme_palette()` for all 5 curated themes: `Noir`, `Alabaster`, `Nord`, `Tokyo Night`, and `Rose Pine`.
  - Added `TrackpadProfile` on `Model` exposing natural scrolling, inertial glide, 3-finger Space swipe, palm rejection, and clamped pointer speed with `sex_config::Config` sync.
  - Added host unit tests in `model.rs` covering theme cycling/lookup and trackpad profile sync.
- Enhanced `apps/settings/src/panes.rs`:
  - Exposed `SYSTEM_THEME_NAMES`, `TRACKPAD_FEATURES`, and refined `TRACKPAD` group captions/notes for pointer speed, inertial glide, palm rejection, natural scrolling, and 3-finger Space swipe.
- Enhanced `apps/settings/src/grants.rs`:
  - Added Collar Rights & Audit Diary (`DiaryOutcome`, `DiaryEntry`, `parse_diary`, `render_collar_pane`) displaying scoped rights grants for grafted programs and timestamped UTC audit diary entries using canonical SexOS wording (zero `sudo`/`root`).
  - Added host unit test asserting canonical wording and zero forbidden terms.

### 3. Vegavis (`apps/vegavis/`) — Slash Commands & Markdown Code-Block Tools
- Enhanced `apps/vegavis/src/app.rs`:
  - Added structured slash-command parser, autocomplete hint provider, Markdown conversation exporter, and dispatcher (`SLASH_COMMANDS`, `parse_slash_command`, `slash_autocomplete`, `export_chat_markdown`, `dispatch_slash_command`) for `/explain`, `/fix`, `/summarize`, `/run`, `/clear`, and `/export`.
  - Wired slash command dispatch into `App::send()`.
  - Added host unit test covering all 6 commands, autocomplete filtering, and dispatch outcomes.
- Enhanced `apps/vegavis/src/md.rs`:
  - Added `CodeBlock`, `extract_code_blocks`, and `code_block_at` with normalized language tag and 0-based copy index, and updated code block UI headers with block indices.
  - Added host unit test for code-block extraction.
- Enhanced `apps/vegavis/src/store.rs`:
  - Added `SearchHit` and `search_conversations` for case-insensitive multi-term full-text search across conversation titles and message bodies with relevance ranking and bounded snippets.
  - Added host unit test for conversation search.

## Verification Results

- `cargo test -p vegavis`: **PASS** (11 passed, 0 failed)
- Loom host unit tests (`rustc --edition 2021 --test` on `quicklook.rs` & `search.rs`): **PASS** (6 + 4 = 10 passed, 0 failed)
- Tatami host unit gate (`bash scripts/settings_host_gate.sh`): **PASS** (all suites passed, including new `model.rs` and `grants.rs` tests)
- `cargo check -p files -p settings --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec`: **PASS**
- `cargo check -p vegavis --target x86_64-sex-std.json -Z build-std=std,panic_abort -Z json-target-spec`: **PASS**
