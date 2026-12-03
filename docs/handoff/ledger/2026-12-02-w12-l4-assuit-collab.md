# Wave 12 Lane 4 — Assuit CRDT Collaboration & Tracked Changes

- **Date**: 2026-12-02
- **Branch**: `next-wave/w12-l4-assuit-collab`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Scope**: `apps/assuit/`

## Summary

Added pure-Rust collaborative editing (RGA CRDT), tracked changes (`RevisionLog`), and anchored margin comment threads (`CommentStore`) to Assuit:

1. **RGA Character/Span CRDT (`apps/assuit/src/crdt_doc.rs`)**:
   - Unique Lamport `(clock, replica_id)` identifiers (`OpId`), deterministic descending-`OpId` ordering for concurrent inserts after the same predecessor, and idempotent tombstone deletes (`CrdtOp::Insert`, `CrdtOp::Delete`).
   - Out-of-order insert/delete buffering (`pending_inserts`, `pending_deletes`) with causal draining so `apply_remote_op` and state `merge` are commutative, associative, and idempotent across arbitrary op delivery permutations.
   - Author-attributed visible span grouping (`visible_spans() -> Vec<TextSpan>`), `insert_str` / `delete_range` span helpers, `export_ops()`, and `visible_offset_of(OpId)`.
2. **Tracked Changes & Anchored Comments (`apps/assuit/src/comments_track.rs`)**:
   - `RevisionLog`: records `Insert`, `Delete`, and `FormatChange` suggestions with `author`, `timestamp`, and `TextRange`; supports `accept(rev_id)`, `reject(rev_id)`, `accept_all()`, `reject_all()`, author filtering, automatic pending-range shifting on edits/resolutions, and `apply_resolution_to_string`.
   - `CommentStore`: anchored margin comment threads with automatic `TextRange` offset shifting on `adjust_for_insert` and `adjust_for_delete` (including partial/full overlap collapse), threaded replies (`add_reply`), `resolve` / `reopen` status transitions, offset lookup, and author filtering (`filter_by_author`, `threads_by_root_author`).
3. **Module Wiring (`apps/assuit/src/main.rs`)**:
   - Wired `mod comments_track;` and `mod crdt_doc;` into `apps/assuit/src/main.rs`.

## Verification

- `cargo test --locked -p assuit`: **28 passed, 0 failed** (18 existing + 10 new)
  - `crdt_doc::tests`: **6 passed, 0 failed** (including 3-replica 32-permutation + reverse-causal-order SEC convergence, out-of-order/duplicate op idempotence, state merge commutativity, span attribution, and tombstone offset lookup)
  - `comments_track::tests`: **4 passed, 0 failed** (tracked-change single `accept`/`reject`, bulk `accept_all`/`reject_all`, comment threads/replies/resolve/reopen/author filtering, and anchor shifting across insert/delete overlaps)
- Standalone `rustc --edition=2024 --test` on `crdt_doc.rs` (6/6) and `comments_track.rs` (4/4): **10 passed, 0 failed**
- SexOS target check (`x86_64-sex-std.json`, Assuit's `target_os = "hermit"` SexOS std target with `sex_std_source.py` and `-isystem crates/sex-js/native/include`): **PASS** (0 errors, 0 warnings in new modules)
