# Wave 39 Lane 1 (W39-L1) — Post-Diet 1.0 GA Real ELF64 Baselines

- **Date:** 2026-12-03
- **Branch:** `next-wave/w39-l1-elf-baselines-post-diet`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Status:** COMPLETE (**25/25 measured release ELF64 binaries PASS**, **0 FAIL**, **0 unauthorized embedded TTF/OTF fonts**)

## Summary of Changes

1. **Wave 39 Post-Diet Real ELF64 Baselines (`docs/perf/elf_baselines_w39.json` & `docs/perf/ELF_BASELINES_W39.md`)**:
   - Executed:
     ```bash
     python3 scripts/record_elf_baselines.py --all-budgeted --wave W39-L1 \
       --json-out docs/perf/elf_baselines_w39.json \
       --markdown-out docs/perf/ELF_BASELINES_W39.md
     ```
   - **Overall Budget Gate:** **PASS** (`25` PASS, `0` FAIL across `25` measured / `31` budgeted binaries; `all_passed: true`).
   - **SharedFontPool Font-Embed Check:** **VERIFIED CLEAN** (`0` unauthorized embedded TTF/OTF SFNT tables across all 24 client/server/kernel binaries; `1` authorized host `sexdisplay` with `12` SFNT tables; `all_font_pool_clean: true`).

2. **Category Breakdown (25/31 Measured Release ELF64 Binaries)**:
   - **Kernel (1/1 PASS):** `sex-kernel` — `2,600,888 B` (`2.48 MiB`) / `3.50 MiB` budget (`+29.13%` margin, `0` TTF embeds).
   - **Servers (12/14 measured, 12/12 PASS):** `collar`, `linen`, `sexacpi`, `sexbell`, `sexdisplay` (`9.13 MiB` / `10.00 MiB`, `+8.74%` margin, authorized `SharedFontPool` host with 12 SFNT), `sexdrive`, `sexinput`, `sexnet`, `sexstore`, `sext`, `silk-shell`, `silkbar`.
   - **Apps (12/16 measured, 12/12 PASS):** `bench`, `brootlite`, `climax`, `files`, `jot`, `kaleidoscope`, `play`, `settings`, `splicy`, `store`, `term`, `tether`.
   - **Unmeasured (6/31 — pre-existing compile errors):** `moan`, `pdf`, `polyamour`, `sexfiles`, `sexusb`, `spreadeagle` (0 timeouts).

3. **Post-Diet Verification (`term` & `splicy` vs. Wave 37 Baseline)**:

| Binary | Metric | Wave 37 (Pre-Diet) | Wave 39 (Post-Diet) | Delta | Budget | W39 Margin | Status |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :---: |
| **`term`** | File size | `12,853,000 B` (`12.26 MiB`) | **`5,579,520 B` (`5.32 MiB`)** | **`-7,273,480 B` (`-6.94 MiB`, `-56.59%`)** | `6.00 MiB` (`6,291,456 B`) | `+11.32%` (`+711,936 B`) | **PASS** |
| **`term`** | `.rodata` | `7,772,072 B` (`7.41 MiB`) | **`502,544 B` (`490.8 KiB`)** | **`-7,269,528 B` (`-6.93 MiB`, `-93.53%`)** | — | — | **PASS** |
| **`term`** | Embedded SFNT | `15` | **`0`** | **`-15`** | `0` | — | **PASS** |
| **`splicy`** | File size | `785,264 B` (`766.9 KiB`) | **`552,816 B` (`539.9 KiB`)** | **`-232,448 B` (`-227.0 KiB`, `-29.60%`)** | `16.00 MiB` (`16,777,216 B`) | `+96.70%` (`+16,224,400 B`) | **PASS** |
| **`splicy`** | `.rodata` | `311,296 B` (`304.0 KiB`) | **`37,120 B` (`36.2 KiB`)** | **`-274,176 B` (`-267.8 KiB`, `-88.08%`)** | — | — | **PASS** |
| **`splicy`** | Embedded SFNT | `2` | **`0`** | **`-2`** | `0` | — | **PASS** |

## Verification & Guardrails

- Verified `docs/perf/elf_baselines_w39.json` summary fields: `measured_count=25`, `pass_count=25`, `fail_count=0`, `embedded_ttf_count=0`, `font_pool_host_count=1`, `all_passed=true`, `all_font_pool_clean=true`.
- Verified `docs/perf/ELF_BASELINES_W39.md` shows `Overall Budget Gate: PASS (25 PASS, 0 FAIL)` and `SharedFontPool Font-Embed Check: VERIFIED CLEAN (0 embedded TTF/OTF)`.
- Guardrails confirmed: `docs/perf/binary_budgets.json`, `docs/perf/elf_baselines_w29.json`, and `docs/perf/elf_baselines_w37.json` untouched; only the 3 authorized Wave 39 files were created and committed.
