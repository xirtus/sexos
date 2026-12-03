use core::sync::atomic::{AtomicBool, AtomicU32, Ordering, AtomicPtr, AtomicU64};
use crate::capability::ProtectionDomain;
use crate::serial_println;
use core::ptr;

/// The execution state of a vThread (Task).
#[repr(C)]
pub struct TaskContext {
    pub r15: u64, pub r14: u64, pub r13: u64, pub r12: u64,
    pub r11: u64, pub r10: u64, pub r9: u64, pub r8: u64,
    pub rdi: u64, pub rsi: u64, pub rbp: u64, pub rdx: u64,
    pub rcx: u64, pub rbx: u64, pub rax: u64,
    pub dummy_error_code: u64,
    pub pkru: u64,
    pub pd_id: u64,
    pub rip: u64, pub cs: u64, pub rflags: u64, pub rsp: u64, pub ss: u64,
    pub pd_ptr: *const ProtectionDomain,
    pub kstack_top: u64,
    /// The task's thread pointer (FS base), loaded on every switch to it. Programs
    /// set it with `program_threads::TLS`; user code cannot change it otherwise.
    pub fs_base: u64,
    /// The task's gate-area index, loaded into IA32_TSC_AUX while gates are on
    /// (crate::gate). 0 = no area.
    pub gate_aux: u64,
}

const _: () = assert!(core::mem::offset_of!(TaskContext, kstack_top) == 0xC0);
const _: () = assert!(core::mem::offset_of!(TaskContext, fs_base) == 0xC8);
const _: () = assert!(core::mem::offset_of!(TaskContext, gate_aux) == 0xD0);

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Ready = 0,
    Running = 1,
    Blocked = 2,
    Exited = 3,
}

pub const STATE_READY: u32 = 0;
pub const STATE_RUNNING: u32 = 1;
pub const STATE_BLOCKED: u32 = 2;

#[path = "task_ownership.rs"]
pub mod task_ownership;
#[path = "fault_transaction.rs"]
pub mod fault_transaction;
#[path = "task_exit.rs"]
pub mod task_exit;
#[path = "self_wait.rs"]
pub mod self_wait;
#[path = "scheduler_deadline.rs"]
pub mod deadline;
#[path = "scheduler_balance.rs"]
pub mod balance;
#[path = "scheduler_pair.rs"]
pub mod pair;
pub use pair::wake_answer;
// Main-task addresses are registered once by BOOT, never from a syscall.
static SELF_WAIT_TASKS:self_wait::BootInventory<Task,{self_wait::BOOT_MAIN_CAPACITY}>=self_wait::BootInventory::new();
static TIMED_PARKS:AtomicU64=AtomicU64::new(0);
static TIMER_WAKES:AtomicU64=AtomicU64::new(0);
// Per-task sampling: each BOOT task (id < 64) logs its first SELF_WAIT_TASK_FIRST
// parks and expiries, then its powers of two, besides the global samples. A busy
// neighbour can no longer crowd one task's records out of the log.
const SELF_WAIT_TASK_FIRST:u32=32;
static TASK_PARKS:[AtomicU32;64]=[const{AtomicU32::new(0)};64];
static TASK_WAKES:[AtomicU32;64]=[const{AtomicU32::new(0)};64];
fn self_wait_sample(global:u64,per_task:&[AtomicU32;64],task:u32)->(bool,u32){
    let own=match per_task.get(task as usize){Some(slot)=>slot.fetch_add(1,Ordering::Relaxed).saturating_add(1),None=>0};
    (global<=4||global.is_power_of_two()||(own!=0&&(own<=SELF_WAIT_TASK_FIRST||own.is_power_of_two())),own)
}
pub use task_exit::{register_paging_exit_watch, validate_dead_target, acknowledge_dead_cleanup, poll_paging_exit_notifications};
use task_ownership::{Admission, ParkResult, TaskOwnership, WakeResult};

/// Phase 1 scheduler ownership decision.
/// NoRunnable explicitly preserves current_task/current_pd; it must not be
/// treated as a switch.
pub enum ScheduleDecision {
    Switch {
        old: *mut TaskContext,
        next: *const TaskContext,
    },
    NoRunnable,
}

pub struct InitArg {
    pub display_lease: crate::capability::DisplayHardwareLease,
}

/// A vThread (Task) in the SASOS model.
pub struct Task {
    pub id: u32,
    pub context: TaskContext,
    pub state: TaskOwnership,
    pub fault: fault_transaction::FaultSlot,
    pub kstack_top: u64,
    pub kstack_bytes: u64,
    pub(crate) ext_init: Option<InitArg>,
    resume_observation_pending: AtomicBool,
    pub(crate) wait_deadline: self_wait::Deadline,
    /// x87/SSE registers while the task is off-core (see crate::fpu). Its own heap
    /// block, so a Task stays small wherever it is built or copied (#427).
    fpu: alloc::boxed::Box<crate::fpu::FpuState>,
    /// The core this task runs on, when not its domain's (a program's workers);
    /// u32::MAX means `smp::home_core` of its domain.
    pub home: AtomicU32,
    /// When the task was last made runnable (TSC), for wake-to-run latency.
    woken_at: AtomicU64,
    /// It sleeps in syscall 102/103: its first inbox event goes into its registers
    /// when it next runs (`ipc::recv::deliver`).
    pub(crate) deliver: AtomicBool,
    /// Deadline class (`deadline`): own period and any IPC-donated tighter period (us).
    pub deadline: deadline::TaskDeadline,
    /// IPC v2 endpoint/notification state (`ipc_v2::syscall`).
    pub(crate) ipc_v2: crate::ipc_v2::syscall::TaskIpc,
}

static FPU_INIT: crate::fpu::FpuState = crate::fpu::FpuState::INIT;
/// A reset save area, copied straight into the heap: never a temporary on the stack.
fn fresh_fpu() -> alloc::boxed::Box<crate::fpu::FpuState> {
    let mut b = alloc::boxed::Box::<crate::fpu::FpuState>::new_uninit();
    unsafe { ptr::copy_nonoverlapping(&FPU_INIT, b.as_mut_ptr(), 1); b.assume_init() }
}
static GUARDED_STACKS: AtomicU32 = AtomicU32::new(0);
/// A zeroed kernel stack (never freed) with an unmapped page below it: an overflow
/// faults into the double-fault IST instead of writing over its heap neighbour.
/// Returns the top. The guard is skipped where the heap is not mapped by 4 KiB leaves.
fn guarded_kernel_stack(bytes: usize) -> u64 {
    let layout = core::alloc::Layout::from_size_align(bytes + 4096, 4096).expect("KSTACK_LAYOUT");
    let base = unsafe { alloc::alloc::alloc_zeroed(layout) } as u64;
    assert!(base != 0, "KSTACK_OUT_OF_MEMORY");
    if let Some(leaf) = crate::boot_memory::existing_leaf_address(base) {
        unsafe { ptr::write_volatile(leaf as *mut u64, ptr::read_volatile(leaf as *const u64) & !1); }
        x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(base));
        if GUARDED_STACKS.fetch_add(1, Ordering::Relaxed) == 0 { serial_println!("[kstack.guard] first={:#x} bytes={}", base, bytes); }
    }
    base + 4096 + bytes as u64
}

impl Task {
    pub fn new(id: u32, entry_point: u64, stack_top: u64, pd: &ProtectionDomain, is_user: bool) -> Self {
        Self::with_kernel_stack(id, entry_point, stack_top, pd, is_user, 65536)
    }

    pub fn with_kernel_stack(id: u32, entry_point: u64, stack_top: u64, pd: &ProtectionDomain, is_user: bool, kstack_bytes: usize) -> Self {
        let pkru = pd.current_pkru_mask.load(Ordering::SeqCst);
        let selectors = crate::gdt::get_selectors();

        let (cs, ss, rflags) = if is_user {
            (0x2Bu64, 0x23u64, 0x202u64)  // CS=index5|RPL3, SS=index4|RPL3
        } else {
            (selectors.kernel_cs.0 as u64, selectors.kernel_ss.0 as u64, 0x202u64)
        };

        Self::on_stack(id, entry_point, stack_top, pd, (cs, ss, rflags), guarded_kernel_stack(kstack_bytes), kstack_bytes, fresh_fpu())
    }

    /// The one place a task's state is made: a new task, and every new run of a dead one
    /// (`rearm`), which keeps only its kernel stack and FPU block. A field added to `Task`
    /// is therefore reset on a restart without anyone remembering to (K2d).
    fn on_stack(id: u32, entry_point: u64, stack_top: u64, pd: &ProtectionDomain, (cs, ss, rflags): (u64, u64, u64),
                kstack_alloc_top: u64, kstack_bytes: usize, fpu: alloc::boxed::Box<crate::fpu::FpuState>) -> Self {
        let pkru = pd.current_pkru_mask.load(Ordering::SeqCst);
        // Pre-seed kstack with IRETQ frame + Dummy Error + GPR zeros.
        // Layout low→high: [r15=0..rax=0][dummy=0][RIP][CS][RFLAGS][RSP][SS]
        let forged_ksp = unsafe {
            let mut ksp = kstack_alloc_top as *mut u64;
            ksp = ksp.sub(1); *ksp = ss;
            ksp = ksp.sub(1); *ksp = stack_top;
            ksp = ksp.sub(1); *ksp = rflags;
            ksp = ksp.sub(1); *ksp = cs;
            ksp = ksp.sub(1); *ksp = entry_point;
            ksp = ksp.sub(1); *ksp = 0; // dummy error code
            for _ in 0..15 { ksp = ksp.sub(1); *ksp = 0; } // rax..r15 zeros
            ksp as u64
        };

        let context = TaskContext {
            r15: 0, r14: 0, r13: 0, r12: 0, r11: 0, r10: 0, r9: 0, r8: 0,
            rdi: 0, rsi: 0, rbp: 0, rdx: 0, rcx: 0, rbx: 0, rax: 0,
            dummy_error_code: 0,
            pkru: pkru as u64,
            pd_id: pd.id as u64,
            rip: entry_point,
            cs,
            rflags,
            rsp: stack_top,
            ss,
            pd_ptr: pd as *const _,
            kstack_top: forged_ksp,  // active ksp; switch_to saves/loads here
            fs_base: 0,
            gate_aux: 0,
        };

        Self {
            id,
            context,
            state: TaskOwnership::new(),
            fault: fault_transaction::FaultSlot::new(),
            kstack_top: kstack_alloc_top,  // initial alloc top (for TSS RSP0)
            kstack_bytes: kstack_bytes as u64,
            ext_init: None,
            resume_observation_pending: AtomicBool::new(false),
            wait_deadline:self_wait::Deadline::new(),
            fpu,
            home: AtomicU32::new(u32::MAX),
            woken_at: AtomicU64::new(0),
            deliver: AtomicBool::new(false),
            ipc_v2: crate::ipc_v2::syscall::TaskIpc::new(),
            deadline: deadline::TaskDeadline::new(deadline::default_period_us(pd.id as u64)),
        }
    }
}

impl Task {
    /// A dead task's control block and kernel stack start one new run. Only for a
    /// task proven Dead with no owning core: nothing else can hold it running.
    pub fn rearm(&mut self, id: u32, entry: u64, stack_top: u64, pd: &ProtectionDomain) {
        // Enter as if called: RSP = 8 mod 16, which code built with SSE assumes when it
        // keeps 16-byte values on the stack. Idempotent, so a top read back from a
        // context gives the same entry RSP.
        let stack_top = ((stack_top - 8) & !0xF) + 8;
        let pd_ptr = self.context.pd_ptr;
        // Detach any IPC v2 wait queues or unanswered reply cap held by the dead run
        // before resetting Task fields so no client hangs and no stale pointer remains.
        crate::ipc_v2::syscall::teardown_task(self as *mut Task, sex_pdx::endpoint::E_RESTARTED);
        // Every field comes from the constructor; only the kernel stack, the FPU block
        // (reset below) and the first-run argument carry over.
        unsafe {
            let old = ptr::read(self);
            let Task { kstack_top, kstack_bytes, fpu, ext_init, .. } = old;
            let mut fresh = Task::on_stack(id, entry, stack_top, pd, (0x2B, 0x23, 0x202), kstack_top, kstack_bytes as usize, fpu);
            fresh.context.pd_ptr = pd_ptr;
            fresh.ext_init = ext_init;
            ptr::write(self, fresh);
        }
        // A new run starts with fresh registers, never the last run's.
        unsafe { ptr::copy_nonoverlapping(&FPU_INIT, &mut *self.fpu, 1); }
        let me = self as *mut Task;
        for loaded in FPU_LOADED.iter() {
            let _ = loaded.compare_exchange(me, ptr::null_mut(), Ordering::AcqRel, Ordering::Acquire);
        }
        // A core's handoff slot still naming the last run lives outside the task: with
        // custody reset, a stale slot would run this task's kernel stack a second time
        // (the soak's ret-to-0 after a service restart).
        let purged = purge_handoff_for_task(me);
        if purged != 0 { serial_println!("[task.rearm.purged] task={} handoffs={}", id, purged); }
    }
}

/// Removes any stale handoff slot across all cores pointing to `task`.
/// If `task` was still `Queued` with `EXITED`, retires its token to `Dead`
/// so custody never wedges. Returns how many handoff slots were cleared.
pub fn purge_handoff_for_task(task: *mut Task) -> usize {
    if task.is_null() { return 0; }
    let mut purged = 0;
    for sched in SCHEDULERS.iter() {
        if sched.handoff.compare_exchange(task, ptr::null_mut(), Ordering::AcqRel, Ordering::Acquire).is_ok() {
            purged += 1;
            let state = unsafe { (*task).state.snapshot() };
            if state.exited && state.phase == task_ownership::Phase::Queued {
                let _ = unsafe { (*task).state.begin_dispatch(sched.core_id) };
            }
        }
    }
    purged
}

/// Removes any stale handoff slot across all cores pointing to any task belonging
/// to protection domain `pd_id`. Returns how many handoff slots were cleared.
pub fn purge_handoff_for_pd(pd_id: u32) -> usize {
    if pd_id == 0 { return 0; }
    let mut purged = 0;
    for sched in SCHEDULERS.iter() {
        let task = sched.handoff.load(Ordering::Acquire);
        if task.is_null() { continue; }
        let addr = task as usize;
        if addr < crate::HEAP_START || addr >= crate::HEAP_START + crate::HEAP_SIZE { continue; }
        if unsafe { (*task).context.pd_id } == pd_id as u64 {
            if sched.handoff.compare_exchange(task, ptr::null_mut(), Ordering::AcqRel, Ordering::Acquire).is_ok() {
                purged += 1;
                let state = unsafe { (*task).state.snapshot() };
                if state.exited && state.phase == task_ownership::Phase::Queued {
                    let _ = unsafe { (*task).state.begin_dispatch(sched.core_id) };
                }
            }
        }
    }
    purged
}

/// For a kernel fault report: this core's current task (id, custody snapshot) and the
/// outgoing task a switch has not yet finished with.
pub fn fault_report(core: usize) -> (u32, Option<task_ownership::Snapshot>, *mut Task, *mut Task) {
    let sched = &SCHEDULERS[core];
    let (cur, out) = (sched.current_task.load(Ordering::Acquire), sched.pending_outgoing.load(Ordering::Acquire));
    if cur.is_null() { return (0, None, cur, out); }
    unsafe { ((*cur).id, Some((*cur).state.snapshot()), cur, out) }
}
/// Per core, the last 16 switches: task, saved frame, and that frame's rip and cs<<32|rflags.
static SWITCHES: [[[AtomicU64; 4]; 16]; 128] = [const { [const { [const { AtomicU64::new(0) }; 4] }; 16] }; 128];
static SWITCH_AT: [AtomicU32; 128] = [const { AtomicU32::new(0) }; 128];
unsafe fn note_switch(core: usize, next: &Task) {
    let f = next.context.kstack_top as *const u64;
    let Some([rip, cs, flags]) = (!f.is_null()).then(|| unsafe { [*f.add(16), *f.add(17), *f.add(18)] }) else { return };
    for (s, v) in SWITCHES[core][SWITCH_AT[core].fetch_add(1, Ordering::Relaxed) as usize % 16].iter().zip([next.id as u64, f as u64, rip, cs << 32 | flags & 0xFFFF_FFFF]) { s.store(v, Ordering::Relaxed); }
    if rip == 0 { print_switches(core); panic!("SWITCH_TO_NULL_RIP task={} frame={:p}", next.id, f); }
}
/// The core's recent switches, oldest first, for a kernel fault report.
pub fn print_switches(core: usize) {
    let end = SWITCH_AT[core].load(Ordering::Relaxed) as usize;
    for (i, w) in (end.saturating_sub(16)..end).map(|i| (i, SWITCHES[core][i % 16].each_ref().map(|a| a.load(Ordering::Relaxed)))) { serial_println!("KERNEL SWITCH: core={} n={} task={} frame={:#x} rip={:#x} cs={:#x} rflags={:#x}", core, i, w[0], w[1], w[2], w[3] >> 32, w[3] & 0xFFFF_FFFF); }
}

/// Per core: the task whose x87/SSE registers are in the core right now, if any.
/// Saving the outgoing task clears it; loading the incoming one sets it.
static FPU_LOADED: [AtomicPtr<Task>; 128] = [const { AtomicPtr::new(ptr::null_mut()) }; 128];

pub const QUEUE_SIZE: usize = 512;
// Host-tested independently of the privileged context-switch assembly.
#[path = "scheduler_queue.rs"]
pub mod scheduler_queue;
pub type WorkStealingQueue = scheduler_queue::BoundedQueue<Task, QUEUE_SIZE>;
/// Latency classes. Interactive tasks (input, display, the desktop) run ahead of
/// everything else queued on their core, so a key press or a frame never waits behind
/// disk work or a busy program. A streak limit keeps them from starving the rest.
pub const CLASS_INTERACTIVE: usize = 0;
pub const CLASS_NORMAL: usize = 1;
/// sexdisplay, silk-shell, sexinput, sexusb, silkbar. Sound (sexbell) stays normal:
/// its device ring covers a scheduling delay, and it needs a deadline class instead.
const INTERACTIVE_DOMAINS: [u64; 5] = [1, 3, 4, 5, 6];
/// Mechanism-only priority hint: one domain nominated by an interactive domain (e.g.
/// silk-shell's focused window) receives interactive class, bounded by URGENT_STREAK.
static PRIORITY_HINT_DOMAIN: AtomicU64 = AtomicU64::new(0);
pub fn class_of(pd: u64) -> usize {
    if INTERACTIVE_DOMAINS.contains(&pd)
        || (pd != 0 && pd == PRIORITY_HINT_DOMAIN.load(Ordering::Relaxed))
    {
        CLASS_INTERACTIVE
    } else {
        CLASS_NORMAL
    }
}
/// Interactive tasks may run this many times in a row ahead of a waiting normal one.
const URGENT_STREAK: u32 = 16;
/// An interactive task whose time ran out keeps its class this many turns in a row,
/// then waits behind the normal queue once: a long repaint gets most of its core, and
/// services still get a fair share while the desktop draws (boot, busy screens).
const SLICED_KEEP: u32 = 4;
pub type UrgentQueue = scheduler_queue::BoundedQueue<Task, 64>;
/// Wake-to-run latency per class: wakes, total and worst TSC cycles, and a histogram
/// by powers of two from 1024 cycles (bucket i holds waits below 1024 << i).
static LATENCY: [[AtomicU64; 3]; 2] = [const { [const { AtomicU64::new(0) }; 3] }; 2];
const BUCKETS: usize = 24;
static HISTOGRAM: [[AtomicU64; BUCKETS]; 2] = [const { [const { AtomicU64::new(0) }; BUCKETS] }; 2];
fn note_latency(task: &Task) {
    let woken = task.woken_at.swap(0, Ordering::Relaxed);
    if woken == 0 { return; }
    let cycles = unsafe { core::arch::x86_64::_rdtsc() }.wrapping_sub(woken);
    if cycles > 1 << 40 { return; }
    let class = class_of(task.context.pd_id);
    let [count, total, worst] = &LATENCY[class];
    let bucket = ((64 - (cycles >> 10).leading_zeros()) as usize).min(BUCKETS - 1);
    HISTOGRAM[class][bucket].fetch_add(1, Ordering::Relaxed);
    count.fetch_add(1, Ordering::Relaxed);
    total.fetch_add(cycles, Ordering::Relaxed);
    worst.fetch_max(cycles, Ordering::Relaxed);
}
/// Logs the latency counters; the timekeeper calls it every couple of seconds.
pub fn report_latency() {
    let donated = DONATIONS.load(Ordering::Relaxed);
    let dl_donated = DEADLINE_DONATIONS.load(Ordering::Relaxed);
    if donated != 0 || dl_donated != 0 { serial_println!("[sched.donation] wakes={} deadline={}", donated, dl_donated); }
    for class in [CLASS_INTERACTIVE, CLASS_NORMAL] {
        let [count, total, worst] = &LATENCY[class];
        let n = count.load(Ordering::Relaxed);
        if n == 0 { continue; }
        let mut hist = [0u64; BUCKETS];
        for (i, b) in HISTOGRAM[class].iter().enumerate() { hist[i] = b.load(Ordering::Relaxed); }
        serial_println!("[sched.latency] class={} wakes={} avg_cycles={} max_cycles={} preemptions={} hist={:?}",
            ["interactive", "normal"][class], n, total.load(Ordering::Relaxed) / n, worst.load(Ordering::Relaxed), PREEMPTIONS.load(Ordering::Relaxed), hist);
    }
    let mut loads = [balance::CoreLoad::IDLE; 128];
    let snap = core_loads(&mut loads);
    if snap.len() > 1 {
        let total: u32 = snap.iter().map(|c| c.runnable as u32).sum();
        let dl_cores: u32 = snap.iter().map(|c| c.has_deadline as u32).sum();
        serial_println!("[sched.balance] cores={} runnable={} dl_cores={} wake0={} victim0={:?}",
            snap.len(), total, dl_cores, balance::pick_wake_core(0, snap), balance::pick_steal_victim(0, snap));
    }
}

/// Fills `out` with per-core load snapshots for the currently online cores.
pub fn core_loads<'a>(out: &'a mut [balance::CoreLoad]) -> &'a [balance::CoreLoad] {
    let n = (crate::smp::ONLINE.load(Ordering::Acquire) as usize).min(SCHEDULERS.len()).min(out.len());
    for (i, slot) in out[..n].iter_mut().enumerate() { *slot = SCHEDULERS[i].core_load(); }
    &out[..n]
}

/// Recommends a wake target core for `home` from live per-core load snapshots.
pub fn pick_wake_core(home: u32) -> u32 {
    let mut loads = [balance::CoreLoad::IDLE; 128];
    balance::pick_wake_core(home as usize, core_loads(&mut loads)) as u32
}

/// Recommends a steal victim core for idle core `me` from live per-core load snapshots.
pub fn pick_steal_victim(me: u32) -> Option<u32> {
    let mut loads = [balance::CoreLoad::IDLE; 128];
    balance::pick_steal_victim(me as usize, core_loads(&mut loads)).map(|c| c as u32)
}

pub struct Scheduler {
    pub runqueue: WorkStealingQueue,
    /// Interactive tasks, taken ahead of `runqueue` (see `class_of`).
    pub urgent: UrgentQueue,
    urgent_streak: AtomicU32,
    pub current_task: AtomicPtr<Task>,
    pending_outgoing: AtomicPtr<Task>,
    retry_cursor: AtomicU32,
    ran_task: AtomicBool,
    /// The partner of a call or reply made by a task that waits right after: it runs
    /// next, ahead of the queue, so a round trip is two switches and no queue wait.
    handoff: AtomicPtr<Task>,
    handoff_streak: AtomicU32,
    /// Set by a call-and-wait or reply-and-wait for the wake it causes.
    handoff_armed: AtomicBool,
    /// The wake being admitted answers a call from an interactive task (`unpark_for_call`).
    donating: AtomicBool,
    /// This switch is a handoff, so it skips housekeeping (see `tick`).
    lean: AtomicBool,
    /// The next `tick` skips housekeeping: a task waits on its partner (102/103).
    lean_next: AtomicBool,
    /// The outgoing task's time ran out (timer or preemption), as opposed to a yield.
    sliced: AtomicBool,
    /// Turns an interactive task kept its class after its time ran out since a normal
    /// task last ran here (see `SLICED_KEEP`).
    kept: AtomicU32,
    /// Deadline tasks waiting here, earliest first, and their share of this core.
    deadline: deadline::DeadlineSet<Task>,
    budget: deadline::Budget,
    pub core_id: u32,
}
/// Partners may take turns ahead of the queue this many times in a row; then
/// everything queued gets its turn first.
const HANDOFF_STREAK: u32 = 8;
pub static HANDOFFS: AtomicU64 = AtomicU64::new(0);
/// Normal tasks that gave way early to a woken interactive one.
pub static PREEMPTIONS: AtomicU64 = AtomicU64::new(0);
/// Wakes that had to reach a parked task's own core.
pub static REMOTE_RESUMES: AtomicU64 = AtomicU64::new(0);

static SCHED_NO_RUNNABLE_LOG_BUDGET: AtomicU64 = AtomicU64::new(16);
static FIRST_SCHEDULE_LOGGED: AtomicU64 = AtomicU64::new(0);
static SCHED_TICK_ENTER_LOG_BUDGET: AtomicU64 = AtomicU64::new(32);
static SCHED_PICK_NEXT_LOG_BUDGET: AtomicU64 = AtomicU64::new(32);
static TASK_LIFECYCLE_LOG_BUDGET: AtomicU64 = AtomicU64::new(128);
// PERF_LOG_NOISE_ABLATION_V1: first 4 per-event lines, then power-of-two summaries.
static SCHED_YIELD_SAVED_COUNT: AtomicU64 = AtomicU64::new(0);

impl Scheduler {
    pub const fn new(core_id: u32) -> Self {
        Self {
            runqueue: WorkStealingQueue::new(),
            urgent: UrgentQueue::new(),
            urgent_streak: AtomicU32::new(0),
            current_task: AtomicPtr::new(ptr::null_mut()),
            pending_outgoing: AtomicPtr::new(ptr::null_mut()),
            retry_cursor: AtomicU32::new(0),
            ran_task: AtomicBool::new(false),
            handoff: AtomicPtr::new(ptr::null_mut()),
            handoff_streak: AtomicU32::new(0),
            handoff_armed: AtomicBool::new(false),
            donating: AtomicBool::new(false),
            lean: AtomicBool::new(false),
            lean_next: AtomicBool::new(false),
            sliced: AtomicBool::new(false),
            kept: AtomicU32::new(0),
            deadline: deadline::DeadlineSet::new(),
            budget: deadline::Budget::new(),
            core_id,
        }
    }

    pub fn tick(&self) -> ScheduleDecision {
        // A call's partner runs at once: housekeeping waits for an ordinary turn, at most
        // HANDOFF_STREAK switches away (and core 0's timer polls every tick anyway).
        let lean = self.lean_next.swap(false, Ordering::Relaxed)
            || (!self.handoff.load(Ordering::Acquire).is_null() && self.handoff_streak.load(Ordering::Relaxed) < HANDOFF_STREAK);
        self.lean.store(lean, Ordering::Relaxed);
        if !lean { poll_paging_exit_notifications(); }
        if SCHED_TICK_ENTER_LOG_BUDGET.load(Ordering::Relaxed) != 0
            && SCHED_TICK_ENTER_LOG_BUDGET
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| v.checked_sub(1))
                .is_ok()
        {
            let b = self.runqueue.bottom.load(Ordering::Acquire);
            let t = self.runqueue.top.load(Ordering::Acquire);
            serial_println!(
                "scheduler.tick.enter core={} phase={} rq_depth={}",
                self.core_id,
                unsafe { crate::ipc::BOOT_CONTROLLER.phase() as u8 },
                b.wrapping_sub(t)
            );
        }
        // Enforce hard execution gate
        assert!(
            unsafe { crate::ipc::BOOT_CONTROLLER.phase() as u8 } >= crate::ipc::BootPhase::SchedulerRunning as u8,
            "SCHEDULER_RUNNING_VIOLATION"
        );

        // Boot Strap Gate
        assert!(
            crate::core_local::INITIALIZED.load(Ordering::Acquire) == true,
            "SCHEDULER_BOOTSTRAP_VIOLATION"
        );

        // Retained Detached custody survives Full/Contended admission. Scan a
        // bounded slice of the existing task inventory; Constructed never enters.
        if !lean { self.retry_admission(); }
        // Deadline work first while it is within its share of this core, else last.
        let early = !self.budget.exhausted();
        let next_task = if early { self.deadline.take() } else { ptr::null_mut() };
        let next_task = if next_task.is_null() { self.take_handoff() } else { next_task };
        let next_task = if next_task.is_null() { self.take_queued() } else { next_task };
        let next_task = if next_task.is_null() && !early { self.deadline.take() } else { next_task };
        let next_task = if next_task.is_null() { self.attempt_steal() } else { next_task };
        // SCHEDULER_TICK_PD8_PF_FLAKE_V1: reject corrupt steal results before
        // they reach set_pd/switch_to. A clobbered Task (heap overwrite of a
        // live Task struct) or a stale/garbage queue slot shows up as an
        // out-of-heap pointer, a NULL context.pd_ptr, or an absurd pd_id.
        // Drain-and-retry rather than give up: a corrupt entry can sit AHEAD
        // of runnable tasks in the queue, and callers like yield_and_switch
        // park permanently on a None result (timer ticks skip kernel mode),
        // so returning None with runnable tasks still queued deadlocks
        // userland. Bounded by QUEUE_SIZE so a fully-corrupt queue cannot
        // spin forever. The marker payload identifies the injection path
        // (out_of_heap = queue slot corruption; corrupt_task = overwrite of
        // Task memory itself).
        let mut next_task = next_task;
        let mut reject_guard = 0usize;
        while !next_task.is_null() {
            let addr = next_task as usize;
            let corrupt = if addr < crate::HEAP_START || addr >= crate::HEAP_START + crate::HEAP_SIZE {
                serial_println!("[sched.steal.reject] ptr={:#x} reason=out_of_heap", addr as u64);
                true
            } else if !unsafe { (*next_task).state.begin_dispatch(self.core_id) } {
                // Stale/duplicate or exited token cannot grant execution custody.
                true
            } else {
                let pd_ptr = unsafe { (*next_task).context.pd_ptr };
                let pd_id = unsafe { (*next_task).context.pd_id };
                if pd_ptr.is_null() || pd_id as usize >= crate::ipc::MAX_DOMAINS {
                    serial_println!(
                        "[sched.steal.reject] ptr={:#x} pd_ptr={:#x} pd_id={} reason=corrupt_task",
                        addr as u64, pd_ptr as u64, pd_id
                    );
                    unsafe {
                        (*next_task).state.exit();
                        (*next_task).state.cancel_dispatch(self.core_id);
                    }
                    true
                } else {
                    // An exit before attachment consumes this token to Dead.
                    !unsafe { (*next_task).state.attach(self.core_id) }
                }
            };
            if !corrupt {
                break;
            }
            reject_guard += 1;
            if reject_guard >= QUEUE_SIZE {
                serial_println!("[sched.steal.reject.exhausted] rejects={}", reject_guard);
                next_task = ptr::null_mut();
                break;
            }
            next_task = self.take_queued();
            if next_task.is_null() {
                next_task = self.attempt_steal();
            }
        }
        // Phase 1: explicit NoRunnable.
        // Do not touch current_task/current_pd until a real next task exists.
        if next_task.is_null() {
            if SCHED_NO_RUNNABLE_LOG_BUDGET
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| v.checked_sub(1))
                .is_ok()
            {
                let current = self.current_task.load(Ordering::Acquire);
                if current.is_null() {
                    serial_println!(
                        "sched.no_runnable.idle core={} phase={} runqueue_empty=true",
                        self.core_id,
                        unsafe { crate::ipc::BOOT_CONTROLLER.phase() as u8 }
                    );
                } else {
                    serial_println!(
                        "sched.no_runnable.preserve core={} phase={} runqueue_empty=true task={:#x}",
                        self.core_id,
                        unsafe { crate::ipc::BOOT_CONTROLLER.phase() as u8 },
                        current as u64
                    );
                }
            }
            return ScheduleDecision::NoRunnable;
        }

        note_latency(unsafe { &*next_task });
        crate::cpu_account::switch(self.core_id, Some(unsafe { (*next_task).context.pd_id as u32 }));
        self.budget.switched(crate::interrupts::TICKS.load(Ordering::Relaxed), unsafe { core::arch::x86_64::_rdtsc() },
            unsafe { (*next_task).deadline.effective() } != 0);
        // A concrete next task has exclusive dispatch custody. Outgoing custody
        // remains SwitchingOut until the assembly's post-stack-release callback.
        let old_task = self.current_task.load(Ordering::Acquire);
        if !old_task.is_null() {
            assert!(unsafe { (*old_task).state.begin_switch_out(self.core_id) });
            assert!(self.pending_outgoing.swap(old_task, Ordering::AcqRel).is_null());
        }
        let replaced = self.current_task.swap(next_task, Ordering::AcqRel);
        assert_eq!(replaced, old_task);

        unsafe {
            if TASK_LIFECYCLE_LOG_BUDGET.load(Ordering::Relaxed) != 0
                && TASK_LIFECYCLE_LOG_BUDGET
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| v.checked_sub(1))
                    .is_ok()
            {
                serial_println!(
                    "task.running id={} pd_id={} rip={:#x} rsp={:#x}",
                    (*next_task).id,
                    (*next_task).context.pd_id,
                    (*next_task).context.rip,
                    (*next_task).context.rsp
                );
            }
        }

        unsafe {
            let core = crate::core_local::CoreLocal::get();
            let next_pd_ptr = (*next_task).context.pd_ptr as *mut crate::capability::ProtectionDomain;

            // Enforce strict atomic ordering: bind -> wrpkru -> switch_to
            crate::program_records::before_dispatch((*next_task).context.pd_id);
            crate::program_tenancy::before_dispatch((*next_task).context.pd_id);
            if !self.ran_task.load(Ordering::Relaxed) && !self.ran_task.swap(true, Ordering::Relaxed) {
                serial_println!("[smp.core.first_task] core={} pd={} tsc={}", self.core_id, (*next_task).context.pd_id, core::arch::x86_64::_rdtsc());
            }
            core.set_pd(next_pd_ptr);
            note_dispatch((*next_task).context.pd_id);
            crate::ipc::recv::deliver(next_task);
        }

        if SCHED_PICK_NEXT_LOG_BUDGET.load(Ordering::Relaxed) != 0
            && SCHED_PICK_NEXT_LOG_BUDGET
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| v.checked_sub(1))
                .is_ok()
        {
            let next_pd_id = unsafe { (*next_task).context.pd_id };
            serial_println!("scheduler.pick_next pd_id={}", next_pd_id);
        }

        // No outgoing pointer is published here: handlers still need to save
        // its context, and this core is still executing on its kernel stack.

        let old_ctx = if old_task.is_null() {
            core::ptr::null_mut()
        } else {
            unsafe { &mut (*old_task).context as *mut _ }
        };
        ScheduleDecision::Switch {
            old: old_ctx,
            next: unsafe { &(*next_task).context },
        }
    }


    /// Interactive first, unless they've had `URGENT_STREAK` turns in a row while a
    /// normal task waited.
    fn take_queued(&self) -> *mut Task {
        if self.urgent_streak.load(Ordering::Relaxed) < URGENT_STREAK {
            let task = self.urgent.steal();
            if !task.is_null() { self.urgent_streak.fetch_add(1, Ordering::Relaxed); return task; }
        }
        self.urgent_streak.store(0, Ordering::Relaxed);
        let task = self.runqueue.steal();
        if task.is_null() { self.urgent.steal() } else { self.kept.store(0, Ordering::Relaxed); task }
    }

    /// The waiting partner's turn, unless partners have had too many in a row: then it
    /// joins the back of the queue like any wake. Dead, exited, unactivated, or
    /// restarting tasks are dropped here so a stale handoff pointer can never run.
    fn take_handoff(&self) -> *mut Task {
        let task = self.handoff.swap(ptr::null_mut(), Ordering::AcqRel);
        if task.is_null() { self.handoff_streak.store(0, Ordering::Relaxed); return task; }
        let addr = task as usize;
        if addr < crate::HEAP_START || addr >= crate::HEAP_START + crate::HEAP_SIZE {
            serial_println!("[sched.handoff.reject] ptr={:#x} reason=out_of_heap", addr as u64);
            self.handoff_streak.store(0, Ordering::Relaxed);
            return ptr::null_mut();
        }
        let state = unsafe { (*task).state.snapshot() };
        let pd_id = unsafe { (*task).context.pd_id as u32 };
        if state.exited || matches!(state.phase, task_ownership::Phase::Dead | task_ownership::Phase::Constructed) {
            if state.exited && state.phase == task_ownership::Phase::Queued {
                let _ = unsafe { (*task).state.begin_dispatch(self.core_id) };
            }
            self.handoff_streak.store(0, Ordering::Relaxed);
            return ptr::null_mut();
        }
        // A live task of a service being restarted holds a real run token: it waits in
        // the queue like any wake rather than skipping ahead, and is never dropped.
        if crate::service_restart::down(pd_id) {
            self.handoff_streak.store(0, Ordering::Relaxed);
            return if self.runqueue.try_push(task).is_ok() { ptr::null_mut() } else { task };
        }
        if self.handoff_streak.fetch_add(1, Ordering::Relaxed) < HANDOFF_STREAK {
            HANDOFFS.fetch_add(1, Ordering::Relaxed);
            return task;
        }
        self.handoff_streak.store(0, Ordering::Relaxed);
        if self.runqueue.try_push(task).is_ok() { ptr::null_mut() } else { task }
    }

    /// The next wake this core causes is a handoff: see `handoff`.
    pub fn arm_handoff(&self, on: bool) { self.handoff_armed.store(on, Ordering::Relaxed); }

    pub fn admit_task(&self, task: *mut Task) -> Admission { self.admit(task, true, false) }

    /// `tick` for a task whose time ran out: an interactive one in the middle of real
    /// work (a repaint) keeps its class, so busy programs cannot stretch a frame.
    pub fn tick_sliced(&self) -> ScheduleDecision {
        self.sliced.store(true, Ordering::Relaxed);
        let decision = self.tick();
        if matches!(decision, ScheduleDecision::NoRunnable) { self.sliced.store(false, Ordering::Relaxed); }
        decision
    }

    /// `woken` is false for a task that was switched out still runnable. One that
    /// yielded waits in the normal queue whatever its class, so an interactive task that
    /// polls cannot keep the rest of its core from running. One whose time ran out
    /// (`sliced`) keeps its class for `SLICED_KEEP` turns.
    fn admit(&self, task: *mut Task, woken: bool, sliced: bool) -> Admission {
        if task.is_null() { return Admission::NotRunnable; }
        // A task's queue is decided by the task, not by the core that woke it.
        let home_core = match unsafe { (*task).home.load(Ordering::Acquire) } {
            u32::MAX => crate::smp::home_core(unsafe { (*task).context.pd_id }),
            core => core,
        };
        let home = &SCHEDULERS[home_core as usize];
        // A call's partner runs next on its own core, this one or another: on another,
        // it takes that core's handoff slot and the core is asked to switch now.
        let handoff = self.handoff_armed.swap(false, Ordering::Relaxed);
        let (mut urgent, mut due, mut partner) = (false, false, false);
        if !woken && !sliced { unsafe { (*task).deadline.clear_donated(); } }
        let period = unsafe { (*task).deadline.effective() };
        let pd_id = unsafe { (*task).context.pd_id as u32 };
        let admitted = unsafe { (*task).state.try_admit(|| {
            let now = core::arch::x86_64::_rdtsc();
            // Wake latency counts real wakes, not a turn given up by yielding.
            if woken { unsafe { (*task).woken_at.store(now, Ordering::Relaxed) }; }
            if woken && period != 0 && !home.budget.exhausted() && home.deadline.try_push(task, now + home.budget.cycles(period)).is_ok() { due = true; return Ok(()); }
            if handoff && !crate::service_restart::down(pd_id) && home.handoff.compare_exchange(ptr::null_mut(), task, Ordering::AcqRel, Ordering::Acquire).is_ok() { partner = true; return Ok(()); }
            // A service woken by an interactive caller's request runs with the caller's
            // class for that wake (K3b donation): Shell's call to Files does not queue
            // behind a busy program on Files' core.
            let interactive = class_of(unsafe { (*task).context.pd_id }) == CLASS_INTERACTIVE
                || (woken && self.donating.load(Ordering::Relaxed));
            let keep = sliced && interactive && home.kept.fetch_add(1, Ordering::Relaxed) < SLICED_KEEP;
            if (woken || keep) && interactive && home.urgent.try_push(task).is_ok() { urgent = true; return Ok(()); }
            home.runqueue.try_push(task)
        }) };
        // That core may be halted, and its next tick is up to a millisecond away.
        // An interactive wake asks a core running a normal task to switch now, this
        // core included: the interrupt arrives once it is back in user code.
        if admitted == Admission::Published && ((urgent && woken && home.running_normal()) || (due && !home.budget.running())) { crate::apic::send_to_core(home_core, crate::smp::PREEMPT_VECTOR); }
        else if admitted == Admission::Published && partner && home_core != self.core_id { preempt_for_partner(home_core); }
        else if admitted == Admission::Published && home_core != self.core_id { kick(home_core); }
        admitted
    }

    fn has_queued(&self) -> bool {
        !self.handoff.load(Ordering::Relaxed).is_null() || !self.deadline.is_empty()
            || self.urgent.bottom.load(Ordering::Acquire) != self.urgent.top.load(Ordering::Acquire)
            || self.runqueue.bottom.load(Ordering::Acquire) != self.runqueue.top.load(Ordering::Acquire)
    }
    /// Tasks running or waiting to run here, for pair affinity's load check.
    fn load(&self) -> usize {
        let depth = |bottom: &core::sync::atomic::AtomicUsize, top: &core::sync::atomic::AtomicUsize| bottom.load(Ordering::Acquire).wrapping_sub(top.load(Ordering::Acquire));
        depth(&self.runqueue.bottom, &self.runqueue.top) + depth(&self.urgent.bottom, &self.urgent.top)
            + !self.handoff.load(Ordering::Relaxed).is_null() as usize + !self.current_task.load(Ordering::Relaxed).is_null() as usize
    }
    /// Snapshot of this core's scheduling load for `balance` decisions and telemetry.
    pub fn core_load(&self) -> balance::CoreLoad {
        balance::CoreLoad::new(self.load().min(u16::MAX as usize) as u16, !self.deadline.is_empty() || self.budget.running(), self.core_id < 2)
    }
    fn running_normal(&self) -> bool {
        let current = self.current_task.load(Ordering::Acquire);
        !current.is_null() && class_of(unsafe { (*current).context.pd_id }) == CLASS_NORMAL
    }
    /// An interactive task waits while a normal one runs.
    pub fn should_preempt(&self) -> bool {
        (!self.deadline.is_empty() && !self.budget.running() && !self.budget.exhausted())
            || (self.running_normal() && self.urgent.bottom.load(Ordering::Acquire) != self.urgent.top.load(Ordering::Acquire))
            || !self.handoff.load(Ordering::Acquire).is_null()
    }

    /// First admission is explicit; wake cannot activate unfinished trampolines.
    pub fn activate_task(&self, task: *mut Task) -> bool {
        if task.is_null() || unsafe { (*task).context.rip == 0 } { return false; }
        if !crate::app_resources::activation_permitted(unsafe{(*task).context.pd_id as u32}) {return false;}
        if !unsafe { (*task).state.activate() } { return false; }
        self.admit_task(task);
        true
    }

    fn retry_admission(&self) {
        const BATCH: u32 = 32;
        let start = self.retry_cursor.fetch_add(BATCH, Ordering::Relaxed);
        for offset in 0..BATCH {
            // Runnable records can pass the queue's size, so they share the sweep.
            let id = start.wrapping_add(offset) % (crate::program_records::BASE + crate::program_records::count());
            if let Some(pd) = crate::ipc::DOMAIN_REGISTRY.get(id) {
                for task in [pd.main_task.load(Ordering::Acquire), pd.trampoline_task.load(Ordering::Acquire)] {
                    if !task.is_null() && unsafe { (*task).state.needs_admission() } {
                        self.admit_task(task);
                    }
                }
            }
        }
    }

    /// Tasks stay on their home core. Only one core may run records on their shared
    /// key, and a service moves only once it has been proven away from core 0.
    fn attempt_steal(&self) -> *mut Task { ptr::null_mut() }

    #[unsafe(naked)]
    pub unsafe extern "C" fn switch_to(_old_context: *mut TaskContext, next_context: *const TaskContext) -> ! {
        core::arch::naked_asm!(
            // rdi = old_ctx (*mut TaskContext) — kstack_top already set by timer_interrupt_handler
            // rsi = next_ctx (*const TaskContext)

            // old_ctx.kstack_top is set before this call in timer_interrupt_handler.
            // Do NOT save RSP here — that would overwrite the correct stub-frame base
            // with the kernel call-stack depth at time of switch_to entry.

            // Never publish the outgoing task until both context writes and
            // old-stack execution have ended. Scratch grows BELOW next's saved
            // frame, preserving every existing GPR/IRET offset. R12 is SysV
            // callee-saved and its user value remains in that untouched frame.
            "cli",
            "mov r12, rsi",
            "mov rsp, [r12 + 0xC0]",
            "and rsp, -16",
            "call {finish_switch}",
            "mov rsi, r12",
            "mov rsp, [rsi + 0xC0]",
            // The next task's thread pointer (TaskContext.fs_base at 0xC8):
            // skip WRMSR when unchanged on this core (cached in CoreLocal::last_fs_base at gs:[40]).
            "mov rax, [rsi + 0xC8]",
            "cmp rax, gs:[40]",
            "je 5f",
            "mov gs:[40], rax",
            "mov rdx, rax",
            "shr rdx, 32",
            "mov ecx, 0xC0000100",
            "wrmsr",
            "5:",
            // The next task's gate identity for RDPID (TaskContext.gate_aux at 0xD0):
            // skip WRMSR when unchanged on this core (cached in CoreLocal::last_gate_aux at gs:[48]).
            "cmp byte ptr [rip + {gates_on}], 0",
            "je 4f",
            "mov eax, [rsi + 0xD0]",
            "cmp rax, gs:[48]",
            "je 4f",
            "mov gs:[48], rax",
            "xor edx, edx",
            "mov ecx, 0xC0000103",
            "wrmsr",
            "4:",
            // Only now narrow PKRU; the Rust callback ran with kernel access.
            "cmp byte ptr [rip + {pku_enabled}], 0",
            "je 2f",
            "mov eax, [rsi + 0x80]", // TaskContext.pkru at offset 0x80
            "xor ecx, ecx",
            "xor edx, edx",
            "wrpkru",

            "2:",
            // 3. Per-core IRET frame snapshot for GP fault logger (gs:[64..112], zero SMP bouncing).
            //    IRET frame is at RSP+128 (16 qwords of GPRs+dummy above RIP).
            "lea r11, [rsp + 128]",
            "mov gs:[64], r11",
            "mov r11, [rsp + 128]", "mov gs:[72], r11",
            "mov r11, [rsp + 136]", "mov gs:[80], r11",
            "mov r11, [rsp + 144]", "mov gs:[88], r11",
            "mov r11, [rsp + 152]", "mov gs:[96], r11",
            "mov r11, [rsp + 160]", "mov gs:[104], r11",

            // 4. Check CS.RPL for userspace (swapgs needed before iretq).
            "mov r11, [rsp + 136]",
            "test r11, 3",
            "jz 3f",
            "swapgs",
            "3:",

            // 5. Pop GPRs in saved-stack order: [rax] at lowest address (kstack_top).
            //    Saved (preempted) tasks have correct register values here;
            //    forged (first-run) tasks have all zeros, so any pop order works.
            "pop rax", "pop rbx", "pop rcx", "pop rdx",
            "pop rbp", "pop rsi", "pop rdi",
            "pop r8", "pop r9", "pop r10", "pop r11",
            "pop r12", "pop r13", "pop r14", "pop r15",
            "add rsp, 8",  // skip dummy error code
            "iretq",

            finish_switch = sym scheduler_finish_switch,
            pku_enabled = sym crate::pku::PKU_ENABLED,
            gates_on = sym crate::gate::ON,
        );
    }
}

macro_rules! generate_schedulers {
    ($($idx:expr),*) => { [$(Scheduler::new($idx)),*] };
}

pub static SCHEDULERS: [Scheduler; 128] = generate_schedulers!(
    0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,
    32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,
    64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,
    96,97,98,99,100,101,102,103,104,105,106,107,108,109,110,111,112,113,114,115,116,117,118,119,120,121,122,123,124,125,126,127
);

static PARK_COUNT: AtomicU64 = AtomicU64::new(0);
static DETACHED_WAKE_COUNT: AtomicU64 = AtomicU64::new(0);
static STACK_RELEASE_COUNT: AtomicU64 = AtomicU64::new(0);
static LOCAL_RESUME_COUNT: AtomicU64 = AtomicU64::new(0);
static USER_RESUME_COUNT: AtomicU64 = AtomicU64::new(0);

fn log_wake_event(event: &str, task: *mut Task) {
    if task.is_null() { return; }
    let counter = match event {
        "park" => &PARK_COUNT,
        "detached_wake" => &DETACHED_WAKE_COUNT,
        "post_stack_release" => &STACK_RELEASE_COUNT,
        "local_resume" => &LOCAL_RESUME_COUNT,
        "user_resumed" => &USER_RESUME_COUNT,
        _ => return,
    };
    let n = counter.fetch_add(1, Ordering::Relaxed) + 1;
    if n <= 4 || n.is_power_of_two() {
        serial_println!("[scheduler.ownership] event={} task={} count={}", event, unsafe { (*task).id }, n);
    }
}

/// A fresh syscall or user timer frame proves the parked task actually crossed
/// the restore/IRET boundary; a merely selected task is not reported resumed.
#[inline]
pub fn observe_user_entry() {
    let core = crate::core_local::CoreLocal::get().core_id as usize;
    let task = SCHEDULERS[core].current_task.load(Ordering::Acquire);
    if !task.is_null() && unsafe {
        (*task).resume_observation_pending.load(Ordering::Relaxed)
            && (*task).resume_observation_pending.swap(false, Ordering::AcqRel)
    } {
        log_wake_event("user_resumed", task);
    }
}

// Opt-in QEMU branch exercise. The sealed build spec supplies this cfg; normal
// images contain no queue-retention or synthetic wake behavior. Only BSP is an
// active scheduling lane today. Queued tokens retained here remain exclusively
// held by this proof until restored, with their ownership phase unchanged.
#[cfg(scheduler_wake_proof)]
static PROOF_STAGE: AtomicU32 = AtomicU32::new(0);
#[cfg(scheduler_wake_proof)]
static PROOF_TASK: AtomicPtr<Task> = AtomicPtr::new(ptr::null_mut());
#[cfg(scheduler_wake_proof)]
static PROOF_HELD_COUNT: AtomicU32 = AtomicU32::new(0);
#[cfg(scheduler_wake_proof)]
static PROOF_HELD: [AtomicPtr<Task>; QUEUE_SIZE] =
    [const { AtomicPtr::new(ptr::null_mut()) }; QUEUE_SIZE];

#[cfg(scheduler_wake_proof)]
fn begin_last_runnable_proof(sched: &Scheduler, current: *mut Task) {
    if sched.core_id != 0 || PROOF_STAGE.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return;
    }
    PROOF_TASK.store(current, Ordering::Release);
    let mut count = 0;
    for source in &SCHEDULERS {
        loop {
            let token = source.urgent.steal();
            let token = if token.is_null() { source.runqueue.steal() } else { token };
            if token.is_null() { break; }
            assert!(count < QUEUE_SIZE, "PROOF_QUEUE_CUSTODY_OVERFLOW");
            assert_eq!(unsafe { (*token).state.snapshot().phase }, task_ownership::Phase::Queued);
            PROOF_HELD[count].store(token, Ordering::Release);
            count += 1;
        }
    }
    PROOF_HELD_COUNT.store(count as u32, Ordering::Release);
    serial_println!("[scheduler.proof.last_runnable.begin] task={} held={} lane=bsp", unsafe { (*current).id }, count);
}

#[cfg(not(scheduler_wake_proof))]
fn begin_last_runnable_proof(_sched: &Scheduler, _current: *mut Task) {}

/// Called only for a kernel timer frame. This supplies the real asynchronous
/// wake while the last runnable task sleeps on its retained kernel stack.
#[cfg(scheduler_wake_proof)]
pub fn proof_kernel_timer_wake() {
    if PROOF_STAGE.load(Ordering::Acquire) != 1 { return; }
    let task = PROOF_TASK.load(Ordering::Acquire);
    let core = crate::core_local::CoreLocal::get().core_id;
    assert_eq!(core, 0, "PROOF_REQUIRES_BSP_LANE");
    assert_eq!(SCHEDULERS[0].current_task.load(Ordering::Acquire), task);
    let before = unsafe { (*task).state.snapshot() };
    assert_eq!(before.phase, task_ownership::Phase::Attached);
    assert!(before.blocked && !before.fault_blocked);
    unpark_thread(task);
    assert_eq!(unsafe { (*task).state.snapshot().phase }, task_ownership::Phase::Attached);
    PROOF_STAGE.store(2, Ordering::Release);
    serial_println!("[scheduler.proof.last_runnable.timer_wake] task={}", unsafe { (*task).id });
}

#[cfg(not(scheduler_wake_proof))]
pub fn proof_kernel_timer_wake() {}

#[cfg(scheduler_wake_proof)]
fn finish_last_runnable_proof(current: *mut Task) {
    if PROOF_STAGE.load(Ordering::Acquire) != 2 { return; }
    assert_eq!(PROOF_TASK.load(Ordering::Acquire), current);
    assert_eq!(SCHEDULERS[0].current_task.load(Ordering::Acquire), current);
    assert!(SCHEDULERS[0].pending_outgoing.load(Ordering::Acquire).is_null());
    let state = unsafe { (*current).state.snapshot() };
    assert_eq!(state.phase, task_ownership::Phase::Attached);
    assert!(!state.blocked && !state.pending);
    let count = PROOF_HELD_COUNT.load(Ordering::Acquire) as usize;
    for slot in &PROOF_HELD[..count] {
        let token = slot.swap(ptr::null_mut(), Ordering::AcqRel);
        assert!(!token.is_null());
        // Return the already-owned token; a second admission would be a bug.
        let restored = SCHEDULERS.iter().any(|sched| sched.runqueue.try_push(token).is_ok());
        assert!(restored, "PROOF_TOKEN_RESTORE_FAILED");
    }
    PROOF_STAGE.store(3, Ordering::Release);
    serial_println!("[scheduler.proof.last_runnable.pass] task={} restored={} ownership=preserved", unsafe { (*current).id }, count);
}

#[cfg(not(scheduler_wake_proof))]
fn finish_last_runnable_proof(_current: *mut Task) {}

static LAST_DOMAIN: [AtomicU64; task_ownership::MAX_CORES as usize] = [const { AtomicU64::new(0) }; task_ownership::MAX_CORES as usize];
/// Whether a domain runs code the system does not vouch for: a program row, a
/// program record or the browser (web content, JIT).
fn untrusted(pd: u64) -> bool {
    use sex_pdx::app_catalog::{by_target, App};
    crate::program_records::is_record(pd)
        || u32::try_from(pd).ok().and_then(by_target).is_some_and(|row| matches!(row.app, App::Program | App::Browser))
}
/// Spectre v2 between domains (audit S14): eIBRS/AutoIBRS keep user branch training
/// out of the kernel, not out of the next user domain. When a core leaves an
/// untrusted domain for a different one, flush branch predictions first.
fn branch_barrier(core: u32, next: u64) {
    let last = LAST_DOMAIN[core as usize].swap(next, Ordering::Relaxed);
    if last != next && last != 0 && untrusted(last) { crate::hal::x86_64::ibpb(); }
}

/// Called only by switch_to after its RSP pivot, before user PKRU restoration.
/// No context-to-Task cast is valid: Task's Rust layout is intentionally opaque.
#[no_mangle]
pub extern "C" fn scheduler_finish_switch() {
    let core = crate::core_local::CoreLocal::get().core_id;
    let sched = &SCHEDULERS[core as usize];
    let old = sched.pending_outgoing.swap(ptr::null_mut(), Ordering::AcqRel);
    let loaded = &FPU_LOADED[core as usize];
    unsafe {
        // The outgoing task's registers are still in the core (the kernel never uses
        // them): keep them in its own block before any other core may resume it.
        if !old.is_null() {
            crate::fpu::save(&mut *(*old).fpu);
            loaded.store(ptr::null_mut(), Ordering::Release);
        }
        let next = sched.current_task.load(Ordering::Acquire);
        if !next.is_null() && loaded.load(Ordering::Acquire) != next {
            crate::fpu::restore(&*(*next).fpu);
            loaded.store(next, Ordering::Release);
        }
    }
    let next = sched.current_task.load(Ordering::Acquire);
    if !next.is_null() { branch_barrier(core, unsafe { (*next).context.pd_id }); unsafe { note_switch(core as usize, &*next) } }
    if old.is_null() { return; }
    unsafe {
        let rsp: u64;
        core::arch::asm!("mov {}, rsp", out(reg) rsp, options(nostack, preserves_flags));
        let top = (*old).kstack_top;
        let bottom = top - (*old).kstack_bytes;
        assert!(rsp < bottom || rsp >= top, "OUTGOING_STACK_NOT_RELEASED");
        let frame = (*old).context.kstack_top;
        assert!(frame >= bottom && frame <= top - 168, "OUTGOING_FRAME_OUTSIDE_STACK");
        log_wake_event("post_stack_release", old);
        assert!((*old).state.release_after_stack_switch(core), "OUTGOING_CUSTODY_MISMATCH");
        // After release, access only immutable fields or the atomic protocol.
        // Another lane may immediately acquire and rewrite the saved context.
        sched.admit(old, false, sched.sliced.swap(false, Ordering::Relaxed));
        if !sched.lean.swap(false, Ordering::Relaxed) { poll_paging_exit_notifications(); }
    }
}

unsafe fn leave_dead_task(sched: &Scheduler, current: *mut Task) -> ! {
    assert!((*current).state.begin_switch_out(sched.core_id));
    assert!(sched.pending_outgoing.swap(current, Ordering::AcqRel).is_null());
    assert!(sched.current_task.compare_exchange(current, ptr::null_mut(), Ordering::AcqRel, Ordering::Acquire).is_ok());
    let stack = crate::core_local::CoreLocal::get().idle_stack;
    core::arch::asm!("mov rsp, {stack}", "and rsp, -16", "call {idle}", "ud2",
        stack = in(reg) stack, idle = sym idle_core, options(noreturn));
}

/// A core with no task: on its own stack, waiting for work.
pub extern "C" fn idle_core() -> ! {
    scheduler_finish_switch();
    let core = crate::core_local::CoreLocal::get().core_id as usize;
    unsafe {
        let next = wait_for_local_resume_or_switch(&SCHEDULERS[core]);
        crate::gdt::update_tss_rsp0(x86_64::VirtAddr::new((*next).kstack_top + 168));
        Scheduler::switch_to(ptr::null_mut(), next);
    }
    unreachable!("IDLE_CORE_RETURNED")
}

/// Preserves the attached owner until a real replacement exists or its pending
/// event can resume it locally. The caller has already saved the user frame.
/// IRQs are enabled only around HLT; every state/selection check runs with IF=0.
pub unsafe fn wait_for_local_resume_or_switch(sched: &Scheduler) -> *const TaskContext {
    let mut polled = false;
    // Looks again after a re-check found work, at most this many times in a row: work
    // that tick never takes cannot spin this core with interrupts off for good.
    let mut rechecks = 0u32;
    // While this core looks for work it will see a wake without an interrupt: wakers
    // skip the IPI (`kick`). Cleared, and everything looked at again, before a halt.
    let polling = &POLLING[sched.core_id as usize];
    loop {
        x86_64::instructions::interrupts::disable();
        polling.store(true, Ordering::SeqCst);
        core::sync::atomic::fence(Ordering::SeqCst);
        let current = sched.current_task.load(Ordering::Acquire);
        if !current.is_null() && (*current).state.resume_attached(sched.core_id) {
            polling.store(false, Ordering::SeqCst);
            log_wake_event("local_resume", current);
            crate::ipc::recv::deliver(current);
            crate::cpu_account::switch(sched.core_id, Some((*current).context.pd_id as u32));
            sched.budget.switched(crate::interrupts::TICKS.load(Ordering::Relaxed), core::arch::x86_64::_rdtsc(), (*current).deadline.effective() != 0);
            finish_last_runnable_proof(current);
            return &(*current).context;
        }
        // The first look for a task waiting on its partner skips housekeeping, as a
        // handoff does: the answer usually comes within microseconds.
        if !polled && !current.is_null() && ((*current).deliver.load(Ordering::Relaxed) || (*current).ipc_v2.waiting()) { sched.lean_next.store(true, Ordering::Relaxed); }
        match sched.tick() {
            ScheduleDecision::Switch { next, .. } => { polling.store(false, Ordering::SeqCst); return next }
            ScheduleDecision::NoRunnable => {}
        }
        // A dead task with nothing to replace it would hold this core and its own
        // memory for good. Leave its stack so it can finish dying.
        if !current.is_null() && (*current).state.snapshot().exited {
            polling.store(false, Ordering::SeqCst);
            leave_dead_task(sched, current);
        }
        crate::cpu_account::switch(sched.core_id, None);
        // Idle time is no one's deadline work.
        sched.budget.switched(crate::interrupts::TICKS.load(Ordering::Relaxed), core::arch::x86_64::_rdtsc(), false);
        if !polled && !current.is_null() && ((*current).deliver.load(Ordering::Relaxed) || (*current).ipc_v2.waiting()) {
            polled = true;
            poll_for_partner(sched, current);
            continue;
        }
        // A wake that saw this core polling sent no interrupt: look once more after
        // clearing the flag, or the halt could sleep through it.
        polling.store(false, Ordering::SeqCst);
        core::sync::atomic::fence(Ordering::SeqCst);
        if rechecks < 64 && ((!current.is_null() && (*current).state.snapshot().pending) || sched.has_queued()) { rechecks += 1; continue; }
        rechecks = 0;
        // Timer interrupts deliberately do not schedule kernel frames. They
        // return here, where pending wakes and retained admissions are retried.
        crate::hal::acpi::idle();
    }
}

/// Syscall 104 (`sex_pdx::sched`):
/// - op 1: puts the calling task in the deadline class with a period in microseconds
///   (`arg`, clamped), or takes it out with 0. Self-only.
/// - op 2: sets `PRIORITY_HINT_DOMAIN` to `arg` (or 0 to clear). Mechanism-only hint;
///   only interactive-class domains may set it.
pub fn sched_syscall(op: u64, arg: u64) -> u64 {
    let task = SCHEDULERS[crate::core_local::CoreLocal::get().core_id as usize].current_task.load(Ordering::Acquire);
    if task.is_null() { return u64::MAX; }
    match op {
        1 => {
            unsafe { (*task).deadline.set_own(arg) };
            0
        }
        2 => {
            let caller_pd = unsafe { (*task).context.pd_id };
            if !INTERACTIVE_DOMAINS.contains(&caller_pd) { return u64::MAX; }
            PRIORITY_HINT_DOMAIN.store(arg, Ordering::Relaxed);
            0
        }
        _ => u64::MAX,
    }
}

/// Cores spinning for a partner's answer (`poll_for_partner`): a wake needs no interrupt.
static POLLING: [AtomicBool; 128] = [const { AtomicBool::new(false) }; 128];
/// How long a core waits for an answer before it halts: a halted core takes an
/// interrupt and a wake-up per call, which costs more than a service's answer.
const POLL_CYCLES: u64 = 100_000;
/// The task here waits in a call or reply (syscall 102/103) and this core has nothing
/// else: its partner usually answers within microseconds, so look for that first.
unsafe fn poll_for_partner(sched: &Scheduler, current: *mut Task) {
    let until = core::arch::x86_64::_rdtsc() + POLL_CYCLES;
    // Device and timer interrupts still arrive: they never switch a kernel frame.
    x86_64::instructions::interrupts::enable();
    while core::arch::x86_64::_rdtsc() < until && !(*current).state.snapshot().pending && !sched.has_queued() { core::hint::spin_loop(); }
    x86_64::instructions::interrupts::disable();
}
/// A call's partner waits in another core's handoff slot: a core looking for work
/// finds it without an interrupt; one running a task is asked to switch now
/// (`should_preempt`), not at its next tick or yield. A halted core wakes on it too.
fn preempt_for_partner(core: u32) {
    core::sync::atomic::fence(Ordering::SeqCst);
    if !POLLING[core as usize].load(Ordering::SeqCst) { crate::apic::send_to_core(core, crate::smp::PREEMPT_VECTOR); }
}
/// Wakes another core for new work, unless it is polling for it anyway.
fn kick(core: u32) {
    core::sync::atomic::fence(Ordering::SeqCst);
    if crate::jitter::hit(crate::jitter::Site::Kick) { return; } // a late IPI: the next tick looks
    if !POLLING[core as usize].load(Ordering::SeqCst) { crate::apic::send_to_core(core, crate::smp::WAKE_VECTOR); }
}

/// Self-only inbox wait used by syscall 53. Publication performs a pending wake,
/// closing the empty-observation/park race without dequeuing the caller's data.
pub unsafe fn wait_for_message(regs_ptr: *const crate::interrupts::SyscallRegs) {
    x86_64::instructions::interrupts::disable();
    let core = crate::core_local::CoreLocal::get();
    let sched = &SCHEDULERS[core.core_id as usize];
    let current = sched.current_task.load(Ordering::Acquire);
    if current.is_null() { return; }
    let pd = core.current_pd_ref();
    if pd.inbox.waiting() != 0 { return; }
    match (*current).state.park(core.core_id) {
        ParkResult::WakeConsumed => return,
        ParkResult::Blocked => {
            (*current).resume_observation_pending.store(true, Ordering::Release);
            log_wake_event("park", current);
            if (*current).deliver.load(Ordering::Relaxed) { sched.lean_next.store(true, Ordering::Relaxed); }
            begin_last_runnable_proof(sched, current);
            yield_and_switch(regs_ptr);
        }
        ParkResult::Exited => yield_and_switch(regs_ptr),
        ParkResult::NotOwner => panic!("WAIT_WITHOUT_ATTACHED_OWNER"),
    }
}

/// IPC v2: `wait_for_message` with the caller's own ready check instead of the inbox.
pub unsafe fn park_current_unless(regs_ptr: *const crate::interrupts::SyscallRegs, ready: impl Fn() -> bool) {
    x86_64::instructions::interrupts::disable();
    let core = crate::core_local::CoreLocal::get();
    let sched = &SCHEDULERS[core.core_id as usize];
    let current = sched.current_task.load(Ordering::Acquire);
    if current.is_null() || ready() { return; }
    match (*current).state.park(core.core_id) {
        ParkResult::WakeConsumed => {}
        ParkResult::Blocked => { (*current).resume_observation_pending.store(true, Ordering::Release); sched.lean_next.store(true, Ordering::Relaxed); begin_last_runnable_proof(sched, current); yield_and_switch(regs_ptr); }
        ParkResult::Exited => yield_and_switch(regs_ptr),
        ParkResult::NotOwner => panic!("WAIT_WITHOUT_ATTACHED_OWNER"),
    }
}

/// Self-only, bounded timer wait on an existing BOOT-created main task. No
/// target argument or timer capability is created. Generic wake retains sole
/// task/stack custody, including when the deadline fires in kernel-mode HLT.
pub unsafe fn wait_for_message_ticks(regs_ptr:*const crate::interrupts::SyscallRegs,ticks:u64)->bool{
    x86_64::instructions::interrupts::disable();
    let core=crate::core_local::CoreLocal::get();
    let sched=&SCHEDULERS[core.core_id as usize];
    let task=sched.current_task.load(Ordering::Acquire);
    let record=crate::program_records::is_record((*task).context.pd_id);
    if record{if ticks==0||ticks>self_wait::MAX_TICKS{return false;}}
    else{if !SELF_WAIT_TASKS.contains(task)||ticks==0||ticks>self_wait::MAX_TICKS{return false;}}
    let pd=core.current_pd_ref();
    if pd.main_task.load(Ordering::Acquire)!=task{return false;}
    // Device interrupt bits end only this timed wait, which a driver uses while it has
    // a command outstanding; the untimed inbox wait (53) ignores them, so a bit nobody
    // takes can never turn an idle service into a spin.
    if pd.inbox.waiting()!=0||crate::device_irq::pending(pd.id){return true;}
    let now=crate::interrupts::TICKS.load(Ordering::Relaxed);
    // A waker on another core may have cancelled just before this task armed its last
    // wait, then woken it. That deadline can only be stale: its owner is running here.
    (*task).wait_deadline.cancel();
    let Some(deadline)=(*task).wait_deadline.arm(now,ticks)else{return false;};
    if record{crate::program_records::armed((*task).context.pd_id,deadline);}
    match (*task).state.park(core.core_id){
        ParkResult::WakeConsumed=>{(*task).wait_deadline.cancel();true},
        ParkResult::Blocked=>{
            (*task).resume_observation_pending.store(true,Ordering::Release);
            let n=TIMED_PARKS.fetch_add(1,Ordering::Relaxed)+1;
            let (log,own)=self_wait_sample(n,&TASK_PARKS,(*task).id);
            if log{serial_println!("[scheduler.self_wait.park] task={} ticks={} deadline={} count={} task_count={}",(*task).id,ticks,deadline,n,own);}
            yield_and_switch(regs_ptr)
        },
        ParkResult::Exited=>{(*task).wait_deadline.cancel();yield_and_switch(regs_ptr)},
        ParkResult::NotOwner=>{(*task).wait_deadline.cancel();panic!("TIMED_WAIT_WITHOUT_ATTACHED_OWNER")},
    }
}

/// Called for both user and kernel timer frames. BOOT inventory reads and
/// atomic wake/admission only: no domain registry lock or context-frame edit.
pub fn poll_self_wait_deadlines(now:u64){
    SELF_WAIT_TASKS.visit(|task|unsafe{
        if let Some(deadline)=(*task).wait_deadline.take_due(now){
            let n=TIMER_WAKES.fetch_add(1,Ordering::Relaxed)+1;
            let (log,own)=self_wait_sample(n,&TASK_WAKES,(*task).id);
            if log{serial_println!("[scheduler.self_wait.expired] task={} deadline={} now={} count={} task_count={}",(*task).id,deadline,now,n,own);}
            // take_due already retired this deadline. Do not cancel a later
            // arm if another lane has meanwhile resumed and waited again.
            wake_owned_thread(task);
        }
    });
}

/// A record's sleep ended or it was stopped. Waking a task that is not parked is
/// a no-op by the ownership rules, like any coalesced wake.
pub unsafe fn wake_record(task:*mut Task){(*task).wait_deadline.cancel();wake_owned_thread(task);}
pub unsafe fn wake_record_if_due(task:*mut Task,now:u64){if (*task).wait_deadline.take_due(now).is_some(){wake_owned_thread(task);}}

pub fn park_current_thread() {
    let core_id = crate::core_local::CoreLocal::get().core_id;
    let sched = &SCHEDULERS[core_id as usize];
    let current = sched.current_task.load(Ordering::Acquire);
    if !current.is_null() {
        unsafe { (*current).state.park(core_id); }
    }
}

/// Temporarily donates `caller_deadline_us` to `server_task` if tighter than its active
/// donation. Only system services (not program records or user apps) receive donations.
pub fn donate_deadline(server_task: *mut Task, caller_deadline_us: u64) -> bool {
    if server_task.is_null() || caller_deadline_us == 0 { return false; }
    let server = unsafe { (*server_task).context.pd_id };
    if crate::program_records::is_record(server) || sex_pdx::app_catalog::by_target(server as u32).is_some() {
        return false;
    }
    let donated = unsafe { (*server_task).deadline.donate(caller_deadline_us) };
    if donated { DEADLINE_DONATIONS.fetch_add(1, Ordering::Relaxed); }
    donated
}

/// Donates `caller`'s effective deadline (or `INTERACTIVE_DONATION_US` if interactive)
/// to `server_task` for the duration of an IPC call.
pub fn donate_deadline_from(caller: *mut Task, server_task: *mut Task) -> bool {
    if caller.is_null() || server_task.is_null() { return false; }
    let eff = unsafe { (*caller).deadline.effective() };
    let period = if eff != 0 { eff } else if class_of(unsafe { (*caller).context.pd_id }) == CLASS_INTERACTIVE {
        deadline::INTERACTIVE_DONATION_US
    } else { 0 };
    donate_deadline(server_task, period)
}

/// Clears any IPC-donated deadline on the current core's running task (on reply/yield).
pub fn clear_donated_deadline() {
    let sched = &SCHEDULERS[crate::core_local::CoreLocal::get().core_id as usize];
    let current = sched.current_task.load(Ordering::Acquire);
    if !current.is_null() { unsafe { (*current).deadline.clear_donated(); } }
}

/// `unpark_thread` for the server of a call just published. When the caller is
/// interactive or deadline-class and the server is a service (not an app or a record),
/// the server inherits the caller's class and tighter deadline for this call.
pub fn unpark_for_call(task_ptr: *mut Task) {
    if task_ptr.is_null() { return; }
    let sched = &SCHEDULERS[crate::core_local::CoreLocal::get().core_id as usize];
    let caller = sched.current_task.load(Ordering::Acquire);
    let server = unsafe { (*task_ptr).context.pd_id };
    let donate = !caller.is_null() && class_of(unsafe { (*caller).context.pd_id }) == CLASS_INTERACTIVE
        && class_of(server) != CLASS_INTERACTIVE && !crate::program_records::is_record(server)
        && sex_pdx::app_catalog::by_target(server as u32).is_none();
    donate_deadline_from(caller, task_ptr);
    if donate { sched.donating.store(true, Ordering::Relaxed); DONATIONS.fetch_add(1, Ordering::Relaxed); }
    unpark_thread(task_ptr);
    if donate { sched.donating.store(false, Ordering::Relaxed); }
}
/// Wakes admitted with a caller's interactive class (`unpark_for_call`).
pub static DONATIONS: AtomicU64 = AtomicU64::new(0);
/// IPC calls that donated a tighter deadline to a system service.
pub static DEADLINE_DONATIONS: AtomicU64 = AtomicU64::new(0);

pub fn unpark_thread(task_ptr: *mut Task) {
    if task_ptr.is_null() { return; }
    unsafe { (*task_ptr).wait_deadline.cancel(); }
    wake_owned_thread(task_ptr);
}

fn wake_owned_thread(task_ptr:*mut Task){
    crate::jitter::delay(crate::jitter::Site::Wake);
    let woke = unsafe { (*task_ptr).state.wake() };
    if woke == WakeResult::Recorded {
        // A task parked on its own core stays attached there, and that core may be
        // halted: it only looks again on its next interrupt, up to a whole tick away.
        let seen = unsafe { (*task_ptr).state.snapshot() };
        let here = crate::core_local::CoreLocal::get().core_id;
        if let (true, Some(owner)) = (seen.blocked, seen.owner_core) {
            if owner != here { kick(owner); REMOTE_RESUMES.fetch_add(1, Ordering::Relaxed); }
        }
    }
    if woke == WakeResult::NeedsAdmission {
        // Only Detached can claim admission. Attached/SwitchingOut wakes stay
        // pending for their owner and cannot duplicate execution custody.
        let core = crate::core_local::CoreLocal::get().core_id as usize;
        let result = SCHEDULERS[core].admit_task(task_ptr);
        if result == Admission::Published {
            log_wake_event("detached_wake", task_ptr);
        }
    }
}

/// # Safety
/// A capability-authorized pager has committed the exact pending mapping and
/// retired its unique fault token. This operation never edits the saved frame.
pub unsafe fn resume_resolved_fault(task: *mut Task) -> bool {
    if task.is_null() { return false; }
    (*task).resume_observation_pending.store(true, Ordering::Release);
    if !(*task).state.complete_fault() { return false; }
    let core = crate::core_local::CoreLocal::get().core_id as usize;
    // Admission itself rejects Attached/SwitchingOut; final stack release or
    // the attached wait loop remains responsible for those exact owners.
    SCHEDULERS[core].admit_task(task);
    true
}

/// Called once from the actual BOOT capability-construction path, including
/// reserved/dormant main tasks. No runtime registration or lookup from callers.
pub fn seal_self_wait_inventory(){
    assert_eq!(crate::ipc::BOOT_PHASE.load(Ordering::Acquire),crate::ipc::BootPhase::RegistryBuild as u8,"SELF_WAIT_REGISTRATION_AFTER_BOOT");
    let mut count=0;
    for id in 1..crate::ipc::MAX_DOMAINS as u32{
        if let Some(pd)=crate::ipc::DOMAIN_REGISTRY.get(id){
            if id>=crate::program_records::BASE{continue;}
            let task=pd.main_task.load(Ordering::Acquire);if task.is_null(){continue;}
            assert!(SELF_WAIT_TASKS.register(count,task),"BOOT_SELF_WAIT_INVENTORY");count+=1;
        }
    }
    assert!(SELF_WAIT_TASKS.seal(),"BOOT_SELF_WAIT_SEAL");
    serial_println!("[boot.self_wait.sealed] tasks={} capacity={} max_ticks={} runtime_registration=0",count,self_wait::BOOT_MAIN_CAPACITY,self_wait::MAX_TICKS);
}

pub fn bootstrap_enqueue_all_domains() -> usize {
    serial_println!("scheduler.bootstrap_enqueue.begin");
    let sched = &SCHEDULERS[0];
    let mut count = 0usize;

    for pd_id in 0..crate::program_records::BASE {
        if let Some(pd) = crate::ipc::DOMAIN_REGISTRY.get(pd_id) {
            let task_ptr = pd.main_task.load(Ordering::Acquire);
            if task_ptr.is_null() {
                continue;
            }
            if !sched.activate_task(task_ptr) { continue; }
            count += 1;
            unsafe {
                serial_println!("scheduler.enqueue pd_id={} task={:#x}", pd.id, task_ptr as u64);
                serial_println!(
                    "task.created id={} pd_id={} rip={:#x} rsp={:#x}",
                    (*task_ptr).id,
                    (*task_ptr).context.pd_id,
                    (*task_ptr).context.rip,
                    (*task_ptr).context.rsp
                );
            }
        }
    }

    serial_println!("scheduler.bootstrap_enqueue.done count={}", count);
    count
}

pub fn log_first_scheduled_pd(pd_id: u64) {
    if FIRST_SCHEDULE_LOGGED
        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        serial_println!("first scheduled pd_id={}", pd_id);
    }
}

#[inline]
fn is_canonical(addr: u64) -> bool {
    let sign = (addr >> 47) & 1;
    let high = addr >> 48;
    (sign == 0 && high == 0) || (sign == 1 && high == 0xFFFF)
}

pub unsafe fn debug_dump_iret_frame(next_ctx: *const TaskContext) {
    // switch_to pops 15 GPR qwords + 1 dummy error, then iretq reads RIP/CS/RFLAGS/RSP/SS.
    let iret_rsp = ((*next_ctx).kstack_top + (16 * 8)) as *const u64;
    let rip = *iret_rsp.add(0);
    let cs = *iret_rsp.add(1);
    let rflags = *iret_rsp.add(2);
    let rsp = *iret_rsp.add(3);
    let ss = *iret_rsp.add(4);

    serial_println!(
        "iret.frame.qwords rsp={:#x} [0]={:#x} [1]={:#x} [2]={:#x} [3]={:#x} [4]={:#x}",
        iret_rsp as u64, rip, cs, rflags, rsp, ss
    );
    serial_println!(
        "iret.frame.check rip_canon={} rsp_canon={} rflags.bit1={} rflags.if={} cs={:#x} ss={:#x}",
        is_canonical(rip),
        is_canonical(rsp),
        (rflags & 0x2) != 0,
        (rflags & 0x200) != 0,
        cs,
        ss
    );
}

pub unsafe fn debug_dump_user_entry_bytes(next_ctx: *const TaskContext) {
    let rip = (*next_ctx).rip as *const u8;
    let mut bytes = [0u8; 32];
    core::ptr::copy_nonoverlapping(rip, bytes.as_mut_ptr(), bytes.len());

    serial_println!(
        "user.entry.bytes rip={:#x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x}",
        rip as u64,
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
        bytes[16], bytes[17], bytes[18], bytes[19], bytes[20], bytes[21], bytes[22], bytes[23],
        bytes[24], bytes[25], bytes[26], bytes[27], bytes[28], bytes[29], bytes[30], bytes[31]
    );
}

/// Legacy hint only. Actual yield requires a saved user frame and the unified
/// switch boundary; it must never publish a still-attached current task.
pub fn yield_now() { core::hint::spin_loop(); }

/// Cooperative yield + context switch for runtime reachability proof.
/// Saves current PD context from syscall stack, picks next runnable PD,
/// and switches to it. Never returns to caller.
/// Terminate only the currently attached task; no target ID or foreign authority.
/// The existing yield path saves its complete frame and releases stack custody.
pub unsafe fn finish_current_task(regs_ptr: *const crate::interrupts::SyscallRegs) -> ! {
    x86_64::instructions::interrupts::disable();
    let core=crate::core_local::CoreLocal::get();
    let task=SCHEDULERS[core.core_id as usize].current_task.load(Ordering::Acquire);
    assert!(!task.is_null(), "TASK_FINISH_WITHOUT_TASK");
    (*task).wait_deadline.cancel();
    (*task).state.exit();
    purge_handoff_for_task(task);
    crate::ipc_v2::syscall::teardown_task(task, sex_pdx::endpoint::E_CLOSED);
    // A worker that ends with an error (a panic) ends its program's run.
    if (*regs_ptr).rdi != 0 { crate::program_workers::faulted(task); }
    if !crate::program_records::is_record((*task).context.pd_id){serial_println!("[task.finish] pd={} task={} reason={} terminal=1",core.current_pd(),(*task).id,(*regs_ptr).rdi);}
    poll_paging_exit_notifications();
    yield_and_switch(regs_ptr)
}

/// How many domains actually run close together, which is how many hardware
/// keys they would want at once. Measurement only: decides nothing.
static ACTIVE_WINDOW_MASK: AtomicU64 = AtomicU64::new(0);
static ACTIVE_SECOND_MASK: AtomicU64 = AtomicU64::new(0);
static ACTIVE_WINDOW_START: AtomicU64 = AtomicU64::new(0);
static ACTIVE_SECOND_START: AtomicU64 = AtomicU64::new(0);
static ACTIVE_WINDOW_PEAK: AtomicU64 = AtomicU64::new(0);
static ACTIVE_SWITCHES: AtomicU64 = AtomicU64::new(0);
static ACTIVE_LOG_BUDGET: AtomicU32 = AtomicU32::new(600);
const ACTIVE_WINDOW_TICKS: u64 = 10;
const ACTIVE_SECOND_TICKS: u64 = 1000;
fn note_dispatch(pd: u64) {
    let bit = 1u64 << (pd & 63);
    ACTIVE_WINDOW_MASK.fetch_or(bit, Ordering::Relaxed);
    ACTIVE_SECOND_MASK.fetch_or(bit, Ordering::Relaxed);
    ACTIVE_SWITCHES.fetch_add(1, Ordering::Relaxed);
    let now = crate::interrupts::TICKS.load(Ordering::Relaxed);
    if now.wrapping_sub(ACTIVE_WINDOW_START.load(Ordering::Relaxed)) >= ACTIVE_WINDOW_TICKS {
        ACTIVE_WINDOW_START.store(now, Ordering::Relaxed);
        let distinct = ACTIVE_WINDOW_MASK.swap(0, Ordering::Relaxed).count_ones() as u64;
        ACTIVE_WINDOW_PEAK.fetch_max(distinct, Ordering::Relaxed);
    }
    if now.wrapping_sub(ACTIVE_SECOND_START.load(Ordering::Relaxed)) >= ACTIVE_SECOND_TICKS {
        ACTIVE_SECOND_START.store(now, Ordering::Relaxed);
        if ACTIVE_LOG_BUDGET.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_sub(1)).is_ok() {
            let mask = ACTIVE_SECOND_MASK.swap(0, Ordering::Relaxed);
            serial_println!("[sched.active] tick={} second_distinct={} window_peak={} switches={} domains={:#x}", now,
                mask.count_ones(),
                ACTIVE_WINDOW_PEAK.swap(0, Ordering::Relaxed), ACTIVE_SWITCHES.swap(0, Ordering::Relaxed), mask);
        }
    }
}

pub unsafe fn yield_and_switch(regs_ptr: *const crate::interrupts::SyscallRegs) -> ! {
    x86_64::instructions::interrupts::disable();
    let core_id = crate::core_local::CoreLocal::get().core_id as usize;
    let sched = &SCHEDULERS[core_id];
    let current = sched.current_task.load(Ordering::Acquire);
    if !current.is_null() {
        let ctx = &mut (*current).context;
        let base = regs_ptr as u64 + 72u64;

        let saved_r15   = *(base.wrapping_add(0)   as *const u64);
        let saved_r14   = *(base.wrapping_add(8)   as *const u64);
        let saved_r13   = *(base.wrapping_add(16)  as *const u64);
        let saved_r12   = *(base.wrapping_add(24)  as *const u64);
        let saved_rbx   = *(base.wrapping_add(32)  as *const u64);
        let saved_rbp   = *(base.wrapping_add(40)  as *const u64);
        let saved_pkru  = *(base.wrapping_add(48)  as *const u64);
        let saved_r9    = *(base.wrapping_add(56)  as *const u64);
        let saved_r8    = *(base.wrapping_add(64)  as *const u64);
        let saved_r10   = *(base.wrapping_add(72)  as *const u64);
        let saved_rdx   = *(base.wrapping_add(80)  as *const u64);
        let saved_rsi   = *(base.wrapping_add(88)  as *const u64);
        let saved_rdi   = *(base.wrapping_add(96)  as *const u64);
        let saved_rax   = (*regs_ptr).rax; // wait syscall resumes with its explicit result
        let user_rip    = *(base.wrapping_add(112) as *const u64);
        let user_rflags = *(base.wrapping_add(120) as *const u64);

        // User RSP is at base+128: pushed onto the per-task kernel stack at syscall_entry
        // before any other registers, so it survives timer-triggered context switches
        // that would clobber the shared gs:[24] scratch slot.
        let user_rsp = *(base.wrapping_add(128) as *const u64);
        // User SS is always 0x23 (GDT index 4, RPL 3: user data segment).
        let user_ss: u64 = 0x23u64;

        // (*current).kstack_top = kstack_alloc_top (Task struct field, fixed at alloc).
        // ctx.kstack_top = last saved ksp (changes each yield — NOT the stable top).
        // Using ctx.kstack_top here would drift ksp_base by -168 per yield → overflow ~97s.
        // LAYOUT DEPENDENCY: base = regs_ptr + 72 = rbp in syscall_entry's frame.
        // If syscall_entry push order changes, all base+N offsets below must be reaudited.
        let ksp_base = (*current).kstack_top.wrapping_sub(168);
        let ksp = ksp_base as *mut u64;
        let iret = ksp.add(16);
        *iret.add(0) = user_rip;
        *iret.add(1) = 0x2Bu64;
        *iret.add(2) = user_rflags;
        *iret.add(3) = user_rsp;
        *iret.add(4) = user_ss;
        *ksp.add(0)  = saved_rax;
        *ksp.add(1)  = saved_rbx;
        *ksp.add(2)  = user_rip;
        *ksp.add(3)  = saved_rdx;
        *ksp.add(4)  = saved_rbp;
        *ksp.add(5)  = saved_rsi;
        *ksp.add(6)  = saved_rdi;
        *ksp.add(7)  = saved_r8;
        *ksp.add(8)  = saved_r9;
        *ksp.add(9)  = saved_r10;
        *ksp.add(10) = user_rflags;
        *ksp.add(11) = saved_r12;
        *ksp.add(12) = saved_r13;
        *ksp.add(13) = saved_r14;
        *ksp.add(14) = saved_r15;
        *ksp.add(15) = 0u64;
        ctx.r15 = saved_r15; ctx.r14 = saved_r14; ctx.r13 = saved_r13; ctx.r12 = saved_r12;
        ctx.r11 = user_rflags; ctx.r10 = saved_r10; ctx.r9 = saved_r9; ctx.r8 = saved_r8;
        ctx.rdi = saved_rdi; ctx.rsi = saved_rsi; ctx.rbp = saved_rbp; ctx.rdx = saved_rdx;
        ctx.rcx = user_rip; ctx.rbx = saved_rbx; ctx.rax = saved_rax;
        ctx.rip = user_rip; ctx.cs = 0x2Bu64; ctx.rflags = user_rflags;
        ctx.rsp = user_rsp; ctx.ss = user_ss; ctx.pkru = saved_pkru;
        ctx.kstack_top = ksp_base;
        let yield_n = SCHED_YIELD_SAVED_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
        if yield_n <= 4 {
            serial_println!("scheduler.yield_and_switch.saved pd_id={}", ctx.pd_id);
        } else if yield_n & (yield_n - 1) == 0 {
            serial_println!("[perf.noise.summary] name=scheduler.yield count={} suppressed={}",
                yield_n, yield_n - 4);
        }

    }
    let next = match sched.tick() {
        ScheduleDecision::Switch { next, .. } => next,
        ScheduleDecision::NoRunnable => wait_for_local_resume_or_switch(sched),
    };
    {
        let kstack_top = (*next).kstack_top;
        // SCHEDULER_TICK_PD8_PF_FLAKE_V1 root cause: `next` is *const TaskContext,
        // so kstack_top here is ctx.kstack_top = saved-frame BASE (rax slot), the
        // same field the timer/page-fault paths take +168 on. (The previous
        // comment believed this was Task.kstack_top/alloc-top — type confusion;
        // TaskContext sits at Task offset 0, so the pointers alias numerically.)
        // Without +168, RSP0 lands at the frame base: the next ring3 interrupt
        // pushes from there and re-saves the frame 168 bytes lower, permanently.
        // Each yield-path dispatch of a preempted task ratcheted its kstack down
        // ~168 bytes until pushes ran off the 64 KiB allocation into the heap
        // neighbor below (adjacent Task structs — the pd_ptr=0/pointer-spray
        // corruption captured by hardware watchpoint on quil's Task).
        // RSP0 must be the frame TOP, identical to the timer path.
        crate::gdt::update_tss_rsp0(x86_64::VirtAddr::new(kstack_top + 168));
        static FIX_MARKER: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
        if !FIX_MARKER.load(Ordering::Relaxed) && !FIX_MARKER.swap(true, Ordering::Relaxed) {
            serial_println!("[scheduler.pd8.flake.fix.ok] reason=yield_rsp0_frame_base_ratchet");
        }
        unsafe {
            Scheduler::switch_to(core::ptr::null_mut(), next);
        }
    }
}
