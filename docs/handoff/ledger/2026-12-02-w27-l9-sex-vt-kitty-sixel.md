# Wave 27, Lane 9 — SexVT Kitty Graphics/Keyboard Protocol & OSC 8/133 Terminal Parity

- **Date**: 2026-12-02
- **Branch**: `next-wave/w27-l9-sex-vt-kitty-sixel`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l9-kvm-scoreboard`
- **Scope**: `crates/sex-vt/src/{kitty_graphics.rs,osc_hyperlinks.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w27-l9-sex-vt-kitty-sixel.md`

## Summary of Changes

1. **Kitty Graphics & Keyboard Protocols (`crates/sex-vt/src/kitty_graphics.rs`, `#![no_std]` + `alloc`)**:
   - Implemented Kitty Graphics APC (`ESC_G<k=v,...>;<base64>ESC\`) parser (`parse_kitty_apc`, `KittyImageCmd`, `KittyFormat::{Rgb24, Rgba32, Png}`, `KittyAction`, `KittyDeleteTarget`, `ImagePlacement`) and bounded-memory placement store (`KittyGraphicsStore`).
   - Supports chunked multi-APC base64 reassembly (`m=1`/`m=0`), optional zlib inflation (`o=z`), LRU image-memory eviction under configurable byte limits, cell-grid placement & deletion (`a=d` with `d=a/A/i/I/c/C/x/X/y/Y/z/Z`), and zero-panic handling of malformed APCs.
   - Implemented Kitty Keyboard Protocol (`CSI u`) flags (`DISAMBIGUATE`, `REPORT_EVENTS`, `REPORT_ALTERNATE`, `REPORT_ALL_KEYS`, `REPORT_TEXT`), bounded `KittyKeyboardStack` (`push`/`pop`/`set_mode`/`query_reply`), and `encode_kitty_key` with legacy VT fallback.

2. **OSC 8 Hyperlinks & OSC 133 Semantic Shell Integration (`crates/sex-vt/src/osc_hyperlinks.rs`, `#![no_std]` + `alloc`)**:
   - Implemented OSC 8 open/close parser (`parse_osc8`, `Osc8Action`) and `Osc8HyperlinkStore` with safe scheme filtering (`is_safe_uri` allowing only `http://`, `https://`, `file://` and rejecting `javascript:`, `data:`, `vbscript:`, control chars), `id=` group tracking, and cell-span hit-testing (`hit_test`, `hit_test_span`, `spans_for_link`).
   - Implemented OSC 133 semantic shell integration (`parse_osc133`, `Osc133Marker::{PromptStart, CommandStart, OutputStart, CommandFinished}`, `Osc133Tracker`, `CommandBlock`, `ExitBadge::{Running, Success, Error, Unknown}`) providing `Ctrl+Up`/`Ctrl+Down` prompt navigation (`jump_previous_prompt`, `jump_next_prompt`) and exit-code gutter badges (`exit_badge_at`, `gutter_badges`).

3. **Exports (`crates/sex-vt/src/lib.rs`)**:
   - Exported `pub mod kitty_graphics;` and `pub mod osc_hyperlinks;`.

## Verification

- `cargo test --locked -p sex-vt`: **PASS** — **84 passed**, 0 failed, 0 ignored (75 existing + 9 new unit tests across `kitty_graphics::tests` and `osc_hyperlinks::tests`), 0 warnings in `sex-vt`.
- `cargo test --locked -p sex-vt --no-default-features`: **PASS** — **83 passed**, 0 failed, 0 warnings in `sex-vt`.
