// SPDX-License-Identifier: GPL-3.0-only
//! Pure, host-testable SMP work-stealing and idle-core wake selection.
//! Host-tested in `tests/scheduler_balance.rs`.

/// Minimum cache-warmth age (microseconds) before a task may migrate cores.
pub const MIGRATE_MIN_AGE_US: u32 = 500;
/// Minimum runnable delta (`src - dst`) required to justify migration.
pub const MIGRATE_MIN_IMBALANCE: u16 = 2;
/// Minimum runnable tasks on a victim core before an idle core may steal one.
pub const STEAL_MIN_RUNNABLE: u16 = 2;

/// Snapshot of a single CPU core's scheduling load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CoreLoad {
    pub runnable: u16,
    pub has_deadline: bool,
    pub pinned_only: bool,
}

impl CoreLoad {
    pub const IDLE: Self = Self::new(0, false, false);
    pub const fn new(runnable: u16, has_deadline: bool, pinned_only: bool) -> Self {
        Self { runnable, has_deadline, pinned_only }
    }
}

/// Picks the wake target core for a task with cache-hot `home`:
/// 1) `home` if idle and non-deadline, 2) least-loaded non-deadline core,
/// 3) least-loaded core overall. Ties prefer `home`, then lowest core index.
pub fn pick_wake_core(home: usize, loads: &[CoreLoad]) -> usize {
    if loads.is_empty() { return 0; }
    let home = if home < loads.len() { home } else { 0 };
    if loads[home].runnable == 0 && !loads[home].has_deadline { return home; }
    let mut best_non_dl: Option<(usize, u16)> = None;
    let mut best_any: (usize, u16) = (0, loads[0].runnable);
    for (i, load) in loads.iter().enumerate() {
        let r = load.runnable;
        if !load.has_deadline
            && best_non_dl.map_or(true, |(bi, br)| r < br || (r == br && i == home && bi != home))
        {
            best_non_dl = Some((i, r));
        }
        if r < best_any.1 || (r == best_any.1 && i == home && best_any.0 != home) {
            best_any = (i, r);
        }
    }
    best_non_dl.map_or(best_any.0, |(i, _)| i)
}

/// Picks the most overloaded steal victim (`runnable >= 2`, non-`pinned_only`)
/// when `me` is idle and non-deadline. Ties prefer relieving a deadline core.
pub fn pick_steal_victim(me: usize, loads: &[CoreLoad]) -> Option<usize> {
    let my = *loads.get(me)?;
    if loads.len() < 2 || my.runnable != 0 || my.has_deadline { return None; }
    let mut best: Option<(usize, u16, bool)> = None;
    for (i, load) in loads.iter().enumerate() {
        if i == me || load.pinned_only || load.runnable < STEAL_MIN_RUNNABLE { continue; }
        if best.map_or(true, |(_, br, bdl)| {
            load.runnable > br || (load.runnable == br && load.has_deadline && !bdl)
        }) {
            best = Some((i, load.runnable, load.has_deadline));
        }
    }
    best.map(|(i, _, _)| i)
}

/// Hysteresis-gated migration check: movable `src`, non-deadline `dst`,
/// `age_us >= 500`, and runnable imbalance `>= 2`.
pub const fn should_migrate(src: CoreLoad, dst: CoreLoad, age_us: u32) -> bool {
    !src.pinned_only
        && !dst.has_deadline
        && age_us >= MIGRATE_MIN_AGE_US
        && src.runnable.saturating_sub(dst.runnable) >= MIGRATE_MIN_IMBALANCE
}
