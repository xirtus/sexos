# Wave 16, Lane 1 — Kernel Diet Pass 3 & Warning Zeroing

- **Date:** 2026-12-02
- **Branch:** `next-wave/w16-l1-kernel-diet-pass3` (base `67cbe129e`)
- **Worktree:** `.worktrees/next-wave/l1-kernel-pass2`
- **Scope:** `kernel/Cargo.toml`, unpinned `kernel/src/` modules, `docs/handoff/ledger/2026-12-02-w16-l1-kernel-diet-pass3.md`

## Summary

1. **Kernel Line Budget Recovery III (`24,454 -> 24,032` non-blank Rust lines, `-422` lines):**
   - **Before:** `24,454 / 24,700` non-blank lines (246 lines headroom)
   - **After:** `24,032 / 24,700` non-blank lines (**668 lines headroom**, exceeding the `<= 24,200` / `-250` target)
   - Zero pinned files or functions (`scripts/self_wait_pins.py`) were modified.
   - Behavior-preserving reductions across unpinned kernel files:
     - `kernel/src/lib.rs`: compacted per-module `#[cfg(target_arch = "x86_64")]` attributes, Limine request static declarations, `kernel_init` log formatting, and C runtime intrinsic signatures (`-144` non-blank lines)
     - `kernel/src/apic.rs`: compacted `init_apic`, `init_local_apic`, and `map_irq` register/table setup and made `pit_wait` `pub(crate)` for reuse (`-59` non-blank lines)
     - `kernel/src/ipc_v2/endpoint.rs`: compacted enum/struct declarations, guard impls, and early-return boilerplate (`-61` non-blank lines)
     - `kernel/src/ipc_v2/notification.rs`: compacted outcome enums, `Notification` methods, and `IrqRoutes` boilerplate (`-45` non-blank lines)
     - `kernel/src/ipc_v2/reply.rs`: compacted `Incarnations`, `ReplyCap`, `ReplyError`, and `ReplySlot` boilerplate (`-35` non-blank lines)
     - `kernel/src/keyboard.rs`: consolidated `command`/`data` via shared `write_port` helper, simplified `probe_i8042` to use `status()`, and compacted `init_locked` (`-31` non-blank lines)
     - `kernel/src/capability.rs`: compacted `DisplayHardwareLease`, `Capability`, `PkruValue`, and `for_domain` (`-25` non-blank lines)
     - `kernel/src/console.rs`: removed duplicated `pit_10ms()` in favor of `crate::apic::pit_wait(10)` (`-19` non-blank lines)
     - `kernel/src/serial.rs`: compacted `probe_com1` and `SERIAL1` initialization (`-10` non-blank lines)

2. **Compiler Warning Reduction (`30 -> 9` warnings on `sex-kernel`, `-21` warnings; `0` warnings in unpinned files):**
   - `kernel/Cargo.toml`: registered custom proof cfg flags (`sexos_input_payload_proof`, `scheduler_wake_proof`) under `[lints.rust] unexpected_cfgs`, eliminating **16** `unexpected_cfgs` warnings without touching pinned files.
   - `kernel/src/lib.rs`: aligned `#[no_mangle] pub unsafe extern "C"` signatures of `strlen`, `memmove`, `memcpy`, `memset`, and `memcmp` with `core::ffi::{c_char, c_int, c_void}`, eliminating all **5** `suspicious_runtime_symbol_definitions` warnings.
   - All **9** remaining warnings reside exclusively inside pinned files/functions (`kernel/src/pd/create.rs`: 6, `kernel/src/interrupts.rs::timer_interrupt_handler`: 2, `kernel/src/smp.rs`: 1) and were intentionally left untouched.

## Verification

- `cargo check -p sex-kernel --target x86_64-unknown-none`: **PASS** (0 errors, **9 warnings**, down from 30; 0 in unpinned files)
- `python3 scripts/tests/test_kernel_design_guardrails.py`: **PASS (7/7)**
- `python3 scripts/tests/test_self_wait_source.py`: **PASS (16/16)**
- `python3 scripts/tests/test_runtime_proof.py`: **PASS (41/41)**
- `rustc --test tests/cap_fast_cache.rs -o /tmp/t1 && /tmp/t1`: **PASS (7/7)**
- `rustc --test tests/cpu_hardening.rs -o /tmp/t2 && /tmp/t2`: **PASS (7/7)**
