# 2026-12-02 Wave 2 Lane 9 — Performance Budgets, Binary Size Tracker & Scoreboard v2

- **Branch**: `next-wave/w2-l9-perf-budgets` (from integrated Wave 1 @ `777a42af3`)
- **Scope**: `scripts/binary_size_budget.py`, `scripts/sexos_vs_linux_scoreboard.py`, `scripts/tests/test_scoreboard.py`, `scripts/tests/test_binary_size_budget.py`, `docs/perf/binary_budgets.json`, `docs/perf/SCOREBOARD.md`, `docs/handoff/ledger/2026-12-02-w2-l9-perf-budgets.md`

## Summary of Changes

1. **ELF Binary Size & Bloat Budget Tracker (`scripts/binary_size_budget.py`, `docs/perf/binary_budgets.json`)**:
   - Added a standalone CLI tracker that discovers and inspects built SexOS ELF binaries (kernel, servers, apps), reporting `.text`, `.rodata`, `.data`, `.bss`, `total_bytes` (`.text + .rodata + .data`), and `file_bytes`.
   - Supports `llvm-size -A`, `readelf -SW`, and `size -A` with an automatic pure-Python ELF64/ELF32 section parser fallback (`parse_elf_sections_python`) verified bit-exact against `llvm-size -A` on `sex-kernel` (`.text=758,408 B`, `.rodata=158,632 B`, `.data=1,485,176 B`, `.bss=1,789,088 B`, `total=2,402,216 B`).
   - Added declarative budgets in `docs/perf/binary_budgets.json` (19 binaries across `kernel`, `server`, and `app` categories, default `+5.0%` regression threshold) with hard budget cap checks (`OVER_BUDGET`), baseline regression checks (`REGRESSION` / `IMPROVED` / `OK` via inline baseline or `--compare-baseline`), structured JSON output (`--json-out`), and Markdown summary table rendering (`--markdown-out`).
   - Added 8 unit tests in `scripts/tests/test_binary_size_budget.py` covering synthetic little/big-endian ELF64 headers, split sections, stripped/invalid ELFs, `llvm-size`/`readelf` parsers, budget pass/fail/regression logic, Markdown output, and end-to-end CLI exit codes.

2. **Scoreboard v2 — Desktop UI & Interactive Responsiveness Metrics (`scripts/sexos_vs_linux_scoreboard.py`, `docs/perf/SCOREBOARD.md`)**:
   - Extended `scripts/sexos_vs_linux_scoreboard.py` (schema v2) with 5 Wave 1/2 Desktop UI & Interactive Responsiveness metrics alongside the 8 core OS-vs-Linux KVM metrics:
     - `sexdisplay` 1080p SIMD alpha-over frame time: **0.51 ms** (budget `<= 4.0 ms`, 2.56× vs scalar)
     - `sexdisplay` 1080p SIMD glass-blur frame time: **4.29 ms** (budget `<= 8.0 ms`, 1.87× vs scalar)
     - `sex-vt` 160×48 full-frame render: **1.52 ms** (`1.70 ms` w/ ligatures, budget `<= 8.0 ms`)
     - Vellum 1080p PDF page render: **20.00 ms** (warm-cache 1920×2484, budget `<= 50.0 ms`)
     - `sex-pdx` SWAR ELF opcode scan throughput: **6,253.2 MB/s** (budget `>= 2,000 MB/s`, 6.37× vs byte scan)
   - Added `evaluate_desktop_budget()`, `detect_desktop_regressions()`, `--desktop-json` override support, and integrated desktop regression checks into `--compare-baseline --fail-on-regression`.
   - Regenerated `docs/perf/SCOREBOARD.md` with the new Desktop UI & Interactive Responsiveness table and cross-links to `scripts/binary_size_budget.py` and `docs/perf/binary_budgets.json`.
   - Extended `scripts/tests/test_scoreboard.py` with `DesktopUIScoreboardV2Tests` (3 new test methods; 17 total scoreboard tests).

## Verification

- `python3 -m unittest scripts/tests/test_scoreboard.py scripts/tests/test_binary_size_budget.py -v`: **25/25 passed** (0 failures, 0 errors).
- Verified pure-Python ELF64 parser matches `llvm-size -A` byte-for-byte on release `sex-kernel`.
