# Wave 3, Lane 10 — Fuzzing & UI Naming/Zero-Sudo Guardrails Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w3-l10-fuzz-guardrails`
- **Base**: `88cc61856` (Wave 2 integrated)
- **Scope**: `fuzz/`, `scripts/tests/test_ui_naming_guardrails.py`, `.github/workflows/assurance.yml`, `docs/handoff/ledger/2026-12-02-w3-l10-fuzz-guardrails.md`

## Deliverables

### 1. Wave 3 Fuzz Targets & Seed Corpora
- **`fuzz/fuzz_targets/fuzz_spindle_shell.rs`** (`fuzz/seeds/fuzz_spindle_shell/`):
  - Fuzzes `spindle_shell::parser::parse`, `spindle_shell::editor::check_syntax` (verifying parser/diagnostic consistency), `Engine::load_rc` (`spindle.rc` startup config with `MemHost`, verifying zero panics, no leaked pending external/job state, and preserved `last_exit`), `parse_help_flags` + `help_flags_to_completions`, and `Engine::highlight` byte-range bounds.
- **`fuzz/fuzz_targets/fuzz_web_cache.rs`** (`fuzz/seeds/fuzz_web_cache/`):
  - Fuzzes `sex_web::cache::parse_cache_control` (including `no-store` enforcement) and `AssetCache` LRU/eviction/revalidation byte-budget invariants.
  - Fuzzes `sex_web::FindState` case-insensitive ASCII & Unicode search, match bounding-rect validity, cycling (`next`/`prev`/`select`), `scroll_target_y`, and `paint_find_highlights`.
  - Fuzzes `sex_web::SmoothScroll` physics steps (`default` and `clamped` configs) including `NaN`/`Inf` rejection and strict finiteness + bounds/overscroll envelope invariants.
- Registered `spindle-shell` and `sex-web` dependencies and both `[[bin]]` targets in `fuzz/Cargo.toml`, updated `fuzz/Cargo.lock`, and wired both targets, path triggers, and the new UI guardrails test into `.github/workflows/assurance.yml`.

### 2. Automated UI Naming, Zero-Sudo & Theme-Sync Guardrail Suite
- **`scripts/tests/test_ui_naming_guardrails.py`**:
  - Enforces `docs/DESIGN_GUARDRAILS.md` §6 mechanically across `crates/sex-collar/src/`, `servers/collar/src/`, `apps/settings/src/grants.rs`, `servers/silk-shell/src/palette_engine.rs`, and `servers/silk-shell/src/collar_policy.rs`.
  - Verifies zero `sudo`, `uid 0`, `hotwire`, or `inject` in production UI string literals (excluding comments and `#[cfg(test)]` modules).
  - Verifies canonical SexOS verbs (`graft`, `prune`, `hotswap`, `Reboot`) in Collar `Right::label()` / `as_str()`, Tatami's Collar Rights & Diary pane, and Silk Shell palette/command definitions.
  - Verifies all 5 curated Weft theme presets (`Noir`, `Alabaster`, `Nord`, `Tokyo Night`, `Rose Pine`) stay synchronized in order, variant names, display labels, and slugs across `crates/weft/src/theme.rs` and `apps/settings/src/model.rs`.

## Verification Results
- `cd fuzz && cargo check --locked --bin fuzz_tls ... --bin fuzz_spindle_shell --bin fuzz_web_cache`: **PASS** (0 errors, 0 warnings in `sexos-fuzz`).
- `ruby -ryaml -e "YAML.load_file('.github/workflows/assurance.yml')"`: **PASS**.
- `python3 -m unittest -v scripts/tests/test_ui_naming_guardrails.py scripts/tests/test_service_recovery_matrix.py scripts/tests/test_x17_tether_proof.py`: **PASS** (28/28 tests OK).
