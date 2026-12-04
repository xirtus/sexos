# Wave 39 Lane 2 Handoff Ledger — AArch64 Hardware & Supply-Chain Formal Invariant Proof Suite

- **Lane:** W39-L2 (`aarch64-supply-chain` — 12th Formal Proof Suite)
- **Branch:** `next-wave/w39-l2-formal-aarch64-pkg`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Date:** 2026-12-03

## Summary of Changes

1. **Created `tests/formal_aarch64_and_supply_chain.rs`**
   - Loads 5 real Wave 37–38 production Rust modules directly via `#[path = "../..."]`:
     - `crates/sex-arch-aarch64/src/paging_mmu.rs`
     - `crates/sex-arch-aarch64/src/virtio_mmio.rs`
     - `crates/sex-arch-aarch64/src/dtb_boot.rs`
     - `crates/sex-pkg/src/registry_mirror.rs`
     - `servers/patchwork/src/ota_delta_server.rs`
   - Implements **15 formal security & safety invariant `#[test]` proofs** (3 per module):
     - **`paging_mmu`:**
       - `proof_paging_mmu_strict_wx_impossibility_1000_randomized_mappings` — 1,000 randomized 4 KiB & 2 MiB mappings enforcing `MapError::WxViolation` + exhaustive 16-state raw descriptor audit.
       - `proof_paging_mmu_automatic_pxn_on_all_user_pages` — exhaustive user-flag matrix proving automatic `PXN=1`, `TTBR1_EL1` user-mapping refusal, and forged `PXN=0` rejection.
       - `proof_paging_mmu_non_canonical_va_rejection` — boundary & 256 randomized non-canonical 48-bit VA hole rejections plus canonical `TTBR0`/`TTBR1` extreme verification.
     - **`virtio_mmio`:**
       - `proof_virtio_mmio_descriptor_chain_cycle_refusal_arbitrary_lengths` — arbitrary cycle lengths (1..128) & lasso topologies across queue sizes `8, 16, 64, 256`, verifying refusal across `validate_chain`, `complete_chain`, and `pop_used` without free-list corruption.
       - `proof_virtio_mmio_out_of_bounds_descriptor_index_rejection` — OOB heads, mid-chain `next` pointers, raw `VirtqUsedElem.id` overflow, and unknown completion head rejection across queue sizes `8..1024`.
       - `proof_virtio_mmio_spec_3_1_1_state_machine_order_enforcement` — exhaustive out-of-order transition refusal across all 6 §3.1.1 states (`Reset`, `Acknowledge`, `Driver`, `FeaturesOk`, `DriverOk`, `Failed`), `VIRTIO_F_VERSION_1` enforcement, and `reset()` recovery.
     - **`dtb_boot`:**
       - `proof_dtb_boot_zero_panic_truncated_and_corrupt_headers` — exhaustive prefix truncation `0..len`, 512 randomized/fuzzed blobs, and single-word header poisoning with zero panics.
       - `proof_dtb_boot_oversized_and_overlapping_section_rejection` — oversized/undersized `totalsize`, `u32` arithmetic overflows, unaligned offsets, and pairwise section overlap refusal.
       - `proof_dtb_boot_depth_limit_and_structural_abuse_refusal` — exact `MAX_FDT_DEPTH` (32) boundary enforcement plus structural token abuse (`PropertyOutsideNode`, `UnexpectedEndNode`, `MultipleRootNodes`, `UnclosedNodesAtEnd`, `UnknownToken`).
     - **`registry_mirror`:**
       - `proof_registry_mirror_single_bit_corruption_quarantine_and_failover` — 64 single-bit corruptions triggering immediate `MirrorStatus::Quarantined`, automatic failover, subsequent skip of quarantined mirrors, and `AllMirrorsQuarantined` exhaustion.
       - `proof_registry_mirror_semver_dependency_cycle_refusal` — self-loops, 2/3/5-node cycles, prefix-to-cycle graphs, and unsatisfiable `DiamondConflict` refusal.
       - `proof_registry_mirror_airgap_bundle_sha256_tamper_rejection` — exhaustive single-bit flip across every byte offset of serialized `AirGapBundle`, re-signed outer trailer inner-blob detection (`BlobDigestMismatch`), lockfile metadata tamper detection, and truncation refusal.
     - **`ota_delta_server`:**
       - `proof_ota_delta_server_strict_monotonic_anti_rollback_epoch_refusal` — strict monotonic epoch refusal across 2-of-3 M-of-N keys and alternating `SlotA <-> SlotB` swaps.
       - `proof_ota_delta_server_tampered_manifest_and_chunk_leaves_slot_b_unbootable` — exhaustive signature-byte bit flips, post-signing field tampering, tampered `PatchDeltaBytes`, mismatched target hash, OOB `CopyFromSlotA`, and corrupted `SlotA` refusal leaving `SlotB == Unbootable`.
       - `proof_ota_delta_server_three_failure_automatic_rollback_to_slot_a` — 3-failure automatic rollback from `SlotB` to `SlotA` without latching unverified epoch, plus 2-failure recovery & promotion proof.

2. **Registered `aarch64-supply-chain` as the 12th Formal Proof Suite**
   - Updated `scripts/run_formal_proofs.py` (`FORMAL_SUITES`, docstrings, CLI help: 12 suites total — 9 `rustc`, 3 `cargo`).
   - Updated `scripts/tests/test_run_formal_proofs.py` to validate all 12 suites, `aarch64-supply-chain` metadata, `--list`, Markdown, and JSON outputs.

## Verification Results

- `rustc --edition=2021 --test -D warnings tests/formal_aarch64_and_supply_chain.rs -o /tmp/w39_l2_formal && /tmp/w39_l2_formal`:
  - **0 warnings**, **77 passed, 0 failed** (15 new formal `proof_*` invariant tests + 62 embedded production module tests).
- `python3 -m unittest scripts/tests/test_run_formal_proofs.py`:
  - **18 tests OK**.
- `python3 scripts/run_formal_proofs.py --suite aarch64-supply-chain`:
  - **1/1 suites PASS | 77 passed, 0 failed, 0 ignored**.
