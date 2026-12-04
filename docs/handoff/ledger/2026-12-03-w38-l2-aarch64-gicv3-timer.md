# Wave 38 Lane 2 (W38-L2) — ARM GICv3 Interrupt Controller & ARMv8 Generic Architectural Timer Model

- **Date:** 2026-12-03
- **Lane:** `W38-L2`
- **Branch:** `next-wave/w38-l2-aarch64-gicv3-timer`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Status:** COMPLETE (14/14 unit tests PASS, 0 warnings, `#![no_std]` + `alloc` submodule verified)

## Deliverables

1. **`crates/sex-arch-aarch64/src/gicv3_timer.rs`**
   - Pure `no_std` + `alloc` compatible, `#![forbid(unsafe_code)]`, zero external crate dependencies, pure integer arithmetic.
   - **GICv3 Interrupt Ranges & Classification (`classify_intid`, `IntKind`):**
     - `SGI` (`0..=15`), `PPI` (`16..=31`, including `INTID_NON_SECURE_PHYS_TIMER = 30`, `INTID_VIRT_TIMER = 27`, `INTID_SECURE_PHYS_TIMER = 29`, `INTID_HYP_PHYS_TIMER = 26`), `SPI` (`32..=1019`), and `SPURIOUS` (`1020..=1023`, `INTID_SPURIOUS = 1023`).
   - **GICv3 Distributor (`Gicd`), Redistributor (`Gicr`), CPU Interface (`Icc`), and SMP Cluster (`GicV3`):**
     - Per-CPU enable/disable, priority (`0..=255`, lower numeric value = higher priority, ties broken by lowest INTID), SPI affinity routing (`route_spi` / `GICD_IROUTER<n>`).
     - `ICC_PMR_EL1` priority masking (`set_pmr`), `ICC_RPR_EL1` running-priority stack for nested higher-priority preemption.
     - `ICC_IAR1_EL1` acknowledge (`read_iar1`) transitioning highest-priority eligible IRQ from pending to active or returning `1023` spurious.
     - `ICC_EOIR1_EL1` end-of-interrupt (`write_eoir1`) clearing active state, unwinding running priority, and treating spurious `1020..=1023` as a spec-compliant no-op.
     - `ICC_SGI1R_EL1` (`Sgi1r` bitfield encoder/decoder + `write_sgi1r`) supporting targeted Aff0 `target_list` routing and `IRM = 1` broadcast to all SMP cores except sender.
   - **ARMv8 Generic Architectural Timer (`ArchTimer`, `TimerFreqHz`, `VsyncPacer240Hz`):**
     - `TimerFreqHz` presets for Apple Silicon (`24_000_000 Hz`), QEMU `virt` (`62_500_000 Hz`), and 100 MHz reference, with `u128` overflow-safe `ticks_to_us`, `us_to_ticks`, `ticks_to_ns`, and `ns_to_ticks`.
     - `ArchTimer` modeling `CNTFRQ_EL0`, `CNTPCT_EL0`, `CNTP_CVAL_EL0`, and `CNTP_CTL_EL0` (`ENABLE`, `IMASK`, `ISTATUS`), with `set_countdown_us`, `set_deadline_ticks`, `schedule_vsync_240hz_us`, and `poll_irq` asserting PPI `INTID 30` when `CNTPCT_EL0 >= CNTP_CVAL_EL0` and unmasked.
     - `VsyncPacer240Hz` rational integer pacer (`VSYNC_240HZ_PERIOD_US = 4_166`) achieving exact zero-drift 240 Hz tick scheduling across 240 frames (`== CNTFRQ_EL0` ticks/sec) on both 24 MHz and 62.5 MHz counters.

2. **`docs/handoff/ledger/2026-12-03-w38-l2-aarch64-gicv3-timer.md`**
   - This handoff ledger.

## Verification Results

- **Unit tests (`rustc --edition=2021 --test -D warnings`):**
  ```text
  rustc --edition=2021 --test -D warnings crates/sex-arch-aarch64/src/gicv3_timer.rs -o /tmp/w38_l2_test && /tmp/w38_l2_test
  running 14 tests
  test result: ok. 14 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
  ```
- **`#![no_std]` + `alloc` submodule check (`rustc --edition=2021 --crate-type=lib -D warnings`):**
  - Compiled cleanly as `pub mod gicv3_timer;` under a `#![no_std]` + `#![forbid(unsafe_code)]` + `extern crate alloc;` crate root — **0 warnings, 0 errors**.
- **Guardrails:**
  - Only `crates/sex-arch-aarch64/src/gicv3_timer.rs` and `docs/handoff/ledger/2026-12-03-w38-l2-aarch64-gicv3-timer.md` created.
  - `kernel/src/`, `Cargo.toml`, and `lib.rs` untouched.
