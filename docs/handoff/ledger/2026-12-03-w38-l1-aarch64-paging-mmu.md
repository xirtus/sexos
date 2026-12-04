# Wave 38 Lane 1 — ARMv8-A 4-Level 4 KiB Granule MMU & Translation Table Engine

- **Date:** 2026-12-03
- **Lane:** `W38-L1`
- **Branch:** `next-wave/w38-l1-aarch64-paging-mmu`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Kernel Budget:** `Kernel=GREEN` (`kernel/src/` untouched; zero `Cargo.toml` or `lib.rs` edits)

## Summary

Implemented the pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency ARMv8-A 4-Level 4 KiB granule Stage-1 MMU and translation table engine in `crates/sex-arch-aarch64/src/paging_mmu.rs`.

## Architecture & Implemented Components

1. **Stage-1 Descriptors & Flags (`PageTableEntry`, `MemoryAttrIdx`, `AccessPerms`, `Shareability`, `MapFlags`):**
   - Exact ARMv8-A Stage-1 descriptor bit encodings:
     - `VALID` (bit 0), `TABLE`/`PAGE` (bit 1), `AttrIndx[4:2]` (`DeviceNGnRnE = 0`, `NormalWriteBack = 1`, `NormalNonCacheable = 2`), `AP[2:1]` (`KernelRw = 0b00`, `UserRw = 0b01`, `KernelRo = 0b10`, `UserRo = 0b11`), `SH[9:8]` (`NonShareable = 0b00`, `OuterShareable = 0b10`, `InnerShareable = 0b11`), `AF` (bit 10), `nG` (bit 11), `OA[47:12]` / `OA[47:21]`, `PXN` (bit 53), and `UXN` (bit 54).
   - **Strict W^X Enforcement:** Both `map_4k` and `map_2m_block` refuse any mapping that is simultaneously writable and executable (`MapError::WxViolation`).
   - **Automatic `PXN` on User Mappings:** Every user-accessible mapping (`UserRw` / `UserRo`) automatically sets `PXN = 1` so EL1 can never execute user memory; `PageTableEntry::validate_wx()` also rejects any raw descriptor that is writable+executable or user-accessible with `PXN == 0`.
2. **System Register Encoders (`MairEl1Config`, `TcrEl1Config`, `IpsSize`, `Asid`):**
   - `MairEl1Config::standard()` encodes `0x0000_0000_0044_FF00` (`DeviceNGnRnE = 0x00`, `NormalWriteBack = 0xFF`, `NormalNonCacheable = 0x44`).
   - `TcrEl1Config::standard_48bit_4k()` encodes 48-bit VA (`T0SZ = T1SZ = 16`), 4 KiB granules (`TG0 = 0b00`, `TG1 = 0b10`), Inner-Shareable WB-RWA table walks, 48-bit IPA (`IPS = 0b101`), and 16-bit `ASID` in `TTBR0_EL1`.
   - `Asid(u16)` encodes into `TTBR0_EL1[63:48]` and tags user-space (`TTBR0`) entries with `nG = 1` while kernel (`TTBR1`) entries remain global (`nG = 0`).
3. **4-Level Virtual Address Walker & Mapper (`Aarch64AddressSpace`):**
   - Enforces the 48-bit canonical VA split (`TTBR0_EL1` low half `0x0000_0000_0000_0000..=0x0000_FFFF_FFFF_FFFF` vs `TTBR1_EL1` high half `0xFFFF_0000_0000_0000..=0xFFFF_FFFF_FFFF_FFFF`), rejecting non-canonical addresses (`MapError::NonCanonicalAddress`) and user-accessible mappings in the kernel high half (`MapError::UserMappingInKernelHalf`).
   - Supports `map_4k`, `map_2m_block`, `unmap_4k`, `unmap_2m_block`, `translate(va) -> Option<(u64, AccessPerms)>`, and `translate_detailed(va) -> Option<TranslationDetail>`.
   - Detects L2 block vs L3 table conflicts (`BlockEntryConflict`, `TableEntryConflict`), duplicate mappings (`AlreadyMapped`), alignment errors (`MisalignedAddress`), and >= 48-bit PAs (`PhysicalAddressOutOfRange`).
4. **Inner-Shareable TLB Shootdown Planner (`TlbiShootdownPlan`, `TlbiOp`):**
   - Supports `TlbiOp::VaAe1Is(Asid, u64)`, `TlbiOp::AsidE1Is(Asid)`, and `TlbiOp::VmAllE1Is` with ARMv8-A `Xt` operand encoding and `DSB ISHST` / `DSB ISH + ISB` barrier metadata.
   - Coalesces bulk user unmaps exceeding `DEFAULT_TLBI_VA_COALESCE_THRESHOLD` (16) into `AsidE1Is(asid)` and bulk global kernel unmaps into `VmAllE1Is`.

## Verification Evidence

```sh
rustc --edition=2021 --test -D warnings crates/sex-arch-aarch64/src/paging_mmu.rs -o /tmp/w38_l1_test && /tmp/w38_l1_test
# test result: ok. 14 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

# #![no_std] submodule compile check with -D warnings:
rustc --edition=2021 --crate-type=lib -D warnings /tmp/w38_l1_nostd_harness.rs -o /tmp/libw38_l1_nostd.rlib
# 0 warnings, exit code 0 (NO_STD_SUBMODULE_OK)
```

## Files Created

- `crates/sex-arch-aarch64/src/paging_mmu.rs`
- `docs/handoff/ledger/2026-12-03-w38-l1-aarch64-paging-mmu.md`
