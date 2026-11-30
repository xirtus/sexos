// SPDX-License-Identifier: GPL-3.0-only
//! The production call, answer and kernel-event paths (kernel/src/ipc/mailbox.rs) over
//! the production inbox, with registry, core, scheduler and restart doubles. Proves
//! who may send, what the receiver sees, and when its task is woken.
#![allow(dead_code)]
extern crate self as sex_pdx;
pub const ERR_SERVICE_NOT_READY: u64 = 0xFFFF_FFFF_FFFF_FFFE;
pub const ERR_CAP_INVALID: u64 = 0xFFFF_FFFF_FFFF_FFFC;
#[path = "../kernel/src/ipc/mailbox.rs"] mod mailbox;
#[path = "../kernel/src/ipc_v2/inbox.rs"] mod inbox_impl;
#[macro_export] macro_rules! serial_println { ($($t:tt)*) => {{ let _ = format!($($t)*); }} }
use inbox_impl::{Inbox, MESSAGES, REPLIES};
use std::{cell::Cell, sync::{atomic::{AtomicPtr, AtomicU32, AtomicUsize, Ordering}, Mutex}};

static SERIAL: Mutex<()> = Mutex::new(());
/// The domains the registry knows, by id (slot 0 unused).
static DOMAINS: [AtomicPtr<capability::ProtectionDomain>; 32] = [const { AtomicPtr::new(core::ptr::null_mut()) }; 32];
static WAKES: AtomicUsize = AtomicUsize::new(0);
static CALL_WAKES: AtomicUsize = AtomicUsize::new(0);
static ANSWER_WAKES: AtomicUsize = AtomicUsize::new(0);
static EVENT_WAKES: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    static CURRENT: Cell<*const capability::ProtectionDomain> = const { Cell::new(core::ptr::null()) };
    // The scheduled task and its domain are fixture data, never derived from the
    // current domain, the recipient or the payload.
    static CALLING_TASK: Cell<Option<(u32, u32)>> = const { Cell::new(None) };
}

mod capability {
    use super::*;
    #[derive(Clone, Copy)] pub enum CapabilityData { Domain(u32), InputRing }
    #[derive(Clone, Copy)] pub struct Capability { pub data: CapabilityData }
    /// Slot n holds a Domain capability to domain n; slot 30 is not a Domain capability.
    pub struct Table;
    impl Table { pub fn find(&self, slot: u32) -> Option<Capability> {
        match slot { 1..=29 => Some(Capability { data: CapabilityData::Domain(slot) }), 30 => Some(Capability { data: CapabilityData::InputRing }), _ => None }
    } }
    pub struct ProtectionDomain { pub id: u32, pub cap_table: *mut Table, pub inbox: &'static Inbox, pub main_task: AtomicPtr<scheduler::Task> }
    unsafe impl Sync for ProtectionDomain {}
}
mod app_resources {
    pub static RETIRED: super::AtomicU32 = super::AtomicU32::new(0);
    pub fn accepts_ipc(id: u32) -> bool { RETIRED.load(super::Ordering::Acquire) != id }
}
mod service_restart {
    pub static DOWN: super::AtomicU32 = super::AtomicU32::new(0);
    pub fn down(id: u32) -> bool { DOWN.load(super::Ordering::Acquire) == id }
}
mod core_local {
    pub struct CoreLocal; static CORE: CoreLocal = CoreLocal;
    impl CoreLocal {
        pub fn get() -> &'static Self { &CORE }
        pub fn current_pd_ref(&self) -> &'static super::capability::ProtectionDomain { super::CURRENT.with(|p| unsafe { p.get().as_ref().expect("fixture caller") }) }
    }
}
mod ipc {
    pub mod sender {
        pub fn current_task(caller_pd: u32) -> Option<u32> {
            super::super::CALLING_TASK.with(|c| c.get().and_then(|(task, pd)| (task != 0 && caller_pd != 0 && pd == caller_pd).then_some(task)))
        }
    }
    pub struct Registry; pub static DOMAIN_REGISTRY: Registry = Registry;
    impl Registry { pub fn get(&self, id: u32) -> Option<&'static super::capability::ProtectionDomain> {
        unsafe { super::DOMAINS.get(id as usize)?.load(super::Ordering::Acquire).as_ref() }
    } }
}
mod scheduler {
    use super::*;
    pub struct Task { pub pd: u32 }
    /// Every wake follows its event: the woken domain's inbox already holds something.
    fn woke(task: *mut Task, counter: &AtomicUsize) {
        if task.is_null() { return; }
        let pd = ipc::DOMAIN_REGISTRY.get(unsafe { (*task).pd }).unwrap();
        assert_eq!(task, pd.main_task.load(Ordering::Acquire));
        assert!(pd.inbox.waiting() != 0, "woken before its event was visible");
        WAKES.fetch_add(1, Ordering::Relaxed); counter.fetch_add(1, Ordering::Relaxed);
    }
    pub fn unpark_for_call(task: *mut Task) { woke(task, &CALL_WAKES) }
    pub fn wake_answer(task: *mut Task) { assert!(!task.is_null(), "an answer's wake notes its task"); woke(task, &ANSWER_WAKES) }
    pub fn unpark_thread(task: *mut Task) { woke(task, &EVENT_WAKES) }
}

fn domain(id: u32) -> &'static capability::ProtectionDomain {
    let pd: &'static _ = Box::leak(Box::new(capability::ProtectionDomain { id, cap_table: Box::into_raw(Box::new(capability::Table)),
        inbox: Box::leak(Box::new(Inbox::new())), main_task: AtomicPtr::new(Box::into_raw(Box::new(scheduler::Task { pd: id }))) }));
    DOMAINS[id as usize].store(pd as *const _ as *mut _, Ordering::Release);
    pd
}
/// Runs as task `task` of domain `pd`.
fn running(pd: &'static capability::ProtectionDomain, task: u32) { CURRENT.with(|p| p.set(pd)); CALLING_TASK.with(|c| c.set(Some((task, pd.id)))); }
/// Fresh domains 10 (a client), 14 (a second client) and 15 (a server); nothing down.
fn setup() -> [&'static capability::ProtectionDomain; 3] {
    for slot in &DOMAINS { slot.store(core::ptr::null_mut(), Ordering::Release); }
    app_resources::RETIRED.store(0, Ordering::Release); service_restart::DOWN.store(0, Ordering::Release);
    for counter in [&WAKES, &CALL_WAKES, &ANSWER_WAKES, &EVENT_WAKES] { counter.store(0, Ordering::Relaxed); }
    [domain(10), domain(14), domain(15)]
}

#[test] fn a_call_is_one_event_stamped_with_the_real_sender_and_one_answer_owed() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner()); let [client, _, server] = setup();
    running(client, 301);
    assert_eq!(mailbox::call(15, 0x40, 1, 2, 3), Ok(15));
    assert_eq!(server.inbox.take(), Some([0x40, 10, 1, 2, 3, 301]));
    assert_eq!((WAKES.load(Ordering::Relaxed), CALL_WAKES.load(Ordering::Relaxed)), (1, 1));
    running(server, 777);
    assert!(mailbox::reply(10, 0xdead_beef));
    // The answer carries the answering domain and task, not the target or the value.
    assert_eq!(client.inbox.take(), Some([1, 15, 0xdead_beef, 0, 0, 777]));
    assert_eq!(ANSWER_WAKES.load(Ordering::Relaxed), 1);
    assert!(!mailbox::reply(10, 2), "one call, one answer");
    assert_eq!((client.inbox.waiting(), ANSWER_WAKES.load(Ordering::Relaxed)), (0, 1));
}
#[test] fn an_answered_caller_frees_its_entry_for_the_next() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner()); let [client, _, server] = setup();
    // The server owes as many callers as it can hold, the client among them.
    running(client, 301); mailbox::call(15, 0x40, 0, 0, 0).unwrap();
    for caller in 1000..999 + inbox_impl::CALLERS as u32 { assert!(server.inbox.post([0x40, caller as u64, 0, 0, 0, 1], caller, || true)); }
    assert!(server.inbox.take().is_some());
    assert!(!server.inbox.post([0x40, 5000, 0, 0, 0, 1], 5000, || true), "every entry is taken");
    // A delivered answer releases the client's entry; a failed one keeps it.
    for value in 0..REPLIES as u64 { assert!(client.inbox.answer([1, 14, value, 0, 0, 1])); }
    running(server, 777);
    assert!(!mailbox::reply(10, 7), "no room in the client's answers");
    assert!(!server.inbox.post([0x40, 5000, 0, 0, 0, 1], 5000, || true), "still owed: still the client's entry");
    assert!(client.inbox.take().is_some());
    assert!(mailbox::reply(10, 7));
    assert!(server.inbox.post([0x40, 5000, 0, 0, 0, 1], 5000, || true));
}
#[test] fn a_domain_id_without_an_accepted_call_cannot_answer() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner()); let [client, other, server] = setup();
    running(server, 777);
    assert!(!mailbox::reply(10, 7));
    // A call from another client lets the server answer that client only.
    running(other, 302); mailbox::call(15, 0x40, 0, 0, 0).unwrap();
    running(server, 777);
    assert!(!mailbox::reply(10, 7));
    assert!(mailbox::reply(14, 7));
    assert_eq!((client.inbox.waiting(), other.inbox.waiting()), (0, 1));
}
#[test] fn only_a_domain_capability_calls_and_a_refused_call_leaves_nothing() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner()); let [client, _, server] = setup();
    running(client, 301);
    for slot in [0, 21, 30, 31, u32::MAX] { assert_eq!(mailbox::call(slot, 0x40, 0, 0, 0), Err(ERR_CAP_INVALID)); }
    assert_eq!(mailbox::call(16, 0x40, 0, 0, 0), Err(ERR_CAP_INVALID), "a capability to a domain the registry lacks");
    service_restart::DOWN.store(15, Ordering::Release);
    assert_eq!(mailbox::call(15, 0x40, 0, 0, 0), Err(ERR_SERVICE_NOT_READY));
    service_restart::DOWN.store(0, Ordering::Release);
    app_resources::RETIRED.store(15, Ordering::Release);
    assert_eq!(mailbox::call(15, 0x40, 0, 0, 0), Err(ERR_SERVICE_NOT_READY));
    app_resources::RETIRED.store(0, Ordering::Release);
    assert_eq!((server.inbox.waiting(), WAKES.load(Ordering::Relaxed)), (0, 0));
    running(server, 777);
    assert!(!mailbox::reply(10, 1), "a refused call is not owed an answer");
}
#[test] fn a_full_inbox_refuses_the_call_before_it_is_owed() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner()); let [client, other, server] = setup();
    running(client, 301);
    for i in 0..MESSAGES as u64 { assert_eq!(mailbox::call(15, 0x100 + i, 0, 0, 0), Ok(15)); }
    running(other, 302);
    assert_eq!(mailbox::call(15, 0x999, 0, 0, 0), Err(ERR_SERVICE_NOT_READY));
    assert_eq!((server.inbox.queued(), CALL_WAKES.load(Ordering::Relaxed)), (MESSAGES, MESSAGES));
    running(server, 777);
    assert!(!mailbox::reply(14, 1));
    for i in 0..MESSAGES as u64 { assert_eq!(server.inbox.take().unwrap()[0], 0x100 + i); }
}
#[test] fn a_missing_zero_or_mismatched_scheduled_task_can_neither_call_nor_answer() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for (calling, answering) in [(None, None), (Some((0, 10)), Some((0, 15))), (Some((301, 14)), Some((777, 10))), (Some((301, 0)), Some((777, 0)))] {
        let [client, _, server] = setup();
        running(client, 301); mailbox::call(15, 0x40, 0, 0, 0).unwrap(); server.inbox.take().unwrap();
        CALLING_TASK.with(|c| c.set(calling));
        assert_eq!(mailbox::call(15, 0x41, 0, 0, 0), Err(ERR_CAP_INVALID));
        CURRENT.with(|p| p.set(server)); CALLING_TASK.with(|c| c.set(answering));
        assert!(!mailbox::reply(10, 9));
        assert_eq!((server.inbox.waiting(), client.inbox.waiting(), WAKES.load(Ordering::Relaxed)), (0, 0, 1));
        // Nothing was spent: the real task still answers.
        running(server, 777); assert!(mailbox::reply(10, 9));
    }
}
#[test] fn back_to_back_answers_queue_in_order_and_a_full_queue_keeps_them_owed() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner()); let [client, _, server] = setup();
    running(client, 301);
    for _ in 0..REPLIES + 1 { mailbox::call(15, 0x40, 0, 0, 0).unwrap(); }
    running(server, 777);
    for i in 0..REPLIES as u64 { assert!(mailbox::reply(10, 0x100 + i)); }
    // No room: refused without overwriting, and the answer is still owed.
    for _ in 0..5 { assert!(!mailbox::reply(10, 0x999)); }
    assert_eq!(ANSWER_WAKES.load(Ordering::Relaxed), REPLIES);
    assert_eq!(client.inbox.take(), Some([1, 15, 0x100, 0, 0, 777]));
    assert!(mailbox::reply(10, 0x999), "room again: the retry lands at the tail");
    for i in 1..REPLIES as u64 { assert_eq!(client.inbox.take().unwrap()[2], 0x100 + i); }
    assert_eq!(client.inbox.take(), Some([1, 15, 0x999, 0, 0, 777]));
    assert!(!mailbox::reply(10, 1));
}
#[test] fn another_task_of_the_same_domain_answers_as_itself_without_rewriting_a_queued_answer() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner()); let [client, _, server] = setup();
    running(client, 301); for _ in 0..2 { mailbox::call(15, 0x40, 0, 0, 0).unwrap(); }
    running(server, 777); assert!(mailbox::reply(10, 0x100));
    running(server, 902); assert!(mailbox::reply(10, 0x200));
    assert_eq!(client.inbox.take(), Some([1, 15, 0x100, 0, 0, 777]));
    assert_eq!(client.inbox.take(), Some([1, 15, 0x200, 0, 0, 902]));
}
#[test] fn invalid_or_retired_targets_get_no_answer_and_no_wake() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner()); let [client, _, server] = setup();
    running(client, 301); mailbox::call(15, 0x40, 0, 0, 0).unwrap();
    running(server, 777);
    for target in [0, 1, 16, 31, 32, u32::MAX] { assert!(!mailbox::reply(target, 7)); }
    app_resources::RETIRED.store(10, Ordering::Release);
    assert!(!mailbox::reply(10, 7));
    app_resources::RETIRED.store(0, Ordering::Release);
    assert_eq!((client.inbox.waiting(), ANSWER_WAKES.load(Ordering::Relaxed)), (0, 0));
    assert!(mailbox::reply(10, 7), "the refusals spent nothing");
}
#[test] fn a_target_without_a_main_task_keeps_its_answer_and_no_wake_is_invented() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner()); let [client, _, server] = setup();
    running(client, 301); mailbox::call(15, 0x40, 0, 0, 0).unwrap();
    client.main_task.store(core::ptr::null_mut(), Ordering::Release);
    running(server, 777); assert!(mailbox::reply(10, 42));
    assert_eq!((client.inbox.take(), ANSWER_WAKES.load(Ordering::Relaxed)), (Some([1, 15, 42, 0, 0, 777]), 0));
}
#[test] fn a_kernel_event_comes_from_domain_zero_is_owed_nothing_and_wakes_once_accepted() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner()); let [_, _, server] = setup();
    assert!(mailbox::notify(server, 0x5E, [7, 8, 9]));
    assert_eq!((server.inbox.take(), WAKES.load(Ordering::Relaxed)), (Some([0x5E, 0, 7, 8, 9, 0]), 1));
    running(server, 777);
    assert!(!mailbox::reply(0, 1));
    for _ in 0..MESSAGES { assert!(mailbox::notify(server, 0x5E, [0; 3])); }
    let wakes = WAKES.load(Ordering::Relaxed);
    assert!(!mailbox::notify(server, 0x5E, [0; 3]), "full: refused");
    assert_eq!(WAKES.load(Ordering::Relaxed), wakes, "and no wake for an event that is not there");
}
#[test] fn concurrent_servers_answering_one_client_all_land_up_to_its_room_and_the_rest_stay_owed() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner()); let [client, _, _] = setup();
    const TOTAL: u32 = 9;
    let servers: Vec<_> = (20..20 + TOTAL).map(domain).collect();
    // The client calls every server three times (slot n names domain n).
    running(client, 301);
    for server in &servers { for _ in 0..3 { assert_eq!(mailbox::call(server.id, 0x40, 0, 0, 0), Ok(server.id)); } }
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(TOTAL as usize));
    let workers: Vec<_> = servers.iter().map(|&server| { let barrier = barrier.clone(); std::thread::spawn(move || {
        running(server, 500 + server.id); barrier.wait();
        (0..3).filter(|i| mailbox::reply(10, server.id as u64 * 10 + i)).count()
    }) }).collect();
    let sent: usize = workers.into_iter().map(|w| w.join().unwrap()).sum();
    assert_eq!(sent, REPLIES, "exactly the client's room was filled");
    let mut seen = Vec::new();
    while let Some(e) = client.inbox.take() { assert_eq!((e[0], e[5]), (1, 500 + e[1])); seen.push(e[2]); }
    assert_eq!(seen.len(), REPLIES);
    seen.sort(); seen.dedup(); assert_eq!(seen.len(), REPLIES, "no answer twice");
    // Every refused answer is still owed: with room, each server can send the rest.
    let rest: usize = servers.iter().map(|&server| { running(server, 500 + server.id); (0..3).filter(|_| mailbox::reply(10, 1)).count().min(3) }).sum::<usize>();
    assert_eq!(rest, (TOTAL as usize * 3 - REPLIES).min(REPLIES));
}
