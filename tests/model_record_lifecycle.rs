// SPDX-License-Identifier: GPL-3.0-only
//! Direct record stop and reap with generated scheduler custody and a counted page fixture.
#![allow(dead_code)]
#[cfg(not(loom))]
#[path = "../kernel/src/task_ownership.rs"]
pub mod ownership;
#[cfg(loom)]
pub use sexos_kernel_models::loom_scheduler_wait::ownership;
#[path = "../kernel/src/self_wait.rs"]
mod self_wait;
use ownership::TaskOwnership;
#[cfg(not(loom))]
use proptest::prelude::*;
use std::{
    cell::Cell,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
};
static COUNT: AtomicUsize = AtomicUsize::new(0);
static REAP_CURSOR: AtomicUsize = AtomicUsize::new(0);
static TENANT: AtomicUsize = AtomicUsize::new(0);
static LIVE: AtomicUsize = AtomicUsize::new(0);
static ENDED: AtomicUsize = AtomicUsize::new(0);
static STOP: AtomicBool = AtomicBool::new(false);
#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Free,
    Live,
}
struct Task {
    state: TaskOwnership,
    wait_deadline: self_wait::Deadline,
}
/// A record's domain: what its run was owed and owed others lives in its inbox, which
/// a reaped record clears. The double counts what is left.
struct Pd {
    inbox: Inbox,
}
struct Inbox(Mutex<Vec<u32>>);
impl Inbox {
    fn held() -> Self {
        Self(Mutex::new(vec![1]))
    }
    fn clear(&self) -> (usize, usize) {
        (std::mem::take(&mut *self.0.lock().unwrap()).len(), 0)
    }
    fn is_empty(&self) -> bool {
        self.0.lock().unwrap().is_empty()
    }
}
struct Record {
    state: State,
    killed: bool,
    task: *mut Task,
    pd: *mut Pd,
    pages: usize,
}
thread_local! {
    static ROWS:Cell<*mut Record>=const {Cell::new(std::ptr::null_mut())};
    static UNMAPPED:std::cell::RefCell<Vec<usize>>=const {std::cell::RefCell::new(Vec::new())};
}
fn record(index: usize) -> &'static mut Record {
    assert!(index < COUNT.load(Ordering::Relaxed));
    // As in the kernel, the caller serializes access; the fixture uses one thread.
    ROWS.with(|base| unsafe { &mut *base.get().add(index) })
}
fn set_present(index: usize, present: bool) {
    assert!(!present);
    UNMAPPED.with_borrow_mut(|v| v.push(index));
}
fn note_kernel_stack(_: &Record) {}
fn free_pages(rec: &mut Record) {
    assert!(rec.pages > 0);
    rec.pages = 0;
}
mod scheduler {
    pub use super::ownership as task_ownership;
    pub(super) unsafe fn wake_record(task: *mut super::Task) {
        (*task).wait_deadline.cancel();
        (*task).state.wake();
    }
}
include!(concat!(env!("OUT_DIR"), "/record_lifecycle.rs"));

#[cfg(not(loom))]
proptest! {
    #[test]
    fn releases_only_dead_rows_after_final_departure(kinds in prop::collection::vec(0u8..4, 1..90), pick in any::<usize>(), force in any::<bool>()) {
        let total=kinds.len();
        let tenant=pick%total;
        let mut tasks=Vec::new();
        let mut domains=Vec::new();
        let mut rows=Vec::new();
        for &kind in &kinds {
            let mut task=Box::new(Task{state:TaskOwnership::new(),wait_deadline:self_wait::Deadline::new()});
            task.state.activate();
            task.state.try_admit(||Ok::<_,()>(()));
            assert!(task.state.begin_dispatch(0) && task.state.attach(0));
            // Attached, exited but attached, switching out, and dead.
            if kind>=1 {task.state.exit();}
            if kind>=2 {assert!(task.state.begin_switch_out(0));}
            if kind==3 {unsafe {task.state.release_after_stack_switch(0);}}
            task.wait_deadline.arm(0,5);
            let mut pd=Box::new(Pd{inbox:Inbox::held()});
            rows.push(Record{state:State::Live,killed:false,task:&mut *task,pd:&mut *pd,pages:1});
            tasks.push(task);
            domains.push(pd);
        }
        ROWS.with(|base|base.set(rows.as_mut_ptr()));
        UNMAPPED.with_borrow_mut(Vec::clear);
        COUNT.store(total,Ordering::Relaxed);
        LIVE.store(total,Ordering::Relaxed);
        ENDED.store(0,Ordering::Relaxed);
        TENANT.store(tenant+1,Ordering::Relaxed);
        REAP_CURSOR.store(tenant,Ordering::Relaxed);
        STOP.store(false,Ordering::Relaxed);
        prop_assert_eq!(stop(force),[0,total as u64,total as u64]);
        prop_assert!(STOP.load(Ordering::Relaxed));
        for (row,task) in rows.iter().zip(&tasks) {
            prop_assert_eq!(row.killed,force);
            prop_assert_eq!(task.wait_deadline.take_due(5),None);
        }
        for _ in 0..total+1 {
            let before=LIVE.load(Ordering::Relaxed);
            reap();
            prop_assert!(before-LIVE.load(Ordering::Relaxed)<=REAP_PER_TICK);
        }
        let released=kinds.iter().filter(|&&k|k==3).count();
        prop_assert_eq!(ENDED.load(Ordering::Relaxed),released);
        prop_assert_eq!(LIVE.load(Ordering::Relaxed),total-released);
        prop_assert_eq!(TENANT.load(Ordering::Relaxed),if kinds[tenant]==3 {0} else {tenant+1});
        let mut unmapped=UNMAPPED.with_borrow(Clone::clone);
        unmapped.sort_unstable();
        prop_assert_eq!(unmapped,kinds.iter().enumerate().filter_map(|(i,&k)|(k==3).then_some(i)).collect::<Vec<_>>());
        for (i,row) in rows.iter().enumerate() {
            let freed=kinds[i]==3;
            prop_assert_eq!(row.state==State::Free,freed);
            prop_assert_eq!(row.pages==0,freed);
            prop_assert_eq!(domains[i].inbox.is_empty(),freed);
            prop_assert_eq!(row.killed,force && !freed);
        }
        ROWS.with(|base|base.set(std::ptr::null_mut()));
    }
}

#[cfg(loom)]
#[test]
fn reap_racing_final_stack_departure() {
    use loom::sync::{atomic::AtomicBool as Flag, Arc};
    loom::model(|| {
        let task = Arc::new(Task {
            state: TaskOwnership::new(),
            wait_deadline: self_wait::Deadline::new(),
        });
        task.state.activate();
        task.state.try_admit(|| Ok::<_, ()>(()));
        assert!(task.state.begin_dispatch(0) && task.state.attach(0));
        task.state.exit();
        assert!(task.state.begin_switch_out(0));
        let mut pd = Pd {
            inbox: Inbox::held(),
        };
        let mut row = Record {
            state: State::Live,
            killed: true,
            task: Arc::as_ptr(&task).cast_mut(),
            pd: &mut pd,
            pages: 1,
        };
        COUNT.store(1, Ordering::Relaxed);
        LIVE.store(1, Ordering::Relaxed);
        REAP_CURSOR.store(0, Ordering::Relaxed);
        ENDED.store(0, Ordering::Relaxed);
        TENANT.store(1, Ordering::Relaxed);
        UNMAPPED.with_borrow_mut(Vec::clear);
        ROWS.with(|base| base.set(&mut row));
        let departed = Arc::new(Flag::new(false));
        let leaving = task.clone();
        let marker = departed.clone();
        let thread = loom::thread::spawn(move || {
            marker.store(true, Ordering::Relaxed);
            unsafe {
                leaving.state.release_after_stack_switch(0);
            }
        });
        reap();
        if row.state == State::Free {
            assert!(departed.load(Ordering::Relaxed));
        }
        thread.join().unwrap();
        reap();
        assert_eq!(row.state, State::Free);
        assert_eq!(ENDED.load(Ordering::Relaxed), 1);
        assert_eq!(TENANT.load(Ordering::Relaxed), 0);
        assert!(pd.inbox.is_empty());
        ROWS.with(|base| base.set(std::ptr::null_mut()));
    });
}
