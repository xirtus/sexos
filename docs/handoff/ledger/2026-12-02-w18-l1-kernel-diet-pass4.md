# Wave 18, Lane 1 — Kernel Diet Pass 4 (`Kernel=GREEN`)

- **Date:** 2026-12-02
- **Branch:** `next-wave/w18-l1-kernel-diet-pass4` (base `8219d1e5b`)
- **Worktree:** `.worktrees/next-wave/l1-kernel-pass2`
- **Scope:** 14 unpinned `kernel/src/` modules, `docs/handoff/ledger/2026-12-02-w18-l1-kernel-diet-pass4.md`

## Summary

1. **Kernel Line Budget Recovery IV (`24,032 -> 23,455` non-blank Rust lines, `-577` lines; `Kernel=WARN -> Kernel=GREEN`):**
   - **Before:** `24,032 / 24,700` non-blank lines (`97.30%`, `668` lines headroom, `Kernel=WARN`)
   - **After:** `23,455 / 24,700` non-blank lines (`94.96%`, **`1,245` lines headroom**, **`Kernel=GREEN`** — below the `95.00%` / `23,463` threshold)
   - Zero pinned files or functions (`scripts/self_wait_pins.py`) were modified.

2. **Per-File Behavior-Preserving Reductions (14 unpinned modules):**
   - `kernel/src/capability_table.rs` (`383 -> 285`, `-98`): compacted `rights`, `ObjectCap`, `MintError`, `Slot`, `Generations`, and `CapabilityTable` seal assertions and single-expression methods.
   - `kernel/src/devmgr.rs` (`294 -> 234`, `-60`): introduced `pci_cap()` helper eliminating 6x duplicated `PciCapData` literals; compacted `Services::owner`, `Lease::*` dispatch, and `class_lease`.
   - `kernel/src/fault_transaction.rs` (`186 -> 137`, `-49`): compacted `FaultRecord` and `FaultSlot` state-transition match arms.
   - `kernel/src/memory/allocator.rs` (`234 -> 188`, `-46`): compacted `alloc_log`, `diag_check_overlap`, `LockFreeBuddyAllocator::new`, and `init_heap`.
   - `kernel/src/hal/pci.rs` (`304 -> 261`, `-43`): compacted `PciDevice`, BAR probing/sizing, config-port wrappers, and `enumerate_bus`.
   - `kernel/src/hal/acpi.rs` (`833 -> 792`, `-41`): consolidated duplicated port I/O and MMIO width dispatch across `gas_read`/`gas_write`/`fw_io`/`fw_mem` into shared `io_rw`/`mmio_rw`/`gas_access` helpers; deduplicated S5 `pm1_cnt` write loop; compacted `Fixed`.
   - `kernel/src/elf.rs` (`188 -> 148`, `-40`): compacted ELF64 header/program-header/dynamic/relocation struct definitions and constants.
   - `kernel/src/iommu.rs` (`798 -> 759`, `-39`): compacted `Unit`, `Domain`, `State`, and invalidation helpers.
   - `kernel/src/console.rs` (`454 -> 418`, `-36`): compacted color/dimension constants, `Screen` struct, and row/newline helpers.
   - `kernel/src/memory/manager.rs` (`240 -> 210`, `-30`): consolidated `map_pku_range`/`map_physical_range` via shared `map_range` helper; replaced unrolled 4-level walk in `read_pte_flags` with a compact loop.
   - `kernel/src/crash_log.rs` (`338 -> 311`, `-27`): merged duplicated `OP_LOG_HEAD`/`OP_LOG_TAIL` syscall arms and compacted `fault`, `service`, and `kernel_stop`.
   - `kernel/src/gate.rs` (`377 -> 352`, `-25`): compacted constants, `State`, and deduplicated area initialization in `area()`.
   - `kernel/src/device_irq.rs` (`509 -> 485`, `-24`): unified `config()` and `device()` into `pci_dev(l, ecam)` and compacted `Record`.
   - `kernel/src/ipc_v2/syscall.rs` (`380 -> 361`, `-19`): deduplicated foreign-client wake logic in `teardown_pd`.

## Verification

- `cargo check -p sex-kernel --target x86_64-unknown-none`: **PASS** (0 errors, 9 pre-existing warnings in pinned files; 0 new warnings)
- `python3 scripts/tests/test_kernel_design_guardrails.py`: **PASS (7/7)**
- `python3 scripts/tests/test_self_wait_source.py`: **PASS (16/16)**
- `python3 scripts/tests/test_runtime_proof.py`: **PASS (41/41)**
- `python3 scripts/resource_efficiency_audit.py`: **Kernel=GREEN (23455/24700)**
- `rustc --test tests/cap_fast_cache.rs`: **PASS (7/7)**
- `rustc --test tests/cpu_hardening.rs`: **PASS (7/7)**
- `rustc --edition 2021 --test kernel/src/fault_transaction.rs`: **PASS (2/2)**
