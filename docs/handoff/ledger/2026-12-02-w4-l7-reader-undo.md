# Wave 4, Lane 7 — Safari-Grade Reader Mode, Resumable Downloads & Polyamour 3D Undo

- **Branch**: `next-wave/w4-l7-reader-undo`
- **Worktree**: `.worktrees/next-wave/l7-browser-creative`
- **Scope**: `crates/sex-web/`, `apps/polyamour/`, `docs/handoff/ledger/2026-12-02-w4-l7-reader-undo.md`

## Summary of Changes

### 1. Safari-Grade Reader Mode Extractor (`crates/sex-web/src/reader_mode.rs`, re-exported from `crates/sex-web/src/lib.rs`)
- Added `#![no_std]` + `alloc` `extract_reader_article(html: &str) -> Option<ReaderArticle>` and `extract_reader_article_from_dom(dom: &Dom) -> Option<ReaderArticle>` built on `sex_html::parse::parse`.
- Strips boilerplate tags (`<nav>`, `<header>`, `<footer>`, `<aside>`, `<script>`, `<style>`, `<noscript>`, `<form>`, `<button>`, `<iframe>`, `<svg>`, `<template>`, etc.), ARIA landmark chrome, hidden elements (`hidden`, `aria-hidden="true"`, inline `display:none`/`visibility:hidden`), and ad/sidebar/promo class/id hints using token-boundary matching so legitimate classes like `article-lead` or `reading-thread` are preserved.
- Scores candidate containers by text density, paragraph count, comma/length cues, semantic weight (`<article>`, `<main>`, positive class/id tokens), and link-density penalties; rejects nav-only/link-farm/empty pages.
- Outputs structured `ReaderBlock`s (`Title`, `Heading { level, text }`, `Paragraph`, `Quote`, `Code`, `ListItem`), optional `byline`, `word_count`, and estimated `reading_time_min` (~225 wpm).
- Added 4 host unit tests covering full-page extraction and boilerplate stripping, token-boundary ad matching, link-farm/empty rejection, and multi-container density selection.

### 2. Resumable Download Manager (`crates/sex-web/src/downloads.rs`, re-exported from `crates/sex-web/src/lib.rs`)
- Added `#![no_std]` + `alloc` `DownloadManager`, `DownloadItem`, `DownloadId`, `DownloadState` (`Active | Paused | Completed | Failed`), `DownloadError`, `ExpectedDigest` (`Fnv1a64 | Sha256`), `DigestStatus`, `Fnv1a64Hasher`, and pure-Rust FIPS 180-4 `Sha256Hasher`.
- Supports HTTP `Range: bytes=N-` resume header generation (`resume_offset`, `resume_header`, `resume`), `206 Partial Content` vs `200 OK` fallback reset (`apply_server_response`), integer EWMA transfer speed (`speed_bps`, alpha = 1/4) and `eta_seconds`, plus `finish` and `finish_with_verifier` digest verification hooks.
- Added strict `sanitize_filename` preventing POSIX/Windows path traversal (`..`, `/`, `\`), control characters, reserved characters, hidden dotfiles, OS-reserved device names (`CON`, `NUL`, `COM1..9`, `LPT1..9`), and overlong names while preserving extensions.
- Added 4 host unit tests covering filename sanitization, pause/resume with `Range: bytes=N-` (`206` and `200` fallback), EWMA speed & ETA math, and NIST SHA-256 `"abc"` vector / FNV-1a / custom verifier hooks.

### 3. Polyamour Scene Command Undo/Redo & Incremental Checkpoint (`apps/polyamour/src/history_checkpoint.rs`, wired in `apps/polyamour/src/lib.rs`)
- Added bounded `SceneHistory` with reversible 3D `SceneCommand`s (`TransformObject`, `SetObjectName`, `SetVisibility`, `AddObject`, `RemoveObject`, `SetMaterialColor`, `Batch`) and `ObjectTransform` conversions to/from `sex_3d::scene::Transform`.
- Implements interactive transform drag coalescing (`push_transform_drag` / `merge_key`, never crossing save-points), nested grouped undo transactions (`begin_transaction`, `commit_transaction`, `rollback_transaction`), redo-stack truncation on new edits, and exact dirty-flag save-point tracking (`is_dirty`, `mark_saved`) across undo/redo, truncation, and bounded capacity eviction.
- Added compact binary checkpoint serialization and verification (`serialize_checkpoint`, `deserialize_and_verify_checkpoint`, `CheckpointRecord::Full` and `CheckpointRecord::Delta`) guarded by `PLCP` magic, version header, exact length framing, and trailing 64-bit FNV-1a checksum.
- Added `recover_from_journal` to replay contiguous incremental deltas onto the latest valid full base checkpoint while cleanly surviving torn/corrupted tail frames written during a crash.
- Added 4 host unit tests covering drag coalescing, nested grouped transactions + rollback, bounded eviction + redo truncation + dirty save-point tracking, and full/incremental checkpoint verification + torn-tail crash recovery.

## Verification

| Command | Result |
| --- | --- |
| `cargo test --locked -p sex-web` | PASS (43 lib tests + 29 integration tests across 8 binaries passed, 0 failed; +8 new tests: 4 `reader_mode`, 4 `downloads`) |
| `cargo test --locked --release -p polyamour --lib` | PASS (188 passed, 0 failed, 1 pre-existing ignored; +4 new `history_checkpoint` tests) |
