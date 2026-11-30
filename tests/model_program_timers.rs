// SPDX-License-Identifier: GPL-3.0-only
//! Production timer functions, with observable scheduler callbacks.
#[allow(dead_code)]
#[path = "../kernel/src/self_wait.rs"]
mod self_wait;
use self_wait::Deadline;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Task {
    wait_deadline: Deadline,
    wakes: AtomicUsize,
}
impl Task {
    fn new() -> Self {
        Self {
            wait_deadline: Deadline::new(),
            wakes: AtomicUsize::new(0),
        }
    }
}

mod scheduler {
    use super::*;
    pub(super) fn unpark_thread(task: *mut Task) {
        unsafe {
            (*task).wakes.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub(super) unsafe fn wake_record_if_due(task: *mut Task, now: u64) {
        if (*task).wait_deadline.take_due(now).is_some() {
            unpark_thread(task);
        }
    }
}

mod workers {
    use super::*;
    use proptest::prelude::*;
    use std::sync::{Mutex, MutexGuard};

    struct Waiter {
        target: u32,
        task: *mut Task,
        at: u64,
    }
    struct Table {
        waiters: Vec<Waiter>,
    }
    // Each case owns its boxed tasks until all entries have been removed.
    unsafe impl Send for Table {}
    struct HostTable(Mutex<Table>);
    impl HostTable {
        fn try_lock(&self) -> Option<MutexGuard<'_, Table>> {
            self.0.try_lock().ok()
        }
    }
    static TABLE: HostTable = HostTable(Mutex::new(Table {
        waiters: Vec::new(),
    }));
    include!(concat!(env!("OUT_DIR"), "/program_workers_timer.rs"));

    proptest! {
        #[test]
        fn wake_then_poll(entries in prop::collection::vec((0u32..2, 0u64..2, 0u64..5), 1..24),
                          limit in 0u64..8, now in 0u64..6) {
            let mut tasks: Vec<_> = entries.iter().map(|_| Box::new(Task::new())).collect();
            let mut table = TABLE.try_lock().unwrap();
            table.waiters.clear();
            for ((target, at, delay), task) in entries.iter().zip(&mut tasks) {
                task.wait_deadline.arm(0, *delay);
                table.waiters.push(Waiter { target: *target, at: *at, task: &mut **task });
            }
            poll(now); // A busy table must leave everything for a later tick.
            let eligible = entries.iter().filter(|(target, at, _)| (*target, *at) == (1, 0)).count();
            prop_assert_eq!(wake_at(&mut table, 1, 0, limit), limit.min(eligible as u64));
            drop(table);
            let mut explicit_count = 0;
            let explicit: Vec<_> = tasks.iter().map(|t| t.wakes.load(Ordering::Relaxed)).collect();
            for (i, &count) in explicit.iter().enumerate() {
                if count > 0 {
                    prop_assert_eq!((entries[i].0, entries[i].1, count), (1, 0, 1));
                    prop_assert_eq!(tasks[i].wait_deadline.take_due(u64::MAX), None);
                    explicit_count += 1;
                }
            }
            prop_assert_eq!(explicit_count, limit.min(eligible as u64));
            poll(now);
            poll(now);
            let mut table = TABLE.try_lock().unwrap();
            for (i, task) in tasks.iter().enumerate() {
                let due = entries[i].2 != 0 && entries[i].2 <= now;
                let woken = explicit[i] == 1 || due;
                prop_assert_eq!(task.wakes.load(Ordering::Relaxed), usize::from(woken));
                prop_assert_eq!(table.waiters.iter().any(|w| std::ptr::eq(w.task, &**task)), !woken);
            }
            table.waiters.clear();
        }
    }
}

mod records {
    use super::*;
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicBool, AtomicU64};
    const BASE: u32 = 1024;
    const WHEEL_SLOTS: usize = self_wait::MAX_TICKS as usize + 1;
    const WORDS: usize = 2;
    static WHEEL: [[AtomicU64; WORDS]; WHEEL_SLOTS] =
        [const { [const { AtomicU64::new(0) }; WORDS] }; WHEEL_SLOTS];
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static LAST_POLLED: AtomicU64 = AtomicU64::new(0);
    static TENANT: AtomicUsize = AtomicUsize::new(0);
    static BUSY: AtomicBool = AtomicBool::new(false);

    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Free,
        Live,
    }
    struct Record {
        state: State,
        killed: bool,
        task: *mut Task,
    }
    thread_local! {
        static ROWS: RefCell<Vec<(State, Task)>> = RefCell::new(
            (0..64 * WORDS).map(|_| (State::Free, Task::new())).collect()
        );
    }
    fn record(index: usize) -> Record {
        ROWS.with_borrow_mut(|rows| {
            let (state, task) = &mut rows[index];
            Record {
                state: *state,
                killed: false,
                task,
            }
        })
    }
    fn try_lock() -> Option<()> {
        (!BUSY.load(Ordering::Relaxed)).then_some(())
    }
    fn evict() {
        unreachable!("fixture has no tenant")
    }
    fn reap() {}
    include!(concat!(env!("OUT_DIR"), "/program_records_timer.rs"));

    #[test]
    fn record_buckets_respect_liveness_deadlines_and_missed_ticks() {
        poll(60);
        assert_eq!(LAST_POLLED.load(Ordering::Relaxed), 60);
        LIVE.store(3, Ordering::Relaxed);
        for (i, at, state) in [
            (1, 62, State::Live),
            (63, 62, State::Free),
            (64, 62, State::Live),
            (127, 68, State::Live),
        ] {
            ROWS.with_borrow_mut(|rows| {
                rows[i].0 = state;
                rows[i].1.wait_deadline.arm(60, at - 60).unwrap();
            });
            armed(BASE as u64 + i as u64, at);
        }
        armed(BASE as u64 + 127, 62); // stale bucket from an earlier incarnation
        BUSY.store(true, Ordering::Relaxed);
        poll(62);
        assert_eq!(LAST_POLLED.load(Ordering::Relaxed), 60);
        BUSY.store(false, Ordering::Relaxed);
        poll(62);
        let wakes = |i: usize| ROWS.with_borrow(|rows| rows[i].1.wakes.load(Ordering::Relaxed));
        assert_eq!([wakes(1), wakes(63), wakes(64), wakes(127)], [1, 0, 1, 0]);
        assert!(WHEEL[62].iter().all(|w| w.load(Ordering::Relaxed) == 0));
        poll(140);
        poll(141);
        assert_eq!([wakes(1), wakes(63), wakes(64), wakes(127)], [1, 0, 1, 1]);
    }
}
