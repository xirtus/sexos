# W23-L5 Ledger: Weft 240 Hz Layout Arena, Analytical Spring, Multi-Cursor Editor & WCAG Token Benchmarks

- **Date:** 2026-12-02
- **Lane:** W23-L5 (Weft 240 Hz Layout Arena & Analytical Spring Benchmark Engineer)
- **Branch:** `next-wave/w23-l5-weft-sexfont-bench`
- **Worktree:** `.worktrees/next-wave/l5-collar-bell-sext`
- **Benchmark Harness:** `crates/weft/tests/bench_ui_layout.rs`
- **Command:** `cargo test --release --locked -p weft --test bench_ui_layout -- --nocapture`

## Summary

Added a release-mode integration benchmark suite (`crates/weft/tests/bench_ui_layout.rs`, `#![forbid(unsafe_code)]`, 0 compiler warnings in `weft`) covering four core Weft UI subsystems:

1. **`bench_layout_arena_1000_nodes_240hz`** — Frame-reset (`LayoutArena::reset`) + 1,000-node nested flexbox tree (`1 root Column → 9 Row panels → 90 Column groups → 900 leaf items`) solved over 2,000 frames at 1920×1080. Asserts backing `Vec` capacity (`1000 / 1000`) and raw buffer pointer stability on every single frame (zero heap reallocations) and asserts `< 500 µs/frame` against the 240 Hz 4,166.67 µs frame budget.
2. **`bench_spring_animator_throughput`** — 1,000,000 analytical closed-form damped harmonic oscillator steps (`SpringAnimator::step_f64`) across `Snappy`, `MacSheet`, `Gentle`, and `Bouncy` presets at `dt = 1/240 s`, retargeting on settle so 100% of steps execute full analytical ODE integration.
3. **`bench_code_editor_multicursor_and_tokenize`** — 500 batch operations (250 inserts + 250 backspaces) with 10 simultaneous cursors on a 2,000-line Rust `CodeEditorModel` (`PieceTable`), plus 100-iteration syntax tokenization (`tokenize`) of 2,000-line Rust (84,275 B, 20,330 tokens/pass) and JavaScript (82,919 B, 19,324 tokens/pass) documents with full 6-`TokenKind` coverage assertions.
4. **`bench_wcag_design_tokens_audit`** — Correctness audit verifying all 5 `ThemePreset`s (`Noir`, `Obsidian`, `LinenLight`, `HighContrast`, `SunsetWarm`) pass WCAG 2.1 AA (`>= 4.5:1`) and `HighContrast` passes WCAG 2.1 AAA (`>= 7.0:1`), followed by 10,000 full 5-preset audit iterations (1,320,000 foreground/background contrast-pair evaluations).

## Measured Results (`--release --locked`)

All 4 benchmark tests passed (`4 passed; 0 failed; 0 warnings` in `weft`).

| Benchmark | Workload | Uncontended Run (0.18 s) | Under Parallel-Build Load (1.39 s) | Gate / Budget |
| :--- | :--- | ---: | ---: | :--- |
| `bench_layout_arena_1000_nodes_240hz` | 2,000 frames × 1,000 nodes (frame-reset + solve) | **40.01 µs/frame** (0.96% of 240 Hz budget) | 334.16 µs/frame (8.02% of 240 Hz budget) | `< 500 µs/frame`, zero-realloc (`cap=1000/1000`) — **PASS** |
| `bench_spring_animator_throughput` | 1,000,000 active analytical ODE steps (`f64`, 240 Hz `dt`) | **81.51 M steps/s** (12.3 ns/step) | 28.86 M steps/s (34.7 ns/step) | `> 1 M steps/s` — **PASS** |
| `bench_code_editor_multicursor_and_tokenize` (10-cursor edits) | 500 10-cursor batch ops on 2,000-line doc | **33.31 µs/op** | 126.55 µs/op | 10 cursors preserved — **PASS** |
| `bench_code_editor_multicursor_and_tokenize` (Rust tokenize) | 2,000 lines / 84,275 B / 20,330 tokens (100 iters) | **168.88 µs/op** (**499.02 MB/s**) | 1,641.82 µs/op (51.33 MB/s) | All 6 `TokenKind`s verified — **PASS** |
| `bench_code_editor_multicursor_and_tokenize` (JS tokenize) | 2,000 lines / 82,919 B / 19,324 tokens (100 iters) | **233.34 µs/op** (**355.35 MB/s**) | 2,389.25 µs/op (34.71 MB/s) | All 6 `TokenKind`s verified — **PASS** |
| `bench_wcag_design_tokens_audit` | 10,000 full 5-preset audits (AA + HighContrast AAA) | **18.27 µs/full-audit** (3.05 µs/preset, 138.4 ns/pair) | 138.50 µs/full-audit (23.08 µs/preset, 1,049.3 ns/pair) | 5/5 AA PASS, HighContrast AAA PASS — **PASS** |

## Verification Output (Uncontended Baseline)

```text
running 4 tests
[bench_spring_animator_throughput] steps=1000000 elapsed=12.27 ms | 81.51 M steps/s (12.3 ns/step)
test bench_spring_animator_throughput ... ok
[bench_code_editor_multicursor_and_tokenize] 10-cursor batch edits: ops=500 | 33.31 µs/op
[bench_code_editor_multicursor_and_tokenize] Rust tokenize (2000 lines, 84275 bytes, 20330 tokens/pass): 168.88 µs/op | 499.02 MB/s
[bench_code_editor_multicursor_and_tokenize] JS tokenize   (2000 lines, 82919 bytes, 19324 tokens/pass): 233.34 µs/op | 355.35 MB/s
test bench_code_editor_multicursor_and_tokenize ... ok
[bench_layout_arena_1000_nodes_240hz] frames=2000 nodes/frame=1000 elapsed=80.01 ms | 40.01 µs/frame (0.96% of 240Hz 4166.67 µs budget) | zero-realloc=OK (cap=1000/1000)
test bench_layout_arena_1000_nodes_240hz ... ok
[bench_wcag_design_tokens_audit] presets=5 (all AA PASS, HighContrast AAA PASS) | iters=10000 elapsed=182.71 ms | 18.27 µs/full-5-preset-audit (3.05 µs/preset, 138.4 ns/pair)
test bench_wcag_design_tokens_audit ... ok

test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.18s
```
