# W25-L9 Ledger: Parallel Boot DAG Profiler & Cold-Boot Budget Verifier

- **Date:** 2026-12-02
- **Lane:** W25-L9 (Parallel Boot DAG Profiler & Cold-Boot Budget Verifier Engineer)
- **Branch:** `next-wave/w25-l9-boot-dag-profiler`
- **Worktree:** `.worktrees/next-wave/l9-kvm-scoreboard`
- **Benchmark & Proof Harness:** `tests/bench_boot_dag.rs`
- **Modules Audited (Read-Only):** `kernel/src/boot_dag.rs` (`Kernel=GREEN`, untouched), `servers/silk-shell/src/boot_policy.rs`
- **Command:** `rustc -O --edition=2021 --test -D warnings tests/bench_boot_dag.rs -o /tmp/bench_boot && /tmp/bench_boot --nocapture`

## Summary

Added a standalone, host-runnable (`-O`, `-D warnings`, zero warnings) benchmark and formal safety proof harness (`tests/bench_boot_dag.rs`) exercising `kernel/src/boot_dag.rs` (`BootDag`, `plan_waves`, `BootPlan`, `DagError`) and `servers/silk-shell/src/boot_policy.rs` (`BootProfile`, `BootSurface`, `BootAction`, `BootTracker`, `canonical_app_id_for_profile`):

1. **`bench_cold_boot_under_1500ms`** — Models the 12-organ SexOS cold-boot service DAG (`kernel -> collar -> sexacpi/sexdrive/sexdisplay/sexinput/sexbell/sexnet/sexusb -> sexfiles/cufflinks -> silk-shell`), compares serial boot vs. parallel critical-path and wave-barrier execution, prints the full per-wave timeline, and verifies `BootProfile::BareMetalModern` suppresses legacy `Linen`/`Quil`/`Kaleidoscope` before first paint (`0` legacy flash frames, `0 ms` settle delay) while focusing `Spindle` on frame 0 and mapping canonical replacements (`Linen -> loom`, `Quil -> jot`, `Web -> kaleidoscope`).
2. **`proof_boot_dag_cycle_and_degraded_recovery`** — Proves `plan_waves` deterministically rejects 2-node cycles, 3-node cycles, partial cycles attached to a valid boot prefix (`DagError::Cycle`), self-dependencies (`DagError::SelfDependency`), missing/out-of-range dependencies (`DagError::OutOfRangeDep`), and `> 32` organ overflow (`DagError::TooManyOrgans`). Also proves wave-by-wave degraded recovery: simultaneous non-critical timeouts (`cufflinks` + `sexprint`) quarantine their transitive dependent (`print-spooler`) without blocking `silk-shell` desktop login (`850 ms`), while a critical dependency failure (`sexdisplay`) is caught explicitly (`critical_failure = true`, `desktop_reached = false`).
3. **`bench_boot_dag_dispatch_overhead`** — Benchmarks 10,000 full Kahn topological wave schedules (`plan_waves`) in `-O` mode with `std::hint::black_box` across both the 13-organ SexOS DAG and a max-capacity 32-organ layered DAG.

## Measured Results (`rustc -O -D warnings`)

All 10 tests passed (`3` new profiler/proof tests + `7` embedded `boot_policy` unit tests; `0` failed, `0` warnings).

### 1. Cold-Boot Critical-Path & Wave Timeline (`bench_cold_boot_under_1500ms`)

| Metric | Measured Value | Budget / Gate |
| :--- | ---: | :--- |
| Service count / waves / max parallelism | **12 organs / 5 waves / 7 parallel** | Valid acyclic DAG — **PASS** |
| Serial cold-boot total | **1,975 ms** | Exceeds 1,500 ms budget (+475 ms) |
| Parallel critical-path cold boot (`kernel -> collar -> sexdrive -> sexfiles -> silk-shell`) | **850 ms** | `< 1,500 ms` (**650 ms headroom**) — **PASS** |
| Wave-synchronized barrier cold boot | **920 ms** | `< 1,500 ms` (**580 ms headroom**) — **PASS** |
| Parallel speedup (critical-path vs. serial) | **56.96%** (`BootPlan::speedup_pct() = 56%`, **2.32×** faster) | Parallelism verified — **PASS** |
| Wave-barrier speedup vs. serial | **53.42%** (2.15× faster) | — |
| Modern boot policy (`bare_metal_modern`) | **0 legacy Quil/Linen flash frames**, **0 ms settle delay**, Spindle focused on frame 0 | Zero legacy flash — **PASS** |

**Per-Wave Timeline:**

| Wave | Parallelism | Barrier Window | Wave Max | Services (`est_ms [earliest_start-earliest_finish]`) |
| :--- | ---: | ---: | ---: | :--- |
| Wave 0 | 1 | `0..220 ms` | 220 ms | `kernel(220ms [0-220ms])` |
| Wave 1 | 1 | `220..300 ms` | 80 ms | `collar(80ms [220-300ms])` |
| Wave 2 | 7 | `300..560 ms` | 260 ms | `sexacpi(120ms [300-420ms])`, `sexdrive(190ms [300-490ms])`, `sexdisplay(240ms [300-540ms])`, `sexinput(85ms [300-385ms])`, `sexbell(110ms [300-410ms])`, `sexnet(260ms [300-560ms])`, `sexusb(170ms [300-470ms])` |
| Wave 3 | 2 | `560..710 ms` | 150 ms | `sexfiles(150ms [490-640ms])`, `cufflinks(140ms [560-700ms])` |
| Wave 4 | 1 | `710..920 ms` | 210 ms | `silk-shell(210ms [640-850ms])` |

### 2. Safety & Degraded Recovery (`proof_boot_dag_cycle_and_degraded_recovery`)

| Check | Outcome |
| :--- | :--- |
| 2-node, 3-node, and partial boot-prefix cycles | **3/3 rejected** (`Err(DagError::Cycle)`) |
| Self-dependency / missing out-of-range dep / `> 32` organ overflow | **Rejected** (`SelfDependency(1)`, `OutOfRangeDep { organ: 2, dep: 5 }`, `TooManyOrgans`) |
| Non-critical timeouts (`cufflinks` + `sexprint` fail; `print-spooler` skipped) | **Degraded cleanly:** 11/14 started, `silk-shell` desktop login reached at **850 ms**, `critical_failure = false` |
| Critical fault (`sexdisplay` fail) | **Caught explicitly:** `desktop_reached = false`, `critical_failure = true` |

### 3. Scheduler Dispatch Overhead (`bench_boot_dag_dispatch_overhead`, 10,000 schedules)

| Workload | Total (10,000 iters) | Latency (`µs/schedule`) | Latency (`ns/schedule`) | Throughput |
| :--- | ---: | ---: | ---: | ---: |
| Full 13-organ SexOS DAG | 0.787 ms (0.805 ms parallel run) | **0.0787 µs/schedule** | **78.7 ns/schedule** | **12.71 M schedules/s** |
| Max-capacity 32-organ layered DAG | 1.528 ms (1.581 ms parallel run) | **0.1528 µs/schedule** | **152.8 ns/schedule** | **6.55 M schedules/s** |

## Verification Output (`--nocapture --test-threads=1`)

```text
running 10 tests
test bench_boot_dag_dispatch_overhead ... [bench_boot_dag_dispatch_overhead] sexos_13_organs: iters=10000 elapsed=0.787 ms | 0.0787 µs/schedule (78.7 ns/schedule, 12.71 M schedules/s)
[bench_boot_dag_dispatch_overhead] max_32_organs:   iters=10000 elapsed=1.528 ms | 0.1528 µs/schedule (152.8 ns/schedule, 6.55 M schedules/s)
ok
test bench_cold_boot_under_1500ms ... [bench_cold_boot_under_1500ms] organs=12 waves=5 max_parallelism=7 | serial=1975 ms | critical_path=850 ms | wave_barrier=920 ms | speedup=56% (56.96%, 2.32x; barrier 53.42%) | budget=<1500 ms (headroom=650 ms) | profile=bare_metal_modern legacy_flash_frames=0 settle_delay=0 ms
  Wave 0 (parallel=1, barrier 0..220 ms, max=220 ms): kernel(220ms [0-220ms])
  Wave 1 (parallel=1, barrier 220..300 ms, max=80 ms): collar(80ms [220-300ms])
  Wave 2 (parallel=7, barrier 300..560 ms, max=260 ms): sexacpi(120ms [300-420ms]), sexdrive(190ms [300-490ms]), sexdisplay(240ms [300-540ms]), sexinput(85ms [300-385ms]), sexbell(110ms [300-410ms]), sexnet(260ms [300-560ms]), sexusb(170ms [300-470ms])
  Wave 3 (parallel=2, barrier 560..710 ms, max=150 ms): sexfiles(150ms [490-640ms]), cufflinks(140ms [560-700ms])
  Wave 4 (parallel=1, barrier 710..920 ms, max=210 ms): silk-shell(210ms [640-850ms])
ok
test boot_policy::tests::bare_metal_finishes_on_frame_zero_when_all_three_ready_and_spindle_focuses ... ok
test boot_policy::tests::bare_metal_modern_suppresses_before_paint_and_focuses_spindle_frame_zero ... ok
test boot_policy::tests::canonical_replacements_map_legacy_names_for_launcher_and_session_restore ... ok
test boot_policy::tests::kiosk_minimal_suppresses_legacy_and_focuses_spindle_immediately ... ok
test boot_policy::tests::profile_detection_precedence ... ok
test boot_policy::tests::surface_roundtrip_and_obsolete_classification ... ok
test boot_policy::tests::vm_gate_legacy_and_crash_recovery_preserve_all_windows ... ok
test proof_boot_dag_cycle_and_degraded_recovery ... [proof_boot_dag_cycle_and_degraded_recovery] cycles=3/3_rejected self_dep=rejected missing_dep=rejected cap_guard=rejected | degraded_non_critical=(cufflinks+sexprint timeout -> print-spooler skipped, started=11/14, desktop_reached=true at 850 ms, critical_failure=false) | critical_fault=(sexdisplay fail -> desktop_reached=false, critical_failure=true)
ok

test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
```
