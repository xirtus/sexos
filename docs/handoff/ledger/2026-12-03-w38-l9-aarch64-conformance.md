# Wave 38 Lane 9 (W38-L9) Handoff Ledger — `aarch64-sex.json` Custom Target & ARM64 Bring-Up Guide

- **Date:** 2026-12-03
- **Wave / Lane:** Wave 38 / Lane 9 (`W38-L9`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l9-kvm-scoreboard`
- **Branch:** `next-wave/w38-l9-aarch64-conformance`
- **Base Commit:** `44c0473f0` (Wave 37 integrated)

## Deliverables

1. **`aarch64-sex.json`** — Official custom bare-metal Rust target specification for SexOS on ARM64 (Apple Silicon VMs, Qualcomm Snapdragon X, Raspberry Pi 5, and QEMU `virt`):
   - Matches SexOS's `x86_64-sex.json` conventions (`os: "none"`, `relocation-model: "static"`, `linker: "rust-lld"`, `disable-redzone: true`, `panic-strategy: "abort"`, `rustc-abi: "softfloat"`).
   - Configured for AArch64 kernel soft-float safety and `rustc 1.99.0-nightly` compliance: `arch: "aarch64"`, `llvm-target: "aarch64-unknown-none"`, `abi: "softfloat"`, `linker-flavor: "gnu-lld"`, `features: "+strict-align,-neon,-fp-armv8"`, `code-model: "small"`, `max-atomic-width: 128`, and the verified AArch64 LLVM `data-layout`.

2. **`docs/AARCH64_BRINGUP.md`** — SexOS `aarch64` Bring-Up & Multi-Architecture Porting Guide:
   - Side-by-side target spec reference (`aarch64-sex.json` vs `x86_64-sex.json`) and cross-compilation instructions.
   - Mermaid `flowchart TD` boot pipeline (`UEFI/AAVMF -> FDT/DTB Parser -> ARMv8-A 4-Level W^X MMU -> GICv3 & Generic Timer -> VirtIO 1.2 MMIO -> SexOS Microkernel & Servers`).
   - Exact 48-bit 4-level ARMv8-A virtual memory map (`TTBR0_EL1` user vs `TTBR1_EL1` kernel, `MAIR_EL1` `Normal-WB` / `Device-nGnRnE` / `Normal-NC`, strict W^X + automatic `PXN` + `SCTLR_EL1.WXN`).
   - GICv3 INTID routing (`0..15` SGI, `16..31` PPI including `30` EL1 Physical Timer, `32..1019` SPI) and dynamic `CNTFRQ_EL0` scaling (24 MHz Apple Silicon / 62.5 MHz QEMU `virt` TCG / 54 MHz Raspberry Pi 5 / 19.2 MHz Snapdragon X) with soft-float-safe 128-bit tick math.
   - VirtIO 1.2 MMIO & PCIe transport notes with explicit ARMv8 memory barriers (`dmb ishst`, `dsb sy`, `dmb ishld`).
   - Reproducible QEMU `aarch64-virt-uefi` bring-up & serial verification commands via `scripts/qemu_boot_matrix.py --profile aarch64-virt-uefi --print-cmd`.
   - Architecture-agnostic SexOS capability & update contract using canonical terminology (`graft`, `prune`, `hotswap`, `Reboot`).

3. **`docs/handoff/ledger/2026-12-03-w38-l9-aarch64-conformance.md`** (this ledger).

## Verification

Commands run in `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l9-kvm-scoreboard`:

```sh
python3 -m json.tool aarch64-sex.json > /dev/null
rustc --print cfg --target ./aarch64-sex.json -Z unstable-options > /dev/null
python3 -m unittest -v scripts/tests/test_ui_naming_guardrails.py
python3 scripts/qemu_boot_matrix.py --profile aarch64-virt-uefi --print-cmd
```

Results:
- **`python3 -m json.tool aarch64-sex.json > /dev/null`:** `PASS` (exit 0)
- **`rustc --print cfg --target ./aarch64-sex.json -Z unstable-options`:** `PASS` (exit 0 on `rustc 1.99.0-nightly`, emits `target_arch="aarch64"`, `target_abi="softfloat"`, `panic="abort"`, `target_has_atomic="128"`)
- **`python3 -m unittest scripts/tests/test_ui_naming_guardrails.py`:** `PASS` (`6 passed; 0 failed; 0 skipped` in `0.096s`)
- **`scripts/qemu_boot_matrix.py --profile aarch64-virt-uefi --print-cmd`:** `PASS` (emits deterministic `qemu-system-aarch64 -M virt,gic-version=3` command with `edk2-aarch64-code.fd`)
