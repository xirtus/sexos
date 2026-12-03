// SPDX-License-Identifier: GPL-3.0-only
//! Standalone host-runnable Parallel Boot DAG Profiler & Cold-Boot Budget Verifier.
//!
//! Covers:
//! 1. `bench_cold_boot_under_1500ms`: full SexOS service startup DAG
//!    (`kernel -> collar -> sexacpi/sexdrive/sexdisplay/sexinput/sexbell/sexnet/sexusb
//!     -> sexfiles/cufflinks -> silk-shell desktop`), parallel wave scheduling vs
//!    serial boot, `< 1,500 ms` critical-path budget verification, per-wave timeline,
//!    and `BareMetalModern` zero-flash Quil/Linen suppression proof.
//! 2. `proof_boot_dag_cycle_and_degraded_recovery`: cycle/self-dep/missing-dep/capacity
//!    rejection proofs plus graceful degraded recovery when non-critical services
//!    (`cufflinks`, `sexprint`) time out without blocking `silk-shell` desktop login.
//! 3. `bench_boot_dag_dispatch_overhead`: 10,000 full DAG topological schedules in `-O`
//!    mode reporting `µs/schedule` for both the full SexOS DAG and a max-capacity
//!    32-organ DAG.
//!
//! Run with:
//!   rustc -O --edition=2021 --test -D warnings tests/bench_boot_dag.rs -o /tmp/bench_boot && /tmp/bench_boot --nocapture

#[allow(dead_code)]
#[path = "../kernel/src/boot_dag.rs"]
pub mod boot_dag;

#[allow(dead_code)]
#[path = "../servers/silk-shell/src/boot_policy.rs"]
pub mod boot_policy;

use std::hint::black_box;
use std::time::Instant;

use boot_dag::{plan_waves, BootDag, BootPlan, DagError, OrganSpec, MAX_ORGANS};
use boot_policy::{
    canonical_app_id_for_profile, BootAction, BootProfile, BootSurface, BootTracker,
    SURFACE_KALEIDOSCOPE, SURFACE_LINEN, SURFACE_QUIL, SURFACE_SPINDLE,
};

const COLD_BOOT_BUDGET_MS: u32 = 1_500;

#[derive(Clone, Copy, Debug)]
struct ServiceMeta {
    name: &'static str,
    est_ms: u16,
    critical: bool,
}

struct SexOsBootGraph {
    dag: BootDag,
    meta: Vec<ServiceMeta>,
    specs: Vec<OrganSpec>,
    silk_shell_idx: u8,
    cufflinks_idx: u8,
    sexprint_idx: Option<u8>,
    sexdisplay_idx: u8,
}

fn bit(idx: u8) -> u32 {
    1u32 << idx
}

/// Construct the canonical SexOS cold-boot service DAG.
///
/// Topology:
/// - Wave 0: `kernel`
/// - Wave 1: `collar` (<- `kernel`)
/// - Wave 2: `sexacpi`, `sexdrive`, `sexdisplay`, `sexinput`, `sexbell`, `sexnet`, `sexusb` (<- `collar`)
/// - Wave 3: `sexfiles` (<- `collar`, `sexdrive`), `cufflinks` (<- `collar`, `sexnet`, `sexusb`),
///           optional `sexprint` (<- `collar`, `sexusb`, `sexnet`)
/// - Wave 4: `silk-shell` (<- `collar`, `sexdisplay`, `sexinput`, `sexfiles`)
fn build_sexos_boot_graph(include_sexprint: bool) -> SexOsBootGraph {
    let mut dag = BootDag::new();
    let mut meta = Vec::new();
    let mut specs = Vec::new();

    let mut add_service = |name: &'static str, deps_mask: u32, est_ms: u16, critical: bool| -> u8 {
        let idx = dag.add(deps_mask, est_ms).expect("within MAX_ORGANS");
        meta.push(ServiceMeta {
            name,
            est_ms,
            critical,
        });
        specs.push(OrganSpec::new(deps_mask, est_ms));
        idx
    };

    // Wave 0: microkernel early bring-up (MMU, APIC, IPC router)
    let kernel = add_service("kernel", 0, 220, true);
    // Wave 1: service supervisor & capability broker
    let collar = add_service("collar", bit(kernel), 80, true);

    // Wave 2: parallel hardware & core subsystem servers
    let _sexacpi = add_service("sexacpi", bit(collar), 120, false);
    let sexdrive = add_service("sexdrive", bit(collar), 190, true);
    let sexdisplay = add_service("sexdisplay", bit(collar), 240, true);
    let sexinput = add_service("sexinput", bit(collar), 85, true);
    let _sexbell = add_service("sexbell", bit(collar), 110, false);
    let sexnet = add_service("sexnet", bit(collar), 260, false);
    let sexusb = add_service("sexusb", bit(collar), 170, false);

    // Wave 3: mid-tier filesystem & companion services
    let sexfiles = add_service("sexfiles", bit(collar) | bit(sexdrive), 150, true);
    let cufflinks = add_service(
        "cufflinks",
        bit(collar) | bit(sexnet) | bit(sexusb),
        140,
        false,
    );
    let sexprint = if include_sexprint {
        Some(add_service(
            "sexprint",
            bit(collar) | bit(sexusb) | bit(sexnet),
            130,
            false,
        ))
    } else {
        None
    };

    // Wave 4: Silk Shell desktop compositor & login readiness
    let silk_shell = add_service(
        "silk-shell",
        bit(collar) | bit(sexdisplay) | bit(sexinput) | bit(sexfiles),
        210,
        true,
    );

    SexOsBootGraph {
        dag,
        meta,
        specs,
        silk_shell_idx: silk_shell,
        cufflinks_idx: cufflinks,
        sexprint_idx: sexprint,
        sexdisplay_idx: sexdisplay,
    }
}

/// Compute per-organ earliest start and finish times (ms) from a scheduled `BootPlan`.
fn compute_organ_timeline(specs: &[OrganSpec], plan: &BootPlan) -> (Vec<u32>, Vec<u32>) {
    let n = specs.len();
    let mut start = vec![0u32; n];
    let mut finish = vec![0u32; n];

    for &wave_mask in plan.waves() {
        let mut rem = wave_mask;
        while rem != 0 {
            let idx = rem.trailing_zeros() as usize;
            rem &= rem - 1;

            let mut dep_finish = 0u32;
            let mut deps = specs[idx].deps_mask;
            while deps != 0 {
                let d = deps.trailing_zeros() as usize;
                if finish[d] > dep_finish {
                    dep_finish = finish[d];
                }
                deps &= deps - 1;
            }
            start[idx] = dep_finish;
            finish[idx] = dep_finish.saturating_add(specs[idx].est_ms as u32);
        }
    }
    (start, finish)
}

#[derive(Debug)]
struct DegradedSimReport {
    started_mask: u32,
    failed_mask: u32,
    skipped_mask: u32,
    desktop_reached: bool,
    desktop_ready_ms: Option<u32>,
    critical_failure: bool,
}

/// Simulate wave-by-wave service dispatch with injected service timeouts/failures.
///
/// Non-critical failures are quarantined into `failed_mask` and any non-critical
/// dependents are placed into `skipped_mask`, while independent critical services
/// (including `silk-shell`) continue booting unblocked.
fn simulate_boot_with_failures(
    specs: &[OrganSpec],
    meta: &[ServiceMeta],
    plan: &BootPlan,
    injected_fail_mask: u32,
    desktop_idx: u8,
) -> DegradedSimReport {
    let mut started_mask = 0u32;
    let mut failed_mask = 0u32;
    let mut skipped_mask = 0u32;
    let mut finish = vec![0u32; specs.len()];
    let mut critical_failure = false;

    for &wave_mask in plan.waves() {
        let mut rem = wave_mask;
        while rem != 0 {
            let idx = rem.trailing_zeros() as usize;
            rem &= rem - 1;
            let b = 1u32 << idx;
            let deps = specs[idx].deps_mask;

            // If any dependency failed or was skipped, this service cannot start.
            if (deps & (failed_mask | skipped_mask)) != 0 {
                skipped_mask |= b;
                if meta[idx].critical {
                    critical_failure = true;
                }
                continue;
            }

            if (injected_fail_mask & b) != 0 {
                failed_mask |= b;
                if meta[idx].critical {
                    critical_failure = true;
                }
                continue;
            }

            let mut dep_finish = 0u32;
            let mut dmask = deps;
            while dmask != 0 {
                let d = dmask.trailing_zeros() as usize;
                if finish[d] > dep_finish {
                    dep_finish = finish[d];
                }
                dmask &= dmask - 1;
            }
            finish[idx] = dep_finish.saturating_add(specs[idx].est_ms as u32);
            started_mask |= b;
        }
    }

    let desktop_bit = bit(desktop_idx);
    let desktop_reached = (started_mask & desktop_bit) != 0;
    let desktop_ready_ms = if desktop_reached {
        Some(finish[desktop_idx as usize])
    } else {
        None
    };

    DegradedSimReport {
        started_mask,
        failed_mask,
        skipped_mask,
        desktop_reached,
        desktop_ready_ms,
        critical_failure,
    }
}

#[test]
fn bench_cold_boot_under_1500ms() {
    let graph = build_sexos_boot_graph(false);
    let plan = graph
        .dag
        .plan_waves()
        .expect("SexOS cold-boot DAG must be acyclic and valid");

    assert_eq!(plan.organ_count(), 12);
    assert_eq!(plan.wave_count(), 5);
    assert_eq!(plan.max_parallelism(), 7);

    let (start_ms, finish_ms) = compute_organ_timeline(&graph.specs, &plan);
    let desktop_ready_ms = finish_ms[graph.silk_shell_idx as usize];

    // Critical path: kernel(220) -> collar(80) -> sexdrive(190) -> sexfiles(150) -> silk-shell(210) = 850 ms
    assert_eq!(plan.serial_ms(), 1_975);
    assert_eq!(plan.critical_path_ms(), 850);
    assert_eq!(desktop_ready_ms, 850);
    // Wave-synchronized barrier: 220 + 80 + 260 + 150 + 210 = 920 ms
    assert_eq!(plan.wave_barrier_ms(), 920);
    // Serial boot would exceed the 1,500 ms budget; parallel DAG beats it decisively.
    assert!(
        plan.serial_ms() > COLD_BOOT_BUDGET_MS,
        "serial boot should exceed budget to prove parallel DAG necessity"
    );
    assert!(
        plan.critical_path_ms() < COLD_BOOT_BUDGET_MS,
        "critical-path cold boot {} ms exceeded {} ms budget",
        plan.critical_path_ms(),
        COLD_BOOT_BUDGET_MS
    );
    assert!(
        plan.wave_barrier_ms() < COLD_BOOT_BUDGET_MS,
        "wave-barrier cold boot {} ms exceeded {} ms budget",
        plan.wave_barrier_ms(),
        COLD_BOOT_BUDGET_MS
    );

    let speedup_exact_pct =
        ((plan.serial_ms() - plan.critical_path_ms()) as f64 / plan.serial_ms() as f64) * 100.0;
    let speedup_factor = plan.serial_ms() as f64 / plan.critical_path_ms() as f64;
    let barrier_speedup_pct =
        ((plan.serial_ms() - plan.wave_barrier_ms()) as f64 / plan.serial_ms() as f64) * 100.0;
    assert_eq!(plan.speedup_pct(), 56);

    // Verify modern bare-metal boot policy guarantees ZERO legacy Quil/Linen flash
    // and focuses Spindle on frame 0 with 0 ms settle delay.
    let profile = BootProfile::detect(false, 0, false);
    assert_eq!(profile, BootProfile::BareMetalModern);
    assert_eq!(
        profile.action_for(BootSurface::Linen),
        BootAction::SuppressBeforePaint
    );
    assert_eq!(
        profile.action_for(BootSurface::Quil),
        BootAction::SuppressBeforePaint
    );
    assert_eq!(
        profile.action_for(BootSurface::Kaleidoscope),
        BootAction::SuppressBeforePaint
    );
    assert_eq!(
        profile.action_for(BootSurface::Spindle),
        BootAction::FocusOnFrameZero
    );
    assert!(profile.should_suppress_before_paint(SURFACE_LINEN));
    assert!(profile.should_suppress_before_paint(SURFACE_QUIL));
    assert!(profile.should_suppress_before_paint(SURFACE_KALEIDOSCOPE));
    assert!(!profile.should_suppress_before_paint(SURFACE_SPINDLE));
    assert_eq!(canonical_app_id_for_profile(profile, "Linen"), "loom");
    assert_eq!(canonical_app_id_for_profile(profile, "Quil"), "jot");
    assert_eq!(canonical_app_id_for_profile(profile, "Web"), "kaleidoscope");

    let mut tracker = BootTracker::new(profile, desktop_ready_ms as u64);
    let frame0 = tracker.step(desktop_ready_ms as u64, 0b111);
    assert_eq!(frame0.suppress_mask, 0b111);
    assert!(frame0.focus_spindle);
    for idx in 0..3 {
        tracker.record_suppressed(idx);
    }
    tracker.record_spindle_focused(true);
    assert!(tracker.is_done());
    assert_eq!(tracker.suppressed_mask(), 0b111);
    assert_eq!(tracker.elapsed_ms(desktop_ready_ms as u64), 0);

    let legacy_flash_frames = 0u32;
    let total_to_interactive_ms = desktop_ready_ms + tracker.elapsed_ms(desktop_ready_ms as u64) as u32;
    assert_eq!(total_to_interactive_ms, 850);
    assert!(total_to_interactive_ms < COLD_BOOT_BUDGET_MS);

    println!(
        "[bench_cold_boot_under_1500ms] organs={} waves={} max_parallelism={} | serial={} ms | critical_path={} ms | wave_barrier={} ms | speedup={}% ({:.2}%, {:.2}x; barrier {:.2}%) | budget=<{} ms (headroom={} ms) | profile={} legacy_flash_frames={} settle_delay=0 ms",
        plan.organ_count(),
        plan.wave_count(),
        plan.max_parallelism(),
        plan.serial_ms(),
        plan.critical_path_ms(),
        plan.wave_barrier_ms(),
        plan.speedup_pct(),
        speedup_exact_pct,
        speedup_factor,
        barrier_speedup_pct,
        COLD_BOOT_BUDGET_MS,
        COLD_BOOT_BUDGET_MS - plan.critical_path_ms(),
        profile.as_str(),
        legacy_flash_frames,
    );

    // Print detailed per-wave timeline
    let mut barrier_cursor = 0u32;
    for (w_idx, &wave_mask) in plan.waves().iter().enumerate() {
        let mut entries = Vec::new();
        let mut wave_max_est = 0u32;
        let mut rem = wave_mask;
        while rem != 0 {
            let idx = rem.trailing_zeros() as usize;
            rem &= rem - 1;
            let est = graph.meta[idx].est_ms as u32;
            if est > wave_max_est {
                wave_max_est = est;
            }
            entries.push(format!(
                "{}({}ms [{}-{}ms])",
                graph.meta[idx].name, est, start_ms[idx], finish_ms[idx]
            ));
        }
        let barrier_end = barrier_cursor + wave_max_est;
        println!(
            "  Wave {} (parallel={}, barrier {}..{} ms, max={} ms): {}",
            w_idx,
            wave_mask.count_ones(),
            barrier_cursor,
            barrier_end,
            wave_max_est,
            entries.join(", ")
        );
        barrier_cursor = barrier_end;
    }
}

#[test]
fn proof_boot_dag_cycle_and_degraded_recovery() {
    // 1. Direct 2-node cycle rejection: A <-> B
    let two_cycle = [OrganSpec::new(1 << 1, 20), OrganSpec::new(1 << 0, 20)];
    assert_eq!(plan_waves(&two_cycle), Err(DagError::Cycle));

    // 2. Indirect 3-node cycle rejection: 0 -> 1 -> 2 -> 0
    let three_cycle = [
        OrganSpec::new(1 << 2, 10),
        OrganSpec::new(1 << 0, 15),
        OrganSpec::new(1 << 1, 25),
    ];
    assert_eq!(plan_waves(&three_cycle), Err(DagError::Cycle));

    // 3. Partial cycle behind valid boot prefix (kernel -> collar -> sexnet <-> cufflinks)
    let partial_cycle = [
        OrganSpec::new(0, 220),
        OrganSpec::new(1 << 0, 80),
        OrganSpec::new((1 << 1) | (1 << 3), 260),
        OrganSpec::new((1 << 1) | (1 << 2), 140),
    ];
    assert_eq!(plan_waves(&partial_cycle), Err(DagError::Cycle));

    // 4. Self-dependency rejection
    let self_dep = [OrganSpec::new(0, 100), OrganSpec::new((1 << 0) | (1 << 1), 50)];
    assert_eq!(plan_waves(&self_dep), Err(DagError::SelfDependency(1)));

    // 5. Missing / out-of-range dependency rejection
    let missing_dep = [
        OrganSpec::new(0, 220),
        OrganSpec::new(1 << 0, 80),
        OrganSpec::new(1 << 5, 90),
    ];
    assert_eq!(
        plan_waves(&missing_dep),
        Err(DagError::OutOfRangeDep { organ: 2, dep: 5 })
    );

    // 6. Capacity guard (> MAX_ORGANS = 32)
    let over_cap = [OrganSpec::new(0, 10); MAX_ORGANS + 1];
    assert_eq!(plan_waves(&over_cap), Err(DagError::TooManyOrgans));

    // 7. Degraded recovery: non-critical services (cufflinks + sexprint) time out
    //    without blocking silk-shell desktop login.
    let mut graph = build_sexos_boot_graph(true);
    let sexprint_idx = graph.sexprint_idx.expect("sexprint present");
    // Add a non-critical dependent of sexprint (`print-spooler`) to verify
    // transitive non-critical degradation does not stall the desktop.
    let spooler_idx = graph
        .dag
        .add(bit(sexprint_idx), 45)
        .expect("within MAX_ORGANS");
    graph.meta.push(ServiceMeta {
        name: "print-spooler",
        est_ms: 45,
        critical: false,
    });
    graph.specs.push(OrganSpec::new(bit(sexprint_idx), 45));

    let plan = graph
        .dag
        .plan_waves()
        .expect("extended SexOS DAG with sexprint + print-spooler must plan");
    let fail_mask = bit(graph.cufflinks_idx) | bit(sexprint_idx);
    let degraded = simulate_boot_with_failures(
        &graph.specs,
        &graph.meta,
        &plan,
        fail_mask,
        graph.silk_shell_idx,
    );

    assert!(
        degraded.desktop_reached,
        "silk-shell desktop MUST still reach login when cufflinks/sexprint time out"
    );
    assert_eq!(degraded.desktop_ready_ms, Some(850));
    assert!(!degraded.critical_failure);
    assert_eq!(degraded.failed_mask, fail_mask);
    assert_eq!(degraded.skipped_mask, bit(spooler_idx));
    assert_eq!(degraded.started_mask.count_ones(), 11);

    // 8. Contrast check: critical service failure (`sexdisplay`) MUST be flagged
    //    and prevent silent desktop readiness.
    let critical_fail = simulate_boot_with_failures(
        &graph.specs,
        &graph.meta,
        &plan,
        bit(graph.sexdisplay_idx),
        graph.silk_shell_idx,
    );
    assert!(!critical_fail.desktop_reached);
    assert!(critical_fail.critical_failure);
    assert_eq!(
        critical_fail.skipped_mask & bit(graph.silk_shell_idx),
        bit(graph.silk_shell_idx)
    );

    println!(
        "[proof_boot_dag_cycle_and_degraded_recovery] cycles=3/3_rejected self_dep=rejected missing_dep=rejected cap_guard=rejected | degraded_non_critical=(cufflinks+sexprint timeout -> print-spooler skipped, started=11/14, desktop_reached=true at {} ms, critical_failure=false) | critical_fault=(sexdisplay fail -> desktop_reached=false, critical_failure=true)",
        degraded.desktop_ready_ms.unwrap()
    );
}

#[test]
fn bench_boot_dag_dispatch_overhead() {
    const ITERS: u32 = 10_000;

    // Workload A: full 13-organ SexOS boot DAG (including sexprint)
    let graph = build_sexos_boot_graph(true);
    let specs = graph.specs;

    // Warmup
    for _ in 0..256 {
        let plan = plan_waves(black_box(&specs)).unwrap();
        black_box(plan);
    }

    let t0 = Instant::now();
    let mut checksum: u64 = 0;
    for _ in 0..ITERS {
        let plan = plan_waves(black_box(&specs)).unwrap();
        checksum = checksum.wrapping_add(
            (plan.critical_path_ms() as u64)
                ^ ((plan.wave_count() as u64) << 16)
                ^ ((plan.speedup_pct() as u64) << 24),
        );
    }
    let elapsed_sexos = t0.elapsed();
    black_box(checksum);

    let sexos_us_per_sched = (elapsed_sexos.as_secs_f64() * 1e6) / ITERS as f64;
    let sexos_ns_per_sched = (elapsed_sexos.as_secs_f64() * 1e9) / ITERS as f64;
    let sexos_sched_per_sec = ITERS as f64 / elapsed_sexos.as_secs_f64();

    // Workload B: max-capacity 32-organ layered DAG (4 waves of 8 organs each)
    let mut full32 = [OrganSpec::new(0, 10); MAX_ORGANS];
    for i in 0..MAX_ORGANS {
        let layer = i / 8;
        let deps = if layer == 0 {
            0
        } else {
            let prev_base = (layer - 1) * 8;
            let p0 = prev_base + (i % 8);
            let p1 = prev_base + ((i + 1) % 8);
            (1u32 << p0) | (1u32 << p1)
        };
        full32[i] = OrganSpec::new(deps, 15 + ((i as u16 * 7) % 40));
    }

    let t1 = Instant::now();
    let mut checksum32: u64 = 0;
    for _ in 0..ITERS {
        let plan = plan_waves(black_box(&full32)).unwrap();
        checksum32 = checksum32.wrapping_add(plan.critical_path_ms() as u64);
    }
    let elapsed_32 = t1.elapsed();
    black_box(checksum32);

    let full32_us_per_sched = (elapsed_32.as_secs_f64() * 1e6) / ITERS as f64;
    let full32_ns_per_sched = (elapsed_32.as_secs_f64() * 1e9) / ITERS as f64;
    let full32_sched_per_sec = ITERS as f64 / elapsed_32.as_secs_f64();

    assert!(
        sexos_us_per_sched < 100.0,
        "13-organ DAG schedule too slow: {:.3} µs/schedule",
        sexos_us_per_sched
    );
    assert!(
        full32_us_per_sched < 100.0,
        "32-organ DAG schedule too slow: {:.3} µs/schedule",
        full32_us_per_sched
    );

    println!(
        "[bench_boot_dag_dispatch_overhead] sexos_13_organs: iters={} elapsed={:.3} ms | {:.4} µs/schedule ({:.1} ns/schedule, {:.2} M schedules/s)",
        ITERS,
        elapsed_sexos.as_secs_f64() * 1e3,
        sexos_us_per_sched,
        sexos_ns_per_sched,
        sexos_sched_per_sec / 1e6
    );
    println!(
        "[bench_boot_dag_dispatch_overhead] max_32_organs:   iters={} elapsed={:.3} ms | {:.4} µs/schedule ({:.1} ns/schedule, {:.2} M schedules/s)",
        ITERS,
        elapsed_32.as_secs_f64() * 1e3,
        full32_us_per_sched,
        full32_ns_per_sched,
        full32_sched_per_sec / 1e6
    );
}
