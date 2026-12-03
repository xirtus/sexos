# W22-L3 Handoff Ledger: Formal SexFiles AEAD, LZ4, B+Tree & SnapshotDiff Proofs

- **Date:** 2026-12-02
- **Lane:** W22-L3 (`next-wave/w22-l3-formal-sexfiles-crypto`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`

## Summary of Changes

1. **`tests/formal_sexfiles_aead_btree.rs`:**
   - Standalone host-runnable formal property and shadow-model equivalence proof suite importing `servers/sexfiles/src/{compress.rs,crypto_extent.rs,extent_btree.rs,snapshot_diff.rs,quota_guard.rs}` directly via `#[path = ...]`.
   - **ChaCha20-Poly1305 AEAD Soundness Proofs (4 tests):**
     - 200 randomized plaintext lengths (`0..=4096`, including all block/tag boundary lengths) verifying bit-exact `encrypt_extent`/`decrypt_extent` and `seal_extent_in_place`/`open_extent_in_place` round-trips and `CiphertextTooShort` handling.
     - Nonce uniqueness and determinism across 2,500 distinct `(inode_id, extent_idx, generation)` tuples (structured boundary grid + random triples).
     - Exhaustive single-bit-flip AAD and context binding rejection across every bit of `inode_id` (64b), `extent_idx` (32b), `flags` (32b), `generation` (64b), raw 16-byte AAD (128b), and 256-bit key.
     - Exhaustive single-bit-flip rejection (>5,000 bit flips across lengths `0..=257`) on ciphertext and tag bytes with verified full-buffer zeroization on failed `open_extent_in_place`.
   - **LZ4-Lite Compression Invariant Proofs (2 tests):**
     - 200 randomized inputs across all-zeros, repetitive/structured patterns, mixed runs, and high-entropy PRNG data proving bit-exact round-trip, `FLAG_RAW` bypass with zero payload expansion on incompressible data, and strict `max_out_len` enforcement.
     - Zero panics across 1,000 corrupted streams (pure random bytes, forced-header random payloads, and mutated/truncated/extended valid streams).
   - **ExtentBTree Shadow-Model Equivalence Proof (1 test):**
     - 2,000 randomized `insert`, `lookup`, `lookup_range`, `punch_hole`, `truncate`, and `split_extent` operations verified step-by-step against flat reference `BTreeMap<u64, u64>` (plus flag map), calling `verify_invariants()` after every mutation and verifying multi-level splits and full-sweep equivalence.
   - **SnapshotDiff Convergence Proof (1 test):**
     - 50 chained randomized snapshot transitions (4–16 mutations each: create, delete, rename, write extent, punch hole, set metadata, inode kind replacement) proving `apply_send_stream(base, decode(encode(diff(base, target)))) == target` bit-for-bit and by `tree_sha256()`, plus per-round stream tamper rejection.
   - **QuotaGuard Conservation & Ceiling Proof (1 test):**
     - 500 randomized `reserve`, `commit`, `rollback`, and `release` operations across 4 principals under a global pool cap verifying exact conservation (`sum(committed) == global_committed`, `sum(reserved) == global_reserved`) and hard byte/inode ceiling invariants after every step.

## Verification

- `rustc --edition=2021 --test tests/formal_sexfiles_aead_btree.rs -o /tmp/t_formal_sf && /tmp/t_formal_sf`: **PASS** (`43 passed; 0 failed; 0 warnings` — 9 new formal proof tests + 34 embedded `sexfiles` module unit tests).
- `rustc --edition=2021 --test -D warnings tests/formal_sexfiles_aead_btree.rs -o /tmp/t_formal_sf && /tmp/t_formal_sf`: **PASS** (`43 passed; 0 failed; 0 warnings`).
