# Wave 9, Lane 10 — Competitive Browser/OS Matrix & Wave 9 Fuzzing Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w9-l10-fuzz-matrix`
- **Base**: `41b60055f` (Wave 8 integrated)
- **Scope**: `fuzz/`, `scripts/competitive_matrix.py`, `scripts/tests/test_competitive_matrix.py`, `docs/perf/COMPETITIVE_MATRIX.md`, `.github/workflows/assurance.yml`, `docs/handoff/ledger/2026-12-02-w9-l10-fuzz-matrix.md`

## Deliverables

### 1. Wave 9 Fuzz Target & Seed Corpus (`fuzz_web_pipeline`)
- **`fuzz/fuzz_targets/fuzz_web_pipeline.rs`** (`fuzz/seeds/fuzz_web_pipeline/`):
  - Fuzzes `sex_web::page_pipeline::PagePipeline` (`before_request`, `record_response`, `record_not_modified`, `process_document`, `on_spa_navigation`, `blocker_mut().add_site_exception`, `reset_stats`):
    - Verifies `PipelineStats` accounting invariants (`requests_seen`, `blocked`, `cache_hits`, `cache_revalidations`, `network_fetches`, `documents_processed == native_media_handoffs + reader_extractions + standard_pages`).
    - Verifies `RequestAction` consistency (`is_blocked`, `is_cache_hit`, `effective_url`, `compat`, `qupid_handoff_ready`), `Cache-Control: no-store` non-caching guarantee, `select_yt_format_for_rung` across `QualityRung::P360..P2160`, and `PreparedPage::node_count()`.
  - Fuzzes `sex_font::shared_pool::SharedFontPool::from_bytes_verified` + `FontPoolClient` (`bind_bytes`, `bind_bytes_verified`, `try_bind_bytes`, `resolve`, `resolve_by_hash`, `resolve_verified`, `resolve_best`, `resolve_font`, `stats`, `reset_stats`):
    - Tests raw untrusted byte slices for zero panics and cross-method consistency (`from_bytes` vs `from_bytes_verified` vs `FontPoolClient` binders).
    - Packs valid `SXFP` v1 pools from fuzz-derived payloads via `pack_pool` and systematically mutates magic, version, flags/reserved fields, `table_checksum`, directory bytes, out-of-bounds offsets (with recomputed table checksum), invalid italic flags, payload bytes, and truncated buffers, asserting strict `PoolError` tamper rejection and clean `ResolveSource::Fallback` degradation in `FontPoolClient::resolve_verified`.
  - Seed corpus (5 files): `pipeline_yt_handoff.html`, `pipeline_reader_article.html`, `pipeline_tracker_and_spa.txt`, `sxfp_valid_v1.bin`, `sxfp_tampered_checksum.bin`.
- **Cargo & CI Wiring**:
  - Registered `[[bin]] name = "fuzz_web_pipeline"` in `fuzz/Cargo.toml` (`sex-font` and `sex-web` already present and locked in `fuzz/Cargo.lock`).
  - Updated `.github/workflows/assurance.yml`: added `crates/sex-font/**` path triggers, wired `--bin fuzz_web_pipeline` into `cargo check --locked` (**25 CI fuzz bins**), and added `fuzz_web_pipeline` to the time-capped `cargo fuzz run` loop.

### 2. SexOS + Kaleidoscope Competitive Matrix (`scripts/competitive_matrix.py`, `docs/perf/COMPETITIVE_MATRIX.md`)
- Built stdlib-only generator `scripts/competitive_matrix.py` extracting live repo metrics from `docs/perf/SCOREBOARD.md`, `docs/perf/trends.json`, `docs/perf/NEXT_WAVE_GATES.md`, `docs/perf/EFFICIENCY_REPORT.md`, `.github/workflows/assurance.yml`, `fuzz/`, and 16 verified source capability paths.
- Generated `docs/perf/COMPETITIVE_MATRIX.md` comparing **SexOS + Kaleidoscope** against **Linux**, **macOS**, **Omarchy**, and **Chrome** across 16 architectural & measured dimensions (SASOS zero-CR3 PKU isolation, 24,262/24,700 kernel budget, Climax 106.3%–365.8% of Linux, 0.51 ms SIMD alpha-over, 1.52 ms `sex-vt`, 20.00 ms / <50 ms Vellum PDF, 6.25 GB/s SWAR ELF scan, built-in Tracker Blocker, YouTube/MSE native conquest, Collar zero-sudo, native Clipboard History/Scratchpads/Keymap Layers, X9 protocol, `SharedFontPool` ~236.45 MiB savings, 25 CI fuzz bins / 51 seeded targets, 15 unified gate suites, Kaleidoscope Rust web engine).
- Added 6 unit tests in `scripts/tests/test_competitive_matrix.py`.

## Verification Results
- `cd fuzz && cargo check --locked` (all **25** CI fuzz bins): **PASS** (0 errors, 0 warnings in `sexos-fuzz`).
- `ruby -ryaml -e "YAML.load_file('.github/workflows/assurance.yml')"`: **PASS**.
- `python3 scripts/competitive_matrix.py --markdown-out docs/perf/COMPETITIVE_MATRIX.md --check`: **PASS**.
- `python3 -m unittest scripts/tests/test_competitive_matrix.py`: **PASS** (6/6 tests OK).
- `python3 -m unittest scripts/tests/test_license_and_bridge_guardrails.py scripts/tests/test_ui_naming_guardrails.py scripts/tests/test_service_recovery_matrix.py`: **PASS** (25/25 tests OK).
