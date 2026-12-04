# Wave 37 Lane 1 (W37-L1) — 31-Binary Real ELF64 Baselines & `--all-budgeted` Recorder

- **Date:** 2026-12-03
- **Branch:** `next-wave/w37-l1-elf-baselines-31`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Status:** COMPLETE (25/31 real compiled release ELF64 binaries measured; 22/22 unit tests PASS; 2 real live font-embed/size violations surfaced cleanly)

## Summary of Changes

1. **`scripts/record_elf_baselines.py`**:
   - Expanded `BUILD_TARGETS` from 19 to all **31** budgeted binaries in `docs/perf/binary_budgets.json` (1 kernel, 14 servers, 16 apps), aligned with `sexos_build_spec.toml` and `servers/collar/Cargo.toml` (supporting `build_std`, `build_std_features`, `profile`, `features`, `pass_target_dir`, and `use_locked`).
   - Added `resolve_budgeted_build_targets(budgets)` to map every binary in `binary_budgets.json` to its SexOS target (`x86_64-sex.json` / `x86_64-sex-app.json` / `x86_64-sex-std.json`) with target-grouped ordering (`kernel -> x86_64-sex -> x86_64-sex-app -> x86_64-sex-std`) to maximize `cargo` `build-std` cache reuse.
   - Added `--all-budgeted`, `--timeout`, `--total-timeout`, and `--wave` CLI flags with per-binary timeout (`BuildTimeoutError`) and non-fatal build status tracking (`build_summary` + `build_attempts` in JSON and `## Build Status Summary` in Markdown), preserving 100% backwards compatibility with all existing CLI flags and tests.

2. **Real Wave 37 ELF64 Measurements (`docs/perf/elf_baselines_w37.json` & `docs/perf/ELF_BASELINES_W37.md`)**:
   - Compiled and measured **25 / 31** real release ELF64 binaries (up from 10 in Wave 29; +150% coverage):
     - **Kernel (1/1):** `sex-kernel` (`2.48 MiB` / `3.50 MiB` budget, `+29.13%` margin, 0 TTF embeds) — **PASS**
     - **Servers (12/14):** `collar`, `linen`, `sexacpi`, `sexbell`, `sexdisplay` (authorized `SharedFontPool` host, 12 SFNT, `+8.74%` margin), `sexdrive`, `sexinput`, `sexnet`, `sexstore`, `sext`, `silk-shell`, `silkbar` — **12/12 PASS**, 0 unauthorized TTF/OTF embeds
     - **Apps (12/16):** `bench`, `brootlite`, `climax`, `files`, `jot`, `kaleidoscope`, `play` (`qupid`), `settings`, `store`, `tether` — **10 PASS**, 0 unauthorized TTF/OTF embeds; **2 REAL VIOLATIONS caught**:
       - `splicy` (`766.9 KiB`, `+95.32%` under 16 MiB budget): **2 unauthorized embedded TrueType SFNT tables** (`0x00010000`, 18 tables, `GDEF`)
       - `term` (`12.26 MiB`, **`-104.29%` over 6.00 MiB budget**, `.rodata` = `7.41 MiB`): **15 unauthorized embedded TrueType SFNT tables** (`0x00010000`, 17–18 tables, `GDEF`)
   - **Unmeasured (6/31):**
     - Compile failures (5): `sexfiles`, `sexusb`, `moan`, `pdf`, `polyamour`
     - Per-binary timeout (1): `spreadeagle` (`x86_64-sex-std.json`, `profile=lean`, timed out at 35s)

3. **Unit Tests (`scripts/tests/test_record_elf_baselines.py`)**:
   - Added `AllBudgetedModeTests` covering all-31 target resolution & ordering, fallback target synthesis, mocked `--all-budgeted` mixed outcomes (`built`/`failed`/`timeout`) & Wave 37 Markdown rendering, and the live `docs/perf/elf_baselines_w37.json` / `ELF_BASELINES_W37.md` artifact contract.

## Verification

- `python3 -m unittest -v scripts/tests/test_record_elf_baselines.py scripts/tests/test_binary_size_budget.py`: **22/22 PASS**
- Guardrails verified: `docs/perf/binary_budgets.json`, `docs/perf/elf_baselines_w29.json`, `servers/sexgpu-nv/`, and `kernel/src/` untouched.

## Follow-Up Recommendations

- Strip the 2 embedded TTF fonts from `apps/splicy` and 15 embedded TTF fonts from `apps/term` (migrating both to `SharedFontPool` via `sex-font` with `default-features = false`) to bring all 25 measured release ELFs to 100% PASS and bring `term` back well under its 6.00 MiB budget.
- Fix the pre-existing compile errors in `sexfiles`, `sexusb`, `moan`, `pdf`, and `polyamour` so subsequent waves can reach 31/31 measured release ELF64 coverage.
