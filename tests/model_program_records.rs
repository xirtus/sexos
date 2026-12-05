// SPDX-License-Identifier: GPL-3.0-only
use proptest::prelude::*;
use sexos_kernel_models::program_records_model::{Wheel, SLOTS};

#[test]
fn production_wheel_still_uses_deadline_check_after_bucket_swap() {
    let source = include_str!("../kernel/src/program_records.rs");
    let arm = source
        .split("pub fn armed(pd:u64,at:u64){")
        .nth(1)
        .expect("armed entry");
    assert!(arm.contains("WHEEL[at as usize%WHEEL_SLOTS][index/64].fetch_or"));
    let poll = source
        .split("pub fn poll(now:u64){")
        .nth(1)
        .expect("poll entry");
    for part in [
        "LAST_POLLED.swap(now",
        "word.swap(0",
        "bits.trailing_zeros()",
        "record(index).state==State::Live",
        "wake_record_if_due(record(index).task,now)",
    ] {
        assert!(poll.contains(part), "record wheel protocol changed: {part}");
    }
    let wait = include_str!("../kernel/src/self_wait.rs");
    assert!(wait.contains("pub const MAX_TICKS:u64=64;"));
    assert_eq!(SLOTS, 65);
}

#[test]
fn a_stale_bucket_never_wakes_a_reused_record_early() {
    let mut w = Wheel::default();
    w.arm(0, 0, 10);
    w.end(0);
    w.arm(0, 1, 20);
    w.poll(10);
    assert_eq!(w.wakes[0], 0);
    w.poll(21);
    assert_eq!(w.wakes[0], 1);
}

#[test]
fn a_long_timer_gap_checks_the_actual_deadline() {
    let mut w = Wheel::default();
    w.arm(0, 0, 64);
    w.poll(100);
    assert_eq!(w.wakes[0], 1);
    assert_eq!(w.deadline[0], None);
}

proptest! {
    #[test]
    fn short_wheel_histories_never_wake_before_deadline(
        ops in prop::collection::vec((0u8..4, 0usize..4, 1u64..65, 0u64..8), 0..50)
    ) {
        let mut w = Wheel::default();
        let mut now = 0;
        for (op, index, ticks, delta) in ops {
            match op {
                0 => w.arm(index, now, ticks),
                1 => w.cancel(index),
                2 => w.end(index),
                _ => {
                    now += delta;
                    let old_wakes = w.wakes;
                    let deadlines = w.deadline;
                    w.poll(now);
                    for i in 0..4 {
                        if w.wakes[i] > old_wakes[i] {
                            prop_assert!(w.live[i]);
                            prop_assert!(deadlines[i].is_some_and(|at| at <= now));
                            prop_assert_eq!(w.wakes[i], old_wakes[i] + 1);
                        }
                    }
                }
            }
        }
    }
}

/// `start` holds the records lock while it copies the program file, and the copy asks
/// every core to drop translations and waits for them. The core that runs records waits
/// for the same lock with interrupts off, so it must answer while it waits (nightly soak,
/// 2 cores: `spawn hum 10` stopped both cores from 2026-11-22).
#[test]
fn a_core_waiting_for_the_records_lock_answers_shootdowns() {
    let source = include_str!("../kernel/src/program_records.rs");
    let lock = source.split("fn lock()->Held{").nth(1).expect("lock entry");
    let lock = &lock[..lock.find("}Held}").expect("lock end")];
    assert!(lock.contains("crate::smp::tlb::service();"), "a waiter must answer shootdowns: {lock}");
}
