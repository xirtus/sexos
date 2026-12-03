# Wave 2, Lane 6 — Weft System Themes & Spindle Makeover S9–S13

- **Branch:** `next-wave/w2-l6-weft-spindle` (from Wave 1 integrated `777a42af3`)
- **Write scope:** `crates/weft/`, `crates/spindle-shell/`, `apps/term/`, `docs/handoff/ledger/2026-12-02-w2-l6-weft-spindle.md`
- **Status:** Complete & verified

## Deliverables

### 1. Spindle Makeover S9–S13 (`crates/spindle-shell/` & `apps/term/`)
- **S9 (Vi mode):** Added `EditMode::{Emacs, Vi}`, `ViState::{Insert, Normal}` (with `[I]`/`[N]` prompt badge), `ViAction`, and `ViEditor` in `crates/spindle-shell/src/editor.rs` supporting `Esc`, `i/a/I/A`, `h/j/k/l`, `w/b/e`, `0/$`, `x`, `dd/dw/D`, `cw/C`, `u`, `p`, and `Enter`. Wired into `apps/term/src/main.rs` (`Pane::vi`, prompt badge, key routing, history recall on `k`/`j`).
- **S10 (Multi-line editing):** Added `needs_continuation`, `insert_newline`, `CONTINUATION_PROMPT`, and `cursor_row_col` in `crates/spindle-shell/src/editor.rs`. Wired `Alt+Enter` literal newline insertion, automatic continuation on unbalanced quotes/brackets/braces/parens/trailing `|` or `\`, and multi-line cursor placement in `apps/term/src/main.rs`.
- **S11 (Right & Transient prompt):** Added `format_duration` (`142ms`, `3.2s`, `1m05s`), `format_right_prompt` (flush right with narrow-terminal fallback), and `format_transient_prompt` (`> <command>`). Wired into `Pane::say_prompt_header` and `Pane::redraw_line_clean` when `Engine::transient_prompt` is enabled.
- **S12 (`--help` flag description parser):** Added `HelpFlag`, `parse_help_flags`, and `help_flags_to_completions` in `crates/spindle-shell/src/complete.rs`, plus `Engine::register_help_flags` and automatic completion lookup for external commands in `complete_with_help`.
- **S13 (`spindle.rc` startup config):** Added `RcReport`, `Engine::edit_mode`, `Engine::transient_prompt`, `Engine::load_rc`, and the interactive `set` command (`set edit-mode = vi`, `set transient-prompt = true`, `set color`, `set theme`, `set font`) in `crates/spindle-shell/src/engine.rs`. Wired `spindle.rc` startup loading into `Pane::new` in `apps/term/src/main.rs`.

### 2. Weft System Theme Suite & ToastQueue (`crates/weft/`)
- **Curated Theme Presets (`crates/weft/src/theme.rs`):** Added `ThemePreset::{Noir, Alabaster, Nord, TokyoNight, RosePine}` with `ThemePreset::from_name`, `ThemePreset::palette`, `ThemePreset::theme`, `Theme::preset`, `Theme::from_preset_name`, and `preset = ...` support in `Theme::apply_settings`. Every preset is unit-tested to satisfy WCAG AAA (`>= 7.0`) for body text on window/surface/field and WCAG AA (`>= 4.5`) for control, dim text, accent, and danger roles.
- **ToastQueue (`crates/weft/src/overlays.rs`):** Added `ToastLevel`, `ToastEntry`, and bounded auto-expiring `ToastQueue` (`push`, `push_with_action`, `dismiss`, `clear`, `tick`, `next_expiry`, `visible`), re-exported from `crates/weft/src/lib.rs`.
- **Host-test portability (`crates/weft/Cargo.toml`, `crates/weft/tests/ui.rs`):** Scoped `sex-pdx` dev-dependency to `cfg(target_arch = "x86_64")` so `cargo test -p weft` runs natively on aarch64 macOS while preserving the x86_64 a11y wire test in CI.

## Verification
- `cargo test -p spindle-shell -p spindle-panes -p weft`:
  - `spindle-panes`: 13 passed, 0 failed
  - `spindle-shell`: 77 passed, 0 failed (including new S9–S13 tests in `tests/editor_and_makeover.rs`)
  - `weft`: 28 unit tests + 13 integration tests passed, 0 failed (including WCAG AA contrast & `ToastQueue` lifecycle tests)
- `cargo check -p term --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: passed with 0 errors and 0 warnings.
