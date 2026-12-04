# Wave 37 Lane 7 (W37-L7) Handoff Ledger — `term` & `splicy` Static Font Diet

- **Date**: 2026-12-03
- **Lane**: W37-L7 (`next-wave/w37-l7-ab-hotswap-simulator`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Status**: COMPLETE (all ELF64 budgets & SFNT scans GREEN, 141/141 `splicy` host tests PASS, `EFFICIENCY_REPORT` `OVERALL=GREEN | Fonts=GREEN`)

## Root Cause Diagnosis

1. **`apps/term`** (`15` embedded SFNT tables, `7.77 MiB` `.rodata`, `11.98 MiB` ELF — over `6.00 MiB` budget):
   - `apps/term/Cargo.toml` depended on `sex-vt` with `features = ["render", "ligatures"]`.
   - `crates/sex-vt/Cargo.toml` pulls `sex-font` with default features (`bundled-fonts`), which transitively enabled `sex-font/bundled-fonts` across Cargo feature unification and linked Geist Mono (4 cuts), JetBrains Mono (4 cuts), and Noto fallback fonts (7 cuts) directly into `.rodata`.
2. **`apps/splicy`** (`2` embedded SFNT tables, `0.31 MiB` `.rodata`, `0.79 MiB` ELF):
   - `apps/splicy/Cargo.toml` depended on `sex-office`, whose `Cargo.toml` pulls `sex-font` with default features (`bundled-fonts`).
   - `apps/splicy/src/view.rs` instantiated `sex_office::Pen::sans` and `sex_office::Pen::mono`, pulling static `GEIST_SANS` and `GEIST_MONO` `.ttf` blobs directly into `.rodata`.

## Changes Made

- **`apps/term/`**:
  - `apps/term/Cargo.toml`: Removed `features = ["render", "ligatures"]` from `sex-vt`; added `sex-font = { path = "../../crates/sex-font", default-features = false }`, `sex-shape`, and `rustybuzz` (`default-features = false`).
  - `apps/term/src/render.rs`: Added `SharedFontPool`-backed terminal renderer (`FontPoolClient::resolve_best_pool_only` for `"Geist Mono"` and `"JetBrains Mono"` + `rustybuzz` ligature shaping) with zero static font embeds.
  - `apps/term/src/main.rs`: Switched `use sex_vt::render::...` to local `mod render;` and initialized `Faces` / `Painter` via `sex_font::FontPoolClient::unmapped()` (ready to bind mapped `SXFP` v1 pool bytes at runtime).
- **`apps/splicy/`**:
  - `apps/splicy/Cargo.toml`: Replaced `sex-office` with `sex-font = { path = "../../crates/sex-font", default-features = false }`.
  - `apps/splicy/src/canvas.rs`: Added `#![forbid(unsafe_code)]`-clean `Canvas`, `mix`, and `SharedFontPool`-backed `Pen` (`Pen::sans_with_pool` / `Pen::mono_with_pool` via `FontPoolClient::resolve_best_pool_only` + deterministic metric fallback when unmapped for host unit tests).
  - `apps/splicy/src/{lib.rs,view.rs,vu.rs,compositor.rs,tests.rs}`: Switched `sex_office` references to `crate::canvas` and added `View::bind_font_pool(&mut self, pool_bytes: Option<&'static [u8]>)`.
- **`Cargo.lock`**: Updated workspace member dependency edges for `term` and `splicy` (no new external crate versions) so `cargo build --locked` remains green.

## Real ELF64 Before / After (`x86_64-sex-app.json --release`)

Scanned via `scripts/record_elf_baselines.py::parse_elf64_sections`:

| Binary | Metric | Before | After | Delta | Budget / Target | Status |
| :--- | :--- | ---: | ---: | ---: | :--- | :--- |
| **`term`** | File size | `12,560,488 B` (`11.98 MiB`) | **`5,287,664 B` (`5.04 MiB`)** | **`-7,272,824 B` (`-6.94 MiB`, `-57.9%`)** | `< 6.00 MiB` | **PASS** |
| **`term`** | `.rodata` | `8,150,408 B` (`7.77 MiB`) | **`880,576 B` (`0.84 MiB`)** | **`-7,269,832 B` (`-6.93 MiB`)** | — | **PASS** |
| **`term`** | `.text` / `.data` / `.bss` | `2,985,650` / `1,124` / `660,944` | `2,982,914` / `1,124` / `621,888` | `-2,736` / `0` / `-39,056` | — | **PASS** |
| **`term`** | Embedded SFNT tables | `15` | **`0`** | **`-15`** | `0` | **PASS** |
| **`splicy`** | File size | `828,152 B` (`0.79 MiB`) | **`595,920 B` (`0.57 MiB`)** | **`-232,232 B` (`-0.22 MiB`, `-28.0%`)** | `< 16.00 MiB` | **PASS** |
| **`splicy`** | `.rodata` | `325,896 B` (`0.31 MiB`) | **`51,712 B` (`0.05 MiB`)** | **`-274,184 B` (`-0.26 MiB`)** | — | **PASS** |
| **`splicy`** | `.text` / `.data` / `.bss` | `404,818` / `996` / `8,640` | `445,170` / `996` / `8,640` | `+40,352` / `0` / `0` | — | **PASS** |
| **`splicy`** | Embedded SFNT tables | `2` | **`0`** | **`-2`** | `0` | **PASS** |

## Verification

- `cargo build --locked -Z build-std=core,compiler_builtins,alloc -Z build-std-features=compiler-builtins-mem -p term -p splicy --target x86_64-sex-app.json --release`: **PASS**
- `cargo test --no-default-features -p splicy --lib`: **PASS** (`141 passed; 0 failed; 0 ignored`)
- `python3 scripts/resource_efficiency_audit.py`: **PASS**
  `SexOS Resource Efficiency Audit: OVERALL=GREEN | Monoliths=GREEN (0 > 10000, 0 > 5000) | Kernel=GREEN (23455/24700) | Fonts=GREEN (0 direct, 0 sex-font, 30 shared-pool)`
