// SPDX-License-Identifier: GPL-3.0-only
//! WAIT/WAKE timer and run-end model. The source assertions make a change to the
//! production protocol require a deliberate review of this model.
#[path = "../kernel/src/worker_placement.rs"]
mod worker_placement;

use proptest::prelude::*;
use sexos_kernel_models::program_workers_model::{Phase, World};

#[test]
fn production_wait_protocol_still_matches_model() {
    let source = include_str!("../kernel/src/program_workers.rs");
    for part in [
        "let mut table = table();\n                // Checked under the table lock",
        "table.waiters.retain(|w| w.task != current);",
        "table.waiters.push(Waiter { target: pd.id, task: current, at: a });",
        "(*current).wait_deadline.arm(",
        "(*current).state.park(core.core_id)",
        "table.waiters.swap_remove(i).task",
        "(*task).wait_deadline.take_due(now)",
        "table.waiters.retain(|w| w.target != target);",
    ] {
        assert!(source.contains(part), "worker protocol changed: {part}");
    }
    assert!(source.contains("c.min(crate::scheduler::self_wait::MAX_TICKS)"));
    assert!(include_str!("../kernel/src/self_wait.rs").contains("pub const MAX_TICKS:u64=64;"));
}

#[test]
fn a_long_worker_wait_uses_the_deadline_cap() {
    let mut w = World::new(&[1]);
    assert!(w.wait(0, 4, 0, 1_000));
    w.park(0);
    w.poll(63);
    assert_eq!(w.tasks[0].phase, Phase::Parked);
    w.poll(64);
    assert_eq!(w.tasks[0].phase, Phase::Running);
    w.invariant();
}

#[test]
fn wake_between_registration_and_park_is_consumed() {
    let mut w = World::new(&[1]);
    assert!(w.wait(0, 4, 0, 10));
    assert_eq!(w.wake_at(1, 4, 1), 1);
    w.park(0);
    assert_eq!(w.tasks[0].phase, Phase::Running);
    assert!(w.waiters.is_empty());
    w.invariant();
}

#[test]
fn target_and_address_both_scope_wake() {
    let mut w = World::new(&[1, 2]);
    assert!(w.wait(0, 4, 0, 0));
    assert!(w.wait(1, 4, 0, 0));
    w.park(0);
    w.park(1);
    assert_eq!(w.wake_at(1, 8, 2), 0);
    assert_eq!(w.wake_at(1, 4, 2), 1);
    assert_eq!(w.tasks[1].phase, Phase::Parked);
    w.invariant();
}

proptest! {
    #[test]
    fn short_wait_histories_keep_custody(ops in prop::collection::vec((0u8..7, 0usize..3, 0u64..3, 0u64..5), 0..50)) {
        let mut w = World::new(&[1, 1, 2]);
        for (op, id, address, value) in ops {
            let at = 4 + 4 * address;
            match op {
                0 => w.store(w.tasks[id].target, at, value as u32),
                1 => { w.wait(id, at, value as u32, value); },
                2 => w.park(id),
                3 => { w.wake_at(w.tasks[id].target, at, value); },
                4 => w.poll(w.now + value),
                5 => w.exit(id),
                _ => w.end(w.tasks[id].target),
            }
            w.invariant();
        }
    }
}
