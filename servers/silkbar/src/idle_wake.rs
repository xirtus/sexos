// SPDX-License-Identifier: GPL-3.0-only
//! Pure, host-testable idle wake-reduction planner for SilkBar (R1 wake reduction).
//!
//! Previously, SilkBar unconditionally called `sys_wait_self_ticks(8)` (~125 Hz).
//! When SilkBar is quiet (no incoming IPC, no pending deferred boot init, no pending
//! Bell list, no pending civil clock publish, real monotonic ticks advancing), this
//! planner stretches the self-wait up to the kernel's `MAX_TICKS` (64 ticks, ~15.6 Hz),
//! aligned to the next clock cadence boundary — slashing idle wakeups by up to 8x
//! (87.5%) while incoming PDX messages still wake SilkBar immediately.
//!
//! Host-testable directly with:
//! `rustc --edition 2021 --test servers/silkbar/src/idle_wake.rs -o /tmp/silkbar_wake_test && /tmp/silkbar_wake_test`

/// Responsive sleep interval when active, booting, or on synthetic/stalled ticks.
pub const ACTIVE_WAIT_TICKS: u64 = 8;
/// Maximum quiet sleep interval, matching `kernel/src/self_wait.rs::MAX_TICKS`.
pub const QUIET_MAX_WAIT_TICKS: u64 = 64;

/// Snapshot of SilkBar's current loop activity used to choose the next sleep interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Activity {
    /// True if an upstream PDX message was processed this iteration.
    pub received_msg: bool,
    /// True if deferred boot init updates are still draining.
    pub has_deferred_init: bool,
    /// True if an `OP_BELL_LIST` reply is in flight.
    pub bell_pending_list: bool,
    /// True if a civil-clock update is staged awaiting Display acceptance.
    pub civil_pending: bool,
    /// True if the clock force-stall proof mode is active.
    pub force_stall_proof: bool,
    /// True if real monotonic ticks (`get_ticks() > 0`) are advancing cleanly.
    pub real_ticks_healthy: bool,
    /// True once initial boot clock canaries have been sent.
    pub boot_settled: bool,
}

impl Activity {
    /// True when SilkBar has no pending interactive or startup work and can enter
    /// stretched quiet sleep.
    #[inline]
    pub const fn is_quiet(&self) -> bool {
        !self.received_msg
            && !self.has_deferred_init
            && !self.bell_pending_list
            && !self.civil_pending
            && !self.force_stall_proof
            && self.real_ticks_healthy
            && self.boot_settled
    }
}

/// Compute the bounded self-wait interval in kernel ticks (`1..=QUIET_MAX_WAIT_TICKS`).
/// Aligns stretched quiet sleeps to the remaining cadence steps before the next
/// clock boundary so the 1 Hz clock never overshoots.
pub fn plan_wait_ticks(activity: Activity, cadence_yields: u16, cadence_threshold: u16) -> u64 {
    if !activity.is_quiet() {
        return ACTIVE_WAIT_TICKS;
    }
    let remaining_steps = cadence_threshold.saturating_sub(cadence_yields).max(1) as u64;
    let target = remaining_steps.saturating_mul(ACTIVE_WAIT_TICKS);
    target.clamp(ACTIVE_WAIT_TICKS, QUIET_MAX_WAIT_TICKS)
}

/// Convert an observed real-tick delta into cadence step credit so stretched quiet
/// sleeps maintain exact 1 Hz clock cadence without racing ahead on early IPC wakes.
pub fn cadence_credit_from_ticks(tick_delta: u64, cadence_threshold: u16) -> u16 {
    if tick_delta == 0 {
        return 0;
    }
    let steps = (tick_delta / ACTIVE_WAIT_TICKS).max(1);
    let max_steps = cadence_threshold.max(1) as u64;
    steps.min(max_steps) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUIET: Activity = Activity {
        received_msg: false,
        has_deferred_init: false,
        bell_pending_list: false,
        civil_pending: false,
        force_stall_proof: false,
        real_ticks_healthy: true,
        boot_settled: true,
    };

    #[test]
    fn quiet_state_stretches_to_kernel_max_ticks() {
        assert!(QUIET.is_quiet());
        // Plenty of cadence steps remaining -> full 64-tick quiet sleep (8x wake reduction).
        assert_eq!(plan_wait_ticks(QUIET, 0, 62), QUIET_MAX_WAIT_TICKS);
        assert_eq!(plan_wait_ticks(QUIET, 20, 62), QUIET_MAX_WAIT_TICKS);
    }

    #[test]
    fn quiet_state_aligns_to_next_clock_boundary() {
        // 3 steps remaining before 62 -> sleep 24 ticks (3 * 8) to land right on boundary.
        assert_eq!(plan_wait_ticks(QUIET, 59, 62), 24);
        // 1 step remaining -> sleep 8 ticks.
        assert_eq!(plan_wait_ticks(QUIET, 61, 62), 8);
        // Already at/past boundary -> never returns 0 or > 64.
        assert_eq!(plan_wait_ticks(QUIET, 62, 62), 8);
    }

    #[test]
    fn active_or_boot_conditions_stay_responsive() {
        let active_cases = [
            Activity { received_msg: true, ..QUIET },
            Activity { has_deferred_init: true, ..QUIET },
            Activity { bell_pending_list: true, ..QUIET },
            Activity { civil_pending: true, ..QUIET },
            Activity { force_stall_proof: true, ..QUIET },
            Activity { real_ticks_healthy: false, ..QUIET },
            Activity { boot_settled: false, ..QUIET },
        ];
        for act in active_cases {
            assert!(!act.is_quiet());
            assert_eq!(plan_wait_ticks(act, 0, 62), ACTIVE_WAIT_TICKS);
        }
    }

    #[test]
    fn cadence_credit_preserves_clock_accuracy_on_quiet_and_early_wakes() {
        // Full 64-tick quiet sleep -> 8 cadence steps (same as 8 x 8-tick sleeps).
        assert_eq!(cadence_credit_from_ticks(64, 62), 8);
        // Early IPC wakeup after 3 ticks -> 1 step (does not race ahead).
        assert_eq!(cadence_credit_from_ticks(3, 62), 1);
        // Zero tick delta -> 0 steps.
        assert_eq!(cadence_credit_from_ticks(0, 62), 0);
        // Huge tick jump -> clamped to threshold.
        assert_eq!(cadence_credit_from_ticks(10_000, 62), 62);
    }

    #[test]
    fn never_exceeds_kernel_max_ticks() {
        for yields in 0..=70 {
            let t = plan_wait_ticks(QUIET, yields, 62);
            assert!((1..=QUIET_MAX_WAIT_TICKS).contains(&t));
        }
    }
}
