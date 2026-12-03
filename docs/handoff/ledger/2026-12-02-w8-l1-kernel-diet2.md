# Wave 8, Lane 1 — Kernel Diet II (Line Budget & Warning Reduction)

- **Date:** 2026-12-02
- **Branch:** `next-wave/w8-l1-kernel-diet2` (base `3251e018b`)
- **Worktree:** `.worktrees/next-wave/l1-kernel-pass2`
- **Scope:** `kernel/src/`, `docs/handoff/ledger/2026-12-02-w8-l1-kernel-diet2.md`

## Summary

1. **Kernel Line Budget Recovery II (`24,597 -> 24,262` non-blank lines, `-335` lines):**
   - **Before:** `24,597 / 24,700` non-blank lines (103 lines headroom)
   - **After:** `24,262 / 24,700` non-blank lines (**438 lines headroom**)
   - Reclaimed dead code and factored duplicate/verbose helpers across unpinned kernel files with **zero behavior or ABI change**:
     - `kernel/src/elf.rs`: factored shared `ph_at` helper across all 4 program-header walks, removed unused `dyn_vaddr` and `rela_type`, compacted dynamic tag matching and tracing (-136 lines)
     - `kernel/src/pku.rs`: removed unused `SHARED`, `get_pkru`, and `Pkru`; factored shared `write_pkey_and_invlpg` across 1 GiB / 2 MiB / 4 KiB page-table paths and compacted `is_pku_supported`/`rdpkru`/`wrpkru` (-90 lines)
     - `kernel/src/memory/manager.rs`: removed unused `update_page_pkey`, compacted `read_pte_flags` and memmap region kind formatting (-45 lines)
     - `kernel/src/hal/pci.rs`: replaced never-written `NET_DIAG_HTTP_*` statics (including `static mut NET_DIAG_HTTP_BODY`) with constant ABI-preserving returns and factored shared `probe_boot_bar_raw` across `probe_boot_bar`/`probe_boot_bar_any` (-43 lines)
     - `kernel/src/init.rs`: removed dead `jump_to_userland` (already commented deprecated/dead), unused `x86_64::VirtAddr` import, and redundant `unsafe` wrappers around `BOOT_CONTROLLER.advance` (-37 lines)
     - `kernel/src/scheduler.rs`: removed unused `TaskState`, `STATE_READY`/`STATE_RUNNING`/`STATE_BLOCKED`, unused `pkru` local, and unreachable tail in `idle_core` (-15 lines)
     - `kernel/src/interrupts.rs`: removed unused `register_irq_route` and `SYSCALL_STUB_ENTER_RAW` (outside pinned wait functions; -7 lines)
     - `kernel/src/apic.rs`: removed unused `send_ipi` and `AtomicU32` import (-4 lines)
     - `kernel/src/syscalls/mod.rs`: removed unused `AtomicUsize` import and unnecessary `unsafe` wrapper in `BridgeOp::RawPrint` (outside pinned wait lines; -2 lines)

2. **Compiler Warning Reduction (`76 -> 30` warnings on `sex-kernel`, `-46` warnings):**
   - Converted `BOOT_CONTROLLER` in `kernel/src/ipc.rs` from `static mut` to a zero-sized `pub static` backed by the existing atomic `BOOT_PHASE`, eliminating 12 `static_mut_refs` warnings across `interrupts.rs`, `scheduler.rs`, and `init.rs` (and removing the UB `static mut` read from AP cores without editing pinned `smp.rs`).
   - Replaced all 8 unpinned deprecated `Atomic*::fetch_update` calls with `try_update` (`app_resources.rs`, `fault_transaction.rs`, `scheduler.rs`).
   - Removed all 15 unpinned unnecessary `unsafe` blocks (`serial.rs`, `keyboard.rs`, `entropy_source.rs`, `crash_log.rs`, `hal/x86_64.rs`, `hal/acpi.rs`, `smap.rs`, `gdt.rs`, `scheduler.rs`, `syscalls/mod.rs`, `init.rs`).
   - Fixed function-item integer casts in `smap.rs`, `static_mut_refs` via `addr_of!(TSS)` in `gdt.rs`, unused `mut` in `console.rs`, unused variables/imports/statics across `apic.rs`, `elf.rs`, `init.rs`, `interrupts.rs`, `scheduler.rs`, `syscalls/mod.rs`.
   - All remaining 30 warnings are exclusively in custom proof `cfg` flags (16), pinned files/functions (`smp.rs`, `pd/create.rs`, `interrupts.rs::timer_interrupt_handler`, 9), or bare-metal `#[no_mangle]` libc intrinsics (`lib.rs`, 5).

## Verification

- `cargo check -p sex-kernel --target x86_64-unknown-none`: PASS (**30 warnings**, down from 76)
- `python3 -m unittest scripts/tests/test_kernel_design_guardrails.py scripts/tests/test_self_wait_source.py scripts/tests/test_runtime_proof.py`: PASS (**64/64**)
- Wave 1–7 kernel host tests (`rustc --edition=2021 --test`):
  - `tests/zc_ring.rs`: PASS (6/6)
  - `tests/boot_dag.rs`: PASS (6/6)
  - `tests/memory_pressure.rs`: PASS (5/5)
  - `tests/scheduler_balance.rs`: PASS (13/13)
  - `tests/deadline_donation.rs`: PASS (7/7)
