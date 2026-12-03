# W29-L1: Real Release ELF64 Binary Size Baselines & SharedFontPool Verification

- **Branch**: `next-wave/w29-l1-real-elf-baselines`
- **Scope**: `scripts/record_elf_baselines.py`, `scripts/tests/test_record_elf_baselines.py`, `docs/perf/elf_baselines_w29.json`, `docs/perf/ELF_BASELINES_W29.md`

## Summary

1. **`scripts/record_elf_baselines.py`**
   - Implemented a zero-dependency pure-Python ELF64 section header parser (`parse_elf64_sections(path)`) supporting both little-endian and big-endian ELF64 binaries and stripped sectionless fallbacks, extracting `.text`, `.rodata`, `.data`, `.bss`, `other_alloc`, `total_loaded`, and `file_size`.
   - Implemented an OpenType/TrueType SFNT offset-table scanner (`detect_embedded_ttf_magic(raw)`) detecting `0x00010000` (TrueType) and `OTTO` (OpenType CFF) signatures with strict `numTables`/`searchRange`/`entrySelector`/`rangeShift` and printable ASCII table-tag validation to eliminate false positives while accurately catching embedded fonts.
   - Added CLI supporting `--build` (with `--targets` compiling real SexOS release ELFs for `x86_64-sex.json` and `x86_64-sex-app.json` via `cargo build --release -Z build-std=core,compiler_builtins,alloc`), `--scan-dir`, `--budgets` (`docs/perf/binary_budgets.json`), `--json-out`, `--markdown-out`, and `--fail-on-budget`.
   - Evaluates each measured ELF's actual file size and section caps against `docs/perf/binary_budgets.json` (reporting margin bytes, margin %, utilization %, and PASS/FAIL) and verifies `SharedFontPool` font-embed absence across all client/server binaries while recognizing `sexdisplay` as the single authorized `SharedFontPool` host.

2. **Real Compiled Release ELF64 Baselines (`docs/perf/elf_baselines_w29.json`, `docs/perf/ELF_BASELINES_W29.md`)**
   - Compiled and measured **10 real SexOS release ELF64 binaries** (6 servers on `x86_64-sex.json` and 4 apps on `x86_64-sex-app.json`):
     - `brootlite`: `1,318,920 B` (`1.26 MiB` / `8.00 MiB`, `+84.28%` margin, `.rodata` `111,168 B`, 0 TTF) — **PASS**
     - `files`: `3,381,208 B` (`3.22 MiB` / `6.00 MiB`, `+46.26%` margin, `.rodata` `393,800 B`, 0 TTF) — **PASS**
     - `linen`: `62,480 B` (`61.0 KiB` / `4.00 MiB`, `+98.51%` margin, `.rodata` `4,196 B`, 0 TTF) — **PASS**
     - `settings`: `1,115,056 B` (`1.06 MiB` / `6.00 MiB`, `+82.28%` margin, `.rodata` `103,784 B`, 0 TTF) — **PASS**
     - `sexbell`: `334,736 B` (`326.9 KiB` / `2.00 MiB`, `+84.04%` margin, `.rodata` `22,592 B`, 0 TTF) — **PASS**
     - `sexdisplay`: `9,568,992 B` (`9.13 MiB` / `10.00 MiB`, `+8.74%` margin, `.rodata` `6,581,792 B`, authorized `SharedFontPool` host: 12 SFNT faces) — **PASS**
     - `sexinput`: `130,632 B` (`127.6 KiB` / `2.00 MiB`, `+93.77%` margin, `.rodata` `12,777 B`, 0 TTF) — **PASS**
     - `silk-shell`: `2,772,344 B` (`2.64 MiB` / `6.00 MiB`, `+55.93%` margin, `.rodata` `857,037 B`, 0 TTF) — **PASS**
     - `silkbar`: `47,120 B` (`46.0 KiB` / `4.00 MiB`, `+98.88%` margin, `.rodata` `5,472 B`, 0 TTF) — **PASS**
     - `tether`: `1,003,408 B` (`979.9 KiB` / `6.00 MiB`, `+84.05%` margin, `.rodata` `549,616 B`, 0 TTF) — **PASS**
   - Proved **0 unauthorized embedded TTF/OTF tables** across all 9 measured non-host binaries (including `SharedFontPool` clients `tether`, `brootlite`, `files`, `settings`, and `silk-shell`), while confirming `sexdisplay` holds the canonical 12-face SFNT bundle.

3. **`scripts/tests/test_record_elf_baselines.py`**
   - Added 9 unit tests covering synthetic little/big-endian ELF64 parsing, sectionless fallback, invalid ELF error handling, TrueType (`0x00010000`) & OpenType (`OTTO`) SFNT detection, false-positive suppression, budget margin PASS/FAIL logic, authorized `SharedFontPool` host handling, CLI end-to-end JSON/Markdown output, and live `docs/perf/elf_baselines_w29.json` contract validation.

## Verification

- `python3 -m unittest -v scripts/tests/test_record_elf_baselines.py scripts/tests/test_binary_size_budget.py`: **18 passed, 0 failed** (9 new + 9 existing).
- `docs/perf/binary_budgets.json`, `servers/sexgpu-nv/`, and `kernel/src/` untouched.
