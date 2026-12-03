# Wave 12, Lane 7 — Loom Batch Rename & Smart Tag Index Handoff Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w12-l7-loom-batch-ops`
- **Worktree**: `.worktrees/next-wave/l7-browser-creative`
- **Scope**: `apps/files/src/batch_rename.rs`, `apps/files/src/tag_index.rs`, `apps/files/src/main.rs`, `docs/handoff/ledger/2026-12-02-w12-l7-loom-batch-ops.md`

## Summary of Changes

### 1. Template & Pattern Batch Renamer (`apps/files/src/batch_rename.rs`)
- Implemented pure `no_std` + `alloc` batch rename engine:
  - Composable `RenameRule` pipeline: `FindReplace`, `PrefixSuffix`, `NumberSequence` (`{n}`/`{num}`/`{seq}`, `{name}`/`{stem}`, `{ext}`, `{full}`, zero-padded counter with automatic extension preservation), `CaseTransform` (`Lower`, `Upper`, `Title`, `Snake`, `Kebab` targeting `Stem`, `Extension`, or `FullName`), and `RegexLite` (zero-dependency `no_std` regex matcher with `.`, `*`, `+`, `?`, `^`, `$`, `[...]`, `[^...]`, `\d`/`\w`/`\s`, capturing groups `(...)`, and `$0`..`$9` backreferences).
  - Live dry-run preview (`RenamePlan::preview`, `format_preview`) with collision & filename validation (`DuplicateTarget`, `OverwritesExisting`, `InvalidName`).
  - Cycle-safe two-phase execution scheduler (`RenamePlan::schedule` -> `RenameSchedule` with `phase1_temp` and `phase2_final`): non-cyclic chains execute topologically with 0 temporary names; swap cycles (`a <-> b`, `c -> d -> e -> c`) stage one cycle member per disjoint cycle to a collision-free temporary name in Phase 1 and finalize in Phase 2.
  - Atomic execution and undo journal (`RenameUndoLog::execute_with`, `undo_with`, `rollback_ops`) with automatic rollback on mid-batch failure.
- Added 9 host unit tests covering template/sequence renaming, multi-rule pipelines, `RegexLite` captures & error handling, collision detection, invalid filenames, non-cyclic chains, 2-cycle/3-cycle resolution + undo reversal, and mid-batch atomic rollback.

### 2. Multi-Tag Index & Smart-Folder Query Engine (`apps/files/src/tag_index.rs`)
- Implemented pure `no_std` + `alloc` `TagIndex`:
  - Color-coded tags (`TagColor::{None, Red, Orange, Yellow, Green, Blue, Purple, Pink, Gray, Custom(r,g,b)}`, `TagDef`) with RGB conversion and case-insensitive canonical lookup.
  - Synchronized bidirectional `tag -> files` (`tag_to_files`) and `file -> tags` (`file_to_tags`) inverted maps across `tag_file`, `untag_file`, `rename_file`, `remove_file`, and `delete_tag`.
  - Boolean smart-folder query engine (`TagQuery::{HasTag, NotTag, And, Or, ExtIs, SizeBetween, ModifiedAfter}`, `SmartFolder`, `evaluate`, `query_records`).
  - Compact binary serialization (`to_bytes` / `from_bytes`, `LTAG` v1 header, LEB128 varints, and integer tag IDs to avoid repeating tag strings) with corruption/bounds validation.
- Added 4 host unit tests covering color-coded tags & bidirectional map consistency, all boolean smart-folder query operators, empty `And`/`Or` & untag/remove invariants, and serialization roundtrip + corruption rejection.

### 3. Wiring (`apps/files/src/main.rs`)
- Registered `mod batch_rename;` and `mod tag_index;` in `apps/files/src/main.rs`.

## Verification Results

- `rustc --edition 2021 --test apps/files/src/batch_rename.rs`: **PASS** (9 passed, 0 failed)
- `rustc --edition 2021 --test apps/files/src/tag_index.rs`: **PASS** (4 passed, 0 failed)
- `cargo check -p files --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec`: **PASS** (0 errors, 0 warnings in `files`)
