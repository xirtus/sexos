// Host unit tests for kernel/src/scheduler_balance.rs.
// Run with: rustc --edition=2021 --test tests/scheduler_balance.rs -o /tmp/scheduler_balance_test && /tmp/scheduler_balance_test
#[path = "../kernel/src/scheduler_balance.rs"]
mod balance;

use balance::*;

#[test]
fn wake_prefers_idle_home_for_cache_warmth() {
    let loads = [CoreLoad::IDLE, CoreLoad::IDLE, CoreLoad::IDLE, CoreLoad::IDLE];
    for home in 0..4 {
        assert_eq!(pick_wake_core(home, &loads), home);
    }

    let mixed = [
        CoreLoad::IDLE,
        CoreLoad::new(2, false, false),
        CoreLoad::IDLE,
        CoreLoad::new(1, false, false),
    ];
    assert_eq!(pick_wake_core(2, &mixed), 2, "idle home beats earlier idle core 0");
}

#[test]
fn wake_steers_busy_home_to_least_loaded_non_deadline_core() {
    let loads = [
        CoreLoad::new(3, false, false),
        CoreLoad::new(0, true, false),  // deadline-busy even if runnable == 0
        CoreLoad::new(1, false, false), // least-loaded non-deadline
        CoreLoad::new(2, false, false),
    ];
    assert_eq!(pick_wake_core(0, &loads), 2);
    assert_eq!(pick_wake_core(1, &loads), 2, "home with deadline work is avoided");
}

#[test]
fn wake_breaks_non_deadline_ties_in_favor_of_home() {
    let loads = [
        CoreLoad::new(1, false, false),
        CoreLoad::new(2, false, false),
        CoreLoad::new(1, false, false),
        CoreLoad::new(3, false, false),
    ];
    assert_eq!(pick_wake_core(2, &loads), 2, "tied minimum favors cache-hot home");
    assert_eq!(pick_wake_core(1, &loads), 0, "non-tied home falls back to lowest index");
}

#[test]
fn wake_falls_back_to_least_loaded_when_all_cores_have_deadline() {
    let loads = [
        CoreLoad::new(3, true, false),
        CoreLoad::new(1, true, false),
        CoreLoad::new(2, true, false),
        CoreLoad::new(1, true, false),
    ];
    assert_eq!(pick_wake_core(0, &loads), 1);
    assert_eq!(pick_wake_core(3, &loads), 3, "all-deadline tie still favors home");
}

#[test]
fn wake_edge_cases_empty_single_and_out_of_range_home() {
    assert_eq!(pick_wake_core(0, &[]), 0);
    assert_eq!(pick_wake_core(5, &[]), 0);

    let single = [CoreLoad::new(4, true, true)];
    assert_eq!(pick_wake_core(0, &single), 0);
    assert_eq!(pick_wake_core(7, &single), 0);

    let four = [CoreLoad::IDLE, CoreLoad::new(2, false, false), CoreLoad::IDLE, CoreLoad::IDLE];
    assert_eq!(pick_wake_core(99, &four), 0, "out-of-range home clamps to core 0");
}

#[test]
fn steal_selects_most_overloaded_movable_victim_when_idle() {
    let loads = [
        CoreLoad::IDLE,
        CoreLoad::new(2, false, false),
        CoreLoad::new(5, false, false),
        CoreLoad::new(3, false, false),
    ];
    assert_eq!(pick_steal_victim(0, &loads), Some(2));
}

#[test]
fn steal_skips_pinned_only_and_single_runnable_cores() {
    let loads = [
        CoreLoad::IDLE,
        CoreLoad::new(1, false, false),
        CoreLoad::new(6, false, true), // pinned_only cannot be stolen
        CoreLoad::new(2, false, false),
    ];
    assert_eq!(pick_steal_victim(0, &loads), Some(3));

    let none_stealable = [
        CoreLoad::IDLE,
        CoreLoad::new(1, false, false),
        CoreLoad::new(4, false, true),
        CoreLoad::new(1, true, false),
    ];
    assert_eq!(pick_steal_victim(0, &none_stealable), None);
}

#[test]
fn steal_refuses_when_caller_is_busy_deadline_or_out_of_range() {
    let loads = [
        CoreLoad::new(1, false, false),
        CoreLoad::new(0, true, false),
        CoreLoad::new(5, false, false),
    ];
    assert_eq!(pick_steal_victim(0, &loads), None, "busy core does not steal");
    assert_eq!(pick_steal_victim(1, &loads), None, "deadline-busy core does not steal");
    assert_eq!(pick_steal_victim(9, &loads), None, "out-of-range core returns None");
}

#[test]
fn steal_tie_breaks_by_relieving_deadline_core_first() {
    let loads = [
        CoreLoad::IDLE,
        CoreLoad::new(3, false, false),
        CoreLoad::new(3, true, false),
        CoreLoad::new(3, true, false),
    ];
    assert_eq!(pick_steal_victim(0, &loads), Some(2));
}

#[test]
fn should_migrate_enforces_age_and_imbalance_hysteresis() {
    let src2 = CoreLoad::new(2, false, false);
    let src3 = CoreLoad::new(3, false, false);
    let dst0 = CoreLoad::IDLE;
    let dst1 = CoreLoad::new(1, false, false);

    // Cache-warmth age threshold (500 us).
    assert!(!should_migrate(src2, dst0, 0));
    assert!(!should_migrate(src2, dst0, MIGRATE_MIN_AGE_US - 1));
    assert!(should_migrate(src2, dst0, MIGRATE_MIN_AGE_US));
    assert!(should_migrate(src2, dst0, u32::MAX));

    // Imbalance >= 2 prevents 2 <-> 1 ping-pong thrashing.
    assert!(!should_migrate(src2, dst1, 1_000));
    assert!(should_migrate(src3, dst1, 1_000));
    assert!(!should_migrate(dst0, src3, 1_000));
    assert!(!should_migrate(CoreLoad::new(u16::MAX, false, false), CoreLoad::new(u16::MAX, false, false), 1_000));
}

#[test]
fn should_migrate_respects_pinned_src_and_deadline_dst() {
    let pinned_src = CoreLoad::new(4, false, true);
    let dl_dst = CoreLoad::new(0, true, false);
    let normal_src = CoreLoad::new(4, false, false);
    let dl_src = CoreLoad::new(4, true, false);

    assert!(!should_migrate(pinned_src, CoreLoad::IDLE, 2_000));
    assert!(!should_migrate(normal_src, dl_dst, 2_000));
    assert!(should_migrate(dl_src, CoreLoad::IDLE, 2_000), "migrating off a deadline core onto idle core is allowed");
}

#[test]
fn scales_across_1_to_16_cores() {
    for n in 1..=16 {
        let mut loads = vec![CoreLoad::IDLE; n];
        // All idle: home always wins, no steal victim exists.
        for home in 0..n {
            assert_eq!(pick_wake_core(home, &loads), home);
            assert_eq!(pick_steal_victim(home, &loads), None);
        }

        if n >= 2 {
            // Overload the last core and mark core 0 as deadline-busy.
            loads[0] = CoreLoad::new(0, true, false);
            loads[n - 1] = CoreLoad::new(4, false, false);
            let idle_core = if n > 2 { 1 } else { 0 };
            assert_eq!(pick_steal_victim(idle_core, &loads), if n > 2 { Some(n - 1) } else { None });
            if n > 2 {
                assert_eq!(pick_wake_core(0, &loads), 1, "n={n}: skips deadline core 0");
                assert_eq!(pick_wake_core(n - 1, &loads), 1, "n={n}: moves busy last core to idle core 1");
            } else {
                // n == 2: core 0 has deadline, core 1 is non-deadline with runnable=4 -> picks non-deadline core 1.
                assert_eq!(pick_wake_core(0, &loads), 1);
            }
        }
    }
}

#[test]
fn live_scheduler_topology_keeps_service_cores_pinned_and_steals_from_program_cores() {
    // Matches Scheduler::core_load() convention: cores 0..2 are pinned service/guest cores,
    // while cores 2..n are movable program cores.
    let loads = [
        CoreLoad::new(4, false, true),  // core 0 (boot/services, pinned_only)
        CoreLoad::new(3, true, true),   // core 1 (guest/services, pinned_only + deadline)
        CoreLoad::IDLE,                 // core 2 (idle program core)
        CoreLoad::new(3, false, false), // core 3 (overloaded program core)
    ];
    assert_eq!(pick_steal_victim(2, &loads), Some(3), "idle program core steals only from movable program core");
    assert_eq!(pick_wake_core(0, &loads), 2, "busy service core wake spills to idle program core");
    assert_eq!(pick_wake_core(2, &loads), 2, "idle program home stays cache-hot");
}
