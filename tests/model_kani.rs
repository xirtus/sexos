// SPDX-License-Identifier: GPL-3.0-only
//! Kani bounded proofs over the real kernel sources (kernel plan phase 7). Built into
//! fuzz/models' library only under `cargo kani`; each harness explores every value
//! of its symbolic inputs, not samples. Sequential only: concurrency is loom's job
//! (model_loom_queues.rs).
//! Run: cd fuzz/models && cargo kani
use crate::ipc_ring::RingBuffer;
use crate::inbox::Inbox;
use crate::inbox_small::Inbox as SmallInbox;
use crate::scheduler_queue::{BoundedQueue, PushError};

// unwind(130): the full-size inbox looks at up to CALLERS (128) entries per lookup.

/// No domain id can spend an answer on a fresh inbox.
#[kani::proof]
#[kani::unwind(130)]
#[kani::solver(cadical)]
fn an_answer_needs_a_call() {
    let inbox = Inbox::new();
    let target: u32 = kani::any();
    assert!(!inbox.settle(target));
}

/// One accepted call permits exactly one answer, to that caller only; the kernel's
/// own events (caller 0) and refused calls permit none. Every caller id and every other
/// id, on the inbox with room for 4 callers (`inbox_small`: at full size CBMC runs the
/// runner out of memory); unwind(6) covers its lookups.
#[kani::proof]
#[kani::unwind(6)]
#[kani::solver(cadical)]
fn one_call_one_answer_to_that_caller() {
    let inbox = SmallInbox::new();
    let caller: u32 = kani::any();
    let other: u32 = kani::any();
    let open: bool = kani::any();
    let accepted = inbox.post([2, caller as u64, 0, 0, 0, 0], caller, || open);
    assert_eq!(accepted, open);
    if other != caller { assert!(!inbox.settle(other)); }
    assert_eq!(inbox.settle(caller), open && caller != 0);
    assert!(!inbox.settle(caller));
}

/// Two callers keep separate counts wherever their entries land, the same slot
/// included: each is answered as often as it called, and an answer that could not be
/// delivered is owed again exactly once.
#[kani::proof]
#[kani::unwind(6)]
#[kani::solver(cadical)]
fn two_callers_stay_separate_and_a_refund_is_exact() {
    let inbox = SmallInbox::new();
    let a: u32 = kani::any();
    let b: u32 = kani::any();
    kani::assume(a != 0 && b != 0 && a != b);
    assert!(inbox.post([2, a as u64, 0, 0, 0, 0], a, || true));
    assert!(inbox.post([2, b as u64, 0, 0, 0, 0], b, || true));
    assert!(inbox.post([2, b as u64, 0, 0, 0, 0], b, || true));
    assert!(inbox.settle(b));
    inbox.refund(b);
    assert!(inbox.settle(a));
    inbox.sent(a);
    assert!(!inbox.settle(a));
    assert!(inbox.settle(b));
    assert!(inbox.settle(b));
    assert!(!inbox.settle(b));
}

/// Run queue, N=2: any 5-step sequence of push/steal behaves as a bounded FIFO,
/// through wraparound.
#[kani::proof]
#[kani::unwind(6)]
fn run_queue_is_a_bounded_fifo() {
    let q = BoundedQueue::<usize, 2>::new();
    let mut model = [0usize; 2];
    let (mut head, mut len) = (0usize, 0usize);
    let mut next = 1usize;
    for _ in 0..5 {
        if kani::any() {
            let pushed = q.try_push(next as *mut usize);
            if len == 2 { assert_eq!(pushed, Err(PushError::Full)); }
            else { assert_eq!(pushed, Ok(())); model[(head + len) % 2] = next; len += 1; }
            next += 1;
        } else {
            let got = q.steal() as usize;
            if len == 0 { assert_eq!(got, 0); }
            else { assert_eq!(got, model[head]); head = (head + 1) % 2; len -= 1; }
        }
    }
    assert_eq!(q.try_push(core::ptr::null_mut()), Err(PushError::Null));
}

/// IPC ring, N=2: any 5-step sequence of enqueue/dequeue with symbolic payloads
/// behaves as a bounded FIFO, and len agrees.
#[kani::proof]
#[kani::unwind(6)]
fn ipc_ring_is_a_bounded_fifo() {
    let ring = RingBuffer::<u64, 2>::new();
    let mut model = [0u64; 2];
    let (mut head, mut len) = (0usize, 0usize);
    for _ in 0..5 {
        if kani::any() {
            let v: u64 = kani::any();
            let ok = ring.enqueue(v).is_ok();
            assert_eq!(ok, len < 2);
            if ok { model[(head + len) % 2] = v; len += 1; }
        } else {
            let got = ring.dequeue();
            if len == 0 { assert_eq!(got, None); }
            else { assert_eq!(got, Some(model[head])); head = (head + 1) % 2; len -= 1; }
        }
        assert_eq!(ring.len(), len);
    }
}

// ---------------------------------------------------------------------------
// Authority v2 (kernel/src/capability_table.rs) and the key-instruction scanner
// (crates/sex-pdx/src/program_code.rs).

use crate::capability_table::{next_generation, rights, ObjectCap};

/// Deriving never widens rights, never changes the object or generation (so never
/// revives or retargets), needs GRANT, and never changes a set badge.
#[kani::proof]
fn derive_only_narrows() {
    let parent = ObjectCap { object: kani::any(), generation: kani::any(), rights: kani::any(), badge: kani::any() };
    let (wanted, badge): (u32, u64) = (kani::any(), kani::any());
    match parent.derive(wanted, badge) {
        Ok(child) => {
            assert!(parent.rights & rights::GRANT != 0);
            assert!(child.rights == wanted && child.rights & !parent.rights == 0);
            assert!(child.object == parent.object && child.generation == parent.generation);
            assert!(parent.badge == 0 || child.badge == parent.badge);
            assert!(child.badge == badge);
        }
        Err(_) => assert!(parent.rights & rights::GRANT == 0 || wanted & !parent.rights != 0 || (parent.badge != 0 && badge != parent.badge)),
    }
}

/// A generation always moves and is never 0, so a zeroed capability is never live.
#[kani::proof]
fn next_generation_moves_and_skips_zero() {
    let g: u32 = kani::any();
    let n = next_generation(g);
    assert!(n != 0 && n != g);
}

/// For every 10-byte code (a whole 8-byte word plus an edge) and every split into two
/// pieces, the piecewise scan finds the same first refused instruction as a
/// byte-by-byte search (the word skip and the carried history lose nothing at an edge).
#[kani::proof]
#[kani::unwind(12)]
fn key_scan_split_matches_bytewise() {
    use crate::program_code::{refused, Scan};
    let code: [u8; 10] = kani::any();
    let cut: usize = kani::any();
    kani::assume(cut <= 10);
    let mut want = None;
    let mut i = 0;
    while i + 2 < 10 {
        if want.is_none() && code[i] == 0x0F && refused(code[i + 1], code[i + 2]) { want = Some(i as i64); }
        i += 1;
    }
    let mut scan = Scan::new();
    let got = match scan.feed(&code[..cut], false) { Some(at) => Some(at), None => scan.feed(&code[cut..], false) };
    assert!(got == want);
}

// Scheduler custody word (kernel/src/task_ownership.rs) and timed-wait deadlines
// (kernel/src/self_wait.rs), kernel pass 2 K6. tests/model_scheduler_wait.rs visits
// every reachable state concretely; these prove the same invariants symbolically.

use crate::self_wait::{Deadline, MAX_TICKS};
use crate::task_ownership::{Phase, Snapshot, TaskOwnership};

/// The custody invariants of tests/model_scheduler_wait.rs, with the run-queue
/// token count.
fn custody_holds(s: Snapshot, tokens: u32) -> bool {
    let owned = matches!(s.phase, Phase::Dispatching | Phase::Attached | Phase::SwitchingOut);
    tokens <= 1 && (tokens == 1) == (s.phase == Phase::Queued) && owned == s.owner_core.is_some()
        && (s.phase != Phase::Dead || s.exited) && !(s.exited && (s.pending || s.blocked || s.fault_blocked))
        && (!s.fault_blocked || s.blocked) && !(matches!(s.phase, Phase::Queued | Phase::Dispatching) && s.blocked)
}

/// Any sequence of eight scheduler operations, on any core, keeps the custody
/// invariants after every step; an exit is never undone and Dead never changes.
#[kani::proof]
#[kani::unwind(10)]
fn custody_survives_any_eight_operations() {
    let t = TaskOwnership::new();
    let mut tokens = 0u32;
    for _ in 0..8 {
        let before = t.snapshot();
        let (op, core): (u8, u32) = (kani::any(), kani::any());
        kani::assume(core < 2);
        match op % 13 {
            0 => { t.activate(); }
            1 => { t.try_admit(|| { tokens += 1; Ok::<(), ()>(()) }); }
            2 => { t.try_admit(|| Err::<(), ()>(())); }
            3 => { if tokens > 0 { tokens -= 1; let dispatched = t.begin_dispatch(core); assert!(!dispatched || !before.exited); } }
            4 => { t.attach(core); }
            5 => { t.cancel_dispatch(core); }
            6 => { t.park(core); }
            7 => { t.park_fault(core); }
            8 => { unsafe { t.complete_fault(); } }
            9 => { t.resume_attached(core); }
            10 => { t.begin_switch_out(core); }
            11 => { unsafe { t.release_after_stack_switch(core); } }
            _ => { if kani::any() { t.wake(); } else { t.exit(); } }
        }
        let after = t.snapshot();
        assert!(custody_holds(after, tokens));
        assert!(!before.exited || after.exited);
        assert!(before.phase != Phase::Dead || after == before);
    }
}

/// A deadline is claimed only once it is due, and only once; arming is refused
/// while armed, for a zero or too-long interval, and on overflow.
#[kani::proof]
fn a_deadline_fires_once_and_only_when_due() {
    let d = Deadline::new();
    let (now, ticks, later): (u64, u64, u64) = (kani::any(), kani::any(), kani::any());
    match d.arm(now, ticks) {
        Some(at) => {
            assert!(ticks >= 1 && ticks <= MAX_TICKS && at == now + ticks);
            assert!(d.arm(kani::any(), kani::any()).is_none());
            let first = d.take_due(later);
            assert!(first == if later >= at { Some(at) } else { None });
            if first.is_some() { assert!(d.take_due(u64::MAX).is_none()); }
        }
        None => assert!(ticks == 0 || ticks > MAX_TICKS || now.checked_add(ticks).is_none()),
    }
}
