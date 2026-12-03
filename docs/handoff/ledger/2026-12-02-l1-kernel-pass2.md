# Lane 1 — Kernel Pass 2 & Fast Paths Ledger (2026-12-02)

Branch: `next-wave/l1-kernel-pass2` (branched from `origin/master` @ `236e25a3a`).

## Summary of Changes

### 1. SWAR / Fast Opcode Scan (`crates/sex-pdx/src/program_code.rs`, `tests/program_code.rs`)
- **Baseline audit**: `Scan::feed` already skipped 8-byte words without `0x0F`, but on any word containing `0x0F` it broke out and fell back to 1-byte steps (re-running the 8-byte SWAR check up to 7 times per `0x0F`).
- **Optimization**:
  - Unrolled the clean-word fast path to 32 bytes (4 × `u64` OR-ed SWAR masks) to reduce loop/bounds overhead over megabyte ELF code segments.
  - On hitting an 8-byte word with `0x0F`, used `(m.trailing_zeros() >> 3)` to jump directly to the exact first `0x0F` byte in O(1), properly preserving `history` for `delta == 1` and `delta >= 2`.
- **Verification**: Added `swar_exact_across_page_and_word_boundaries` (testing 8-byte, 32-byte, and 4 KiB page boundaries + `Scan::primed`) and `swar_throughput_benchmark` (16 MiB executable image, 4,096 × 4 KiB pages: **2.5x–5.2x faster** than byte-by-byte reference). All 6 tests in `tests/program_code.rs` pass.

### 2. x2APIC + TSC-Deadline Timer + Tickless Idle (`kernel/src/apic_timer.rs`, `kernel/src/apic.rs`, `kernel/src/interrupts.rs`, `kernel/src/hal/acpi.rs`, `tests/apic_timer.rs`)
- **Pure logic module (`kernel/src/apic_timer.rs`)**:
  - `x2apic_supported`, `enable_x2apic_base`, `x2apic_icr` (full 32-bit destination APIC ID in bits 63:32).
  - `select_mode(cpuid1_ecx, tsc_hz, lapic_per_ms)` -> `TimerMode::TscDeadline` when `CPUID.01H:ECX[24]` and valid `tsc_hz >= 1 MHz`, with safe fallback to `TimerMode::Periodic`.
  - `next_deadline`, `remaining_us`, `elapsed_us` (wraparound-safe 64-bit TSC math).
  - `idle_horizon_us(core_id, guest_core, tsc_deadline)` keeps Core 0 (timekeeper) and `guest_core` (`program_records::poll`) on the 1 ms tick while stretching idle APs (cores 2+) to `TICKLESS_IDLE_US` (100 ms, 100x fewer idle wakeups than 1 kHz).
- **Kernel wiring**:
  - `kernel/src/apic.rs`: x2APIC detection & enabling on BSP (`init_local_apic`) and APs (`enable_local`), MSR-based `send_eoi` (`0x80B`), `local_id` (`0x802`), `ICR` (`0x830` with `SeqCst` fence per Intel SDM §10.12.9), and LVT/Count/Div accesses. TSC-deadline mode calibration (CPUID 0x15/0x16 or PIT-measured TSC fallback), `mfence` serialization after LVT write (Intel SDM §10.5.4.1), `IA32_TSC_DEADLINE` (`0x6E0`) arming, and `tsc_deadline={0,1} x2apic={0,1}` boot log markers in `[timer.source]` and `timer.init.done`.
  - `kernel/src/interrupts.rs`: `send_eoi()` delegates to `crate::apic::send_eoi()`; `timer_interrupt_stub` enters `timer_interrupt_entry` which calls `crate::apic::on_timer_interrupt()` before `timer_interrupt_handler` (preserving `self_wait_pins.py` fingerprint intact).
  - `kernel/src/hal/acpi.rs`: `idle()` uses `apic::enter_idle_timer()` / `apic::exit_idle_timer()` so idle APs get a 100 ms horizon for deep C-states (C6/C10) and restore the 1 ms preemption tick immediately on wake.
- **Verification**: All 4 host unit tests in `tests/apic_timer.rs` and all 5 tests in `crates/sex-idle` pass.

### 3. Demand-Grown App Stacks & `ipc/pagefault.rs` Audit
- **Demand-grown app stacks (`kernel/src/app_resources.rs`)**: Already landed on `origin/master` (`STACK_COMMIT: usize = 16` = 64 KiB initial commit at line 372; `stack_fault()` demand-commits pages down to the guard page at lines 562–579; called from `kernel/src/ipc/pagefault.rs:49-58`). Left untouched to keep `scripts/check_self_wait.py` whole-file SHA-256 pin green.
- **`kernel/src/ipc/pagefault.rs` opcode audit**: Confirmed clean — lines 68 and 83 both use `OP_FAULT_NOTICE` (`0x103`, defined in `crates/sex-pdx/src/paging.rs:5`), not `0` or `0xF0`.

## Line Budget & Verification Results
- `kernel/src` non-blank lines: **24,513** (baseline 24,248, delta **+265**, strictly `<= 24,700` `KERNEL_LINE_BUDGET`, **187 lines headroom**).
- `cargo check -p sex-kernel --target x86_64-unknown-none`: **PASS** (0 errors).
- `python3 -m unittest scripts/tests/test_kernel_design_guardrails.py scripts/tests/test_self_wait_source.py scripts/tests/test_runtime_proof.py scripts/tests/test_kernel_input_log_redaction.py`: **PASS**.
- `cargo test -p sex-idle`: **5/5 PASS**.
- `rustc --edition=2021 -O --test tests/program_code.rs`: **6/6 PASS**.
- `rustc --edition=2021 --test tests/apic_timer.rs`: **4/4 PASS**.
