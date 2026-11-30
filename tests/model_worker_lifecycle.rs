// SPDX-License-Identifier: GPL-3.0-only
//! Production wait, wake, exit and run teardown with host syscall boundaries.
#![allow(dead_code)]
#[path = "../kernel/src/task_ownership.rs"]
mod ownership;
#[path = "../kernel/src/self_wait.rs"]
mod self_wait;
#[path = "../crates/sex-pdx/src/program_threads.rs"]
mod t;
use ownership::{ParkResult, Phase, TaskOwnership};
use std::sync::{
    atomic::{AtomicPtr, AtomicU64, Ordering},
    Mutex, MutexGuard,
};

#[macro_export]
macro_rules! serial_println {
    ($($arg:tt)*) => {};
}
pub struct Task {
    state: TaskOwnership,
    wait_deadline: self_wait::Deadline,
}
impl Task {
    fn attached() -> Box<Self> {
        let state = TaskOwnership::new();
        assert!(state.activate());
        state.try_admit(|| Ok::<_, ()>(()));
        assert!(state.begin_dispatch(0) && state.attach(0));
        Box::new(Self {
            state,
            wait_deadline: self_wait::Deadline::new(),
        })
    }
}
struct Worker {
    target: u32,
    task: *mut Task,
}
struct Waiter {
    target: u32,
    task: *mut Task,
    at: u64,
}
struct Table {
    workers: Vec<Worker>,
    waiters: Vec<Waiter>,
}
// Only the single fixture inserts pointers, and removes them before dropping their boxes.
unsafe impl Send for Table {}
struct HostTable(Mutex<Table>);
impl HostTable {
    fn try_lock(&self) -> Option<MutexGuard<'_, Table>> {
        self.0.try_lock().ok()
    }
}
static TABLE: HostTable = HostTable(Mutex::new(Table {
    workers: Vec::new(),
    waiters: Vec::new(),
}));
// Fields drop in declaration order. Inject the other actor's syscall after
// unlocking the table and before control returns to the WAIT arm to park.
thread_local! { static WAKE_ON_UNLOCK: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) }; }
struct AfterUnlock;
impl Drop for AfterUnlock {
    fn drop(&mut self) {
        if let Some(at) = WAKE_ON_UNLOCK.with(|slot| slot.take()) {
            let mut regs = interrupts::SyscallRegs::default();
            assert_eq!(call(&mut regs, t::WAKE, at, 1, 0), t::OK);
            assert_eq!(regs.rsi, 1);
        }
    }
}
struct Guard(MutexGuard<'static, Table>, AfterUnlock);
impl std::ops::Deref for Guard {
    type Target = Table;
    fn deref(&self) -> &Table {
        &self.0
    }
}
impl std::ops::DerefMut for Guard {
    fn deref_mut(&mut self) -> &mut Table {
        &mut self.0
    }
}
fn table() -> Guard {
    Guard(TABLE.0.lock().unwrap(), AfterUnlock)
}

struct Pd {
    id: u32,
    main_task: AtomicPtr<Task>,
}
static PD: Pd = Pd {
    id: 3,
    main_task: AtomicPtr::new(std::ptr::null_mut()),
};
struct Cpu {
    current_task: AtomicPtr<Task>,
}
static SCHEDULERS: [Cpu; 1] = [Cpu {
    current_task: AtomicPtr::new(std::ptr::null_mut()),
}];
mod core_local {
    use super::*;
    pub struct CoreLocal {
        pub core_id: u32,
    }
    impl CoreLocal {
        pub fn get() -> &'static Self {
            &CoreLocal { core_id: 0 }
        }
        pub(super) fn current_pd_ref(&self) -> &Pd {
            &PD
        }
    }
}
mod ipc {
    use super::*;
    pub struct Registry;
    pub static DOMAIN_REGISTRY: Registry = Registry;
    impl Registry {
        pub(super) fn get(&self, id: u32) -> Option<&Pd> {
            (id == PD.id).then_some(&PD)
        }
    }
}
mod interrupts {
    use super::*;
    pub static TICKS: AtomicU64 = AtomicU64::new(10);
    #[derive(Default)]
    pub struct SyscallRegs {
        pub rsi: u64,
        pub rdi: u64,
        pub rax: u64,
    }
}
mod syscalls {
    use super::*;
    pub static MAPPED: AtomicU64 = AtomicU64::new(0);
    pub fn user_bytes_readable(a: u64, n: u64) -> bool {
        n == 4 && a != 0 && a == MAPPED.load(Ordering::Relaxed)
    }
    pub use user_bytes_readable as user_bytes_writable;
}
mod smap {
    pub fn user<T>(f: impl FnOnce() -> T) -> T {
        f()
    }
}
mod app_resources {
    use super::*;
    pub(super) fn live_run(_: &Pd) -> Result<(), ()> {
        Ok(())
    }
}
mod scheduler {
    use super::*;
    pub(super) use crate::self_wait;
    pub(super) fn unpark_thread(task: *mut Task) {
        unsafe {
            (*task).state.wake();
        }
    }
    pub(super) fn purge_handoff_for_task(_: *mut Task) {}
    #[derive(Debug, PartialEq)]
    pub enum Switch {
        Yield,
        Finish,
    }
    pub unsafe fn yield_and_switch(_: *const interrupts::SyscallRegs) -> ! {
        std::panic::resume_unwind(Box::new(Switch::Yield))
    }
    pub unsafe fn finish_current_task(_: *const interrupts::SyscallRegs) -> ! {
        std::panic::resume_unwind(Box::new(Switch::Finish))
    }
}
include!(concat!(env!("OUT_DIR"), "/program_workers_timer.rs"));
include!(concat!(env!("OUT_DIR"), "/worker_lifecycle.rs"));

fn switched(f: impl FnOnce() -> u64, expected: scheduler::Switch) {
    let signal = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_err();
    assert_eq!(*signal.downcast::<scheduler::Switch>().unwrap(), expected);
}

#[test]
fn join_and_run_teardown_follow_custody() {
    use scheduler::Switch;
    let mut joiner = Task::attached();
    let mut worker = Task::attached();
    let mut main = Task::attached();
    let mut other = Task::attached();
    let mut word = 0u32;
    let at = std::ptr::addr_of_mut!(word) as u64;
    syscalls::MAPPED.store(at, Ordering::Relaxed);
    PD.main_task.store(&mut *main, Ordering::Relaxed);
    let mut regs = interrupts::SyscallRegs::default();
    SCHEDULERS[0]
        .current_task
        .store(&mut *joiner, Ordering::Relaxed);
    table().workers.extend([
        Worker {
            target: 3,
            task: &mut *worker,
        },
        Worker {
            target: 4,
            task: &mut *other,
        },
    ]);
    assert_eq!(call(&mut regs, t::EXIT, at, 0, 0), t::DENIED);
    assert_eq!(call(&mut regs, t::WAIT, at + 1, 0, 0), t::INVALID);
    assert_eq!(call(&mut regs, t::WAIT, at, 1, 0), t::AGAIN);
    WAKE_ON_UNLOCK.with(|slot| slot.set(Some(at)));
    assert_eq!(call(&mut regs, t::WAIT, at, 0, 8), t::OK);
    assert!(table().waiters.is_empty());
    assert_eq!(joiner.wait_deadline.take_due(u64::MAX), None);
    switched(|| call(&mut regs, t::WAIT, at, 0, 1000), Switch::Yield);
    assert!(joiner.state.snapshot().blocked);
    poll(73);
    assert!(!joiner.state.snapshot().pending);
    poll(74);
    assert!(joiner.state.snapshot().pending);
    assert!(joiner.state.resume_attached(0));
    switched(|| call(&mut regs, t::WAIT, at, 0, 5), Switch::Yield);
    assert_eq!(call(&mut regs, t::WAKE, at, 0, 0), t::OK);
    assert_eq!(regs.rsi, 0);
    SCHEDULERS[0]
        .current_task
        .store(&mut *worker, Ordering::Relaxed);
    faulted(&mut *joiner);
    assert!(!main.state.snapshot().exited);
    faulted(&mut *worker);
    assert!(main.state.snapshot().exited);
    switched(|| call(&mut regs, t::EXIT, at, 0, 0), Switch::Finish);
    assert_eq!(word, 1);
    assert!(worker.state.snapshot().exited && joiner.state.snapshot().pending);
    assert_eq!(joiner.wait_deadline.take_due(u64::MAX), None);
    assert!(table().waiters.is_empty());
    assert!(!all_dead(3));
    assert!(worker.state.begin_switch_out(0));
    unsafe {
        worker.state.release_after_stack_switch(0);
    }
    assert!(all_dead(3));
    table().waiters.extend([
        Waiter {
            target: 3,
            at,
            task: &mut *joiner,
        },
        Waiter {
            target: 4,
            at,
            task: &mut *other,
        },
    ]);
    end(3);
    assert_eq!(table().waiters.len(), 1);
    assert!(!other.state.snapshot().exited);
    end(4);
    assert!(other.state.snapshot().exited && table().waiters.is_empty());
    table().workers.clear();
    PD.main_task.store(std::ptr::null_mut(), Ordering::Relaxed);
    SCHEDULERS[0]
        .current_task
        .store(std::ptr::null_mut(), Ordering::Relaxed);
    syscalls::MAPPED.store(0, Ordering::Relaxed);
}
fn sys_yield() {
    unreachable!()
}
fn task_finish(_: u64) -> ! {
    unreachable!()
}
