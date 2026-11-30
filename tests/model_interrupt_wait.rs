// SPDX-License-Identifier: GPL-3.0-only
//! Execute the kernel's timer and interrupt wake paths with host stand-ins
//! for hardware, domain lookup, and the scheduler's wake and reschedule interfaces.
#![cfg(not(any(loom, kani)))]

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use ipc::messages::MessageType;

#[allow(dead_code)]
#[path = "../kernel/src/self_wait.rs"]
mod self_wait;

#[allow(dead_code)]
#[path = "../kernel/src/ipc_ring.rs"]
mod ipc_ring;

include!(concat!(env!("OUT_DIR"), "/interrupt_timer.rs"));
include!(concat!(env!("OUT_DIR"), "/register_irq_route.rs"));
include!(concat!(env!("OUT_DIR"), "/route_interrupt.rs"));
include!(concat!(env!("OUT_DIR"), "/wake_input_listener.rs"));

static INPUT_LISTENER: AtomicU32 = AtomicU32::new(0);
static VECTOR_OWNERS: [AtomicU32; 256] = [const { AtomicU32::new(0) }; 256];

static TICKS: AtomicU64 = AtomicU64::new(0);
static TIMER_TICK_LOG_BUDGET: AtomicU64 = AtomicU64::new(64);

type InterruptStackFrame = ();

macro_rules! serial_println {
    ($($argument:tt)*) => {{ let _ = format_args!($($argument)*); }};
}
use serial_println;

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Wake(u64),
    Reschedule,
    Eoi,
}

struct Machine {
    core: usize,
    phase: ipc::BootPhase,
    events: Vec<Event>,
}

thread_local! {
    static MACHINE: RefCell<Machine> = RefCell::new(Machine {
        core: 0,
        phase: ipc::BootPhase::Armed,
        events: Vec::new(),
    });
}

mod core_local {
    pub struct CoreLocal {
        pub core_id: usize,
    }

    impl CoreLocal {
        pub fn get() -> Self {
            super::MACHINE.with_borrow(|machine| Self {
                core_id: machine.core,
            })
        }
    }
}

mod ipc {
    use super::{ipc_ring::RingBuffer, scheduler::Task, MessageType};
    use std::{ptr, sync::atomic::AtomicPtr};

    pub mod messages {
        #[derive(Debug, PartialEq, Eq)]
        pub enum MessageType {
            HardwareInterrupt { vector: u8, data: u64 },
        }
    }

    pub struct Domain {
        pub main_task: AtomicPtr<Task>,
        pub message_ring: &'static RingBuffer<MessageType, 1>,
    }

    static MESSAGE_RING: RingBuffer<MessageType, 1> = RingBuffer::new();
    pub static DOMAIN: Domain = Domain {
        main_task: AtomicPtr::new(ptr::null_mut()),
        message_ring: &MESSAGE_RING,
    };

    pub const DOMAIN_ID: u32 = 31;
    pub struct DomainRegistry;
    pub static DOMAIN_REGISTRY: DomainRegistry = DomainRegistry;

    impl DomainRegistry {
        pub fn get(&self, id: u32) -> Option<&Domain> {
            (id == DOMAIN_ID).then_some(&DOMAIN)
        }
    }

    #[derive(Clone, Copy)]
    pub enum BootPhase {
        Armed,
        SchedulerRunning,
    }

    pub struct BootController;
    pub static BOOT_CONTROLLER: BootController = BootController;

    impl BootController {
        pub unsafe fn phase(&self) -> BootPhase {
            super::MACHINE.with_borrow(|machine| machine.phase)
        }
    }
}

mod scheduler {
    use super::{self_wait, AtomicU64, Event, Ordering, MACHINE};

    pub struct Task {
        pub id: u64,
        pub wait_deadline: self_wait::Deadline,
    }

    impl Task {
        pub fn new(id: u64) -> Self {
            Self {
                id,
                wait_deadline: self_wait::Deadline::new(),
            }
        }
    }

    pub static SELF_WAIT_TASKS: self_wait::BootInventory<Task, 2> = self_wait::BootInventory::new();
    static TIMER_WAKES: AtomicU64 = AtomicU64::new(0);
    static TASK_WAKES: () = ();

    include!(concat!(env!("OUT_DIR"), "/poll_self_wait_deadlines.rs"));
    include!(concat!(env!("OUT_DIR"), "/unpark_thread.rs"));

    // Log sampling does not participate in the deadline or wake decision.
    fn self_wait_sample(_: u64, _: &(), _: u64) -> (bool, u64) {
        (false, 0)
    }

    fn wake_owned_thread(task: *mut Task) {
        let id = unsafe { (*task).id };
        MACHINE.with_borrow_mut(|machine| machine.events.push(Event::Wake(id)));
    }

    pub fn poll_paging_exit_notifications() {}
    pub fn report_latency() {}
}

mod console {
    pub fn tick() {}
}
mod hotplug {
    pub fn tick(_: u64) {}
}
mod program_workers {
    pub fn poll(_: u64) {}
}
mod program_records {
    pub fn poll(_: u64) {}
}
mod smp {
    pub fn guest_core() -> usize {
        1
    }
}

unsafe fn send_eoi() {
    MACHINE.with_borrow_mut(|machine| machine.events.push(Event::Eoi));
}

fn reschedule(_: &mut InterruptStackFrame) {
    MACHINE.with_borrow_mut(|machine| machine.events.push(Event::Reschedule));
    unsafe { send_eoi() }
}

fn tick(core: usize, phase: ipc::BootPhase) -> Vec<Event> {
    MACHINE.with_borrow_mut(|machine| {
        machine.core = core;
        machine.phase = phase;
    });
    timer_interrupt_handler(&mut ());
    take_events()
}

fn take_events() -> Vec<Event> {
    MACHINE.with_borrow_mut(|machine| std::mem::take(&mut machine.events))
}

// One test drives the handler serially because it contains BOOT diagnostic
// counters implemented as static mut. The tested clock is the machine clock.
#[test]
fn only_core_zero_polls_deadlines_after_boot_using_the_incremented_clock() {
    use ipc::BootPhase::{Armed, SchedulerRunning};
    use scheduler::{Task, SELF_WAIT_TASKS};
    use Event::{Eoi, Reschedule, Wake};

    let early = Box::leak(Box::new(Task::new(11)));
    let later = Box::leak(Box::new(Task::new(12)));
    assert!(SELF_WAIT_TASKS.register(0, early));
    assert!(SELF_WAIT_TASKS.register(1, later));
    assert!(SELF_WAIT_TASKS.seal());

    // A due deadline still cannot run on a pre-scheduler interrupt.
    assert_eq!(early.wait_deadline.arm(0, 1), Some(1));
    assert_eq!(tick(1, Armed), [Eoi]);
    assert_eq!(TICKS.load(Ordering::Relaxed), 0);
    assert_eq!(tick(0, Armed), [Eoi]);
    let now = TICKS.load(Ordering::Relaxed);
    assert_eq!(now, 1);
    assert_eq!(later.wait_deadline.arm(now, 2), Some(3));

    // A secondary core cannot claim even an already due deadline.
    assert_eq!(tick(1, SchedulerRunning), [Reschedule, Eoi]);
    assert_eq!(TICKS.load(Ordering::Relaxed), 1);
    assert_eq!(tick(0, SchedulerRunning), [Wake(11), Reschedule, Eoi]);
    assert_eq!(TICKS.load(Ordering::Relaxed), 2);
    assert_eq!(tick(1, SchedulerRunning), [Reschedule, Eoi]);
    assert_eq!(tick(0, SchedulerRunning), [Wake(12), Reschedule, Eoi]);
    assert_eq!(tick(1, SchedulerRunning), [Reschedule, Eoi]);
    assert_eq!(tick(0, SchedulerRunning), [Reschedule, Eoi]);
    assert_eq!(TICKS.load(Ordering::Relaxed), 4);
}

#[test]
fn irq_and_input_wakes_resolve_only_the_configured_main_task() {
    use ipc::{DOMAIN, DOMAIN_ID};
    use Event::{Eoi, Wake};

    const VECTOR: u8 = 0x28;
    let ring = DOMAIN.message_ring;
    let task = Box::leak(Box::new(scheduler::Task::new(21)));

    route_interrupt(VECTOR);
    assert_eq!(take_events(), [Eoi]);
    register_irq_route(VECTOR, DOMAIN_ID + 1);
    route_interrupt(VECTOR);
    assert_eq!(take_events(), [Eoi]);
    assert_eq!(ring.dequeue(), None);

    // A registered domain can receive a message before it has any main task.
    register_irq_route(VECTOR, DOMAIN_ID);
    route_interrupt(VECTOR);
    assert_eq!(take_events(), [Eoi]);
    assert_eq!(
        ring.dequeue(),
        Some(MessageType::HardwareInterrupt {
            vector: VECTOR,
            data: 0
        })
    );

    DOMAIN.main_task.store(task, Ordering::Release);
    assert_eq!(task.wait_deadline.arm(0, 1), Some(1));
    route_interrupt(VECTOR);
    assert_eq!(take_events(), [Wake(21), Eoi]);
    assert_eq!(task.wait_deadline.take_due(1), None);

    // A full ring retains the earlier message and still wakes the receiver.
    const NEXT_VECTOR: u8 = VECTOR + 1;
    register_irq_route(NEXT_VECTOR, DOMAIN_ID);
    route_interrupt(NEXT_VECTOR);
    assert_eq!(take_events(), [Wake(21), Eoi]);
    assert_eq!(
        ring.dequeue(),
        Some(MessageType::HardwareInterrupt {
            vector: VECTOR,
            data: 0
        })
    );
    assert_eq!(ring.dequeue(), None);

    wake_input_listener();
    assert!(take_events().is_empty());
    INPUT_LISTENER.store(DOMAIN_ID + 1, Ordering::Relaxed);
    wake_input_listener();
    assert!(take_events().is_empty());
    INPUT_LISTENER.store(DOMAIN_ID, Ordering::Relaxed);
    assert_eq!(task.wait_deadline.arm(0, 1), Some(1));
    wake_input_listener();
    assert_eq!(take_events(), [Wake(21)]);
    assert_eq!(task.wait_deadline.take_due(1), None);
    assert_eq!(ring.dequeue(), None);
}
