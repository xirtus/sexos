# W27-L5: Jot Debug Adapter Protocol & Git Blame / Gutter Diff

- **Branch**: `next-wave/w27-l5-jot-dap-gitblame`
- **Scope**: `apps/jot` (`#![no_std]` + `alloc`)

## Summary

1. **`apps/jot/src/debug_adapter.rs`**
   - Pure-Rust `Content-Length` DAP stream framer (`DapFramer`, `encode_frame`) and lightweight `#![no_std]` JSON escaper/parser (`JsonValue`, `parse_json`).
   - Stateful `DapSession` managing `DapRunState::{Idle, Running, Stopped, Terminated}`, `DapBreakpoint` (line, column, `condition`, `hitCondition`, `logMessage`, verification state), `DapStackFrame`, `DapVariable`, `StoppedInfo`, and `WatchEvaluation`.
   - Builds framed DAP requests for `initialize`, `setBreakpoints`, `continue`, `next`, `stepIn`, `stepOut`, `stackTrace`, and `evaluate`, correlating inbound responses and events (`initialized`, `stopped`, `continued`, `output`, `exited`, `terminated`) to update live thread/frame/watch state.

2. **`apps/jot/src/git_blame.rs`**
   - Streaming `git blame --porcelain` parser (`BlamePorcelainParser`) and line-indexed `BlameMap` (`BlameAnnotation` with full/short commit hash, author, email, timestamp, timezone, summary, filename, uncommitted flag), caching commit metadata across subsequent hunks.
   - Fast LCS-based inline gutter diff marker calculator (`GutterDiffKind::{Added, Modified, DeletedAbove}`, `GutterMarker`, `compute_gutter_diff`, `compute_gutter_diff_text`) with common prefix/suffix trimming and bounded-memory DP fallback.

3. **`apps/jot/src/main.rs`**
   - Wired `mod debug_adapter;` and `mod git_blame;`.

## Verification

- `rustc --edition=2021 --test -D warnings apps/jot/src/debug_adapter.rs`: **5 passed, 0 failed, 0 warnings**
- `rustc --edition=2021 --test -D warnings apps/jot/src/git_blame.rs`: **6 passed, 0 failed, 0 warnings**
- `cargo check --manifest-path apps/jot/Cargo.toml --target x86_64-sex-app.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem --release`: **PASS (0 warnings in `jot`)**
