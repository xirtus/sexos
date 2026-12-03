// SPDX-License-Identifier: GPL-3.0-only
//! Host unit tests for IPC deadline donation (`kernel/src/scheduler_deadline.rs`).
//!
//! Proves:
//! 1. Priority-inversion elimination: a normal-class server inheriting a tighter deadline
//!    from an interactive/deadline caller (`sexbell`, `sexdisplay`, `silk-shell`) enters
//!    `DeadlineSet` and beats CPU-bound spinners.
//! 2. Restoration after reply/yield: `clear_donated()` restores the server's own deadline
//!    (0 for normal servers, `own` for deadline servers).
//! 3. Nested and concurrent tighter-deadline monotonicity: a looser caller never weakens
//!    a tighter active donation, while a tighter caller strengthens it; transitive chains
//!    (`sexbell` -> Server A -> Server B) propagate `min(own, donated)`.
//! 4. Concurrent multi-thread donation stress: lock-free `fetch_update` always converges
//!    to the global minimum deadline across 8 concurrent callers.
//! 5. Budget isolation: donated deadline work still respects the per-core `SHARE_PERCENT`
//!    budget so it cannot starve the rest of the core.
//!
//! Run: `rustc --edition=2021 --test tests/deadline_donation.rs -o /tmp/deadline_donation_test && /tmp/deadline_donation_test`
#[path = "../kernel/src/scheduler_deadline.rs"]
mod deadline;
use deadline::*;

#[test]
fn effective_period_takes_tighter_nonzero() {
    assert_eq!(effective_period_us(0, 0), 0);
    assert_eq!(effective_period_us(0, 5_000), 5_000);
    assert_eq!(effective_period_us(16_667, 0), 16_667);
    assert_eq!(effective_period_us(16_667, 5_000), 5_000);
    assert_eq!(effective_period_us(5_000, 16_667), 5_000);
    assert_eq!(effective_period_us(5_000, 5_000), 5_000);
}

#[test]
fn normal_server_beats_spinners_via_donation_then_restores_on_reply() {
    // Simulates a normal-class server (e.g. sexfiles, own=0) woken by sexbell (5 ms)
    // vs a looser deadline task (sexdisplay, 16.667 ms) and CPU-bound spinners (no deadline).
    let server = TaskDeadline::new(0);
    let display = TaskDeadline::new(default_period_us(1)); // 16_667 us
    let bell = TaskDeadline::new(default_period_us(10));   // 5_000 us
    let spinner = TaskDeadline::new(0);

    assert_eq!(server.effective(), 0);
    assert_eq!(spinner.effective(), 0);

    // Before donation, server is not eligible for DeadlineSet.
    let set = DeadlineSet::<u8>::new();
    let budget = Budget::new();
    let now = 1_000_000u64;
    let tok_display = 0x10usize as *mut u8;
    let tok_server = 0x20usize as *mut u8;

    // sexdisplay is waiting in DeadlineSet with 16.667 ms deadline.
    set.try_push(tok_display, now + budget.cycles(display.effective())).unwrap();

    // sexbell (5 ms) calls the normal server -> server inherits 5 ms deadline.
    assert!(server.donate(bell.effective()));
    assert_eq!(server.effective(), 5_000);
    assert_eq!(server.donated(), 5_000);
    assert_eq!(server.own(), 0);

    // Server enters DeadlineSet with tighter 5 ms deadline and runs BEFORE sexdisplay & spinners!
    set.try_push(tok_server, now + budget.cycles(server.effective())).unwrap();
    assert_eq!(set.take(), tok_server, "donated 5 ms server must preempt 16.667 ms display and spinners");
    assert_eq!(set.take(), tok_display);
    assert!(set.is_empty());

    // On IPC reply (or voluntary yield), donated deadline is cleared and server returns to normal class.
    assert_eq!(server.clear_donated(), 5_000);
    assert_eq!(server.effective(), 0);
    assert_eq!(server.donated(), 0);
    // Second clear is a benign no-op.
    assert_eq!(server.clear_donated(), 0);
}

#[test]
fn interactive_caller_donates_frame_deadline_and_restores() {
    // silk-shell (interactive, own=0) donates INTERACTIVE_DONATION_US (16_667 us) to a normal server.
    let server = TaskDeadline::new(0);
    assert!(server.donate(INTERACTIVE_DONATION_US));
    assert_eq!(server.effective(), INTERACTIVE_DONATION_US);
    assert_eq!(server.clear_donated(), INTERACTIVE_DONATION_US);
    assert_eq!(server.effective(), 0);
}

#[test]
fn nested_and_monotonic_tighter_donation() {
    // Chain: sexbell (5_000 us) -> Server A (own=0) -> Server B (own=16_667 us).
    let bell = TaskDeadline::new(default_period_us(10)); // 5_000
    let server_a = TaskDeadline::new(0);
    let server_b = TaskDeadline::new(default_period_us(1)); // 16_667

    // Step 1: A looser caller (30 ms) calls Server A first.
    assert!(server_a.donate(30_000));
    assert_eq!(server_a.effective(), 30_000);

    // Step 2: sexbell (5 ms) calls Server A -> tightens to 5 ms.
    assert!(server_a.donate(bell.effective()));
    assert_eq!(server_a.effective(), 5_000);

    // Step 3: An even looser caller (50 ms) calls Server A -> rejected, stays 5 ms (monotonicity).
    assert!(!server_a.donate(50_000));
    assert_eq!(server_a.effective(), 5_000);

    // Step 4: Same deadline (5 ms) -> no-op, stays 5 ms.
    assert!(!server_a.donate(5_000));
    assert_eq!(server_a.effective(), 5_000);

    // Step 5: Zero deadline -> no-op, stays 5 ms.
    assert!(!server_a.donate(0));
    assert_eq!(server_a.effective(), 5_000);

    // Step 6: Transitive nested call Server A -> Server B (own=16_667 us):
    // Server B inherits A's effective 5_000 us (< 16_667 us).
    assert!(server_b.donate(server_a.effective()));
    assert_eq!(server_b.effective(), 5_000);
    assert_eq!(server_b.own(), 16_667);

    // Step 7: Server B replies -> restores its own 16_667 us period (never drops to 0!).
    assert_eq!(server_b.clear_donated(), 5_000);
    assert_eq!(server_b.effective(), 16_667);

    // Step 8: Server A replies -> restores its own 0 period.
    assert_eq!(server_a.clear_donated(), 5_000);
    assert_eq!(server_a.effective(), 0);
}

#[test]
fn donation_clamps_extreme_periods_and_respects_set_own() {
    let server = TaskDeadline::new(0);
    assert!(server.donate(1)); // clamped up to PERIOD_MIN_US
    assert_eq!(server.effective(), PERIOD_MIN_US);
    server.clear_donated();

    assert!(server.donate(999_999_999)); // clamped down to PERIOD_MAX_US
    assert_eq!(server.effective(), PERIOD_MAX_US);
    // Changing own period via syscall 104 while donated takes tighter of own and donated,
    // and clear_donated restores the updated own period.
    server.set_own(8_000);
    assert_eq!(server.effective(), 8_000);
    server.clear_donated();
    assert_eq!(server.effective(), 8_000);
}

#[test]
fn concurrent_callers_converge_to_tightest_deadline() {
    use std::sync::{Arc, Barrier};
    let server = Arc::new(TaskDeadline::new(0));
    let periods = [80_000u64, 40_000, 16_667, 5_000, 2_000, 10_000, 25_000, 60_000];
    let barrier = Arc::new(Barrier::new(periods.len()));
    let threads: Vec<_> = periods.iter().map(|&p| {
        let server = server.clone();
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            server.donate(p);
        })
    }).collect();
    for t in threads { t.join().unwrap(); }
    assert_eq!(server.effective(), 2_000, "concurrent donations must converge to minimum period");
    assert_eq!(server.clear_donated(), 2_000);
    assert_eq!(server.effective(), 0);
}

#[test]
fn donated_deadline_respects_core_budget() {
    let b = Budget::new();
    b.switched(10, 1_000_000, false);
    b.switched(20, 11_000_000, false); // 10 ms window = 10M cycles
    let server = TaskDeadline::new(0);
    server.donate(5_000);
    assert!(server.effective() != 0);
    // Run donated server for 6M cycles (> 50% SHARE_PERCENT).
    b.switched(21, 12_000_000, server.effective() != 0);
    b.switched(27, 18_000_000, false);
    assert!(b.exhausted(), "donated deadline work must still be capped by SHARE_PERCENT");
    // Next window resets cleanly.
    b.switched(30, 21_000_000, false);
    assert!(!b.exhausted());
}
