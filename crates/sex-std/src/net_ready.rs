// SPDX-License-Identifier: GPL-3.0-only
//! Readiness for async Rust: what lets mio (and so tokio, hyper, axum, reqwest) wait on
//! many sockets, timers and wakers in one call.
//!
//! mio already knows std's Hermit target, which SexOS programs build for: it waits with
//! `poll` and wakes a waiting thread by writing an `eventfd`. This module gives both:
//!
//! - [`EventFd`]: a 64-bit counter descriptor with Linux's `eventfd` rules (a read takes
//!   the count, or one in semaphore mode; a write adds; a read of 0 waits or is `EAGAIN`).
//! - [`Bell`]: one word per program that every in-program readiness change rings (an
//!   `eventfd` write, a pipe write or close). `poll` sleeps on it, so a waker wakes the
//!   poller at once instead of on its next look. Sockets still need looking at: the
//!   network service tells a program nothing by itself, so a `poll` that holds a
//!   socket wakes each millisecond (as a blocking socket call always has) as well.
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Linux's `EFD_SEMAPHORE` and `EFD_NONBLOCK`, as hermit-abi numbers them.
pub const EFD_SEMAPHORE: i16 = 0o1;
pub const EFD_NONBLOCK: i16 = 0o4000;

/// The largest count an eventfd holds (Linux: `u64::MAX - 1`).
pub const EVENT_MAX: u64 = u64::MAX - 1;

/// An eventfd's counter.
pub struct EventFd {
    count: AtomicU64,
    semaphore: bool,
    nonblocking: core::sync::atomic::AtomicBool,
}

/// What one read or write of an eventfd did.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Read: the value taken. Write: done.
    Done(u64),
    /// Nothing to take (read) or no room (write): wait or `EAGAIN`.
    Wait,
}

impl EventFd {
    pub fn new(initial: u64, flags: i16) -> EventFd {
        EventFd {
            count: AtomicU64::new(initial.min(EVENT_MAX)),
            semaphore: flags & EFD_SEMAPHORE != 0,
            nonblocking: (flags & EFD_NONBLOCK != 0).into(),
        }
    }
    pub fn nonblocking(&self) -> bool { self.nonblocking.load(Ordering::Relaxed) }
    pub fn set_nonblocking(&self, on: bool) { self.nonblocking.store(on, Ordering::Relaxed) }
    /// The count now (for `poll`: readable when above 0, writable while below the top).
    pub fn count(&self) -> u64 { self.count.load(Ordering::Acquire) }

    /// One try at a read: the whole count, or 1 in semaphore mode.
    pub fn try_read(&self) -> Step {
        let mut now = self.count.load(Ordering::Acquire);
        loop {
            if now == 0 { return Step::Wait; }
            let (left, got) = if self.semaphore { (now - 1, 1) } else { (0, now) };
            match self.count.compare_exchange_weak(now, left, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Step::Done(got),
                Err(seen) => now = seen,
            }
        }
    }
    /// One try at adding `value` (which must not be `u64::MAX`: the caller refuses it).
    pub fn try_write(&self, value: u64) -> Step {
        let mut now = self.count.load(Ordering::Acquire);
        loop {
            if value > EVENT_MAX - now { return Step::Wait; }
            match self.count.compare_exchange_weak(now, now + value, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Step::Done(value),
                Err(seen) => now = seen,
            }
        }
    }
}

/// The program's readiness bell: a generation number that rings on every change a
/// poller inside this program could be waiting for.
pub struct Bell {
    generation: AtomicU32,
    sleepers: AtomicU32,
}

pub static BELL: Bell = Bell::new();

impl Bell {
    pub const fn new() -> Bell { Bell { generation: AtomicU32::new(0), sleepers: AtomicU32::new(0) } }
    /// The generation to hand to [`Bell::sleep`]: read it before looking at anything.
    pub fn seen(&self) -> u32 { self.generation.load(Ordering::Acquire) }
    /// Something changed: wake every poller (only a system call when one sleeps).
    pub fn ring(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if self.sleepers.load(Ordering::Acquire) != 0 { wake_all(&self.generation); }
    }
    /// Sleeps until the bell rings after `seen` was read, or `ms` milliseconds pass
    /// (0: no limit). Returns at once if it already rang.
    pub fn sleep(&self, seen: u32, ms: u64) {
        self.sleepers.fetch_add(1, Ordering::AcqRel);
        if self.generation.load(Ordering::Acquire) == seen { wait_on(&self.generation, seen, ms); }
        self.sleepers.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(target_os = "hermit")]
fn wake_all(word: &AtomicU32) { sex_pdx::program_threads::wake(word.as_ptr(), u32::MAX as u64); }
#[cfg(target_os = "hermit")]
fn wait_on(word: &AtomicU32, seen: u32, ms: u64) { sex_pdx::program_threads::wait_for(word.as_ptr(), seen, ms); }
// Host builds (tests): a sleeper only yields; nothing here runs off SexOS for real.
#[cfg(not(target_os = "hermit"))]
fn wake_all(_word: &AtomicU32) {}
#[cfg(not(target_os = "hermit"))]
fn wait_on(_word: &AtomicU32, _seen: u32, _ms: u64) { std::thread::yield_now(); }

/// How long one `poll` round sleeps: until the bell, the caller's deadline or, when
/// the set holds sockets (or the console) that only answer when asked, a millisecond.
/// `round` counts the rounds that found nothing; the first few only yield, so an answer
/// already on its way is not slept past. None: yield, do not sleep.
pub fn round_sleep(round: u32, asks: bool, left_ms: Option<u64>) -> Option<u64> {
    if asks && round < 64 { return None; }
    let cap = if asks { Some(1) } else { None };
    match (cap, left_ms) {
        (Some(c), Some(l)) => Some(c.min(l).max(1)),
        (Some(c), None) => Some(c),
        (None, Some(l)) => Some(l.max(1)),
        // No limit at all: 0 means "until the bell" to the futex.
        (None, None) => Some(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eventfd_read_takes_the_whole_count() {
        let e = EventFd::new(0, 0);
        assert_eq!(e.try_read(), Step::Wait);
        assert_eq!(e.try_write(3), Step::Done(3));
        assert_eq!(e.try_write(4), Step::Done(4));
        assert_eq!(e.try_read(), Step::Done(7));
        assert_eq!(e.try_read(), Step::Wait);
    }

    #[test]
    fn eventfd_semaphore_counts_down_by_one() {
        let e = EventFd::new(2, EFD_SEMAPHORE);
        assert_eq!(e.try_read(), Step::Done(1));
        assert_eq!(e.try_read(), Step::Done(1));
        assert_eq!(e.try_read(), Step::Wait);
    }

    #[test]
    fn eventfd_write_waits_at_the_top() {
        let e = EventFd::new(EVENT_MAX - 1, EFD_NONBLOCK);
        assert!(e.nonblocking());
        assert_eq!(e.try_write(1), Step::Done(1));
        assert_eq!(e.try_write(1), Step::Wait);
        assert_eq!(e.try_read(), Step::Done(EVENT_MAX));
        assert_eq!(e.try_write(1), Step::Done(1));
    }

    #[test]
    fn bell_generation_moves_on_ring() {
        let b = Bell::new();
        let seen = b.seen();
        b.ring();
        assert_ne!(b.seen(), seen);
        // Already rang: returns at once.
        b.sleep(seen, 0);
    }

    #[test]
    fn rounds_yield_first_for_sockets_then_sleep_a_millisecond() {
        assert_eq!(round_sleep(0, true, None), None);
        assert_eq!(round_sleep(64, true, None), Some(1));
        assert_eq!(round_sleep(64, true, Some(0)), Some(1));
        // Only wakers and pipes: sleep until the bell or the deadline.
        assert_eq!(round_sleep(0, false, None), Some(0));
        assert_eq!(round_sleep(0, false, Some(250)), Some(250));
    }

    #[test]
    fn many_threads_count_every_write() {
        let e = std::sync::Arc::new(EventFd::new(0, 0));
        let hs: Vec<_> = (0..4).map(|_| { let e = e.clone(); std::thread::spawn(move || for _ in 0..1000 { assert_eq!(e.try_write(1), Step::Done(1)); }) }).collect();
        for h in hs { h.join().unwrap(); }
        assert_eq!(e.try_read(), Step::Done(4000));
    }
}
