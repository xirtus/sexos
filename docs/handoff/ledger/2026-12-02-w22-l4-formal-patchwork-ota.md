# W22-L4 Handoff Ledger: Formal Patchwork Delta Hotswap & Trust-Store Proofs

- **Date:** 2026-12-02
- **Lane:** W22-L4 (`next-wave/w22-l4-formal-patchwork-ota`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Target Modules:** `apps/store/src/{delta_patch.rs,sig_verify.rs,graft_resolver.rs}`

## Summary of Changes

1. **`tests/formal_patchwork_delta_trust.rs`** (standalone host-runnable proof suite via `rustc --edition=2021 --test`, 12 formal proof tests + 22 module unit tests = **34 tests total**):
   - **DeltaPatch Cryptographic Integrity Proofs (4 tests):**
     - `proof_delta_100_randomized_pairs_bit_exact_roundtrip`: 100 deterministic randomized `(source, target)` binary pairs spanning empty, identical, tiny (`< MIN_COPY_LEN`), disjoint, insertions, deletions, in-place `Add` edits, and block rearrangements; verifies bit-exact `apply_delta`, wire `DeltaPatch::encode`/`decode` round-trip, and `apply_delta_bytes` SHA-256 pre/post-image integrity.
     - `proof_delta_any_single_bit_flip_in_source_is_rejected`: exhaustively flips every bit (`192 * 8 = 1,536` single-bit flips) in `source`, proving `apply_delta` and `apply_delta_bytes` reject every flip with `DeltaError::SourceHashMismatch`.
     - `proof_delta_any_single_bit_flip_in_encoded_patch_is_rejected`: constructs a patch exercising `Copy`, `Add`, and `Insert` ops and exhaustively flips every bit across the entire encoded `SXDP` header and op stream, proving zero silent acceptance.
     - `proof_delta_max_output_bytes_enforcement`: proves exact-bound acceptance, off-by-one and zero-bound rejection, `u64::MAX` header rejection prior to allocation, and op-stream overflow rejection across `Copy`, `Add`, and `Insert`.
   - **TrustStore M-of-N & Anti-Rollback Impossibility Proofs (5 tests):**
     - `proof_trust_store_fewer_than_m_signatures_always_fail_exhaustive`: exhaustively verifies all `2^N` key subsets across `(M, N)` in `{(1,3), (2,3), (2,4), (3,5), (4,5)}`, proving `< M` signatures always return `VerifyError::InsufficientApprovals` without advancing epoch watermarks, while `>= M` succeed, and `threshold == 0` is rejected.
     - `proof_trust_store_duplicate_signer_never_counts_twice`: across `M = 2..=4`, proves repeated signatures from the same key (alone, mixed with `M - 1` distinct keys, or appended to `M` distinct keys) always fail with `VerifyError::DuplicateSigner`.
     - `proof_trust_store_revoked_and_expired_keys_never_contribute`: proves manually revoked, manually expired, epoch-expired (boundary `E - 1` vs `E`/`E + 1`), and rotated-out keys never contribute to threshold `M`, plus single-bit signature/digest tampering rejection.
     - `proof_trust_store_anti_rollback_impossibility`: exhaustively proves every `security_epoch < min_security_epoch` and every `security_epoch < installed_epoch` across monotonic advances (`25 -> 40 -> 75`) fails with `VerifyError::EpochRollback` even under full `N`-of-`N` active signatures.
     - `proof_trust_store_atomic_hotswap_staging_rollback_restores_prior_epoch`: proves `rollback_staged_hotswap` cleanly restores both `None` (initial install) and `Some(prior_epoch)` (upgrade) while preserving multi-package isolation and anti-rollback enforcement at the restored floor.
   - **GraftResolver Determinism, Cycle & Conflict Proofs (3 tests):**
     - `proof_graft_resolver_permutation_independent_diamond_determinism`: exhaustively verifies all `5! = 120` catalog insertion permutations × forward/reverse dependency orders (240 runs) on a backtracking diamond dependency graph yield bit-for-bit identical `GraftPlan`s, valid topological ordering, and exact mid-transaction `RollbackStep` reversal.
     - `proof_graft_resolver_multi_root_permutation_invariance`: verifies all `3! = 6` multi-root request permutations resolve identical SemVer assignments and valid topological orderings.
     - `proof_graft_resolver_cycle_and_conflict_rejection`: proves self-cycles, 3-node cycles across all `4! = 24` catalog permutations, unresolvable diamond version conflicts, grafted-dependent lock conflicts, and missing transitive dependencies are cleanly rejected.

## Verification

- `rustc --edition=2021 --test tests/formal_patchwork_delta_trust.rs -o /tmp/t_formal_ota && /tmp/t_formal_ota`: **PASS** (`34 passed; 0 failed; 0 warnings` in `0.07s`).
