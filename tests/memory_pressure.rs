// SPDX-License-Identifier: GPL-3.0-only
//! Host unit tests for `kernel/src/memory_pressure.rs` hysteresis, cooldowns, and reclaim targets.

#[path = "../kernel/src/memory_pressure.rs"]
mod memory_pressure;
use memory_pressure::*;

#[test]
fn hysteresis_prevents_oscillation_across_all_bands() {
    let mut coord = PressureCoordinator::new();
    let total = 1_000u64;

    // 20% stays Normal; 19.9% enters Elevated.
    assert_eq!(coord.update(200, total), PressureLevel::Normal);
    assert_eq!(coord.update(199, total), PressureLevel::Elevated);
    // Deadband [20%, 24.9%] holds Elevated without flapping back to Normal.
    for free in [200, 220, 249] {
        assert_eq!(coord.update(free, total), PressureLevel::Elevated);
    }
    assert_eq!(coord.update(250, total), PressureLevel::Normal);

    // Enter High at <10%, deadband [10%, 13.9%] holds High, exits to Elevated at >=14%.
    assert_eq!(coord.update(100, total), PressureLevel::Elevated);
    assert_eq!(coord.update(99, total), PressureLevel::High);
    for free in [100, 120, 139] {
        assert_eq!(coord.update(free, total), PressureLevel::High);
    }
    assert_eq!(coord.update(140, total), PressureLevel::Elevated);

    // Enter Critical at <4%, deadband [4%, 6.9%] holds Critical, exits to High at >=7%.
    assert_eq!(coord.update(39, total), PressureLevel::Critical);
    for free in [40, 55, 69] {
        assert_eq!(coord.update(free, total), PressureLevel::Critical);
    }
    assert_eq!(coord.update(70, total), PressureLevel::High);
}

#[test]
fn zero_total_and_extreme_u64_bounds_are_safe() {
    assert_eq!(free_percent(0, 0), 100);
    assert_eq!(free_percent(42, 0), 100);
    assert_eq!(free_percent(500, 100), 100);
    assert_eq!(free_percent(u64::MAX, u64::MAX), 100);
    assert_eq!(free_percent(u64::MAX / 10, u64::MAX), 9);
    assert_eq!(free_percent((u64::MAX / 10) + 1, u64::MAX), 10);

    let mut coord = PressureCoordinator::default();
    assert_eq!(coord.update(0, 0), PressureLevel::Normal);
    assert_eq!(coord.reclaim_target(), None);
    assert!(!coord.should_notify(0, 1_000));
    assert_eq!(coord.poll_advisory(0, 1_000), None);

    // Even if currently Critical, total == 0 fails safe to Normal without panic.
    assert_eq!(coord.update(0, 100), PressureLevel::Critical);
    assert_eq!(coord.update(0, 0), PressureLevel::Normal);
}

#[test]
fn monotonic_escalation_stepwise_and_direct() {
    // Exhaustive monotonicity: for any starting level, lower free memory never lowers pressure.
    for start in [
        PressureLevel::Normal,
        PressureLevel::Elevated,
        PressureLevel::High,
        PressureLevel::Critical,
    ] {
        let mut prev = start.transition(100, 100);
        for free in (0..=100).rev() {
            let next = start.transition(free, 100);
            assert!(
                next >= prev,
                "non-monotonic transition from {start:?} at {free}%: {prev:?} -> {next:?}"
            );
            prev = next;
        }
    }

    // Direct jump from Normal to Critical when memory collapses suddenly.
    let mut coord = PressureCoordinator::new();
    assert_eq!(coord.update(3, 100), PressureLevel::Critical);
    assert_eq!(coord.reclaim_target(), Some(ReclaimTarget::AllCaches));
}

#[test]
fn rate_limited_advisory_cooldown_and_target_escalation() {
    let mut coord = PressureCoordinator::new();
    let cooldown = 500u64;

    // Normal never notifies.
    assert!(!coord.should_notify(100, cooldown));
    assert_eq!(coord.poll_advisory(100, cooldown), None);

    // Elevated emits PageCache immediately (epoch 1), then respects cooldown.
    assert_eq!(coord.update(18, 100), PressureLevel::Elevated);
    assert!(coord.should_notify(1_000, cooldown));
    assert_eq!(
        coord.poll_advisory(1_000, cooldown),
        Some(ReclaimAdvisory {
            level: PressureLevel::Elevated,
            target: ReclaimTarget::PageCache,
            epoch: 1,
        })
    );
    // Suppressed during cooldown and under backwards clock skew.
    assert!(!coord.should_notify(999, cooldown));
    assert!(!coord.should_notify(1_499, cooldown));
    assert_eq!(coord.poll_advisory(1_499, cooldown), None);

    // Fires again once cooldown elapses (epoch 2).
    assert!(coord.should_notify(1_500, cooldown));
    assert_eq!(
        coord.poll_advisory(1_500, cooldown),
        Some(ReclaimAdvisory {
            level: PressureLevel::Elevated,
            target: ReclaimTarget::PageCache,
            epoch: 2,
        })
    );

    // Escalation to High bypasses cooldown immediately: DisplayGlass first, then BrowserTabs.
    assert_eq!(coord.update(8, 100), PressureLevel::High);
    assert!(coord.should_notify(1_510, cooldown));
    assert_eq!(
        coord.poll_advisory(1_510, cooldown),
        Some(ReclaimAdvisory {
            level: PressureLevel::High,
            target: ReclaimTarget::DisplayGlass,
            epoch: 3,
        })
    );
    assert!(!coord.should_notify(2_009, cooldown));
    assert_eq!(
        coord.poll_advisory(2_010, cooldown),
        Some(ReclaimAdvisory {
            level: PressureLevel::High,
            target: ReclaimTarget::BrowserTabs,
            epoch: 4,
        })
    );

    // Escalation to Critical bypasses cooldown immediately and broadcasts AllCaches.
    assert_eq!(coord.update(2, 100), PressureLevel::Critical);
    assert_eq!(
        coord.poll_advisory(2_020, cooldown),
        Some(ReclaimAdvisory {
            level: PressureLevel::Critical,
            target: ReclaimTarget::AllCaches,
            epoch: 5,
        })
    );
    assert_eq!(coord.reclaim_epoch(), 5);
}

#[test]
fn full_recovery_resets_state_for_next_pressure_episode() {
    let mut coord = PressureCoordinator::new();
    let cooldown = 1_000u64;

    // Drive to Critical, emit advisory, then recover stepwise.
    assert_eq!(coord.update(2, 100), PressureLevel::Critical);
    assert_eq!(coord.poll_advisory(5_000, cooldown).unwrap().epoch, 1);

    assert_eq!(coord.update(7, 100), PressureLevel::High);
    assert_eq!(coord.update(14, 100), PressureLevel::Elevated);
    assert_eq!(coord.update(25, 100), PressureLevel::Normal);
    assert_eq!(coord.level(), PressureLevel::Normal);
    assert_eq!(coord.reclaim_target(), None);
    assert!(!coord.should_notify(9_000, cooldown));

    // Direct jump from Critical to Normal on large reclaim.
    assert_eq!(coord.update(1, 100), PressureLevel::Critical);
    assert_eq!(coord.poll_advisory(5_100, cooldown).unwrap().epoch, 2);
    assert_eq!(coord.update(40, 100), PressureLevel::Normal);
    assert_eq!(coord.reclaim_target(), None);

    // Fresh High episode starts cleanly at DisplayGlass again (not BrowserTabs).
    assert_eq!(coord.update(8, 100), PressureLevel::High);
    let adv = coord.poll_advisory(5_200, cooldown).unwrap();
    assert_eq!(adv.target, ReclaimTarget::DisplayGlass);
    assert_eq!(adv.epoch, 3);
}
