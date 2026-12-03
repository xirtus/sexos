# Wave 4, Lane 1 — Kernel Budget Diet & Live SMP Balance Wiring

- **Date:** 2026-12-02
- **Branch:** `next-wave/w4-l1-kernel-diet` (base `c8885106e`)
- **Worktree:** `.worktrees/next-wave/l1-kernel-pass2`
- **Scope:** `kernel/src/`, `tests/`, `docs/handoff/ledger/2026-12-02-w4-l1-kernel-diet.md`

## Summary

1. **Kernel Line Budget Recovery (Net -344 non-blank lines, ~372 lines reclaimed):**
   - **Before:** `24,654 / 24,700` non-blank lines (46 lines headroom)
   - **After:** `24,310 / 24,700` non-blank lines (**390 lines headroom**)
   - Removed genuinely dead functions, unused constants, and prototype modules across unpinned kernel files with zero behavior or ABI change:
     - `kernel/src/memory/manager.rs`: removed unused `log_page_walk` (-74 lines)
     - `kernel/src/syscalls/mod.rs`: removed unused `SNAPSHOT_MAX`, `SNAP_RING`, `SNAP_IDX`, `SNAP_GEN`, `snapshot_ingest`, `snapshot_resolve`, and unused `x86_64::VirtAddr` import (outside all pinned wait functions; -48 lines)
     - `kernel/src/initrd.rs` & `kernel/src/lib.rs`: removed dead prototype `initrd` module, unused `bootstrap_advanced_services`, and duplicate `#[cfg(target_arch = "x86_64")]` attributes (-53 lines)
     - `kernel/src/pku.rs`: removed unused `set_pkru`, `pku_warden`, `multicast_revoke_key`, and unused `SEXDISPLAY`/`SEXDRIVE`/`SEXFILES`/`SILK` constants (-39 lines)
     - `kernel/src/apic.rs`: removed unused `broadcast_sipi`, factored shared `write_icr` helper across `send_ipi`/`send_to_others`/`stop_others`/`send_to_core`, and compacted `SexAcpiHandler` and struct/atomic boilerplate (-91 lines)
     - `kernel/src/loader/elf.rs`: removed dead `checkpoint` assignments and compacted multi-line logging calls (-46 lines)
     - `kernel/src/graphics/mod.rs`: removed unused `tag_framebuffer_pkey` (-19 lines)
     - `kernel/src/capabilities/engine.rs`: removed unused `verify_signal_rights` (-11 lines)
     - `kernel/src/core_local.rs`: removed unused `get_pd` and `validate_core_state` (-12 lines)
     - `kernel/src/memory/allocator.rs`: removed unused `diet_memlend_log` (-11 lines)
     - `kernel/src/console.rs`: removed unused `log_tail` (-5 lines)
     - `kernel/src/nic_boot.rs`: removed unused `model_view_length` (-5 lines)
     - `kernel/src/hal/x86_64.rs`: removed unused `get_paging_cr3` (-4 lines)
   - Compiler warnings in `sex-kernel` reduced from `84` to `76`.

2. **Live `scheduler_balance` Wiring & Telemetry (`kernel/src/scheduler.rs`, `tests/scheduler_balance.rs`):**
   - Added `Scheduler::core_load(&self) -> balance::CoreLoad` (reporting runnable count, deadline activity, and `pinned_only = self.core_id < 2`).
   - Added `scheduler::core_loads(&mut [balance::CoreLoad]) -> &[balance::CoreLoad]` snapshotting online cores (`smp::ONLINE`).
   - Added `scheduler::pick_wake_core(home: u32) -> u32` and `scheduler::pick_steal_victim(me: u32) -> Option<u32>` wired directly to `balance::pick_wake_core` / `balance::pick_steal_victim`.
   - Wired SMP `[sched.balance]` telemetry into `scheduler::report_latency()` when `cores > 1` (zero extra serial output on UP).
   - Added host unit test `live_scheduler_topology_keeps_service_cores_pinned_and_steals_from_program_cores` in `tests/scheduler_balance.rs`.
   - Zero changes to any `model-v1` custody/wait protocol or `fn-v1`/whole-file pinned sources (`smp.rs` untouched).

## Verification

- `cargo check -p sex-kernel --target x86_64-unknown-none`: PASS (76 warnings, down from 84)
- `rustc --edition=2021 --test tests/scheduler_balance.rs`: PASS (13/13)
- `rustc --edition=2021 --test tests/deadline_donation.rs`: PASS (7/7)
- `python3 -m unittest scripts/tests/test_kernel_design_guardrails.py scripts/tests/test_self_wait_source.py scripts/tests/test_runtime_proof.py`: PASS (64/64)
