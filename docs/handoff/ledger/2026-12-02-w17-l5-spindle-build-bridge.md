# Wave 17, Lane 5 — Spindle Build-Watch, Rustc Diagnostics & Workspace Task DAG

- **Branch**: `next-wave/w17-l5-spindle-build-bridge`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `apps/spindle/src/{build_watch.rs,workspace_tasks.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w17-l5-spindle-build-bridge.md`

## Summary of Changes

1. **Debounced Incremental Watcher & Rustc/Clippy Diagnostic Parser (`apps/spindle/src/build_watch.rs`)**:
   - Implemented `#![no_std]` + `alloc`, soft-float-safe `BuildWatch` with path normalization, default ignore rules for `target/`, `.git/`, `.hg/`, `.svn/`, `node_modules/`, and editor/temp files (`.swp`, `.swo`, `.tmp`, `.bak`, `~`, `#...#`, `.#...`, `.DS_Store`), plus extensible custom ignore directories/suffixes.
   - Added configurable debounce window (`DEFAULT_DEBOUNCE_MS = 150`) that deduplicates and coalesces rapid file-change bursts into a single `RebuildTrigger`, plus `flush_now` for immediate triggers.
   - Implemented `parse_rustc_diagnostics` supporting both multi-line human-readable and `--message-format=short` `rustc`/`clippy` output: extracts `Severity::{Error, Warning, Note, Help}`, error/lint codes (`E0308`, `E0425`, `clippy::*` including `#[warn(...)]` note extraction), `file:line:col` `JumpLocation`s, message summaries, and `DiagnosticSummary` totals while filtering Cargo summary footers.
   - Added 5 host unit tests covering ignore rules, debounce coalescing, sequential bursts/forced flush, multi-line rustc+clippy parsing, and short-format parsing.

2. **Workspace Task Manifest Parser & Incremental DAG Runner (`apps/spindle/src/workspace_tasks.rs`)**:
   - Implemented lightweight `spindle.toml` parser (`TaskManifest::parse`, `TaskSpec`) supporting `[tasks.<name>]` sections (`cmd`, `deps`, `inputs`, inline `env = { ... }`) and `[tasks.<name>.env]` sub-sections, with strict validation (`MissingCmd`, `DuplicateTask`, `UnknownField`, `InvalidSection`, `SyntaxError`).
   - Implemented `TaskGraph::from_manifest` with missing-dependency checks, Kahn's-algorithm cycle detection (`GraphError::CycleDetected`), deterministic lexicographic `topological_order`, and parallel wave grouping (`ready_wave`, `execution_waves`).
   - Implemented FNV-1a 64-bit input content-hash caching (`TaskCache`, `compute_task_digest`, `TaskGraph::run_incremental`) hashing `cmd`, `env`, upstream dependency digests, and declared `inputs` to skip up-to-date tasks and halt downstream waves on failure.
   - Added 5 host unit tests covering `spindle.toml` parsing, cycle & missing-dep detection, topological order & parallel waves, input-hash incremental skipping/invalidation, and manifest errors & failure halting.

3. **Module Wiring (`apps/spindle/src/main.rs`)**:
   - Wired `#[allow(dead_code)] mod build_watch;` and `#[allow(dead_code)] mod workspace_tasks;`.

## Verification Results

- `rustc -D warnings --edition=2021 --test apps/spindle/src/build_watch.rs`: **PASS** (5/5 passed, 0 failed, 0 warnings)
- `rustc -D warnings --edition=2021 --test apps/spindle/src/workspace_tasks.rs`: **PASS** (5/5 passed, 0 failed, 0 warnings)
- `cargo check --locked -p spindle --target x86_64-sex.json -Z build-std=core,alloc`: **PASS** (0 errors, 0 warnings in `build_watch.rs` and `workspace_tasks.rs`)
