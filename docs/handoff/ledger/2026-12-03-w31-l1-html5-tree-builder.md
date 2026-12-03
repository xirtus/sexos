# Wave 31 Lane 1 — WHATWG HTML5 Tree Builder & Speculative Preload Scanner

- **Date:** 2026-12-03
- **Lane:** W31-L1
- **Branch:** `next-wave/w31-l1-html5-tree-builder`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`

## Summary

Implemented a standalone `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency WHATWG HTML5 Spec Tree Builder and Speculative Preload Scanner in `crates/sex-html/src/html5_tree_builder.rs` (2,957 lines), leaving `crates/sex-html/src/lib.rs` untouched for conflict-free integration.

## Components Delivered

1. **HTML5 Tokenizer (`Html5Tokenizer`, `Html5Token`, `TokenizerState`, `decode_entities`)**
   - Start/end tags, self-closing tags, double/single/unquoted/boolean attributes (with spec first-attribute-wins deduplication).
   - Named character references (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&nbsp;`, `&copy;`, `&mdash;`, `&ndash;`, `&hellip;`, etc.) and decimal/hex numeric references (`&#...;`, `&#x...;`) with `\u{FFFD}` replacement for `0`/surrogates/out-of-range code points.
   - Comments (`<!-- ... -->` and bogus comments), `<!DOCTYPE ...>` with quirks detection, RawText (`<script>`, `<style>`), and RCDATA (`<title>`, `<textarea>`).
2. **WHATWG Tree Builder (`Html5TreeBuilder`, `Html5Doc`, `Html5Node`, `Namespace`, `InsertionMode`)**
   - 12 insertion modes: `Initial`, `BeforeHtml`, `BeforeHead`, `InHead`, `AfterHead`, `InBody`, `InTable`, `InTableBody`, `InRow`, `InCell`, `InTemplate`, `AfterBody`.
   - **Adoption Agency Algorithm** for misnested inline formatting elements (both inline reconstruction like `<b><i>hello</b> world</i>` -> `<b><i>hello</i></b><i> world</i>` and furthest-block reparenting like `<b><p>one</b>two</p>`).
   - **Foster Parenting** for stray non-table content inside `<table>` (`<table><div>hi</div><tr><td>x</td></tr></table>` moves `<div>` before `<table>`).
   - **`<template>` inert document fragments**: template children attach to a detached `DocumentFragment` referenced by `template_contents`, isolated from live document queries.
   - **Foreign Content (`<svg>`, `<math>`)**: namespace tracking (`Namespace::Svg`, `Namespace::MathMl`), SVG camelCase tag/attribute fixups (`viewBox`, `preserveAspectRatio`, `linearGradient`, `gradientUnits`, etc.), MathML `definitionURL` fixup, HTML integration points, and foreign breakout tags.
   - **Nesting Depth Guard**: `MAX_DOM_DEPTH = 256` (configurable via `Html5TreeBuilder::with_max_depth`).
3. **Speculative Preload Scanner (`PreloadScanner`, `PreloadScanResult`, `PreloadResource`, `PreloadKind`, `ScriptLoadKind`)**
   - Single-pass raw HTML scan discovering `<script src=... async/defer/type="module">`, `<link rel="stylesheet|preload|modulepreload" href=... as=...>`, `<img src=... loading="eager|lazy">`, and `<base href=...>` (first `<base href>` wins).
   - Respects `loading="lazy"` (skips lazy images) and skips inert `<template>` subtrees.

## Verification

1. Standalone test suite (`-D warnings`):
```bash
rustc --edition=2021 --test -D warnings crates/sex-html/src/html5_tree_builder.rs -o /tmp/w31_l1_test && /tmp/w31_l1_test
```
- **Warnings:** 0
- **Tests:** 13 passed, 0 failed, 0 ignored (0.00s)

2. `#![no_std]` + `#![forbid(unsafe_code)]` submodule compilation (`-D warnings`):
- **Exit code:** 0, **Warnings:** 0

## Files Touched

- `crates/sex-html/src/html5_tree_builder.rs` (created, 2,957 lines)
- `docs/handoff/ledger/2026-12-03-w31-l1-html5-tree-builder.md` (created)
