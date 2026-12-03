# W26-L3 Handoff Ledger: Local HNSW Semantic Vector Index & Spotlight Recall

- **Wave / Lane**: W26-L3 (Local HNSW Semantic Vector Index & Spotlight Recall)
- **Branch**: `next-wave/w26-l3-semantic-vector-index`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Date**: 2026-12-02

## Summary of Changes

1. **`apps/files/src/vector_index.rs`** (`#![no_std]` + `alloc`):
   - `QuantizedVec`: symmetric per-vector scalar Int8 quantization (`[-127, 127]`, 4× RAM reduction vs `f32`) with unrolled `i32` integer dot-product cosine similarity and pure `no_std` Newton-Raphson `sqrt_f32`.
   - `SemanticIndex` (`DocEmbedding`, `SearchHit`, `IndexStats`, `HnswConfig`): multi-layer HNSW navigable small-world graph (`M` neighbors, `2*M` on layer 0, `ef_construction`, `ef_search` beam) with deterministic geometric layer assignment, incremental upsert, tombstone deletion (preserving routing bridges while excluding deleted docs from search), and `compact()`.
   - `hash_ngrams_embed`: deterministic zero-network local text embedder combining word unigrams, word bigrams, and boundary-padded character 3-grams/4-grams with signed feature hashing and L2 normalization (plus camelCase splitting).

2. **`apps/files/src/spotlight_recall.rs`** (`#![no_std]` + `alloc`):
   - `SpotlightRecall`: OS-wide hybrid ranker blending Int8 `SemanticIndex` cosine similarity, BM25-lite lexical scoring (`k1 = 1.2, b = 0.75`, pure `no_std` `ln_f32`), and exponential half-life recency decay (`exp_f32`).
   - `RecallSource::{File, PdfPage, CodeSymbol, Clipboard, SplicyTranscript}` with optional source filtering and relevance gating so unrelated recent docs do not pollute hits.
   - `PrivacyPolicy` & `ExclusionReason` (Collar privacy exclusions): blocks private-browsing tabs (`is_private_tab`, `private://`, `incognito://`, `about:private`, `/private-tab/`), locked-vault paths (`/vault`, `/home/.vault`, `/.vault`, `.sexvault`, `.kdbx`, `.age`), and sensitive key paths (`/.ssh/`, `id_ed25519`, `id_rsa`). `lock_vault()` immediately purges/tombstones already-indexed items under the locked prefix.

3. **`apps/files/src/main.rs`**:
   - Wired `mod spotlight_recall;` and `mod vector_index;`.

## Verification

- `rustc --edition=2021 --test -D warnings apps/files/src/vector_index.rs`: **5 passed, 0 failed** (0 warnings; includes >95% top-1 f32 parity test, 4× RAM & cosine fidelity test, HNSW tombstone/upsert/compaction test, fuzzy n-gram embedder test, edge cases).
- `rustc --edition=2021 --test -D warnings apps/files/src/spotlight_recall.rs`: **9 passed, 0 failed** (4 spotlight_recall tests + 5 vector_index tests, 0 warnings; includes hybrid lexical+semantic+recency multi-source test, Collar private-browsing & locked-vault + dynamic `lock_vault` purge test, `no_std` `ln_f32`/`exp_f32` accuracy test, upsert/remove consistency test).
- `cargo check -p files --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec`: **PASS**, 0 warnings in `files`.
