# Wave 12, Lane 6 — Vellum PDF Annotations, TOC Tree & Full-Text Search

- **Branch**: `next-wave/w12-l6-vellum-annotations`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Write Scope**: `apps/pdf/src/{annotations.rs,toc_search.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w12-l6-vellum-annotations.md`

## Summary of Changes

1. **PDF Annotation Layer (`apps/pdf/src/annotations.rs`)**:
   - Implemented `AnnotationStore`, `Annotation`, and `AnnotationKind::{Highlight, Underline, Strikeout, StickyNote, FreehandInk}` with page-indexed storage (`BTreeMap<usize, Vec<u64>>`), `Rgba` color presets, `Rect`, `QuadPoints` (4-corner quadrilateral with triangle-pair containment), `InkStroke` (polyline + stroke width), author, UNIX timestamp, and note body.
   - Added full CRUD (`add`, `get`, `update`, `update_note`, `update_color`, `remove`, `for_page`, `for_page_kind`), top-most-first `hit_test` (quad, sticky-note rect, and polyline segment-distance tests), and `hit_test_rect`.
   - Implemented append-only PDF-style incremental update serializer/deserializer (`append_incremental_update`, `append_snapshot_update`, `load_from_pdf_bytes`, `original_pdf_slice`) framed in `%VELLUM-ANNOT-INC-V1`..`%VELLUM-ANNOT-END` / `%%EOF` comment blocks with FNV-1a 64-bit checksum verification, preserving every byte of the original PDF and remaining parseable by `hayro`.
   - Added 4 host unit tests covering CRUD/page-indexing across all 5 kinds, quad/note/ink hit-testing, multi-revision incremental round-trip + original-byte preservation + checksum corruption detection, and snapshot compaction / empty-delta no-op.

2. **Hierarchical TOC Tree & Full-Text Inverted Index (`apps/pdf/src/toc_search.rs`)**:
   - Implemented `TocTree` and `TocNode` (title, optional target page & `y_offset`, `expanded` state, nested children) with `from_outline_entries` integration against `crate::outline::Entry`, `toggle`/`set_expanded`/`expand_all`/`collapse_all`/`expand_to_page`, `visible_rows`, and `breadcrumbs_for_page`.
   - Implemented `DocumentSearchIndex` using a `BTreeMap<String, Vec<Posting>>` inverted index with case-insensitive Unicode tokenization, `O(log V + K)` prefix matching (`search_prefix`), consecutive multi-word phrase matching (`search_phrase`), unified `search`, page-sorted `SearchHit` results with surrounding context snippets (`...`), and stateful wrapping cursor navigation (`next_match`, `prev_match`, `jump_to_page`, `reset_cursor`).
   - Added 5 host unit tests covering TOC hierarchy/expand-collapse/breadcrumbs, flat-outline conversion, fixture PDF outline loading (`find10.pdf`), multi-page prefix/phrase search + snippet + cursor wrapping, and page re-indexing + Unicode folding.

3. **Module Wiring (`apps/pdf/src/main.rs`)**:
   - Wired `mod annotations;` and `mod toc_search;` into `apps/pdf/src/main.rs`.

## Verification Results

- **Host unit tests**: `cargo test --locked -p pdf` — **PASS**
  - **33/33 passed**, 0 failed, 0 ignored (9 new tests: 4 in `annotations`, 5 in `toc_search`), 0 warnings in `annotations.rs` / `toc_search.rs`.
- **SexOS target check**: `__CARGO_TESTS_ONLY_SRC_ROOT="$(python3 scripts/sex_std_source.py)" RUSTFLAGS="-C relocation-model=pic -C link-arg=-pie" cargo check --locked -p pdf -Z build-std=std,panic_abort -Z build-std-features=compiler-builtins-mem --target x86_64-sex-std.json` — **PASS** (0 errors, 0 warnings in new modules).
