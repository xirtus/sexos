# Wave 4, Lane 10 — Fuzzing & License/Bridge Guardrails Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w4-l10-fuzz-license`
- **Base**: `c8885106e` (Wave 3 integrated)
- **Scope**: `fuzz/`, `scripts/tests/test_license_and_bridge_guardrails.py`, `.github/workflows/assurance.yml`, `docs/handoff/ledger/2026-12-02-w4-l10-fuzz-license.md`

## Deliverables

### 1. Wave 4 Fuzz Targets & Seed Corpora
- **`fuzz/fuzz_targets/fuzz_web_blocker.rs`** (`fuzz/seeds/fuzz_web_blocker/`):
  - Fuzzes `sex_web::blocker::DomainBlocker`, `extract_host`, `fnv1a_domain`, and `fnv1a_lower_bytes` across arbitrary/malformed domains and URLs: verifies ASCII case-insensitivity, suffix-label subdomain matching, global/site/scoped allowlist exceptions, disable-toggle override, and `BlockStats` accounting invariants (`blocked + allowed_by_exception <= checked`, `blocked_permille() <= 1000`).
  - Fuzzes `sex_web::tab_suspend::TabSuspender` across arbitrary tab lifecycles and configs: verifies strict LRU ordering within `IdleTimeout` and `MemoryBudget` passes, exact reclaimed-byte accounting, and hard protection invariants guaranteeing active, pinned, audio-playing, and dirty-form (`has_unsaved_form`) tabs are never suspended.
- **`fuzz/fuzz_targets/fuzz_splicy_proxy.rs`** (`fuzz/seeds/fuzz_splicy_proxy/`):
  - Fuzzes `splicy::proxy::ProxyPlanner`, `FrameRate`, and `FrameRateConformer` across arbitrary resolutions (up to 16K), standard broadcast & arbitrary positive rational frame rates (plus zero-denominator/numerator rejection), bitrates, and timelines up to 10h (`36_000_000_000` µs / `4_320_000` frames): verifies macroblock-16 alignment, zero div-by-zero/overflow/panic, exact rational remainder bounds, monotonicity, and `RenderPurpose::Export` vs `OfflineOriginal` source selection invariants.
  - Fuzzes `splicy::waveform::WaveformMipmap` and `WaveformPeakCache` across arbitrary stereo PCM payloads, sample rates, bucket granularities, inverted/out-of-bounds ranges, and LRU budget configs: verifies `MAX_MIP_LEVELS` cap, `PeakBucket.min <= PeakBucket.max`, exact query column counts, and `len() <= max_entries` / `total_bytes <= max_bytes` cache invariants.
- Registered `splicy` (`default-features = false`) and both `[[bin]]` targets in `fuzz/Cargo.toml`, updated `fuzz/Cargo.lock`, and wired both targets, path triggers (`apps/splicy/**`, `docs/BRIDGE_LEDGER.md`, `docs/DESIGN_GUARDRAILS.md`, `scripts/tests/test_license_and_bridge_guardrails.py`), and the new license/bridge guardrails step into `.github/workflows/assurance.yml`.

### 2. License & Bridge Compliance Guardrail Suite
- **`scripts/tests/test_license_and_bridge_guardrails.py`**:
  - Mechanically verifies `docs/DESIGN_GUARDRAILS.md` §3 and `docs/BRIDGE_LEDGER.md`:
    1. `docs/BRIDGE_LEDGER.md` exists, contains sections 1–5, and all Markdown tables parse cleanly with consistent column counts (including the 6-column Table 1 bridge schema).
    2. Neither `kernel/Cargo.toml` nor any `GPL-3.0-only` app crate (`apps/*/Cargo.toml`) depends directly or transitively on any `GPL-2.0-only` crate or `tuxedo`, and any `GPL-2.0-only` / `tuxedo`-using component is listed in Table 1 of `docs/BRIDGE_LEDGER.md`.
    3. Wave 1–4 crates (`servers/collar/Cargo.toml`, `crates/sex-collar/Cargo.toml`, `crates/sex-web/Cargo.toml`, `crates/weft/Cargo.toml`, `crates/spindle-shell/Cargo.toml`, `crates/sex-net/Cargo.toml`, `crates/sex-vt/Cargo.toml`, `crates/sex-pdx/Cargo.toml`, `crates/sex-hwdb/Cargo.toml`, `apps/splicy/Cargo.toml`, `apps/settings/Cargo.toml`, `apps/monitor/Cargo.toml`, `fuzz/Cargo.toml`) declare explicit valid SPDX licenses (`GPL-3.0-only` or `GPL-2.0-or-later OR MIT`).

## Verification Results
- `cd fuzz && cargo check --locked --bin fuzz_tls ... --bin fuzz_web_blocker --bin fuzz_splicy_proxy`: **PASS** (0 errors, 0 warnings in `sexos-fuzz`).
- `ruby -ryaml -e "YAML.load_file('.github/workflows/assurance.yml')"`: **PASS**.
- `python3 -m unittest -v scripts/tests/test_license_and_bridge_guardrails.py scripts/tests/test_ui_naming_guardrails.py scripts/tests/test_service_recovery_matrix.py`: **PASS** (25/25 tests OK).
