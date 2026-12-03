# Wave 15, Lane 8 — Jot LSP-Lite Client Bridge & Symbol Outline Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w15-l8-jot-lsp-multicursor`
- **Worktree**: `.worktrees/next-wave/l8-office-ai-suite`
- **Exclusive Write Scope**: `apps/jot/`, `docs/handoff/ledger/2026-12-02-w15-l8-jot-lsp-multicursor.md`

## Summary of Changes

### 1. LSP-Lite Client Bridge (`apps/jot/src/lsp_bridge.rs`)
- Added `#![no_std]` + `alloc` pure-Rust JSON-RPC 2.0 `Content-Length` framing encoder/decoder (`encode_frame`, `LspFramer`, `FrameError`) supporting partial incremental reads (byte-by-byte or split header/body), case-insensitive `Content-Length` parsing with extra headers, and batched/pipelined frames.
- Added minimal `#![no_std]` JSON escaper (`json_escape`) and recursive-descent parser (`parse_json`, `JsonValue`).
- Added `LspClientState` generating framed `initialize`, `initialized`, `textDocument/didOpen`, `textDocument/didChange`, `textDocument/completion`, and `textDocument/hover` messages, tracking pending request IDs (`PendingRequest`), and decoding incoming responses and notifications (`LspEvent`).
- Added line-indexed `DiagnosticStore` parsing `textDocument/publishDiagnostics` across all 4 severities (`Error`, `Warning`, `Info`, `Hint`) with UTF-16 `LspRange` and UTF-8 byte-span resolution (`utf16_pos_to_byte_offset`, `lsp_range_to_byte_span`, `resolve_byte_spans`).
- Added 4 host unit tests.

### 2. Symbol Outline Extractor & Fuzzy Ranker (`apps/jot/src/outline_symbols.rs`)
- Added `#![no_std]` + `alloc` single-pass symbol-outline extractor (`extract_symbols(lang, src) -> Vec<DocumentSymbol>`) with path inference (`SymbolLang::from_path`) covering:
  - **Rust**: `fn` (including `const fn`, `async fn`, `pub(...)`), `struct`, `enum`, `trait`, `impl`, `mod`, `const`, skipping `//` and nested `/* ... */` comments.
  - **JavaScript / TypeScript**: `function` / `function*`, `class`, and `const`/`let`/`var` arrow functions (`=>`, including typed/async/single-param).
  - **Markdown**: ATX headings `#`..`######` while ignoring ` ``` ` / `~~~` fenced code blocks.
  - **TOML**: `[section]` tables and `[[array]]` tables while ignoring `#` comments and multiline strings.
- Added fuzzy `Ctrl+Shift+O` symbol filter and ranker (`fuzzy_score`, `filter_symbols`, `RankedSymbol`) with exact, prefix, word-boundary/camelCase, consecutive-match bonuses, and deterministic document-order tie-breaking.
- Added 5 host unit tests.

### 3. Module Wiring (`apps/jot/src/main.rs`)
- Wired `mod lsp_bridge;` and `mod outline_symbols;` into `apps/jot/src/main.rs`.

## Verification Results

- `rustc --edition=2021 --test apps/jot/src/lsp_bridge.rs`: **PASS** (4 passed, 0 failed)
- `rustc --edition=2021 --test apps/jot/src/outline_symbols.rs`: **PASS** (5 passed, 0 failed)
- `cargo check --manifest-path apps/jot/Cargo.toml --target x86_64-sex-app.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem --release`: **PASS** (0 warnings in `jot`)
