# Wave 14, Lane 1 — Kernel Hardware Security Hardening & IOMMU Audit Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w14-l1-kernel-hardening` (base: `e57d5d692`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Exclusive Scope**: `kernel/src/cpu_hardening.rs`, `kernel/src/lib.rs`, `tests/cpu_hardening.rs`, `docs/handoff/ledger/2026-12-02-w14-l1-kernel-hardening.md`

## Implemented Changes

### 1. Kernel CPU Hardening & IOMMU Audit (`kernel/src/cpu_hardening.rs`, 98 non-blank lines)
- Pure `#![no_std]`, zero-heap module mounted as `pub mod cpu_hardening;` in `kernel/src/lib.rs`:
  - **`CpuSecurityCaps`**: bitflags (`SMEP`, `SMAP`, `UMIP`, `PKU`, `CET_SHSTK`, `CET_IBT`, `NXE`, `IOMMU_DMAR`) with `from_cpuid(l7_ebx, l7_ecx, l7_edx, ext1_edx, iommu_dmar)` decoding CPUID leaf `7.0`, extended leaf `0x8000_0001`, and ACPI DMAR presence.
  - **`ControlRegState` & `audit_control_regs(caps, regs) -> HardeningAudit`**: pure `const fn` validator verifying `CR0.WP`, `CR4.SMEP`, `CR4.SMAP`, `CR4.UMIP`, `CR4.PKE`, `CR4.CET` (whenever `CET_SHSTK` or `CET_IBT` is supported), and `EFER.NXE` (whenever `NXE` is supported). Returns `expected_bits`, `enforced_bits`, `missing_bits`, and `HardeningGrade::{Enforced, Degraded, Insecure}` (missing `CR0.WP` or supported `EFER.NXE` grades `Insecure`; other missing supported bits grade `Degraded`).
  - **`IommuDomainAudit` & `DmaMapping`**: verifies 4 KiB page-aligned non-overflowing DMA ranges, strict R/W permission masks (`DMA_PERM_READ | DMA_PERM_WRITE`, rejecting empty or reserved bits), and zero physical DMA range overlap across distinct PCI BDF device domains (`pci_bdf(bus, dev, func)`).

### 2. Standalone Host Unit Tests (`tests/cpu_hardening.rs`)
- 7 tests covering CPUID bit decoding and noise rejection, full/minimal `Enforced` posture, `Degraded` posture (including `CET_SHSTK`/`CET_IBT` -> `CR4.CET`), `Insecure` posture (missing `CR0.WP` and/or `EFER.NXE`), isolated adjacent IOMMU domains, cross-domain/distinct-BDF physical DMA overlap detection, and invalid R/W permission masks / unaligned / zero-size / overflowing ranges.

## Line Budget & Verification

- **Kernel non-blank Rust lines (`kernel/src/`)**: `24,355 -> 24,454` (`+99` lines; `98` in `cpu_hardening.rs` + `1` in `lib.rs`; budget `<= 24,700`, `246` lines remaining).

| Check | Result |
| --- | --- |
| `rustc --test tests/cpu_hardening.rs -o /tmp/test_cpu_hardening && /tmp/test_cpu_hardening` | PASS (7/7 tests) |
| `cargo check -p sex-kernel --target x86_64-unknown-none` | PASS (0 new warnings) |
| `python3 scripts/tests/test_kernel_design_guardrails.py` | PASS (7/7 tests, `24,454 <= 24,700`) |
| `python3 scripts/tests/test_self_wait_source.py` | PASS (16/16 tests) |
