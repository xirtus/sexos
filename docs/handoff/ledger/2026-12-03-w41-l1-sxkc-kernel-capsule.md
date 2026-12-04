# Wave 41 Lane 1 Handoff Ledger — Zero-Reboot Live Microkernel State Capsule (`SXKC` v1)

- **Lane:** W41-L1 (`sxkc-kernel-capsule`)
- **Branch:** `next-wave/w41-l1-sxkc-kernel-capsule`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Date:** 2026-12-03

## Summary of Changes

1. **Created `crates/sex-hotswap/src/sxkc_kernel_capsule.rs`**
   - Pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external dependencies, integer-only (`+soft-float` safe).
   - Implements SexOS's **`SXKC` v1 Binary Capsule** (`SXKC_MAGIC = *b"SXKC"`, `SXKC_VERSION_V1 = 1`) for `< 50 ms` in-RAM microkernel `hotswap` with zero PCIe/GPU reset, zero closed user windows, and no `Reboot`:
     - **`KernelArch`**: `X86_64` (`CR3` + PKU/PCID + TSC) and `Aarch64` (`TTBR0_EL1` + ASID + `CNTPCT_EL0`).
     - **`SxkcHeader`**: fixed 100-byte little-endian wire header preserving `arch`, non-zero `abi_version`, strictly monotonic anti-rollback kernel build epochs (`new_kernel_epoch > old_kernel_epoch`), monotonic clock anchor (`monotonic_ns`, `tsc_or_cntpct`, non-zero `freq_hz`), and canonical `capability_table_sha256`.
     - **`PreservedPd`**: unique non-zero `pd_id`, non-zero 4 KiB-aligned `root_pt_pa` (`CR3`/`TTBR0_EL1`), `pku_or_asid`, and validated `parent_pd`.
     - **`PreservedTask`**: unique non-zero `task_id`, non-orphan `pd_id` (verified against live PD table), `ip`, `sp`, `priority`, and non-zero `cpu_affinity_mask`.
     - **`PreservedCapEntry` & `compute_capability_table_sha256`**: complete capability table (`cap_id`, `owner_pd`, `target_pd`, non-zero `rights_mask`) with order-independent canonical FIPS 180-4 SHA-256 digest (`SXKC-CAP-TABLE-V1\0` domain separator) verified in constant time (`ct_eq_32`) to prove zero capability inflation across kernel `hotswap`.
     - **`ReservedPhysRange` & `PhysRangeKind`**: `UserPd`, `DmaBuffer`, `Framebuffer`, and `SxkcCapsule` physical RAM ranges verified non-zero, 4 KiB-aligned, `u64`-overflow-free, and pairwise non-overlapping (`O(N log N)` sweep).
     - **`encode_kernel_capsule` / `decode_kernel_capsule` / `decode_kernel_capsule_verified`**: deterministic little-endian codec with pre-allocation count caps (`MAX_PDS`, `MAX_TASKS`, `MAX_CAPS`, `MAX_PHYS_RANGES`, `MAX_CAPSULE_BYTES = 16 MiB`), exact wire length enforcement (rejecting truncated or trailing bytes), and constant-time FIPS 180-4 SHA-256 integrity seal verified over the entire capsule prior to body allocation.
   - Includes **14 unit tests** covering full `X86_64` & `Aarch64` round-trips, unaligned/null page-table root rejection, overlapping/unaligned/zero/overflowing physical RAM reservation rejection, anti-rollback kernel epoch refusal, capability-inflation digest mismatch refusal & canonical ordering, orphan task and orphan capability rejection, single-bit SHA-256 tamper rejection (header, body, and trailer), bad magic/version/trailing-byte rejection, duplicate ID & invalid clock anchor rejection, verified handoff enforcement, and NIST FIPS 180-4 SHA-256 test vectors.

2. **Integration Note**
   - Per lane guardrails, `crates/sex-hotswap/src/lib.rs` and `kernel/src/` were left untouched; wire `pub mod sxkc_kernel_capsule;` into `crates/sex-hotswap/src/lib.rs` at integration.

## Verification Results

- `rustc --edition=2021 --test -D warnings crates/sex-hotswap/src/sxkc_kernel_capsule.rs -o /tmp/w41_l1_test && /tmp/w41_l1_test`:
  - **0 warnings**, **14 passed, 0 failed, 0 ignored**.
- `#![no_std]` + `#![forbid(unsafe_code)]` submodule library compile with `-D warnings`:
  - **Exit 0**, **0 warnings** (`NO_STD_SUBMODULE_OK`).
