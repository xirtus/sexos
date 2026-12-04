# Wave 41 Lane 5 (W41-L5) Handoff Ledger — IOMMU DMAR & PCIe Device Lease Preservation across Live Kernel Hotswap

- **Date:** 2026-12-03
- **Wave / Lane:** Wave 41 / Lane 5 (`W41-L5`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Branch:** `next-wave/w41-l5-iommu-dma-preservation`
- **Base Commit:** `aa0a26192` (`chore(wave-40): integrate Wave 40 zero-drop SXSX hotswap across 7 servers (400 lanes, 87 CI fuzz bins)`)

## Deliverables

1. **`crates/sex-hotswap/src/iommu_dma_preserve.rs`** — **IOMMU DMAR & PCIe Device Lease Preservation across Live Kernel Hotswap**:
   - Pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external crate dependencies, pure integer math (`+soft-float` safe).
   - Public types & API: `DmaPreservationTable`, `PcieBdf`, `IommuDomainEntry`, `MsiXVectorEntry`, `PreservedDeviceLease`, `IommuBackend` (`IntelVtd`, `AmdVi`, `ArmSmmuV3`), `DmaPermissions` (`ReadOnly`, `WriteOnly`, `ReadWrite`, `SharedReadOnly`), `DmaMapping`, `ReservedPhysRange`, `ReservedRangeKind`, `DmaPreserveError`, `Sha256`, `sha256`, `validate_dma_table`, `encode_dma_table`, and `decode_dma_table`.
   - **Multi-Architecture IOMMU Root & Device Lease Preservation:** Preserves active Intel VT-d / AMD-Vi / ARM SMMUv3 domain root tables (`domain_id`, 4 KiB-aligned `iova_root_pa`, `owner_pd`, page-table depth, address width, and pinned `DmaMapping` IOVA->PA ranges) alongside PCIe device leases (`PcieBdf`, BAR bases, BME/MSI-X enable state, and full `MsiXVectorEntry` routing tables) across an in-RAM `SXKC` live kernel hotswap.
   - **Zero Cross-PD DMA Overlap & Kernel/SXKC Memory Protection:**
     - Enforces strict cross-PD physical DMA isolation: rejects any two distinct `owner_pd`s mapping overlapping physical DMA pages unless **both** mappings are explicitly marked `DmaPermissions::SharedReadOnly`.
     - Rejects any DMA mapping or IOMMU root page overlapping kernel-reserved (`KernelImage`, `KernelHeap`, `BootTrampoline`, `AcpiFirmware`) or `SXKC` capsule (`SxkcCapsule`) physical memory ranges.
     - Rejects zero or non-4 KiB-aligned `iova_root_pa`, unaligned or unpinned DMA mappings, overlapping IOVA ranges within a domain, invalid/duplicate BDFs or MSI-X vectors, and cross-PD device-lease ownership mismatches.
   - **Deterministic Binary Codec + FIPS 180-4 SHA-256:** Canonical little-endian `SXDM` v1 wire framing with trailing 32-byte FIPS 180-4 SHA-256 digest verified in constant time, followed by full invariant validation on decode.
   - **12 Unit Tests** covering NVMe + GPU + NIC multi-device lease preservation, MSI-X vector preservation & validation, cross-PD overlapping writable/private DMA refusal, explicit cross-PD `SharedReadOnly` allowance, DMA-into-kernel and DMA-into-SXKC-capsule memory refusal, unaligned/zero `iova_root_pa` refusal, unpinned/unaligned/overlapping IOVA refusal, SHA-256 tamper refusal, forged re-signed table invariant refusal, AMD-Vi / ARM SMMUv3 backends & framing errors, and NIST FIPS 180-4 SHA-256 test vectors.

2. **`docs/handoff/ledger/2026-12-03-w41-l5-iommu-dma-preservation.md`** (this ledger).

## Verification

Commands run in `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`:

```sh
rustc --edition=2021 --test -D warnings crates/sex-hotswap/src/iommu_dma_preserve.rs -o /tmp/w41_l5_test && /tmp/w41_l5_test
```

And `#![no_std]` + `#![forbid(unsafe_code)]` submodule compilation check via `rustc --crate-type=lib --edition=2021 -D warnings` with an external `/tmp` wrapper mounting `iommu_dma_preserve.rs`.

Results:
- **`iommu_dma_preserve.rs` (`--test -D warnings`):** `PASS` — 0 warnings, `12 passed; 0 failed; 0 ignored`.
- **`#![no_std]` submodule compile (`-D warnings`):** `PASS` — 0 warnings (`NO_STD_SUBMODULE_OK`).
- **Scope Check:** Only the 2 allowed files created inside `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext` on branch `next-wave/w41-l5-iommu-dma-preservation`; `crates/sex-hotswap/src/lib.rs` and `kernel/src/` untouched; zero remote pushes.
