//! Inbox: every domain's own mailbox, and the answers it owes.
//!
//! A call through a Domain capability leaves one event here and returns; the receiver
//! takes events in order when it next looks, answers ahead of requests. Each accepted
//! call lets the receiver answer that caller exactly once: the count of answers owed
//! per caller lives beside the queue, under the same lock, so a call is never visible
//! without its answer being owed, and an id alone answers nothing. Answers have room
//! of their own, so a queue full of requests never keeps a domain's own answers out.
//!
//! Like the endpoint this is a pure state machine: it decides what is queued and
//! what is owed, and leaves waking to its caller (tests/ipc_v2_inbox.rs).

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Requests one inbox holds; a call that finds it full is refused, never dropped.
pub const MESSAGES: usize = 256;
/// Answers one inbox holds.
pub const REPLIES: usize = 16;
/// Distinct callers one domain can owe answers at once.
pub const CALLERS: usize = 128;

/// One event as its receiver takes it: kind (never 0), sender domain, three words,
/// sender task. An answer has kind 1 and its value in the first word.
pub type Event = [u64; 6];

struct Ring<const N: usize> { items: [Event; N], head: usize, len: usize }

impl<const N: usize> Ring<N> {
    const fn new() -> Self { Self { items: [[0; 6]; N], head: 0, len: 0 } }
    fn push(&mut self, event: Event) -> bool {
        if self.len == N { return false; }
        self.items[(self.head + self.len) % N] = event;
        self.len += 1;
        true
    }
    /// The slot is zeroed as its event leaves, so no taken payload outlives its take.
    fn pop(&mut self) -> Option<Event> {
        if self.len == 0 { return None; }
        let event = core::mem::replace(&mut self.items[self.head], [0; 6]);
        self.head = (self.head + 1) % N;
        self.len -= 1;
        Some(event)
    }
}

struct State {
    replies: Ring<REPLIES>,
    messages: Ring<MESSAGES>,
    /// (caller, answers owed, answers being sent). An entry that owes nothing and has
    /// no answer on its way is anyone's to take.
    owed: [(u32, u32, u32); CALLERS],
}

impl State {
    /// The caller's entry, or else a free one, where it would go. None: every entry
    /// is another caller's.
    fn owed(&mut self, caller: u32) -> Option<&mut (u32, u32, u32)> {
        let probe = |i: usize| (caller as usize + i) % CALLERS;
        let at = (0..CALLERS).map(probe).find(|&i| self.owed[i].0 == caller)
            .or_else(|| (0..CALLERS).map(probe).find(|&i| self.owed[i].1 == 0 && self.owed[i].2 == 0))?;
        Some(&mut self.owed[at])
    }
    /// The caller's entry while an answer to it is on its way (after `settle`).
    fn sending(&mut self, caller: u32) -> Option<&mut (u32, u32, u32)> {
        self.owed(caller).filter(|entry| entry.0 == caller && entry.2 != 0)
    }
}

pub struct Inbox {
    lock: AtomicBool,
    /// Requests and answers waiting, read without the lock by a task deciding whether
    /// to sleep and by the hang watch in the timer.
    requests: AtomicU32,
    answers: AtomicU32,
    state: UnsafeCell<State>,
}

// `state` is only touched with `lock` held; the counts are atomic.
unsafe impl Sync for Inbox {}

pub struct Guard<'a>(&'a Inbox);

impl Drop for Guard<'_> {
    fn drop(&mut self) { self.0.lock.store(false, Ordering::Release); }
}

impl Guard<'_> {
    #[allow(clippy::mut_from_ref)]
    fn state(&self) -> &mut State { unsafe { &mut *self.0.state.get() } }
}

impl Default for Inbox {
    fn default() -> Self { Self::new() }
}

impl Inbox {
    pub const fn new() -> Self {
        Self { lock: AtomicBool::new(false), requests: AtomicU32::new(0), answers: AtomicU32::new(0),
               state: UnsafeCell::new(State { replies: Ring::new(), messages: Ring::new(), owed: [(0, 0, 0); CALLERS] }) }
    }

    /// The lock, unless another core holds it (a timer path never waits for it).
    pub fn try_lock(&self) -> Option<Guard<'_>> {
        self.lock.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).ok().map(|_| Guard(self))
    }

    fn lock(&self) -> Guard<'_> {
        loop {
            if let Some(guard) = self.try_lock() { return guard; }
            core::hint::spin_loop();
        }
    }

    /// A request arrives. `caller` (0: the kernel, owed nothing) is owed one answer
    /// from the moment the request is visible. `open` is asked under the lock, so a
    /// receiver that closes and then takes the lock has seen every accepted call.
    /// False: refused, nothing queued, nothing owed.
    pub fn post(&self, event: Event, caller: u32, open: impl FnOnce() -> bool) -> bool {
        let guard = self.lock();
        let state = guard.state();
        if !open() || state.messages.len == MESSAGES { return false; }
        if caller != 0 {
            let Some(entry) = state.owed(caller) else { return false };
            let Some(count) = entry.1.checked_add(1) else { return false };
            *entry = (caller, count, entry.2);
        }
        state.messages.push(event);
        self.requests.fetch_add(1, Ordering::Release);
        true
    }

    /// Whether an accepted call from `caller` still waits for its answer.
    pub fn owes(&self, caller: u32) -> bool {
        self.lock().state().owed.iter().any(|entry| entry.0 == caller && entry.1 != 0)
    }

    /// Spends one answer owed to `caller`, before it is sent. False: none is owed.
    /// The entry stays this caller's until `sent` or `refund`, so a refund always has
    /// its place even when every other entry is taken meanwhile.
    pub fn settle(&self, caller: u32) -> bool {
        let guard = self.lock();
        match guard.state().owed(caller) {
            Some(entry) if caller != 0 && entry.0 == caller && entry.1 != 0 => { entry.1 -= 1; entry.2 += 1; true }
            _ => false,
        }
    }

    /// The answer `settle` spent was delivered.
    pub fn sent(&self, caller: u32) {
        let guard = self.lock();
        if let Some(entry) = guard.state().sending(caller) { entry.2 -= 1; }
    }

    /// The answer `settle` spent could not be delivered: it is owed again. (Nothing
    /// is owed again once the owner's run ended in between: `clear`.)
    pub fn refund(&self, caller: u32) {
        let guard = self.lock();
        if let Some(entry) = guard.state().sending(caller) { entry.2 -= 1; entry.1 = entry.1.saturating_add(1); }
    }

    /// An answer arrives for this inbox's owner. False: no room, nothing queued.
    pub fn answer(&self, event: Event) -> bool { Self::answer_in(&self.lock(), event) }

    fn answer_in(guard: &Guard<'_>, event: Event) -> bool {
        let pushed = guard.state().replies.push(event);
        if pushed { guard.0.answers.fetch_add(1, Ordering::Release); }
        pushed
    }

    /// `answer` from a timer path: `None` when another core holds the lock.
    pub fn try_answer(&self, event: Event) -> Option<bool> { self.try_lock().map(|guard| Self::answer_in(&guard, event)) }

    fn pop(&self, replies: bool) -> Option<Event> {
        let guard = self.lock();
        let state = guard.state();
        if let Some(event) = if replies { state.replies.pop() } else { None } {
            self.answers.fetch_sub(1, Ordering::Release);
            return Some(event);
        }
        let event = state.messages.pop()?;
        self.requests.fetch_sub(1, Ordering::Release);
        Some(event)
    }

    /// The owner's next event: an answer ahead of any request.
    pub fn take(&self) -> Option<Event> { self.pop(true) }

    /// The owner's next request, leaving answers where they are.
    pub fn take_message(&self) -> Option<Event> { self.pop(false) }

    /// Events waiting now. A post or answer made before this read is counted.
    pub fn waiting(&self) -> usize { self.queued() + self.answers.load(Ordering::Acquire) as usize }

    /// Requests waiting now.
    pub fn queued(&self) -> usize { self.requests.load(Ordering::Acquire) as usize }

    /// Callers still owed an answer, each handed to `told` once; a caller `told`
    /// accepts is owed nothing more. `None`: the lock was held or `told` refused one,
    /// so ask again later (accepted callers are not asked twice).
    pub fn try_tell(&self, mut told: impl FnMut(u32) -> bool) -> Option<()> {
        let guard = self.try_lock()?;
        for entry in guard.state().owed.iter_mut().filter(|e| e.1 != 0) {
            if !told(entry.0) { return None; }
            entry.1 = 0;
        }
        Some(())
    }

    /// The owner's run ended: its requests, its answers and what it owed go with it.
    /// Returns (requests dropped, answers dropped).
    pub fn clear(&self) -> (usize, usize) {
        let guard = self.lock();
        let state = guard.state();
        let dropped = (state.messages.len, state.replies.len);
        while state.messages.pop().is_some() {}
        while state.replies.pop().is_some() {}
        state.owed = [(0, 0, 0); CALLERS];
        self.requests.store(0, Ordering::Release);
        self.answers.store(0, Ordering::Release);
        dropped
    }
}
